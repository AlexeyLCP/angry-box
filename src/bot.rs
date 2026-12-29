//! bot.rs — флитовый Telegram-бот (порт internal/bot: bot.go + notify.go).
//! ОДИН бот на флот, long-polling в оркестраторе (за NAT, без webhook/серта).
//! Ноды собственных ботов не держат. Состояние — стор: бот read-mostly
//! проекция + писарь привязки (/start <код>).
//!
//! Команды (Go-вербат): /start [код], /status, /config, /online, /nodes,
//! /users, /link <юзер>. Notify-цикл раз в час: дедлайны start_on_first_use
//! (юзер без первого fetch истекает) + предупреждения об истечении за 72ч
//! (одно предупреждение на конкретный ExpiresAt).
//!
//! shortcut: перезапуск при смене конфига — перезапуском serve (страница
//! settings не портирована); NotifyAuthLockout — с портом брутфорс-лимитера
//! авторизации панели.

use crate::i18n::{normalize, t, Lang};
use crate::model::{s, StoreFile, TelegramBotConfig, User};
use crate::ssh::Prober;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use teloxide::prelude::*;
use teloxide::types::ChatId;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

/// TTL одноразового кода привязки (Go: bindCodeTTL).
const BIND_CODE_TTL_SECS: i64 = 10 * 60;
/// Окно предупреждения об истечении (Go notify.go: window).
const EXPIRY_WINDOW_SECS: i64 = 72 * 3600;
/// Период notify-цикла (Go: notifyEvery).
const NOTIFY_EVERY: Duration = Duration::from_secs(60 * 60);
/// «Онлайн» = AWG-трафик виден не позже 6 минут назад (Go: onlineWindow).
const ONLINE_WINDOW_SECS: i64 = 6 * 60;
/// Лимитер брутфорса кодов привязки: ≤5 фейлов за 15 минут на отправителя.
const BIND_FAIL_WINDOW_SECS: u64 = 15 * 60;
const BIND_FAIL_MAX: usize = 5;

// ─── Время (модель хранит RFC3339-строки, как пишет Go) ─────────────────────

fn parse_ts(v: &Option<String>) -> Option<OffsetDateTime> {
    if !crate::model::is_set(v) {
        return None;
    }
    OffsetDateTime::parse(&s(v), &Rfc3339).ok()
}

fn now_unix() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

fn now_rfc3339() -> String {
    crate::ssh::now_rfc3339()
}

/// Формат Go "2006-01-02 15:04".
fn fmt_human(d: OffsetDateTime) -> String {
    static DESC: OnceLock<Vec<time::format_description::BorrowedFormatItem<'static>>> =
        OnceLock::new();
    let desc = DESC.get_or_init(|| {
        time::format_description::parse("[year]-[month]-[day] [hour]:[minute]")
            .expect("static format")
    });
    d.format(desc).unwrap_or_default()
}

/// Sprintf-подобная подстановка: каждый %s/%d/%q заменяется очередным
/// аргументом (%q получает уже закавыченный аргумент). Плейсхолдеры в Go-
/// строках i18n ("%d", "%s") подставляются по порядку. Только Go-спецификаторы
/// (s/d/q) съедают аргумент — % внутри ДАННЫХ (например «df: 25%») не ломает
/// подстановку (live-баг: диск с % съедал все следующие плейсхолдеры).
pub fn fmt_go(template: &str, args: &[&str]) -> String {
    let mut out = template.to_string();
    let mut arg_i = 0usize;
    let mut scan = 0usize;
    while let Some(p) = out[scan..].find('%') {
        let abs = scan + p;
        let spec = out.as_bytes().get(abs + 1).copied();
        let is_spec = matches!(spec, Some(b's') | Some(b'd') | Some(b'q'));
        if is_spec && arg_i < args.len() {
            let arg = args[arg_i];
            out.replace_range(abs..abs + 2, arg);
            arg_i += 1;
            scan = abs + arg.len();
        } else {
            scan = abs + 1;
        }
    }
    out
}

// ─── Состояние бота: тот же паттерн стора, что и web.rs ─────────────────────

#[derive(Clone)]
pub struct BotState {
    pub store_path: PathBuf,
    pub write_lock: Arc<Mutex<()>>,
    pub cfg: TelegramBotConfig,
}

impl BotState {
    fn load(&self) -> StoreFile {
        crate::store::read_store_typed(&self.store_path)
            .map(|(sf, _)| sf)
            .unwrap_or_default()
    }

    fn save(&self, sf: &StoreFile) {
        let _g = self.write_lock.lock().unwrap();
        if let Err(e) = crate::store::write_store_file(&self.store_path, sf) {
            eprintln!("bot: store write: {e}");
        }
    }

    /// Админы — из стора (горячая перезагрузка через настройки), fallback —
    /// стартовый конфиг.
    fn is_admin(&self, sf: &StoreFile, id: i64) -> bool {
        if let Some(cfg) = sf.settings.as_ref().and_then(|s| s.telegram_bot.as_ref()) {
            return cfg.admin_ids.iter().any(|a| *a == id) || self.cfg.admin_ids.iter().any(|a| *a == id);
        }
        self.cfg.admin_ids.iter().any(|a| *a == id)
    }

    fn lang(&self, sf: &StoreFile) -> Lang {
        lang_of(sf)
    }
}

fn write_audit(sf: &mut StoreFile, action: &str, target_id: &str, payload: &str) {
    sf.audit_logs.0.push(crate::model::AuditLog {
        id: crate::crypto::random_hex(16),
        actor: "bot".into(),
        action: action.into(),
        target_type: "user".into(),
        target_id: Some(target_id.into()),
        payload_json: Some(payload.into()),
        ts: now_rfc3339(),
    });
}

/// Язык из стора (для чистых функций без BotState).
fn lang_of(sf: &StoreFile) -> Lang {
    normalize(
        &sf.settings
            .as_ref()
            .and_then(|x| x.language.clone())
            .unwrap_or_default(),
    )
}

// ─── Лимитер брутфорса кодов (в памяти процесса, как в Go) ──────────────────

fn bind_fails() -> &'static Mutex<HashMap<i64, Vec<u64>>> {
    static FAILS: OnceLock<Mutex<HashMap<i64, Vec<u64>>>> = OnceLock::new();
    FAILS.get_or_init(Default::default)
}

fn now_unix_u64() -> u64 {
    now_unix().max(0) as u64
}

/// Чистое ядро: после обрезки окна ≤ BIND_FAIL_MAX фейлов — пускает.
fn bind_allowed_core(fails: &[u64], now: u64) -> bool {
    fails
        .iter()
        .copied()
        .filter(|t| now.saturating_sub(*t) < BIND_FAIL_WINDOW_SECS)
        .count()
        < BIND_FAIL_MAX
}

fn bind_allowed(from: i64) -> bool {
    let now = now_unix_u64();
    let mut map = bind_fails().lock().unwrap();
    let entry = map.entry(from).or_default();
    entry.retain(|t| now.saturating_sub(*t) < BIND_FAIL_WINDOW_SECS);
    entry.len() < BIND_FAIL_MAX
}

fn bind_record_fail(from: i64) {
    bind_fails()
        .lock()
        .unwrap()
        .entry(from)
        .or_default()
        .push(now_unix_u64());
}

// ─── Разбор команд (Go: handleMessage) ──────────────────────────────────────

/// Ядро роутинга: текст → ответ. None = молчание (пустое сообщение).
async fn handle_text(st: &BotState, from: i64, _chat: i64, text: &str) -> Option<String> {
    let fields: Vec<&str> = text.split_whitespace().collect();
    let cmd = fields.first()?.to_lowercase();
    let arg = if fields.len() > 1 { fields[1..].join(" ") } else { String::new() };
    let sf = st.load();
    let admin = st.is_admin(&sf, from);
    let lang = st.lang(&sf);
    match cmd.as_str() {
        "/start" => Some(handle_start(st, &sf, from, &arg)),
        "/status" => Some(handle_status(st, &sf, from)),
        "/config" => Some(handle_config(st, &sf, from)),
        "/online" if admin => Some(online_report(st, &sf)),
        "/nodes" if admin => Some(nodes_report(st, &sf)),
        "/users" if admin => Some(users_report(st, &sf)),
        "/link" if admin => Some(handle_link(st, &sf, &arg)),
        // Управление нодами (аналог 3x-ui-бота): панель = центр мозга,
        // операции ходят по SSH (закон п.2).
        "/server" if admin => Some(server_report(st, &sf, &arg).await),
        "/restart" if admin => Some(node_restart_cmd(st, &sf, &arg).await),
        "/apply" if admin => Some(node_apply_cmd(st, &arg).await),
        // Управление подписками/доступом.
        "/user" if admin => Some(user_card(st, &sf, &arg)),
        "/extend" if admin => Some(user_extend(st, &sf, &arg)),
        "/disable" if admin => Some(user_set_active(st, &sf, &arg, false)),
        "/enable" if admin => Some(user_set_active(st, &sf, &arg, true)),
        _ => Some(t(lang, "Bot help").to_string()),
    }
}

/// /start: привязка аккаунта через одноразовый код (/link). Без кода —
/// подсказка + свой numeric ID (нужен, чтобы стать админом).
fn handle_start(st: &BotState, sf: &StoreFile, from: i64, code: &str) -> String {
    let lang = st.lang(sf);
    if code.is_empty() {
        return fmt_go(t(lang, "Bot start hint"), &[&from.to_string()]);
    }
    // Лимитер брутфорса: публичный бот = публичная атака-поверхность.
    if !bind_allowed(from) {
        return t(lang, "Bot code not found").to_string();
    }
    let mut sf = sf.clone();
    let now = now_unix();
    for u in sf.users.iter_mut() {
        let uc = s(&u.telegram_bind_code);
        if uc.is_empty() || !uc.eq_ignore_ascii_case(code) {
            continue;
        }
        let fresh = match parse_ts(&u.telegram_bind_code_at) {
            Some(ts) => now - ts.unix_timestamp() <= BIND_CODE_TTL_SECS,
            None => false,
        };
        if !fresh {
            continue;
        }
        // omitempty-конвенция: обнуление = None (не Some("")).
        u.telegram_id = Some(from);
        u.telegram_bind_code = None;
        u.telegram_bind_code_at = None;
        let (uid, name) = (u.id.clone(), u.name.clone());
        write_audit(&mut sf, "telegram-bind", &uid, &format!(r#"{{"telegram_id":{from}}}"#));
        st.save(&sf);
        return fmt_go(t(lang, "Bot bound"), &[&name]);
    }
    bind_record_fail(from);
    t(lang, "Bot code not found").to_string()
}

/// /status: админ → сводка флота; привязанный → свой статус.
fn handle_status(st: &BotState, sf: &StoreFile, from: i64) -> String {
    let lang = st.lang(sf);
    if st.is_admin(sf, from) {
        return users_report(st, sf);
    }
    match user_by_telegram(sf, from) {
        None => t(lang, "Bot not bound").to_string(),
        Some(u) => user_status_text(u, lang),
    }
}

/// /config: ссылки подписок привязанного юзера — по нодам с caddy +
/// tls_domain (v2: caddy раздаёт /sub из SUB_DIR; Go ждал утилиту "sub").
fn handle_config(st: &BotState, sf: &StoreFile, from: i64) -> String {
    let lang = st.lang(sf);
    let mut sf = sf.clone();
    let Some(idx) = sf.users.iter().position(|u| u.telegram_id == Some(from)) else {
        return t(lang, "Bot not bound").to_string();
    };
    if s(&sf.users[idx].subscription_token).is_empty() {
        sf.users[idx].subscription_token = Some(crate::usersvc::mint_subscription_token());
        st.save(&sf);
    }
    let token = s(&sf.users[idx].subscription_token);
    let sf2 = st.load();
    let lines: Vec<String> = sf2
        .node_infos
        .iter()
        .filter(|n| !s(&n.tls_domain).is_empty() && n.utility_installed(crate::model::UTILITY_CADDY))
        .map(|n| format!("https://{}/sub/{}", s(&n.tls_domain), token))
        .collect();
    if lines.is_empty() {
        return format!("{}\ntoken: {}", t(lang, "Bot config no nodes"), token);
    }
    format!("{}\n{}", t(lang, "Bot config links"), lines.join("\n"))
}

/// /link: одноразовый код привязки для юзера (по имени или ID).
fn handle_link(st: &BotState, sf: &StoreFile, arg: &str) -> String {
    let lang = st.lang(sf);
    let arg = arg.trim();
    if arg.is_empty() {
        return t(lang, "Bot link usage").to_string();
    }
    let mut sf = sf.clone();
    let Some(u) = sf
        .users
        .iter_mut()
        .find(|u| u.id.eq_ignore_ascii_case(arg) || u.name.eq_ignore_ascii_case(arg))
    else {
        return fmt_go(t(lang, "Bot user not found"), &[&format!("{arg:?}")]);
    };
    let code = crate::crypto::random_hex(16);
    u.telegram_bind_code = Some(code.clone());
    u.telegram_bind_code_at = Some(now_rfc3339());
    let name = u.name.clone();
    st.save(&sf);
    fmt_go(t(lang, "Bot link issued"), &[&name, &code, &code])
}

fn user_by_telegram(sf: &StoreFile, id: i64) -> Option<&User> {
    if id == 0 {
        return None;
    }
    sf.users.iter().find(|u| u.telegram_id == Some(id))
}

// ─── Управление нодами (аналог 3x-ui/Marzban-ботов) ──────────────────────────

/// Поиск ноды ботом: по id или по адресу (префикс).
fn node_by_arg<'a>(sf: &'a StoreFile, arg: &str) -> Option<&'a crate::model::NodeInfo> {
    let arg = arg.trim();
    if arg.is_empty() {
        return None;
    }
    sf.node_infos
        .iter()
        .find(|n| n.host.id == arg || n.host.addr.starts_with(arg))
}

async fn bot_connect_node(sf: &StoreFile, node_id: &str) -> Result<(crate::ssh::SshClient, bool), String> {
    let n = sf
        .node_infos
        .iter()
        .find(|n| n.host.id == node_id)
        .ok_or_else(|| "node not found".to_string())?;
    let keys = sf
        .settings
        .as_ref()
        .map(|st| st.ssh_keys.clone())
        .unwrap_or_default();
    let cred = crate::ssh::resolve_credential(&n.host.key_path, &keys).map_err(|e| e.to_string())?;
    let client = crate::ssh::SshClient::connect(
        &n.host.addr,
        &n.host.user,
        &cred,
        Box::new(crate::ssh::StoreGate {
            store: Arc::new(Mutex::new(sf.clone())),
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok((client, n.use_sudo))
}

/// /server <node>: живой статус сервера (3x-ui signature: CPU/RAM/диск/
/// аптайм + наши сервисы). Панель сама ходит по SSH — на ноду ничего не
/// ставится (закон п.2).
async fn server_report(st: &BotState, sf: &StoreFile, arg: &str) -> String {
    let lang = st.lang(sf);
    let Some(n) = node_by_arg(sf, arg) else {
        return t(lang, "Bot server usage").to_string();
    };
    let (mut client, use_sudo) = match bot_connect_node(sf, &n.host.id).await {
        Ok(v) => v,
        Err(e) => return e,
    };
    let d = Duration::from_secs(30);
    let q = |cmd: &str| crate::inspect::sudo_bash(use_sudo, cmd);
    let (uptime, _, _) = client.probe(&q("uptime -p 2>/dev/null || uptime"), d).await.unwrap_or_default();
    let (load, _, _) = client.probe(&q("cat /proc/loadavg 2>/dev/null"), d).await.unwrap_or_default();
    let (ram, _, _) = client
        .probe(&q("free -m 2>/dev/null | awk '/Mem:/{print $3\"/\"$2\" MB\"}'"), d)
        .await
        .unwrap_or_default();
    let (disk, _, _) = client
        .probe(&q("df -h / 2>/dev/null | awk 'NR==2{print $3\"/\"$2\" (\"$5\")\"}'"), d)
        .await
        .unwrap_or_default();
    let (sb, _, _) = client.probe(&q("systemctl is-active sing-box 2>/dev/null"), d).await.unwrap_or_default();
    let (awg, _, _) = client
        .probe(&q("systemctl is-active awg-quick@awg0 2>/dev/null"), d)
        .await
        .unwrap_or_default();
    client.close().await;
    let load3 = load
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ");
    let load_s = if load3.is_empty() { "—".to_string() } else { load3 };
    let ram_s = if ram.trim().is_empty() { "—".to_string() } else { ram.trim().to_string() };
    let disk_s = if disk.trim().is_empty() { "—".to_string() } else { disk.trim().to_string() };
    fmt_go(
        t(lang, "Bot server report"),
        &[
            &n.host.id,
            uptime.trim(),
            load_s.as_str(),
            ram_s.as_str(),
            disk_s.as_str(),
            sb.trim(),
            awg.trim(),
        ],
    )
}

/// /restart <node>: рестарт sing-box (+ awg-quick@awg0, если жив) с
/// верификацией. Правило #6: отчёт что именно перезапущено.
async fn node_restart_cmd(st: &BotState, sf: &StoreFile, arg: &str) -> String {
    let lang = st.lang(sf);
    let Some(n) = node_by_arg(sf, arg) else {
        return t(lang, "Bot server usage").to_string();
    };
    let (mut client, use_sudo) = match bot_connect_node(sf, &n.host.id).await {
        Ok(v) => v,
        Err(e) => return e,
    };
    let d = Duration::from_secs(60);
    let q = |cmd: &str| crate::inspect::sudo_bash(use_sudo, cmd);
    let (awg_before, _, _) = client
        .probe(&q("systemctl is-active awg-quick@awg0 2>/dev/null"), d)
        .await
        .unwrap_or_default();
    let mut parts: Vec<String> = Vec::new();
    let _ = client
        .probe(&q("systemctl restart sing-box && sleep 2 && systemctl is-active sing-box"), d)
        .await;
    let (sb, _, _) = client.probe(&q("systemctl is-active sing-box 2>/dev/null"), d).await.unwrap_or_default();
    parts.push(format!("sing-box: {}", sb.trim()));
    if awg_before.trim() == "active" {
        let _ = client
            .probe(&q("systemctl restart awg-quick@awg0 && sleep 2 && systemctl is-active awg-quick@awg0"), d)
            .await;
        let (awg, _, _) = client.probe(&q("systemctl is-active awg-quick@awg0 2>/dev/null"), d).await.unwrap_or_default();
        parts.push(format!("awg0: {}", awg.trim()));
    }
    client.close().await;
    fmt_go(
        t(lang, "Bot restart report"),
        &[&n.host.id, &parts.join(" | ")],
    )
}

/// /apply <node>: применить merged-конфиг из стора (= кнопка UI apply-merged).
async fn node_apply_cmd(st: &BotState, arg: &str) -> String {
    let sf = st.load();
    let lang = st.lang(&sf);
    let Some(n) = node_by_arg(&sf, arg) else {
        return t(lang, "Bot server usage").to_string();
    };
    match crate::web::apply_merged_core(&st.store_path, &n.host.id).await {
        Ok(msg) => fmt_go(t(lang, "Bot apply ok"), &[&n.host.id, &msg]),
        Err(e) => fmt_go(t(lang, "Bot apply fail"), &[&n.host.id, &e]),
    }
}

// ─── Управление подписками/доступом ──────────────────────────────────────────

/// Поиск юзера ботом: по id или имени (как /link).
fn user_by_arg<'a>(sf: &'a StoreFile, arg: &str) -> Option<&'a User> {
    let arg = arg.trim();
    if arg.is_empty() {
        return None;
    }
    sf.users
        .iter()
        .find(|u| u.id.eq_ignore_ascii_case(arg) || u.name.eq_ignore_ascii_case(arg))
}

/// /user <name>: карточка юзера + ссылка подписки (токен минтится, Rule 5).
fn user_card(st: &BotState, sf: &StoreFile, arg: &str) -> String {
    let lang = st.lang(sf);
    let Some(u) = user_by_arg(sf, arg) else {
        return fmt_go(t(lang, "Bot user not found"), &[&format!("{arg:?}")]);
    };
    let mut sf = sf.clone();
    let idx = sf.users.iter().position(|x| x.id == u.id).unwrap();
    if s(&sf.users[idx].subscription_token).is_empty() {
        sf.users[idx].subscription_token = Some(crate::usersvc::mint_subscription_token());
        st.save(&sf);
    }
    let token = s(&sf.users[idx].subscription_token);
    let sub_lines: Vec<String> = st
        .load()
        .node_infos
        .iter()
        .filter(|n| !s(&n.tls_domain).is_empty() && n.utility_installed(crate::model::UTILITY_CADDY))
        .map(|n| format!("https://{}/sub/{}", s(&n.tls_domain), token))
        .collect();
    let mut lines = vec![format!("👤 {}", u.name), user_status_text(&sf.users[idx], lang)];
    lines.push(format!(
        "{}: {}",
        t(lang, "users.protocols"),
        if sf.users[idx].protocols.is_empty() { "—".to_string() } else { sf.users[idx].protocols.join(", ") }
    ));
    if !sf.users[idx].chain_names.is_empty() {
        lines.push(format!("chains: {}", sf.users[idx].chain_names.join(", ")));
    }
    if !sf.users[idx].mtproxy_nodes.is_empty() {
        lines.push(format!("mtproxy: {} нод", sf.users[idx].mtproxy_nodes.len()));
    }
    if sub_lines.is_empty() {
        lines.push(t(lang, "Bot config no nodes").to_string());
    } else {
        lines.push(t(lang, "Bot config links").to_string());
        lines.extend(sub_lines);
    }
    lines.join("\n")
}

/// /extend <name> <days>: продлить срок (от max(now, expires_at)); Rule 5 —
/// только явно, аудит пишется.
fn user_extend(st: &BotState, sf: &StoreFile, arg: &str) -> String {
    let lang = st.lang(sf);
    let mut parts = arg.split_whitespace();
    let name = parts.next().unwrap_or_default();
    let days: i64 = match parts.next().and_then(|d| d.parse().ok()) {
        Some(d) if d > 0 => d,
        _ => return t(lang, "Bot extend usage").to_string(),
    };
    let mut sf = sf.clone();
    let Some(idx) = sf
        .users
        .iter()
        .position(|u| u.id.eq_ignore_ascii_case(name) || u.name.eq_ignore_ascii_case(name))
    else {
        return fmt_go(t(lang, "Bot user not found"), &[&format!("{name:?}")]);
    };
    let now = now_unix();
    let cur = parse_ts(&sf.users[idx].expires_at)
        .map(|t| t.unix_timestamp())
        .unwrap_or(now);
    let base = cur.max(now);
    let new_ts = base + days * 86_400;
    let new_rfc = OffsetDateTime::from_unix_timestamp(new_ts)
        .unwrap_or(OffsetDateTime::now_utc())
        .format(&Rfc3339)
        .unwrap_or_default();
    if s(&sf.users[idx].expire_strategy).is_empty() {
        sf.users[idx].expire_strategy = Some("fixed".into());
    }
    sf.users[idx].expires_at = Some(new_rfc.clone());
    let (uid, uname) = (sf.users[idx].id.clone(), sf.users[idx].name.clone());
    write_audit(&mut sf, "bot-extend", &uid, &format!(r#"{{"days":{days},"until":"{new_rfc}"}}"#));
    st.save(&sf);
    fmt_go(t(lang, "Bot extend ok"), &[&uname, &days.to_string(), &new_rfc])
}/// /disable <name> / /enable <name>: доступ закрыть/открыть (Rule 5:
/// явное действие оператора, аудит).
fn user_set_active(st: &BotState, sf: &StoreFile, arg: &str, active: bool) -> String {
    let lang = st.lang(sf);
    let mut sf = sf.clone();
    let Some(idx) = sf
        .users
        .iter()
        .position(|u| u.id.eq_ignore_ascii_case(arg.trim()) || u.name.eq_ignore_ascii_case(arg.trim()))
    else {
        return fmt_go(t(lang, "Bot user not found"), &[&format!("{arg:?}")]);
    };
    let already = sf.users[idx].active == active;
    let (uid, uname) = (sf.users[idx].id.clone(), sf.users[idx].name.clone());
    if !already {
        sf.users[idx].active = active;
        let action = if active { "bot-enable" } else { "bot-disable" };
        write_audit(&mut sf, action, &uid, r#"{}"#);
        st.save(&sf);
    }
    let key = if active { "Bot enable ok" } else { "Bot disable ok" };
    fmt_go(t(lang, key), &[&uname])
}

// ─── Отчёты ─────────────────────────────────────────────────────────────────

fn user_online(u: &User, now: i64) -> bool {
    match parse_ts(&u.awg_traffic_at) {
        Some(ts) => now - ts.unix_timestamp() <= ONLINE_WINDOW_SECS,
        None => false,
    }
}

fn online_report(st: &BotState, sf: &StoreFile) -> String {
    let lang = st.lang(sf);
    let now = now_unix();
    let mut names = Vec::new();
    let mut total = 0;
    for u in sf.users.iter() {
        if !u.active {
            continue;
        }
        total += 1;
        if user_online(u, now) {
            names.push(u.name.clone());
        }
    }
    if names.is_empty() {
        return fmt_go(t(lang, "Bot online none"), &[&total.to_string()]);
    }
    fmt_go(
        t(lang, "Bot online list"),
        &[&names.len().to_string(), &total.to_string(), &names.join(", ")],
    )
}

fn nodes_report(st: &BotState, sf: &StoreFile) -> String {
    let lang = st.lang(sf);
    if sf.node_infos.is_empty() {
        return t(lang, "Bot nodes none").to_string();
    }
    sf.node_infos
        .iter()
        .map(|n| {
            let mark = match s(&n.tls_domain) {
                d if !d.is_empty() => format!(" [{d}]"),
                _ => String::new(),
            };
            let util = |name: &str| -> String {
                crate::model::find_utility(&n.utilities, name)
                    .filter(|u| u.installed)
                    .and_then(|u| u.version.clone())
                    .unwrap_or_else(|| "—".into())
            };
            format!(
                " {} {}{} — {} inbounds, sing-box {}, caddy {}",
                n.host.id,
                n.host.addr,
                mark,
                n.inbounds.len(),
                util("singbox"),
                util("caddy"),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn users_report(st: &BotState, sf: &StoreFile) -> String {
    let lang = st.lang(sf);
    let (mut active, mut expired, mut on_hold) = (0, 0, 0);
    for u in sf.users.iter() {
        match u.compute_status() {
            "active" => active += 1,
            "expired" => expired += 1,
            "on_hold" => on_hold += 1,
            _ => {}
        }
    }
    fmt_go(
        t(lang, "Bot users summary"),
        &[
            &sf.users.len().to_string(),
            &active.to_string(),
            &on_hold.to_string(),
            &expired.to_string(),
        ],
    )
}

/// Статус одного юзера для /status (Go: userStatusText).
fn user_status_text(u: &User, lang: Lang) -> String {
    let mut b = String::new();
    b.push_str(&format!("{}: {}\n", t(lang, "users.status"), u.compute_status()));
    if let Some(ts) = parse_ts(&u.expires_at) {
        b.push_str(&format!("{}: {}\n", t(lang, "users.expires"), fmt_human(ts)));
    }
    if u.data_limit > 0 {
        b.push_str(&format!(
            "{}: {} / {}\n",
            t(lang, "bot.traffic"),
            human_bytes(u.used_traffic),
            human_bytes(u.data_limit)
        ));
    }
    if u.awg_rx_bytes + u.awg_tx_bytes > 0 {
        b.push_str(&format!(
            "AWG: {} {}\n",
            human_bytes(u.awg_rx_bytes),
            human_bytes(u.awg_tx_bytes)
        ));
    }
    b.trim_end_matches('\n').to_string()
}

/// Порт Go humanBytes.
pub fn human_bytes(n: i64) -> String {
    const UNIT: i64 = 1024;
    if n < UNIT {
        return format!("{n} B");
    }
    let mut div = UNIT;
    let mut exp = 0usize;
    let mut m = n / UNIT;
    while m >= UNIT {
        m /= UNIT;
        div *= UNIT;
        exp += 1;
    }
    format!("{:.1} {}iB", n as f64 / div as f64, "KMGTPE".as_bytes()[exp] as char)
}

// ─── Notify-цикл (Go notify.go) ─────────────────────────────────────────────

/// Чистое ядро тика: дедлайны активации + предупреждения об истечении.
/// Мутирует стор (expires_at, expiry_notified_at, audit) и возвращает
/// (chat_id, текст) для отправки; 0 = notify chat оператора (заменяет
/// вызывающий). `now` — unix-секунды.
pub fn tick_users(sf: &mut StoreFile, now: i64) -> Vec<(i64, String)> {
    let lang = lang_of(sf);
    let mut out = Vec::new();
    // audit-записи пишем после цикла (u заимствует sf.users).
    let mut audits: Vec<(String, String)> = Vec::new();
    for u in sf.users.iter_mut() {
        // 1. start_on_first_use: дедлайн прошёл без первого fetch → истёк.
        // Go: скип если уже expired-by-date не наступил (expires в будущем).
        if s(&u.expire_strategy) == crate::model::EXPIRE_START_ON_FIRST_USE
            && !crate::model::is_set(&u.first_use_at)
        {
            if let Some(_deadline) = parse_ts(&u.activation_deadline) {
                let still_valid = match parse_ts(&u.expires_at) {
                    Some(exp) => now <= exp.unix_timestamp(),
                    None => false,
                };
                if !still_valid {
                    let (uid, dl) = (u.id.clone(), s(&u.activation_deadline).to_string());
                    u.expires_at = Some(dl.clone());
                    audits.push((uid, dl));
                }
            }
        }

        // 2. Предупреждение об истечении (окно 72ч, одно на ExpiresAt).
        if u.compute_status() != "active" {
            continue;
        }
        let Some(exp) = parse_ts(&u.expires_at) else { continue };
        let left = exp.unix_timestamp() - now;
        if left <= 0 || left > EXPIRY_WINDOW_SECS {
            continue;
        }
        // Уже предупреждали об ЭТОМ ExpiresAt? (оператор продлил —
        // ExpiresAt сдвинулся, сравнение разъедется — предупредим заново).
        if let Some(notified) = parse_ts(&u.expiry_notified_at) {
            if notified.unix_timestamp() > exp.unix_timestamp() - EXPIRY_WINDOW_SECS {
                continue;
            }
        }
        let hours = ((left as f64 / 3600.0) + 0.5) as i64;
        let name = u.name.clone();
        let exp_s = fmt_human(exp);
        let user_msg = fmt_go(t(lang, "Bot expiry warning user"), &[&exp_s]);
        if let Some(nid) = u.telegram_id {
            out.push((nid, user_msg));
        }
        u.expiry_notified_at = Some(now_rfc3339());
        out.push((0, fmt_go(t(lang, "Bot expiry warning"), &[&name, &exp_s, &hours.to_string()])));
    }
    for (uid, dl) in &audits {
        write_audit(sf, "activation-deadline-expired", uid, &format!(r#"{{"deadline":"{dl}"}}"#));
    }
    out
}

/// Часовой цикл уведомлений (Go: notifyLoop). Тик сразу на старте — рестарт
/// не оставляет дыру >1ч.
async fn notify_loop(st: Arc<BotState>, bot: Bot) {
    let mut interval = tokio::time::interval(NOTIFY_EVERY);
    loop {
        interval.tick().await;
        let mut sf = st.load();
        let mut msgs = tick_users(&mut sf, now_unix());
        st.save(&sf);
        let notify = st.cfg.notify_chat_id;
        for (chat, _text) in msgs.iter_mut() {
            if *chat == 0 {
                *chat = notify;
            }
        }
        for (chat, text) in msgs {
            if chat == 0 {
                continue;
            }
            if let Err(e) = bot.send_message(ChatId(chat), text).await {
                eprintln!("bot: send to {chat}: {e}");
            }
        }
    }
}

// ─── Запуск ─────────────────────────────────────────────────────────────────

/// Спавн бота на ОТДЕЛЬНОМ std::thread с собственным runtime.
/// Живой баг n1: teloxide 0.14 dispatch() внутри чужого tokio-runtime делает
/// std::thread::scope + вложенный runtime и вешает весь сервис (CPU idle,
/// axum не отвечает). Дедикат-поток изолирует рантаймы; стор и write_lock
/// шарятся через Arc (Send+Sync).
pub fn spawn(st: BotState) {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("bot runtime");
        rt.block_on(run(Arc::new(st)));
    });
}

/// Точка входа бота: проверка токена (getMe), notify-цикл, диспетчер команд.
pub async fn run(st: Arc<BotState>) {    let token = s(&st.cfg.token).trim().to_string();
    if token.is_empty() {
        return;
    }
    let bot = Bot::new(token);
    if let Err(e) = bot.get_me().await {
        eprintln!("bot: токен отклонён: {e}");
        return;
    }
    let st2 = st.clone();
    let bot2 = bot.clone();
    tokio::spawn(notify_loop(st2, bot2));
    eprintln!("telegram bot started");
    let handler = Update::filter_message().endpoint(move |bot: Bot, msg: Message| {
        let st = st.clone();
        async move {
            // Каналы без from пропускаем (Go: msg.From == nil).
            let Some(from) = msg.from.as_ref() else { return respond(()) };
            let chat = msg.chat.id.0;
            let from_id = from.id.0 as i64;
            let text = msg.text().unwrap_or_default().trim().to_string();
            if let Some(reply) = handle_text(&st, from_id, chat, &text).await {
                let _ = bot.send_message(ChatId(chat), reply).await;
            }
            respond(())
        }
    });
    Dispatcher::builder(bot, handler).build().dispatch().await;
}

/// Конфиг готов к запуску? (enabled + непустой токен) → клон конфига.
pub fn cfg_ready(cfg: &Option<TelegramBotConfig>) -> Option<TelegramBotConfig> {
    let cfg = cfg.as_ref()?;
    (cfg.enabled && !s(&cfg.token).trim().is_empty()).then(|| cfg.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{List, UTILITY_CADDY};

    fn state(dir: &tempfile::TempDir) -> BotState {
        BotState {
            store_path: dir.path().join("store.json"),
            write_lock: Arc::new(Mutex::new(())),
            cfg: TelegramBotConfig::default(),
        }
    }

    const RU: Lang = Lang("ru");

    fn user(expire_strategy: &str, expires_in: i64) -> User {
        User {
            id: "u1".into(),
            name: "alice".into(),
            active: true,
            expire_strategy: Some(expire_strategy.into()),
            expires_at: Some(
                OffsetDateTime::from_unix_timestamp(now_unix() + expires_in)
                    .unwrap()
                    .format(&Rfc3339)
                    .unwrap(),
            ),
            ..Default::default()
        }
    }

    #[test]
    fn fmt_go_replaces_in_order() {
        assert_eq!(fmt_go("a %s b %s c", &["1", "2"]), "a 1 b 2 c");
        assert_eq!(fmt_go("id %d", &["42"]), "id 42");
        assert_eq!(fmt_go("no args", &[]), "no args");
        // % внутри ДАННЫХ не съедает плейсхолдеры (live-баг: df «25%»)
        assert_eq!(
            fmt_go("RAM: %s диск: %s awg: %s", &["512", "25%", "active"]),
            "RAM: 512 диск: 25% awg: active"
        );
        assert_eq!(fmt_go("100% ok %s", &["x"]), "100% ok x");
    }

    #[test]
    fn human_bytes_port() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.0 KiB");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(human_bytes(1024 * 1024 * 3), "3.0 MiB");
    }

    #[test]
    fn expiry_warns_once_per_instant() {
        let mut sf = StoreFile::new();
        let mut u = user(crate::model::EXPIRE_FIXED_DATE, 3600); // 1ч
        u.telegram_id = Some(555);
        sf.users.0.push(u);
        let msgs = tick_users(&mut sf, now_unix());
        assert_eq!(msgs.len(), 2, "юзеру (555) + notify chat (0)");
        assert_eq!(msgs[0].0, 555);
        assert_eq!(msgs[1].0, 0, "notify chat — маркер 0");
        assert!(sf.users[0].expiry_notified_at.is_some());
        // второй тик — тишина (уже предупреждали)
        assert!(tick_users(&mut sf, now_unix()).is_empty());
    }

    #[test]
    fn expiry_unbound_notifies_operator_only() {
        let mut sf = StoreFile::new();
        sf.users.0.push(user(crate::model::EXPIRE_FIXED_DATE, 3600));
        let msgs = tick_users(&mut sf, now_unix());
        assert_eq!(msgs.len(), 1, "только notify chat");
        assert_eq!(msgs[0].0, 0);
    }

    #[test]
    fn expiry_far_or_past_silent() {
        let mut sf = StoreFile::new();
        sf.users.0.push(user(crate::model::EXPIRE_FIXED_DATE, 100 * 3600));
        assert!(tick_users(&mut sf, now_unix()).is_empty(), ">72ч — тишина");
        let mut sf = StoreFile::new();
        sf.users.0.push(user(crate::model::EXPIRE_FIXED_DATE, -3600));
        assert!(tick_users(&mut sf, now_unix()).is_empty(), "истёк — тишина");
    }

    #[test]
    fn deadline_enforcement_expires_user() {
        let mut u = user(crate::model::EXPIRE_START_ON_FIRST_USE, 0);
        u.first_use_at = None;
        u.expires_at = None;
        u.activation_deadline = Some(
            OffsetDateTime::from_unix_timestamp(now_unix() - 100)
                .unwrap()
                .format(&Rfc3339)
                .unwrap(),
        );
        let mut sf = StoreFile::new();
        sf.users.0.push(u);
        tick_users(&mut sf, now_unix());
        assert_eq!(
            sf.users[0].expires_at,
            sf.users[0].activation_deadline,
            "ExpiresAt := ActivationDeadline"
        );
        assert!(sf.audit_logs.0.iter().any(|a| a.action == "activation-deadline-expired"));
    }

    #[test]
    fn deadline_respected_while_still_valid() {
        // Go: expires_at в будущем → скип (юзер ещё жив по дате).
        let mut u = user(crate::model::EXPIRE_START_ON_FIRST_USE, 0);
        u.activation_deadline = Some(
            OffsetDateTime::from_unix_timestamp(now_unix() - 100)
                .unwrap()
                .format(&Rfc3339)
                .unwrap(),
        );
        let future = OffsetDateTime::from_unix_timestamp(now_unix() + 5000)
            .unwrap()
            .format(&Rfc3339)
            .unwrap();
        u.expires_at = Some(future.clone());
        let mut sf = StoreFile::new();
        sf.users.0.push(u);
        tick_users(&mut sf, now_unix());
        assert_eq!(sf.users[0].expires_at, Some(future), "не перезаписан");
    }

    #[test]
    fn bind_limiter_window() {
        let now = 1_000_000u64;
        assert!(bind_allowed_core(&[], now));
        let five: Vec<u64> = (0..5).map(|i| now - i).collect();
        assert!(!bind_allowed_core(&five, now), "5 фейлов — отказ");
        let stale: Vec<u64> = (0..5)
            .map(|i| now - BIND_FAIL_WINDOW_SECS - i as u64 - 1)
            .collect();
        assert!(bind_allowed_core(&stale, now), "старые фейлы за окном");
    }

    #[test]
    fn start_hint_and_unknown_code() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        let reply = handle_start(&st, &st.load(), 424242, "");
        assert!(reply.contains("424242"), "подсказка содержит Telegram ID");
        let reply = handle_start(&st, &st.load(), 424243, "deadbeef");
        assert_eq!(reply, t(RU, "Bot code not found"));
    }

    #[test]
    fn bind_flow_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        // оператор: /link alice
        let mut sf = StoreFile::new();
        sf.users.0.push(User { id: "u1".into(), name: "alice".into(), active: true, ..Default::default() });
        st.save(&sf);
        let reply = handle_link(&st, &st.load(), "alice");
        let code = reply
            .split_whitespace()
            .filter(|w| w.len() == 32 && w.chars().all(|c| c.is_ascii_hexdigit()))
            .next()
            .expect("код 16 байт hex в ответе")
            .to_string();
        // юзер: /start <код> в пределах TTL → привязан
        let reply = handle_start(&st, &st.load(), 777, &code);
        assert!(reply.contains("alice"), "привязка: {reply}");
        let sf = st.load();
        assert_eq!(sf.users[0].telegram_id, Some(777));
        assert!(sf.users[0].telegram_bind_code.is_none());
        assert!(sf.audit_logs.0.iter().any(|a| a.action == "telegram-bind"));
    }

    #[test]
    fn bind_code_ttl_expired() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        let mut sf = StoreFile::new();
        let old = OffsetDateTime::from_unix_timestamp(now_unix() - BIND_CODE_TTL_SECS - 60)
            .unwrap()
            .format(&Rfc3339)
            .unwrap();
        sf.users.0.push(User {
            id: "u1".into(),
            name: "alice".into(),
            active: true,
            telegram_bind_code: Some("ABC123".into()),
            telegram_bind_code_at: Some(old),
            ..Default::default()
        });
        st.save(&sf);
        let reply = handle_start(&st, &st.load(), 777, "ABC123");
        assert_eq!(reply, t(RU, "Bot code not found"), "код старше TTL");
        assert_eq!(st.load().users[0].telegram_id, None);
    }

    #[tokio::test]
    async fn bot_subscription_management() {
        let dir = tempfile::tempdir().unwrap();
        let mut st = state(&dir);
        st.cfg.admin_ids = List(vec![1]);
        let mut sf = StoreFile::new();
        sf.users.0.push(User {
            id: "u1".into(),
            name: "alice".into(),
            active: true,
            ..Default::default()
        });
        st.save(&sf);

        // /user: карточка + минт токена подписки (Rule 5)
        let reply = handle_text(&st, 1, 1, "/user alice").await.unwrap();
        assert!(reply.contains("alice"), "карточка юзера");
        assert!(reply.contains("не найден") == false);
        let tok = st.load().users[0].subscription_token.clone();
        let tok = s(&tok);
        assert!(!tok.is_empty(), "токен подписки выдан");
        // повтор — тот же токен (Rule 5)
        let _ = handle_text(&st, 1, 1, "/user alice").await;
        assert_eq!(s(&st.load().users[0].subscription_token), tok);

        // /extend: 30 дней от now
        let before = now_unix();
        let reply = handle_text(&st, 1, 1, "/extend alice 30").await.unwrap();
        assert!(reply.contains("30") && reply.contains("alice"), "{reply}");
        let exp = parse_ts(&st.load().users[0].expires_at).unwrap().unix_timestamp();
        assert!((exp - (before + 30 * 86_400)).abs() < 120, "expires = now+30d");
        // /extend без дней → usage
        assert!(handle_text(&st, 1, 1, "/extend alice").await.unwrap().contains("extend"));

        // /disable → active=false; /enable → true; аудиты записаны
        let _ = handle_text(&st, 1, 1, "/disable alice").await;
        assert!(!st.load().users[0].active);
        let _ = handle_text(&st, 1, 1, "/enable alice").await;
        assert!(st.load().users[0].active);
        let sf = st.load();
        let actions: Vec<&str> = sf.audit_logs.iter().map(|a| a.action.as_str()).collect();
        assert!(actions.contains(&"bot-extend") && actions.contains(&"bot-disable") && actions.contains(&"bot-enable"));

        // не-админ: /user не выполняется → help
        let dir2 = tempfile::tempdir().unwrap();
        let st2 = state(&dir2);
        let reply = handle_text(&st2, 1, 1, "/user alice").await;
        assert_eq!(reply, Some(t(RU, "Bot help").to_string()));
    }

    #[tokio::test]
    async fn bot_node_commands_usage_and_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let mut st = state(&dir);
        st.cfg.admin_ids = List(vec![1]);
        let mut sf = StoreFile::new();
        sf.node_infos.0.push(crate::model::NodeInfo {
            host: crate::model::Host { id: "n1".into(), addr: "1.2.3.4:22".into(), ..Default::default() },
            ..Default::default()
        });
        st.save(&sf);
        // без аргумента → usage
        assert!(handle_text(&st, 1, 1, "/server").await.unwrap().contains("нода"));
        assert!(handle_text(&st, 1, 1, "/restart").await.unwrap().contains("нода"));
        assert!(handle_text(&st, 1, 1, "/apply").await.unwrap().contains("нода"));
        // /apply на несуществующую ноду → ошибка ядра (не found → loud)
        let reply = handle_text(&st, 1, 1, "/apply n1").await.unwrap();
        assert!(reply.contains("n1"), "apply-отчёт с нодой: {reply}");
        // lookup по адресу: /server 1.2.3.4 → SSH не пройдет (фейк-адрес),
        // но lookup найдёт ноду → отчёт с id
        // (реальный SSH-прогон на n1 — в live-тестах)
    }

    /// LIVE: бот-команды нод (/server, /restart, /apply) на реальной ноде.
    /// cargo test bot::tests::live_bot_node_commands -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn live_bot_node_commands() {
        let store_path = match std::env::var("ANGRY_LIVE_STORE") {
            Ok(p) if !p.is_empty() => PathBuf::from(p),
            _ => {
                eprintln!("SKIP: ANGRY_LIVE_STORE не задан");
                return;
            }
        };
        let st = BotState {
            store_path,
            write_lock: Arc::new(Mutex::new(())),
            cfg: TelegramBotConfig::default(),
        };
        let sf = st.load();
        // /server: живой статус
        let rep = server_report(&st, &sf, "144.31").await;
        println!("── /server ──\n{rep}");
        assert!(
            (rep.contains("аптайм") || rep.contains("uptime")) && rep.contains("sing-box"),
            "server report: {rep}"
        );
        // /restart: реальный рестарт (тестовая нода — безопасно)
        let rep2 = node_restart_cmd(&st, &sf, "144.31").await;
        println!("── /restart ──\n{rep2}");
        assert!(rep2.contains("sing-box: active"), "restart верифицирован: {rep2}");
        // /apply: merged из стора (= кнопка UI, идемпотентно)
        let rep3 = node_apply_cmd(&st, "144.31").await;
        println!("── /apply ──\n{rep3}");
        assert!(
            (rep3.contains("merged применён") || rep3.contains("merged applied"))
                && !rep3.contains("ошибка")
                && !rep3.contains("failed"),
            "apply ok: {rep3}"
        );
    }

    #[tokio::test]
    async fn admin_gated_commands() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        // не админ: /link не выполняется → помощь по умолчанию? Нет: arm с
        // guard не матчится → fallthrough → help.
        let reply = handle_text(&st, 1, 1, "/link alice").await;
        assert_eq!(reply, Some(t(RU, "Bot help").to_string()));
        // админ: уходит в handle_link → usage (пустой arg)
        let mut st_admin = state(&dir);
        st_admin.cfg.admin_ids = List(vec![1]);
        let reply = handle_text(&st_admin, 1, 1, "/link").await;
        assert_eq!(reply, Some(t(RU, "Bot link usage").to_string()));
    }

    #[test]
    fn admins_hot_reload_from_store() {
        // Админы читаются из СТОРА на каждом обращении (настройки применились
        // без перезапуска бота).
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        let mut sf = StoreFile::new();
        sf.settings = Some(crate::model::PanelSettings {
            telegram_bot: Some(TelegramBotConfig {
                enabled: true,
                admin_ids: List(vec![42]),
                ..Default::default()
            }),
            ..Default::default()
        });
        st.save(&sf);
        assert!(st.is_admin(&sf, 42));
        assert!(!st.is_admin(&sf, 1), "не в списке — не админ");
        // в сторе нет бота → fallback на стартовый cfg
        let sf_empty = StoreFile::new();
        assert!(!st.is_admin(&sf_empty, 42));
    }

    #[test]
    fn config_links_from_caddy_nodes() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(&dir);
        let mut sf = StoreFile::new();
        sf.users.0.push(User {
            id: "u1".into(),
            name: "alice".into(),
            active: true,
            subscription_token: Some("tok".into()),
            telegram_id: Some(777),
            ..Default::default()
        });
        let mut n = crate::model::NodeInfo::default();
        n.host.id = "n1".into();
        n.tls_domain = Some("vpn.example.com".into());
        n.utilities.0.push(crate::model::UtilityState {
            name: UTILITY_CADDY.into(),
            installed: true,
            ..Default::default()
        });
        sf.node_infos.0.push(n);
        st.save(&sf);
        let reply = handle_config(&st, &st.load(), 777);
        assert!(reply.contains("https://vpn.example.com/sub/tok"), "{reply}");
    }
}

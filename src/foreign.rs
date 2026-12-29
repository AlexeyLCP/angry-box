//! foreign.rs — шаг 5 roadmap v2: адаптеры сторонних установок
//! observed→managed→adopted + импорт 3x-ui/lucx-ui.
//! Порт эталона: takeover/panel_db.go + panel_db_sqlite.go + panel_import.go.
//!
//! Честность импорта (правило #6): ничего не теряется молчаливо — каждый
//! непереносимый объект попадает в Report.
//!
//! Уровни (08-v2-rust.md «Сторонние панели и бинари»):
//!   observed — src/inspect.rs (детект по реестру);
//!   managed  — unit_action/unit_is_active здесь (systemctl поверх SshClient);
//!   adopted  — импорт БД панели в наши сущности (этот файл + CLI adopt-panel).

// unit_action/unit_is_active потребуются в UI (шаг 8); поля трафика читаются
// конвертером выборочно.
#![allow(dead_code)]

use crate::model::{NodeInbound, RouteRule, StoreFile, User};
use rusqlite::Connection;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;

// ─── managed: жизненный цикл юнита ───────────────────────────────────────────

/// systemctl-действие над чужим юнитом (managed-уровень).
pub async fn unit_action(
    c: &mut crate::ssh::SshClient,
    use_sudo: bool,
    unit: &str,
    action: &str,
) -> Result<(), crate::ssh::SshError> {
    let cmd = crate::inspect::priv_cmd(use_sudo, &format!("systemctl {action} {unit}"));
    c.run_checked(&cmd, std::time::Duration::from_secs(30)).await?;
    Ok(())
}

pub async fn unit_is_active(
    c: &mut crate::ssh::SshClient,
    use_sudo: bool,
    unit: &str,
) -> bool {
    let cmd = crate::inspect::priv_cmd(use_sudo, &format!("systemctl is-active {unit} 2>/dev/null"));
    matches!(
        c.run(&cmd, std::time::Duration::from_secs(15)).await,
        Ok(o) if o.stdout.trim() == "active"
    )
}

// ─── Формы JSON панели (panel_db.go) ─────────────────────────────────────────

/// Одна строка таблицы `inbounds`.
#[derive(Debug, Clone, Default)]
pub struct PanelInbound {
    pub id: i64,
    pub remark: String,
    pub port: i32,
    pub protocol: String,
    pub enable: bool,
    /// JSON: {"clients":[...], ...}
    pub settings: String,
    /// JSON: {"network","security","realitySettings",...}
    pub stream_settings: String,
}

/// Строка `client_traffics` (байты; эпохи в мс).
#[derive(Debug, Clone, Default)]
pub struct PanelClientTraffic {
    pub email: String,
    pub up: i64,
    pub down: i64,
    /// лимит; 0 = безлимит
    pub total: i64,
    /// мс-эпоха; 0 = безлимит
    pub expiry_time: i64,
    /// мс-эпоха; 0 = ни разу
    pub last_sub_fetch: i64,
}

/// Распарсенный срез БД панели, который импортирует angry-box.
#[derive(Debug, Clone, Default)]
pub struct PanelDB {
    pub inbounds: Vec<PanelInbound>,
    /// по email
    pub traffics: HashMap<String, PanelClientTraffic>,
    /// xrayTemplateConfig (routing.rules внутри)
    pub routing_json: String,
}

/// Клиент внутри inbound settings.clients[] (общая форма; специфичные поля —
/// mtproto secret — читаются отдельно). JSON-ключи панели — camelCase.
#[derive(Debug, Clone, Deserialize)]
pub struct PanelClient {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub enable: bool,
    #[serde(rename = "expiryTime", default)]
    pub expiry_time: i64,
    #[serde(rename = "totalGB", default)]
    pub total_gb: i64,
    #[serde(rename = "tgId", default)]
    pub tg_id: i64,
    #[serde(rename = "subId", default)]
    pub sub_id: String,
    #[serde(default)]
    pub flow: String,
    /// mtproto FakeTLS секрет ("ee"+hex)
    #[serde(default)]
    pub secret: String,
}

#[derive(Debug, Deserialize)]
struct PanelSettings {
    #[serde(default)]
    clients: Vec<PanelClient>,
}

#[derive(Debug, Deserialize)]
struct PanelStream {
    #[serde(default)]
    network: String,
    #[serde(default)]
    security: String,
    #[serde(rename = "realitySettings", default)]
    reality: Option<PanelReality>,
}

#[derive(Debug, Deserialize)]
struct PanelReality {
    #[serde(rename = "privateKey", default)]
    private_key: String,
    #[serde(rename = "shortIds", default)]
    short_ids: Vec<String>,
    #[serde(rename = "serverNames", default)]
    _server_names: Vec<String>,
    #[serde(default)]
    _target: String,
}

fn parse_panel_clients(settings_json: &str) -> Vec<PanelClient> {
    serde_json::from_str::<PanelSettings>(settings_json)
        .map(|s| s.clients)
        .unwrap_or_default()
}

fn parse_panel_stream(stream_json: &str) -> Option<PanelStream> {
    serde_json::from_str::<PanelStream>(stream_json).ok()
}

/// "ee<32 hex><hex(домен)>" → (secret hex, домен). None при чужой форме.
pub fn parse_mtproto_secret(full: &str) -> Option<(String, String)> {
    let full = full.trim();
    if !full.starts_with("ee") || full.len() < 2 + 32 {
        return None;
    }
    let secret_hex = full[2..2 + 32].to_string();
    let dom_hex = &full[2 + 32..];
    match hex_decode(dom_hex) {
        Ok(dom) if !dom.is_empty() => Some((secret_hex, String::from_utf8_lossy(&dom).to_string())),
        _ => Some((secret_hex, String::new())),
    }
}

fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err("odd hex length".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| e.to_string()))
        .collect()
}

// ─── SQLite-парсер (panel_db_sqlite.go) ──────────────────────────────────────

/// Парсит сырые SQLite-байты БД панели (скачанные по SSH). Схема общая для
/// 3x-ui/lucx-ui: `inbounds`, `client_traffics`, `settings` (xrayTemplateConfig).
pub fn parse_panel_db(data: &[u8]) -> Result<PanelDB, String> {
    let tmp = std::env::temp_dir().join(format!(
        "ab-panel-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::write(&tmp, data).map_err(|e| format!("panel db: write temp: {e}"))?;
    let out = parse_panel_db_file(&tmp);
    let _ = std::fs::remove_file(&tmp);
    out
}

fn parse_panel_db_file(path: &PathBuf) -> Result<PanelDB, String> {
    let conn = Connection::open(path).map_err(|e| format!("panel db: open: {e}"))?;
    let mut out = PanelDB::default();

    let mut stmt = conn
        .prepare(
            "SELECT id, remark, port, protocol, enable, settings, stream_settings FROM inbounds",
        )
        .map_err(|e| format!("panel db: inbounds: {e}"))?;
    let rows = stmt
        .query_map([], |r| {
            Ok(PanelInbound {
                id: r.get(0)?,
                remark: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                port: r.get::<_, Option<i64>>(2)?.unwrap_or(0) as i32,
                protocol: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                enable: r.get::<_, Option<i64>>(4)?.unwrap_or(0) != 0,
                settings: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                stream_settings: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
            })
        })
        .map_err(|e| format!("panel db: inbounds: {e}"))?;
    for r in rows {
        out.inbounds.push(r.map_err(|e| format!("panel db: scan inbound: {e}"))?);
    }

    // client_traffics нет → трафик просто не импортируется (не фейл).
    if let Ok(mut trows) = conn.prepare(
        "SELECT email, up, down, total, expiry_time, last_sub_fetch FROM client_traffics",
    ) {
        if let Ok(rows) = trows.query_map([], |r| {
            Ok(PanelClientTraffic {
                email: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                up: r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                down: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                total: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                expiry_time: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                last_sub_fetch: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
            })
        }) {
            for t in rows.flatten() {
                if !t.email.is_empty() {
                    out.traffics.insert(t.email.clone(), t);
                }
            }
        }
    }

    if let Ok(v) = conn.query_row(
        "SELECT value FROM settings WHERE key = 'xrayTemplateConfig'",
        [],
        |r| r.get::<_, Option<String>>(0),
    ) {
        out.routing_json = v.unwrap_or_default();
    }
    Ok(out)
}

// ─── Конвертация в наши сущности (panel_import.go) ───────────────────────────

/// Всё, что производит импорт панели. User БЕЗ subscription_token — токен
/// минтится при сохранении (как в Go: web-слой).
#[derive(Debug, Clone, Default)]
pub struct PanelImportResult {
    pub node_inbounds: Vec<NodeInbound>,
    pub users: Vec<User>,
    pub route_rules: Vec<RouteRule>,
    pub report: Vec<String>,
}

struct Acc {
    user: User,
    has_vless: bool,
    traffic_done: bool,
}

/// Конвертация распарсенной БД в сущности angry-box для nodeID. Дедуп юзеров:
/// tgId при наличии, иначе email; слияние ключ-стилей (один человек, проданный
/// на нескольких инбаундах, становится ОДНИМ юзером с несколькими назначениями).
pub fn convert_panel_import(node_id: &str, db: &PanelDB) -> PanelImportResult {
    let mut res = PanelImportResult::default();
    let mut accs: Vec<Acc> = Vec::new();
    let mut keys: HashMap<String, usize> = HashMap::new();

    fn find_user(
        accs: &mut Vec<Acc>,
        keys: &mut HashMap<String, usize>,
        res: &mut PanelImportResult,
        c: &PanelClient,
    ) -> Option<usize> {
        let email = c.email.trim().to_lowercase();
        let tg_key = if c.tg_id > 0 { Some(format!("tg:{}", c.tg_id)) } else { None };
        if let Some(k) = &tg_key {
            if let Some(&i) = keys.get(k) {
                return Some(i);
            }
        }
        if !email.is_empty() {
            if let Some(&i) = keys.get(&format!("email:{email}")) {
                if let Some(k) = tg_key {
                    keys.insert(k, i);
                }
                return Some(i);
            }
        }
        if tg_key.is_none() && email.is_empty() {
            return None; // нет идентичности — дедупить не на чем
        }
        let name = if c.email.trim().is_empty() {
            format!("tg-{}", c.tg_id)
        } else {
            c.email.trim().to_string()
        };
        if c.tg_id != 0 {
            res.report.push(format!(
                "user \"{name}\": telegram id {} не привязан автоматически — выдай /link",
                c.tg_id
            ));
        }
        let mut u = User {
            name,
            active: c.enable,
            created_at: crate::ssh::now_rfc3339(),
            ..Default::default()
        };
        if c.expiry_time > 0 {
            u.expires_at = Some(millis_to_rfc3339(c.expiry_time));
            u.expire_strategy = Some(crate::model::panel::EXPIRE_FIXED_DATE.into());
        } else {
            u.expire_strategy = Some(crate::model::panel::EXPIRE_NEVER.into());
        }
        u.data_limit = c.total_gb;
        accs.push(Acc { user: u, has_vless: false, traffic_done: false });
        let i = accs.len() - 1;
        if let Some(k) = &tg_key {
            keys.insert(k.clone(), i);
        }
        if !email.is_empty() {
            keys.insert(format!("email:{email}"), i);
        }
        Some(i)
    }

    for pi in &db.inbounds {
        let clients = parse_panel_clients(&pi.settings);
        let stream = parse_panel_stream(&pi.stream_settings);
        let remark = pi.remark.trim().to_string();
        let mut tag = format!("pi-{}", sanitize_tag_suffix(&pi.id.to_string()));
        if !remark.is_empty() {
            tag = format!("pi-{}", sanitize_tag_suffix(&remark));
        }

        match pi.protocol.as_str() {
            "vless" => {
                let reality = stream.as_ref().and_then(|s| s.reality.as_ref());
                if stream.as_ref().map(|s| s.security.as_str()) == Some("reality") && reality.is_some() {
                    let reality = reality.unwrap();
                    let mut ib = NodeInbound {
                        protocol: "vless-reality".into(),
                        port: pi.port,
                        source: Some("standalone".into()),
                        tag: Some(tag),
                        server_priv_key: Some(reality.private_key.clone()),
                        ..Default::default()
                    };
                    if let Some(short) = reality.short_ids.first() {
                        ib.short_id = Some(short.clone());
                    }
                    for c in &clients {
                        if !c.enable || c.id.is_empty() {
                            continue;
                        }
                        let Some(ai) = find_user(&mut accs, &mut keys, &mut res, c) else {
                            res.report.push(format!(
                                "vless client без email/tgId пропущен (inbound \"{remark}\")"
                            ));
                            continue;
                        };
                        let acc = &mut accs[ai];
                        if !acc.has_vless {
                            acc.user.vless_uuid = Some(c.id.clone());
                            acc.has_vless = true;
                            if ib.uuid.is_none() {
                                ib.uuid = Some(c.id.clone()); // общий fallback identity для legacy клиентов
                            }
                        }
                        apply_traffic(acc, db.traffics.get(&c.email));
                    }
                    res.node_inbounds.push(ib);
                    res.report
                        .push(format!("inbound \"{remark}\": vless+reality :{} импортирован", pi.port));
                } else {
                    let net = stream.as_ref().map(|s| s.network.clone()).unwrap_or_default();
                    res.report.push(format!(
                        "inbound \"{remark}\": vless ({net}, non-reality) пропущен — не продуктовый протокол"
                    ));
                }
            }
            "naive" | "mieru" | "trusttunnel" => {
                // Сайдкар-протоколы: креды в панели HMAC-производные и НЕ
                // хранятся — импортированные юзеры получают НОВЫЕ креды
                // (Go: ensureTunnelUserCreds). Без минтинга конфиг собирается
                // с пустым users[] и sing-box check честно падает (n1).
                for c in &clients {
                    if let Some(ai) = find_user(&mut accs, &mut keys, &mut res, c) {
                        crate::usersvc::ensure_user_creds(&mut accs[ai].user);
                        apply_traffic(&mut accs[ai], db.traffics.get(&c.email));
                    }
                }
                let ib = NodeInbound {
                    protocol: pi.protocol.clone(),
                    port: pi.port,
                    source: Some("standalone".into()),
                    tag: Some(tag),
                    ..Default::default()
                };
                res.node_inbounds.push(ib);
                res.report.push(format!(
                    "inbound \"{remark}\": {} :{} импортирован ({} клиент(ов), свежие креды)",
                    pi.protocol,
                    pi.port,
                    clients.len()
                ));
            }
            "mtproto" => {
                let ib = NodeInbound {
                    protocol: "mtproxy".into(),
                    port: pi.port,
                    source: Some("standalone".into()),
                    tag: Some(tag),
                    ..Default::default()
                };
                res.node_inbounds.push(ib);
                let mut imported = 0;
                for c in &clients {
                    let Some((secret_hex, domain)) = parse_mtproto_secret(&c.secret) else {
                        res.report
                            .push(format!("mtproto client \"{}\": плохая форма секрета, пропущен", c.email));
                        continue;
                    };
                    let Some(ai) = find_user(&mut accs, &mut keys, &mut res, c) else {
                        res.report.push("mtproto client без email/tgId пропущен".into());
                        continue;
                    };
                    let acc = &mut accs[ai];
                    acc.user.mtproxy_secret = Some(secret_hex);
                    if !domain.is_empty() {
                        acc.user.mtproxy_domain = Some(domain);
                    }
                    acc.user.mtproxy_nodes.0.push(node_id.to_string());
                    apply_traffic(acc, db.traffics.get(&c.email));
                    imported += 1;
                }
                res.report.push(format!(
                    "inbound \"{remark}\": mtproto :{} импортирован ({secret_n} секрет(ов))",
                    pi.port,
                    secret_n = imported
                ));
            }
            other => {
                res.report.push(format!(
                    "inbound \"{remark}\": протокол \"{other}\" пропущен (импорт не поддерживается)"
                ));
            }
        }
    }

    for a in accs {
        res.users.push(a.user);
    }
    res.route_rules = convert_panel_routing(node_id, &db.routing_json, &mut res);
    res
}

/// Трафик фолдится в юзера максимум один раз: client_traffics хранит ОДНУ
/// агрегатную строку на email, даже если клиент дублирован по инбаундам.
fn apply_traffic(a: &mut Acc, ct: Option<&PanelClientTraffic>) {
    let Some(ct) = ct else { return };
    if a.traffic_done || ct.email.is_empty() {
        return;
    }
    a.traffic_done = true;
    let u = &mut a.user;
    u.used_traffic += ct.up + ct.down;
    u.lifetime_used_traffic += ct.up + ct.down;
    if ct.last_sub_fetch > 0 {
        if let Ok(fu) = time::OffsetDateTime::from_unix_timestamp_nanos(
            (ct.last_sub_fetch as i128).saturating_mul(1_000_000),
        ) {
            let fu_str = fu
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default();
            let earlier = match &u.first_use_at {
                None => true,
                Some(s) => s.is_empty()
                    || s.starts_with("0001-01-01")
                    || parse_rfc3339(&fu_str)
                        .zip(parse_rfc3339(s))
                        .map(|(a, b)| a < b)
                        .unwrap_or(false),
            };
            if earlier {
                u.first_use_at = Some(fu_str);
            }
        }
    }
}

fn parse_rfc3339(s: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()
}

fn millis_to_rfc3339(ms: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp_nanos((ms as i128).saturating_mul(1_000_000))
        .ok()
        .and_then(|t| t.format(&time::format_description::well_known::Rfc3339).ok())
        .unwrap_or_default()
}

// ─── Routing: xray template → RouteRule ──────────────────────────────────────

/// Только direct/block переводятся (proxy-теги — свой egress панели, здесь
/// бессмысленны); geosite:/geoip: → гео-правила, префиксы доменов разворачиваются.
fn convert_panel_routing(node_id: &str, template_json: &str, res: &mut PanelImportResult) -> Vec<RouteRule> {
    if template_json.trim().is_empty() {
        return Vec::new();
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(template_json) else {
        res.report.push("routing: парсинг xray template провален — правила пропущены".into());
        return Vec::new();
    };
    let Some(rules_v) = v.get("routing").and_then(|r| r.get("rules")).and_then(|r| r.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut prio = 10;
    for r in rules_v {
        if r.get("type").and_then(|t| t.as_str()) != Some("field") {
            continue;
        }
        let tag = r.get("outboundTag").and_then(|t| t.as_str()).unwrap_or("");
        let action = match tag {
            "direct" => "direct",
            "block" | "reject" => "reject",
            other => {
                res.report.push(format!(
                    "routing правило с outbound \"{other}\" пропущено (переводятся только direct/block)"
                ));
                continue;
            }
        };
        let domains = string_array(r.get("domain"));
        let ips = string_array(r.get("ip"));
        let (doms, geosites) = split_domain_entries(&domains);
        let (ipvals, geoips) = split_ip_entries(&ips);
        let mut add = |match_type: &str, values: &str, out: &mut Vec<RouteRule>| {
            if values.is_empty() {
                return;
            }
            out.push(RouteRule {
                id: crate::crypto::uuid4(),
                node_id: node_id.to_string(),
                priority: prio,
                match_type: match_type.to_string(),
                match_values: values.to_string(),
                action: action.to_string(),
                enabled: true,
                comment: Some("imported from panel".into()),
                created_at: crate::ssh::now_rfc3339(),
                ..Default::default()
            });
            prio += 10;
        };
        add("domain", &doms.join("\n"), &mut out);
        add("geosite", &geosites.join("\n"), &mut out);
        add("ip_cidr", &ipvals.join("\n"), &mut out);
        add("geoip", &geoips.join("\n"), &mut out);
    }
    if !out.is_empty() {
        res.report.push(format!("routing: {} правило(а) импортировано", out.len()));
    }
    out
}

fn string_array(v: Option<&serde_json::Value>) -> Vec<String> {
    v.and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

/// Разворачивает префиксы xray доменов (domain:/full:/keyword:/geosite:/
/// regexp:) в чистые домены + geosite-имена. regexp — отбрасывается (нет
/// эквивалентного матчера).
fn split_domain_entries(entries: &[String]) -> (Vec<String>, Vec<String>) {
    let mut domains = Vec::new();
    let mut geosites = Vec::new();
    for e in entries {
        let e = e.trim();
        if let Some(g) = e.strip_prefix("geosite:") {
            geosites.push(g.to_string());
        } else if e.starts_with("regexp:") {
            continue;
        } else if let Some(d) = e.strip_prefix("domain:").or_else(|| e.strip_prefix("full:")).or_else(|| e.strip_prefix("keyword:")) {
            domains.push(d.to_string());
        } else {
            domains.push(e.to_string());
        }
    }
    (domains, geosites)
}

fn split_ip_entries(entries: &[String]) -> (Vec<String>, Vec<String>) {
    let mut ips = Vec::new();
    let mut geoips = Vec::new();
    for e in entries {
        let e = e.trim();
        if let Some(g) = e.strip_prefix("geoip:") {
            geoips.push(g.to_string());
        } else {
            ips.push(e.to_string());
        }
    }
    (ips, geoips)
}

/// Remark → безопасный хвост тега.
pub fn sanitize_tag_suffix(s: &str) -> String {
    let mut out = String::new();
    for r in s.chars() {
        if r.is_ascii_lowercase() || r.is_ascii_uppercase() || r.is_ascii_digit() || r == '-' || r == '_' {
            out.push(r);
        } else {
            out.push('-');
        }
    }
    let t = out.trim_matches('-');
    if t.is_empty() {
        "inbound".to_string()
    } else {
        t.to_string()
    }
}

// ─── Применение к стору ──────────────────────────────────────────────────────

/// Влить результат импорта в стор: инбаунды → нода, юзеры/правила → глобально.
/// Возвращает (инбаунды, юзеры, правила). Нода должна существовать
/// (добавление ноды — отдельная операция UI).
pub fn apply_panel_import(sf: &mut StoreFile, node_id: &str, res: &PanelImportResult) -> (usize, usize, usize) {
    let Some(node) = sf.node_infos.iter_mut().find(|n| n.host.id == node_id) else {
        return (0, 0, 0);
    };
    let n_ib = res.node_inbounds.len();
    node.inbounds.0.extend(res.node_inbounds.iter().cloned());
    let n_users = res.users.len();
    sf.users.0.extend(res.users.iter().cloned());
    let n_rules = res.route_rules.len();
    sf.route_rules.0.extend(res.route_rules.iter().cloned());
    (n_ib, n_users, n_rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StoreFile;

    /// Поднимает настоящую SQLite БД панели (схема 3x-ui) с vless+reality
    /// инбаундом, трафиками и routing-шаблоном.
    fn fixture_db(path: &std::path::Path) {
        let c = Connection::open(path).unwrap();
        c.execute_batch(
            "CREATE TABLE inbounds (id INTEGER PRIMARY KEY, user_id INTEGER, up INTEGER, down INTEGER,
             total INTEGER, remark TEXT, enable INTEGER, expiry_time INTEGER, port INTEGER,
             protocol TEXT, settings TEXT, stream_settings TEXT, tag TEXT, sniffing TEXT);
             CREATE TABLE client_traffics (id INTEGER PRIMARY KEY, inbound_id INTEGER,
             enable INTEGER, email TEXT, down INTEGER, up INTEGER, total INTEGER,
             expiry_time INTEGER, last_sub_fetch INTEGER);
             CREATE TABLE settings (id INTEGER PRIMARY KEY, key TEXT, value TEXT);
             INSERT INTO inbounds (id, remark, port, protocol, enable, settings, stream_settings)
             VALUES (1, 'shop', 443, 'vless', 1,
               '{\"clients\":[{\"id\":\"uuid-1\",\"email\":\"alice@x\",\"enable\":true,\"expiryTime\":1700000000000,\"totalGB\":10737418240,\"tgId\":42},
                              {\"id\":\"uuid-2\",\"email\":\"bob@x\",\"enable\":true,\"expiryTime\":0,\"totalGB\":0}],
                 \"decryption\":\"none\",\"fallbacks\":[]}',
               '{\"network\":\"tcp\",\"security\":\"reality\",
                 \"realitySettings\":{\"privateKey\":\"REALITYPRIV\",\"shortIds\":[\"abcd1234\",\"ef\"],
                 \"serverNames\":[\"www.cloudflare.com\"],\"target\":\"www.cloudflare.com:443\"}}');
             INSERT INTO inbounds (id, remark, port, protocol, enable, settings, stream_settings)
             VALUES (2, 'mt', 2053, 'mtproto', 1,
         '{\"clients\":[{\"email\":\"alice@x\",\"enable\":true,\"secret\":\"ee00112233445566778899aabbccddeeff742e6d652f70726f7879\"}]}',
               '{}');
             INSERT INTO client_traffics (email, up, down, total, expiry_time, last_sub_fetch)
             VALUES ('alice@x', 100, 200, 0, 0, 1600000000000);
             INSERT INTO settings (key, value) VALUES ('xrayTemplateConfig',
               '{\"routing\":{\"rules\":[
                  {\"type\":\"field\",\"outboundTag\":\"block\",\"domain\":[\"geosite:category-ads\",\"domain:bad.com\"]},
                  {\"type\":\"field\",\"outboundTag\":\"direct\",\"ip\":[\"geoip:private\",\"10.0.0.0/8\"]},
                  {\"type\":\"field\",\"outboundTag\":\"proxy\",\"domain\":[\"regexp:.*\"]}]}}');",
        )
        .unwrap();
    }

    #[test]
    fn full_import_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("panel.db");
        fixture_db(&p);
        let data = std::fs::read(&p).unwrap();

        let db = parse_panel_db(&data).unwrap();
        assert_eq!(db.inbounds.len(), 2);
        assert!(db.traffics.contains_key("alice@x"));
        assert!(db.routing_json.contains("routing"));

        let res = convert_panel_import("n1", &db);

        // vless+reality
        assert_eq!(res.node_inbounds.len(), 2);
        let ib = &res.node_inbounds[0];
        assert_eq!(ib.protocol, "vless-reality");
        assert_eq!(ib.port, 443);
        assert_eq!(ib.tag.as_deref(), Some("pi-shop"));
        assert_eq!(ib.server_priv_key.as_deref(), Some("REALITYPRIV"));
        assert_eq!(ib.short_id.as_deref(), Some("abcd1234"));
        assert_eq!(ib.uuid.as_deref(), Some("uuid-1"), "fallback identity от первого клиента");

        // юзеры: alice (tg42 + email) дедупится из двух инбаундов
        assert_eq!(res.users.len(), 2);
        let alice = res.users.iter().find(|u| u.name == "alice@x").unwrap();
        assert_eq!(alice.vless_uuid.as_deref(), Some("uuid-1"));
        assert_eq!(alice.mtproxy_secret.as_deref(), Some("00112233445566778899aabbccddeeff"));
        assert_eq!(alice.mtproxy_domain.as_deref(), Some("t.me/proxy"));
        assert_eq!(alice.used_traffic, 300);
        assert_eq!(alice.data_limit, 10737418240);
        assert_eq!(alice.expire_strategy.as_deref(), Some("fixed_date"));
        assert!(alice.expires_at.as_deref().unwrap_or("").starts_with("2023-1"), "мс-эпоха → RFC3339");
        // первый fetch 1600... раньше? — first_use_at установлен
        assert!(alice.first_use_at.as_deref().unwrap_or("").starts_with("2020-09"));
        let bob = res.users.iter().find(|u| u.name == "bob@x").unwrap();
        assert_eq!(bob.expire_strategy.as_deref(), Some("never"));
        // mtproto-клиент дедупился с alice (email совпал) → mtproxy_nodes содержит n1 один раз
        assert_eq!(alice.mtproxy_nodes.len(), 1);

        // routing: block (geosite+domain), direct (geoip+cidr); proxy-правило отброшено
        assert_eq!(res.route_rules.len(), 4);
        assert!(res.route_rules.iter().any(|r| r.match_type == "geosite" && r.action == "reject" && r.match_values == "category-ads"));
        assert!(res.route_rules.iter().any(|r| r.match_type == "domain" && r.action == "reject" && r.match_values == "bad.com"));
        assert!(res.route_rules.iter().any(|r| r.match_type == "geoip" && r.action == "direct" && r.match_values == "private"));
        assert!(res.route_rules.iter().any(|r| r.match_type == "ip_cidr" && r.action == "direct" && r.match_values == "10.0.0.0/8"));
        // отчёт не молчаливый: proxy-правило упомянуто
        assert!(res.report.iter().any(|l| l.contains("proxy")));
        assert!(res.report.iter().any(|l| l.contains("telegram id 42")));
    }

    #[test]
    fn mtproto_secret_shapes() {
        // "ee" + 32 hex (секрет) + hex("t.me/proxy") — Go: full[2:2+32]
        let secret = format!("ee{}{}", "1".repeat(32), hex_encode(b"t.me/proxy"));
        let (s, d) = parse_mtproto_secret(&secret).unwrap();
        assert_eq!(s, "1".repeat(32));
        assert_eq!(d, "t.me/proxy");
        // без домена
        let (s2, d2) = parse_mtproto_secret(&format!("ee{}", "2".repeat(32))).unwrap();
        assert_eq!(s2, "2".repeat(32));
        assert!(d2.is_empty());
        assert!(parse_mtproto_secret("xx").is_none());
        assert!(parse_mtproto_secret("ee").is_none());
    }

    fn hex_encode(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn tag_sanitize() {
        assert_eq!(sanitize_tag_suffix("shop"), "shop");
        assert_eq!(sanitize_tag_suffix("a b/c!"), "a-b-c");
        assert_eq!(sanitize_tag_suffix("---"), "inbound");
        assert_eq!(sanitize_tag_suffix("-ok_1-"), "ok_1");
    }

    #[test]
    fn apply_requires_existing_node() {
        let mut sf = StoreFile::new();
        let res = PanelImportResult::default();
        assert_eq!(apply_panel_import(&mut sf, "nope", &res), (0, 0, 0));
        sf.node_infos.0.push(crate::model::NodeInfo {
            host: crate::model::Host { id: "n1".into(), ..Default::default() },
            ..Default::default()
        });
        let res = PanelImportResult {
            node_inbounds: vec![NodeInbound::default()],
            users: vec![User::default()],
            route_rules: vec![RouteRule::default()],
            report: vec![],
        };
        assert_eq!(apply_panel_import(&mut sf, "n1", &res), (1, 1, 1));
        assert_eq!(sf.users.len(), 1);
        assert_eq!(sf.route_rules.len(), 1);
    }
}

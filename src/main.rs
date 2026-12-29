//! angry-box v2 (Rust) — швейцарский нож: панель (Axum+HTMX), телеграм-бот,
//! страница подписок. Философия v2 (.agents/08-v2-rust.md): приложение —
//! единственный «мозговой центр», подключается к серверам по SSH и настраивает
//! их конфигами; на сервере нет следов оркестратора. Адресная книга локально,
//! знания о сервере обновляются при каждом подключении (inspect-on-connect).

mod applier;
mod awg;
mod awg_install;
mod bot;
mod caddy;
mod chains;
mod crypto;
mod foreign;
mod i18n;
mod inspect;
mod install;
mod model;
mod presets;
mod relay;
mod singbox;
mod ssh;
mod store;
mod subs;
mod usersvc;
mod web;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const USAGE: &str = "\
angry-box v2 (Rust)

USAGE:
    angry-box serve [--file PATH] [--addr ADDR]   панель (Axum + HTMX), дефолт 127.0.0.1:8080
    angry-box store info [--file PATH]            краткая сводка по store.json
    angry-box bot config --token T [--admin 1,2] [--notify 9] [--disable] [--file PATH]
                                                  настроить флитовый Telegram-бот
                                                  (вступает в силу при перезапуске serve)
    angry-box subs push --addr A --user U --key K [--sudo] [--file PATH]
                                                  пуш подписок всех юзеров на ноду
                                                  (caddy раздаёт /sub/<token>)
    angry-box ssh probe --addr A --user U --key K [--file PATH]
                                                  SSH-проверка: TOFU ключа хоста + uname
    angry-box ssh inspect --addr A --user U --key K [--sudo] [--file PATH]
                                                  инспект ноды: sing-box/AWG/xray/caddy/
                                                  x-ui/pumbax-тулзы → обновление знаний
    angry-box ssh trust --addr A [--file PATH]      подтвердить сохранённый отпечаток
                                                  (после eyeball-сверки с probe)
    angry-box ssh add-node --addr A --user U --key K [--sudo] [--file PATH]
                                                  добавить ноду в стор + инспект
                                                  (знания об утилитах — сразу)
    angry-box ssh adopt-panel --addr A --user U --key K [--node ID] [--sudo] [--file PATH]
                                                  adopted: скачает БД 3x-ui/lucx-ui и
                                                  импортирует инбаунды/клиентов/правила
    angry-box ssh install-caddy --addr A --user U --key K --domain D [--sudo] [--file PATH]
                                                  «спинной мозг» ноды: caddy + юнит +
                                                  Caddyfile (подписки /sub + реле
                                                  панели); требует свободные 80/443
    angry-box ssh install-self --addr A --user U --key K [--sudo] [--file PATH]
                                                  установить ПАНЕЛЬ v2 на сервер
                                                  (headless-инстанс: systemd unit,
                                                  store /var/lib/angry-box; доступ
                                                  извне — реле или ssh -L)
    angry-box ssh apply --addr A --user U --key K --config F [--sudo] [--file PATH]
                                                  деплой sing-box конфига: backup →
                                                  upload → check → restart → probe,
                                                  rollback на любом фейле (правило #7)
    angry-box ssh replace-panel --addr A --user U --key K [--sudo] [--file PATH] [--node ID]
                                                  заменить стороннюю панель нашим
                                                  стеком: импорт настроек → стоп
                                                  панели → деплой sing-box → конфиг;
                                                  фейл → панель восстановлена
";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        args.push("serve".into());
    }
    match args[0].as_str() {
        "serve" => serve(&args).await,
        "store" => match args.get(1).map(String::as_str) {
            Some("info") => store_info(&args),
            _ => usage(),
        },
        "subs" => match args.get(1).map(String::as_str) {
            Some("push") => subs_push(&args).await,
            _ => usage(),
        },
        "bot" => match args.get(1).map(String::as_str) {
            Some("config") => bot_config(&args),
            _ => usage(),
        },
        "ssh" => match args.get(1).map(String::as_str) {
            Some("probe") => ssh_probe(&args).await,
            Some("trust") => ssh_trust(&args),
            Some("inspect") => ssh_inspect(&args).await,
            Some("add-node") => ssh_add_node(&args).await,
            Some("adopt-panel") => ssh_adopt_panel(&args).await,
            Some("install-caddy") => ssh_install_caddy(&args).await,
            Some("install-self") => ssh_install_self(&args).await,
            Some("apply") => ssh_apply(&args).await,
            Some("replace-panel") => ssh_replace_panel(&args).await,
            _ => usage(),
        },
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        _ => usage(),
    }
}

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

async fn serve(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let addr = flag(args, "--addr").unwrap_or_else(|| "127.0.0.1:8080".into());
    if let Some(dir) = sp.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    // Как в Go: serve вызывает EnsureStoreKey — демон никогда не пишет plaintext.
    store::ensure_store_key(&sp)?;
    // Первый запуск: пустой admin_password_hash → генерируем пароль, печатаем
    // ОДИН раз в консоль (Go-поведение), открытой двери нет.
    let mut sf = store::read_store_typed(&sp).map(|(s, _)| s).unwrap_or_default();
    let need_password = sf
        .settings
        .as_ref()
        .map(|s| s.admin_password_hash.is_empty())
        .unwrap_or(true);
    if need_password {
        let pw = crypto::proxy_password();
        let hash = bcrypt::hash(&pw, 10)?;
        sf.settings
            .get_or_insert_with(Default::default)
            .admin_password_hash = hash;
        store::write_store_file(&sp, &sf)?;
        eprintln!("\n=== FIRST RUN / ПЕРВЫЙ ЗАПУСК: PANEL_PASSWORD={pw} ===\n");
    }
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    eprintln!("angry-box v2: слушаю http://{addr}  (store: {})", sp.display());
    // Реле панели (ssh -R через ноды с caddy + opt-in) живут вместе с панелью.
    relay::start_all_relays(&sp, &addr);
    // Телеграм-бот: включён в настройках (enabled + токен). Смена конфига —
    // перезапуском serve (shortcut).
    let write_lock = Arc::new(Mutex::new(()));
    let bot_cfg = {
        let sf = store::read_store_typed(&sp).map(|(s, _)| s).unwrap_or_default();
        bot::cfg_ready(&sf.settings.as_ref().and_then(|s| s.telegram_bot.clone()))
    };
    if let Some(cfg) = bot_cfg {
        // Отдельный поток+runtime (teloxide dispatch вешает чужой runtime);
        // язык/админы/notify бот читает из стора на каждом обращении.
        bot::spawn(bot::BotState {
            store_path: sp.clone(),
            write_lock: write_lock.clone(),
            cfg,
        });
    } else {
        eprintln!("telegram bot выключен (settings.telegram_bot.enabled=false или токена нет)");
    }
    axum::serve(
        listener,
        web::router(web::AppState {
            store_path: sp.clone(),
            sessions: Arc::new(Mutex::new(HashSet::new())),
            write_lock: write_lock.clone(),
            listen_addr: addr.clone(),
        })
        .into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await?;
    Ok(())
}

fn store_info(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    match store::read_store_typed(&sp) {
        Ok((sf, encrypted)) => {
            println!("store: {}", sp.display());
            println!("encrypted: {encrypted}");
            println!(
                "schema: {}  revision: {}",
                sf.schema_version, sf.revision
            );
            println!(
                "hosts: {}  chains: {}  users: {}  ноды: {}  профили: {}",
                sf.hosts.len(),
                sf.chains.len(),
                sf.users.len(),
                sf.node_infos.len(),
                sf.inbound_profiles.len()
            );
            Ok(())
        }
        Err(store::StoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("store не найден: {}", sp.display());
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// ssh inspect: подключение → проба реестра → отчёт → обновление знаний в
/// сторах (known_hosts + утилиты существующей NodeInfo). Философия v2 п.3.
async fn ssh_inspect(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let addr = flag(args, "--addr").unwrap_or_default();
    let user = flag(args, "--user").unwrap_or_else(|| "root".into());
    let key = flag(args, "--key").unwrap_or_default();
    let sudo = args.iter().any(|a| a == "--sudo");
    if addr.is_empty() || key.is_empty() {
        usage();
    }
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let sf = Arc::new(Mutex::new(match store::read_store_typed(&sp) {
        Ok((sf, _)) => sf,
        Err(_) => model::StoreFile::new(),
    }));

    let cred = ssh::resolve_credential(
        &key,
        &sf.lock()
            .unwrap()
            .settings
            .as_ref()
            .map(|s| s.ssh_keys.clone())
            .unwrap_or_default(),
    )?;
    let mut client = ssh::SshClient::connect(
        &addr,
        &user,
        &cred,
        Box::new(ssh::StoreGate { store: sf.clone() }),
    )
    .await?;
    let report = inspect::inspect_node(&mut client, sudo, &addr).await;
    client.close().await;
    let report = report?;

    print_inspect_report(&report);

    // Обновление знаний: known_hosts + утилиты существующей ноды.
    let added = {
        let mut sf = sf.lock().unwrap();
        let n = inspect::apply_knowledge(&mut sf, &addr, &report);
        store::write_store_file(&sp, &sf)?;
        n
    };
    if added > 0 {
        println!("знания обновлены: {added} утилит(а) добавлено в NodeInfo {addr}");
    } else {
        println!("знания в сторе актуальны (или нода ещё не добавлена в панель — add node это сделает)");
    }
    Ok(())
}

fn print_inspect_report(r: &inspect::InspectReport) {
    println!(
        "node {} — os: {}",
        r.addr,
        r.os.as_deref().unwrap_or("?")
    );
    if r.items.is_empty() {
        println!("находок нет — чистый сервер");
    } else {
        println!("== находки ==");
        for d in &r.items {
            let role = match d.role {
                inspect::Role::Vpn => "vpn",
                inspect::Role::Panel => "panel",
                inspect::Role::Utility => "utility",
                inspect::Role::Tool => "tool",
            };
            let mut line = format!("[{} {role}]", d.kind);
            if let Some(u) = &d.unit {
                line.push_str(&format!(" unit={u}"));
            }
            if d.active {
                line.push_str(" ACTIVE");
            } else if d.enabled {
                line.push_str(" enabled");
            }
            if let Some(v) = &d.version {
                line.push_str(&format!(" v={v}"));
            }
            if let Some(c) = &d.config_path {
                line.push_str(&format!(" cfg={c}"));
            }
            if let Some(n) = &d.note {
                line.push_str(&format!(" — {n}"));
            }
            println!("{line}");
        }
    }
    match &r.primary_vpn {
        Some(pv) => {
            println!(
                "== чужой VPN (adopted-кандидат): {} unit={} cfg={}",
                pv.kind,
                pv.unit.as_deref().unwrap_or("?"),
                pv.config_path.as_deref().unwrap_or("?")
            );
            for o in &r.other_vpns {
                println!("   прочие: {o}");
            }
        }
        None => println!("== чужой VPN не найден (или только наш scaffold) =="),
    }
    match &r.panel {
        Some(p) => println!(
            "== панель: {} db={} service={} active={}",
            p.kind, p.db_path, p.service, p.active
        ),
        None => println!("== панели x-ui-семейства нет =="),
    }
}

/// ssh adopt-panel: adopted-уровень (шаг 5). Скачивает SQLite БД панели
/// 3x-ui/lucx-ui (download_file, бинарно-безопасно), парсит локально (слабые
/// ноды никогда не парсят), конвертирует и вливает в стор. Отчёт — правило #6.
async fn ssh_adopt_panel(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let addr = flag(args, "--addr").unwrap_or_default();
    let user = flag(args, "--user").unwrap_or_else(|| "root".into());
    let key = flag(args, "--key").unwrap_or_default();
    let node_id = flag(args, "--node").unwrap_or_default();
    if addr.is_empty() || key.is_empty() {
        usage();
    }
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let sf = Arc::new(Mutex::new(match store::read_store_typed(&sp) {
        Ok((sf, _)) => sf,
        Err(_) => model::StoreFile::new(),
    }));

    let cred = ssh::resolve_credential(
        &key,
        &sf.lock()
            .unwrap()
            .settings
            .as_ref()
            .map(|s| s.ssh_keys.clone())
            .unwrap_or_default(),
    )?;
    let mut client = ssh::SshClient::connect(
        &addr,
        &user,
        &cred,
        Box::new(ssh::StoreGate { store: sf.clone() }),
    )
    .await?;
    let data = client.download_file(inspect::PANEL_DB_PATH).await;
    client.close().await;
    let data = data?;

    let db = foreign::parse_panel_db(&data)?;
    let nid = if node_id.is_empty() { &addr } else { &node_id };
    let res = foreign::convert_panel_import(nid, &db);

    println!("панель {} — скачано {} байт БД", inspect::PANEL_DB_PATH, data.len());
    if res.report.is_empty() {
        println!("отчёт: пусто (импортировать нечего)");
    }
    for line in &res.report {
        println!("  • {line}");
    }
    let (ib, us, rr) = {
        let mut sf = sf.lock().unwrap();
        let counts = foreign::apply_panel_import(&mut sf, nid, &res);
        store::write_store_file(&sp, &sf)?;
        counts
    };
    println!(
        "== применено в стор: инбаундов {ib}, юзеров {us}, правил {rr} (нода \"{nid}\")"
    );
    if ib == 0 && us == 0 && rr == 0 {
        eprintln!("нода \"{nid}\" не найдена в сторе — добавь ноду (UI/карточка) и повтори, юзеры и правила всё равно применены");
    }
    Ok(())
}

/// ssh apply: сгенерированный конфиг → полная деплой-последовательность
/// (backup → upload → sing-box check → restart → probe; rollback на любом
/// фейле — правило #7). Замыкает контур: inspect/import → singbox.rs → push.
async fn ssh_apply(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let addr = flag(args, "--addr").unwrap_or_default();
    let user = flag(args, "--user").unwrap_or_else(|| "root".into());
    let key = flag(args, "--key").unwrap_or_default();
    let config_path = flag(args, "--config").unwrap_or_default();
    let use_sudo = args.iter().any(|a| a == "--sudo");
    if addr.is_empty() || key.is_empty() || config_path.is_empty() {
        usage();
    }
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let sf = Arc::new(Mutex::new(match store::read_store_typed(&sp) {
        Ok((sf, _)) => sf,
        Err(_) => model::StoreFile::new(),
    }));

    let cfg_content = std::fs::read_to_string(&config_path)?;

    let cred = ssh::resolve_credential(
        &key,
        &sf.lock()
            .unwrap()
            .settings
            .as_ref()
            .map(|s| s.ssh_keys.clone())
            .unwrap_or_default(),
    )?;
    let mut client = ssh::SshClient::connect(
        &addr,
        &user,
        &cred,
        Box::new(ssh::StoreGate { store: sf.clone() }),
    )
    .await?;
    let result = applier::push_config(&mut client, &cfg_content, use_sudo).await;
    client.close().await;
    match result {
        Ok(msg) => println!("деплой: {msg}"),
        Err(e) => {
            eprintln!("деплой провален: {e}");
            Err(e)?;
        }
    }
    Ok(())
}

/// ssh replace-panel: «Заменить панель» (запрос владельца v2). Скачивает БД
/// панели → импорт → стоп панели → деплой нашего sing-box → конфиг из
/// импорта (с rollback) → сохранение импорта в стор. Фейл → панель восстановлена.
async fn ssh_replace_panel(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let addr = flag(args, "--addr").unwrap_or_default();
    let user = flag(args, "--user").unwrap_or_else(|| "root".into());
    let key = flag(args, "--key").unwrap_or_default();
    let node_id = flag(args, "--node").unwrap_or_default();
    let use_sudo = args.iter().any(|a| a == "--sudo");
    if addr.is_empty() || key.is_empty() {
        usage();
    }
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let sf = Arc::new(Mutex::new(match store::read_store_typed(&sp) {
        Ok((sf, _)) => sf,
        Err(_) => model::StoreFile::new(),
    }));

    let cred = ssh::resolve_credential(
        &key,
        &sf.lock()
            .unwrap()
            .settings
            .as_ref()
            .map(|s| s.ssh_keys.clone())
            .unwrap_or_default(),
    )?;
    let mut client = ssh::SshClient::connect(
        &addr,
        &user,
        &cred,
        Box::new(ssh::StoreGate { store: sf.clone() }),
    )
    .await?;
    let data = client.download_file(inspect::PANEL_DB_PATH).await?;
    let nid = if node_id.is_empty() { &addr } else { &node_id };
    let result = install::replace_panel(&mut client, use_sudo, &data, nid, inspect::PANEL_UNIT).await;
    client.close().await;

    match result {
        Ok(rep) => {
            for s in &rep.steps {
                println!("  • {s}");
            }
            // Настройки сохранены: импорт вливаем в стор
            let (ib, us, rr) = {
                let mut sf = sf.lock().unwrap();
                let counts = foreign::apply_panel_import(&mut sf, nid, &rep.imported);
                store::write_store_file(&sp, &sf)?;
                counts
            };
            println!("== заменено. В стор: инбаундов {ib}, юзеров {us}, правил {rr}");
            Ok(())
        }
        Err(e) => {
            // Фейл — но импорт всё равно сохраняем (настройки не теряются)
            eprintln!("замена НЕ удалась: {e}");
            Err(e.into())
        }
    }
}

/// bot config: настроить флитовый бот в settings (токен, админы, notify-чат).
/// Вступает в силу при перезапуске serve (shortcut: страница settings —
/// шаг 8 срез 2, бот перезапускается там по-Go).
fn bot_config(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let token = flag(args, "--token").unwrap_or_default();
    let disable = args.iter().any(|a| a == "--disable");
    if token.is_empty() && !disable {
        usage();
    }
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let mut sf = match store::read_store_typed(&sp) {
        Ok((sf, _)) => sf,
        Err(_) => model::StoreFile::new(),
    };
    let admin_ids: Vec<i64> = flag(args, "--admin")
        .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
        .unwrap_or_default();
    let notify_chat_id = flag(args, "--notify")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let settings = sf.settings.get_or_insert_with(Default::default);
    let mut cfg = settings.telegram_bot.clone().unwrap_or_default();
    if !token.is_empty() {
        cfg.token = Some(token);
    }
    if !admin_ids.is_empty() {
        cfg.admin_ids = model::List(admin_ids);
    }
    if notify_chat_id != 0 {
        cfg.notify_chat_id = notify_chat_id;
    }
    cfg.enabled = !disable;
    settings.telegram_bot = Some(cfg);
    store::write_store_file(&sp, &sf)?;
    println!("бот настроен (enabled={}). Перезапусти serve, чтобы применить.", !disable);
    Ok(())
}

/// ssh trust: подтвердить first-seen отпечаток ноды (оператор сверил его
/// с probe-выводом вне канала — TOFU без auto-trust). Шифрование стора
/// прозрачно (read/write через store API).
fn ssh_trust(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let addr = flag(args, "--addr").unwrap_or_default();
    if addr.is_empty() {
        usage();
    }
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let mut sf = match store::read_store_typed(&sp) {
        Ok((sf, _)) => sf,
        Err(e) => return Err(e.into()),
    };
    let Some(fp) = sf
        .known_hosts
        .iter()
        .find(|kh| kh.addr == addr)
        .map(|kh| kh.fingerprint.clone())
    else {
        return Err(format!("нет first-seen записи для {addr} — сначала ssh probe").into());
    };
    let kh = sf.known_hosts.iter_mut().find(|kh| kh.addr == addr).unwrap();
    if kh.trusted {
        println!("отпечаток {addr} уже подтверждён ({fp})");
        return Ok(());
    }
    kh.trusted = true;
    store::write_store_file(&sp, &sf)?;
    println!("отпечаток подтверждён: {addr} = {fp}");
    Ok(())
}

/// ssh add-node: порт Go `host add` — Host+NodeInfo в стор, затем инспект
/// сразу наполняет знания (утилиты). ID = --id или addr.
async fn ssh_add_node(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let addr = flag(args, "--addr").unwrap_or_default();
    let user = flag(args, "--user").unwrap_or_else(|| "root".into());
    let key = flag(args, "--key").unwrap_or_default();
    let sudo = args.iter().any(|a| a == "--sudo");
    if addr.is_empty() || key.is_empty() {
        usage();
    }
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let mut sf = match store::read_store_typed(&sp) {
        Ok((sf, _)) => sf,
        Err(_) => model::StoreFile::new(),
    };
    let id = flag(args, "--id").unwrap_or_else(|| addr.clone());
    if sf.node_infos.iter().any(|n| n.host.id == id || n.host.addr == addr) {
        return Err(format!("нода {addr} уже в сторе (id={id})").into());
    }
    sf.hosts.0.push(model::Host {
        id: id.clone(),
        addr: addr.clone(),
        user: user.clone(),
        key_path: key.clone(),
    });
    sf.node_infos.0.push(model::NodeInfo {
        host: model::Host {
            id: id.clone(),
            addr: addr.clone(),
            user: user.clone(),
            key_path: key.clone(),
        },
        use_sudo: sudo,
        ..Default::default()
    });
    store::write_store_file(&sp, &sf)?;
    println!("нода добавлена: id={id} addr={addr} user={user}");

    // Инспект сразу: знания об утилитах (философия п.3).
    let cred = ssh::resolve_credential(&key, &sf.settings.as_ref().map(|s| s.ssh_keys.clone()).unwrap_or_default())?;
    let mut client = ssh::SshClient::connect(&addr, &user, &cred, Box::new(ssh::StoreGate { store: Arc::new(Mutex::new(sf.clone())) })).await?;
    let report = inspect::inspect_node(&mut client, sudo, &addr).await;
    client.close().await;
    let report = report?;
    print_inspect_report(&report);
    let added = {
        let mut sf = sf;
        let n = inspect::apply_knowledge(&mut sf, &addr, &report);
        store::write_store_file(&sp, &sf)?;
        n
    };
    println!("знания обновлены: {added} утилит(а) в NodeInfo {id}");
    Ok(())
}

/// subs push: пуш подписок всех юзеров на одну ноду (caddy раздаёт
/// /sub/<token> из /opt/angry-box/sub). Чистая wiring-функция шага 9.
async fn subs_push(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let addr = flag(args, "--addr").unwrap_or_default();
    let user = flag(args, "--user").unwrap_or_else(|| "root".into());
    let key = flag(args, "--key").unwrap_or_default();
    let sudo = args.iter().any(|a| a == "--sudo");
    if addr.is_empty() || key.is_empty() {
        usage();
    }
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let sf = Arc::new(Mutex::new(match store::read_store_typed(&sp) {
        Ok((sf, _)) => sf,
        Err(_) => model::StoreFile::new(),
    }));
    let cred = ssh::resolve_credential(
        &key,
        &sf.lock()
            .unwrap()
            .settings
            .as_ref()
            .map(|s| s.ssh_keys.clone())
            .unwrap_or_default(),
    )?;
    let mut client = ssh::SshClient::connect(
        &addr,
        &user,
        &cred,
        Box::new(ssh::StoreGate { store: sf.clone() }),
    )
    .await?;
    let written = subs::push_node_subscriptions(&mut client, &sf.lock().unwrap(), sudo).await;
    client.close().await;
    let written = written?;
    println!(
        "подписки записаны на {addr}: {written} файлов в {} (caddy раздаёт /sub/<token>)",
        caddy::SUB_DIR
    );
    Ok(())
}

/// ssh install-self: установка панели v2 на сервер (п.4 — headless-инстанс:
/// systemd unit + store /var/lib/angry-box; доступ извне через реле или
/// ssh -L). Тарболл из релиза, sha256 fail-closed.
async fn ssh_install_self(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let addr = flag(args, "--addr").unwrap_or_default();
    let user = flag(args, "--user").unwrap_or_else(|| "root".into());
    let key = flag(args, "--key").unwrap_or_default();
    let sudo = args.iter().any(|a| a == "--sudo");
    if addr.is_empty() || key.is_empty() {
        usage();
    }
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let sf = Arc::new(Mutex::new(match store::read_store_typed(&sp) {
        Ok((sf, _)) => sf,
        Err(_) => model::StoreFile::new(),
    }));
    let cred = ssh::resolve_credential(
        &key,
        &sf.lock()
            .unwrap()
            .settings
            .as_ref()
            .map(|s| s.ssh_keys.clone())
            .unwrap_or_default(),
    )?;
    let mut client = ssh::SshClient::connect(
        &addr,
        &user,
        &cred,
        Box::new(ssh::StoreGate { store: sf.clone() }),
    )
    .await?;
    let report = install::install_self(&mut client, sudo).await;
    client.close().await;
    let report = report?;
    for line in &report {
        println!("  • {line}");
    }
    println!(
        "головной инстанс установлен на {addr}. Это ОТДЕЛЬНЫЙ store (/var/lib/angry-box) — \
добавляй ноды в нём или скопируй свой store.json в /var/lib/angry-box/."
    );
    Ok(())
}

/// ssh install-caddy: «спинной мозг» ноды — официальный caddy + systemd юнит
/// + Caddyfile (статика подписок + реле панели). После установки метит
/// знания: tls_domain + utilities[caddy] в NodeInfo (создаётся при отсутствии).
async fn ssh_install_caddy(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let addr = flag(args, "--addr").unwrap_or_default();
    let user = flag(args, "--user").unwrap_or_else(|| "root".into());
    let key = flag(args, "--key").unwrap_or_default();
    let domain = flag(args, "--domain").unwrap_or_default();
    let sudo = args.iter().any(|a| a == "--sudo");
    if addr.is_empty() || key.is_empty() || domain.is_empty() {
        usage();
    }
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let sf = Arc::new(Mutex::new(match store::read_store_typed(&sp) {
        Ok((sf, _)) => sf,
        Err(_) => model::StoreFile::new(),
    }));

    let cred = ssh::resolve_credential(
        &key,
        &sf.lock()
            .unwrap()
            .settings
            .as_ref()
            .map(|s| s.ssh_keys.clone())
            .unwrap_or_default(),
    )?;
    let mut client = ssh::SshClient::connect(
        &addr,
        &user,
        &cred,
        Box::new(ssh::StoreGate { store: sf.clone() }),
    )
    .await?;
    // Порт-конфликт-чек по знаниям (нет NodeInfo → нода считается свежей).
    let (node, revision) = {
        let sf = sf.lock().unwrap();
        let node = sf
            .node_infos
            .iter()
            .find(|n| n.host.addr == addr || n.host.id == addr)
            .cloned()
            .unwrap_or_default();
        (node, sf.revision)
    };
    let result = caddy::install_caddy(&mut client, sudo, &node, &domain, revision).await;
    client.close().await;
    let report = result?;

    // Знания: tls_domain + caddy installed (NodeInfo создаётся при отсутствии).
    {
        let mut sf = sf.lock().unwrap();
        let now = ssh::now_rfc3339();
        let existing = sf
            .node_infos
            .iter_mut()
            .find(|n| n.host.addr == addr || n.host.id == addr);
        match existing {
            Some(n) => {
                n.tls_domain = Some(domain.clone());
                match crate::model::find_utility_mut(&mut n.utilities, crate::model::UTILITY_CADDY) {
                    Some(u) => {
                        u.installed = true;
                        u.version = Some(caddy::CADDY_VERSION.to_string());
                        u.installed_at = Some(now.clone());
                        u.revision = revision;
                        u.status = Some("ok".into());
                    }
                    None => n.utilities.0.push(crate::model::UtilityState {
                        name: crate::model::UTILITY_CADDY.into(),
                        installed: true,
                        version: Some(caddy::CADDY_VERSION.to_string()),
                        installed_at: Some(now.clone()),
                        revision,
                        status: Some("ok".into()),
                    }),
                }
            }
            None => sf.node_infos.0.push(model::NodeInfo {
                host: model::Host {
                    id: addr.clone(),
                    addr: addr.clone(),
                    user: user.clone(),
                    key_path: key.clone(),
                },
                tls_domain: Some(domain.clone()),
                utilities: crate::model::List(vec![crate::model::UtilityState {
                    name: crate::model::UTILITY_CADDY.into(),
                    installed: true,
                    version: Some(caddy::CADDY_VERSION.to_string()),
                    installed_at: Some(now),
                    revision,
                    status: Some("ok".into()),
                }]),
                ..Default::default()
            }),
        }
        store::write_store_file(&sp, &sf)?;
    }
    for line in &report {
        println!("  • {line}");
    }
    println!(
        "caddy готов. Реле панели: тумблер в UI на карточке ноды (панель должна работать с --addr)."
    );
    Ok(())
}

/// ssh probe: dial + TOFU + uname. Живая проверка шага 3 (руками на стенде).
/// Первое подключение отказывает с отпечатком — это ожидаемое поведение TOFU.
async fn ssh_probe(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let addr = flag(args, "--addr").unwrap_or_default();
    let user = flag(args, "--user").unwrap_or_else(|| "root".into());
    let key = flag(args, "--key").unwrap_or_default();
    if addr.is_empty() || key.is_empty() {
        usage();
    }
    let sp: PathBuf = flag(args, "--file")
        .map(PathBuf::from)
        .unwrap_or_else(store::default_store_path);
    let sf = Arc::new(Mutex::new(match store::read_store_typed(&sp) {
        Ok((sf, _)) => sf,
        Err(_) => model::StoreFile::new(), // нет стора — начнём с чистого (TOFU всё равно спросит)
    }));

    let cred = ssh::resolve_credential(&key, &sf.lock().unwrap().settings.as_ref().map(|s| s.ssh_keys.clone()).unwrap_or_default())?;
    // connect(): TOFU-отказ приходит именно отсюда — сохраняем first-seen ДО
    // прокидывания ошибки (живой баг n1: `?` выше выходил раньше записи).
    let mut client = match ssh::SshClient::connect(
        &addr,
        &user,
        &cred,
        Box::new(ssh::StoreGate { store: sf.clone() }),
    )
    .await
    {
        Ok(c) => c,
        Err(ssh::SshError::HostKey(hk)) => {
            store::write_store_file(&sp, &sf.lock().unwrap())?;
            if hk.changed {
                eprintln!("ОТКАЗ: ключ сервера ИЗМЕНИЛСЯ. {hk}");
            } else {
                eprintln!("ОТКАЗ (TOFU): ключ не подтверждён. {hk}\nПодтверди отпечаток в UI (или trusted=true в стор-записи known_hosts) и повтори.");
            }
            return Err(hk.into());
        }
        Err(e) => return Err(e.into()),
    };
    let out = client.run("uname -a && sing-box version 2>/dev/null | head -1", std::time::Duration::from_secs(15)).await;
    client.close().await;
    match out {
        Ok(o) => {
            println!("OK exit={}:\n{}{}", o.exit_code, o.stdout, o.stderr);
            // сохраняем стор (first-seen записи TOFU)
            store::write_store_file(&sp, &sf.lock().unwrap())?;
            Ok(())
        }
        Err(ssh::SshError::HostKey(hk)) => {
            store::write_store_file(&sp, &sf.lock().unwrap())?;
            if hk.changed {
                eprintln!("ОТКАЗ: ключ сервера ИЗМЕНИЛСЯ. {hk}");
            } else {
                eprintln!("ОТКАЗ (TOFU): ключ не подтверждён. {hk}\nПодтверди отпечаток в UI (или trusted=true в стор-записи known_hosts) и повтори.");
            }
            Err(hk.into())
        }
        Err(e) => Err(e.into()),
    }
}

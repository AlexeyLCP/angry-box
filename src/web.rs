//! web.rs — UI v2: Axum + HTMX (правило #1: никаких React/Vue; строки через
//! i18n en/ru; шаблонизатор-аналог templ — render-функции, компилирующиеся в
//! код, как templ генерирует Go). Хендлеры API-дружелюбны: HTMX-фрагмент или
//! JSON из одного обработчика — задел под мобильный клиент (философия п.7).
//!
//! Auth: bcrypt-верификация settings.admin_password_hash (формат $2y$ Go),
//! сессия — случайный токен в cookie (только в памяти процесса). Пароль при
//! первом запуске генерирует serve (печатает в консоль) — открытой двери нет.
//!
//! shortcut: Tailwind/DaisyUI через CDN (в Go — собранные ассеты); при росте
//! страниц render-функции переедут в askama-шаблоны. Store читается с диска
//! на каждый запрос, записи сериализуются in-process мьютексом (один процесс
//! = один стор, split-brain исключён каноническим путём из v0.8.18).

use crate::i18n::{normalize, t, Lang};
use crate::model::{s, List, StoreFile};
use crate::store;
use crate::subs;
use crate::usersvc;
use crate::foreign;
use crate::singbox;
use axum::extract::{Form, Path as AxPath, Query, State};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::routing::post;
use axum::Router;
use axum_extra::extract::cookie::Cookie as ExCookie;
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const SESSION_COOKIE: &str = "ab_session";

#[derive(Clone)]
pub struct AppState {
    pub store_path: PathBuf,
    pub sessions: Arc<Mutex<HashSet<String>>>,
    pub write_lock: Arc<Mutex<()>>,
    /// Listen-адрес панели — реле мостит нодовый 127.0.0.1:8900 сюда.
    pub listen_addr: String,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/ui", get(dashboard))
        .route("/ui/login", get(login_page).post(login_submit))
        .route("/ui/logout", get(logout))
        .route("/ui/web", get(web_graph_page))
        .route("/ui/nodes", get(nodes_page))
        .route("/ui/nodes/{id}/install-singbox", post(node_install_singbox))
        .route("/ui/nodes/{id}/install-caddy", post(node_install_caddy))
        .route("/ui/nodes/{id}/subs-push", post(node_subs_push))
        .route("/ui/nodes/{id}/apply-merged", post(node_apply_merged))
        .route("/ui/nodes/{id}/inspect", post(node_inspect))
        .route("/ui/nodes/{id}/inbound-add", post(node_inbound_add))
        .route("/ui/nodes/{id}/inbound-delete", post(node_inbound_delete))
        .route("/ui/nodes/{id}/mtproxy-user", post(node_mtproxy_user))
        .route("/ui/nodes/{id}", get(node_detail).post(node_replace))
        .route("/ui/nodes/{id}/relay", axum::routing::post(node_relay))
        .route("/ui/users", get(users_page).post(user_add))
        .route("/ui/users/{id}/links", get(user_links))
        .route("/ui/subs", get(subs_page))
        .route("/ui/chains", get(chains_page).post(chains_create))
        .route("/ui/chains/{name}", get(chain_detail))
        .route("/ui/chains/{name}/users", post(chain_users_set))
        .route("/ui/chains/{name}/deploy", post(chain_deploy))
        .route("/ui/chains/{name}/role", post(chain_set_role))
        .route("/ui/chains/{name}/delete", post(chain_delete))
        .route("/ui/settings", get(settings_page).post(settings_save))
        .route("/ui/settings/keys-add", post(settings_keys_add))
        .route("/ui/settings/keys-delete", post(settings_keys_delete))
        // ПУБЛИЧНЫЙ эндпоинт (вне auth): клиентские приложения Basic-Auth
        // не шлют — как в Go (registration на mux напрямую).
        .route("/sub/{token}", get(sub_endpoint))
        .with_state(state)
}

// ─── Store I/O (читаем свежо, пишем под замком) ─────────────────────────────

fn load_store(st: &AppState) -> StoreFile {
    store::read_store_typed(&st.store_path)
        .map(|(sf, _)| sf)
        .unwrap_or_default()
}

fn save_store(st: &AppState, sf: &StoreFile) -> Result<(), String> {
    let _g = st.write_lock.lock().unwrap();
    store::write_store_file(&st.store_path, sf).map_err(|e| e.to_string())
}

// ─── Auth ────────────────────────────────────────────────────────────────────

fn session_ok(jar: &CookieJar, st: &AppState) -> bool {
    match jar.get(SESSION_COOKIE) {
        Some(c) => st.sessions.lock().unwrap().contains(c.value()),
        None => false,
    }
}

fn authed(st: &AppState, jar: &CookieJar, body: Html<String>) -> Response {
    if session_ok(jar, st) {
        body.into_response()
    } else {
        Redirect::to("/ui/login").into_response()
    }
}

async fn login_page(State(st): State<AppState>, jar: CookieJar) -> Response {
    if session_ok(&jar, &st) {
        return Redirect::to("/ui").into_response();
    }
    let lang = normalize(&load_store(&st).settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    Html(render_login(&lang, None)).into_response()
}

#[derive(Deserialize)]
pub struct LoginForm {
    pub password: String,
}

async fn login_submit(
    State(st): State<AppState>,
    jar: CookieJar,
    connect: axum::extract::ConnectInfo<std::net::SocketAddr>,
    Form(f): Form<LoginForm>,
) -> Response {
    let ip = connect.0.ip().to_string();
    let sf = load_store(&st);
    let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    // Брутфорс-лимитер (Go NotifyAuthLockout): панель за реле = публичная
    // поверхность атаки. 5 неудач за 15 минут → IP заблокирован + бот-алерт.
    if auth_locked(&ip) {
        return Html(render_login(&lang, Some(t(lang, "login.locked")))).into_response();
    }
    let hash = sf
        .settings
        .as_ref()
        .map(|s| s.admin_password_hash.clone())
        .unwrap_or_default();
    let ok = !hash.is_empty() && bcrypt::verify(&f.password, &hash).unwrap_or(false);
    if !ok {
        if auth_record_fail(&ip) {
            // переход в lockout — один алерт оператору (fire-and-forget)
            notify_lockout(&st, &ip, lang);
        }
        return Html(render_login(&lang, Some(t(lang, "login.failed")))).into_response();
    }
    auth_clear(&ip);
    let token = crate::crypto::random_hex(32);
    st.sessions.lock().unwrap().insert(token.clone());
    (
        jar.add(ExCookie::new(SESSION_COOKIE, token)),
        Redirect::to("/ui"),
    )
        .into_response()
}

// ─── Брутфорс-лимитер панели (Go NotifyAuthLockout) ──────────────────────────

const LOCKOUT_LIMIT: usize = 5;
const LOCKOUT_WINDOW: std::time::Duration = std::time::Duration::from_secs(15 * 60);

static AUTH_FAILS: std::sync::Mutex<Option<std::collections::HashMap<String, Vec<std::time::Instant>>>> =
    std::sync::Mutex::new(None);

fn with_fails<R>(f: impl FnOnce(&mut std::collections::HashMap<String, Vec<std::time::Instant>>) -> R) -> R {
    let mut g = AUTH_FAILS.lock().unwrap();
    f(g.get_or_insert_with(Default::default))
}

fn auth_locked(ip: &str) -> bool {
    let now = std::time::Instant::now();
    with_fails(|m| {
        let e = m.entry(ip.to_string()).or_default();
        e.retain(|t| now.duration_since(*t) < LOCKOUT_WINDOW);
        e.len() >= LOCKOUT_LIMIT
    })
}

/// Записать неудачу. true = ПЕРЕХОД в lockout (алерт оператору один раз).
fn auth_record_fail(ip: &str) -> bool {
    let now = std::time::Instant::now();
    with_fails(|m| {
        let e = m.entry(ip.to_string()).or_default();
        e.retain(|t| now.duration_since(*t) < LOCKOUT_WINDOW);
        e.push(now);
        e.len() == LOCKOUT_LIMIT
    })
}

fn auth_clear(ip: &str) {
    with_fails(|m| {
        m.remove(ip);
    });
}

/// NotifyAuthLockout: алерт оператору в notify-чат бота (fire-and-forget,
/// прямой вызов Telegram API — бот живёт в чужом runtime, teloxide не шарится).
fn notify_lockout(st: &AppState, ip: &str, lang: Lang) {
    let sf = load_store(st);
    let Some(cfg) = sf.settings.as_ref().and_then(|s| s.telegram_bot.clone()) else {
        return;
    };
    let token = crate::model::s(&cfg.token);
    if !cfg.enabled || token.is_empty() || cfg.notify_chat_id == 0 {
        return;
    }
    let text = crate::bot::fmt_go(t(lang, "Bot auth lockout"), &[ip]);
    let chat = cfg.notify_chat_id.to_string();
    let url = format!("https://api.telegram.org/bot{token}/sendMessage");
    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build();
        if let Ok(c) = client {
            let _ = c.post(&url).form(&[("chat_id", chat), ("text", text)]).send().await;
        }
    });
}

async fn logout(State(st): State<AppState>, jar: CookieJar) -> Response {
    if let Some(c) = jar.get(SESSION_COOKIE) {
        st.sessions.lock().unwrap().remove(c.value());
    }
    Redirect::to("/ui/login").into_response()
}

// ─── Layout / render ─────────────────────────────────────────────────────────

fn layout(lang: Lang, title: &str, active: &str, body: &str) -> String {
    let nav = |href: &str, key: &str, id: &str| {
        let cls = if active == id { "menu-active" } else { "" };
        format!("<li><a class=\"{cls}\" href=\"{href}\">{}</a></li>", t(lang, key))
    };
    format!(
        "<!doctype html><html lang=\"{}\" data-theme=\"dark\"><head>\
<meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{title} — angry-box v2</title>\
<script src=\"https://cdn.jsdelivr.net/npm/htmx.org@2\"></script>\
<link href=\"https://cdn.jsdelivr.net/npm/daisyui@5@latest/dist/full.min.css\" rel=\"stylesheet\" type=\"text/css\"/>\
<script src=\"https://cdn.jsdelivr.net/npm/@tailwindcss/browser@4\"></script>\
</head><body class=\"min-h-screen\" hx-boost=\"true\">\
<div class=\"navbar bg-base-200\"><div class=\"navbar-start\"><a class=\"btn btn-ghost text-lg\" href=\"/ui\">🦀 angry-box v2</a></div>\
<div class=\"navbar-center\"><ul class=\"menu menu-horizontal\">{}{}{}{}{}</ul></div>\
<div class=\"navbar-end\"><a class=\"btn btn-ghost btn-sm\" href=\"/ui/logout\">{}</a></div></div>\
<div class=\"p-6 max-w-6xl mx-auto\">{body}</div>\
</body></html>",
        lang.0,
        nav("/ui", "nav.dashboard", "dash"),
        nav("/ui/nodes", "nav.nodes", "nodes"),
        nav("/ui/users", "nav.users", "users"),
        nav("/ui/subs", "nav.subs", "subs"),
        nav("/ui/settings", "nav.settings", "settings"),
        t(lang, "nav.logout"),
        body = body,
    )
}

fn render_login(lang: &Lang, error: Option<&str>) -> String {
    let err = error
        .map(|e| format!("<div class=\"alert alert-error text-sm\">{e}</div>"))
        .unwrap_or_default();
    format!(
        "<!doctype html><html lang=\"{}\" data-theme=\"dark\"><head>\
<meta charset=\"utf-8\"><title>angry-box v2</title>\
<script src=\"https://cdn.jsdelivr.net/npm/daisyui@5@latest/dist/full.min.css\"></script>\
<link href=\"https://cdn.jsdelivr.net/npm/daisyui@5@latest/dist/full.min.css\" rel=\"stylesheet\" type=\"text/css\"/>\
<script src=\"https://cdn.jsdelivr.net/npm/@tailwindcss/browser@4\"></script></head>\
<body class=\"min-h-screen grid place-items-center\"><form method=\"post\" action=\"/ui/login\" class=\"card bg-base-200 p-8 w-96 gap-4 flex flex-col\">\
<h1 class=\"text-xl\">🦀 angry-box v2 — {}</h1>\
{err}\
<input class=\"input input-bordered\" type=\"password\" name=\"password\" placeholder=\"{}\" required autofocus>\
<button class=\"btn btn-primary\">{}</button>\
<p class=\"text-xs opacity-60\">{}</p>\
</form></body></html>",
        lang.0,
        t(*lang, "login.title"),
        t(*lang, "login.password"),
        t(*lang, "login.submit"),
        t(*lang, "login.first_run"),
    )
}

fn status_badge(status: &str, lang: Lang) -> String {
    let key = match status {
        "active" => "common.active",
        "disabled" => "common.disabled",
        "expired" => "common.expired",
        "on_hold" => "common.on_hold",
        _ => "",
    };
    let (cls, label) = match status {
        "active" => ("badge-success", t(lang, key)),
        "expired" => ("badge-error", t(lang, key)),
        "on_hold" => ("badge-warning", t(lang, key)),
        "disabled" => ("badge-ghost", t(lang, key)),
        _ => ("badge-ghost", status),
    };
    format!("<span class=\"badge badge-sm {cls}\">{label}</span>")
}

// ─── Страницы ────────────────────────────────────────────────────────────────

async fn dashboard(State(st): State<AppState>, jar: CookieJar) -> Response {
    authed(&st, &jar, Html({        let sf = load_store(&st);
        let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
        let (nodes, users, chains) = (sf.node_infos.len(), sf.users.len(), sf.chains.len());
        let relays = sf
            .node_infos
            .iter()
            .filter(|n| n.panel_relay && n.utility_installed(crate::model::UTILITY_CADDY))
            .count();
        let bot_on = sf
            .settings
            .as_ref()
            .and_then(|s| s.telegram_bot.as_ref())
            .map(|c| c.enabled)
            .unwrap_or(false);
        let card = |href: &str, title: &str, value: String| {
            format!(
                "<a class=\"card bg-base-200 hover:bg-base-300 p-4 text-center\" href=\"{href}\">\
<div class=\"text-sm opacity-70\">{title}</div><div class=\"text-2xl\">{value}</div></a>"
            )
        };
        let cards = format!(
            "<div class=\"grid grid-cols-2 md:grid-cols-3 gap-3\">{}{}{}{}{}{}</div>",
            card("/ui/web", &t(lang, "dash.web"), nodes.to_string()),
            card("/ui/chains", &t(lang, "dash.chains_link"), chains.to_string()),
            card("/ui/users", &t(lang, "dash.go_users"), users.to_string()),
            card("/ui/subs", &t(lang, "dash.go_subs"), "→".to_string()),
            card("/ui/settings", &t(lang, "dash.go_settings"), if bot_on { "🤖 on".into() } else { "🤖 off".into() }),
            card("#", &t(lang, "nodes.relay_title"), relays.to_string()),
        );
        let empty = if nodes == 0 && users == 0 {
            format!("<div class=\"alert alert-info mt-4\">{}</div>", t(lang, "dash.empty"))
        } else {
            String::new()
        };
        let web_link = if nodes > 0 {
            format!("<a class=\"btn btn-primary mt-4\" href=\"/ui/web\">{}</a>", t(lang, "dash.web"))
        } else {
            String::new()
        };
        layout(
            lang,
            &t(lang, "dash.title"),
            "dash",
            &format!("<h1 class=\"text-2xl mb-4\">{}</h1>{cards}{empty}{web_link}", t(lang, "dash.title")),
        )
    }))
}

// ─── Паутина (/ui/web): SVG-граф нод и цепей (п.7, без JS-фреймворков) ──────

/// Позиция ноды на эллипсе вокруг панели. Детерминированно по индексу.
fn web_node_pos(i: usize, n: usize) -> (f64, f64) {
    let (cx, cy) = (450.0, 250.0);
    if n == 1 {
        return (cx, cy - 170.0);
    }
    let angle = (i as f64) * std::f64::consts::TAU / n as f64 - std::f64::consts::FRAC_PI_2;
    (cx + 320.0 * angle.cos(), cy + 195.0 * angle.sin())
}

fn render_web_graph(sf: &StoreFile, lang: Lang) -> String {
    if sf.node_infos.is_empty() {
        return format!(
            "<h1 class=\"text-2xl mb-4\">{}</h1><div class=\"alert alert-info\">{}</div>",
            t(lang, "web.title"),
            t(lang, "chains.nodes_none")
        );
    }
    let n = sf.node_infos.len();
    let pos = |id: &str| -> (f64, f64) {
        let i = sf
            .node_infos
            .iter()
            .position(|x| x.host.id == id)
            .unwrap_or(0);
        web_node_pos(i, n)
    };
    let mut svg = String::from("<svg viewBox=\"0 0 900 520\" class=\"w-full bg-base-300 rounded-lg\">");
    // Цепи: линии между нодами в порядке цепи + подпись у первого сегмента.
    for (ci, c) in sf.chains.iter().enumerate() {
        let pts: Vec<String> = c
            .nodes
            .iter()
            .filter_map(|cn| {
                let (x, y) = pos(&cn.id);
                Some(format!("{x:.0},{y:.0}"))
            })
            .collect();
        if pts.len() < 2 {
            continue;
        }
        let colors = ["#34d399", "#f472b6", "#fbbf24", "#a78bfa", "#38bdf8"];
        let color = colors[ci % colors.len()];
        svg.push_str(&format!(
            "<polyline points=\"{}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"2.5\"/>",
            pts.join(" ")
        ));
        if let (Some(a), Some(b)) = (c.nodes.first(), c.nodes.get(1)) {
            let (ax, ay) = pos(&a.id);
            let (bx, by) = pos(&b.id);
            let (mx, my) = ((ax + bx) / 2.0, (ay + by) / 2.0);
            svg.push_str(&format!(
                "<a href=\"/ui/chains/{}\"><text x=\"{mx:.0}\" y=\"{my:.0}\" fill=\"{color}\" font-size=\"13\">{}</text></a>",
                c.name, c.name
            ));
        }
    }
    // Панель — центр паутины (оркестратор).
    svg.push_str(&format!(
        "<a href=\"/ui\"><circle cx=\"450\" cy=\"250\" r=\"34\" fill=\"#7c3aed\" stroke=\"#c4b5fd\" stroke-width=\"2\"/>\
<text x=\"450\" y=\"255\" fill=\"white\" font-size=\"13\" text-anchor=\"middle\">{}</text></a>",
        t(lang, "web.panel")
    ));
    // Ноды — кликабельные круги (жёлтая точка = реле включено).
    for (i, node) in sf.node_infos.iter().enumerate() {
        let (x, y) = web_node_pos(i, n);
        let label: String = node.host.id.chars().take(16).collect();
        let relay_dot = if node.panel_relay && node.utility_installed(crate::model::UTILITY_CADDY) {
            format!(
                "<circle cx=\"{:.0}\" cy=\"{:.0}\" r=\"6\" fill=\"#facc15\"/>",
                x,
                y - 27.0
            )
        } else {
            String::new()
        };
        svg.push_str(&format!(
            "<a href=\"/ui/nodes/{}\">\
<circle cx=\"{x:.0}\" cy=\"{y:.0}\" r=\"27\" fill=\"#1d4ed8\" stroke=\"#93c5fd\" stroke-width=\"2\"/>\
<text x=\"{x:.0}\" y=\"{y:.0}\" fill=\"white\" font-size=\"12\" text-anchor=\"middle\">{label}</text>\
<text x=\"{x:.0}\" y=\"{y:.0}\" dy=\"42\" fill=\"#cbd5e1\" font-size=\"11\" text-anchor=\"middle\">{}</text>\
{relay_dot}</a>",
            node.host.id, node.host.addr,
        ));
    }
    svg.push_str("</svg>");
    format!(
        "<h1 class=\"text-2xl mb-2\">{}</h1>\
<p class=\"text-sm opacity-70 mb-3\">{}</p>{svg}\
<p class=\"text-xs opacity-50 mt-2\">{}</p>",
        t(lang, "web.title"),
        t(lang, "web.hint"),
        t(lang, "web.legend"),
    )
}

async fn web_graph_page(State(st): State<AppState>, jar: CookieJar) -> Response {
    authed(&st, &jar, Html({
        let sf = load_store(&st);
        let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
        layout(lang, &t(lang, "web.title"), "web", &render_web_graph(&sf, lang))
    }))
}

async fn nodes_page(State(st): State<AppState>, jar: CookieJar) -> Response {
    authed(&st, &jar, Html({
        let sf = load_store(&st);
        let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
        let mut rows = String::new();
        for n in sf.node_infos.iter() {
            let utils: Vec<String> = n
                .utilities
                .iter()
                .filter(|u| u.installed)
                .map(|u| format!("<span class=\"badge badge-sm\">{}</span>", u.name))
                .collect();
            rows.push_str(&format!(
                "<tr class=\"hover\"><td><a class=\"link\" href=\"/ui/nodes/{}\">{}</a></td><td>{}</td><td>{}</td><td>{}</td></tr>",
                n.host.id,
                n.host.id,
                n.host.addr,
                n.country.as_deref().unwrap_or("—"),
                if utils.is_empty() { "—".into() } else { utils.join(" ") },
            ));
        }
        let table = if sf.node_infos.is_empty() {
            format!("<div class=\"alert\">{}</div>", t(lang, "nodes.none"))
        } else {
            format!(
                "<table class=\"table\"><thead><tr><th>ID</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>{rows}</tbody></table>",
                t(lang, "nodes.addr"),
                t(lang, "nodes.country"),
                t(lang, "nodes.utilities"),
            )
        };
        layout(
            lang,
            &t(lang, "nodes.title"),
            "nodes",
            &format!("<h1 class=\"text-2xl mb-4\">{}</h1>{table}", t(lang, "nodes.title")),
        )
    }))
}

async fn node_detail(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    authed(&st, &jar, Html({
        let sf = load_store(&st);
        let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
        let tab = q.get("tab").map(|s| s.as_str()).unwrap_or("protocols");
        let body = match sf.node_infos.iter().find(|n| n.host.id == id) {
            None => format!("<div class=\"alert alert-error\">node {id}: not found</div>"),
            Some(n) => {
                let tabs = [
                    ("protocols", t(lang, "node.tabs.protocols")),
                    ("utilities", t(lang, "node.tabs.utilities")),
                    ("users", t(lang, "node.tabs.users")),
                ];
                let tab_bar = tabs
                    .iter()
                    .map(|(tid, label)| {
                        let cls = if *tid == tab { "tab-active" } else { "" };
                        format!(
                            "<a class=\"tab {cls}\" href=\"/ui/nodes/{}?tab={tid}\">{label}</a>",
                            n.host.id
                        )
                    })
                    .collect::<String>();
                let content = match tab {
                    "utilities" => node_tab_utilities(n, lang),
                    "users" => node_tab_users(&sf, n, lang),
                    _ => node_tab_protocols(n, lang),
                };
                format!(
                    "<h1 class=\"text-2xl mb-1\">{}: {}</h1>\
<p class=\"mb-3 opacity-70\">{} · {} · <a class=\"link\" href=\"/ui/web\">{}</a></p>\
<div role=\"tablist\" class=\"tabs tabs-bordered mb-4\">{tab_bar}</div>{content}",
                    t(lang, "nodes.detail"),
                    n.host.id,
                    n.host.addr,
                    n.country.as_deref().unwrap_or("—"),
                    t(lang, "web.title"),
                )
            }
        };
        layout(lang, &t(lang, "nodes.detail"), "nodes", &body)
    }))
}

/// Вкладка «Протоколы и бинари»: sing-box (версия по знаниям + кнопка
/// установки/апгрейда), инбаунды, замена чужой панели.
fn node_tab_protocols(n: &crate::model::NodeInfo, lang: Lang) -> String {
    let sb = crate::model::find_utility(&n.utilities, "singbox")
        .filter(|u| u.installed)
        .map(|u| {
            format!(
                "{} {}",
                u.version.as_deref().unwrap_or(""),
                u.status.as_deref().unwrap_or("")
            )
        });
    let sb_badge = match &sb {
        Some(v) => format!("<span class=\"badge badge-success\">sing-box {v}</span>"),
        None => format!(
            "<span class=\"badge badge-ghost\">{}</span>",
            t(lang, "node.singbox_none")
        ),
    };
    let mut ib_rows = String::new();
    let id = n.host.id.clone();
    for ib in n.inbounds.iter() {
        let is_standalone = crate::model::s(&ib.source) == "standalone";
        let del = if is_standalone {
            format!(
                "<form method=\"post\" action=\"/ui/nodes/{id}/inbound-delete\" class=\"m-0\">\
<input type=\"hidden\" name=\"tag\" value=\"{}\">\
<button class=\"btn btn-xs btn-error\">✕</button></form>",
                s(&ib.tag),
            )
        } else {
            String::new()
        };
        ib_rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{del}</td></tr>",
            ib.protocol,
            ib.port,
            ib.tag.as_deref().unwrap_or("—"),
        ));
    }
    let ib_table = if n.inbounds.is_empty() {
        "—".to_string()
    } else {
        format!(
            "<table class=\"table table-sm\"><thead><tr><th>{}</th><th>{}</th><th>tag</th><th></th></tr></thead><tbody>{ib_rows}</tbody></table>",
            t(lang, "users.protocols"),
            t(lang, "nodes.addr"),
        )
    };
    format!(
        "<div class=\"card bg-base-200 p-4 mb-4\">\
<h2 class=\"text-lg mb-2\">{}</h2><div class=\"flex items-center gap-3\">{sb_badge}\
<form method=\"post\" action=\"/ui/nodes/{id}/install-singbox\" class=\"m-0\">\
<button class=\"btn btn-sm\">{}</button></form>\
<form method=\"post\" action=\"/ui/nodes/{id}/apply-merged\" class=\"m-0\">\
<button class=\"btn btn-sm\">{}</button></form>\
<form method=\"post\" action=\"/ui/nodes/{id}/inspect\" class=\"m-0\">\
<button class=\"btn btn-sm\">{}</button></form></div></div>\
<h2 class=\"text-lg mb-2\">{}</h2>{ib_table}\
<div class=\"card bg-base-200 p-4 mt-4\">\
<h2 class=\"text-lg mb-2\">{}</h2>\
<form method=\"post\" action=\"/ui/nodes/{id}/inbound-add\" class=\"flex flex-col gap-2\">\
<div class=\"grid grid-cols-3 gap-2\">\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<select name=\"protocol\" class=\"select select-bordered w-full\">\
<option value=\"vless-reality\">vless-reality</option>\
<option value=\"awg\">awg (kernel)</option>\
<option value=\"naive\">naive</option>\
<option value=\"mieru\">mieru</option>\
<option value=\"trusttunnel\">trusttunnel</option>\
<option value=\"mtproxy\">mtproxy (node-level)</option>\
</select></div>\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<input name=\"port\" class=\"input input-bordered w-full\" required></div>\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<input name=\"sni\" class=\"input input-bordered w-full\" placeholder=\"{}\"></div>\
</div>\
<div class=\"grid grid-cols-2 gap-2\">\
<div><label class=\"label\"><span class=\"label-text\">{} (awg)</span></label>\
<select name=\"awg_version\" class=\"select select-bordered w-full\">\
<option value=\"2\">2.0 (kernel+CPS)</option>\
<option value=\"1.5\">1.5 (legacy)</option>\
<option value=\"3\">3.0 (userspace)</option>\
</select></div>\
<div><label class=\"label\"><span class=\"label-text\">{} (awg)</span></label>\
<select name=\"preset\" class=\"select select-bordered w-full\">\
<option value=\"bedrock\">bedrock</option>\
<option value=\"java\">java</option>\
</select></div>\
</div>\
<p class=\"text-sm opacity-70\">{}</p>\
<button class=\"btn btn-sm\">{}</button>\
</form></div>\
<div class=\"card bg-base-200 p-4 mt-4\">\
<h2 class=\"text-lg mb-2\">{}</h2>\
<p class=\"text-sm opacity-70 mb-2\">{}</p>\
<form method=\"post\" action=\"/ui/nodes/{id}/replace\">\
<button class=\"btn btn-warning\">{} sing-box</button>\
</form></div>",
        t(lang, "node.singbox_title"),
        t(lang, "node.singbox_install"),
        t(lang, "node.apply_merged"),
        t(lang, "node.inspect_btn"),
        t(lang, "node.inbounds_title"),
        t(lang, "node.ib_add"),
        t(lang, "users.protocols"),
        t(lang, "chains.transport_port"),
        t(lang, "node.sni"),
        crate::singbox::DEFAULT_SNI,
        t(lang, "node.awg_version"),
        t(lang, "node.awg_preset"),
        t(lang, "node.ib_note"),
        t(lang, "node.ib_add"),
        t(lang, "nodes.replace_title"),
        t(lang, "nodes.replace_hint"),
        t(lang, "nodes.replace_btn"),
    )
}

/// Вкладка «Утилиты»: caddy (страница подписок + реле панели), пуш подписок,
/// бейджи знаний, заметка про бота/панель.
fn node_tab_utilities(n: &crate::model::NodeInfo, lang: Lang) -> String {
    let caddy_installed = n.utility_installed(crate::model::UTILITY_CADDY);
    let caddy_version = crate::model::find_utility(&n.utilities, crate::model::UTILITY_CADDY)
        .and_then(|u| u.version.clone())
        .unwrap_or_default();
    let caddy_badge = if caddy_installed {
        format!("<span class=\"badge badge-success\">caddy {caddy_version}</span>")
    } else {
        format!(
            "<span class=\"badge badge-ghost\">caddy — {}</span>",
            t(lang, "node.singbox_none")
        )
    };
    let relay_html = if caddy_installed {
        let badge = if n.panel_relay {
            format!("<span class=\"badge badge-success\">{}</span>", t(lang, "nodes.relay_on"))
        } else {
            format!("<span class=\"badge badge-ghost\">{}</span>", t(lang, "nodes.relay_off"))
        };
        let hint = if n.panel_relay {
            match n.tls_domain.as_deref() {
                Some(d) if !d.is_empty() => format!(" → https://panel.{d}"),
                _ => String::new(),
            }
        } else {
            String::new()
        };
        let btn = if n.panel_relay {
            t(lang, "nodes.relay_off_btn")
        } else {
            t(lang, "nodes.relay_on_btn")
        };
        format!(
            "{badge}\
<form method=\"post\" action=\"/ui/nodes/{}/relay\" class=\"m-0\">\
<button class=\"btn btn-sm\">{btn}</button></form>{hint}",
            n.host.id,
        )
    } else {
        format!(
            "<span class=\"text-sm opacity-60\">{}</span>",
            t(lang, "nodes.relay_needs_caddy")
        )
    };
    let utils: Vec<String> = n
        .utilities
        .iter()
        .filter(|u| u.installed && u.name != crate::model::UTILITY_CADDY)
        .map(|u| {
            format!(
                "<span class=\"badge badge-sm badge-ghost\">{} {}</span>",
                u.name,
                u.version.as_deref().unwrap_or("")
            )
        })
        .collect();
    format!(
        "<div class=\"card bg-base-200 p-4 mb-4\">\
<h2 class=\"text-lg mb-2\">{}</h2><div class=\"flex items-center gap-3 flex-wrap\">{caddy_badge}\
<form method=\"post\" action=\"/ui/nodes/{}/install-caddy\" class=\"m-0 flex gap-2\">\
<input name=\"domain\" value=\"{}\" class=\"input input-bordered input-sm\" placeholder=\"{}\" required>\
<button class=\"btn btn-sm\">{}</button></form></div>\
<p class=\"text-sm opacity-70 mt-2\">{}</p>\
<div class=\"mt-2\">{relay_html}</div>\
<p class=\"text-sm opacity-70 mt-2\">{}</p></div>\
<div class=\"card bg-base-200 p-4 mb-4\">\
<form method=\"post\" action=\"/ui/nodes/{}/subs-push\" class=\"m-0\">\
<button class=\"btn btn-sm\">{}</button></form></div>\
<div class=\"card bg-base-200 p-4\">\
<h2 class=\"text-lg mb-2\">{}</h2><div class=\"flex gap-2 flex-wrap\">{}</div></div>",
        t(lang, "node.caddy_title"),
        n.host.id,
        n.tls_domain.as_deref().unwrap_or(""),
        t(lang, "node.caddy_domain"),
        t(lang, "node.caddy_install"),
        t(lang, "node.caddy_note"),
        t(lang, "node.relay_note"),
        n.host.id,
        t(lang, "node.subs_push"),
        t(lang, "nodes.utilities"),
        utils.join(" "),
    )
}

/// Вкладка «Клиенты»: юзеры с доступом через ноду (креды vs инбаунды или
/// цепь, проходящая через ноду).
fn node_tab_users(sf: &StoreFile, n: &crate::model::NodeInfo, lang: Lang) -> String {
    let has_access = |u: &crate::model::User| -> bool {
        // MTProxy-клиент ноды (node-level назначение)
        if !crate::model::s(&u.mtproxy_secret).is_empty()
            && u.mtproxy_nodes.iter().any(|x| x == &n.host.id)
        {
            return true;
        }
        if u.chain_names.iter().any(|cn| {
            sf.chains
                .iter()
                .any(|c| c.name == *cn && c.nodes.iter().any(|cn2| cn2.id == n.host.id))
        }) {
            return true;
        }
        for ib in n.inbounds.iter() {
            match ib.protocol.as_str() {
                "vless-reality" => {
                    if !crate::model::s(&u.vless_uuid).is_empty() {
                        return true;
                    }
                }
                "mieru" => {
                    if !crate::model::s(&u.mieru_username).is_empty()
                        && !crate::model::s(&u.mieru_password).is_empty()
                    {
                        return true;
                    }
                }
                "naive" => {
                    if !crate::model::s(&u.naive_username).is_empty()
                        && !crate::model::s(&u.naive_password).is_empty()
                    {
                        return true;
                    }
                }
                "awg" => {
                    if u.protocols.iter().any(|p| p == "awg") {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    };
    let mut rows = String::new();
    for u in sf.users.iter() {
        if has_access(u) {
            rows.push_str(&format!(
                "<tr><td><a class=\"link\" href=\"/ui/users/{}/links\">{}</a></td><td>{}</td></tr>",
                u.id,
                u.name,
                u.compute_status(),
            ));
        }
    }
    let table = if rows.is_empty() {
        format!("<p class=\"opacity-70\">{}</p>", t(lang, "users.none"))
    } else {
        format!(
            "<table class=\"table\"><thead><tr><th>{}</th><th>{}</th></tr></thead><tbody>{rows}</tbody></table>",
            t(lang, "users.name"),
            t(lang, "users.status"),
        )
    };
    // MTProxy (node-level): юзеры с секретом, назначенные на ноду. Назначение
    // кладёт ноду в u.mtproxy_nodes + обеспечивает секрет (Rule 5); инбаунд
    // рендерится node-level из стора (buildMTProxyInbound).
    let assigned = crate::usersvc::list_mtproxy_users_for_node(sf, &n.host.id);
    let mut mt_rows = String::new();
    for u in assigned.iter() {
        mt_rows.push_str(&format!(
            "<tr><td><a class=\"link\" href=\"/ui/users/{0}/links\">{1}</a></td><td><code class=\"text-xs\">{2}</code></td><td>\
<form method=\"post\" action=\"/ui/nodes/{3}/mtproxy-user\" class=\"m-0\">\
<input type=\"hidden\" name=\"user\" value=\"{0}\"><input type=\"hidden\" name=\"action\" value=\"unassign\">\
<button class=\"btn btn-xs btn-error\">✕</button></form></td></tr>",
            u.id,
            u.name,
            crate::model::s(&u.mtproxy_secret),
            n.host.id,
        ));
    }
    let mut cand = String::new();
    for u in sf.users.iter() {
        if u.active && !u.mtproxy_nodes.iter().any(|x| x == &n.host.id) {
            cand.push_str(&format!("<option value=\"{}\">{}</option>", u.id, u.name));
        }
    }
    let mt_section = format!(
        "<h2 class=\"text-lg mt-4 mb-2\">{0}</h2>\
<table class=\"table table-sm\"><thead><tr><th>{1}</th><th>secret</th><th></th></tr></thead><tbody>{mt_rows}</tbody></table>\
<form method=\"post\" action=\"/ui/nodes/{2}/mtproxy-user\" class=\"flex gap-2 mt-2\">\
<select name=\"user\" class=\"select select-bordered\" required>{cand}</select>\
<input type=\"hidden\" name=\"action\" value=\"assign\">\
<button class=\"btn btn-sm\">{3}</button></form>\
<p class=\"text-sm opacity-70 mt-2\">{4}</p>",
        t(lang, "node.mtproxy_title"),
        t(lang, "users.name"),
        n.host.id,
        t(lang, "node.mtproxy_assign"),
        t(lang, "node.mtproxy_hint"),
    );
    format!(
        "<h2 class=\"text-lg mb-2\">{}</h2>{table}\
<p class=\"text-sm opacity-70 mt-2\">{}</p>{mt_section}",
        t(lang, "node.users_title"),
        t(lang, "node.users_hint"),
    )
}

// ─── Инбаунды ноды из UI (standalone) ────────────────────────────────────────

/// Материал нового standalone-инбаунда: свежие креды ноды (Rule 5 —
/// генерируются ОДИН раз при создании). mtproxy не включён: он node-level
/// (рендер из списка стора, не из инбаунда) — отдельный срез.
/// awg_version/preset — для AWG ("1.5"/"2"; "3" — kernel HPK, отдельный
/// под-срез); пресет — каталог phenomenonRT (bedrock/java).
pub fn build_standalone_inbound(
    protocol: &str,
    port: i32,
    sni: &str,
    awg_version: &str,
    preset: &str,
) -> Result<crate::model::NodeInbound, String> {
    if !(1..=65535).contains(&port) {
        return Err(format!("порт {port} вне 1..65535"));
    }
    let mut ib = crate::model::NodeInbound {
        protocol: protocol.to_string(),
        port,
        source: Some("standalone".into()),
        tag: Some(format!("ib-{protocol}-{port}")),
        ..Default::default()
    };
    match protocol {
        "vless-reality" => {
            ib.uuid = Some(crate::crypto::uuid4());
            let (priv_b64, _) = crate::crypto::wg_keypair();
            ib.server_pub_key = Some(crate::crypto::reality_public(&priv_b64)?);
            ib.server_priv_key = Some(priv_b64);
            ib.short_id = Some(crate::crypto::random_hex(4));
            ib.server_name = Some(
                if sni.trim().is_empty() {
                    crate::singbox::DEFAULT_SNI.to_string()
                } else {
                    sni.trim().to_string()
                },
            );
        }
        "awg" => {
            // kernel AWG (1.5/2): материал (ключи/адрес/сид) генерит
            // ensure_inbound_awg_material на деплое. v3 — userspace fallback:
            // sing-box `type:"awg"` endpoint (амнезия без HPK; kernel HPK —
            // отдельный под-срез).
            if !matches!(awg_version.trim(), "1.5" | "2" | "3") {
                return Err(format!(
                    "AWG версия \"{awg_version}\" не поддерживается формой: 1.5/2/3"
                ));
            }
            ib.awg_version = Some(awg_version.trim().to_string());
            ib.obfuscation = Some(match preset.trim() {
                "java" => "java".into(),
                _ => "bedrock".into(),
            });
        }
        "naive" | "mieru" | "trusttunnel" => {
            // креды юзеров (ensure_user_creds); TLS naive/trusttunnel —
            // самоподписанный на рендере (tls_with_cert)
            if !sni.trim().is_empty() {
                ib.server_name = Some(sni.trim().to_string());
            }
        }
        "mtproxy" => {
            // node-level: юзеры приходят из стора (mtproxy_nodes ноды),
            // инбаунд несёт только порт — buildMTProxyInbound на рендере
        }
        other => {
            return Err(format!(
                "протокол \"{other}\" не поддерживается формой: vless-reality/awg/naive/mieru/trusttunnel/mtproxy"
            ));
        }
    }
    Ok(ib)
}

async fn node_inbound_add(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
    Form(f): Form<InboundForm>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let mut sf = load_store(&st);
    let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    let body = match build_standalone_inbound(&f.protocol, f.port, &f.sni, &f.awg_version, &f.preset) {
        Err(e) => format!("<div class=\"alert alert-error\">{e}</div>"),
        Ok(ib) => {
            let n = sf.node_infos.iter_mut().find(|n| n.host.id == id);
            match n {
                None => format!("<div class=\"alert alert-error\">node {id}: not found</div>"),
                Some(n) => {
                    let tag = s(&ib.tag).to_string();
                    let port = ib.port;
                    n.inbounds.0.push(ib);
                    match save_store(&st, &sf) {
                        Ok(()) => format!(
                            "<div class=\"alert alert-success\">{}: {tag} :{port}</div>",
                            t(lang, "node.ib_added"),
                        ),
                        Err(e) => format!("<div class=\"alert alert-error\">{e}</div>"),
                    }
                }
            }
        }
    };
    Redirect::to(&format!("/ui/nodes/{id}?tab=protocols")).into_response()
}

async fn node_inbound_delete(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
    Form(f): Form<InboundTagForm>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let mut sf = load_store(&st);
    let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    let n = sf.node_infos.iter_mut().find(|n| n.host.id == id);
    let result = match n {
        None => Err(format!("node {id}: not found")),
        Some(n) => {
            let ib = n.inbounds.iter().find(|ib| s(&ib.tag) == f.tag).cloned();
            match ib {
                None => Err(format!("инбаунд {} не найден", f.tag)),
                Some(ib) if s(&ib.source) != "standalone" => Err(format!(
                    "инбаунд {} принадлежит цепи/профилю ({}) — удаляй через цепь",
                    f.tag,
                    s(&ib.source)
                )),
                Some(ib) => {
                    n.inbounds.0.retain(|x| s(&x.tag) != f.tag);
                    let _ = ib;
                    save_store(&st, &sf).map(|_| format!("инбаунд {} удалён из стора", f.tag))
                }
            }
        }
    };
    let body = match result {
        Ok(msg) => format!("<div class=\"alert alert-success\">{msg}</div>"),
        Err(e) => format!("<div class=\"alert alert-error\">{e}</div>"),
    };
    Redirect::to(&format!("/ui/nodes/{id}?tab=protocols")).into_response()
}

/// Кнопка «Установить/обновить sing-box»: бинарь+юнит+рестарт, живой конфиг
/// не трогается (stage_config=false). Версия пишется в знания (utilities).
async fn node_install_singbox(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let sf = Arc::new(Mutex::new(load_store(&st)));
    let lang = normalize(&sf.lock().unwrap().settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    let result: Result<Vec<String>, String> = async {
        let (use_sudo, keys) = {
            let sf = sf.lock().unwrap();
            let node = sf
                .node_infos
                .iter()
                .find(|n| n.host.id == id)
                .ok_or("node not found")?;
            (
                node.use_sudo,
                sf.settings.as_ref().map(|s| s.ssh_keys.clone()).unwrap_or_default(),
            )
        };
        let host = {
            let sf = sf.lock().unwrap();
            sf.node_infos
                .iter()
                .find(|n| n.host.id == id)
                .map(|n| n.host.clone())
                .ok_or("node not found")?
        };
        let cred =
            crate::ssh::resolve_credential(&host.key_path, &keys).map_err(|e| e.to_string())?;
        let mut client = crate::ssh::SshClient::connect(
            &host.addr,
            &host.user,
            &cred,
            Box::new(crate::ssh::StoreGate { store: sf.clone() }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let ver = crate::install::deploy_singbox(&mut client, use_sudo, false)
            .await
            .map_err(|e| e.to_string())?;
        client.close().await;
        let mut sf = sf.lock().unwrap();
        let n = sf.node_infos.iter_mut().find(|n| n.host.id == id);
        if let Some(n) = n {
            match crate::model::find_utility_mut(&mut n.utilities, "singbox") {
                Some(u) => {
                    u.installed = true;
                    u.version = Some(ver.clone());
                }
                None => n.utilities.0.push(crate::model::UtilityState {
                    name: "singbox".into(),
                    installed: true,
                    version: Some(ver.clone()),
                    ..Default::default()
                }),
            }
        }
        Ok(vec![format!("sing-box: {ver}")])
    }
    .await;
    node_op_result_page(&lang, &id, &t(lang, "node.singbox_install"), result)
}

/// Общая страница отчёта нодовой операции (ok / error + шаги + назад).
fn node_op_result_page(
    lang: &Lang,
    id: &str,
    title: &str,
    result: Result<Vec<String>, String>,
) -> Response {
    let body = match result {
        Ok(steps) => {
            let list: String = steps.iter().map(|s| format!("<li>{s}</li>")).collect();
            format!(
                "<div class=\"alert alert-success\">{title}: ok</div>\
<ul class=\"list-disc ml-6\">{list}</ul><a class=\"btn\" href=\"/ui/nodes/{id}\">← {}</a>",
                t(*lang, "nodes.detail"),
            )
        }
        Err(e) => format!(
            "<div class=\"alert alert-error\">{e}</div><a class=\"btn\" href=\"/ui/nodes/{id}\">← {}</a>",
            t(*lang, "nodes.detail"),
        ),
    };
    Html(layout(*lang, title, "nodes", &body)).into_response()
}

/// Коннект к ноде по её NodeInfo (креды из стора, TOFU через StoreGate).
async fn node_op_connect(
    sf: &Arc<Mutex<StoreFile>>,
    id: &str,
) -> Result<(crate::ssh::SshClient, bool, crate::model::NodeInfo), String> {
    let (host, use_sudo) = {
        let sf = sf.lock().unwrap();
        let n = sf
            .node_infos
            .iter()
            .find(|n| n.host.id == id)
            .ok_or_else(|| format!("node {id}: not found"))?;
        (n.host.clone(), n.use_sudo)
    };
    let keys = sf
        .lock()
        .unwrap()
        .settings
        .as_ref()
        .map(|s| s.ssh_keys.clone())
        .unwrap_or_default();
    let cred = crate::ssh::resolve_credential(&host.key_path, &keys).map_err(|e| e.to_string())?;
    let client = crate::ssh::SshClient::connect(
        &host.addr,
        &host.user,
        &cred,
        Box::new(crate::ssh::StoreGate { store: sf.clone() }),
    )
    .await
    .map_err(|e| e.to_string())?;
    let node = sf
        .lock()
        .unwrap()
        .node_infos
        .iter()
        .find(|n| n.host.id == id)
        .cloned()
        .ok_or("node vanished")?;
    Ok((client, use_sudo, node))
}

/// Кнопка «Установить caddy» (домен формы) + маркировка знаний.
async fn node_install_caddy(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
    Form(f): Form<CaddyForm>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let sf = Arc::new(Mutex::new(load_store(&st)));
    let lang = normalize(&sf.lock().unwrap().settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    let result: Result<Vec<String>, String> = async {
        let (mut client, use_sudo, node) = node_op_connect(&sf, &id).await?;
        let revision = sf.lock().unwrap().revision;
        let rep = crate::caddy::install_caddy(&mut client, use_sudo, &node, f.domain.trim(), revision)
            .await
            .map_err(|e| e.to_string())?;
        {
            let mut sf = sf.lock().unwrap();
            let now = crate::ssh::now_rfc3339();
            let n = sf.node_infos.iter_mut().find(|n| n.host.id == id);
            if let Some(n) = n {
                n.tls_domain = Some(f.domain.trim().to_string());
                match crate::model::find_utility_mut(&mut n.utilities, crate::model::UTILITY_CADDY) {
                    Some(u) => {
                        u.installed = true;
                        u.version = Some(crate::caddy::CADDY_VERSION.to_string());
                        u.installed_at = Some(now.clone());
                        u.revision = revision;
                        u.status = Some("ok".into());
                    }
                    None => n.utilities.0.push(crate::model::UtilityState {
                        name: crate::model::UTILITY_CADDY.into(),
                        installed: true,
                        version: Some(crate::caddy::CADDY_VERSION.to_string()),
                        installed_at: Some(now),
                        revision,
                        status: Some("ok".into()),
                    }),
                }
            }
        }
        let _ = crate::store::write_store_file(&st.store_path, &sf.lock().unwrap());
        client.close().await;
        Ok(rep)
    }
    .await;
    node_op_result_page(&lang, &id, &t(lang, "node.caddy_install"), result)
}

#[derive(Deserialize)]
pub struct CaddyForm {
    pub domain: String,
}

#[derive(Deserialize)]
pub struct InboundForm {
    pub protocol: String,
    pub port: i32,
    pub sni: String,
    pub awg_version: String,
    pub preset: String,
}

#[derive(Deserialize)]
pub struct MtproxyUserForm {
    pub user: String,
    pub action: String,
}

#[derive(Deserialize)]
pub struct InboundTagForm {
    pub tag: String,
}

/// Кнопка «Запушить подписки»: push_node_subscriptions на эту ноду.
async fn node_subs_push(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let sf = Arc::new(Mutex::new(load_store(&st)));
    let lang = normalize(&sf.lock().unwrap().settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    let result: Result<Vec<String>, String> = async {
        let (mut client, use_sudo, _node) = node_op_connect(&sf, &id).await?;
        let sfc = sf.lock().unwrap().clone();
        let written = crate::subs::push_node_subscriptions(&mut client, &sfc, use_sudo)
            .await
            .map_err(|e| e.to_string())?;
        client.close().await;
        Ok(vec![format!(
            "{}: {written} → {}",
            t(lang, "node.subs_pushed"),
            crate::caddy::SUB_DIR
        )])
    }
    .await;
    node_op_result_page(&lang, &id, &t(lang, "node.subs_push"), result)
}

/// Кнопка «Применить merged-конфиг из стора» (Go: ApplyMergedNode): нода
/// приводится к состоянию стора — инбаунды NodeInfo + юзеры с кредами.
/// Ядро в apply_merged_core — его же зовёт бот-команда /apply.
async fn node_apply_merged(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let sf = Arc::new(Mutex::new(load_store(&st)));
    let lang = normalize(&sf.lock().unwrap().settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    let result: Result<Vec<String>, String> = async {
        Ok(vec![apply_merged_core(&st.store_path, &id).await?])
    }
    .await;
    node_op_result_page(&lang, &id, &t(lang, "node.apply_merged"), result)
}

/// Кнопка «Инспектировать» (adopted-карточки из inspect): проба ноды →
/// карточки найденного (observed/managed/adopted) + знания в стор
/// (только utilities — Rule: остальное noda сама покажет).
async fn node_inspect(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let sf = Arc::new(Mutex::new(load_store(&st)));
    let lang = normalize(&sf.lock().unwrap().settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    let outcome: Result<(crate::inspect::InspectReport, usize), String> = async {
        let node = sf
            .lock()
            .unwrap()
            .node_infos
            .iter()
            .find(|n| n.host.id == id)
            .cloned()
            .ok_or("node not found")?;
        let (mut client, use_sudo, _) = node_op_connect(&sf, &id).await?;
        let report = crate::inspect::inspect_node(&mut client, use_sudo, &node.host.addr)
            .await
            .map_err(|e| e.to_string())?;
        client.close().await;
        let applied = {
            let mut g = sf.lock().unwrap();
            let n = crate::inspect::apply_knowledge(&mut g, &node.host.addr, &report);
            let _ = crate::store::write_store_file(&st.store_path, &g);
            n
        };
        Ok((report, applied))
    }
    .await;
    let body = match outcome {
        Err(e) => format!("<div class=\"alert alert-error\">{e}</div>"),
        Ok((report, applied)) => inspect_cards_html(lang, &report, applied),
    };
    Html(layout(
        lang,
        &t(lang, "node.inspect_title"),
        "nodes",
        &format!(
            "<a class=\"btn btn-sm mb-4\" href=\"/ui/nodes/{id}\">← {}</a>{body}",
            t(lang, "chains.detail")
        ),
    ))
    .into_response()
}

/// Карточки inspect-отчёта: лестница observed→managed→adopted (закон п.3).
fn inspect_cards_html(
    lang: Lang,
    r: &crate::inspect::InspectReport,
    applied: usize,
) -> String {
    let role_badge = |role: crate::inspect::Role| match role {
        crate::inspect::Role::Vpn => "<span class=\"badge badge-warning\">vpn</span>",
        crate::inspect::Role::Panel => "<span class=\"badge badge-info\">panel</span>",
        crate::inspect::Role::Utility => "<span class=\"badge badge-success\">utility</span>",
        crate::inspect::Role::Tool => "<span class=\"badge badge-ghost\">tool</span>",
    };
    let mut rows = String::new();
    for d in &r.items {
        let state = if d.active {
            "<span class=\"badge badge-success\">ACTIVE</span>"
        } else if d.enabled {
            "<span class=\"badge badge-info\">enabled</span>"
        } else {
            "<span class=\"badge badge-ghost\">—</span>"
        };
        rows.push_str(&format!(
            "<tr><td><b>{}</b>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            d.kind,
            d.unit.as_deref().map(|u| format!(" <code class=\"text-xs\">{u}</code>")).unwrap_or_default(),
            role_badge(d.role.clone()),
            state,
            d.version.as_deref().unwrap_or("—"),
            d.note.as_deref().unwrap_or(""),
        ));
    }
    let items = if rows.is_empty() {
        format!("<div class=\"alert\">{}</div>", t(lang, "node.inspect_none"))
    } else {
        format!(
            "<table class=\"table table-sm\"><thead><tr><th>{}</th><th>role</th><th>{}</th><th>version</th><th></th></tr></thead><tbody>{rows}</tbody></table>",
            t(lang, "users.name"),
            t(lang, "users.status"),
        )
    };
    // adopt-кандидаты: основной VPN + панель
    let mut adopt = String::new();
    if let Some(pv) = &r.primary_vpn {
        adopt.push_str(&format!(
            "<div class=\"card bg-base-300 p-4 mt-3\"><b>adopted-кандидат: {}</b> {} — unit {}{}<p class=\"text-sm opacity-70\">{}</p></div>",
            pv.kind,
            if pv.active { "ACTIVE" } else { "выключен" },
            pv.unit.as_deref().unwrap_or("?"),
            pv.config_path.as_deref().map(|c| format!(", cfg {c}")).unwrap_or_default(),
            t(lang, "node.inspect_adopt_hint"),
        ));
    }
    if let Some(p) = &r.panel {
        adopt.push_str(&format!(
            "<div class=\"card bg-base-300 p-4 mt-3\"><b>панель: {}</b> {} — db {}<p class=\"text-sm opacity-70\">{}</p></div>",
            p.kind,
            if p.active { "ACTIVE" } else { "выключен" },
            p.db_path,
            t(lang, "node.inspect_panel_hint"),
        ));
    }
    for w in &r.other_vpns {
        adopt.push_str(&format!(
            "<div class=\"alert alert-warning text-sm\">{w}</div>"
        ));
    }
    format!(
        "<h1 class=\"text-2xl mb-2\">{}: {}</h1>\
<p class=\"mb-4 opacity-70\">{} · {} {}</p>{items}{adopt}\
<div class=\"alert alert-success mt-4\">{}: {applied}</div>",
        t(lang, "node.inspect_title"),
        r.addr,
        r.os.as_deref().unwrap_or("?"),
        t(lang, "node.inspect_applied"),
        applied,
        t(lang, "node.inspect_done"),
    )
}

/// Ядро apply-merged (UI-кнопка и бот-команда /apply): нода → merged-конфиг
/// (инбаунды NodeInfo + юзеры с кредами + mtproxy node-level) + kernel AWG
/// confs (1.5/2) + AmneziaWG на свежей ноде. Rule 5 материал персистится в
/// стор до пуша.
pub async fn apply_merged_core(
    store_path: &std::path::Path,
    node_id: &str,
) -> Result<String, String> {
    let (sfd, _) = crate::store::read_store_typed(store_path).map_err(|e| e.to_string())?;
    let sf = Arc::new(Mutex::new(sfd));
    let node = sf
        .lock()
        .unwrap()
        .node_infos
        .iter()
        .find(|n| n.host.id == node_id)
        .cloned()
        .ok_or_else(|| format!("node {node_id}: not found"))?;
    let (mut client, use_sudo, _node) = node_op_connect(&sf, node_id).await?;
    let users: Vec<crate::model::User> = sf.lock().unwrap().users.0.clone();
    // mtproxy node-level юзеры из стора (Go ListMTProxyUsersForNode):
    // (name, secret_hex, fakeTLS-домен)
    let mtproxy_users: Vec<(String, String, String)> = {
        let g = sf.lock().unwrap();
        crate::usersvc::list_mtproxy_users_for_node(&g, node_id)
            .into_iter()
            .map(|u| {
                (
                    u.name.clone(),
                    crate::model::s(&u.mtproxy_secret).to_string(),
                    crate::model::s(&u.mtproxy_domain).to_string(),
                )
            })
            .collect()
    };
    let cfg = crate::singbox::generate_merged_node(
        &node,
        &users,
        &mtproxy_users,
        &crate::singbox::RoutingPlan::default(),
        "",
    )?;
    let content = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    let n_in = node.inbounds.len();

    // AWG-инбаунды 1.5/2 → kernel awg-quick .conf (TUN-overlay уже в
    // sing-box cfg). v3 — userspace endpoint в sing-box конфиге: kernel
    // conf не нужен.
    let node_ip = crate::chains::extract_host(&node.host.addr);
    let mut awg_files = Vec::new();
    for ib in node
        .inbounds
        .iter()
        .filter(|ib| ib.protocol == "awg" && ib.effective_awg_version() != "3")
    {
        let mut ibc = ib.clone();
        crate::awg::ensure_inbound_awg_material(&mut ibc)?;
        let awg_users: Vec<&crate::model::User> = users
            .iter()
            .filter(|u| u.protocols.iter().any(|p| p == "awg"))
            .collect();
        let content = crate::awg::inbound_server_conf(&ibc, &node_ip, &awg_users, "awg0", crate::singbox::TUN_INTERFACE_NAME)?;
        awg_files.push(crate::applier::AwgConfFile {
            path: format!("{}/awg0.conf", crate::applier::AWG_CONF_DIR),
            service: "awg-quick@awg0".into(),
            content,
        });
    }
    // материалы сохраняются в стор (Rule 5: ключи не перегенерируются)
    {
        let mut sf = sf.lock().unwrap();
        let n = sf.node_infos.iter_mut().find(|n| n.host.id == node_id);
        if let Some(n) = n {
            for ib in n.inbounds.0.iter_mut().filter(|ib| ib.protocol == "awg") {
                crate::awg::ensure_inbound_awg_material(ib)?;
            }
        }
        let _ = crate::store::write_store_file(store_path, &sf);
    }
    // Свежая нода: AmneziaWG ставится до пуша (skip если capable).
    let awg_msg = if awg_files.is_empty() {
        String::new()
    } else {
        crate::awg_install::ensure_awg_module(&mut client, use_sudo)
            .await
            .map_err(|e| e.to_string())?
    };
    let msg = if awg_files.is_empty() {
        crate::applier::push_config(&mut client, &content, use_sudo)
            .await
            .map_err(|e| e.to_string())?
    } else {
        crate::applier::push_config_with_awg(&mut client, &content, &awg_files, use_sudo)
            .await
            .map_err(|e| e.to_string())?
    };
    client.close().await;
    Ok(format!("inbounds: {n_in}; awg confs: {}; {}{}", awg_files.len(), msg, if awg_msg.is_empty() { String::new() } else { format!("; {awg_msg}") }))
}

/// Кнопка «Заменить» (запрос владельца v2): сохранить настройки панели →/// остановить чужую → наш sing-box → конфиг из импорта; фейл → панель
/// восстановлена. SSH-креды — из NodeInfo + реестра ключей.
async fn node_replace(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let sf = Arc::new(Mutex::new(load_store(&st)));
    let lang = normalize(&sf.lock().unwrap().settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    let host = {
        let sf = sf.lock().unwrap();
        match sf.node_infos.iter().find(|n| n.host.id == id) {
            Some(n) => n.host.clone(),
            None => return Html(format!("<h1>node {id}: not found</h1>")).into_response(),
        }
    };

    let body_result: Result<crate::install::ReplaceReport, String> = async {
        let cred = {
            let sf = sf.lock().unwrap();
            let keys = sf
                .settings
                .as_ref()
                .map(|s| s.ssh_keys.clone())
                .unwrap_or_default();
            crate::ssh::resolve_credential(&host.key_path, &keys).map_err(|e| e.to_string())?
        };
        let mut client = crate::ssh::SshClient::connect(
            &host.addr,
            &host.user,
            &cred,
            Box::new(crate::ssh::StoreGate { store: sf.clone() }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let data = client
            .download_file(crate::inspect::PANEL_DB_PATH)
            .await
            .map_err(|e| e.to_string())?;
        let result = crate::install::replace_panel(
            &mut client,
            false,
            &data,
            &host.id,
            crate::inspect::PANEL_UNIT,
        )
        .await;
        client.close().await;
        result.map_err(|e| e.to_string())
    }
    .await;

    let body = match body_result {
        Ok(rep) => {
            let (ib, us, rr) = {
                let mut sf = sf.lock().unwrap();
                let counts = foreign::apply_panel_import(&mut sf, &host.id, &rep.imported);
                let _ = save_store(&st, &sf);
                counts
            };
            let steps: String = rep.steps.iter().map(|s| format!("<li>{}</li>", s)).collect();
            format!(
                "<div class=\"alert alert-success\">{}: +{} инбаундов, +{} клиентов, +{} правил</div>\
<ul class=\"list-disc ml-6\">{steps}</ul><a class=\"btn\" href=\"/ui/nodes/{}\">← {}</a>",
                t(lang, "nodes.replace_done"),
                ib,
                us,
                rr,
                host.id,
                t(lang, "nodes.detail"),
            )
        }
        Err(e) => format!(
            "<div class=\"alert alert-error\">{e}</div><a class=\"btn\" href=\"/ui/nodes/{}\">← {}</a>",
            host.id,
            t(lang, "nodes.detail"),
        ),
    };
    Html(layout(lang, &t(lang, "nodes.replace_title"), "nodes", &body)).into_response()
}

/// Тумблер реле панели (Go: handlers_relay): включение требует caddy
/// (громкий отказ без него), старт/стоп задачи relay::start/stop_relay.
async fn node_relay(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let mut sf = load_store(&st);
    let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    // Скоуп мутации: займы сторa не переживают save_store.
    let new_state: Option<bool> = 'scope: {
        let Some(n) = sf.node_infos.iter_mut().find(|n| n.host.id == id) else {
            break 'scope None;
        };
        if !n.panel_relay && !n.utility_installed(crate::model::UTILITY_CADDY) {
            let body = format!(
                "<div class=\"alert alert-error\">{}</div><a class=\"btn\" href=\"/ui/nodes/{id}\">← {}</a>",
                t(lang, "nodes.relay_needs_caddy"),
                t(lang, "nodes.detail"),
            );
            return Html(layout(lang, &t(lang, "nodes.detail"), "nodes", &body)).into_response();
        }
        n.panel_relay = !n.panel_relay;
        break 'scope Some(n.panel_relay);
    };
    match new_state {
        None => Html(format!("<h1>node {id}: not found</h1>")).into_response(),
        Some(on) => {
            let _ = save_store(&st, &sf);
            if on {
                crate::relay::start_relay(&id, st.store_path.clone(), &st.listen_addr);
            } else {
                crate::relay::stop_relay(&id);
            }
            Redirect::to(&format!("/ui/nodes/{id}")).into_response()
        }
    }
}

// ─── Chains (п.7: цепь = проводка outbound→inbound между нодами) ────────────

fn chains_list_html(sf: &StoreFile, lang: Lang) -> String {
    let mut rows = String::new();
    for c in sf.chains.iter() {
        let users_n = crate::chains::chain_users(sf, &c.name).len();
        rows.push_str(&format!(
            "<tr><td><a class=\"link\" href=\"/ui/chains/{}\">{}</a></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            c.name,
            c.name,
            c.transport.as_deref().unwrap_or("—"),
            c.user_protocol.as_deref().unwrap_or("—"),
            c.nodes.len(),
            users_n,
        ));
    }
    let table = if sf.chains.is_empty() {
        format!("<p class=\"opacity-70\">{}</p>", t(lang, "chains.none"))
    } else {
        format!(
            "<table class=\"table\"><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>{rows}</tbody></table>",
            t(lang, "chains.name"),
            t(lang, "chains.transport"),
            t(lang, "users.protocols"),
            t(lang, "chains.nodes"),
            t(lang, "chains.users"),
        )
    };
    let mut node_opts = String::new();
    for n in sf.node_infos.iter() {
        node_opts.push_str(&format!(
            "<option value=\"{}\">{} ({})</option>",
            n.host.id, n.host.id, n.host.addr
        ));
    }
    let strategy_opts = [
        ("fallback", "fallback"),
        ("urltest", "urltest"),
        ("failover", "failover"),
        ("selector", "selector"),
        ("bond", "bond"),
    ]
    .iter()
    .map(|(v, label)| format!("<option value=\"{v}\"{}>{}</option>", sel_attr(v, "fallback"), label))
    .collect::<String>();
    let node_hint = if sf.node_infos.is_empty() {
        format!("<p class=\"text-sm opacity-70\">{}</p>", t(lang, "chains.nodes_none"))
    } else {
        String::new()
    };
    format!(
        "<h1 class=\"text-2xl mb-4\">{}</h1>{table}{node_hint}\
<div class=\"card bg-base-200 p-4 mt-6\">\
<h2 class=\"text-lg mb-2\">{}</h2>\
<form method=\"post\" action=\"/ui/chains\" class=\"flex flex-col gap-2\">\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<input name=\"name\" class=\"input input-bordered w-full\" required></div>\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<select name=\"nodes\" class=\"select select-bordered w-full\" multiple size=\"3\">{node_opts}</select></div>\
<div class=\"grid grid-cols-2 gap-2\">\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<select name=\"transport\" class=\"select select-bordered w-full\">\
<option value=\"reality\">reality</option><option value=\"xhttp\">xhttp</option>\
<option value=\"awg\">awg</option></select></div>\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<select name=\"strategy\" class=\"select select-bordered w-full\">{strategy_opts}</select></div>\
</div>\
<div class=\"grid grid-cols-2 gap-2\">\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<select name=\"user_protocol\" class=\"select select-bordered w-full\">\
<option value=\"vless-reality\">vless-reality</option><option value=\"awg\">awg</option></select></div>\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<input name=\"user_port\" value=\"0\" class=\"input input-bordered w-full\"></div>\
</div>\
<div class=\"grid grid-cols-2 gap-2\">\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<input name=\"transport_port\" value=\"0\" class=\"input input-bordered w-full\"></div>\
</div>\
<button class=\"btn btn-primary\">{}</button>\
</form></div>",
        t(lang, "chains.title"),
        t(lang, "chains.create"),
        t(lang, "chains.name"),
        t(lang, "chains.nodes"),
        t(lang, "chains.transport"),
        t(lang, "chains.strategy"),
        t(lang, "chains.user_protocol"),
        t(lang, "chains.entry_port"),
        t(lang, "chains.transport_port"),
        t(lang, "chains.create"),
    )
}

fn sel_attr(v: &str, cur: &str) -> &'static str {
    if v == cur { " selected" } else { "" }
}

async fn chains_page(State(st): State<AppState>, jar: CookieJar) -> Response {
    authed(&st, &jar, Html({
        let sf = load_store(&st);
        let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
        layout(lang, &t(lang, "chains.title"), "chains", &chains_list_html(&sf, lang))
    }))
}

async fn chains_create(
    State(st): State<AppState>,
    jar: CookieJar,
    body: axum::body::Bytes,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let fields: Vec<(String, String)> =
        form_urlencoded::parse(&body).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    let get1 = |k: &str| fields.iter().find(|(kk, _)| kk == k).map(|(_, v)| v.clone());
    let name = get1("name").unwrap_or_default();
    let node_ids: Vec<String> = fields
        .iter()
        .filter(|(kk, _)| kk == "nodes")
        .map(|(_, v)| v.clone())
        .collect();
    let transport = get1("transport").unwrap_or_default();
    let user_protocol =
        get1("user_protocol").unwrap_or_else(|| crate::model::USER_PROTOCOL_VLESS_REALITY.into());
    let strategy = get1("strategy").unwrap_or_else(|| crate::model::STRATEGY_FALLBACK.into());
    let user_port: i32 = get1("user_port").and_then(|p| p.trim().parse().ok()).unwrap_or(0);
    let transport_port: i32 = get1("transport_port").and_then(|p| p.trim().parse().ok()).unwrap_or(0);

    let mut sf = load_store(&st);
    let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    let body = match crate::chains::validate_chain_create(&name, &transport, &user_protocol, &sf.chains, node_ids.len()) {
        Err(e) => format!("<div class=\"alert alert-error\">{e}</div>{}", chains_list_html(&sf, lang)),
        Ok(()) => {
            let nodes: Vec<crate::model::ChainNode> = node_ids
                .iter()
                .filter_map(|id| sf.node_infos.iter().find(|n| &n.host.id == id))
                .map(|n| crate::model::ChainNode {
                    id: n.host.id.clone(),
                    addr: n.host.addr.clone(),
                    user: n.host.user.clone(),
                    key_path: n.host.key_path.clone(),
                    port: transport_port,
                    ..Default::default()
                })
                .collect();
            let mut chain = crate::model::Chain {
                name: name.trim().to_string(),
                nodes: List(nodes),
                strategy: strategy.clone(),
                transport: Some(transport.clone()),
                user_protocol: Some(user_protocol.clone()),
                user_entry_port: user_port,
                ..Default::default()
            };
            if let Err(e) = crate::chains::ensure_chain_material(&mut chain) {
                return Html(layout(
                    lang,
                    &t(lang, "chains.title"),
                    "chains",
                    &format!("<div class=\"alert alert-error\">{e}</div>{}", chains_list_html(&sf, lang)),
                ))
                .into_response();
            }
            sf.chains.0.push(chain);
            match save_store(&st, &sf) {
                Ok(()) => format!(
                    "<div class=\"alert alert-success\">{}</div>{}",
                    t(lang, "chains.created"),
                    chains_list_html(&load_store(&st), lang)
                ),
                Err(e) => format!("<div class=\"alert alert-error\">{e}</div>{}", chains_list_html(&sf, lang)),
            }
        }
    };
    Html(layout(lang, &t(lang, "chains.title"), "chains", &body)).into_response()
}

async fn chain_detail(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(name): AxPath<String>,
) -> Response {
    authed(&st, &jar, Html({
        let sf = load_store(&st);
        let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
        let body = match sf.chains.iter().find(|c| c.name == name) {
            None => format!("<div class=\"alert alert-error\">chain {name}: not found</div>"),
            Some(c) => {
                // п.7: плоский список inbound/outbound
                let topo = crate::chains::chain_topology(c);
                let mut topo_rows = String::new();
                for (node, kind, tag, proto) in topo.iter() {
                    topo_rows.push_str(&format!(
                        "<tr><td>{}</td><td><span class=\"badge badge-sm\">{}</span></td><td>{}</td><td>{}</td></tr>",
                        node, kind, tag, proto
                    ));
                }
                let topo_table = if topo.is_empty() {
                    "—".to_string()
                } else {
                    format!(
                        "<table class=\"table table-sm\"><thead><tr><th>{}</th><th>{}</th><th>tag</th><th>{}</th></tr></thead><tbody>{topo_rows}</tbody></table>",
                        t(lang, "chains.nodes"),
                        t(lang, "chains.kind"),
                        t(lang, "users.protocols"),
                    )
                };
                // Роли нод (exit-балансер): тоггл exit; entry — нода 0.
                // exit-таргеты балансера выводятся при деплое из ролей.
                let mut role_rows = String::new();
                for (i, n) in c.all_nodes().iter().enumerate() {
                    let is_exit = n.role.as_deref() == Some(crate::model::NODE_ROLE_EXIT);
                    let role_lbl = if i == 0 {
                        "entry"
                    } else if is_exit {
                        "exit"
                    } else {
                        "transit"
                    };
                    let toggle = if i == 0 {
                        String::new()
                    } else {
                        let (next_role, label, cls) = if is_exit {
                            ("", t(lang, "chains.unset_exit"), "btn-xs")
                        } else {
                            ("exit", t(lang, "chains.make_exit"), "btn-xs btn-primary")
                        };
                        format!(
                            "<form method=\"post\" action=\"/ui/chains/{name}/role\" class=\"inline\">\
<input type=\"hidden\" name=\"node\" value=\"{}\"><input type=\"hidden\" name=\"role\" value=\"{next_role}\">\
<button class=\"btn {cls}\">{label}</button></form>",
                            n.id
                        )
                    };
                    role_rows.push_str(&format!(
                        "<tr><td>{}</td><td><span class=\"badge badge-sm\">{role_lbl}</span></td><td>{toggle}</td></tr>",
                        n.id
                    ));
                }
                // юзеры цепи (чекбоксы)
                let mut user_rows = String::new();
                for u in sf.users.iter() {
                    let has_vless = !crate::model::s(&u.vless_uuid).is_empty();
                    let checked = if u.chain_names.iter().any(|cn| cn == &name) { " checked" } else { "" };
                    let state_cls = if has_vless { "" } else { " disabled" };
                    user_rows.push_str(&format!(
                        "<label class=\"label cursor-pointer\"><span class=\"label-text\">{} {}</span>\
<input type=\"checkbox\" name=\"users\" value=\"{}\" class=\"checkbox\"{state_cls}{checked}></label>",
                        u.name,
                        if has_vless { "" } else { "(нет vless-кредов)" },
                        u.id,
                    ));
                }
                format!(
                    "<h1 class=\"text-2xl mb-2\">{name}</h1>\
<p class=\"mb-4 opacity-70\">{} · {} {} · {} {}</p>\
<h2 class=\"text-lg mt-4 mb-2\">{}</h2>{topo_table}\
<h2 class=\"text-lg mt-4 mb-2\">{}</h2>\
<table class=\"table table-sm\"><thead><tr><th>{}</th><th>{}</th><th></th></tr></thead><tbody>{role_rows}</tbody></table>\
<h2 class=\"text-lg mt-4 mb-2\">{}</h2>\
<form method=\"post\" action=\"/ui/chains/{name}/users\">{user_rows}\
<button class=\"btn btn-sm mt-2\">{}</button></form>\
<div class=\"flex gap-2 mt-6\">\
<form method=\"post\" action=\"/ui/chains/{name}/deploy\">\
<button class=\"btn btn-primary\">{}</button></form>\
<form method=\"post\" action=\"/ui/chains/{name}/delete\">\
<button class=\"btn btn-error\">{}</button></form>\
</div>",
                    c.transport.as_deref().unwrap_or("—"),
                    t(lang, "chains.strategy"),
                    c.strategy,
                    t(lang, "chains.user_protocol"),
                    c.user_protocol.as_deref().unwrap_or(crate::model::USER_PROTOCOL_VLESS_REALITY),
                    t(lang, "chains.topology"),
                    t(lang, "chains.roles"),
                    t(lang, "chains.nodes"),
                    t(lang, "chains.kind"),
                    t(lang, "chains.users"),
                    t(lang, "common.save"),
                    t(lang, "chains.deploy"),
                    t(lang, "chains.delete"),
                )
            }
        };
        layout(lang, &t(lang, "chains.detail"), "chains", &body)
    }))
}

async fn chain_users_set(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(name): AxPath<String>,
    body: axum::body::Bytes,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let selected: Vec<String> = form_urlencoded::parse(&body)
        .filter(|(k, _)| k == "users")
        .map(|(_, v)| v.into_owned())
        .collect();
    let mut sf = load_store(&st);
    crate::chains::assign_chain_users(&mut sf, &name, &selected);
    let _ = save_store(&st, &sf);
    Redirect::to(&format!("/ui/chains/{name}")).into_response()
}

/// MTProxy-клиент ноды (node-level): POST user=<id> action=assign|unassign.
/// assign — нода в u.mtproxy_nodes + ensure секрет (32 hex) и FakeTLS-домен
/// (Rule 5); unassign — нода уходит из списка (доступ закрывается).
async fn node_mtproxy_user(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
    Form(f): Form<MtproxyUserForm>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let mut sf = load_store(&st);
    if let Some(u) = sf.users.iter_mut().find(|u| u.id == f.user) {
        if f.action == "assign" {
            if !u.mtproxy_nodes.iter().any(|x| x == &id) {
                u.mtproxy_nodes.0.push(id.clone());
            }
            if !u.protocols.iter().any(|p| p == "mtproxy") {
                u.protocols.0.push("mtproxy".into());
            }
            crate::usersvc::ensure_user_creds(u);
        } else {
            u.mtproxy_nodes.0.retain(|x| x != &id);
        }
        let _ = save_store(&st, &sf);
    }
    Redirect::to(&format!("/ui/nodes/{id}?tab=users")).into_response()
}

/// Роль ноды цепи (exit-балансер): POST node=<id> role=<exit|"">. entry
/// (нода 0) exit-ом быть не может — игнор. exit-таргеты балансера выводятся
/// из ролей при деплое (ensure_chain_material).
async fn chain_set_role(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(name): AxPath<String>,
    body: axum::body::Bytes,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let get = |k: &str| {
        form_urlencoded::parse(&body)
            .find(|(kk, _)| kk == k)
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default()
    };
    let node_id = get("node");
    let role = get("role");
    let mut sf = load_store(&st);
    if let Some(c) = sf.chains.iter_mut().find(|c| c.name == name) {
        if let Some(idx) = c.all_nodes().iter().position(|n| n.id == node_id) {
            if idx > 0 {
                if let Some(n) = c.node_by_id_mut(&node_id) {
                    n.role = if role == "exit" {
                        Some(crate::model::NODE_ROLE_EXIT.into())
                    } else {
                        None
                    };
                }
            }
        }
    }
    let _ = save_store(&st, &sf);
    Redirect::to(&format!("/ui/chains/{name}")).into_response()
}

async fn chain_delete(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(name): AxPath<String>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let mut sf = load_store(&st);
    sf.chains.0.retain(|c| c.name != name);
    // имя цепи уходит из юзеров (доступ закрывается)
    crate::chains::assign_chain_users(&mut sf, &name, &[]);
    let _ = save_store(&st, &sf);
    Redirect::to("/ui/chains").into_response()
}

/// Деплой цепи: для каждой ноды merged-конфиг (standalone + проводка цепи) →
/// push (backup → upload → check → restart → probe). Стоп на первом фейле,
/// отчёт по нодам (правило #6).
async fn chain_deploy(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(name): AxPath<String>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let sf = Arc::new(Mutex::new(load_store(&st)));
    let lang = normalize(&sf.lock().unwrap().settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());

    let deploy_result: Result<Vec<String>, String> = async {
        // Self-heal при деплое (Go ApplyChain): материал цепи + AWG-креды
        // юзеров генерируются/дозаполняются ОДИН раз и персистятся (Rule 5).
        let (chain, users) = {
            let mut g = sf.lock().unwrap();
            let idx = g
                .chains
                .iter()
                .position(|c| c.name == name)
                .ok_or_else(|| format!("chain {name}: not found"))?;
            let is_awg = g.chains[idx].user_protocol.as_deref() == Some(crate::model::USER_PROTOCOL_AWG);
            if is_awg {
                let taken = crate::usersvc::taken_awg_addresses(&g);
                for u in g.users.0.iter_mut() {
                    if !u.chain_names.iter().any(|c| *c == name) {
                        continue;
                    }
                    if !u.protocols.iter().any(|p| p == "awg") {
                        u.protocols.0.push("awg".into());
                    }
                    crate::usersvc::ensure_user_creds(u);
                    crate::usersvc::ensure_user_awg_address(u, &taken, "");
                }
            }
            crate::chains::ensure_chain_material(&mut g.chains[idx])
                .map_err(|e| format!("chain {name}: {e}"))?;
            let chain = g.chains[idx].clone();
            let users = crate::chains::chain_users(&g, &name)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>();
            let _ = save_store(&st, &g);
            Ok::<_, String>((chain, users))
        }?;
        let keys = sf
            .lock()
            .unwrap()
            .settings
            .as_ref()
            .map(|s| s.ssh_keys.clone())
            .unwrap_or_default();
        let gate_sf = sf.clone();
        let mut report = Vec::new();
        let transport = chain.transport.clone().unwrap_or_default();
        let user_proto = chain
            .user_protocol
            .as_deref()
            .unwrap_or(crate::model::USER_PROTOCOL_VLESS_REALITY)
            .to_string();
        let awg_users = users.iter().collect::<Vec<_>>();
        let users_all = {
            let g = sf.lock().unwrap();
            g.users.0.clone()
        };
        for (i, node) in chain.nodes.0.iter().enumerate() {
            let cred = crate::ssh::resolve_credential(&node.key_path, &keys)
                .map_err(|e| format!("node {}: {e}", node.id))?;
            let mut client = crate::ssh::SshClient::connect(
                &node.addr,
                &node.user,
                &cred,
                Box::new(crate::ssh::StoreGate { store: gate_sf.clone() }),
            )
            .await
            .map_err(|e| format!("node {}: {e}", node.id))?;
            // п.7: users[] — юзеры цепи (entry); transports без юзеров.
            // merged-конфиг ноды: standalone-инбаунды (mieres и пр.) + проводка
            // цепи одним конфигом (Go buildMergedNodeConfig) — деплой цепи не
            // затирает существующие сервисы ноды.
            let node_info = {
                let g = sf.lock().unwrap();
                g.node_infos
                    .iter()
                    .find(|n| n.host.id == node.id)
                    .cloned()
            };
            let (merged, awg_files, warns) = crate::chains::prepare_chain_node_deploy(
                &chain,
                i,
                &user_proto,
                &awg_users,
                &users_all,
                node_info,
            )
            .map_err(|e| format!("node {}: {e}", node.id))?;
            for w in warns {
                report.push(format!("{}: предупреждение — {w}", node.id));
            }
            let content = serde_json::to_string_pretty(&merged)
                .map_err(|e| format!("node {}: {e}", node.id))?;
            // AWG-цепь на entry: kernel awg0.conf (multi-peer юзеры) рядом с
            // sing-box конфигом — push с бэкапом/rollback обеих прослоек.
            // Свежая нода: AmneziaWG ставится до пуша (skip если capable).
            let deploy_res = if !awg_files.is_empty() {
                let awg_msg = crate::awg_install::ensure_awg_module(&mut client, false)
                    .await
                    .map_err(|e| format!("node {}: {e}", node.id))?;
                if !awg_msg.is_empty() {
                    report.push(format!("{}: {awg_msg}", node.id));
                }
                crate::applier::push_config_with_awg(&mut client, &content, &awg_files, false)
                    .await
            } else {
                crate::applier::push_config(&mut client, &content, false).await
            };
            deploy_res.map_err(|e| format!("node {}: {e}", node.id))?;
            client.close().await;
            report.push(format!("{} ({}): ок", node.id, node.addr));
        }
        Ok(report)
    }
    .await;

    let body = match deploy_result {
        Ok(steps) => {
            let list: String = steps.iter().map(|s| format!("<li>{s}</li>")).collect();
            format!(
                "<div class=\"alert alert-success\">{}: {} {}</div>\
<ul class=\"list-disc ml-6\">{list}</ul><a class=\"btn\" href=\"/ui/chains/{name}\">← {}</a>",
                t(lang, "chains.deployed"),
                steps.len(),
                t(lang, "chains.nodes"),
                t(lang, "chains.detail"),
            )
        }
        Err(e) => format!(
            "<div class=\"alert alert-error\">{e}</div><a class=\"btn\" href=\"/ui/chains/{name}\">← {}</a>",
            t(lang, "chains.detail"),
        ),
    };
    Html(layout(lang, &t(lang, "chains.deploy"), "chains", &body)).into_response()
}

// ─── Settings (шаг 8 срез 2): язык, SNI, бот ────────────────────────────────

/// Чистая функция сохранения формы настроек. Возвращает заметку: нужна ли
/// перезагрузка serve (токен/enable — холодные; язык/админы/notify — горячие).
fn apply_settings_form(
    sf: &mut StoreFile,
    language: &str,
    sni: &str,
    bot_enabled: bool,
    bot_token: &str,
    bot_admin: &str,
    bot_notify: &str,
) -> &'static str {
    let settings = sf.settings.get_or_insert_with(Default::default);
    settings.language = Some(language.to_string());
    settings.default_reality_sni = Some(sni.trim().to_string());

    let cfg = settings.telegram_bot.get_or_insert_with(Default::default);
    cfg.enabled = bot_enabled;
    if !bot_token.trim().is_empty() {
        cfg.token = Some(bot_token.trim().to_string());
    }
    cfg.admin_ids = List(
        bot_admin
            .split(',')
            .filter_map(|x| x.trim().parse().ok())
            .collect(),
    );
    cfg.notify_chat_id = bot_notify.trim().parse().unwrap_or(0);
    if bot_token.trim().is_empty() {
        "ok"
    } else {
        "restart-serve"
    }
}

fn settings_page_html(sf: &StoreFile, lang: Lang, saved: bool) -> String {
    let settings = sf.settings.as_ref();
    let lang_cur = settings.map(|x| s_ref(x.language.as_deref())).unwrap_or("ru");
    let sni_cur = settings.map(|x| s_ref(x.default_reality_sni.as_deref())).unwrap_or("");
    let (bot_enabled, bot_token_set, admins, notify) = settings
        .and_then(|x| x.telegram_bot.as_ref())
        .map(|c| {
            (
                c.enabled,
                s(&c.token).is_empty(),
                c.admin_ids
                    .iter()
                    .map(|a| a.to_string())
                    .collect::<Vec<_>>()
                    .join(","),
                c.notify_chat_id,
            )
        })
        .unwrap_or((false, true, String::new(), 0));
    let sel = |v: &str, cur: &str| if v == cur { " selected" } else { "" };
    let keys = settings.map(|x| x.ssh_keys.clone()).unwrap_or_default();
    let mut key_rows = String::new();
    for k in keys.iter() {
        key_rows.push_str(&format!(
            "<tr><td>{}</td><td><span class=\"badge badge-sm\">{}</span></td><td class=\"font-mono text-xs\">{}</td><td>{}</td>\
<td><form method=\"post\" action=\"/ui/settings/keys-delete\" class=\"m-0\">\
<input type=\"hidden\" name=\"id\" value=\"{}\"><button class=\"btn btn-xs btn-error\">✕</button></form></td></tr>",
            k.name,
            k.source,
            k.key_path.as_deref().unwrap_or("(data)"),
            k.fingerprint.as_deref().unwrap_or("—"),
            k.id,
        ));
    }
    let keys_section = format!(
        "<div class=\"card bg-base-200 p-6 mt-4\">\
<h2 class=\"text-lg mb-2\">{}</h2>\
<table class=\"table table-sm\"><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>fingerprint</th><th></th></tr></thead><tbody>{key_rows}</tbody></table>\
<form method=\"post\" action=\"/ui/settings/keys-add\" class=\"flex flex-col gap-2 mt-2\">\
<div class=\"grid grid-cols-2 gap-2\">\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<input name=\"name\" class=\"input input-bordered w-full\" required></div>\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<input name=\"key_path\" class=\"input input-bordered w-full\" placeholder=\"C:\\\\Users\\\\...\\\\id_ed25519\"></div>\
</div>\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<textarea name=\"key_data\" class=\"textarea textarea-bordered w-full font-mono text-xs\" rows=\"4\" placeholder=\"-----BEGIN OPENSSH PRIVATE KEY-----\"></textarea></div>\
<p class=\"text-sm opacity-70\">{}</p>\
<button class=\"btn btn-sm\">{}</button></form></div>",
        t(lang, "settings.ssh_keys"),
        t(lang, "settings.key_name"),
        t(lang, "users.protocols"),
        t(lang, "chains.transport_port"),
        t(lang, "settings.key_name"),
        t(lang, "settings.key_path"),
        t(lang, "settings.key_data"),
        t(lang, "settings.key_hint"),
        t(lang, "settings.key_add"),
    );
    let saved_note = if saved {
        format!("<div class=\"alert alert-success\">{}</div>", t(lang, "settings.saved"))
    } else {
        String::new()
    };
    format!(
        "{saved_note}\
<h1 class=\"text-2xl mb-4\">{}</h1>\
<form method=\"post\" action=\"/ui/settings\" class=\"card bg-base-200 p-6 gap-4\">\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<select name=\"language\" class=\"select select-bordered w-full\">\
<option value=\"ru\"{}>Русский</option>\
<option value=\"en\"{}>English</option>\
</select></div>\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<input name=\"sni\" value=\"{}\" class=\"input input-bordered w-full\" placeholder=\"www.microsoft.com\"></div>\
<div class=\"divider\"></div>\
<h2 class=\"text-lg\">{}</h2>\
<label class=\"label cursor-pointer\"><span class=\"label-text\">{}</span>\
<input type=\"checkbox\" name=\"bot_enabled\" class=\"checkbox\"{}></label>\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<input name=\"bot_token\" type=\"password\" value=\"\" class=\"input input-bordered w-full\" placeholder=\"{}\"></div>\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<input name=\"bot_admin\" value=\"{}\" class=\"input input-bordered w-full\"></div>\
<div><label class=\"label\"><span class=\"label-text\">{}</span></label>\
<input name=\"bot_notify\" value=\"{}\" class=\"input input-bordered w-full\"></div>\
<p class=\"text-sm opacity-70\">{}</p>\
<button class=\"btn btn-primary mt-2\">{}</button>\
</form>{keys_section}",
        t(lang, "settings.title"),
        t(lang, "settings.language"),
        sel("ru", lang_cur),
        sel("en", lang_cur),
        t(lang, "settings.sni"),
        sni_cur,
        t(lang, "settings.bot_title"),
        t(lang, "settings.bot_enabled"),
        if bot_enabled { " checked" } else { "" },
        t(lang, "settings.bot_token"),
        if bot_token_set { "•••••" } else { "" },
        t(lang, "settings.bot_admin"),
        admins,
        t(lang, "settings.bot_notify"),
        notify,
        t(lang, "settings.bot_note"),
        t(lang, "common.save"),
    )
}

fn s_ref(v: Option<&str>) -> &str {
    v.unwrap_or("")
}

async fn settings_page(State(st): State<AppState>, jar: CookieJar) -> Response {
    authed(&st, &jar, Html({
        let sf = load_store(&st);
        let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
        layout(lang, &t(lang, "settings.title"), "settings", &settings_page_html(&sf, lang, false))
    }))
}

#[derive(Deserialize)]
pub struct SettingsForm {
    pub language: String,
    pub sni: String,
    pub bot_enabled: Option<String>,
    pub bot_token: String,
    pub bot_admin: String,
    pub bot_notify: String,
}

async fn settings_save(
    State(st): State<AppState>,
    jar: CookieJar,
    Form(f): Form<SettingsForm>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let mut sf = load_store(&st);
    let lang = normalize(&f.language);
    let need_restart = apply_settings_form(
        &mut sf,
        &f.language,
        &f.sni,
        f.bot_enabled.is_some(),
        &f.bot_token,
        &f.bot_admin,
        &f.bot_notify,
    );
    let save_res = save_store(&st, &sf);
    let note = match (save_res, need_restart) {
        (Err(e), _) => e,
        (_, "restart-serve") => t(lang, "settings.bot_restart").to_string(),
        _ => String::new(),
    };
    let mut body = settings_page_html(&sf, lang, true);
    if !note.is_empty() {
        body = format!("<div class=\"alert alert-warning\">{note}</div>{body}");
    }
    Html(layout(lang, &t(lang, "settings.title"), "settings", &body)).into_response()
}

// ─── SSH-key менеджер (реестр settings.ssh_keys) ─────────────────────────────

/// Fingerprint приватного ключа (PEM-текст): SHA256 публичной половины
/// (формат TOFU-реестра — crate::ssh::fingerprint_sha256).
fn ssh_key_fingerprint_pem(pem: &str) -> Result<String, String> {
    let kp = russh_keys::decode_secret_key(pem, None).map_err(|e| format!("ключ не парсится: {e}"))?;
    let pk = kp
        .clone_public_key()
        .map_err(|e| format!("публичная половина: {e}"))?;
    Ok(format!("SHA256:{}", pk.fingerprint()))
}

/// Fingerprint ключа-файла (key_path): файл существует и парсится.
fn ssh_key_fingerprint_path(path: &str) -> Result<String, String> {
    let kp = russh_keys::load_secret_key(std::path::Path::new(path), None)
        .map_err(|e| format!("файл ключа не парсится: {e}"))?;
    let pk = kp
        .clone_public_key()
        .map_err(|e| format!("публичная половина: {e}"))?;
    Ok(format!("SHA256:{}", pk.fingerprint()))
}

#[derive(Deserialize)]
pub struct SshKeyForm {
    pub name: String,
    pub key_path: String,
    pub key_data: String,
}

async fn settings_keys_add(
    State(st): State<AppState>,
    jar: CookieJar,
    Form(f): Form<SshKeyForm>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let mut sf = load_store(&st);
    let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    let fp = if !f.key_data.trim().is_empty() {
        ssh_key_fingerprint_pem(f.key_data.trim())
    } else if !f.key_path.trim().is_empty() {
        ssh_key_fingerprint_path(f.key_path.trim())
    } else {
        Err(t(lang, "settings.key_need_data").to_string())
    };
    let body = match fp {
        Err(e) => format!("<div class=\"alert alert-error\">{e}</div>{}", settings_page_html(&sf, lang, false)),
        Ok(fp) => {
            let entry = crate::model::SshKeyEntry {
                id: crate::crypto::random_hex(8),
                name: f.name.trim().to_string(),
                key_path: (!f.key_path.trim().is_empty()).then(|| f.key_path.trim().to_string()),
                key_data: (!f.key_data.trim().is_empty()).then(|| f.key_data.trim().to_string()),
                source: "manual".into(),
                fingerprint: Some(fp),
            };
            let name = entry.name.clone();
            sf.settings
                .get_or_insert_with(Default::default)
                .ssh_keys
                .0
                .push(entry);
            match save_store(&st, &sf) {
                Ok(()) => format!(
                    "<div class=\"alert alert-success\">{}: {name}</div>{}",
                    t(lang, "settings.key_added"),
                    settings_page_html(&load_store(&st), lang, false)
                ),
                Err(e) => format!("<div class=\"alert alert-error\">{e}</div>{}", settings_page_html(&sf, lang, false)),
            }
        }
    };
    Html(layout(lang, &t(lang, "settings.title"), "settings", &body)).into_response()
}

async fn settings_keys_delete(
    State(st): State<AppState>,
    jar: CookieJar,
    Form(f): Form<SshKeyDeleteForm>,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    let mut sf = load_store(&st);
    let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    if let Some(s) = sf.settings.as_mut() {
        s.ssh_keys.0.retain(|k| k.id != f.id);
    }
    let _ = save_store(&st, &sf);
    Html(layout(
        lang,
        &t(lang, "settings.title"),
        "settings",
        &settings_page_html(&load_store(&st), lang, false),
    ))
    .into_response()
}

#[derive(Deserialize)]
pub struct SshKeyDeleteForm {
    pub id: String,
}

async fn users_page(State(st): State<AppState>, jar: CookieJar) -> Response {    authed(&st, &jar, Html({
        let sf = load_store(&st);
        let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
        let mut rows = String::new();
        for u in sf.users.iter() {
            let status = u.compute_status();
            let protos = u.protocols.join(", ");
            rows.push_str(&format!(
                "<tr class=\"hover\"><td><a class=\"link\" href=\"/ui/users/{}/links\">{}</a></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                u.id,
                u.name,
                protos,
                u.expires_at.as_deref().unwrap_or("—"),
                status_badge(status, lang),
                u.created_at,
            ));
        }
        let table = if sf.users.is_empty() {
            format!("<div class=\"alert\">{}</div>", t(lang, "users.none"))
        } else {
            format!(
                "<table class=\"table\"><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>{rows}</tbody></table>",
                t(lang, "users.name"),
                t(lang, "users.protocols"),
                t(lang, "users.expires"),
                t(lang, "users.status"),
                t(lang, "users.created"),
            )
        };
        let protos = ["vless-reality", "awg", "naive", "mieru", "trusttunnel", "mtproxy"];
        let checks: String = protos
            .iter()
            .map(|p| format!(
                "<label class=\"label cursor-pointer gap-2\"><input type=\"checkbox\" name=\"protocols\" value=\"{p}\" class=\"checkbox checkbox-sm\"/><span class=\"label-text\">{p}</span></label>"
            ))
            .collect();
        let form = format!(
            "<div class=\"card bg-base-200 p-4 mt-6\"><h2 class=\"text-lg mb-2\">{}</h2>\
<form method=\"post\" action=\"/ui/users\" class=\"flex flex-wrap gap-4 items-end\">\
<input class=\"input input-bordered\" name=\"name\" placeholder=\"{}\" required>\
<input class=\"input input-bordered w-40\" type=\"number\" name=\"days\" min=\"0\" value=\"0\" title=\"{}\">\
<div class=\"flex flex-wrap gap-2\">{checks}</div>\
<button class=\"btn btn-primary\">{}</button></form></div>",
            t(lang, "users.add"),
            t(lang, "users.name"),
            t(lang, "users.days"),
            t(lang, "common.save"),
        );
        layout(
            lang,
            &t(lang, "users.title"),
            "users",
            &format!("<h1 class=\"text-2xl mb-4\">{}</h1>{table}{form}", t(lang, "users.title")),
        )
    }))
}

async fn user_add(
    State(st): State<AppState>,
    jar: CookieJar,
    body: axum::body::Bytes,
) -> Response {
    if !session_ok(&jar, &st) {
        return Redirect::to("/ui/login").into_response();
    }
    // form_urlencoded вручную: повторяющиеся ключи (protocols checkboxes)
    // и одиночные значения должны работать одинаково (serde_urlencoded
    // принимает только повторения — чекбокс с одним протоколом падал).
    let fields: Vec<(String, String)> = form_urlencoded::parse(&body)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let get1 = |k: &str| fields.iter().find(|(kk, _)| kk == k).map(|(_, v)| v.clone());
    let protocols: Vec<String> = fields
        .iter()
        .filter(|(kk, _)| kk == "protocols")
        .map(|(_, v)| v.clone())
        .collect();
    let name = get1("name").unwrap_or_default();
    let days: i64 = get1("days").and_then(|d| d.parse().ok()).unwrap_or(0);
    if name.trim().is_empty() {
        return Redirect::to("/ui/users").into_response();
    }
    let mut sf = load_store(&st);
    let mut u = usersvc::create_user(&name, &protocols, days);
    usersvc::assign_awg_addresses(&mut sf, "");
    usersvc::ensure_user_creds(&mut u);
    usersvc::ensure_user_awg_address(&mut u, &usersvc::taken_awg_addresses(&sf), "");
    u.subscription_token = Some(usersvc::mint_subscription_token());
    let name = u.name.clone();
    sf.users.0.push(u);
    let _ = save_store(&st, &sf);
    eprintln!("web: user added: {name}");
    Redirect::to("/ui/users").into_response()
}

async fn user_links(
    State(st): State<AppState>,
    jar: CookieJar,
    AxPath(id): AxPath<String>,
) -> Response {
    authed(&st, &jar, Html({
        let sf = load_store(&st);
        let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
        let body = match sf.users.iter().find(|u| u.id == id) {
            None => format!("<div class=\"alert alert-error\">user {id}: not found</div>"),
            Some(u) => {
                let mut rows = String::new();
                for node in sf.node_infos.iter() {
                    for (i, ib) in node.inbounds.0.iter().enumerate() {
                        // протокол клиента ↔ протокол инбаунда
                        let proto_match = match ib.protocol.as_str() {
                            "vless-reality" => crate::model::s(&u.vless_uuid) == crate::model::s(&ib.uuid)
                                || crate::model::s(&u.vless_uuid).len() == 36,
                            "naive" => ib.protocol == "naive",
                            "mieru" => ib.protocol == "mieru",
                            "trusttunnel" => ib.protocol == "trusttunnel",
                            "awg" => u
                                .protocols
                                .iter()
                                .any(|p| p == "awg"),
                            _ => false,
                        };
                        // ForUsers-фильтр инбаунда
                        if !ib.for_users.0.is_empty() && !ib.for_users.iter().any(|x| *x == u.id) {
                            continue;
                        }
                        if !proto_match {
                            continue;
                        }
                        let ip = node.host.addr.split(':').next().unwrap_or(&node.host.addr);
                        // AWG: полный клиентский .conf (копируемый на устройство),
                        // материал инбаунда персистентен (закон п.8, Rule 5).
                        let cell = if ib.protocol == "awg" {
                            match crate::awg::inbound_client_conf(ib, ip, u) {
                                Ok(conf) => {
                                    format!(
                                        "<pre class=\"font-mono text-xs whitespace-pre-wrap\">{}</pre>",
                                        conf
                                    )
                                }
                                Err(e) => format!("<span class=\"text-error\">awg conf: {e}</span>"),
                            }
                        } else {
                            singbox::build_client_uri(singbox::ClientUriParams {
                                proto: ib.protocol.as_str(),
                                ip,
                                port: ib.port,
                                uuid: crate::model::s(&u.vless_uuid),
                                pub_key: crate::model::s(&ib.server_pub_key),
                                short_id: crate::model::s(&ib.short_id),
                                name: &format!("{}-{}", u.name, ib.protocol),
                                user: Some(u),
                                sni: "",
                            })
                        };
                        rows.push_str(&format!(
                            "<tr><td>{} ({})</td><td class=\"font-mono text-xs break-all\">{cell}</td></tr>",
                            node.host.id,
                            singbox::inbound_tag(ib, i),
                        ));
                    }
                }
                let table = if rows.is_empty() {
                    format!("<div class=\"alert\">{}</div>", t(lang, "users.none"))
                } else {
                    format!("<table class=\"table\"><tbody>{rows}</tbody></table>")
                };
                // AWG-цепи юзера: клиентский .conf через kernel awg0 entry
                // (цепь = проводка, п.7; материал персистентен — Rule 5).
                let mut chain_confs = String::new();
                for c in sf.chains.iter() {
                    if c.user_protocol.as_deref() != Some(crate::model::USER_PROTOCOL_AWG)
                        || !u.chain_names.iter().any(|cn| *cn == c.name)
                    {
                        continue;
                    }
                    chain_confs.push_str(&format!(
                        "<h2 class=\"text-lg mt-4 mb-2\">{} ({})</h2>",
                        c.name,
                        t(lang, "chains.deploy"),
                    ));
                    match crate::chains::chain_awg_client_conf(c, u) {
                        Ok(conf) => chain_confs.push_str(&format!(
                            "<pre class=\"font-mono text-xs whitespace-pre-wrap\">{conf}</pre>"
                        )),
                        Err(e) => chain_confs
                            .push_str(&format!("<div class=\"alert alert-error\">awg chain conf: {e}</div>")),
                    }
                }
                // MTProxy: tg://proxy-ссылки по нодам юзера (Go collectUserLinks)
                let mut mt_links = String::new();
                if !crate::model::s(&u.mtproxy_secret).is_empty() && !u.mtproxy_nodes.is_empty() {
                    for nid in u.mtproxy_nodes.iter() {
                        let Some(node) = sf.node_infos.iter().find(|n| n.host.id == *nid) else {
                            continue;
                        };
                        let addr = node.host.addr.split(':').next().unwrap_or(&node.host.addr);
                        let mut port = 443;
                        for ib in node.inbounds.iter() {
                            if ib.protocol == "mtproxy" && ib.port > 0 {
                                port = ib.port;
                                break;
                            }
                        }
                        let secret = crate::singbox::mtproxy_full_secret(
                            crate::model::s(&u.mtproxy_secret),
                            crate::model::s(&u.mtproxy_domain),
                        );
                        let link = format!("tg://proxy?server={addr}&port={port}&secret={secret}");
                        mt_links.push_str(&format!(
                            "<div class=\"font-mono text-xs break-all\"><a class=\"link\" href=\"{link}\">{link}</a></div>"
                        ));
                    }
                }
                if !mt_links.is_empty() {
                    chain_confs.push_str(&format!(
                        "<h2 class=\"text-lg mt-4 mb-2\">MTProxy (tg://proxy)</h2>{mt_links}"
                    ));
                }
                format!(
                    "<h1 class=\"text-2xl mb-2\">{}: {}</h1>\
<p class=\"mb-4 opacity-70\">{}: {}</p>{table}{chain_confs}",
                    t(lang, "users.links"),
                    u.name,
                    t(lang, "users.status"),
                    status_badge(u.compute_status(), lang),
                )
            }
        };
        layout(lang, &t(lang, "users.links"), "users", &body)
    }))
}


/// Страница подписок: токен + локальная ссылка /sub/<token> на каждого
/// клиента. Раздача с нод — caddy /sub/<token> (CLI subs push), панель тоже
/// раздаёт сама (когда установлена на сервер — шаг 10).
async fn subs_page(State(st): State<AppState>, jar: CookieJar) -> Response {
    authed(&st, &jar, Html({
        let sf = load_store(&st);
        let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
        let mut rows = String::new();
        for u in sf.users.iter() {
            let tok = crate::model::s(&u.subscription_token);
            let link_cell = if tok.is_empty() {
                "—".to_string()
            } else {
                format!("/sub/{tok} <a class=\"link\" href=\"/sub/{tok}\">открыть</a>")
            };
            rows.push_str(&format!(
                "<tr><td>{}</td><td class=\"font-mono text-xs\">{link_cell}</td><td>{}</td></tr>",
                u.name,
                status_badge(u.compute_status(), lang),
            ));
        }
        let table = if sf.users.is_empty() {
            format!("<div class=\"alert\">{}</div>", t(lang, "subs.none"))
        } else {
            format!(
                "<table class=\"table\"><thead><tr><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>{rows}</tbody></table>",
                t(lang, "users.name"),
                t(lang, "subs.link"),
                t(lang, "users.status"),
            )
        };
        layout(
            lang,
            &t(lang, "subs.title"),
            "subs",
            &format!(
                "<h1 class=\"text-2xl mb-4\">{}</h1>{table}\
<p class=\"text-xs opacity-60 mt-4\">{}</p>",
                t(lang, "subs.title"),
                t(lang, "subs.host_hint"),
            ),
        )
    }))
    .into_response()
}

/// ПУБЛИЧНЫЙ /sub/{token}: конфиг-блоб клиента по токену (Go:
/// handleSubscription). Статусы disabled/expired/limited -> 404 (подписка
/// перестаёт работать при деактивации); start_on_first_use — штамп FirstUseAt
/// на первом fetch; legacy-юзер без токена — минт на первом fetch.
async fn sub_endpoint(
    State(st): State<AppState>,
    AxPath(token): AxPath<String>,
    headers: axum::http::HeaderMap,
) -> Response {
    if token.is_empty() {
        return not_found();
    }
    let mut sf = load_store(&st);
    let Some(pos) = sf
        .users
        .iter()
        .position(|u| crate::model::s(&u.subscription_token) == token)
    else {
        return not_found(); // неизвестный токен — не раскрываем существование
    };
    {
        let u = &sf.users[pos];
        match u.compute_status() {
            "disabled" | "expired" | "limited" => return not_found(),
            _ => {}
        }
    }
    // lazy backfill токена + штамп first_use (Go: SaveUser)
    let u = &mut sf.users[pos];
    let mut dirty = false;
    if crate::model::s(&u.subscription_token).is_empty() {
        u.subscription_token = Some(usersvc::mint_subscription_token());
        dirty = true;
    }
    if crate::model::s(&u.expire_strategy) == crate::model::panel::EXPIRE_START_ON_FIRST_USE
        && !crate::model::is_set(&u.first_use_at)
    {
        u.first_use_at = Some(crate::ssh::now_rfc3339());
        dirty = true;
    }
    if dirty {
        let _ = save_store(&st, &sf);
    }
    let u = sf.users[pos].clone();

    let links = subs::collect_user_links(&sf, &u);
    if links.is_empty() {
        return not_found();
    }

    let ua = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let accept = headers
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let format = if subs::wants_html_sub(accept, ua) {
        "html"
    } else {
        subs::default_sub_format_by_ua(ua)
    };

    let blobs = subs::render_blobs(&u, &links);
    let (ct, disp, body) = match format {
        "vpn" => ("text/plain; charset=utf-8", "inline", blobs.vpn),
        "clash" | "clashmeta" | "mihomo" => (
            "text/yaml; charset=utf-8",
            "attachment; filename=\"clash.yaml\"",
            blobs.clash,
        ),
        "singbox" | "sing-box" | "sfa" | "sfi" => {
            if blobs.singbox.is_empty() {
                return not_found();
            }
            (
                "application/json; charset=utf-8",
                "attachment; filename=\"config.json\"",
                blobs.singbox,
            )
        }
        "html" => ("text/html; charset=utf-8", "inline", blobs.html),
        "base64" => ("text/plain; charset=utf-8", "attachment; filename=\"sub\"", blobs.b64),
        _ => ("text/plain; charset=utf-8", "inline", blobs.raw),
    };
    let mut resp = (axum::http::StatusCode::OK, body).into_response();
    if let Ok(v) = ct.parse() {
        resp.headers_mut().insert(axum::http::header::CONTENT_TYPE, v);
    }
    if let Ok(v) = disp.parse() {
        resp.headers_mut()
            .insert(axum::http::header::CONTENT_DISPOSITION, v);
    }
    for (k, v) in subs::sub_info_headers(&u) {
        if let (Ok(name), Ok(val)) = (
            axum::http::header::HeaderName::try_from(k.as_str()),
            axum::http::HeaderValue::try_from(v),
        ) {
            resp.headers_mut().insert(name, val);
        }
    }
    resp
}

fn not_found() -> Response {
    (axum::http::StatusCode::NOT_FOUND, "not found").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PanelSettings;

    fn sf_with_bot() -> StoreFile {
        let mut sf = StoreFile::new();
        sf.settings = Some(PanelSettings {
            language: Some("ru".into()),
            telegram_bot: Some(crate::model::TelegramBotConfig {
                enabled: true,
                token: Some("old-token".into()),
                admin_ids: List(vec![1]),
                notify_chat_id: 111,
            }),
            ..Default::default()
        });
        sf
    }

    #[test]
    fn settings_merge_keeps_token_when_empty() {
        let mut sf = sf_with_bot();
        let note = apply_settings_form(&mut sf, "en", "cloudflare.com", true, "", "42, 7", "999");
        assert_eq!(note, "ok");
        let stg = sf.settings.as_ref().unwrap();
        assert_eq!(stg.language.as_deref(), Some("en"));
        assert_eq!(stg.default_reality_sni.as_deref(), Some("cloudflare.com"));
        let bot = stg.telegram_bot.as_ref().unwrap();
        assert!(bot.enabled);
        assert_eq!(s(&bot.token), "old-token", "пустой токен = не трогаем");
        assert_eq!(bot.admin_ids.0, vec![42, 7]);
        assert_eq!(bot.notify_chat_id, 999);
    }

    #[test]
    fn settings_merge_new_token_needs_restart() {
        let mut sf = sf_with_bot();
        let note = apply_settings_form(&mut sf, "ru", "", false, "new-token", "", "0");
        assert_eq!(note, "restart-serve");
        let stg = sf.settings.as_ref().unwrap();
        assert_eq!(
            stg.telegram_bot.as_ref().unwrap().token.as_deref(),
            Some("new-token")
        );
        assert!(!stg.telegram_bot.as_ref().unwrap().enabled);
        assert!(stg.telegram_bot.as_ref().unwrap().admin_ids.0.is_empty());
        // пустые поля → настройки обнуляются (форма = полное состояние)
        assert_eq!(stg.default_reality_sni.as_deref(), Some(""));
    }

    #[test]
    fn settings_creates_bot_config_if_absent() {
        let mut sf = StoreFile::new();
        let note = apply_settings_form(&mut sf, "ru", "", true, "tok", "5", "1");
        assert_eq!(note, "restart-serve");
        let bot = sf.settings.unwrap().telegram_bot.unwrap();
        assert!(bot.enabled);
        assert_eq!(s(&bot.token), "tok");
        assert_eq!(bot.admin_ids.0, vec![5]);
    }

    #[test]
    fn auth_limiter_locks_after_five() {
        let ip = format!("203.0.113.{}", crate::crypto::random_hex(4));
        auth_clear(&ip);
        for _ in 0..4 {
            assert!(!auth_record_fail(&ip), "до 5-й неудачи без lockout");
            assert!(!auth_locked(&ip));
        }
        assert!(auth_record_fail(&ip), "5-й фейл — переход в lockout");
        assert!(auth_locked(&ip), "IP заблокирован");
        // успех сбрасывает
        auth_clear(&ip);
        assert!(!auth_locked(&ip));
    }

    #[test]
    fn ssh_key_fingerprint_pem_and_path() {
        let kp = russh_keys::key::KeyPair::generate_ed25519();
        let mut buf = Vec::new();
        russh_keys::encode_pkcs8_pem(&kp, &mut buf).unwrap();
        let pem = String::from_utf8(buf).unwrap();
        let fp = ssh_key_fingerprint_pem(&pem).unwrap();
        assert!(fp.starts_with("SHA256:") && fp.len() >= 40, "OpenSSH SHA256 fingerprint");
        // тот же ключ из файла → тот же fingerprint
        let dir = std::env::temp_dir().join(format!("ab-key-test-{}", crate::crypto::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("test_ed25519");
        std::fs::write(&p, &pem).unwrap();
        let fp2 = ssh_key_fingerprint_path(p.to_str().unwrap()).unwrap();
        assert_eq!(fp, fp2, "PEM и файл — один ключ");
        let _ = std::fs::remove_dir_all(&dir);
        // мусор — громкий отказ
        assert!(ssh_key_fingerprint_pem("not a key").is_err());
    }

    #[test]
    fn inspect_cards_and_hx_boost() {
        // hx-boost на body — SPA-навигация без перезагрузок (косметика v2)
        let sf = sf_with_bot();
        let html = settings_page_html(&sf, crate::i18n::Lang("ru"), false);
        // layout рендерится вокруг body страницы — проверяем через login layout
        let l = layout(crate::i18n::Lang("ru"), "t", "dash", "x");
        assert!(l.contains("hx-boost=\"true\""), "hx-boost на body");

        // adopted-карточки: рендер синтетического отчёта
        let mut report = crate::inspect::InspectReport {
            addr: "1.2.3.4:22".into(),
            os: Some("Debian GNU/Linux 12".into()),
            ..Default::default()
        };
        report.items.push(crate::inspect::Detected {
            kind: "caddy".into(),
            role: crate::inspect::Role::Utility,
            unit: Some("caddy".into()),
            active: true,
            version: Some("v2.11.9".into()),
            ..Default::default()
        });
        report.primary_vpn = Some(crate::inspect::Detected {
            kind: "amnezia-box".into(),
            role: crate::inspect::Role::Vpn,
            unit: Some("amnezia-box".into()),
            active: false,
            config_path: Some("/opt/amnezia/amnezia.conf".into()),
            ..Default::default()
        });
        report.panel = Some(crate::inspect::PanelInfo {
            kind: "3x-ui".into(),
            db_path: "/etc/x-ui/x-ui.db".into(),
            service: "x-ui".into(),
            active: true,
        });
        let html = inspect_cards_html(crate::i18n::Lang("ru"), &report, 3);
        assert!(html.contains("caddy"), "utility в таблице");
        assert!(html.contains("ACTIVE"));
        assert!(html.contains("v2.11.9"));
        assert!(html.contains("adopted-кандидат: amnezia-box"), "primary VPN card");
        assert!(html.contains("панель: 3x-ui"), "panel card");
        assert!(html.contains("/etc/x-ui/x-ui.db"));
        assert!(html.contains("знаний применено") && html.contains("3"), "applied count");
        // пустая нода — громкое «чистый сервер»
        let empty = crate::inspect::InspectReport { addr: "x".into(), ..Default::default() };
        assert!(inspect_cards_html(crate::i18n::Lang("ru"), &empty, 0).contains("чистый сервер"));
    }

    #[test]
    fn settings_page_renders_form() {
        let sf = sf_with_bot();
        let html = settings_page_html(&sf, crate::i18n::Lang("ru"), true);
        assert!(html.contains("alert alert-success"));
        assert!(html.contains("name=\"language\""));
        assert!(html.contains("name=\"bot_admin\""));
        assert!(html.contains("value=\"1\""), "админы подставлены");
        // SSH-key менеджер в форме
        assert!(html.contains("settings/keys-add"), "форма добавления ключа");
        assert!(html.contains("name=\"key_data\""), "PEM-textarea");
        let mut sf2 = sf_with_bot();
        sf2.settings.as_mut().unwrap().ssh_keys.0.push(crate::model::SshKeyEntry {
            id: "k1".into(),
            name: "test-key".into(),
            key_path: Some("C:\\keys\\id_ed25519".into()),
            source: "manual".into(),
            fingerprint: Some("SHA256:AAAA".into()),
            ..Default::default()
        });
        let html2 = settings_page_html(&sf2, crate::i18n::Lang("ru"), false);
        assert!(html2.contains("test-key") && html2.contains("SHA256:AAAA"), "ключ в реестре");
        assert!(html2.contains("settings/keys-delete"), "кнопка удаления");
    }

    #[test]
    fn inbound_material_generation() {
        let ib = build_standalone_inbound("vless-reality", 8443, "", "2", "bedrock").unwrap();
        assert_eq!(ib.protocol, "vless-reality");
        assert_eq!(ib.port, 8443);
        assert_eq!(s(&ib.source), "standalone");
        assert!(!s(&ib.uuid).is_empty(), "shared uuid");
        assert!(!s(&ib.server_priv_key).is_empty(), "reality priv");
        assert_eq!(
            s(&ib.server_pub_key),
            crate::crypto::reality_public(&s(&ib.server_priv_key)).unwrap(),
            "pub выводится из priv"
        );
        assert_eq!(s(&ib.short_id).len(), 8, "short_id 8 hex");
        assert_eq!(s(&ib.server_name), crate::singbox::DEFAULT_SNI, "пустой SNI = дефолт");
        // mieru: без reality-материала
        let ib = build_standalone_inbound("mieru", 20101, "", "2", "bedrock").unwrap();
        assert!(s(&ib.server_priv_key).is_empty());
        assert!(s(&ib.uuid).is_empty());
        // awg: версия 2 + пресет в obfuscation; v3 — userspace fallback (ок)
        let ib = build_standalone_inbound("awg", 51841, "", "2", "java").unwrap();
        assert_eq!(s(&ib.awg_version), "2");
        assert_eq!(s(&ib.obfuscation), "java");
        assert!(s(&ib.server_priv_key).is_empty(), "материал — на деплое (ensure)");
        let ib3 = build_standalone_inbound("awg", 51843, "", "3", "bedrock").unwrap();
        assert_eq!(s(&ib3.awg_version), "3", "v3 userspace — разрешён");
        // mtproxy: node-level инбаунд (порт только; юзеры из стора)
        let ibm = build_standalone_inbound("mtproxy", 443, "", "2", "bedrock").unwrap();
        assert_eq!(ibm.protocol, "mtproxy");
        assert!(s(&ibm.tag).contains("mtproxy"), "тег содержит протокол");
        assert!(build_standalone_inbound("awg", 51841, "", "4", "bedrock")
            .unwrap_err()
            .contains("не поддерживается"));
        // валидация
        assert!(build_standalone_inbound("vless-reality", 0, "", "2", "bedrock").is_err());
        assert!(build_standalone_inbound("vless-reality", 70000, "", "2", "bedrock").is_err());
        assert!(build_standalone_inbound("tuic", 443, "", "2", "bedrock")
            .unwrap_err()
            .contains("не поддерживается"));
        // mtproxy node-level: юзеры из стора — нода с назначенным юзером
        // рендерит inbound с его секретом (FakeTLS full secret)
        let mut sf = StoreFile::new();
        let mut u = crate::model::User {
            id: "u1".into(),
            name: "alice".into(),
            active: true,
            mtproxy_secret: Some("a1b2c3d4e5f60718293a4b5c6d7e8f90".into()),
            mtproxy_domain: Some("disk.yandex.ru".into()),
            mtproxy_nodes: crate::model::List(vec!["n1".into()]),
            ..Default::default()
        };
        sf.users.0.push(u);
        let mtp = crate::usersvc::list_mtproxy_users_for_node(&sf, "n1");
        assert_eq!(mtp.len(), 1, "юзер назначен на ноду");
        let inb = crate::singbox::build_mtproxy_node_inbound(
            "mtp-in",
            443,
            &mtp
                .iter()
                .map(|u| {
                    (
                        u.name.clone(),
                        crate::model::s(&u.mtproxy_secret).to_string(),
                        crate::model::s(&u.mtproxy_domain).to_string(),
                    )
                })
                .collect::<Vec<_>>(),
        );
        let j = serde_json::to_value(&inb).unwrap();
        assert_eq!(j["type"], "mtproxy");
        assert_eq!(
            j["users"][0]["secret"],
            format!("ee{}{}", "a1b2c3d4e5f60718293a4b5c6d7e8f90", {
                let d = "disk.yandex.ru";
                d.bytes().map(|b| format!("{b:02x}")).collect::<String>()
            }),
            "ee + secret + hex(domain)"
        );
        // tg://proxy-ссылка (Go collectUserLinks)
        let link = crate::singbox::mtproxy_full_secret(
            "a1b2c3d4e5f60718293a4b5c6d7e8f90",
            "disk.yandex.ru",
        );
        assert!(link.starts_with("ee") && link.len() == 2 + 32 + "disk.yandex.ru".len() * 2);
    }

    #[test]
    fn awg_material_deterministic_and_idempotent() {
        // Rule 5: ensure не трогает существующее; сид даёт bit-одинаковые
        // параметры серверу и клиенту (генератор golden-лок).
        let mut ib = build_standalone_inbound("awg", 51841, "", "2", "bedrock").unwrap();
        crate::awg::ensure_inbound_awg_material(&mut ib).unwrap();
        let (priv_a, seed_a) = (s(&ib.server_priv_key).to_string(), s(&ib.awg_seed).to_string());
        assert!(!priv_a.is_empty() && !seed_a.is_empty());
        assert_eq!(s(&ib.awg_server_address), "10.8.0.1/24");
        crate::awg::ensure_inbound_awg_material(&mut ib).unwrap();
        assert_eq!(s(&ib.server_priv_key), priv_a);
        assert_eq!(s(&ib.awg_seed), seed_a);
        // сервер и клиент из ОДНОГО материала: Jc/S/H согласованы.
        // I1-I5 (CPS) — INITIATOR-ONLY: kernel setconf отвергает I1-I5 в
        // conf-теле (живая проверка Debian 13, Go awg_server.go §53) —
        // сервер БЕЗ I1, клиент (приложение) С I1.
        let user = crate::model::User {
            awg_private_key: Some(s(&ib.awg_client_priv).to_string()),
            awg_address: Some("10.8.0.2/32".into()),
            ..Default::default()
        };
        let server = crate::awg::inbound_server_conf(&ib, "1.2.3.4", &[&user], "awg0", "sing-box-tun").unwrap();
        let client = crate::awg::inbound_client_conf(&ib, "1.2.3.4", &user).unwrap();
        for line in ["Jc = ", "S1 = ", "H1 = "] {
            let sv = server.lines().find(|l| l.starts_with(line)).expect(line);
            let cv = client.lines().find(|l| l.starts_with(line)).expect(line);
            assert_eq!(sv, cv, "сервер и клиент согласованы: {line}");
        }
        assert!(!server.contains("\nI1 = "), "kernel setconf отвергает I1-I5 (responder)");
        assert!(client.contains("\nI1 = "), "клиент — initiator, CPS в теле");
        assert!(server.contains("PostUp"), "TUN-overlay PostUp (FORWARD awg0↔tun)");
    }
}

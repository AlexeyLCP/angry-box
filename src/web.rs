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
use crate::model::StoreFile;
use crate::store;
use crate::subs;
use crate::usersvc;
use crate::foreign;
use crate::singbox;
use axum::extract::{Form, Path as AxPath, State};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;
use axum_extra::extract::cookie::Cookie as ExCookie;
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use std::collections::HashSet;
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
        .route("/ui/nodes", get(nodes_page))
        .route("/ui/nodes/{id}", get(node_detail).post(node_replace))
        .route("/ui/nodes/{id}/relay", axum::routing::post(node_relay))
        .route("/ui/users", get(users_page).post(user_add))
        .route("/ui/users/{id}/links", get(user_links))
        .route("/ui/subs", get(subs_page))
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
    Form(f): Form<LoginForm>,
) -> Response {
    let sf = load_store(&st);
    let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
    let hash = sf
        .settings
        .as_ref()
        .map(|s| s.admin_password_hash.clone())
        .unwrap_or_default();
    let ok = !hash.is_empty() && bcrypt::verify(&f.password, &hash).unwrap_or(false);
    if !ok {
        return Html(render_login(&lang, Some(t(lang, "login.failed")))).into_response();
    }
    let token = crate::crypto::random_hex(32);
    st.sessions.lock().unwrap().insert(token.clone());
    (
        jar.add(ExCookie::new(SESSION_COOKIE, token)),
        Redirect::to("/ui"),
    )
        .into_response()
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
</head><body class=\"min-h-screen\">\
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
        let cards = format!(
            "<div class=\"stats stats-vertical sm:stats-horizontal shadow w-full\">\
<div class=\"stat\"><div class=\"stat-title\">{}</div><div class=\"stat-value\">{nodes}</div></div>\
<div class=\"stat\"><div class=\"stat-title\">{}</div><div class=\"stat-value\">{users}</div></div>\
<div class=\"stat\"><div class=\"stat-title\">{}</div><div class=\"stat-value\">{chains}</div></div></div>",
            t(lang, "dash.nodes"),
            t(lang, "dash.users"),
            t(lang, "dash.chains"),
        );
        let empty = if nodes == 0 && users == 0 {
            format!("<div class=\"alert alert-info mt-4\">{}</div>", t(lang, "dash.empty"))
        } else {
            String::new()
        };
        layout(lang, &t(lang, "dash.title"), "dash", &format!("<h1 class=\"text-2xl mb-4\">{}</h1>{cards}{empty}", t(lang, "dash.title")))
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
) -> Response {
    authed(&st, &jar, Html({
        let sf = load_store(&st);
        let lang = normalize(&sf.settings.as_ref().map(|s| s.language.clone().unwrap_or_default()).unwrap_or_default());
        let body = match sf.node_infos.iter().find(|n| n.host.id == id) {
            None => format!("<div class=\"alert alert-error\">node {id}: not found</div>"),
            Some(n) => {
                let mut ib_rows = String::new();
                for ib in n.inbounds.iter() {
                    ib_rows.push_str(&format!(
                        "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                        ib.protocol,
                        ib.port,
                        ib.tag.as_deref().unwrap_or("—"),
                    ));
                }
                let ib_table = if n.inbounds.is_empty() {
                    "—".to_string()
                } else {
                    format!(
                        "<table class=\"table table-sm\"><thead><tr><th>{}</th><th>{}</th><th>tag</th></tr></thead><tbody>{ib_rows}</tbody></table>",
                        t(lang, "users.protocols"),
                        t(lang, "nodes.addr"),
                    )
                };
                let utils: Vec<String> = n
                    .utilities
                    .iter()
                    .map(|u| {
                        format!(
                            "<span class=\"badge badge-sm {}\">{} {}</span>",
                            if u.installed { "badge-success" } else { "badge-ghost" },
                            u.name,
                            u.version.as_deref().unwrap_or("")
                        )
                    })
                    .collect();
                // Реле панели: требует caddy (Go: "Install caddy before
                // enabling the panel relay"), тумблер на карточке.
                let relay_html = if n.utility_installed(crate::model::UTILITY_CADDY) {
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
                    format!("<span class=\"text-sm opacity-60\">{}</span>", t(lang, "nodes.relay_needs_caddy"))
                };
                format!(
                    "<h1 class=\"text-2xl mb-2\">{}: {}</h1>\
<p class=\"mb-4 opacity-70\">{} · {}</p>\
<h2 class=\"text-lg mt-4 mb-2\">{}</h2>{ib_table}\
<h2 class=\"text-lg mt-4 mb-2\">{}</h2><div class=\"flex gap-2\">{}</div>\
<div class=\"card bg-base-200 p-4 mt-6\">\
<h2 class=\"text-lg mb-2\">{}</h2>\
<p class=\"text-sm opacity-70 mb-2\">{}</p>\
<form method=\"post\" action=\"/ui/nodes/{}/replace\">\
<button class=\"btn btn-warning\">{} sing-box</button>\
</form></div>\
<div class=\"card bg-base-200 p-4 mt-6\">\
<h2 class=\"text-lg mb-2\">{}</h2>{relay_html}</div>",
                    t(lang, "nodes.detail"),
                    n.host.id,
                    n.host.addr,
                    n.country.as_deref().unwrap_or("—"),
                    t(lang, "nodes.inbounds"),
                    t(lang, "nodes.utilities"),
                    utils.join(" "),
                    t(lang, "nodes.replace_title"),
                    t(lang, "nodes.replace_hint"),
                    n.host.id,
                    t(lang, "nodes.replace_btn"),
                    t(lang, "nodes.relay_title"),
                )
            }
        };
        layout(lang, &t(lang, "nodes.detail"), "nodes", &body)
    }))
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
                        let uri = singbox::build_client_uri(singbox::ClientUriParams {
                            proto: ib.protocol.as_str(),
                            ip,
                            port: ib.port,
                            uuid: crate::model::s(&u.vless_uuid),
                            pub_key: crate::model::s(&ib.server_pub_key),
                            short_id: crate::model::s(&ib.short_id),
                            name: &format!("{}-{}", u.name, ib.protocol),
                            user: Some(u),
                            sni: "",
                        });
                        rows.push_str(&format!(
                            "<tr><td>{} ({})</td><td class=\"font-mono text-xs break-all\">{}</td></tr>",
                            node.host.id,
                            singbox::inbound_tag(ib, i),
                            uri,
                        ));
                    }
                }
                let table = if rows.is_empty() {
                    format!("<div class=\"alert\">{}</div>", t(lang, "users.none"))
                } else {
                    format!("<table class=\"table\"><tbody>{rows}</tbody></table>")
                };
                format!(
                    "<h1 class=\"text-2xl mb-2\">{}: {}</h1>\
<p class=\"mb-4 opacity-70\">{}: {}</p>{table}",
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

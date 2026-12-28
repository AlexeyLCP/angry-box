//! web.rs — UI v2: Axum + HTMX (правило #1 из 05-rules переносится как есть:
//! никаких React/Vue; шаблоны и i18n en/ru появятся при порте страниц).
//! Хендлеры сразу API-дружелюбны: HTMX-фрагмент или JSON из одного обработчика —
//! задел под будущий мобильный клиент (философия v2, п.7).

use axum::extract::State;
use axum::response::Html;
use axum::routing::get;
use axum::Router;
use crate::store;
use std::path::PathBuf;

#[derive(Clone)]
pub struct AppState {
    pub store_path: PathBuf,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/ui", get(dashboard))
        .with_state(state)
}

async fn dashboard(State(st): State<AppState>) -> Html<String> {
    let (have, encrypted, revision) = match store::read_store(&st.store_path) {
        Ok((v, enc)) => (
            true,
            enc,
            v.get("Revision")
                .map(|r| r.to_string())
                .unwrap_or_else(|| "-".into()),
        ),
        Err(_) => (false, false, String::new()),
    };
    Html(format!(
        "<!doctype html><html lang=\"ru\"><head><meta charset=\"utf-8\">\
         <title>angry-box v2</title></head><body>\
         <h1>angry-box v2 — каркас</h1>\
         <p>store: {path} — {state}{rev}</p>\
         <p>Страницы (nodes / chains / users / subs / settings) портируются по \
         roadmap в .agents/08-v2-rust.md.</p>\
         </body></html>",
        path = st.store_path.display(),
        state = if have {
            if encrypted { "шифрованный" } else { "plaintext" }
        } else {
            "не найден"
        },
        rev = if have {
            format!(", Revision {revision}")
        } else {
            String::new()
        },
    ))
}

//! relay.rs — реле панели (Go: internal/web/relay.go): панель часто за NAT
//! (домашний VPS, роутер), ноды публичны. Для каждой ноды с caddy +
//! panel_relay opt-in держим постоянный ssh -R: нода слушает
//! 127.0.0.1:8900 и мостит в локальный слушатель панели, caddy отдаёт
//! https://panel.<tls_domain> (src/caddy.rs). Реле — транспорт, auth остаётся
//! на панели (TOFU/сессии как обычно).
//!
//! Реестр реле — process-static (Go: package-level relays map); канал
//! принимает forwarded-tcpip в src/ssh.rs (server_channel_open_forwarded_tcpip).

use crate::caddy::PANEL_RELAY_PORT;
use crate::model::UTILITY_CADDY;
use crate::ssh::{StoreGate, SshError};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Реестр активных реле: nodeID → AbortHandle задачи-цикла.
fn relays() -> &'static Mutex<HashMap<String, tokio::task::AbortHandle>> {
    static RELAYS: OnceLock<Mutex<HashMap<String, tokio::task::AbortHandle>>> = OnceLock::new();
    RELAYS.get_or_init(Default::default)
}

/// Запустить (или оставить работающее) реле ноды.
pub fn start_relay(node_id: &str, store_path: PathBuf, listen: &str) {
    let mut map = relays().lock().unwrap();
    if map.contains_key(node_id) {
        return;
    }
    let local_target = relay_local_addr(listen);
    let id = node_id.to_string();
    let handle = tokio::spawn(relay_loop(store_path, id.clone(), local_target));
    map.insert(id, handle.abort_handle());
}

/// Остановить реле ноды (тумблер выключен).
pub fn stop_relay(node_id: &str) {
    if let Some(h) = relays().lock().unwrap().remove(node_id) {
        h.abort();
    }
}

/// Старт всех реле, подходящих по знаниям (Go: StartPanelRelays) —
/// caddy установлен + panel_relay opt-in. Вызывается на serve-старте;
/// знания свежие — если у ноды их нет, реле поднимет тумблер/инспект.
pub fn start_all_relays(store_path: &Path, listen: &str) {
    let sf = crate::store::read_store_typed(store_path)
        .map(|(s, _)| s)
        .unwrap_or_default();
    for n in sf.node_infos.iter() {
        if n.panel_relay && n.utility_installed(UTILITY_CADDY) {
            start_relay(&n.host.id, store_path.to_path_buf(), listen);
        }
    }
}

/// Порт Go relayLocalAddr: listen-адрес панели → диалабельный loopback-цель.
/// 0.0.0.0/[::] переписываются на 127.0.0.1; пустое/кривое — дефолт.
/// shortcut: дефолт 8080 — дефолтный порт панели v2 (в Go было 9080).
pub fn relay_local_addr(listen: &str) -> String {
    const DEFAULT: &str = "127.0.0.1:8080";
    if listen.is_empty() {
        return DEFAULT.into();
    }
    let Some((host, port)) = listen.rsplit_once(':') else {
        return DEFAULT.into();
    };
    if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
        return DEFAULT.into();
    }
    let host = match host {
        "" | "0.0.0.0" | "::" | "[::]" => "127.0.0.1",
        h => h,
    };
    format!("{host}:{port}")
}

/// Цикл реле одной ноды (Go: relayLoop): свежий стор на каждой попытке
/// (опт-ин могли выключить мидфлайт), backoff 5s → 2min.
async fn relay_loop(store_path: PathBuf, node_id: String, local_target: String) {
    let mut backoff = Duration::from_secs(5);
    loop {
        match relay_once(&store_path, &node_id, &local_target).await {
            Ok(()) => {
                // выключено мидфлайт — тумблер перезапустит при включении
                eprintln!("panel relay остановлен (node {node_id}: opt-in выключен или нода удалена)");
                return;
            }
            Err(e) => {
                eprintln!("panel relay down, retrying node={node_id} err={e} retry_in={backoff:?}");
            }
        }
        tokio::time::sleep(backoff).await;
        if backoff < Duration::from_secs(2 * 60) {
            backoff *= 2;
        }
    }
}

/// Одна попытка: коннект (TOFU через StoreGate) → tcpip_forward → держим,
/// пока транспорт жив. Ok(()) — opt-in исчез (проверка после коннекта).
async fn relay_once(store_path: &Path, node_id: &str, local_target: &str) -> Result<(), SshError> {
    let sf = crate::store::read_store_typed(store_path)
        .map(|(s, _)| s)
        .unwrap_or_default();
    let (host, use_sudo, keys) = {
        let n = sf.node_infos.iter().find(|n| n.host.id == node_id);
        match n {
            None => return Ok(()),
            Some(n) if !n.panel_relay || !n.utility_installed(UTILITY_CADDY) => return Ok(()),
            Some(n) => (
                n.host.clone(),
                n.use_sudo,
                sf.settings
                    .as_ref()
                    .map(|s| s.ssh_keys.clone())
                    .unwrap_or_default(),
            ),
        }
    };
    let _ = use_sudo; // relay ходит только по read-коннекту, sudo не нужен
    let cred = crate::ssh::resolve_credential(&host.key_path, &keys)?;
    let sf = Arc::new(Mutex::new(sf));
    let mut client = crate::ssh::SshClient::connect_relay(
        &host.addr,
        &host.user,
        &cred,
        Box::new(StoreGate { store: sf }),
        local_target.to_string(),
    )
    .await?;
    client.relay_forward("127.0.0.1", PANEL_RELAY_PORT).await?;
    eprintln!(
        "panel relay up node={node_id} remote=127.0.0.1:{PANEL_RELAY_PORT} local={local_target}"
    );
    // жив-пока-жив: russh не даёт await disconnect — поллим is_closed.
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        if client.is_closed() {
            return Err(SshError::Ssh("relay connection dropped".into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_addr_rewrites_wildcards() {
        assert_eq!(relay_local_addr(""), "127.0.0.1:8080");
        assert_eq!(relay_local_addr("0.0.0.0:9080"), "127.0.0.1:9080");
        assert_eq!(relay_local_addr("[::]:9080"), "127.0.0.1:9080");
        assert_eq!(relay_local_addr("::"), "127.0.0.1:8080");
        assert_eq!(relay_local_addr("127.0.0.1:8080"), "127.0.0.1:8080");
        assert_eq!(relay_local_addr("192.168.1.5:9080"), "192.168.1.5:9080");
        assert_eq!(relay_local_addr("no-port"), "127.0.0.1:8080");
    }
}

//! model — порт internal/domain/model (v2, шаг 2 roadmap .agents/08-v2-rust.md).
//!
//! Совместимость JSON со стором Go — обязательна (философия v2: читаем
//! существующие store.json без миграции). Конвенции порта:
//!   - Имена полей в JSON = Go json-теги БАЙТ-В-БАЙТ (включая гочевые
//!     исключения: у Host нет тегов → ключи "ID"/"Addr"/"User"/"KeyPath",
//!     у ChainNode — camelCase "keyPath").
//!   - #[serde(default)] на каждой структуре: старые сторы без новых полей
//!     читаются (zero values, как в Go).
//!   - omitempty-строки → Option<String>, omitempty-срезы/карты → Vec/HashMap.
//!     Rust пишет null/[]/0 там, где Go пропускал поле: Go читает это как
//!     zero value, т.е. совместимо В ОБЕ стороны (не байт-идентично).
//!   - time.Time → String (RFC3339 как пишет Go). Go НЕ применяет omitempty
//!     к структурам, поэтому его "пустые" времена в JSON — строка
//!     "0001-01-01T00:00:00Z"; для логики используйте time_set() ниже.
//!   - Строковые константы (Strategy/Transport/протоколы) — String, не enum:
//!     неизвестное значение из будущего форка не должно ронять чтение стора.
//!
//! Не портировано (на шаге applier, roadmap №6-7): Config, ConfigParams,
//! DeployResult, DeployOptions, Status, ConfigType из backend.go — это
//! внутренний контракт генерации/деплоя, в стор не попадают.

// API модели шире, чем текущие вызовы бинара (store info/dashboard) —
// потребители появляются на шагах 4-11 roadmap.
#![allow(dead_code)]

pub mod awg_version;
pub mod backend;
pub mod chain;
pub mod inbound;
pub mod panel;
pub mod utility;

// Ре-экспорты — публичная поверхность модели; потребители появляются на
// следующих шагах roadmap, поэтому allow (крейт пока бинарный).
#[allow(unused_imports)]
pub use awg_version::{
    awg_version_at_least, effective_awg_version, is_awg3_family, is_known_awg_version,
    AWG_VERSION_1X, AWG_VERSION_2, AWG_VERSION_3, AWG_VERSION_31,
};
#[allow(unused_imports)]
pub use backend::{Host, KnownHost};
#[allow(unused_imports)]
pub use chain::{
    AwgExitLink, Chain, ChainNode, NODE_ROLE_ENTRY, NODE_ROLE_EXIT, NODE_ROLE_TRANSIT,
    STRATEGY_BOND, STRATEGY_FALLBACK, STRATEGY_FAILOVER, STRATEGY_SELECTOR, STRATEGY_URLTEST,
    TRANSPORT_AWG, TRANSPORT_HYSTERIA2, TRANSPORT_REALITY, TRANSPORT_XHTTP,
    USER_PROTOCOL_AWG, USER_PROTOCOL_MTPROXY, USER_PROTOCOL_TUIC,
    USER_PROTOCOL_VLESS_REALITY,
};
#[allow(unused_imports)]
pub use inbound::{ChainLevel, InboundProfile};
#[allow(unused_imports)]
pub use panel::{
    AutoRelocateConfig, AuditLog, ConnectionLink, EXPIRE_FIXED_DATE, EXPIRE_NEVER,
    EXPIRE_START_ON_FIRST_USE, MtproxyUser, NodeInfo, NodeInbound,
    NodeMetrics, OffsiteBackupConfig, PanelSettings, RouteRule, Service, SshKeyEntry,
    TakeoverState, TelegramBotConfig, User,
};
#[allow(unused_imports)]
pub use utility::{
    all_utilities, find_utility, find_utility_mut, UtilityState, UTILITY_ACME, UTILITY_CADDY,
    UTILITY_FAKESITE, UTILITY_SUB,
};

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Vec, толерантный к JSON null: Go пишет null для nil-срезов, serde так
/// не умеет — поэтому все срезы стора типизированы List<T>.
#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub struct List<T>(pub Vec<T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for List<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(List(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default()))
    }
}

impl<T> Default for List<T> {
    fn default() -> Self {
        List(Vec::new())
    }
}

impl<T> std::ops::Deref for List<T> {
    type Target = Vec<T>;
    fn deref(&self) -> &Vec<T> {
        &self.0
    }
}

impl<T> std::ops::DerefMut for List<T> {
    fn deref_mut(&mut self) -> &mut Vec<T> {
        &mut self.0
    }
}

impl<T> From<Vec<T>> for List<T> {
    fn from(v: Vec<T>) -> Self {
        List(v)
    }
}

/// HashMap, толерантный к JSON null (Go: nil-карта → null).
#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub struct Map<K, V>(pub HashMap<K, V>)
where
    K: Eq + std::hash::Hash;

impl<'de, K: Deserialize<'de> + Eq + std::hash::Hash, V: Deserialize<'de>> Deserialize<'de>
    for Map<K, V>
{
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Map(Option::<HashMap<K, V>>::deserialize(d)?.unwrap_or_default()))
    }
}

impl<K: Eq + std::hash::Hash, V> Default for Map<K, V> {
    fn default() -> Self {
        Map(HashMap::new())
    }
}

impl<K: Eq + std::hash::Hash, V> std::ops::Deref for Map<K, V> {
    type Target = HashMap<K, V>;
    fn deref(&self) -> &HashMap<K, V> {
        &self.0
    }
}

impl<K: Eq + std::hash::Hash, V> std::ops::DerefMut for Map<K, V> {
    fn deref_mut(&mut self) -> &mut HashMap<K, V> {
        &mut self.0
    }
}

impl<K: Eq + std::hash::Hash, V> From<HashMap<K, V>> for Map<K, V> {
    fn from(m: HashMap<K, V>) -> Self {
        Map(m)
    }
}

/// Схема стора, которую пишет v2 (= Go currentSchemaVersion). Сторы ниже
/// мигрируются Go-кодом; v2 читает готовый результат.
pub const CURRENT_SCHEMA_VERSION: i32 = 3;

/// Go: нулевое time.Time всегда пишется с этой даты (omitempty на структуру
/// не действует) — считаем её «не установлено».
const ZERO_TIME_PREFIX: &str = "0001-01-01";

/// time_set: true, если время реально установлено (не None, не "", не нулевое).
pub fn is_set(t: &Option<String>) -> bool {
    match t {
        None => false,
        Some(s) => !s.is_empty() && !s.starts_with(ZERO_TIME_PREFIX),
    }
}

/// s: разыменование omitempty-строки в &str (Go zero value = "").
pub fn s(o: &Option<String>) -> &str {
    o.as_deref().unwrap_or("")
}

/// storeFile — корневая структура store.json (порт internal/chain/store.go).
/// Срезы/карты — List/Map (Go пишет null для nil-значений).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StoreFile {
    pub schema_version: i32,
    pub revision: i64,
    pub hosts: List<Host>,
    pub chains: List<Chain>,
    pub users: List<User>,
    pub settings: Option<PanelSettings>,
    pub node_infos: List<NodeInfo>,
    pub metrics: List<NodeMetrics>,
    pub known_hosts: List<KnownHost>,
    pub route_rules: List<RouteRule>,
    pub audit_logs: List<AuditLog>,
    pub mtproxy_users: List<MtproxyUser>,
    pub links: List<ConnectionLink>,
    /// Профили — first-class описания слушателей; на каких нодах размещён
    /// профиль НЕ хранится здесь (выводится из NodeInfo.Inbounds[].profile_id).
    pub inbound_profiles: List<InboundProfile>,
}

impl StoreFile {
    /// Всегда создаёт стор с проставленной schema_version (Go: newStoreFile).
    pub fn new() -> Self {
        StoreFile {
            schema_version: CURRENT_SCHEMA_VERSION,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Форма JSON, как её пишет Go: капитализированные ключи Host (внутри
    /// NodeInfo — flatten), camelCase keyPath у ChainNode, нулевые времена
    /// строкой "0001-01-01...", null для nil-срезов.
    const SAMPLE: &str = r#"{
      "schema_version": 3,
      "revision": 42,
      "hosts": [{"ID":"n1","Addr":"1.2.3.4:22","User":"root","KeyPath":"/root/.ssh/k"}],
      "chains": [{
        "name":"c1",
        "strategy":"fallback",
        "transport":"awg",
        "user_protocol":"awg",
        "nodes":[{"id":"a","addr":"1.2.3.4:22","user":"root","keyPath":"/root/.ssh/k","port":8443}],
        "levels":[
          {"id":"l0","nodes":[{"id":"a","addr":"1.2.3.4:22","user":"root","keyPath":"/root/.ssh/k","port":8443}]},
          {"id":"l1","nodes":[{"id":"b","addr":"5.6.7.8:22","user":"root","keyPath":"/k2"}]}
        ]
      }],
      "users": [{
        "id":"u1","name":"alice","active":true,
        "telegram_id":777,"chain_names":["c1"],
        "chain_exit":{"c1":"b"},
        "created_at":"2026-01-02T03:04:05+03:00",
        "expires_at":"0001-01-01T00:00:00Z",
        "telegram_bind_code_at":"0001-01-01T00:00:00Z",
        "subscription_token":"tok-1"
      }],
      "node_infos": [{
        "ID":"n1","Addr":"1.2.3.4:22","User":"root","KeyPath":"/root/.ssh/k",
        "country":"RU","bandwidth":"1 Gbps",
        "inbounds":[{"protocol":"vless-reality","port":443,"profile_id":"p1","awg_version":"3.1"}],
        "utilities":[{"name":"caddy","installed":true,"version":"2.10","revision":41}]
      }],
      "metrics": [{
        "host_id":"n1","online":true,
        "last_checked":"2026-12-01T00:00:00Z",
        "awg_peer_transfer":{"pubkey1":[100,200]}
      }],
      "settings": {"admin_password_hash":"$2y$hash","language":"ru",
        "telegram_bot":{"enabled":true,"token":"t","admin_ids":[1],"notify_chat_id":9}},
      "known_hosts":[{"addr":"1.2.3.4:22","fingerprint":"SHA256:aaa","first_seen":"2026-01-01T00:00:00Z","trusted":true}],
      "audit_logs": [],
      "mtproxy_users": null,
      "links": null,
      "inbound_profiles": [{"id":"p1","name":"main","protocol":"vless-reality","port":443,
        "created_at":"2026-01-01T00:00:00Z","awg_version":"3.1","awg3_mode":false}]
    }"#;

    #[test]
    fn go_shaped_store_round_trip() {
        let sf: StoreFile = serde_json::from_str(SAMPLE).expect("Go-shaped JSON обязан читаться");
        // Host без тегов → капитализированные ключи; в NodeInfo — flatten.
        assert_eq!(sf.hosts[0].id, "n1");
        assert_eq!(sf.node_infos[0].host.addr, "1.2.3.4:22");
        assert_eq!(sf.node_infos[0].country.as_deref(), Some("RU"));
        assert_eq!(sf.node_infos[0].utilities[0].name, "caddy");
        assert_eq!(
            sf.node_infos[0].inbounds[0].effective_awg_version(),
            "3.1"
        );
        assert_eq!(sf.metrics[0].awg_peer_transfer["pubkey1"], [100, 200]);
        // ChainNode: camelCase keyPath.
        assert_eq!(sf.chains[0].nodes[0].key_path, "/root/.ssh/k");
        assert_eq!(sf.chains[0].all_nodes().len(), 2);
        assert_eq!(
            sf.users[0].chain_exit.get("c1").map(String::as_str),
            Some("b")
        );
        // Нулевое время Go — «не установлено».
        assert!(!is_set(&sf.users[0].expires_at));
        assert!(!is_set(&sf.users[0].telegram_bind_code_at));
        // null-срезы → пустые, модель жива.
        assert!(sf.mtproxy_users.is_empty());

        // Round-trip: сериализация → обратный парс → тот же JSON.
        let v1 = serde_json::to_value(&sf).unwrap();
        let sf2: StoreFile = serde_json::from_value(v1.clone()).unwrap();
        let v2 = serde_json::to_value(&sf2).unwrap();
        assert_eq!(v1, v2);
        // Ключевые Go-ключи не потеряны при сериализации.
        let node_json = serde_json::to_string(&sf.node_infos[0]).unwrap();
        assert!(node_json.contains("\"ID\""), "flatten Host должен писать \"ID\"");
        let chain_json = serde_json::to_string(&sf.chains[0]).unwrap();
        assert!(chain_json.contains("\"keyPath\""), "ChainNode должен писать \"keyPath\"");
    }

    #[test]
    fn null_sections_are_empty() {
        // Свежий Go-стор с nil-срезами: почти всё null.
        let sf: StoreFile = serde_json::from_str(
            r#"{"schema_version":3,"revision":7,"hosts":null,"chains":null,"users":null,
                "node_infos":null,"metrics":null,"known_hosts":null,"route_rules":null,
                "audit_logs":null,"mtproxy_users":null,"links":null,"inbound_profiles":null,
                "settings":null}"#,
        )
        .expect("null-секции обязаны читаться как пустые");
        assert!(sf.hosts.is_empty() && sf.chains.is_empty() && sf.users.is_empty());
        assert!(sf.settings.is_none());
    }
}

//! backend.rs — порт internal/domain/model/backend.go (store-релевантная часть).

use serde::{Deserialize, Serialize};
use std::fmt;

/// ConfigType (transport/user/standalone) и Config/ConfigParams/DeployResult/
/// DeployOptions/Status — НЕ здесь: это контракт applier (roadmap №6-7),
/// в стор не попадают. Здесь только то, что живёт в store.json.

/// Host описывает машину, доступную по SSH. ВАЖНО: в Go у Host НЕТ json-тегов
/// → ключи в JSON капитализированы ("ID"/"Addr"/"User"/"KeyPath"). У NodeInfo
/// Host встроен анонимно (#[serde(flatten)]) — те же ключи лежат в NodeInfo
/// на верхнем уровне. Менять ключи нельзя — совместимость стора.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Host {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "Addr")]
    pub addr: String,
    #[serde(rename = "User")]
    pub user: String,
    #[serde(rename = "KeyPath")]
    pub key_path: String,
}

/// KnownHost — верифицированный отпечаток SSH-ключа сервера (TOFU, правило #3).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KnownHost {
    pub addr: String,
    pub fingerprint: String,
    /// RFC3339 строка, как пишет Go time.Time.
    pub first_seen: String,
    pub trusted: bool,
}

/// ConfigType — нужен рендеру и UI (теги деплоя), но не serialized в стор.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigType {
    Transport,
    User,
    StandaloneNode,
}

impl fmt::Display for ConfigType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigType::Transport => write!(f, "transport"),
            ConfigType::User => write!(f, "user"),
            ConfigType::StandaloneNode => write!(f, "standalone"),
        }
    }
}

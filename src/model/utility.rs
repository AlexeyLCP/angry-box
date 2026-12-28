//! utility.rs — порт internal/domain/model/utility.go.
//! «Спинной мозг» ноды: утилиты ставятся ТОЛЬКО оркестратором по SSH
//! (TOFU/rollback наследуются от apply-пайплайна), локального состояния у
//! ноды нет — только установленные файлы.

/// caddy — layer4 SNI-роутер, владеет 80/443 (TLS-сайты, статика подписок,
/// panel-relay, passthrough на sing-box инбаунды, дефолт-роут в Reality).
pub const UTILITY_CADDY: &str = "caddy";
/// acme — acme.sh клиент, SAN-серт по HTTP-01 через caddy webroot.
pub const UTILITY_ACME: &str = "acme";
/// fakesite — камуфляжный статический сайт на основном домене ноды.
pub const UTILITY_FAKESITE: &str = "fakesite";
/// sub — раскладываемые per-user файлы подписок (b64/txt/clash/vpn/html).
pub const UTILITY_SUB: &str = "sub";

use serde::{Deserialize, Serialize};

/// Состояние одной утилиты на ноде. Единственный писатель — оркестратор.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UtilityState {
    pub name: String,
    pub installed: bool,
    pub version: Option<String>,
    pub installed_at: Option<String>,
    /// Ревизия стора на момент последнего пуша артефакта; отставание = нода
    /// stale («последний конфиг побеждает»).
    pub revision: i64,
    /// "" (неизвестно), "ok" или "error: <msg>" последней операции.
    pub status: Option<String>,
}

/// Каталог известных утилит в порядке установки (caddy раньше acme webroot
/// и sub/fakesite раздачи).
pub fn all_utilities() -> [&'static str; 4] {
    [UTILITY_CADDY, UTILITY_ACME, UTILITY_FAKESITE, UTILITY_SUB]
}

pub fn find_utility<'a>(list: &'a [UtilityState], name: &str) -> Option<&'a UtilityState> {
    list.iter().find(|u| u.name == name)
}

/// Мутабельный вариант (маркировка установки утилиты оркестратором).
pub fn find_utility_mut<'a>(
    list: &'a mut [UtilityState],
    name: &str,
) -> Option<&'a mut UtilityState> {
    list.iter_mut().find(|u| u.name == name)
}

impl crate::model::NodeInfo {
    pub fn utility_installed(&self, name: &str) -> bool {
        find_utility(&self.utilities, name).is_some_and(|u| u.installed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_and_installed() {
        let n = crate::model::NodeInfo {
            utilities: crate::model::List(vec![UtilityState {
                name: UTILITY_CADDY.into(),
                installed: true,
                ..Default::default()
            }]),
            ..Default::default()
        };
        assert!(n.utility_installed(UTILITY_CADDY));
        assert!(!n.utility_installed(UTILITY_SUB));
        assert_eq!(all_utilities()[0], UTILITY_CADDY);
    }
}

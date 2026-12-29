//! usersvc.rs — порт EnsureUserCreds/ensureTunnelUserCreds/EnsureUserAWGAddress
//! (cryptogen.go) + минтинг subscription token. Креды генерируются ОДИН раз
//! и персистятся (правило #5): существующие не перезаписываются.

use crate::crypto;
use crate::model::{s, List, StoreFile, User};

/// Имя → безопасный username (alnum, _,-; пустое → "user"). Порт sanitizeProxyUsername.
pub fn sanitize_proxy_username(name: &str) -> String {
    let out: String = name
        .chars()
        .filter(|r| r.is_ascii_alphanumeric() || *r == '_' || *r == '-')
        .collect();
    if out.is_empty() {
        "user".into()
    } else {
        out
    }
}

/// Заполняет пустые креды юзера по списку протоколов. Наивные/mieru/
/// trusttunnel креды — ВСЕМ юзерам (Go: ensureTunnelUserCreds не гейтится
/// на Protocols — чтобы инбаунд включал всех активных без отдельного пика).
/// TUIC/Hysteria2 — заморожены, новых кредов не даём.
pub fn ensure_user_creds(u: &mut User) {
    let has = |p: &str| u.protocols.iter().any(|x| x == p);

    if has("vless-reality") && s(&u.vless_uuid).is_empty() {
        u.vless_uuid = Some(crypto::uuid4());
    }
    if has("awg") && s(&u.awg_private_key).is_empty() {
        // StdEncoding — как WireGuard ожидает (Go: GenerateWireGuardKeypair)
        let (priv_b64, pub_b64) = crypto::wg_keypair_std();
        u.awg_private_key = Some(priv_b64);
        u.awg_public_key = Some(pub_b64);
    }
    if has("awg") && s(&u.awg_preshared_key).is_empty() {
        u.awg_preshared_key = Some(crypto::wg_preshared_key());
    }
    // Tunnel-креды всем (не гейтится на Protocols).
    if s(&u.naive_username).is_empty() {
        u.naive_username = Some(sanitize_proxy_username(&u.name));
    }
    if s(&u.naive_password).is_empty() {
        u.naive_password = Some(crypto::proxy_password());
    }
    if s(&u.mieru_username).is_empty() {
        u.mieru_username = Some(sanitize_proxy_username(&u.name));
    }
    if s(&u.mieru_password).is_empty() {
        u.mieru_password = Some(crypto::proxy_password());
    }
    if s(&u.trusttunnel_username).is_empty() {
        u.trusttunnel_username = Some(sanitize_proxy_username(&u.name));
    }
    if s(&u.trusttunnel_password).is_empty() {
        u.trusttunnel_password = Some(crypto::proxy_password());
    }
    // MTProxy: пустой secret = не MTProxy-клиент — выдаётся ТОЛЬКО при явном
    // протоколе mtproxy в списке.
    if has("mtproxy") && s(&u.mtproxy_secret).is_empty() {
        u.mtproxy_secret = Some(crypto::random_hex(16));
    }
    if has("mtproxy") && s(&u.mtproxy_domain).is_empty() {
        u.mtproxy_domain = Some("disk.yandex.ru".into());
    }
}

/// Порт ListMTProxyUsersForNode: юзеры с MTProxy-секретом, назначенные на
/// ноду (u.mtproxy_nodes содержит node_id). Пустой secret = не MTProxy-клиент.
pub fn list_mtproxy_users_for_node<'a>(
    sf: &'a crate::model::StoreFile,
    node_id: &str,
) -> Vec<&'a crate::model::User> {
    sf.users
        .iter()
        .filter(|u| {
            !s(&u.mtproxy_secret).is_empty()
                && u.mtproxy_nodes.iter().any(|n| n == node_id)
        })
        .collect()
}

/// Первый свободный туннельный IP в подсети prefix (host 2..254; .1 — сервер,
/// .255 — broadcast). taken — занятые адреса в любой форме (с /32 или без).
/// Порт allocateAWGPeerIPInSubnet. None = /24 исчерпан.
pub fn allocate_awg_peer_ip(prefix: &str, taken: &[String]) -> Option<String> {
    let prefix = if prefix.is_empty() { "10.8.0" } else { prefix };
    for host in 2..255 {
        let cand = format!("{prefix}.{host}/32");
        let cand_short = format!("{prefix}.{host}");
        if !taken.iter().any(|t| {
            let bare = t.split('/').next().unwrap_or(t);
            bare == cand_short
        }) {
            return Some(cand);
        }
    }
    None
}

/// Порт EnsureUserAWGAddressPrefix: адрес только юзерам с "awg" в протоколах,
/// только если ещё пуст; префикс — подсеть инбаунда, принимающего пира
/// (10.8.0 по умолчанию; peers на чужой /24 = сломанный egress NAT).
pub fn ensure_user_awg_address(u: &mut User, existing: &[String], prefix: &str) {
    if s(&u.awg_address).is_empty() && u.protocols.iter().any(|p| p == "awg") {
        u.awg_address = allocate_awg_peer_ip(prefix, existing);
    }
}

/// Все занятые AWG-адреса стора (для аллокатора).
pub fn taken_awg_addresses(sf: &StoreFile) -> Vec<String> {
    sf.users
        .iter()
        .filter_map(|u| u.awg_address.as_deref())
        .filter(|a| !a.is_empty())
        .map(String::from)
        .collect()
}

/// Минтинг subscription token при сохранении (Go: web-слой, url-safe secret).
pub fn mint_subscription_token() -> String {
    crypto::random_hex(16)
}

/// Выдать юзеру недостающие AWG-адреса под конкретную подсеть инбаунда
/// (UI вызывает при добавлении/правке инбаунда).
pub fn assign_awg_addresses(sf: &mut StoreFile, prefix: &str) -> usize {
    let taken = taken_awg_addresses(sf);
    let mut n = 0;
    let mut taken = taken;
    for u in sf.users.0.iter_mut() {
        let before = s(&u.awg_address).to_string();
        ensure_user_awg_address(u, &taken, prefix);
        let now = s(&u.awg_address).to_string();
        if !now.is_empty() && now != before {
            taken.push(now);
            n += 1;
        }
    }
    n
}

/// Статус юзера (Go: ComputeStatus) — уже портирован в model::User.

/// Создание пользователя из UI-формы: идентичность + креды + токен.
/// Порядок как в Go-хендлерах: creds → address → token → save.
pub fn create_user(name: &str, protocols: &[String], expiry_days: i64) -> User {
    let mut u = User {
        id: crypto::uuid4(),
        name: name.trim().to_string(),
        active: true,
        protocols: List(protocols.to_vec()),
        created_at: crate::ssh::now_rfc3339(),
        ..Default::default()
    };
    if expiry_days > 0 {
        use time::format_description::well_known::Rfc3339;
        let exp = time::OffsetDateTime::now_utc()
            + time::Duration::days(expiry_days);
        u.expires_at = Some(exp.format(&Rfc3339).unwrap_or_default());
        u.expire_strategy = Some(crate::model::panel::EXPIRE_FIXED_DATE.into());
    } else {
        u.expire_strategy = Some(crate::model::panel::EXPIRE_NEVER.into());
    }
    ensure_user_creds(&mut u);
    u.subscription_token = Some(mint_subscription_token());
    u
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creds_fill_everything_once() {
        let mut u = create_user("Иван Петров", &["vless-reality".into(), "awg".into()], 30);
        assert_eq!(u.vless_uuid.as_deref().map(str::len), Some(36));
        assert_eq!(u.awg_private_key.as_deref().map(str::len), Some(44), "StdEncoding 32 байт");
        assert!(u.awg_address.is_none() || u.awg_address.as_deref() == Some(""), "адрес — отдельный шаг");
        assert_eq!(u.expire_strategy.as_deref(), Some("fixed_date"));
        // tunnel-креды всем, username санитизирован из кириллицы → пусто → "user"
        assert_eq!(u.naive_username.as_deref(), Some("user"));
        assert_eq!(u.naive_password.as_deref().map(str::len), Some(16));
        assert!(u.mtproxy_secret.is_none(), "mtproxy только по протоколу");

        // повторный вызов ничего не перезаписывает (правило #5)
        let v = u.vless_uuid.clone();
        let n = u.naive_password.clone();
        ensure_user_creds(&mut u);
        assert_eq!(u.vless_uuid, v);
        assert_eq!(u.naive_password, n);
    }

    #[test]
    fn awg_address_allocation() {
        let taken = vec!["10.8.0.2/32".into(), "10.8.0.5".into()];
        assert_eq!(
            allocate_awg_peer_ip("", &taken).as_deref(),
            Some("10.8.0.3/32"),
            "пропускает занятые (с /32 и без)"
        );
        let mut u = create_user("x", &["awg".into()], 0);
        ensure_user_awg_address(&mut u, &taken, "");
        assert_eq!(u.awg_address.as_deref(), Some("10.8.0.3/32"));
        // без протокола awg — адреса нет
        let mut no = create_user("y", &["naive".into()], 0);
        ensure_user_awg_address(&mut no, &[], "");
        assert!(no.awg_address.is_none());
        // другая подсеть инбаунда → peers в её /24
        let mut z = create_user("z", &["awg".into()], 0);
        ensure_user_awg_address(&mut z, &[], "10.8.1");
        assert_eq!(z.awg_address.as_deref(), Some("10.8.1.2/32"));
    }

    #[test]
    fn assign_addresses_in_store() {
        let mut sf = StoreFile::default();
        sf.users.0.push(create_user("a", &["awg".into()], 0));
        sf.users.0.push(create_user("b", &["awg".into()], 0));
        let n = assign_awg_addresses(&mut sf, "");
        assert_eq!(n, 2);
        let a = sf.users[0].awg_address.clone().unwrap();
        let b = sf.users[1].awg_address.clone().unwrap();
        assert_ne!(a, b, "адреса уникальны");
        assert_eq!(assign_awg_addresses(&mut sf, ""), 0, "повторно ничего не выдаётся");
    }
}

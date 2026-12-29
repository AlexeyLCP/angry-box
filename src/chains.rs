//! chains.rs — срез 4 генерации: роли цепей (порт applier_build.go
//! buildTransport*/buildUserInboundMulti + roles.go) + render_chain_node.
//!
//! Философия v2 п.7: «пользовательский» и «транспортный» инбаунд — один
//! список; цепь = проводка outbound(прев. нода) → inbound(след. нода).
//! Креды транзита персистятся в ChainNode (правило #5): UUID/Reality priv/
//! ShortID/AWG-пары — рендер их ТОЛЬКО читает, никогда не ротирует.
//!
//! Заморозки: Hysteria2-транспорт → громкий отказ (никакого тихого Reality
//! fallback с чужими ключами — Go-семантика). AWG-межузловой транспорт —
//! amnezia НАМЕРЕННО выключена (service tunnel между доверенными серверами;
//! DPI-обфускация — работа пользовательского awg0 на kernel).

use crate::model::chain::{Chain, ChainNode, STRATEGY_FALLBACK};
use crate::model::s;
use crate::model::User;
use serde_json::{json, Value};

pub const DEFAULT_TRANSPORT_PORT: i32 = 443;
pub const AWG_TRANSPORT_FALLBACK_PORT: i32 = 51821;

// ─── Хопы ────────────────────────────────────────────────────────────────────

/// Параметры хопа (Go: hopParams) — из персистированных транзитных ключей.
#[derive(Debug, Clone, Default)]
pub struct HopParams {
    pub uuid: String,
    pub private_key: String,
    pub short_id: String,
    pub port: i32,
    pub server_name: String,
}

impl HopParams {
    /// Reality pub из priv (clamp + X25519, RawURL — Go: publicKeyB64).
    pub fn public_key_b64(&self) -> Result<String, String> {
        crate::crypto::reality_public(&self.private_key)
    }
}

/// Порт extractHost: "1.2.3.4:22" → "1.2.3.4"; без порта — вся строка
/// (bare IPv6 обрабатывается корректно, sibling CTO-review H8).
pub fn extract_host(addr: &str) -> String {
    crate::ssh::normalize_addr(addr).0
}

/// Порт safeSNILabel: до первой точки, иначе 16 символов.
pub fn safe_sni_label(s: &str) -> String {
    if let Some(dot) = s.find('.') {
        if dot > 0 {
            return s[..dot].to_string();
        }
    }
    if s.len() > 16 {
        return s[..16].to_string();
    }
    s.to_string()
}

/// Порт transportOutTag: одиночная цель — legacy SNI-тег; группа — суффикс
/// target-ID (каждый член группы уникален).
pub fn transport_out_tag(chain_name: &str, server_name: &str, target_id: &str, group: bool) -> String {
    let base = format!("ch-{}-out-{}", chain_name, safe_sni_label(server_name));
    if group {
        format!("{base}-{}", safe_sni_label(target_id))
    } else {
        base
    }
}

// ─── Reality-транспорт (buildTransportInbound/Outbound) ──────────────────────

/// Транспортный vless inbound на ноде, принимающей предыдущий хоп.
pub fn build_transport_inbound(tag: &str, hop: &HopParams) -> Value {
    json!({
        "type": "vless",
        "tag": tag,
        "listen": "0.0.0.0",
        "listen_port": hop.port,
        "users": [{
            "name": tag,
            "uuid": hop.uuid,
            "flow": ""
        }],
        "tls": {
            "enabled": true,
            "server_name": hop.server_name,
            "reality": {
                "enabled": true,
                "handshake": {"server": hop.server_name, "server_port": 443},
                "private_key": hop.private_key,
                "short_id": [hop.short_id]
            }
        }
    })
}

/// VLESS outbound к следующей ноде (reality, utls chrome, pub из priv).
pub fn build_transport_outbound(tag: &str, hop: &HopParams, server_addr: &str) -> Result<Value, String> {
    let pub_key = hop.public_key_b64()?;
    Ok(json!({
        "type": "vless",
        "tag": tag,
        "server": server_addr,
        "server_port": hop.port,
        "uuid": hop.uuid,
        "flow": "",
        "tls": {
            "enabled": true,
            "server_name": hop.server_name,
            "utls": {"enabled": true, "fingerprint": "chrome"},
            "reality": {
                "enabled": true,
                "public_key": pub_key,
                "short_id": hop.short_id
            }
        }
    }))
}

/// Порт buildXHTTPTransportOutbound (без пресета — дефолтный XHTTPPreset:
/// POST /api/v1/<short4>, браузерные заголовки). type "http" — маппинг
/// xhttp в JSON-конфиг.
pub fn build_xhttp_transport_outbound(
    tag: &str,
    hop: &HopParams,
    server_addr: &str,
) -> Result<Value, String> {
    let pub_key = hop.public_key_b64()?;
    let short = &hop.short_id[..hop.short_id.len().min(4)];
    Ok(json!({
        "type": "vless",
        "tag": tag,
        "server": server_addr,
        "server_port": hop.port,
        "uuid": hop.uuid,
        "tls": {
            "enabled": true,
            "server_name": hop.server_name,
            "utls": {"enabled": true, "fingerprint": "chrome"},
            "reality": {
                "enabled": true,
                "public_key": pub_key,
                "short_id": hop.short_id
            }
        },
        "transport": {
            "type": "http",
            "host": [hop.server_name],
            "path": format!("/api/v1/{short}"),
            "method": "POST",
            "headers": {
                "User-Agent": ["Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36"],
                "Content-Type": ["application/json"],
                "Accept": ["application/json, text/plain, */*"],
                "Accept-Language": ["en-US,en;q=0.9"]
            },
            "idle_timeout": "15s",
            "ping_timeout": "15s"
        }
    }))
}

// ─── Пользовательский вход цепи (buildUserInboundMulti) ──────────────────────

/// Chain VLESS user-entry: shared UUID ПЕРВЫМ (старые клиенты живы), затем
/// per-user VLESSUUID (per-client auth_user-роутинг + отзыв без ротации).
pub fn build_user_inbound_multi(port: i32, uuid: &str, tag: &str, users: &[&User]) -> Value {
    let mut vusers = vec![json!({"name": tag, "uuid": uuid, "flow": "xtls-rprx-vision"})];
    let mut seen = vec![uuid.to_string()];
    for u in users {
        let u_uuid = s(&u.vless_uuid).to_string();
        if !u.active || u_uuid.is_empty() || seen.contains(&u_uuid) {
            continue;
        }
        seen.push(u_uuid.clone());
        vusers.push(json!({"name": u.name, "uuid": u_uuid, "flow": "xtls-rprx-vision"}));
    }
    json!({
        "type": "vless",
        "tag": tag,
        "listen": "0.0.0.0",
        "listen_port": port,
        "users": vusers,
        "tls": {"enabled": false},
        "transport": {"type": "ws", "path": "/ws"}
    })
}

// ─── AWG-межузловой транспорт (buildAWGTransportIn/Outbound) ─────────────────

/// Транзитная сторона AWG-линка: userspace `type:"awg"` endpoint
/// (System: false), слушает node.Port с TransitAWGServerPriv; единственный
/// пир — предыдущая нода (pub = prev.TransitAWGClientPub). AllowedIPs
/// 0.0.0.0/0 + ::/0 — иначе RESPONSE-трафик уходит в никуда (комментарий
/// Go: 10.9.0.x не матчится ни с каким пиром). Адрес пира — явный
/// (sing-box userspace не заполняет из пакетов). Amnezia выключена.
pub fn build_awg_transport_inbound(node: &ChainNode, prev: Option<&ChainNode>, tag: &str) -> Value {
    let port = if node.port == 0 { DEFAULT_TRANSPORT_PORT } else { node.port };
    let mut peer = json!({"public_key": "CLIENT_PUBLIC_KEY_HERE", "allowed_ips": ["0.0.0.0/0", "::/0"]});
    if let Some(prev) = prev {
        let pubk = s(&prev.transit_awg_client_pub);
        if !pubk.is_empty() {
            peer["public_key"] = json!(pubk);
        }
        peer["address"] = json!(extract_host(&prev.addr));
        let mut p_port = prev.transit_awg_client_port;
        if p_port == 0 {
            p_port = AWG_TRANSPORT_FALLBACK_PORT;
        }
        peer["port"] = json!(p_port);
        peer["persistent_keepalive_interval"] = json!(25);
    }
    json!({
        "type": "awg",
        "tag": tag,
        "mtu": 1420,
        "address": ["10.9.0.1/24"],
        "private_key": s(&node.transit_awg_server_priv),
        "listen_port": port,
        "peers": [peer]
    })
}

/// Клиентская сторона AWG-линка: endpoint с одним пиром, дилящим следующий
/// хоп (sing-box 1.13+ не имеет wireguard outbound — клиент тоже endpoint).
/// TransitAWGClientPort — ФИКСИРОВАННЫЙ source port (NAT'нутые VPS: после
/// re-handshake ответ уходит в мёртвый порт). Local addr 10.9.0.2/32 дефолт.
pub fn build_awg_transport_outbound(
    this_node: &ChainNode,
    next: &ChainNode,
    server_addr: &str,
    tag: &str,
) -> Value {
    let server_port = if next.port == 0 { DEFAULT_TRANSPORT_PORT } else { next.port };
    let local_addr = match &this_node.transit_awg_address {
        Some(a) if !a.is_empty() => a.clone(),
        _ => "10.9.0.2/32".into(),
    };
    json!({
        "type": "awg",
        "tag": tag, // route-правила ссылаются на endpoint-тег как на "outbound"
        "mtu": 1420,
        "address": [local_addr],
        "private_key": s(&this_node.transit_awg_client_priv),
        "listen_port": this_node.transit_awg_client_port,
        "peers": [{
            "public_key": s(&next.transit_awg_server_pub),
            "address": server_addr,
            "port": server_port,
            "persistent_keepalive_interval": 25,
            "allowed_ips": ["0.0.0.0/0", "::/0"]
        }]
    })
}

// ─── Сборка конфига ноды цепи (философия п.7) ────────────────────────────────

/// Тег AWG-аутбаунда цепи (Go: ch-<cn>-out-awg-<target>; SNI у AWG нет).
pub fn awg_transport_out_tag(chain_name: &str, target_id: &str) -> String {
    format!("ch-{chain_name}-out-awg-{}", safe_sni_label(target_id))
}

/// Конфиг одной ноды линейной цепи (пофлэтовый AllNodes-порядок):
///   - вход юзера на index 0 (build_user_inbound_multi; для AWG-цепей —
///     kernel awg0 + TUN-overlay на ноде уже рендерится в singbox.rs);
///   - транспортный inbound, если есть предыдущая нода (reality/xhttp/awg);
///   - outbound-ы к следующей ноде/группе (multi → fallback-группа уровня,
///     дефолт STRATEGY_FALLBACK — prod-путь; одиночный хоп НЕ заворачивается:
///     urltest через транзит флакует и маскирует ошибку);
///   - route: final = последний outbound-тег (или direct-out на выходе).
/// Hysteria2-транспорт → Err (заморожен, тихий Reality-fallback запрещён).
pub fn render_chain_node(
    chain_name: &str,
    nodes: &[ChainNode],
    index: usize,
    transport: &str,
    chain_users: Option<&[&User]>,
    entry_port: i32,
) -> Result<crate::singbox::SingboxConfig, String> {
    let node = nodes.get(index).ok_or("node index out of range")?;
    let mut inbounds: Vec<Value> = Vec::new();
    let mut endpoints: Vec<Value> = Vec::new();
    let mut outbounds: Vec<Value> = vec![json!({"type": "direct", "tag": "direct-out"})];
    let mut final_out = "direct-out".to_string();

    // Вход юзера (entry) — VLESS-цепи; AWG-цепи: kernel awg0 + TUN на ноде.
    if index == 0 {
        if let Some(users) = chain_users {
            let port = if entry_port > 0 { entry_port } else { 8443 };
            let tag = format!("chain-{chain_name}-entry");
            inbounds.push(build_user_inbound_multi(port, s(&node.transit_uuid), &tag, users));
        }
    }

    // Транспортный inbound от предыдущей ноды.
    if index > 0 {
        let prev = nodes.get(index - 1);
        let tag = format!("chain-{chain_name}-transport-in");
        let hop = HopParams {
            uuid: s(&node.transit_uuid).to_string(),
            private_key: s(&node.transit_priv_key).to_string(),
            short_id: s(&node.transit_short_id).to_string(),
            port: if node.port == 0 { DEFAULT_TRANSPORT_PORT } else { node.port },
            server_name: String::new(),
        };
        match transport {
            "reality" => inbounds.push(build_transport_inbound(&tag, &hop)),
            "xhttp" => {
                // вход xhttp = тот же reality inbound с http-транспортом
                let mut v = build_transport_inbound(&tag, &hop);
                v["transport"] = json!({"type": "http", "path": format!("/api/v1/{}", s(&node.transit_short_id).chars().take(4).collect::<String>())});
                inbounds.push(v);
            }
            "awg" => {
                // Go: buildAWGTransportInbound уходит в endpoints[] (схема
                // sing-box: awg endpoint, не inbound); философия п.7 — модель
                // отображения в UI, не JSON-схема.
                endpoints.push(build_awg_transport_inbound(node, prev, &tag))
            }
            "hysteria2" => {
                return Err(format!(
                    "chain \"{chain_name}\": Hysteria2 transport is not implemented (frozen); use AWG/XHTTP/Reality"
                ));
            }
            other => {
                return Err(format!("chain \"{chain_name}\": unknown transport \"{other}\""));
            }
        }
    }

    // Outbound(ы) к следующей ноде / группе.
    if index + 1 < nodes.len() {
        let next = &nodes[index + 1];
        let group = index + 2 < nodes.len(); // после следующей есть ещё — уровень-группа
        let mut member_tags: Vec<String> = Vec::new();
        let hop = HopParams {
            uuid: s(&next.transit_uuid).to_string(),
            private_key: s(&next.transit_priv_key).to_string(),
            short_id: s(&next.transit_short_id).to_string(),
            port: if next.port == 0 { DEFAULT_TRANSPORT_PORT } else { next.port },
            server_name: String::new(),
        };
        let server_addr = extract_host(&next.addr);
        match transport {
            "reality" => {
                let tag = transport_out_tag(chain_name, &hop.server_name, &next.id, group);
                let outb = build_transport_outbound(&tag, &hop, &server_addr)?;
                outbounds.push(outb);
                member_tags.push(tag.clone());
                final_out = tag;
            }
            "xhttp" => {
                let tag = transport_out_tag(chain_name, &hop.server_name, &next.id, group);
                let outb = build_xhttp_transport_outbound(&tag, &hop, &server_addr)?;
                outbounds.push(outb);
                member_tags.push(tag.clone());
                final_out = tag;
            }
            "awg" => {
                let tag = awg_transport_out_tag(chain_name, &next.id);
                endpoints.push(build_awg_transport_outbound(node, next, &server_addr, &tag));
                // AWG endpoint: route-правило ссылается по тегу endpoint
                member_tags.push(tag.clone());
                final_out = tag;
            }
            "hysteria2" => {
                return Err(format!(
                    "chain \"{chain_name}\": Hysteria2 transport outbound is not implemented (frozen); use AWG/XHTTP/Reality"
                ));
            }
            other => {
                return Err(format!("chain \"{chain_name}\": unknown transport \"{other}\""));
            }
        }
        // Multi-target группа: fallback (round-robin, prod-путь) — НО линейная
        // одиночная цепь оставляет голый outbound (Go-комментарий про urltest).
        if group && member_tags.len() > 1 {
            let strat = effective_group_strategy("");
            outbounds.push(json!({
                "type": strat,
                "tag": format!("{}-level-{}", chain_name, index + 1),
                "outbounds": member_tags,
                "blacklist_timeout": "30s"
            }));
            final_out = format!("{}-level-{}", chain_name, index + 1);
        }
    }

    Ok(crate::singbox::SingboxConfig {
        log: Some(crate::singbox::LogOptions {
            level: "info".into(),
            output: "/var/log/sing-box/sing-box.log".into(),
        }),
        endpoints,
        inbounds,
        outbounds,
        route: Some(crate::singbox::RoutingSection {
            rules: vec![crate::singbox::RouteRuleEntry {
                action: Some("sniff".into()),
                ..Default::default()
            }],
            final_: Some(final_out),
            auto_detect_interface: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    })
}

/// effectiveGroupStrategy: пусто/неизвестно → fallback (round-robin, prod).
pub fn effective_group_strategy(strategy: &str) -> String {
    match strategy {
        "urltest" | "failover" | "selector" | "fallback" => strategy.to_string(),
        _ => STRATEGY_FALLBACK.into(),
    }
}

/// Утилита UI: все инбаунды/аутбаунды цепи в ЕДИНОМ плоском списке
/// (философия п.7) — (нода, направление, тег, протокол).
pub fn chain_topology(chain: &Chain) -> Vec<(String, &'static str, String, String)> {
    let nodes = chain.all_nodes();
    let mut out = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        if i == 0 {
            out.push((
                n.id.clone(),
                "inbound",
                format!("chain-{}-entry", chain.name),
                "user".to_string(),
            ));
        }
        if i > 0 {
            out.push((
                n.id.clone(),
                "inbound",
                format!("chain-{}-transport-in", chain.name),
                chain.transport.clone().unwrap_or_else(|| "reality".into()),
            ));
        }
        if i + 1 < nodes.len() {
            let next = &nodes[i + 1];
            let tag = if chain.transport.as_deref() == Some("awg") {
                awg_transport_out_tag(&chain.name, &next.id)
            } else {
                transport_out_tag(&chain.name, "", &next.id, false)
            };
            out.push((
                n.id.clone(),
                "outbound",
                tag,
                chain.transport.clone().unwrap_or_else(|| "reality".into()),
            ));
        }
    }
    out
}

/// Идемпотентный материал транзита (Rule 5: существующие ключи не трогаем —
/// клиенты никогда не переконфигурируются на редеплое). Заполняет missing:
/// transit_uuid/priv_key/short_id для каждой ноды цепи.
pub fn ensure_chain_material(chain: &mut Chain) {
    for n in chain.nodes.0.iter_mut() {
        if s(&n.transit_uuid).is_empty() {
            n.transit_uuid = Some(crate::crypto::uuid4());
        }
        if s(&n.transit_priv_key).is_empty() {
            n.transit_priv_key = Some(crate::crypto::wg_keypair().0);
        }
        if s(&n.transit_short_id).is_empty() {
            n.transit_short_id = Some(crate::crypto::random_hex(4));
        }
    }
}

/// Юзеры цепи: chain_names содержит имя цепи И есть vless-креды (п.7:
/// цепь = проводка; доступ юзера — присвоение имени цепи).
pub fn chain_users<'a>(sf: &'a crate::model::StoreFile, chain_name: &str) -> Vec<&'a User> {
    sf.users
        .iter()
        .filter(|u| {
            !s(&u.vless_uuid).is_empty() && u.chain_names.iter().any(|c| c == chain_name)
        })
        .collect()
}

/// Присвоение юзеров цепи: выбранные получают имя цепи в chain_names,
/// остальные теряют его. Возвращает число изменённых юзеров.
pub fn assign_chain_users(
    sf: &mut crate::model::StoreFile,
    chain_name: &str,
    selected_ids: &[String],
) -> usize {
    let mut changed = 0;
    for u in sf.users.0.iter_mut() {
        let has = u.chain_names.iter().any(|c| c == chain_name);
        let want = selected_ids.iter().any(|id| *id == u.id);
        if has == want {
            continue;
        }
        if want {
            u.chain_names.0.push(chain_name.to_string());
        } else {
            u.chain_names.0.retain(|c| c != chain_name);
        }
        changed += 1;
    }
    changed
}

/// Валидация создания цепи: транспорт не заморожен и портирован,
/// юзер-протокол vless-reality (AWG entry/tuic — громкий отказ), имя уникально.
pub fn validate_chain_create(
    name: &str,
    transport: &str,
    user_protocol: &str,
    existing: &[Chain],
    node_count: usize,
) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("имя цепи пустое".into());
    }
    if existing.iter().any(|c| c.name == name) {
        return Err(format!("цепь \"{name}\" уже существует"));
    }
    if node_count == 0 {
        return Err("не выбрано ни одной ноды".into());
    }
    match user_protocol {
        crate::model::USER_PROTOCOL_VLESS_REALITY => {}
        crate::model::USER_PROTOCOL_AWG => {
            return Err("AWG user-entry — отдельный срез (kernel material pipeline); сейчас: vless-reality".into())
        }
        crate::model::USER_PROTOCOL_TUIC => {
            return Err("TUIC заморожен (frozen) — не поддерживается".into())
        }
        other => return Err(format!("неизвестный юзер-протокол \"{other}\"")),
    }
    match transport {
        crate::model::TRANSPORT_REALITY | crate::model::TRANSPORT_XHTTP => {}
        crate::model::TRANSPORT_AWG => {
            return Err("AWG inter-node transport — отдельный срез (материал транзита); сейчас: reality/xhttp".into())
        }
        crate::model::TRANSPORT_HYSTERIA2 => {
            return Err("Hysteria2 transport заморожен (frozen) — не поддерживается".into())
        }
        other => return Err(format!("неизвестный транспорт \"{other}\"")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, addr: &str) -> ChainNode {
        // настоящая X25519-пара: reality_public клампит и выводит pub
        let (priv_b64, _pub) = crate::crypto::wg_keypair();
        ChainNode {
            id: id.into(),
            addr: addr.into(),
            transit_uuid: Some(format!("uuid-{id}")),
            transit_priv_key: Some(priv_b64),
            transit_short_id: Some(format!("SID-{id}")),
            port: 443,
            ..Default::default()
        }
    }

    fn hop_for(n: &ChainNode) -> HopParams {
        HopParams {
            uuid: s(&n.transit_uuid).to_string(),
            private_key: s(&n.transit_priv_key).to_string(),
            short_id: s(&n.transit_short_id).to_string(),
            port: n.port,
            server_name: String::new(),
        }
    }

    #[test]
    fn reality_pub_derived_clamped() {
        let n = node("b", "5.6.7.8:22");
        let hop = hop_for(&n);
        let pub_b64 = hop.public_key_b64().unwrap();
        assert_eq!(pub_b64.len(), 43, "RawURL 32 байта");
        // детерминизм: тот же priv → тот же pub
        assert_eq!(hop.public_key_b64().unwrap(), pub_b64);
        // pub реально соответствует priv (пара сходится через dalek)
        assert_eq!(pub_b64, crate::crypto::wg_public(s(&n.transit_priv_key)).unwrap());
    }

    #[test]
    fn transport_in_out_pair_matches() {
        let n = node("b", "5.6.7.8:22");
        let hop = hop_for(&n);
        let inb = build_transport_inbound("ch-c-transport-in", &hop);
        assert_eq!(inb["users"][0]["uuid"], "uuid-b");
        assert_eq!(inb["tls"]["reality"]["private_key"], s(&n.transit_priv_key));
        assert_eq!(inb["tls"]["reality"]["handshake"]["server_port"], 443);
        // flow у транспорта ПУСТОЙ (vision только на юзерском входе)
        assert_eq!(inb["users"][0]["flow"], "");

        let out = build_transport_outbound("ch-c-out-sni", &hop, "5.6.7.8").unwrap();
        assert_eq!(out["server"], "5.6.7.8");
        assert_eq!(out["server_port"], 443);
        assert_eq!(out["tls"]["utls"]["fingerprint"], "chrome");
        let pbk = out["tls"]["reality"]["public_key"].as_str().unwrap();
        assert_eq!(pbk.len(), 43);
        // pub реально выводится из priv (пара сходится через dalek)
        assert_eq!(pbk, crate::crypto::reality_public(s(&n.transit_priv_key)).unwrap());
        assert_eq!(out["tls"]["reality"]["short_id"], "SID-b");
    }

    #[test]
    fn user_inbound_multi_dedupes() {
        let mk = |id: &str, name: &str, uuid: &str, active: bool| User {
            id: id.into(),
            name: name.into(),
            active,
            vless_uuid: Some(uuid.into()),
            ..Default::default()
        };
        let users = vec![
            mk("u1", "alice", "uuid-a", true),
            mk("u2", "bob", "SHARED", true), // дубль shared
            mk("u3", "off", "uuid-c", false),
        ];
        let refs: Vec<&User> = users.iter().collect();
        let v = build_user_inbound_multi(8443, "SHARED", "entry", &refs);
        let arr = v["users"].as_array().unwrap();
        assert_eq!(arr.len(), 2, "shared + alice (bob=dup, off=inactive)");
        assert_eq!(arr[0]["uuid"], "SHARED");
        assert_eq!(arr[1]["uuid"], "uuid-a");
        // flow vision только на юзерском входе
        assert_eq!(arr[0]["flow"], "xtls-rprx-vision");
        assert_eq!(v["transport"]["type"], "ws");
    }

    #[tokio::test]
    async fn three_node_reality_chain_wiring() {
        let nodes = vec![node("a", "1.1.1.1:22"), node("b", "2.2.2.2:22"), node("c", "3.3.3.3:22")];
        // вход (entry) с пустым списком цепных юзеров (shared UUID only)
        let entry = render_chain_node("c1", &nodes, 0, "reality", Some(&[]), 0).unwrap();
        let e = serde_json::to_value(&entry).unwrap();
        assert_eq!(e["inbounds"][0]["tag"], "chain-c1-entry");
        // outbound к b: тег по legacy SNI-label (пустой SNI → safe label "")
        let obs = e["outbounds"].as_array().unwrap();
        assert!(obs.iter().any(|o| o["tag"] == "direct-out"));
        let ch_out = obs.iter().find(|o| o["server"] == "2.2.2.2").unwrap();
        assert_eq!(ch_out["uuid"], "uuid-b", "outbound несёт ТРАНЗИТНЫЕ креды следующей");
        assert_eq!(e["route"]["final"], obs[1]["tag"]);

        // транзит (b): transport-in от a + outbound к c
        let mid = render_chain_node("c1", &nodes, 1, "reality", None, 0).unwrap();
        let m = serde_json::to_value(&mid).unwrap();
        assert_eq!(m["inbounds"][0]["tag"], "chain-c1-transport-in");
        assert_eq!(
            m["inbounds"][0]["tls"]["reality"]["private_key"],
            json!(s(&nodes[1].transit_priv_key))
        );
        let mid_out = m["outbounds"].as_array().unwrap().iter().find(|o| o["server"] == "3.3.3.3").unwrap();
        assert_eq!(mid_out["uuid"], "uuid-c");

        // выход (c): только transport-in + direct-out
        let exit = render_chain_node("c1", &nodes, 2, "reality", None, 0).unwrap();
        let x = serde_json::to_value(&exit).unwrap();
        assert_eq!(x["inbounds"].as_array().unwrap().len(), 1);
        assert_eq!(x["outbounds"].as_array().unwrap().len(), 1);
        assert_eq!(x["outbounds"][0]["tag"], "direct-out");
        assert_eq!(x["route"]["final"], "direct-out");
    }

    #[tokio::test]
    async fn awg_transport_endpoints_amnezia_free() {
        let mut a = node("a", "1.1.1.1:22");
        a.transit_awg_client_priv = Some("ACL".into());
        a.transit_awg_address = Some("10.9.0.2/32".into());
        a.transit_awg_client_port = 51822;
        a.transit_awg_client_pub = Some("ACL-PUB".into());
        let mut b = node("b", "2.2.2.2:22");
        b.transit_awg_server_priv = Some("BSRV".into());
        b.transit_awg_server_pub = Some("BPUB".into());
        b.port = 0; // дефолтный порт транзита

        let nodes = vec![a, b];
        // Клиентская сторона (a): awg endpoint-диал к b + route final на него
        let cfg = render_chain_node("c1", &nodes, 0, "awg", None, 0).unwrap();
        let j = serde_json::to_value(&cfg).unwrap();
        let ep = &j["endpoints"][0];
        assert_eq!(ep["type"], "awg");
        assert_eq!(ep["private_key"], "ACL", "client priv");
        assert_eq!(ep["address"][0], "10.9.0.2/32");
        assert_eq!(ep["listen_port"], 51822, "фиксированный source port");
        let peer = &ep["peers"][0];
        assert_eq!(peer["public_key"], "BPUB");
        assert_eq!(peer["address"], "2.2.2.2");
        assert_eq!(peer["port"], 443, "node.port==0 → дефолт");
        assert_eq!(peer["allowed_ips"][0], "0.0.0.0/0");
        assert!(j["route"]["final"].as_str().unwrap().contains("-awg-b"));
        assert!(ep.get("jc").is_none(), "amnezia на транзите выключена");

        // Серверная сторона (b): transit endpoint, финал = direct-out (выход)
        let cfg_b = render_chain_node("c1", &nodes, 1, "awg", None, 0).unwrap();
        let jb = serde_json::to_value(&cfg_b).unwrap();
        let epb = &jb["endpoints"][0];
        assert_eq!(epb["private_key"], "BSRV");
        assert_eq!(epb["listen_port"], 443, "node.port==0 → дефолт");
        let peerb = &epb["peers"][0];
        assert_eq!(peerb["public_key"], "ACL-PUB");
        assert_eq!(peerb["address"], "1.1.1.1", "extractHost от SSH-адреса");
        assert_eq!(peerb["port"], 51822);
        assert_eq!(peerb["persistent_keepalive_interval"], 25);
        assert_eq!(jb["route"]["final"], "direct-out");
    }

    #[test]
    fn hysteria2_frozen_refused_loudly() {
        let nodes = vec![node("a", "1.1.1.1:22"), node("b", "2.2.2.2:22")];
        let err = render_chain_node("c1", &nodes, 1, "hysteria2", None, 0).unwrap_err();
        assert!(err.contains("frozen"));
        let err2 = render_chain_node("c1", &nodes, 0, "hysteria2", None, 0).unwrap_err();
        assert!(err2.contains("frozen"));
    }

    #[test]
    fn tags_and_labels() {
        assert_eq!(safe_sni_label("www.cloudflare.com"), "www");
        assert_eq!(safe_sni_label("averylongservername.example.com"), "averylongservername");
        assert_eq!(safe_sni_label("plain"), "plain");
        assert_eq!(
            transport_out_tag("c1", "www.x.com", "n2", false),
            "ch-c1-out-www"
        );
        assert_eq!(
            transport_out_tag("c1", "www.x.com", "n2", true),
            "ch-c1-out-www-n2"
        );
        assert_eq!(awg_transport_out_tag("c1", "n2"), "ch-c1-out-awg-n2");
        assert_eq!(effective_group_strategy(""), STRATEGY_FALLBACK);
        assert_eq!(effective_group_strategy("urltest"), "urltest");
        assert_eq!(effective_group_strategy("bogus"), STRATEGY_FALLBACK);
    }

    #[test]
    fn topology_flat_view() {
        let mut c = Chain::default();
        c.name = "c1".into();
        c.transport = Some("awg".into());
        c.nodes = crate::model::List(vec![node("a", "a:22"), node("b", "b:22")]);
        let topo = chain_topology(&c);
        // п.7: всё в одном списке inbound/outbound
        assert_eq!(topo.len(), 3);
        assert_eq!(topo[0].1, "inbound");
        assert_eq!(topo[1].1, "outbound");
        assert_eq!(topo[1].2, "ch-c1-out-awg-b");
        assert_eq!(topo[2].1, "inbound");
    }

    #[test]
    fn material_is_idempotent() {
        // Rule 5: существующие ключи не перегенерируются
        let mut ch = Chain {
            name: "c1".into(),
            nodes: crate::model::List(vec![node("a", "1.1.1.1:22"), node("b", "2.2.2.2:22")]),
            ..Default::default()
        };
        ensure_chain_material(&mut ch);
        let (uuid_a, priv_a, sid_a) = (
            s(&ch.nodes.0[0].transit_uuid).to_string(),
            s(&ch.nodes.0[0].transit_priv_key).to_string(),
            s(&ch.nodes.0[0].transit_short_id).to_string(),
        );
        assert!(!uuid_a.is_empty() && !priv_a.is_empty() && !sid_a.is_empty());
        ensure_chain_material(&mut ch);
        assert_eq!(s(&ch.nodes.0[0].transit_uuid), uuid_a);
        assert_eq!(s(&ch.nodes.0[0].transit_priv_key), priv_a);
        assert_eq!(s(&ch.nodes.0[0].transit_short_id), sid_a);
        // ключи уникальны по нодам
        assert_ne!(
            s(&ch.nodes.0[0].transit_priv_key),
            s(&ch.nodes.0[1].transit_priv_key)
        );
    }

    #[test]
    fn assign_users_sets_chain_names() {
        let mut sf = crate::model::StoreFile::new();
        for (i, name) in ["u1", "u2"].iter().enumerate() {
            let mut u = crate::model::User {
                name: (*name).into(),
                ..Default::default()
            };
            u.id = format!("id-{i}");
            u.vless_uuid = Some(crate::crypto::uuid4());
            sf.users.0.push(u);
        }
        let id1 = sf.users.0[0].id.clone();
        assert_eq!(assign_chain_users(&mut sf, "c1", &[id1.clone()]), 1);
        assert!(sf.users.0[0].chain_names.iter().any(|c| c == "c1"));
        assert!(sf.users.0[1].chain_names.is_empty());
        // снятие выделения — удаляет имя
        assert_eq!(assign_chain_users(&mut sf, "c1", &[]), 1);
        assert!(sf.users.0[0].chain_names.is_empty());
    }

    #[test]
    fn create_validation_loud() {
        let existing = vec![Chain {
            name: "c1".into(),
            ..Default::default()
        }];
        assert!(validate_chain_create("", "reality", "vless-reality", &existing, 2).is_err());
        assert!(validate_chain_create("c1", "reality", "vless-reality", &existing, 2).is_err());
        assert!(validate_chain_create("c2", "reality", "vless-reality", &existing, 0).is_err());
        assert!(validate_chain_create("c2", "hysteria2", "vless-reality", &existing, 2)
            .unwrap_err()
            .contains("заморожен"));
        assert!(validate_chain_create("c2", "reality", "tuic", &existing, 2)
            .unwrap_err()
            .contains("заморожен"));
        assert!(validate_chain_create("c2", "awg", "vless-reality", &existing, 2)
            .unwrap_err()
            .contains("отдельный срез"));
        assert!(validate_chain_create("c2", "reality", "awg", &existing, 2)
            .unwrap_err()
            .contains("отдельный срез"));
        assert!(validate_chain_create("c2", "xhttp", "vless-reality", &existing, 2).is_ok());
        assert!(
            validate_chain_create("c2", "reality", "vless-reality", &existing, 1).is_ok(),
            "1 нода валидна (entry-only)"
        );
    }
}

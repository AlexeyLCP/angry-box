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
    user_protocol: &str,
    chain_users: Option<&[&User]>,
    entry_port: i32,
) -> Result<crate::singbox::SingboxConfig, String> {
    let node = nodes.get(index).ok_or("node index out of range")?;
    let mut inbounds: Vec<Value> = Vec::new();
    let mut endpoints: Vec<Value> = Vec::new();
    let mut outbounds: Vec<Value> = vec![json!({"type": "direct", "tag": "direct-out"})];
    let mut final_out = "direct-out".to_string();
    // AWG-цепь: юзеры приходят через kernel awg0 (awg-quick) — sing-box
    // рендерит только TUN-overlay, трафик уходит в транспортный аутбаунд.
    let awg_entry = index == 0 && user_protocol == crate::model::USER_PROTOCOL_AWG;
    // Exit-нода: не транзит и не линейный хоп — её awg0 принимает туннель
    // балансера (kernel), sing-box несёт только standalone-материал.
    let is_exit = index > 0 && node.role.as_deref() == Some(crate::model::NODE_ROLE_EXIT);
    // Multi-exit балансер: TUN-трафик разносится по kernel awg-exit-nX
    // (direct outbounds с bind_interface, fallback-группа при ≥2 выходах).
    let balancer = awg_entry && !node.exit_targets.is_empty();
    let exit_ifaces: Vec<String> = node
        .exit_awg_links
        .iter()
        .filter_map(|l| l.interface_name.clone())
        .filter(|x| !x.is_empty())
        .collect();
    let balancer_tag = if exit_ifaces.len() >= 2 {
        format!("{}-balancer", node.id)
    } else {
        String::new()
    };

    // Вход юзера (entry) — VLESS-цепи; AWG-цепи: kernel awg0 + TUN на ноде.
    if index == 0 && !awg_entry {
        if let Some(users) = chain_users {
            let port = if entry_port > 0 { entry_port } else { 8443 };
            let tag = format!("chain-{chain_name}-entry");
            inbounds.push(build_user_inbound_multi(port, s(&node.transit_uuid), &tag, users));
        }
    }

    // Транспортный inbound от предыдущей ноды.
    if index > 0 && !is_exit {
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

    // Outbound(ы) к следующей ноде / группе. Балансер и exit-нода линейно не
    // ходят: балансер разносит TUN-трафик по awg-exit-nX, exit принимает
    // туннель балансера ядром.
    if index + 1 < nodes.len() && !balancer && !is_exit {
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

    // AWG-entry: TUN-overlay (kernel awg0 владеет юзерским трафиком; rules
    // стирят tun-in → транспортный аутбаунд/выход). Балансер: include + exit
    // интерфейсы, forward пуст — route ведёт на balancer-группу/direct-N.
    let mut rules = Vec::new();
    if awg_entry {
        let mut include = vec!["awg0".to_string()];
        include.extend(exit_ifaces.iter().cloned());
        let forward: String = if balancer { String::new() } else { final_out.clone() };
        let (tun_in, tun_out, tun_rules) = crate::singbox::build_awg_tun_overlay(
            crate::singbox::AwgTunOverlayParams {
                include_interfaces: include,
                exit_interfaces: exit_ifaces.clone(),
                balancer_tag: &balancer_tag,
                forward_outbound: &forward,
                auto_redirect: None,
            },
        );
        inbounds.extend(tun_in);
        outbounds.extend(tun_out);
        rules.extend(tun_rules);
    } else {
        rules.push(crate::singbox::RouteRuleEntry {
            action: Some("sniff".into()),
            ..Default::default()
        });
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
            rules,
            final_: Some(final_out),
            auto_detect_interface: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    })
}

/// Слияние standalone-материала ноды (generate_merged_node) с проводкой цепи
/// (render_chain_node) — Go buildMergedNodeConfig: ОДИН конфиг на ноду.
/// Дубли тегов пропускаются (direct-out есть в обоих); route-правила и final —
/// от цепи (транзитный трафик ноды, включая standalone-инбаунды, идёт по
/// проводке — тот же контракт, что у Go TUN-overlay с forward_outbound).
pub fn merge_chain_into_base(
    base: &mut crate::singbox::SingboxConfig,
    chain: crate::singbox::SingboxConfig,
) {
    let tag = |v: &Value| -> String {
        v.get("tag").and_then(|t| t.as_str()).unwrap_or("").to_string()
    };
    for ib in chain.inbounds {
        let t = tag(&ib);
        if !t.is_empty()
            && base.inbounds.iter().any(|b| tag(b) == t)
        {
            continue;
        }
        base.inbounds.push(ib);
    }
    base.endpoints.extend(chain.endpoints);
    for ob in chain.outbounds {
        let t = tag(&ob);
        if !t.is_empty() && base.outbounds.iter().any(|b| tag(b) == t) {
            continue;
        }
        base.outbounds.push(ob);
    }
    if let Some(cr) = chain.route {
        let br = base.route.get_or_insert_with(Default::default);
        br.rules = cr.rules;
        br.final_ = cr.final_;
        br.auto_detect_interface = cr.auto_detect_interface.or(br.auto_detect_interface);
    }
}

/// Kernel AWG confs для ОДНОЙ ноды цепи (Go RenderNodeAWGConfs случаи 1-3):
///   - AWG entry — awg0.conf с пирами-юзерами (multi-peer);
///   - балансер — то же + клиентские awg-exit-nX.conf к каждому exit;
///   - exit-нода — awg0.conf, принимающий туннель балансера (MASQUERADE
///     юзерской подсети и подсети линка — иначе egress молча умирает).
pub fn chain_node_awg_confs(
    chain: &Chain,
    index: usize,
    chain_users: &[&User],
) -> Result<Vec<crate::applier::AwgConfFile>, String> {
    let node = chain.nodes.0.get(index).ok_or("node index out of range")?;
    if chain.user_protocol.as_deref() != Some(crate::model::USER_PROTOCOL_AWG) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let is_exit = index > 0 && node.role.as_deref() == Some(crate::model::NODE_ROLE_EXIT);
    if is_exit {
        // Exit-нода: линк балансера, таргетящий её (без линка — висячий exit,
        // молча пропускаем: peerless conf трафика не получит)
        let nodes = chain.all_nodes();
        let Some(link) = nodes
            .iter()
            .flat_map(|x| x.exit_awg_links.iter())
            .find(|l| l.target_id == node.id)
        else {
            return Ok(out);
        };
        let port = if node.exit_awg_listen_port > 0 { node.exit_awg_listen_port } else { 52000 };
        let amnezia = chain_awg_amnezia(chain, &extract_host(&node.addr), port)?;
        let content = crate::awg::render_exit_server_awg_conf(crate::awg::ExitServerConfParams {
            server_private_key: s(&node.exit_awg_server_priv).to_string(),
            listen_port: port,
            tunnel_address: "10.11.0.1/24".into(),
            mtu: 1420,
            balancer_public_key: s(&link.client_pub).to_string(),
            balancer_allowed_ips: s(&link.address).to_string(),
            amnezia: Some(&amnezia),
            masquerade_network: "10.8.0.0/24,10.10.0.0/24".into(),
            wan_interface: String::new(),
        });
        out.push(crate::applier::AwgConfFile {
            path: format!("{}/awg0.conf", crate::applier::AWG_CONF_DIR),
            service: "awg-quick@awg0".into(),
            content,
        });
        return Ok(out);
    }
    // Балансер или обычный entry: awg0 юзеров
    if index == 0 {
        out.push(chain_entry_awg_conf(chain, node, chain_users)?);
    }
    // Балансер: клиентские awg-exit-nX.conf к каждому exit (обфускация —
    // материал цепи, оба конца должны совпасть; DPI режет чистый WG-транзит).
    for l in node.exit_awg_links.iter() {
        let Some(t) = chain.node_by_id(&l.target_id) else { continue };
        let iface = s(&l.interface_name).to_string();
        if iface.is_empty() {
            continue;
        }
        let port = if t.exit_awg_listen_port > 0 { t.exit_awg_listen_port } else { 52000 };
        let host = extract_host(&t.addr);
        let amnezia = chain_awg_amnezia(chain, &host, port)?;
        let content = crate::awg::render_exit_awg_conf(crate::awg::ExitClientConfParams {
            interface_name: iface.clone(),
            client_private_key: s(&l.client_priv).to_string(),
            client_address: s(&l.address).to_string(),
            client_listen_port: l.client_port,
            mtu: 0,
            exit_public_key: s(&t.exit_awg_server_pub).to_string(),
            exit_endpoint: format!("{host}:{port}"),
            amnezia: Some(&amnezia),
        });
        out.push(crate::applier::AwgConfFile {
            path: format!("{}/{iface}.conf", crate::applier::AWG_CONF_DIR),
            service: format!("awg-quick@{iface}"),
            content,
        });
    }
    Ok(out)
}

/// Подготовка деплоя цепи на одну ноду: merged-конфиг (standalone-инбаунды
/// ноды + проводка цепи), kernel AWG-confs (AWG-entry/балансер/exit) и
/// предупреждения. Чистая функция — используется chain_deploy (UI) и живым
/// тестом.
pub fn prepare_chain_node_deploy(
    chain: &Chain,
    index: usize,
    user_protocol: &str,
    chain_users: &[&User],
    users_all: &[User],
    node_info: Option<crate::model::NodeInfo>,
) -> Result<
    (
        crate::singbox::SingboxConfig,
        Vec<crate::applier::AwgConfFile>,
        Vec<String>,
    ),
    String,
> {
    let transport = chain.transport.as_deref().unwrap_or("reality");
    let mut warns = Vec::new();
    let chain_cfg = render_chain_node(
        &chain.name,
        &chain.nodes.0,
        index,
        transport,
        user_protocol,
        Some(chain_users),
        chain.user_entry_port,
    )?;
    let awg_files = chain_node_awg_confs(chain, index, chain_users)?;
    // awg0 у ноды один (Go #10): kernel-conf цепи владеет им (entry /
    // балансер / exit) — standalone AWG-инбаунды пропускаются с
    // предупреждением
    let claims_awg0 = awg_files.iter().any(|f| f.path.ends_with("/awg0.conf"));
    let merged = match node_info {
        None => chain_cfg,
        Some(mut ni) => {
            if claims_awg0 && ni.inbounds.iter().any(|ib| ib.protocol == "awg") {
                ni.inbounds.0.retain(|ib| ib.protocol != "awg");
                warns.push(
                    "standalone AWG-инбаунды пропущены (awg0 у цепи; верни apply-merged после снятия цепи)"
                        .into(),
                );
            }
            let mut base = crate::singbox::generate_merged_node(
                &ni,
                users_all,
                &[],
                &crate::singbox::RoutingPlan::default(),
                "",
            )?;
            merge_chain_into_base(&mut base, chain_cfg);
            base
        }
    };
    Ok((merged, awg_files, warns))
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
pub fn ensure_chain_material(chain: &mut Chain) -> Result<(), String> {
    let is_awg_transport = chain.transport.as_deref() == Some(crate::model::TRANSPORT_AWG);
    let is_awg_users = chain.user_protocol.as_deref() == Some(crate::model::USER_PROTOCOL_AWG);
    let n = chain.all_nodes().len();
    // Exit-ноды цепи (UI-контракт v2: exit-таргеты балансера = все exit-ноды)
    let exit_ids: Vec<String> = chain
        .all_nodes()
        .iter()
        .filter(|x| x.role.as_deref() == Some(crate::model::NODE_ROLE_EXIT))
        .map(|x| x.id.clone())
        .collect();
    if exit_ids.iter().any(|id| chain.all_nodes().first().map(|f| f.id.clone()) == Some(id.clone())) {
        return Err(format!("цепь \"{}\": entry-нода не может быть exit", chain.name));
    }
    let is_exit = |id: &str| exit_ids.iter().any(|x| x == id);
    let has_exits = !exit_ids.is_empty();
    chain.each_node(|i, n_| {
        if s(&n_.transit_uuid).is_empty() {
            n_.transit_uuid = Some(crate::crypto::uuid4());
        }
        if s(&n_.transit_priv_key).is_empty() {
            n_.transit_priv_key = Some(crate::crypto::wg_keypair().0);
        }
        if s(&n_.transit_short_id).is_empty() {
            n_.transit_short_id = Some(crate::crypto::random_hex(4));
        }
        // AWG inter-node transport (Rule 5): серверная пара у транзита (i>0),
        // клиентская у ноды с аутбаундом (i<n-1). Ключи StdEncoding — их читают
        // и sing-box endpoint-ы, и kernel confs. Внутренний IP и source-port —
        // детерминированные по индексу (NAT'нутые VPS: фикс. порт переживает
        // re-handshake). Exit-ноды и балансер в линейный транспорт не входят —
        // их трафик идёт через kernel awg-exit-nX.
        if is_awg_transport {
            let exit_here = is_exit(&n_.id);
            let balancer_here = i == 0 && has_exits;
            if i > 0 && !exit_here && s(&n_.transit_awg_server_priv).is_empty() {
                let (priv_b64, pub_b64) = crate::crypto::wg_keypair_std();
                n_.transit_awg_server_priv = Some(priv_b64);
                n_.transit_awg_server_pub = Some(pub_b64);
            }
            if i + 1 < n && !balancer_here && s(&n_.transit_awg_client_priv).is_empty() {
                let (priv_b64, pub_b64) = crate::crypto::wg_keypair_std();
                n_.transit_awg_client_priv = Some(priv_b64);
                n_.transit_awg_client_pub = Some(pub_b64);
                n_.transit_awg_address = Some(format!("10.9.0.{}/32", i + 2));
                n_.transit_awg_client_port = 51820 + i as i32 + 1;
            }
        }
    });
    // Материал AWG user-entry (Rule 5): серверная пара (StdEncoding — форма
    // awg-quick) + сид phenomenonRT (детерминированные Jc/S/H, сервер=клиент).
    if is_awg_users {
        if s(&chain.awg_entry_server_priv).is_empty() {
            let (priv_b64, pub_b64) = crate::crypto::wg_keypair_std();
            chain.awg_entry_server_priv = Some(priv_b64);
            chain.awg_entry_server_pub = Some(pub_b64);
        }
        if s(&chain.awg_seed).is_empty() {
            chain.awg_seed = Some(crate::crypto::random_hex(8));
        }
        // Exit-линки (Go ensureAWGExitLinks): ключи exit-сервера на таргетах,
        // клиентские линки на балансере (entry). Валидация громкая.
        if has_exits {
            let entry_id = chain.all_nodes()[0].id.clone();
            for (idx, tid) in exit_ids.iter().enumerate() {
                let Some(t) = chain.node_by_id_mut(tid) else {
                    return Err(format!("цепь \"{}\": exit-таргет \"{tid}\" не найден", chain.name));
                };
                if s(&t.exit_awg_server_priv).is_empty() {
                    let (priv_b64, pub_b64) = crate::crypto::wg_keypair_std();
                    t.exit_awg_server_priv = Some(priv_b64);
                    t.exit_awg_server_pub = Some(pub_b64);
                }
                if t.exit_awg_listen_port == 0 {
                    t.exit_awg_listen_port = 52000 + idx as i32;
                }
            }
            let Some(bal) = chain.node_by_id_mut(&entry_id) else {
                return Err(format!("цепь \"{}\": нет entry-ноды", chain.name));
            };
            bal.exit_targets = crate::model::List(exit_ids.clone());
            for (idx, tid) in exit_ids.iter().enumerate() {
                let li = match bal.exit_awg_links.iter().position(|l| &l.target_id == tid) {
                    Some(li) => li,
                    None => {
                        bal.exit_awg_links.push(crate::model::AwgExitLink {
                            target_id: tid.clone(),
                            ..Default::default()
                        });
                        bal.exit_awg_links.len() - 1
                    }
                };
                let l = &mut bal.exit_awg_links[li];
                if s(&l.interface_name).is_empty() {
                    l.interface_name = Some(format!("awg-exit-n{}", idx + 1));
                }
                if s(&l.client_priv).is_empty() {
                    let (priv_b64, pub_b64) = crate::crypto::wg_keypair_std();
                    l.client_priv = Some(priv_b64);
                    l.client_pub = Some(pub_b64);
                }
                if s(&l.address).is_empty() {
                    l.address = Some(format!("10.10.0.{}/32", idx + 2));
                }
                if l.client_port == 0 {
                    l.client_port = 51900 + idx as i32 + 1;
                }
            }
        }
    }
    Ok(())
}

/// Обфускация AWG-цепи из сида (закон п.8): одинаковая для серверного awg0.conf
/// и клиентских .conf — редеплой не переконфигурирует клиентов.
fn chain_awg_amnezia(
    chain: &Chain,
    node_ip: &str,
    port: i32,
) -> Result<crate::awg::AmneziaOptions, String> {
    let (profile, mode) =
        crate::awg::parse_preset_spec(chain.obfuscation_profile.as_deref().unwrap_or(""));
    let params = crate::presets::generate(crate::presets::PresetOpts {
        profile,
        awg_version: 2,
        mode,
        mtu: 1420,
        ip: node_ip.to_string(),
        port: port.max(0) as u32,
        seed: s(&chain.awg_seed).to_string(),
        header_key: None,
    })?;
    Ok(crate::presets::to_amnezia_options(&params))
}

/// Kernel awg0.conf AWG-цепи (entry): один [Peer] на юзера с AWG-кредами
/// (multi-peer awg0), серверная пара + сид цепи, TUN-overlay FORWARD-правила.
/// Порт renderChainEntryAWG0Conf (v2-вариант: материал на Chain, не на
/// материализованном инбаунде — Rust-цепи плоские).
pub fn chain_entry_awg_conf(
    chain: &Chain,
    entry: &ChainNode,
    users: &[&User],
) -> Result<crate::applier::AwgConfFile, String> {
    if s(&chain.awg_entry_server_priv).is_empty() {
        return Err(format!("цепь \"{}\": нет AWG-материала (ensure_chain_material)", chain.name));
    }
    let host = extract_host(&entry.addr);
    let port = if chain.user_entry_port > 0 { chain.user_entry_port } else { 8443 };
    let amnezia = chain_awg_amnezia(chain, &host, port)?;
    let peers: Vec<crate::awg::AwgServerPeer> = users
        .iter()
        .filter(|u| !s(&u.awg_public_key).is_empty() && !s(&u.awg_address).is_empty())
        .map(|u| crate::awg::AwgServerPeer {
            public_key: s(&u.awg_public_key).to_string(),
            allowed_ips: s(&u.awg_address).to_string(),
            preshared_key: s(&u.awg_preshared_key).to_string(),
        })
        .collect();
    let content = crate::awg::render_server_awg_conf(crate::awg::AwgServerConfParams {
        server_private_key: s(&chain.awg_entry_server_priv).to_string(),
        listen_port: port,
        tunnel_address: "10.8.0.1/24".into(),
        mtu: 1420,
        amnezia: Some(&amnezia),
        awg_version: "2".into(),
        awg3: None,
        peers,
        tun_interface: crate::singbox::TUN_INTERFACE_NAME.into(),
        interface_name: "awg0".into(),
    });
    Ok(crate::applier::AwgConfFile {
        path: format!("{}/awg0.conf", crate::applier::AWG_CONF_DIR),
        service: "awg-quick@awg0".into(),
        content,
    })
}

/// Клиентский .conf юзера через AWG-цепь (копируемый в AmneziaWG-приложение):
/// креды юзера (Std), серверная пара + сид цепи. Порт RenderClientAWGConf
/// (flat v2: entry — первая нода, ChainExit-пинов нет).
pub fn chain_awg_client_conf(chain: &Chain, user: &User) -> Result<String, String> {
    if chain.user_protocol.as_deref() != Some(crate::model::USER_PROTOCOL_AWG) {
        return Err(format!("цепь \"{}\": юзер-протокол не awg", chain.name));
    }
    let entry = chain
        .all_nodes()
        .first()
        .cloned()
        .ok_or_else(|| format!("цепь \"{}\": нет entry-ноды", chain.name))?;
    let host = extract_host(&entry.addr);
    let port = if chain.user_entry_port > 0 { chain.user_entry_port } else { 8443 };
    let amnezia = chain_awg_amnezia(chain, &host, port)?;
    Ok(crate::awg::render_client_awg_conf(crate::awg::ClientAwgConfParams {
        host,
        port,
        client_priv: s(&user.awg_private_key).to_string(),
        server_pub: s(&chain.awg_entry_server_pub).to_string(),
        address: s(&user.awg_address).to_string(),
        amnezia: Some(&amnezia),
        material: None,
        version: "2".into(),
        psk: s(&user.awg_preshared_key).to_string(),
    }))
}

/// Юзеры цепи: chain_names содержит имя цепи И есть креды её юзер-протокола
/// (п.7: цепь = проводка; доступ юзера — присвоение имени цепи). AWG-цепи —
/// юзеры с AWG-кредами, остальные — vless.
pub fn chain_users<'a>(sf: &'a crate::model::StoreFile, chain_name: &str) -> Vec<&'a User> {
    let awg = sf
        .chains
        .iter()
        .find(|c| c.name == chain_name)
        .and_then(|c| c.user_protocol.clone())
        .as_deref()
        == Some(crate::model::USER_PROTOCOL_AWG);
    sf.users
        .iter()
        .filter(|u| {
            let cred_ok = if awg {
                !s(&u.awg_public_key).is_empty() && !s(&u.awg_address).is_empty()
            } else {
                !s(&u.vless_uuid).is_empty()
            };
            cred_ok && u.chain_names.iter().any(|c| c == chain_name)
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
        crate::model::USER_PROTOCOL_AWG => {}
        crate::model::USER_PROTOCOL_TUIC => {
            return Err("TUIC заморожен (frozen) — не поддерживается".into())
        }
        other => return Err(format!("неизвестный юзер-протокол \"{other}\"")),
    }
    match transport {
        crate::model::TRANSPORT_REALITY | crate::model::TRANSPORT_XHTTP => {}
        crate::model::TRANSPORT_AWG => {}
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
        let entry = render_chain_node("c1", &nodes, 0, "reality", "", Some(&[]), 0).unwrap();
        let e = serde_json::to_value(&entry).unwrap();
        assert_eq!(e["inbounds"][0]["tag"], "chain-c1-entry");
        // outbound к b: тег по legacy SNI-label (пустой SNI → safe label "")
        let obs = e["outbounds"].as_array().unwrap();
        assert!(obs.iter().any(|o| o["tag"] == "direct-out"));
        let ch_out = obs.iter().find(|o| o["server"] == "2.2.2.2").unwrap();
        assert_eq!(ch_out["uuid"], "uuid-b", "outbound несёт ТРАНЗИТНЫЕ креды следующей");
        assert_eq!(e["route"]["final"], obs[1]["tag"]);

        // транзит (b): transport-in от a + outbound к c
        let mid = render_chain_node("c1", &nodes, 1, "reality", "", None, 0).unwrap();
        let m = serde_json::to_value(&mid).unwrap();
        assert_eq!(m["inbounds"][0]["tag"], "chain-c1-transport-in");
        assert_eq!(
            m["inbounds"][0]["tls"]["reality"]["private_key"],
            json!(s(&nodes[1].transit_priv_key))
        );
        let mid_out = m["outbounds"].as_array().unwrap().iter().find(|o| o["server"] == "3.3.3.3").unwrap();
        assert_eq!(mid_out["uuid"], "uuid-c");

        // выход (c): только transport-in + direct-out
        let exit = render_chain_node("c1", &nodes, 2, "reality", "", None, 0).unwrap();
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
        let cfg = render_chain_node("c1", &nodes, 0, "awg", "", None, 0).unwrap();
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
        let cfg_b = render_chain_node("c1", &nodes, 1, "awg", "", None, 0).unwrap();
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
        let err = render_chain_node("c1", &nodes, 1, "hysteria2", "", None, 0).unwrap_err();
        assert!(err.contains("frozen"));
        let err2 = render_chain_node("c1", &nodes, 0, "hysteria2", "", None, 0).unwrap_err();
        assert!(err2.contains("frozen"));
    }

    // ─── AWG-цепь: материал + kernel awg0.conf + клиентский .conf ────────────

    fn awg_user(id: &str, name: &str, pubk: &str, addr: &str) -> User {
        User {
            id: id.into(),
            name: name.into(),
            active: true,
            awg_public_key: Some(pubk.into()),
            awg_address: Some(addr.into()),
            chain_names: crate::model::List(vec!["c1".into()]),
            ..Default::default()
        }
    }

    fn awg_chain() -> Chain {
        Chain {
            name: "c1".into(),
            nodes: crate::model::List(vec![node("a", "1.1.1.1:22"), node("b", "2.2.2.2:22")]),
            strategy: crate::model::STRATEGY_FALLBACK.into(),
            transport: Some(crate::model::TRANSPORT_AWG.into()),
            user_protocol: Some(crate::model::USER_PROTOCOL_AWG.into()),
            user_entry_port: 51841,
            ..Default::default()
        }
    }

    #[test]
    fn awg_chain_material_idempotent_and_std() {
        let mut c = awg_chain();
        ensure_chain_material(&mut c);
        let entry_priv = s(&c.awg_entry_server_priv).to_string();
        let seed = s(&c.awg_seed).to_string();
        assert_eq!(entry_priv.len(), 44, "StdEncoding 32 байта");
        assert!(entry_priv.ends_with('='));
        assert_eq!(seed.len(), 16, "random_hex(8)");
        // AWG-транспорт: серверная пара у транзита (b), клиентская у a
        assert!(!s(&c.nodes[1].transit_awg_server_priv).is_empty());
        assert!(!s(&c.nodes[0].transit_awg_client_priv).is_empty());
        assert_eq!(s(&c.nodes[0].transit_awg_address), "10.9.0.2/32");
        assert_eq!(c.nodes[0].transit_awg_client_port, 51821);
        // Rule 5: повторный ensure ничего не меняет
        ensure_chain_material(&mut c);
        assert_eq!(s(&c.awg_entry_server_priv), entry_priv);
        assert_eq!(s(&c.awg_seed), seed);
    }

    #[test]
    fn awg_chain_entry_conf_multi_peer() {
        let mut c = awg_chain();
        ensure_chain_material(&mut c);
        let u1 = awg_user("u1", "alice", "PUB1_AAAA=", "10.8.0.2/32");
        let users = vec![&u1];
        let f = chain_entry_awg_conf(&c, &c.nodes[0], &users).unwrap();
        assert_eq!(f.path, "/etc/amnezia/amneziawg/awg0.conf");
        assert_eq!(f.service, "awg-quick@awg0");
        // multi-peer: юзер с AWG-кредами; серверная пара цепи; entry-порт
        assert!(f.content.contains("[Peer]"));
        assert!(f.content.contains("PublicKey = PUB1_AAAA="));
        assert!(f.content.contains("AllowedIPs = 10.8.0.2/32"));
        assert!(f.content.contains(&format!("PrivateKey = {}", s(&c.awg_entry_server_priv))));
        assert!(f.content.contains("ListenPort = 51841"));
        // закон п.8: обфускация детерминирована сидом (Jc присутствует);
        // сервер — responder: CPS I1 не пишутся
        assert!(f.content.contains("Jc = "));
        assert!(!f.content.contains("I1 = "));
        assert!(f.content.contains("sing-box-tun"), "FORWARD-правила TUN-overlay");
        // юзер без AWG-кредов не попадает в пиры
        let empty = awg_user("u2", "bob", "", "");
        let users2 = vec![&empty];
        let f2 = chain_entry_awg_conf(&c, &c.nodes[0], &users2).unwrap();
        assert!(!f2.content.contains("[Peer]"), "пиров нет");
    }

    #[test]
    fn awg_chain_client_conf_matches_server_material() {
        let mut c = awg_chain();
        ensure_chain_material(&mut c);
        let u = awg_user("u1", "alice", "PUB1_AAAA=", "10.8.0.2/32");
        let mut u = u;
        u.awg_private_key = Some("PRIV_AAAA=".into());
        u.awg_preshared_key = Some("PSK_AAAA=".into());
        let conf = chain_awg_client_conf(&c, &u).unwrap();
        assert!(conf.contains("Endpoint = 1.1.1.1:51841"));
        assert!(conf.contains("PrivateKey = PRIV_AAAA="));
        assert!(conf.contains(&format!("PublicKey = {}", s(&c.awg_entry_server_pub))));
        assert!(conf.contains("Address = 10.8.0.2/32"));
        assert!(conf.contains("PresharedKey = PSK_AAAA="));
        // сервер и клиент рендерят ОДИНАКОВЫЕ Jc/S/H из одного сида (закон п.8)
        let srv = chain_entry_awg_conf(&c, &c.nodes[0], &[&u]).unwrap();
        let amn = |t: &str| -> Vec<String> {
            let mut out = Vec::new();
            for line in t.lines() {
                let k = line.split(" = ").next().unwrap_or("");
                if matches!(k, "Jc" | "Jmin" | "Jmax" | "S1" | "S2" | "S3" | "S4" | "H1" | "H2" | "H3" | "H4") {
                    out.push(line.to_string());
                }
            }
            out
        };
        assert!(!amn(&srv.content).is_empty());
        assert_eq!(amn(&srv.content), amn(&conf), "сервер=клиент bit-одинаково");
        // клиент (инициатор) — с CPS I1-I5
        assert!(conf.contains("I1 = "));
        // не-AWG цепь громко отказывается
        let mut v = awg_chain();
        v.user_protocol = Some(crate::model::USER_PROTOCOL_VLESS_REALITY.into());
        assert!(chain_awg_client_conf(&v, &u).is_err());
    }

    #[test]
    fn merge_chain_dedupes_and_takes_chain_route() {
        let mut base = crate::singbox::SingboxConfig {
            inbounds: vec![json!({"tag": "mieres", "type": "vless"})],
            outbounds: vec![json!({"tag": "direct-out", "type": "direct"})],
            ..Default::default()
        };
        let nodes = vec![node("a", "1.1.1.1:22"), node("b", "2.2.2.2:22")];
        // транзит-выход (b): endpoint-in + direct-out, final direct-out
        let chain_cfg = render_chain_node("c1", &nodes, 1, "awg", "", None, 0).unwrap();
        merge_chain_into_base(&mut base, chain_cfg);
        assert_eq!(base.inbounds.len(), 1, "standalone-инбаунд остался");
        assert_eq!(base.endpoints.len(), 1, "awg-transport endpoint добавлен");
        let dups = base
            .outbounds
            .iter()
            .filter(|o| o["tag"] == "direct-out")
            .count();
        assert_eq!(dups, 1, "direct-out без дубля");
        assert_eq!(
            base.route.as_ref().unwrap().final_.as_deref(),
            Some("direct-out"),
            "route-финал от цепи"
        );
    }

    // ─── Exit-балансер: материал + kernel confs + топология ──────────────────

    #[test]
    fn exit_balancer_material() {
        let mut c = awg_chain();
        c.nodes[1].role = Some(crate::model::NODE_ROLE_EXIT.into());
        ensure_chain_material(&mut c).unwrap();
        let bal = &c.nodes[0];
        assert_eq!(bal.exit_targets.0[0], "b", "таргеты выведены из ролей");
        assert_eq!(s(&bal.exit_awg_links[0].interface_name), "awg-exit-n1");
        assert_eq!(s(&bal.exit_awg_links[0].address), "10.10.0.2/32");
        assert_eq!(bal.exit_awg_links[0].client_port, 51901);
        let ex = &c.nodes[1];
        assert!(s(&ex.exit_awg_server_priv).ends_with('='), "StdEncoding");
        assert_eq!(ex.exit_awg_listen_port, 52000);
        assert!(s(&ex.transit_awg_server_priv).is_empty(), "exit вне линейного AWG-транспорта");
        // Rule 5: повторный ensure ничего не меняет
        let link_priv = s(&c.nodes[0].exit_awg_links[0].client_priv).to_string();
        ensure_chain_material(&mut c).unwrap();
        assert_eq!(s(&c.nodes[0].exit_awg_links[0].client_priv), link_priv);
        // entry не может быть exit (громкий отказ)
        let mut c2 = awg_chain();
        c2.nodes[0].role = Some(crate::model::NODE_ROLE_EXIT.into());
        assert!(ensure_chain_material(&mut c2).is_err());
    }

    #[test]
    fn exit_balancer_kernel_confs() {
        let mut c = awg_chain();
        c.nodes[1].role = Some(crate::model::NODE_ROLE_EXIT.into());
        ensure_chain_material(&mut c).unwrap();
        let u = awg_user("u1", "alice", "PUB1_AAAA=", "10.8.0.2/32");
        let users = vec![&u];
        // балансер: awg0 юзеров + клиентский awg-exit-n1
        let f = chain_node_awg_confs(&c, 0, &users).unwrap();
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].path, "/etc/amnezia/amneziawg/awg0.conf");
        assert!(f[0].content.contains("PublicKey = PUB1_AAAA="));
        assert_eq!(f[1].path, "/etc/amnezia/amneziawg/awg-exit-n1.conf");
        assert!(f[1].content.contains("Endpoint = 2.2.2.2:52000"));
        assert!(f[1].content.contains("Table = off"), "exit-клиент без таблицы (lockout)");
        // exit-нода: серверная сторона линка
        let fe = chain_node_awg_confs(&c, 1, &users).unwrap();
        assert_eq!(fe.len(), 1);
        assert!(fe[0].content.contains("Address = 10.11.0.1/24"));
        assert!(fe[0].content.contains("ListenPort = 52000"));
        assert!(fe[0].content.contains(&format!(
            "PublicKey = {}",
            s(&c.nodes[0].exit_awg_links[0].client_pub)
        )));
        assert!(fe[0].content.contains("AllowedIPs = 10.10.0.2/32"));
        // MASQUERADE обеих подсетей (юзерская + линк балансера)
        assert!(fe[0].content.contains("-s 10.8.0.0/24"));
        assert!(fe[0].content.contains("-s 10.10.0.0/24"));
        // responder: без CPS I1
        assert!(!fe[0].content.contains("I1 = "));
    }

    #[tokio::test]
    async fn exit_balancer_topology() {
        let mut c = awg_chain();
        c.nodes[1].role = Some(crate::model::NODE_ROLE_EXIT.into());
        ensure_chain_material(&mut c).unwrap();
        let mut a = node("a", "1.1.1.1:22");
        let mut b = node("b", "2.2.2.2:22");
        b.role = Some(crate::model::NODE_ROLE_EXIT.into());
        a.exit_targets = c.nodes[0].exit_targets.clone();
        a.exit_awg_links = c.nodes[0].exit_awg_links.clone();
        let nodes = vec![a, b];
        // балансер: TUN включает awg0 + awg-exit-n1, без линейного аутбаунда
        let cfg = render_chain_node("c1", &nodes, 0, "awg", "awg", None, 0).unwrap();
        let j = serde_json::to_value(&cfg).unwrap();
        let tun = &j["inbounds"][0];
        assert_eq!(tun["type"], "tun");
        let inc = tun["include_interface"].as_array().unwrap();
        assert!(inc.contains(&json!("awg0")));
        assert!(inc.contains(&json!("awg-exit-n1")), "ответы exit-линка в TUN (live-verified)");
        // единственный exit: tun-in → direct-awg-exit-n1 (bind_interface)
        let rule = j["route"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["inbound"] == json!(["tun-in"]))
            .unwrap();
        assert_eq!(rule["outbound"], "direct-awg-exit-n1");
        let obs = j["outbounds"].as_array().unwrap();
        let d = obs.iter().find(|o| o["tag"] == "direct-awg-exit-n1").unwrap();
        assert_eq!(d["bind_interface"], "awg-exit-n1");
        assert!(!obs.iter().any(|o| o["server"] == "2.2.2.2"), "линейного аутбаунда к exit нет");
        // exit-нода: без transport-in и без endpoint-ов
        let exit_cfg = render_chain_node("c1", &nodes, 1, "awg", "awg", None, 0).unwrap();
        let x = serde_json::to_value(&exit_cfg).unwrap();
        assert_eq!(x["inbounds"].as_array().unwrap().len(), 0);
        assert!(x["endpoints"].as_array().map(|a| a.is_empty()).unwrap_or(true), "endpoints пусты/отсутствуют");
        assert_eq!(x["route"]["final"], "direct-out");
    }

    #[tokio::test]
    async fn awg_chain_entry_renders_tun_overlay() {
        let nodes = vec![node("a", "1.1.1.1:22"), node("b", "2.2.2.2:22")];
        // entry AWG-цепи: БЕЗ vless-инбаунда, TUN-overlay + route на транспорт
        let cfg = render_chain_node("c1", &nodes, 0, "awg", "awg", None, 0).unwrap();
        let j = serde_json::to_value(&cfg).unwrap();
        let inb = j["inbounds"].as_array().unwrap();
        assert_eq!(inb.len(), 1, "только TUN");
        assert_eq!(inb[0]["type"], "tun");
        assert_eq!(inb[0]["include_interface"][0], "awg0");
        // final = awg-аутбаунд к следующей ноде (см. awg_transport_endpoints)
        assert!(j["route"]["final"].as_str().unwrap().contains("-awg-b"));
        // юзер-протокол vless — прежнее поведение (vless-инбаунд, без TUN)
        let vless = render_chain_node("c1", &nodes, 0, "reality", "vless-reality", Some(&[]), 0).unwrap();
        let v = serde_json::to_value(&vless).unwrap();
        assert_eq!(v["inbounds"][0]["tag"], "chain-c1-entry");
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
        // AWG user-entry + AWG transport — реализованы (раньше были "отдельный срез")
        assert!(validate_chain_create("c2", "awg", "vless-reality", &existing, 2).is_ok());
        assert!(validate_chain_create("c2", "reality", "awg", &existing, 2).is_ok());
        assert!(validate_chain_create("c2", "awg", "awg", &existing, 2).is_ok());
        assert!(validate_chain_create("c2", "xhttp", "vless-reality", &existing, 2).is_ok());
        assert!(
            validate_chain_create("c2", "reality", "vless-reality", &existing, 1).is_ok(),
            "1 нода валидна (entry-only)"
        );
    }
}

// ─── LIVE-тест на реальной ноде (#[ignore]; env ANGRY_LIVE_ADDR/USER/KEY,
// ANGRY_LIVE_STORE — путь к стору). Запуск:
//   cargo test chains::live -- --ignored --nocapture
#[cfg(test)]
mod live {
    use super::*;
    use crate::model::StoreFile;
    use crate::ssh::{resolve_credential, Prober, SshClient, StoreGate};
    use std::sync::{Arc, Mutex};

    async fn connect_live() -> (SshClient, StoreFile) {
        let addr = std::env::var("ANGRY_LIVE_ADDR").expect("ANGRY_LIVE_ADDR");
        let user = std::env::var("ANGRY_LIVE_USER").unwrap_or_else(|_| "root".into());
        let key = std::env::var("ANGRY_LIVE_KEY").expect("ANGRY_LIVE_KEY");
        let store_path = std::env::var("ANGRY_LIVE_STORE").expect("ANGRY_LIVE_STORE");
        let (sf, _) = crate::store::read_store_typed(std::path::Path::new(&store_path)).unwrap();
        let keys = sf
            .settings
            .as_ref()
            .map(|st| st.ssh_keys.clone())
            .unwrap_or_default();
        let cred = resolve_credential(&key, &keys).unwrap();
        let client = SshClient::connect(
            &addr,
            &user,
            &cred,
            Box::new(StoreGate {
                store: Arc::new(Mutex::new(sf.clone())),
            }),
        )
        .await
        .unwrap();
        (client, sf)
    }

    /// Живой прогон AWG-цепи: entry awg0 (multi-peer юзеры) + merged-конфиг
    /// (standalone-инбаунды ноды переживают деплой) → restore standalone-
    /// материала (apply-merged эквивалент). Стор НЕ пишется — цепь на клоне.
    #[tokio::test]
    #[ignore]
    async fn live_awg_chain_e2e() {
        if std::env::var("ANGRY_LIVE_ADDR").is_err() {
            eprintln!("SKIP: ANGRY_LIVE_ADDR не задан");
            return;
        }
        let (mut client, sf) = connect_live().await;
        let node = sf
            .node_infos
            .iter()
            .find(|n| n.host.addr.split(':').next() == Some(std::env::var("ANGRY_LIVE_ADDR").unwrap().as_str()))
            .expect("live-нода в сторе")
            .clone();
        let users_all = sf.users.0.clone();

        // 1. AWG-цепь на клоне (порт entry — открытый 51841)
        let mut chain = Chain {
            name: "awg-live".into(),
            nodes: crate::model::List(vec![ChainNode {
                id: node.host.id.clone(),
                addr: node.host.addr.clone(),
                user: node.host.user.clone(),
                key_path: node.host.key_path.clone(),
                ..Default::default()
            }]),
            strategy: STRATEGY_FALLBACK.into(),
            transport: Some(crate::model::TRANSPORT_AWG.into()),
            user_protocol: Some(crate::model::USER_PROTOCOL_AWG.into()),
            user_entry_port: 51841,
            ..Default::default()
        };
        ensure_chain_material(&mut chain);
        assert!(s(&chain.awg_entry_server_priv).ends_with('='), "StdEncoding");

        // 2. юзер цепи с AWG-кредами (дозаполнение на клоне — Rule 5)
        let mut u = users_all
            .iter()
            .find(|x| x.name == "awg-tester")
            .expect("юзер awg-tester")
            .clone();
        if !u.protocols.iter().any(|p| p == "awg") {
            u.protocols.0.push("awg".into());
        }
        crate::usersvc::ensure_user_creds(&mut u);
        crate::usersvc::ensure_user_awg_address(&mut u, &[], "");
        let awg_users = vec![&u];
        println!("юзер цепи: {} (awg {})", u.name, s(&u.awg_address));

        // 3. merged + kernel conf (коллизия awg0 → громкое предупреждение)
        let (merged, awg_files, warns) =
            prepare_chain_node_deploy(&chain, 0, "awg", &awg_users, &users_all, Some(node.clone()))
                .unwrap();
        for w in &warns {
            println!("warn: {w}");
        }
        assert_eq!(awg_files.len(), 1, "AWG-entry → один kernel conf");
        let content = serde_json::to_string_pretty(&merged).unwrap();

        // 4. push обеих прослоек (backup → upload → check → restart → probe)
        let msg = crate::applier::push_config_with_awg(&mut client, &content, &awg_files, false)
            .await
            .unwrap();
        println!("push: {msg}");

        // 5. верификация на ноде
        let d = std::time::Duration::from_secs(30);
        let (st, _, _) = client.probe("systemctl is-active awg-quick@awg0", d).await.unwrap();
        assert_eq!(st.trim(), "active", "awg-quick@awg0 активен");
        let (peers, _, _) = client
            .probe("grep -c '\\[Peer\\]' /etc/amnezia/amneziawg/awg0.conf", d)
            .await
            .unwrap();
        assert!(peers.trim().parse::<i32>().unwrap() >= 1, "multi-peer awg0");
        let (sb, _, _) = client.probe("systemctl is-active sing-box", d).await.unwrap();
        assert_eq!(sb.trim(), "active", "sing-box активен");
        let (mieres, _, _) = client
            .probe("grep -c 20101 /etc/sing-box/config.json", d)
            .await
            .unwrap();
        assert!(mieres.trim().parse::<i32>().unwrap() >= 1, "standalone-инбаунд (mieru 20101) пережил деплой цепи");
        let (tun, _, _) = client
            .probe("grep -c sing-box-tun /etc/sing-box/config.json", d)
            .await
            .unwrap();
        assert!(tun.trim().parse::<i32>().unwrap() >= 1, "TUN-overlay в merged-конфиге");
        // 6. клиентский .conf цепи (сервер=клиент, один сид)
        let cconf = chain_awg_client_conf(&chain, &u).unwrap();
        println!("── клиентский .conf цепи ──\n{cconf}");

        // 7. restore: apply-merged эквивалент (standalone AWG-материал из стора)
        restore_standalone(&mut client, &node).await;
        client.close().await;
    }

    /// Restore standalone-материала ноды (apply-merged эквивалент): merged
    /// конфиг из стора + awg0.conf из AWG-инбаунда стора.
    async fn restore_standalone(client: &mut SshClient, node: &crate::model::NodeInfo) {
        let (sf, _) = crate::store::read_store_typed(std::path::Path::new(
            &std::env::var("ANGRY_LIVE_STORE").expect("ANGRY_LIVE_STORE"),
        ))
        .unwrap();
        let users_all = sf.users.0.clone();
        let mut ib = node
            .inbounds
            .iter()
            .find(|ib| ib.protocol == "awg")
            .expect("AWG-инбаунд в сторе")
            .clone();
        crate::awg::ensure_inbound_awg_material(&mut ib).unwrap();
        let node_ip = node.host.addr.split(':').next().unwrap_or(&node.host.addr);
        let awg_peers: Vec<&crate::model::User> = users_all
            .iter()
            .filter(|x| x.protocols.iter().any(|p| p == "awg"))
            .collect();
        let standalone = crate::awg::inbound_server_conf(
            &ib,
            node_ip,
            &awg_peers,
            "awg0",
            crate::singbox::TUN_INTERFACE_NAME,
        )
        .unwrap();
        let restore = vec![crate::applier::AwgConfFile {
            path: format!("{}/awg0.conf", crate::applier::AWG_CONF_DIR),
            service: "awg-quick@awg0".into(),
            content: standalone,
        }];
        let base = crate::singbox::generate_merged_node(
            node,
            &users_all,
            &[],
            &crate::singbox::RoutingPlan::default(),
            "",
        )
        .unwrap();
        let rc = serde_json::to_string_pretty(&base).unwrap();
        let msg = crate::applier::push_config_with_awg(client, &rc, &restore, false)
            .await
            .unwrap();
        println!("restore: {msg}");
    }

    /// AWG3 userspace fallback живьём: v3 инбаунд → sing-box `type:"awg"`
    /// endpoint (51844), kernel awg0 (51841) остаётся живым; restore.
    #[tokio::test]
    #[ignore]
    async fn live_awg3_userspace_e2e() {
        if std::env::var("ANGRY_LIVE_ADDR").is_err() {
            eprintln!("SKIP: ANGRY_LIVE_ADDR не задан");
            return;
        }
        let (mut client, sf) = connect_live().await;
        let node = sf
            .node_infos
            .iter()
            .find(|n| n.host.addr.split(':').next() == Some(std::env::var("ANGRY_LIVE_ADDR").unwrap().as_str()))
            .expect("live-нода в сторе")
            .clone();
        let users_all = sf.users.0.clone();

        // 1. v3 standalone inbound (материал ensured на клоне)
        let mut ib3 =
            crate::web::build_standalone_inbound("awg", 51844, "", "3", "bedrock").unwrap();
        crate::awg::ensure_inbound_awg_material(&mut ib3).unwrap();
        // юзер с AWG-кредами → пир endpoint'а
        let mut u = users_all
            .iter()
            .find(|x| x.name == "awg-tester")
            .expect("юзер awg-tester")
            .clone();
        crate::usersvc::ensure_user_creds(&mut u);
        crate::usersvc::ensure_user_awg_address(&mut u, &[], "");

        // 2. merged конфиг: v3 endpoint + kernel awg0 (TUN) + mieru
        let mut node2 = node.clone();
        node2.inbounds.0.push(ib3.clone());
        let cfg = crate::singbox::generate_merged_node(
            &node2,
            &users_all,
            &[],
            &crate::singbox::RoutingPlan::default(),
            "",
        )
        .unwrap();
        assert_eq!(cfg.endpoints.len(), 1, "v3 → userspace endpoint");
        let content = serde_json::to_string_pretty(&cfg).unwrap();
        assert!(content.contains("header_protection_key"), "AWG3 HPK на endpoint");

        // 3. push: sing-box конфиг + kernel awg0 из стора (перезакатывается)
        let node_ip = node.host.addr.split(':').next().unwrap_or(&node.host.addr);
        let mut ib0 = node
            .inbounds
            .iter()
            .find(|ib| ib.protocol == "awg")
            .expect("kernel AWG-инбаунд в сторе")
            .clone();
        crate::awg::ensure_inbound_awg_material(&mut ib0).unwrap();
        let awg_peers: Vec<&crate::model::User> = users_all
            .iter()
            .filter(|x| x.protocols.iter().any(|p| p == "awg"))
            .collect();
        let awg0 = crate::awg::inbound_server_conf(
            &ib0,
            node_ip,
            &awg_peers,
            "awg0",
            crate::singbox::TUN_INTERFACE_NAME,
        )
        .unwrap();
        let files = vec![crate::applier::AwgConfFile {
            path: format!("{}/awg0.conf", crate::applier::AWG_CONF_DIR),
            service: "awg-quick@awg0".into(),
            content: awg0,
        }];
        let msg = crate::applier::push_config_with_awg(&mut client, &content, &files, false)
            .await
            .unwrap();
        println!("push v3: {msg}");

        // 4. верификация: sing-box активен, userspace endpoint слушает 51844,
        //    kernel awg0 на месте
        let d = std::time::Duration::from_secs(30);
        let (sb, _, _) = client.probe("systemctl is-active sing-box", d).await.unwrap();
        assert_eq!(sb.trim(), "active", "sing-box принял userspace endpoint");
        let (port, _, _) = client
            .probe("ss -ulnp 2>/dev/null | grep -c 51844", d)
            .await
            .unwrap();
        assert!(port.trim().parse::<i32>().unwrap() >= 1, "v3 endpoint слушает UDP 51844");
        let (awg0up, _, _) = client
            .probe("systemctl is-active awg-quick@awg0", d)
            .await
            .unwrap();
        assert_eq!(awg0up.trim(), "active", "kernel awg0 не пострадал");
        println!("v3 userspace endpoint живой (UDP 51844), kernel awg0 не тронут");

        // 5. restore: merged без v3 + kernel awg0
        restore_standalone(&mut client, &node).await;
        client.close().await;
    }

    /// MTProxy node-level живьём: инбаунд из стора + назначенный юзер →
    /// sing-box принимает mtproxy inbound, TCP-порт слушает; restore.
    #[tokio::test]
    #[ignore]
    async fn live_mtproxy_node_e2e() {
        if std::env::var("ANGRY_LIVE_ADDR").is_err() {
            eprintln!("SKIP: ANGRY_LIVE_ADDR не задан");
            return;
        }
        let (mut client, sf) = connect_live().await;
        let node = sf
            .node_infos
            .iter()
            .find(|n| n.host.addr.split(':').next() == Some(std::env::var("ANGRY_LIVE_ADDR").unwrap().as_str()))
            .expect("live-нода в сторе")
            .clone();
        let mut users_all = sf.users.0.clone();

        // 1. mtproxy инбаунд ноды (443 занят caddy → 8443)
        let ibm = crate::web::build_standalone_inbound("mtproxy", 8443, "", "2", "bedrock").unwrap();
        let mut node2 = node.clone();
        node2.inbounds.0.push(ibm);
        // 2. юзер → MTProxy-клиент ноды (секрет ensured на клоне, Rule 5)
        let mut u = users_all
            .iter()
            .find(|x| x.name == "awg-tester")
            .expect("юзер awg-tester")
            .clone();
        if !u.mtproxy_nodes.iter().any(|x| x == &node.host.id) {
            u.mtproxy_nodes.0.push(node.host.id.clone());
        }
        if !u.protocols.iter().any(|p| p == "mtproxy") {
            u.protocols.0.push("mtproxy".into());
        }
        crate::usersvc::ensure_user_creds(&mut u);
        assert_eq!(crate::model::s(&u.mtproxy_secret).len(), 32, "FakeTLS secret 32 hex");
        for x in users_all.iter_mut() {
            if x.id == u.id {
                *x = u.clone();
            }
        }
        // 3. merged: mtproxy inbound с юзерами из стора
        let mtp: Vec<(String, String, String)> = crate::usersvc::list_mtproxy_users_for_node(
            &(StoreFile { users: crate::model::List(users_all.clone()), ..sf.clone() }),
            &node.host.id,
        )
        .into_iter()
        .map(|x| {
            (
                x.name.clone(),
                crate::model::s(&x.mtproxy_secret).to_string(),
                crate::model::s(&x.mtproxy_domain).to_string(),
            )
        })
        .collect();
        assert_eq!(mtp.len(), 1, "юзер назначен на ноду");
        let cfg = crate::singbox::generate_merged_node(
            &node2,
            &users_all,
            &mtp,
            &crate::singbox::RoutingPlan::default(),
            "",
        )
        .unwrap();
        let content = serde_json::to_string_pretty(&cfg).unwrap();

        // 4. push (kernel awg0.conf уже на ноде — не трогаем)
        let msg = crate::applier::push_config(&mut client, &content, false).await.unwrap();
        println!("push mtproxy: {msg}");

        // 5. верификация: sing-box активен, TCP 8443 слушает
        let d = std::time::Duration::from_secs(30);
        let (sb, _, _) = client.probe("systemctl is-active sing-box", d).await.unwrap();
        assert_eq!(sb.trim(), "active", "sing-box принял mtproxy inbound");
        let (port, _, _) = client
            .probe("ss -tlnp 2>/dev/null | grep -c 8443", d)
            .await
            .unwrap();
        assert!(port.trim().parse::<i32>().unwrap() >= 1, "mtproxy слушает TCP 8443");
        let (awg0up, _, _) = client
            .probe("systemctl is-active awg-quick@awg0", d)
            .await
            .unwrap();
        assert_eq!(awg0up.trim(), "active", "kernel awg0 не пострадал");
        // tg://proxy-ссылка клиента
        let secret = crate::singbox::mtproxy_full_secret(
            crate::model::s(&u.mtproxy_secret),
            crate::model::s(&u.mtproxy_domain),
        );
        println!("tg://proxy?server={}&port=8443&secret={secret}", node.host.addr.split(':').next().unwrap_or(""));
        println!("MTProxy node-level живой (TCP 8443)");

        // 6. restore: merged без mtproxy + kernel awg0
        restore_standalone(&mut client, &node).await;
        client.close().await;
    }

    /// Exit-серверный conf живьём: kernel принимает awg0.conf exit-ноды
    /// (10.11.0.1/24, единственный peer-балансер, MASQUERADE обеих подсетей),
    /// после — restore standalone-материала.
    #[tokio::test]
    #[ignore]
    async fn live_awg_exit_server_conf() {
        if std::env::var("ANGRY_LIVE_ADDR").is_err() {
            eprintln!("SKIP: ANGRY_LIVE_ADDR не задан");
            return;
        }
        let (mut client, sf) = connect_live().await;
        let node = sf
            .node_infos
            .iter()
            .find(|n| n.host.addr.split(':').next() == Some(std::env::var("ANGRY_LIVE_ADDR").unwrap().as_str()))
            .expect("live-нода в сторе")
            .clone();

        // 1. цепь [entry(фиктивная, не деплоится), exit=n1] — материал ensured
        let mut chain = Chain {
            name: "awg-exit-live".into(),
            nodes: crate::model::List(vec![
                ChainNode {
                    id: "entry-fix".into(),
                    addr: "203.0.113.1:22".into(),
                    ..Default::default()
                },
                ChainNode {
                    id: node.host.id.clone(),
                    addr: node.host.addr.clone(),
                    role: Some(crate::model::NODE_ROLE_EXIT.into()),
                    ..Default::default()
                },
            ]),
            transport: Some(crate::model::TRANSPORT_AWG.into()),
            user_protocol: Some(crate::model::USER_PROTOCOL_AWG.into()),
            ..Default::default()
        };
        ensure_chain_material(&mut chain).unwrap();
        let confs = chain_node_awg_confs(&chain, 1, &[]).unwrap();
        assert_eq!(confs.len(), 1, "exit-нода → один awg0.conf");
        assert!(confs[0].content.contains("Address = 10.11.0.1/24"));
        assert!(confs[0].content.contains("-s 10.10.0.0/24"));

        // 2. push kernel conf (sing-box конфиг — текущий, без изменений)
        let cur = client.download_file("/etc/sing-box/config.json").await.unwrap();
        let cur = String::from_utf8(cur).unwrap();
        let msg = crate::applier::push_config_with_awg(&mut client, &cur, &confs, false)
            .await
            .unwrap();
        println!("push exit-conf: {msg}");

        // 3. верификация: awg0 = 10.11.0.1/24, peer есть, MASQUERADE живой
        let d = std::time::Duration::from_secs(30);
        let (st, _, _) = client.probe("systemctl is-active awg-quick@awg0", d).await.unwrap();
        assert_eq!(st.trim(), "active");
        let (ip, _, _) = client
            .probe("ip -4 -o addr show awg0 2>/dev/null | grep -c 10.11.0.1", d)
            .await
            .unwrap();
        assert!(ip.trim().parse::<i32>().unwrap() >= 1, "awg0 несёт 10.11.0.1/24");
        let (masq, _, _) = client
            .probe("iptables -t nat -S POSTROUTING 2>/dev/null | grep -c '10.10.0.0/24'", d)
            .await
            .unwrap();
        assert!(masq.trim().parse::<i32>().unwrap() >= 1, "MASQUERADE линка балансера живой");
        let (masq2, _, _) = client
            .probe("iptables -t nat -S POSTROUTING 2>/dev/null | grep -c '10.8.0.0/24'", d)
            .await
            .unwrap();
        assert!(masq2.trim().parse::<i32>().unwrap() >= 1, "MASQUERADE юзерской подсети живой");

        // 4. restore standalone-материала
        restore_standalone(&mut client, &node).await;
        client.close().await;
    }
}

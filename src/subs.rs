//! subs.rs — шаг 9 roadmap v2: подписки per-user (порт web/subscription.go +
//! sub_clash.go + sub_singbox.go + subpush.go).
//!
//! Один источник ссылок — collect_user_links (Go: collectUserLinks shared
//! handleSubscription/UserConfig/QR). Форматы: raw (список ссылок), base64
//! (v2ray-конвенция), clash/mihomo (AWG wireguard + vless-reality; naive/
//! mieru/TrustTunnel Clash не несёт — как в Go), singbox (SFA/SFI клиентский
//! конфиг: awg:// → type:"awg" endpoint, vless:// → reality outbound,
//! >1 прокси → urltest), vpn (awg://), html (человекочитаемая страница).
//!
//! Метаданные для клиентских приложений: Profile-Title + Subscription-Userinfo
//! (upload/download/total/expire — конвенция 3x-ui).
//!
//! Доступ клиента: протокольные креды + ForUsers инбаунда. Пустой список =
//! 404 (клиент считает подписку пустой/истёкшей), как в Go.
//! shortcut: chains пока не участвуют (chain_links — когда портируются
//! цепи); хостинг — ноды с caddy (CLI subs push) или сама панель (/sub/).

// push_node_subscriptions дергается CLI/UI (шаги 9-10); контекстные поля
// UserLink читаются формат-рендерами.
#![allow(dead_code)]

use crate::model::{s, StoreFile, User};
use base64::engine::general_purpose::STANDARD as B64_STD;
use base64::Engine;

// ─── Сбор ссылок (Go: collectUserLinks) ──────────────────────────────────────

/// Одна клиентская ссылка с контекстом (для страницы и для форматов).
#[derive(Debug, Clone)]
pub struct UserLink {
    pub node_id: String,
    pub tag: String,
    pub proto: String,
    pub port: i32,
    pub uri: String,
    /// amnezia-материал инбаунда (h/i/awg3 поля) для clash/singbox форматов.
    pub amnezia: Option<serde_json::Value>,
}

fn inbound_amnezia_json(ib: &crate::model::NodeInbound) -> Option<serde_json::Value> {
    let pairs = [
        ("jc", None::<i32>),
        ("s1", None),
        ("s2", None),
        ("s3", None),
        ("s4", None),
    ];
    let _ = pairs;
    let mut map = serde_json::Map::new();
    for (k, v) in [
        ("h1", &ib.awg_h1),
        ("h2", &ib.awg_h2),
        ("h3", &ib.awg_h3),
        ("h4", &ib.awg_h4),
        ("i1", &ib.awg_cps_i1),
        ("i2", &ib.awg_cps_i2),
        ("i3", &ib.awg_cps_i3),
        ("i4", &ib.awg_cps_i4),
        ("i5", &ib.awg_cps_i5),
        ("header_protection_key", &ib.awg3_header_protection_key),
    ] {
        if let Some(v) = v {
            if !v.is_empty() {
                map.insert(k.to_string(), serde_json::Value::String(v.clone()));
            }
        }
    }
    if ib.awg3_mode {
        map.insert("awg3_mode".into(), serde_json::Value::Bool(true));
        if let Some(v) = &ib.awg3_content_padding_addition {
            if !v.is_empty() {
                map.insert("content_padding_addition".into(), serde_json::Value::String(v.clone()));
            }
        }
        if let Some(v) = &ib.awg3_rekey_after_time {
            if !v.is_empty() {
                map.insert("rekey_after_time".into(), serde_json::Value::String(v.clone()));
            }
        }
    }
    if map.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(map))
    }
}

/// Все ссылки юзера по всему флоту. Чистое чтение — без записей в стор.
pub fn collect_user_links(sf: &StoreFile, u: &User) -> Vec<UserLink> {
    let mut out = Vec::new();
    for node in sf.node_infos.iter() {
        for ib in node.inbounds.iter() {
            // chain-материализованные инбаунды пропускаются (их обслужат
            // chain-links при портировании цепей)
            if s(&ib.source).starts_with("chain:") {
                continue;
            }
            // ForUsers-фильтр инбаунда
            if !ib.for_users.0.is_empty() && !ib.for_users.iter().any(|x| *x == u.id) {
                continue;
            }
            let ip = node.host.addr.split(':').next().unwrap_or(&node.host.addr);
            let tag = crate::singbox::inbound_tag(ib, 0);
            let uri = match ib.protocol.as_str() {
                "vless-reality" => {
                    if s(&u.vless_uuid).is_empty() {
                        continue;
                    }
                    crate::singbox::build_client_uri(crate::singbox::ClientUriParams {
                        proto: "vless-reality",
                        ip,
                        port: ib.port,
                        uuid: s(&u.vless_uuid),
                        pub_key: s(&ib.server_pub_key),
                        short_id: s(&ib.short_id),
                        name: &format!("{}-{}", u.name, ib.protocol),
                        user: Some(u),
                        sni: "",
                    })
                }
                "naive" | "mieru" | "trusttunnel" => {
                    crate::singbox::build_client_uri(crate::singbox::ClientUriParams {
                        proto: ib.protocol.as_str(),
                        ip,
                        port: ib.port,
                        uuid: s(&u.vless_uuid),
                        pub_key: "",
                        short_id: "",
                        name: &format!("{}-{}", u.name, ib.protocol),
                        user: Some(u),
                        sni: "",
                    })
                }
                "awg" => {
                    // standalone AWG: только юзерам, явно назначенным инбаундом
                    // (пиры живут в awg0.conf; link — awg:// с публичником)
                    if s(&u.awg_public_key).is_empty() {
                        continue;
                    }
                    crate::singbox::build_client_uri(crate::singbox::ClientUriParams {
                        proto: "awg",
                        ip,
                        port: ib.port,
                        uuid: "",
                        pub_key: s(&ib.server_pub_key),
                        short_id: "",
                        name: &format!("{}-awg", u.name),
                        user: Some(u),
                        sni: "",
                    })
                }
                _ => continue,
            };
            out.push(UserLink {
                node_id: node.host.id.clone(),
                tag,
                proto: ib.protocol.clone(),
                port: ib.port,
                uri,
                amnezia: inbound_amnezia_json(ib),
            });
        }
    }

    // MTProxy: по узлам из u.MTProxyNodes (Go: tg://proxy + полный секрет)
    if !s(&u.mtproxy_secret).is_empty() && !u.mtproxy_nodes.0.is_empty() {
        let domain = match &u.mtproxy_domain {
            Some(d) if !d.is_empty() => d.clone(),
            _ => "disk.yandex.ru".into(),
        };
        let full = crate::singbox::mtproxy_full_secret(s(&u.mtproxy_secret), &domain);
        for node_id in &u.mtproxy_nodes.0 {
            if let Some(node) = sf.node_infos.iter().find(|n| n.host.id == *node_id) {
                let ip = node.host.addr.split(':').next().unwrap_or(&node.host.addr).to_string();
                let port = node
                    .inbounds
                    .iter()
                    .find(|ib| ib.protocol == "mtproxy" && ib.port > 0)
                    .map(|ib| ib.port)
                    .unwrap_or(443);
                out.push(UserLink {
                    node_id: node_id.clone(),
                    tag: "mtproxy".into(),
                    proto: "mtproxy".into(),
                    port,
                    uri: format!("tg://proxy?server={ip}&port={port}&secret={full}"),
                    amnezia: None,
                });
            }
        }
    }
    out
}

// ─── Заголовки метаданных (Go: setSubInfoHeaders) ────────────────────────────

/// \r \n \0 вырезаются — заголовок не должен разорвать HTTP-ответ.
pub fn header_safe(s: &str) -> String {
    s.chars().filter(|r| !matches!(r, '\r' | '\n' | '\0')).collect()
}

/// (имя, значение) для клиентских приложений.
pub fn sub_info_headers(u: &User) -> Vec<(String, String)> {
    let up = u.awg_tx_bytes;
    let mut down = u.awg_rx_bytes;
    if u.used_traffic > 0 && up + down == 0 {
        // статистика P0b-поллера без AWG-сплита — в download
        down = u.used_traffic;
    }
    let expire = match s(&u.expires_at) {
        "" => 0,
        ts if ts.starts_with("0001-01-01") => 0,
        ts => time::OffsetDateTime::parse(ts, &time::format_description::well_known::Rfc3339)
            .map(|t| t.unix_timestamp())
            .unwrap_or(0),
    };
    vec![
        ("Profile-Title".into(), header_safe(&u.name)),
        (
            "Subscription-Userinfo".into(),
            format!("upload={up}; download={down}; total={}; expire={expire}", u.data_limit),
        ),
        ("Cache-Control".into(), "private, no-store".into()),
    ]
}

// ─── Выбор формата (Go: defaultSubFormatByUA / wantsHTMLSub) ─────────────────

/// base64 для v2ray-семейства, raw для остального (curl/руки оператора).
pub fn default_sub_format_by_ua(ua: &str) -> &'static str {
    let ua = ua.to_lowercase();
    for k in ["v2rayng", "nekoray", "nekobox", "shadowrocket", "sing-box"] {
        if ua.contains(k) {
            return "base64";
        }
    }
    "raw"
}

pub fn wants_html_sub(accept: &str, ua: &str) -> bool {
    let accept = accept.to_lowercase();
    if !accept.contains("text/html") {
        return false;
    }
    let ua = ua.to_lowercase();
    for k in ["v2rayng", "nekoray", "nekobox", "shadowrocket", "sing-box", "clash", "hiddify"] {
        if ua.contains(k) {
            return false;
        }
    }
    ua.contains("mozilla")
}

// ─── Форматы ─────────────────────────────────────────────────────────────────

/// Все тела подписки одним вызовом (пуш на ноды + /sub endpoint).
pub struct SubBlobs {
    pub raw: String,
    pub b64: String,
    pub vpn: String,
    pub clash: String,
    pub singbox: String,
    pub html: String,
}

pub fn render_blobs(u: &User, links: &[UserLink]) -> SubBlobs {
    let raw_links: Vec<&str> = links.iter().map(|l| l.uri.as_str()).collect();
    let raw = raw_links.join("\n");
    let b64 = B64_STD.encode(raw.as_bytes());
    let vpn: Vec<&str> = raw_links.iter().map(|s| *s).filter(|l| l.starts_with("awg://")).collect();
    let name = yaml_safe(&u.name);
    SubBlobs {
        raw: raw.clone(),
        b64,
        vpn: vpn.join("\n"),
        clash: build_clash_yaml(&name, links, u),
        singbox: build_user_singbox_json(&name, u, links).unwrap_or_default(),
        html: render_html_page(&u.name, &raw_links, &vpn),
    }
}

/// Порт buildClashYAML: AWG (wireguard + amnezia-wg-option) и vless://;
/// naive/mieru/TrustTunnel пропущены — Clash эти протоколы не несёт.
pub fn build_clash_yaml(user_name: &str, links: &[UserLink], u: &User) -> String {
    let mut names: Vec<String> = Vec::new();
    let mut proxies: Vec<String> = Vec::new();
    for (i, l) in links.iter().enumerate() {
        let uri = l.uri.trim();
        if uri.is_empty() {
            continue;
        }
        let name = format!("{}-{}", yaml_safe(user_name), i + 1);
        let block = if uri.starts_with("awg://") {
            clash_awg_proxy(&name, uri, u, l.amnezia.as_ref())
        } else if uri.starts_with("vless://") {
            clash_vless_proxy(&name, uri)
        } else {
            String::new()
        };
        if block.is_empty() {
            continue;
        }
        names.push(name);
        proxies.push(block);
    }
    if proxies.is_empty() {
        return "proxies: []\nproxy-groups: []\nrules:\n  - MATCH,DIRECT\n".into();
    }
    let mut b = String::from("proxies:\n");
    for p in &proxies {
        b.push_str(p);
    }
    b.push_str("proxy-groups:\n  - name: PROXY\n    type: select\n    proxies:\n");
    for n in &names {
        b.push_str("      - ");
        b.push_str(n);
        b.push('\n');
    }
    b.push_str("rules:\n  - MATCH,PROXY\n");
    b
}

/// awg://ip:port?pub=..&psk=..&mtu=.. → wireguard-прокси mihomo. Приватник и
/// адрес берутся из юзера (в URI их нет — секрет не гуляет по ссылкам);
/// amnezia-поля — из инбаунда (link.amnezia).
pub fn clash_awg_proxy(
    name: &str,
    uri: &str,
    u: &User,
    amnezia: Option<&serde_json::Value>,
) -> String {
    let q = parse_query(uri.split_once('?').map(|(_, q)| q).unwrap_or(""));
    let pub_key = q.get("pub").cloned().unwrap_or_default();
    let priv_key = s(&u.awg_private_key).to_string();
    if priv_key.is_empty() || pub_key.is_empty() {
        return String::new();
    }
    let (host, port) = split_host_port_default(uri.trim_start_matches("awg://").split('?').next().unwrap_or(""), 51820);
    let ip = s(&u.awg_address).split('/').next().unwrap_or("").to_string();
    let mut b = format!(
        "  - name: {}\n    type: wireguard\n    server: {}\n    port: {}\n    udp: true\n    private-key: {}\n    public-key: {}\n",
        yaml_quote(name),
        yaml_quote(&host),
        port,
        yaml_quote(&priv_key),
        yaml_quote(&pub_key),
    );
    if !ip.is_empty() {
        b.push_str(&format!("    ip: {}\n", yaml_quote(&ip)));
    }
    if let Some(psk) = q.get("psk").filter(|p| !p.is_empty()) {
        b.push_str(&format!("    pre-shared-key: {}\n", yaml_quote(psk)));
    }
    if let Some(mtu) = q.get("mtu").filter(|m| !m.is_empty()) {
        b.push_str(&format!("    mtu: {mtu}\n"));
    }
    b.push_str("    persistent-keepalive: 25\n");
    // amnezia-wg-option: вер. 3 при HPK, 2 при CPS (i1), иначе 1; поля — из
    // инбаунда (Go: clashAmneziaOpt). Jc/S-поля в v2-инбаунде приходят с
    // пресетами; эмитим то, что есть.
    if let Some(amn) = amnezia {
        let is_str = |k: &str| amn.get(k).and_then(|v| v.as_str()).map(|v| !v.is_empty()).unwrap_or(false);
        let ver = if is_str("header_protection_key") {
            3
        } else if is_str("i1") {
            2
        } else {
            1
        };
        b.push_str("    amnezia-wg-option:\n");
        b.push_str(&format!("      version: {ver}\n"));
        for k in ["jc", "jmin", "jmax", "s1", "s2", "s3", "s4"] {
            if let Some(v) = amn.get(k).and_then(|v| v.as_str()).filter(|v| !v.is_empty()) {
                b.push_str(&format!("      {k}: {v}\n"));
            }
        }
        for k in ["h1", "h2", "h3", "h4", "i1", "i2", "i3", "i4", "i5"] {
            if let Some(v) = amn.get(k).and_then(|v| v.as_str()).filter(|v| !v.is_empty()) {
                b.push_str(&format!("      {k}: {}\n", yaml_quote(v)));
            }
        }
        if let Some(hpk) = amn.get("header_protection_key").and_then(|v| v.as_str()).filter(|v| !v.is_empty()) {
            b.push_str(&format!("      header-protection-key: {}\n", yaml_quote(hpk)));
        }
    }
    b
}

/// Порт clashVLESSProxy: reality-opts/servername/client-fingerprint/flow.
pub fn clash_vless_proxy(name: &str, uri: &str) -> String {
    let rest = uri.trim_start_matches("vless://");
    let rest = rest.split('#').next().unwrap_or(rest);
    let (userhost, query) = rest.split_once('?').unwrap_or((rest, ""));
    let Some((uuid, hp)) = userhost.rsplit_once('@') else {
        return String::new();
    };
    let Some((host, port)) = split_host_port_some(hp) else {
        return String::new();
    };
    let q = parse_query(query);
    let mut b = format!(
        "  - name: {}\n    type: vless\n    server: {}\n    port: {}\n    uuid: {}\n    udp: true\n    network: {}\n",
        yaml_quote(name),
        yaml_quote(&host),
        port,
        yaml_quote(uuid),
        yaml_quote(q.get("type").map(String::as_str).unwrap_or("tcp")),
    );
    if q.get("security").map(String::as_str) == Some("reality") {
        b.push_str("    tls: true\n    reality-opts:\n");
        if let Some(pbk) = q.get("pbk").filter(|v| !v.is_empty()) {
            b.push_str(&format!("      public-key: {}\n", yaml_quote(pbk)));
        }
        if let Some(sid) = q.get("sid").filter(|v| !v.is_empty()) {
            b.push_str(&format!("      short-id: {}\n", yaml_quote(sid)));
        }
        if let Some(sni) = q.get("sni").filter(|v| !v.is_empty()) {
            b.push_str(&format!("    servername: {}\n", yaml_quote(sni)));
        }
        if let Some(fp) = q.get("fp").filter(|v| !v.is_empty()) {
            b.push_str(&format!("    client-fingerprint: {}\n", yaml_quote(fp)));
        }
        if let Some(flow) = q.get("flow").filter(|v| !v.is_empty()) {
            b.push_str(&format!("    flow: {}\n", yaml_quote(flow)));
        }
    }
    b
}

fn split_host_port_default(hp: &str, def: i32) -> (String, i32) {
    split_host_port_some(hp).unwrap_or((hp.to_string(), def))
}

fn split_host_port_some(hp: &str) -> Option<(String, i32)> {
    let (h, p) = hp.rsplit_once(':')?;
    let port = p.parse::<i32>().ok()?;
    Some((h.to_string(), port))
}

fn parse_query(q: &str) -> std::collections::HashMap<String, String> {
    q.split('&')
        .filter_map(|part| part.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
        .collect()
}

fn yaml_safe(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        return "user".into();
    }
    t.chars()
        .map(|r| {
            if r.is_ascii_alphanumeric() || r == '-' || r == '_' {
                r
            } else {
                '-'
            }
        })
        .collect()
}

fn yaml_quote(s: &str) -> String {
    if s.is_empty() {
        return "\"\"".into();
    }
    let need = s
        .chars()
        .any(|r| matches!(r, ':' | '#' | '{' | '}' | '[' | ']' | ',' | '&' | '*' | '!' | ' ' | '"' | '\''));
    if need {
        // Go: обёртка в одинарные кавычки
        format!("'{}'", s)
    } else {
        s.to_string()
    }
}

// ─── sing-box клиентский конфиг (Go: buildUserSingboxJSON) ───────────────────

/// awg:// → type:"awg" endpoint клиент-мода (без listen_port; сервер — один
/// пир с 0.0.0.0/0). Все amnezia-поля из инбаунда переносятся flat.
fn singbox_awg_outbound(
    tag: &str,
    uri: &str,
    u: &User,
    amnezia: Option<&serde_json::Value>,
) -> Option<serde_json::Value> {
    let q = parse_query(uri.split_once('?').map(|(_, q)| q).unwrap_or(""));
    let pub_key = q.get("pub").cloned()?;
    let priv_key = s(&u.awg_private_key).to_string();
    if priv_key.is_empty() {
        return None;
    }
    let (host, mut port) = split_host_port_default(
        uri.trim_start_matches("awg://").split('?').next().unwrap_or(""),
        51820,
    );
    if host.is_empty() {
        return None;
    }
    if port == 0 {
        port = 51820;
    }
    let addr = if s(&u.awg_address).is_empty() {
        "10.8.0.2/32".to_string()
    } else {
        s(&u.awg_address).to_string()
    };
    let mut ep = serde_json::json!({
        "type": "awg",
        "tag": tag,
        "private_key": priv_key,
        "address": [addr],
        "mtu": q.get("mtu").and_then(|m| m.parse::<i32>().ok()).unwrap_or(1420),
        "peers": [{
            "public_key": pub_key,
            "preshared_key": q.get("psk").cloned().unwrap_or_default(),
            "allowed_ips": ["0.0.0.0/0", "::/0"],
            "address": host,
            "port": port,
            "persistent_keepalive_interval": 25
        }]
    });
    // amnezia-поля инбаунда (h/i/awg3) переносятся flat — подписка рендерится
    // по юзеру, поэтому материал передаёт UserLink.amnezia.
    if let Some(extra) = amnezia {
        if let Some(obj) = ep.as_object_mut() {
            for (k, v) in extra.as_object().into_iter().flatten() {
                obj.insert(k.clone(), v.clone());
            }
        }
    }
    Some(ep)
}

/// vless:// → vless outbound (reality TLS при security=reality).
fn singbox_vless_outbound(tag: &str, uri: &str) -> Option<serde_json::Value> {
    let rest = uri.trim_start_matches("vless://");
    let rest = rest.split('#').next().unwrap_or(rest);
    let (userhost, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (uuid, hp) = userhost.rsplit_once('@')?;
    let (host, port) = split_host_port_some(hp)?;
    let q = parse_query(query);
    let mut ob = serde_json::json!({
        "type": "vless",
        "tag": tag,
        "server": host,
        "server_port": port,
        "uuid": uuid,
    });
    if let Some(flow) = q.get("flow").filter(|f| !f.is_empty()) {
        ob["flow"] = serde_json::Value::String(flow.clone());
    }
    if q.get("security").map(String::as_str) == Some("reality") {
        let mut tls = serde_json::json!({ "enabled": true, "server_name": q.get("sni").cloned().unwrap_or_default() });
        if let Some(fp) = q.get("fp").filter(|f| !f.is_empty()) {
            tls["utls"] = serde_json::json!({"enabled": true, "fingerprint": fp});
        }
        tls["reality"] = serde_json::json!({
            "enabled": true,
            "public_key": q.get("pbk").cloned().unwrap_or_default(),
            "short_id": q.get("sid").cloned().unwrap_or_default()
        });
        ob["tls"] = tls;
    }
    Some(ob)
}

/// >1 прокси → urltest-обёртка (авто-выбор, как серверная стратегия).
pub fn build_user_singbox_json(user_name: &str, u: &User, links: &[UserLink]) -> Option<String> {
    let name = yaml_safe(user_name);
    let mut outbounds: Vec<serde_json::Value> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    for (i, l) in links.iter().enumerate() {
        let l_uri = l.uri.trim();
        if l_uri.is_empty() {
            continue;
        }
        let tag = format!("{name}-{}", i + 1);
        let ob = if l_uri.starts_with("awg://") {
            singbox_awg_outbound(&tag, l_uri, u, l.amnezia.as_ref())
        } else if l_uri.starts_with("vless://") {
            singbox_vless_outbound(&tag, l_uri)
        } else {
            // naive/mieru/trusttunnel/mtproxy — пока без sing-box builder
            // (как в Go — остальные форматы их отдают)
            None
        };
        if let Some(ob) = ob {
            outbounds.push(ob);
            tags.push(tag);
        }
    }
    if outbounds.is_empty() {
        return None;
    }
    let proxy_tag = tags[0].clone();
    let mut outbounds = outbounds;
    if tags.len() > 1 {
        outbounds.push(serde_json::json!({
            "type": "urltest",
            "tag": "auto-test",
            "outbounds": tags,
            "url": "https://www.gstatic.com/generate_204",
            "interval": "3m",
            "tolerance": 50
        }));
    }
    let proxy_tag = if tags.len() > 1 { "auto-test".to_string() } else { proxy_tag };
    outbounds.push(serde_json::json!({"type": "direct", "tag": "direct-out"}));

    let cfg = serde_json::json!({
        "log": {"level": "warn"},
        "inbounds": [{
            "type": "mixed", "tag": "mixed-in",
            "listen": "127.0.0.1", "listen_port": 2080
        }],
        "outbounds": outbounds,
        "route": {
            "rules": [{"outbound": proxy_tag}],
            "final": proxy_tag,
            "auto_detect_interface": true
        },
        "dns": {
            "servers": [
                {"tag": "dns-remote", "type": "tls", "server": "1.1.1.1", "detour": proxy_tag},
                {"tag": "dns-direct", "type": "udp", "server": "8.8.8.8", "detour": "direct-out"}
            ],
            "final": "dns-direct"
        }
    });
    Some(serde_json::to_string_pretty(&cfg).unwrap_or_default())
}

/// Человекочитаемая страница подписки (Go: templates.SubPage).
/// QR ссылки в inline-SVG (аналоги шлют QR вместе со ссылкой). Пустая строка
/// для слишком длинных текстов (version 40 не отсканировать с экрана) —
/// ссылка остаётся текстом.
fn qr_svg(text: &str) -> String {
    if text.len() > 400 {
        return String::new();
    }
    match qrcode::QrCode::new(text.as_bytes()) {
        Ok(c) => {
            use qrcode::render::Canvas as _;
            c.render::<qrcode::render::svg::Color>()
                .quiet_zone(true)
                .to_image()
        }
        Err(_) => String::new(),
    }
}

fn render_html_page(name: &str, links: &[&str], vpn: &[&str]) -> String {
    let mut items = String::new();
    for l in links {
        let qr = qr_svg(l);
        let qr_block = if qr.is_empty() {
            String::new()
        } else {
            format!("<div style=\"background:#fff;padding:8px;width:180px\">{qr}</div>")
        };
        items.push_str(&format!(
            "<li class=\"break-all font-mono text-xs\">{l}{qr_block}</li>"
        ));
    }
    let vpn_block = if vpn.is_empty() {
        String::new()
    } else {
        format!("<h2>AWG (vpn://)</h2><ul>{}</ul>", vpn.join("</li><li class=\"font-mono\">"))
    };
    format!(
        "<!doctype html><html lang=\"ru\"><head><meta charset=\"utf-8\">\
<title>{name} — angry-box subscription</title></head><body>\
<h1>{name}</h1><ul>{items}</ul>{vpn_block}\
<p>Форматы: ?format=raw|base64|clash|singbox|vpn|html</p>\
</body></html>"
    )
}

// ─── Пуш на ноды (Go: subpush.go / PushNodeSubscriptions) ────────────────────
/// Пуш подписок всех юзеров на одну ноду (caddy раздаёт /opt/angry-box/sub).
/// Clean-slate: старые файлы стираются, свежие пишутся (последний конфиг
/// побеждает). Возвращает число записанных файлов.
pub async fn push_node_subscriptions<P: crate::ssh::Prober + Send>(
    p: &mut P,
    sf: &StoreFile,
    use_sudo: bool,
) -> Result<usize, crate::ssh::SshError> {
    // Каталог статики подписок — единый с caddy-конфигом (Caddyfile root).
    let sub_dir = crate::caddy::SUB_DIR;
    let clean = format!(
        "mkdir -p {sub_dir} && find {sub_dir} -type f \\( -name '*.raw' -o -name '*.b64' -o -name '*.clash.yaml' -o -name '*.vpn' -o -name '*.html' \\) -delete 2>/dev/null || true"
    );
    p.probe(&crate::inspect::priv_cmd(use_sudo, &clean), std::time::Duration::from_secs(30)).await?;

    let mut written = 0usize;
    for u in sf.users.iter() {
        if s(&u.subscription_token).is_empty() {
            continue;
        }
        match u.compute_status() {
            "disabled" | "expired" | "limited" => continue,
            _ => {}
        }
        let links = collect_user_links(sf, u);
        if links.is_empty() {
            continue;
        }
        let blobs = render_blobs(u, &links);
        let token = s(&u.subscription_token);
        for (ext, body) in [
            // Расширения — Go-вербат (subpush.go): caddy rewrite @raw → {path}.raw.
        ("raw", &blobs.raw),
            ("b64", &blobs.b64),
            ("clash.yaml", &blobs.clash),
            ("vpn", &blobs.vpn),
            ("html", &blobs.html),
        ] {
            if body.is_empty() {
                continue;
            }
            let path = format!("{sub_dir}/{token}.{ext}");
            p.upload(body, &path, 0o644).await?;
            written += 1;
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_page_qr_for_short_links_only() {
        let short = "vless://11111111-2222-3333-4444-555555555555@1.2.3.4:443?security=reality&type=tcp";
        let long = format!("vless://{}", "x".repeat(500));
        let page = render_html_page("alice", &[short, &long], &[]);
        assert!(page.contains("<svg"), "QR inline-SVG для короткой ссылки");
        assert_eq!(page.matches("<svg").count(), 1, "длинная ссылка без QR");
        assert!(page.contains(short) && page.contains(&long), "ссылки остаются текстом");
        // vpn-конфы без QR (текст-блок)
        let page2 = render_html_page("bob", &[], &["vpn://abcdef"]);
        assert!(page2.matches("<svg").count() == 0 && page2.contains("vpn://abcdef"));
    }
}

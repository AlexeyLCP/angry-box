//! singbox.rs — порт internal/singbox/config/types.go + generateStandaloneNode
//! (backend/singbox/config.go) + buildClientURI (web/users.go) — срез 2 шага 6.
//!
//! Схема JSON — под amnezia-box 1.14 (наш форк sing-box 1.14 beta):
//!   - Reality — inbound "vless" с tls.reality (handshake server/port);
//!   - AWG — НЕ userspace endpoint здесь (kernel awg-quick + TUN-overlay,
//!     см. awg.rs), userspace `type:"awg"` — только AWG3Mode (срез 3);
//!   - MTProxy — only patched fork (with_mtproxy), type:"mtproxy".
//! Заморозки: TUIC/Hysteria2-типы НЕ портируются для новых конфигов
//! (frozen, 01-purpose.md; редактирование старых — UI-слой).
//!
//! shortcut: BuildRoutingSection/BuildDNSWithDetour — пресетный routing (срез 3);
//! здесь минимальный route (final=direct-out, auto_detect_interface).

// TunInbound и RouteRuleEntry/RuleSetEntry — для шагов 6-срез3/7 (TUN-overlay,
// per-client routing); генератор пока использует подмножество.
#![allow(dead_code)]

use crate::model::NodeInbound;
use serde::Serialize;
use std::collections::HashMap;
use std::collections::BTreeMap;

pub const DEFAULT_SNI: &str = "www.microsoft.com";

// ─── Корень конфига (types.go SingboxConfig) ─────────────────────────────────

#[derive(Debug, Clone, Default, Serialize)]
pub struct SingboxConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<LogOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<serde_json::Value>,
    pub inbounds: Vec<serde_json::Value>,
    pub outbounds: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<RoutingSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub experimental: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LogOptions {
    pub level: String,
    pub output: String,
}

/// Route (types.go RoutingSection). Правила — action-форма sing-box 1.13+.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RoutingSection {
    pub rules: Vec<RouteRuleEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rule_set: Vec<RuleSetEntry>,
    #[serde(rename = "final", skip_serializing_if = "Option::is_none")]
    pub final_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_detect_interface: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_domain_resolver: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RouteRuleEntry {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inbound: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub auth_user: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub geoip: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub geosite: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub domain: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub domain_suffix: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub domain_keyword: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ip_cidr: Vec<String>,
    /// AWG per-client routing по туннельному IP.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub source_ip_cidr: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub protocol: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rule_set: Vec<String>,
    /// sniff | hijack-dns | route | reject | ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RuleSetEntry {
    pub tag: String,
    /// remote|local (локальные .srs пушатся по SSH — RU-ноды не ходят на GitHub)
    pub r#type: String,
    /// binary|source
    pub format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_detour: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_interval: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DirectOutbound {
    pub r#type: String,
    pub tag: String,
    /// kernel AWG интерфейс (awg-exit-nX)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bind_interface: Option<String>,
}

// ─── Inbound TLS / Reality ───────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize)]
pub struct InboundTlsOptions {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub alpn: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certificate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(rename = "certificate_path", skip_serializing_if = "Option::is_none")]
    pub certificate_path: Option<String>,
    #[serde(rename = "key_path", skip_serializing_if = "Option::is_none")]
    pub key_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reality: Option<InboundRealityOptions>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct InboundRealityOptions {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handshake: Option<RealityHandshake>,
    pub private_key: String,
    /// массив строк (в отличие от outbound — одиночная строка)
    #[serde(rename = "short_id")]
    pub short_id: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RealityHandshake {
    pub server: String,
    pub server_port: i32,
}

// ─── Инбаунды продуктовых протоколов ─────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize)]
pub struct VlessInbound {
    pub r#type: String,
    pub tag: String,
    pub listen: String,
    pub listen_port: i32,
    pub users: Vec<VlessUser>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls: Option<InboundTlsOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<TransportOptions>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TransportOptions {
    /// "xhttp", "ws", "http", ...
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct VlessUser {
    pub name: String,
    pub uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct NaiveInbound {
    pub r#type: String,
    pub tag: String,
    pub listen: String,
    pub listen_port: i32,
    pub users: Vec<NaiveUser>,
    /// "tcp" | "udp"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls: Option<InboundTlsOptions>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct NaiveUser {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MieruInbound {
    pub r#type: String,
    pub tag: String,
    pub listen: String,
    pub listen_port: i32,
    pub users: Vec<MieruUser>,
    /// "TCP" | "UDP" (валидация форка)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MieruUser {
    pub name: String,
    pub password: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TrustTunnelInbound {
    pub r#type: String,
    pub tag: String,
    pub listen: String,
    pub listen_port: i32,
    pub users: Vec<NamePasswordUser>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls: Option<InboundTlsOptions>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct NamePasswordUser {
    pub name: String,
    pub password: String,
}

/// sing-box-extended MTProxy (FakeTLS + domain fronting). Секрет — "ee"+hex
/// форма; per-client routing по auth_user (metadata.User = Name).
#[derive(Debug, Clone, Default, Serialize)]
pub struct MtproxyInbound {
    pub r#type: String,
    pub tag: String,
    pub listen: String,
    pub listen_port: i32,
    pub users: Vec<MtproxyUser>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MtproxyUser {
    pub name: String,
    /// "ee"+hex(secret)+hex(domain)
    pub secret: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TunInbound {
    pub r#type: String,
    pub tag: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface_name: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub address: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtu: Option<i32>,
    /// "mixed" рекомендуется (kernel TCP + gVisor UDP для QUIC)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_route: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_redirect: Option<bool>,
    /// kernel AWG интерфейсы, напр. ["awg0"]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub include_interface: Vec<String>,
}

// ─── Standalone-генерация (config.go generateStandaloneNode) ─────────────────

/// Собирает sing-box JSON для standalone-инбаундов ноды. sni — дефолтный
/// SNI (Go: preset.Reality.ServerNames[0], без пресета "www.microsoft.com").
/// Сертификаты TLS-инбаундов без cert/key автогенерируются self-signed
/// (иначе sing-box check фейлится "missing certificate").
pub fn generate_standalone_node(
    inbounds: &[NodeInbound],
    sni: &str,
) -> Result<SingboxConfig, String> {
    let sni = if sni.is_empty() { DEFAULT_SNI } else { sni };
    let mut endpoints: Vec<serde_json::Value> = Vec::new();
    let mut final_inbounds: Vec<serde_json::Value> = Vec::new();

    for (i, ib) in inbounds.iter().enumerate() {
        let uuid = crate::model::s(&ib.uuid).to_string();
        let tag = format!("inbound-{i}-{}", ib.protocol);

        let data: serde_json::Value = match ib.protocol.as_str() {
            "vless-reality" => serde_json::to_value(VlessInbound {
                r#type: "vless".into(),
                tag,
                listen: "0.0.0.0".into(),
                listen_port: ib.port,
                users: vec![VlessUser {
                    name: "user".into(),
                    uuid,
                    flow: Some("xtls-rprx-vision".into()),
                }],
                tls: Some(InboundTlsOptions {
                    enabled: true,
                    server_name: Some(sni.into()),
                    reality: Some(InboundRealityOptions {
                        enabled: true,
                        private_key: crate::model::s(&ib.server_priv_key).to_string(),
                        short_id: vec![crate::model::s(&ib.short_id).to_string()],
                        handshake: Some(RealityHandshake {
                            server: sni.into(),
                            server_port: 443,
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .map_err(|e| e.to_string())?,
            "naive" => serde_json::to_value(NaiveInbound {
                r#type: "naive".into(),
                tag,
                listen: "0.0.0.0".into(),
                listen_port: ib.port,
                users: vec![NaiveUser { username: "user".into(), password: uuid }],
                network: Some("tcp".into()),
                tls: Some(tls_with_cert(sni, &["h2"], ib)),
            })
            .map_err(|e| e.to_string())?,
            "mieru" => serde_json::to_value(MieruInbound {
                r#type: "mieru".into(),
                tag,
                listen: "0.0.0.0".into(),
                listen_port: ib.port,
                users: vec![MieruUser { name: "user".into(), password: uuid }],
                transport: Some(
                    if crate::model::s(&ib.mieru_transport).is_empty() {
                        "TCP"
                    } else {
                        crate::model::s(&ib.mieru_transport)
                    }
                    .into(),
                ),
            })
            .map_err(|e| e.to_string())?,
            "trusttunnel" => serde_json::to_value(TrustTunnelInbound {
                r#type: "trusttunnel".into(),
                tag,
                listen: "0.0.0.0".into(),
                listen_port: ib.port,
                users: vec![NamePasswordUser { name: "user".into(), password: uuid }],
                network: Some("tcp".into()),
                tls: Some(tls_with_cert(sni, &["h2"], ib)),
            })
            .map_err(|e| e.to_string())?,
            "mtproxy" => serde_json::to_value(MtproxyInbound {
                r#type: "mtproxy".into(),
                tag,
                listen: "0.0.0.0".into(),
                listen_port: ib.port,
                users: vec![MtproxyUser { name: "user".into(), secret: uuid }],
            })
            .map_err(|e| e.to_string())?,
            // TUIC/Hysteria2 — заморожены (новые конфиги запрещены); неизвестные
            // протоколы — как в Go default: vless+ws fallback.
            _ => serde_json::to_value(VlessInbound {
                r#type: "vless".into(),
                tag,
                listen: "0.0.0.0".into(),
                listen_port: ib.port,
                users: vec![VlessUser {
                    name: "user".into(),
                    uuid,
                    flow: Some("xtls-rprx-vision".into()),
                }],
                tls: Some(InboundTlsOptions { enabled: false, ..Default::default() }),
                transport: Some(TransportOptions {
                    r#type: "ws".into(),
                    path: Some("/ws".into()),
                }),
                ..Default::default()
            })
            .map_err(|e| e.to_string())?,
        };
        let _ = &mut endpoints; // userspace AWG endpoints — срез 3 (AWG3Mode)
        final_inbounds.push(data);
    }

    Ok(SingboxConfig {
        log: Some(LogOptions {
            level: "info".into(),
            output: "/var/log/sing-box/sing-box.log".into(),
        }),
        endpoints,
        inbounds: final_inbounds,
        outbounds: vec![serde_json::to_value(DirectOutbound {
            r#type: "direct".into(),
            tag: "direct-out".into(),
            ..Default::default()
        })
        .map_err(|e| e.to_string())?],
        route: Some(RoutingSection {
            rules: Vec::new(),
            final_: Some("direct-out".into()),
            auto_detect_interface: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    })
}

/// TLS для TLS-терминирующих инбаундов: cert/key из инбаунда, иначе
/// self-signed автоген (Go: GenerateSelfSignedCert — rcgen в Rust).
fn tls_with_cert(server_name: &str, alpn: &[&str], ib: &NodeInbound) -> InboundTlsOptions {
    let mut tls = InboundTlsOptions {
        enabled: true,
        server_name: Some(server_name.into()),
        alpn: alpn.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    let cert = crate::model::s(&ib.tls_certificate);
    let key = crate::model::s(&ib.tls_private_key);
    if cert.is_empty() || key.is_empty() {
        if let Some((c, k)) = self_signed_cert(server_name) {
            tls.certificate = Some(c);
            tls.key = Some(k);
        }
    } else {
        tls.certificate = Some(cert.to_string());
        tls.key = Some(key.to_string());
    }
    tls
}

/// Self-signed сертификат (Go: chain.GenerateSelfSignedCert; rcgen — чистый Rust).
pub fn self_signed_cert(server_name: &str) -> Option<(String, String)> {
    let ck = rcgen::generate_simple_self_signed(vec![server_name.to_string()]).ok()?;
    Some((ck.cert.pem(), ck.key_pair.serialize_pem()))
}

// ─── Клиентские URI (web/users.go buildClientURI, беспресетная часть) ────────

/// url.Values.Encode() сортирует ключи алфавитно — реплицируем через BTreeMap.
fn qenc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ClientUriParams<'a> {
    pub proto: &'a str,
    pub ip: &'a str,
    pub port: i32,
    pub uuid: &'a str,
    pub pub_key: &'a str,
    pub short_id: &'a str,
    pub name: &'a str,
    pub user: Option<&'a crate::model::User>,
    pub sni: &'a str,
}

/// Копируемые клиентские ссылки. awg:// возвращает ссылку на .conf-профиль
/// (полный client conf — awg::render_client_awg_conf).
pub fn build_client_uri(p: ClientUriParams) -> String {
    let sni = if p.sni.is_empty() { DEFAULT_SNI } else { p.sni };
    let user = p.user;
    match p.proto {
        "awg" => {
            // импортированный AWG-секрет → полный .conf (Go: buildAWGClientConf)
            let psk = user.map(|u| crate::model::s(&u.awg_preshared_key)).unwrap_or("");
            format!("awg://{}:{}?pub={}&psk={}&mtu=1420", p.ip, p.port, p.pub_key, qenc(psk))
        }
        "naive" => {
            let (user, pass) = user
                .map(|u| (crate::model::s(&u.naive_username), crate::model::s(&u.naive_password)))
                .unwrap_or(("", ""));
            format!(
                "naive+https://{}:{}@{}:{}?padding=true&sni={}#{}",
                qenc(user),
                qenc(pass),
                p.ip,
                p.port,
                qenc(sni),
                p.name
            )
        }
        "mieru" => {
            let (user, pass) = user
                .map(|u| (crate::model::s(&u.mieru_username), crate::model::s(&u.mieru_password)))
                .unwrap_or(("", ""));
            format!("mierus://{}:{}@{}:{}?transport=TCP#{}", qenc(user), qenc(pass), p.ip, p.port, p.name)
        }
        "trusttunnel" => {
            let (user, pass) = user
                .map(|u| {
                    (
                        crate::model::s(&u.trusttunnel_username),
                        crate::model::s(&u.trusttunnel_password),
                    )
                })
                .unwrap_or(("", ""));
            format!(
                "tt://{}:{}@{}:{}?security=tls&sni={}&alpn=h2#{}",
                qenc(user),
                qenc(pass),
                p.ip,
                p.port,
                qenc(sni),
                p.name
            )
        }
        "vless-reality" => {
            let frag = user
                .filter(|u| !u.name.is_empty())
                .map(|u| u.name.clone())
                .unwrap_or_else(|| p.name.to_string());
            let mut q = BTreeMap::new();
            q.insert("type", "tcp");
            q.insert("security", "reality");
            q.insert("pbk", p.pub_key);
            q.insert("sni", sni);
            q.insert("sid", p.short_id);
            q.insert("fp", "chrome");
            q.insert("flow", "xtls-rprx-vision");
            let query: Vec<String> = q.iter().map(|(k, v)| format!("{k}={}", qenc(v))).collect();
            format!(
                "vless://{}@{}:{}?{}#{}",
                p.uuid,
                p.ip,
                p.port,
                query.join("&"),
                qenc(&frag)
            )
        }
        other => format!("#unsupported-protocol-{other}"),
    }
}

// ─── RoutingPlan: пресетный routing (портированное подмножество пресетов) ────

/// Срез пресета, который реально влияет на routing/DNS (Go:
/// ConnectionPreset.Routing). Полная система пресетов — отдельный шаг;
/// стор/plan в v2 могут нести этот срез прямо в NodeSettings.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RoutingPlan {
    /// geoip страны, идущие напрямую ("ru", ...)
    pub direct_geoip: Vec<String>,
    /// geosite-имена напрямую ("category-ru", ...)
    pub direct_geosite: Vec<String>,
    /// доменные суффиксы всегда напрямую
    pub direct_domains: Vec<String>,
    /// geosite-имена под блок
    pub block_geosite: Vec<String>,
}

const RULESET_GEOIP_URL: &str = "https://raw.githubusercontent.com/SagerNet/sing-geoip/rule-set";
const RULESET_GEOSITE_URL: &str =
    "https://raw.githubusercontent.com/SagerNet/sing-geosite/rule-set";

/// Порт BuildRoutingSection: geo/geosite через rule_set (remote, бинарные .srs,
/// детур через direct-out), доменные суффиксы — inline-правило, блок — geosite.
pub fn build_routing_section(plan: &RoutingPlan, chain_outbound_tag: &str) -> RoutingSection {
    let mut section = RoutingSection {
        rules: Vec::new(),
        final_: Some(chain_outbound_tag.to_string()),
        auto_detect_interface: Some(true),
        default_domain_resolver: Some("dns-direct".into()),
        ..Default::default()
    };
    let mut rule_tags: Vec<String> = Vec::new();

    for geo in &plan.direct_geoip {
        let tag = format!("geoip-{geo}");
        rule_tags.push(tag.clone());
        section.rules.push(RouteRuleEntry {
            rule_set: vec![tag],
            outbound: Some("direct-out".into()),
            ..Default::default()
        });
    }
    for gs in &plan.direct_geosite {
        rule_tags.push(gs.clone());
        section.rules.push(RouteRuleEntry {
            rule_set: vec![gs.clone()],
            outbound: Some("direct-out".into()),
            ..Default::default()
        });
    }
    if !plan.direct_domains.is_empty() {
        section.rules.push(RouteRuleEntry {
            domain_suffix: plan.direct_domains.clone(),
            outbound: Some("direct-out".into()),
            ..Default::default()
        });
    }
    for gs in &plan.block_geosite {
        rule_tags.push(gs.clone());
        section.rules.push(RouteRuleEntry {
            rule_set: vec![gs.clone()],
            outbound: Some("block".into()),
            ..Default::default()
        });
    }
    for tag in rule_tags {
        let url = if tag.starts_with("geoip-") {
            format!("{RULESET_GEOIP_URL}/{tag}.srs")
        } else {
            format!("{RULESET_GEOSITE_URL}/geosite-{tag}.srs")
        };
        section.rule_set.push(RuleSetEntry {
            tag,
            r#type: "remote".into(),
            format: "binary".into(),
            url: Some(url),
            download_detour: Some("direct-out".into()),
            update_interval: Some("24h".into()),
            ..Default::default()
        });
    }
    section
}

/// Порт BuildDNSWithDetour: DNS цепочки через TLS 1.1.1.1, direct через UDP
/// 8.8.8.8; прямые домены — на dns-direct.
pub fn build_dns_with_detour(
    chain_outbound_tag: &str,
    direct_domains: &[String],
) -> serde_json::Value {
    let mut dns = serde_json::json!({
        "servers": [
            {"tag": "dns-chain", "type": "tls", "server": "1.1.1.1", "detour": chain_outbound_tag},
            {"tag": "dns-direct", "type": "udp", "server": "8.8.8.8", "detour": "direct-out"}
        ],
        "final": "dns-chain"
    });
    if !direct_domains.is_empty() {
        dns["rules"] = serde_json::json!([
            {"domain_suffix": direct_domains, "server": "dns-direct"}
        ]);
    }
    dns
}

// ─── AWG TUN-overlay (awg_tun_overlay.go) ────────────────────────────────────

pub const TUN_INBOUND_TAG: &str = "tun-in";
pub const TUN_INTERFACE_NAME: &str = "sing-box-tun";
const TUN_ADDRESS: &str = "172.16.250.1/30";
const TUN_MTU: i32 = 1200;
/// OFF (Go: defaultAutoRedirect): auto_redirect FATAL'ится без nftables/netlink
/// (SagerNet#3789); включается явно после проверки хоста.
pub const DEFAULT_AUTO_REDIRECT: bool = false;

/// Параметры overlay-рендера (Go: AWGTUNOverlayParams, сокращено до используемого).
pub struct AwgTunOverlayParams<'a> {
    /// kernel AWG интерфейсы; пусто → ["awg0"]
    pub include_interfaces: Vec<String>,
    /// awg-exit-nX интерфейсы балансера (по одному direct outbound с
    /// bind_interface). Пусто = одиночный egress.
    pub exit_interfaces: Vec<String>,
    /// Тег fallback-группы (round-robin на нашем форке); пусто = нет балансера.
    pub balancer_tag: &'a str,
    /// Inter-node outbound для линейной цепочки (приоритет над балансером).
    pub forward_outbound: &'a str,
    pub auto_redirect: Option<bool>,
}

/// Порт BuildAWGTUNOverlay: TUN инбаунд + direct-аутбаунды + fallback + правила.
/// Kernel владеет интерфейсами; endpoints[] в sing-box пусты — намеренно.
pub fn build_awg_tun_overlay(
    p: AwgTunOverlayParams,
) -> (Vec<serde_json::Value>, Vec<serde_json::Value>, Vec<RouteRuleEntry>) {
    let include = if p.include_interfaces.is_empty() {
        vec!["awg0".to_string()]
    } else {
        p.include_interfaces
    };
    let auto_redirect = p.auto_redirect.unwrap_or(DEFAULT_AUTO_REDIRECT);

    let tun = serde_json::to_value(TunInbound {
        r#type: "tun".into(),
        tag: TUN_INBOUND_TAG.into(),
        interface_name: Some(TUN_INTERFACE_NAME.into()),
        address: vec![TUN_ADDRESS.into()],
        mtu: Some(TUN_MTU),
        // stack "mixed": kernel TCP + gVisor UDP — stack "system" ломает QUIC
        stack: Some("mixed".into()),
        auto_route: Some(true),
        auto_redirect: Some(auto_redirect),
        include_interface: include.clone(),
        ..Default::default()
    })
    .unwrap();

    let mut outbounds = vec![serde_json::to_value(DirectOutbound {
        r#type: "direct".into(),
        tag: "direct".into(),
        ..Default::default()
    })
    .unwrap()];

    let mut exit_tags: Vec<String> = Vec::new();
    for iface in &p.exit_interfaces {
        let tag = format!("direct-{iface}");
        outbounds.push(serde_json::to_value(DirectOutbound {
            r#type: "direct".into(),
            tag: tag.clone(),
            bind_interface: Some(iface.clone()),
            ..Default::default()
        })
        .unwrap());
        exit_tags.push(tag);
    }

    let mut route_out = "direct".to_string();
    if !p.balancer_tag.is_empty() && exit_tags.len() > 1 {
        outbounds.push(serde_json::json!({
            "type": "fallback",
            "tag": p.balancer_tag,
            "outbounds": exit_tags,
            "blacklist_timeout": "30s"
        }));
        route_out = p.balancer_tag.to_string();
    } else if exit_tags.len() == 1 {
        route_out = exit_tags[0].clone();
    }
    if !p.forward_outbound.is_empty() {
        route_out = p.forward_outbound.to_string();
    }

    let route = vec![
        RouteRuleEntry { action: Some("sniff".into()), ..Default::default() },
        RouteRuleEntry {
            protocol: vec!["dns".into()],
            action: Some("hijack-dns".into()),
            ..Default::default()
        },
        RouteRuleEntry {
            inbound: vec![TUN_INBOUND_TAG.into()],
            outbound: Some(route_out),
            ..Default::default()
        },
    ];

    (vec![tun], outbounds, route)
}

// ─── Per-inbound рендер с юзерами (buildStandaloneInOut) ─────────────────────

/// Юзеры инбаунда: протокольные креды + фильтр ForUsers (пустой = все).
/// AWG юзеры сюда не попадают — их пиры живут в awg0.conf (kernel).
pub fn users_by_inbound<'a>(
    inbounds: &'a [NodeInbound],
    users: &'a [crate::model::User],
) -> HashMap<String, Vec<&'a crate::model::User>> {
    let mut map: HashMap<String, Vec<&crate::model::User>> = HashMap::new();
    let has = |u: &crate::model::User, f: &dyn Fn(&crate::model::User) -> bool| f(u);
    let _ = has;
    for ib in inbounds {
        let tag = match &ib.tag {
            Some(t) if !t.is_empty() => t.clone(),
            _ => continue, // без тега юзеров не назначить (legacy sa-<i> в Go)
        };
        let list: Vec<&crate::model::User> = users
            .iter()
            .filter(|u| {
                if !u.active {
                    return false;
                }
                if !ib.for_users.0.is_empty() && !ib.for_users.iter().any(|id| *id == u.id) {
                    return false;
                }
                match ib.protocol.as_str() {
                    "vless-reality" => !crate::model::s(&u.vless_uuid).is_empty(),
                    "naive" => {
                        !crate::model::s(&u.naive_username).is_empty()
                            && !crate::model::s(&u.naive_password).is_empty()
                    }
                    "mieru" => {
                        !crate::model::s(&u.mieru_username).is_empty()
                            && !crate::model::s(&u.mieru_password).is_empty()
                    }
                    "trusttunnel" => {
                        !crate::model::s(&u.trusttunnel_username).is_empty()
                            && !crate::model::s(&u.trusttunnel_password).is_empty()
                    }
                    // AWG-пиры (userspace v3 endpoint): юзеры с AWG-кредами
                    "awg" => {
                        !crate::model::s(&u.awg_public_key).is_empty()
                            && !crate::model::s(&u.awg_address).is_empty()
                    }
                    _ => false,
                }
            })
            .collect();
        map.insert(tag, list);
    }
    map
}

/// Порт buildStandaloneInOut: один инбаунд с per-user Users[].
/// shared-UUID первым (совместимость старых клиентов), затем по юзеру;
/// неактивные и без кредов — мимо. AWG → None (kernel, TUN-overlay на ноде);
/// mtproxy → None (node-level, у него свой список из стора).
#[allow(clippy::too_many_arguments)]
pub fn build_standalone_inout(
    ib: &NodeInbound,
    tag: &str,
    users: &[&crate::model::User],
    sni: &str,
) -> Option<serde_json::Value> {
    let sni = if sni.is_empty() { DEFAULT_SNI } else { sni };
    let server_name = match &ib.server_name {
        Some(s) if !s.is_empty() => s.clone(),
        _ => sni.to_string(),
    };
    let listen = "0.0.0.0";
    let port = ib.port;
    let uuid = crate::model::s(&ib.uuid).to_string();

    match ib.protocol.as_str() {
        "vless-reality" => {
            // shared UUID первым (pre-multi-user клиенты живы), затем по юзеру
            let mut vusers = vec![VlessUser {
                name: "user".into(),
                uuid: uuid.clone(),
                flow: Some("xtls-rprx-vision".into()),
            }];
            let mut seen: Vec<&str> = vec![&uuid];
            for u in users {
                let u_uuid = crate::model::s(&u.vless_uuid);
                if u_uuid.is_empty() || seen.contains(&u_uuid) {
                    continue;
                }
                seen.push(u_uuid);
                vusers.push(VlessUser {
                    name: u.name.clone(),
                    uuid: u_uuid.to_string(),
                    flow: Some("xtls-rprx-vision".into()),
                });
            }
            Some(serde_json::to_value(VlessInbound {
                r#type: "vless".into(),
                tag: tag.into(),
                listen: listen.into(),
                listen_port: port,
                users: vusers,
                tls: Some(InboundTlsOptions {
                    enabled: true,
                    server_name: Some(server_name.clone()),
                    reality: Some(InboundRealityOptions {
                        enabled: true,
                        private_key: crate::model::s(&ib.server_priv_key).to_string(),
                        short_id: vec![crate::model::s(&ib.short_id).to_string()],
                        handshake: Some(RealityHandshake {
                            server: server_name,
                            server_port: 443,
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap())
        }
        "naive" => {
            let nusers: Vec<NaiveUser> = users
                .iter()
                .map(|u| NaiveUser {
                    username: crate::model::s(&u.naive_username).to_string(),
                    password: crate::model::s(&u.naive_password).to_string(),
                })
                .collect();
            Some(serde_json::to_value(NaiveInbound {
                r#type: "naive".into(),
                tag: tag.into(),
                listen: listen.into(),
                listen_port: port,
                users: nusers,
                network: Some("tcp".into()),
                tls: Some(tls_with_cert(&server_name, &["h2"], ib)),
            })
            .unwrap())
        }
        "trusttunnel" => {
            let tusers: Vec<NamePasswordUser> = users
                .iter()
                .map(|u| NamePasswordUser {
                    name: crate::model::s(&u.trusttunnel_username).to_string(),
                    password: crate::model::s(&u.trusttunnel_password).to_string(),
                })
                .collect();
            Some(serde_json::to_value(TrustTunnelInbound {
                r#type: "trusttunnel".into(),
                tag: tag.into(),
                listen: listen.into(),
                listen_port: port,
                users: tusers,
                network: Some("tcp".into()),
                tls: Some(tls_with_cert(&server_name, &["h2"], ib)),
            })
            .unwrap())
        }
        "mieru" => {
            let transport = if crate::model::s(&ib.mieru_transport).is_empty() {
                "TCP"
            } else {
                crate::model::s(&ib.mieru_transport)
            };
            let musers: Vec<MieruUser> = users
                .iter()
                .map(|u| MieruUser {
                    name: crate::model::s(&u.mieru_username).to_string(),
                    password: crate::model::s(&u.mieru_password).to_string(),
                })
                .collect();
            Some(serde_json::to_value(MieruInbound {
                r#type: "mieru".into(),
                tag: tag.into(),
                listen: listen.into(),
                listen_port: port,
                users: musers,
                transport: Some(transport.into()),
            })
            .unwrap())
        }
        // "awg": kernel-архитектура — sing-box здесь пуст; AWG3Mode userspace
        // fallback (редкий opt-in) — срез 4. "mtproxy": node-level из стора.
        _ => None,
    }
}

/// Полный секрет MTProxy (Go: MTProxyFullSecret): "ee" + secret_hex + hex(domain).
pub fn mtproxy_full_secret(secret_hex: &str, domain: &str) -> String {
    let dom_hex: String = domain
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("ee{secret_hex}{dom_hex}")
}

/// Node-level mtproxy инбаунд (Go: buildMTProxyInbound — из стора, не из
/// инбаунда: у buildStandaloneInOut нет списка MTProxy-юзеров).
pub fn build_mtproxy_node_inbound(
    tag: &str,
    port: i32,
    users: &[(String, String, String)],
) -> serde_json::Value {
    serde_json::to_value(MtproxyInbound {
        r#type: "mtproxy".into(),
        tag: tag.into(),
        listen: "0.0.0.0".into(),
        listen_port: port,
        users: users
            .iter()
            .map(|(name, secret, domain)| MtproxyUser {
                name: name.clone(),
                secret: mtproxy_full_secret(secret, domain),
            })
            .collect(),
    })
    .unwrap()
}

// ─── Node-level merged генерация ─────────────────────────────────────────────

/// Стандартный тег инбаунда (как в Go-рендере): сохранённый Tag или
/// "inbound-{i}-{proto}".
pub fn inbound_tag(ib: &NodeInbound, i: usize) -> String {
    match &ib.tag {
        Some(t) if !t.is_empty() => t.clone(),
        _ => format!("inbound-{i}-{}", ib.protocol),
    }
}

/// Полная сборка конфига ноды: standalone инбаунды (per-user Users[]) +
/// node-level mtproxy + AWG TUN-overlay (kernel) + routing/DNS из плана.
/// Это merged-аналог Go buildMergedNodeConfig для продуктовых протоколов
/// (цепи/роли и transit-аутбаунды — следующий срез).
pub fn generate_merged_node(
    node: &crate::model::NodeInfo,
    users: &[crate::model::User],
    mtproxy_users: &[(String, String, String)],
    plan: &RoutingPlan,
    sni: &str,
) -> Result<SingboxConfig, String> {
    let by_tag = users_by_inbound(&node.inbounds, users);
    let mut inbounds: Vec<serde_json::Value> = Vec::new();
    let mut endpoints: Vec<serde_json::Value> = Vec::new();
    let mut awg_kernel = false;

    let node_ip = node.host.addr.split(':').next().unwrap_or(&node.host.addr).to_string();
    for (i, ib) in node.inbounds.0.iter().enumerate() {
        let tag = inbound_tag(ib, i);
        match ib.protocol.as_str() {
            "awg" => {
                if ib.effective_awg_version() == "3" {
                    // AWG3 userspace fallback: endpoint терминирует протокол
                    // сам — kernel/TUN/awg0.conf не нужны. Пиры — юзеры с
                    // AWG-кредами (не через by_tag: легаси-инбаунды без тега
                    // там намеренно пусты).
                    let uusers: Vec<&crate::model::User> = users
                        .iter()
                        .filter(|u| {
                            u.active
                                && !crate::model::s(&u.awg_public_key).is_empty()
                                && !crate::model::s(&u.awg_address).is_empty()
                        })
                        .collect();
                    endpoints.push(crate::awg::build_userspace_awg_endpoint(
                        ib,
                        &tag,
                        &node_ip,
                        &uusers,
                    )?);
                } else {
                    awg_kernel = true; // TUN-overlay на ноде, peers в awg0.conf
                }
            }
            "mtproxy" => {
                if !mtproxy_users.is_empty() {
                    inbounds.push(build_mtproxy_node_inbound(&tag, ib.port, mtproxy_users));
                }
            }
            _ => {
                let users_for = by_tag.get(&tag).cloned().unwrap_or_default();
                if let Some(v) = build_standalone_inout(ib, &tag, &users_for, sni) {
                    inbounds.push(v);
                }
            }
        }
    }

    let mut outbounds: Vec<serde_json::Value> = vec![serde_json::to_value(DirectOutbound {
        r#type: "direct".into(),
        tag: "direct-out".into(),
        ..Default::default()
    })
    .map_err(|e| e.to_string())?];

    let mut section = build_routing_section(plan, "direct-out");

    // AWG kernel: TUN-overlay (пере-нода, один раз) — блок-аутбаунд по плану.
    if awg_kernel {
        let (tun_in, tun_out, tun_rules) = build_awg_tun_overlay(AwgTunOverlayParams {
            include_interfaces: vec!["awg0".into()],
            exit_interfaces: Vec::new(),
            balancer_tag: "",
            forward_outbound: "",
            auto_redirect: None,
        });
        inbounds.extend(tun_in);
        outbounds.extend(tun_out);
        section.rules.extend(tun_rules);
    }
    if !plan.block_geosite.is_empty() {
        outbounds.push(serde_json::json!({"type": "block", "tag": "block"}));
    }

    Ok(SingboxConfig {
        log: Some(LogOptions {
            level: "info".into(),
            output: "/var/log/sing-box/sing-box.log".into(),
        }),
        // DNS с detour — только для цепных нод (Go: gate AB_ROUTE_DNS + roles).
        // Для standalone (replace-panel import) DNS-секции нет вовсе: detour на
        // "пустой" direct-out sing-box 1.13 отвергает на старте (живой баг n1),
        // а final=dns-chain на цепи — bootstrap-цикл (Go: final = dns-direct).
        // Без DNS нет и default_domain_resolver (Go: "stays empty").
        dns: None,
        endpoints,
        inbounds,
        outbounds,
        route: {
            section.default_domain_resolver = None;
            Some(section)
        },
        ..Default::default()
    })
}

/// Рендер для флоу «Заменить панель»: инбаунды из импорта + его же юзеры
/// (per-user Users[]). Без mtproxy node-level (импорт кладёт mtproxy как
/// обычный инбаунд; список из стора подтянется при следующем merged-рендере).
pub fn generate_merged_node_from_imports(
    imported: &crate::foreign::PanelImportResult,
) -> Result<SingboxConfig, String> {
    let node = crate::model::NodeInfo {
        host: crate::model::Host { id: "replace".into(), ..Default::default() },
        inbounds: crate::model::List(imported.node_inbounds.clone()),
        ..Default::default()
    };
    generate_merged_node(&node, &imported.users, &[], &RoutingPlan::default(), "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Host, NodeInfo, StoreFile, User};

    fn ib(proto: &str, port: i32) -> NodeInbound {
        NodeInbound {
            protocol: proto.into(),
            port,
            uuid: Some("UUID-1".into()),
            server_priv_key: Some("PRIVKEY".into()),
            short_id: Some("SID1".into()),
            ..Default::default()
        }
    }

    #[test]
    fn awg3_userspace_endpoint_fallback() {
        // v3 инбаунд → sing-box `type:"awg"` endpoint (userspace), БЕЗ TUN
        let mut ib3 = ib("awg", 51843);
        ib3.awg_version = Some("3".into());
        crate::awg::ensure_inbound_awg_material(&mut ib3).unwrap();
        let u = User {
            active: true,
            protocols: crate::model::List(vec!["awg".into()]),
            awg_public_key: Some("PUB1_AAAA=".into()),
            awg_address: Some("10.8.0.2/32".into()),
            ..Default::default()
        };
        let node = NodeInfo {
            host: Host { addr: "1.2.3.4:22".into(), ..Default::default() },
            inbounds: crate::model::List(vec![ib3]),
            ..Default::default()
        };
        let cfg = generate_merged_node(&node, &[u], &[], &RoutingPlan::default(), "").unwrap();
        assert_eq!(cfg.endpoints.len(), 1, "userspace endpoint");
        assert!(!cfg.inbounds.iter().any(|v| v["type"] == "tun"), "TUN не нужен");
        let j = serde_json::to_value(&cfg).unwrap();
        let ep = &j["endpoints"][0];
        assert_eq!(ep["type"], "awg");
        assert_eq!(ep["listen_port"], 51843);
        assert_eq!(ep["address"][0], "10.8.0.1/32", "подсеть → хост/32 (Go awgEndpointServerAddress)");
        assert_eq!(ep["peers"][0]["public_key"], "PUB1_AAAA=");
        assert_eq!(ep["peers"][0]["allowed_ips"][0], "10.8.0.2/32");
        // AWG3 HPK: материал сгенерирован ensure'ом → endpoint несёт
        // header_protection_key (base64) + S1-S4 >= 12
        assert!(!ep["header_protection_key"].as_str().unwrap_or("").is_empty(), "HPK на endpoint");
        assert!(ep["s1"].as_i64().unwrap() >= 12, "S1 >= 12 при HPK");
        assert!(ep["s2"].as_i64().unwrap() >= 12);
        assert!(ep["jc"].is_i64(), "амнезия из сида инбаунда");
        // kernel-версии (1.5/2) — по-прежнему TUN, без endpoints
        let mut ib2 = ib("awg", 51841);
        ib2.awg_version = Some("2".into());
        crate::awg::ensure_inbound_awg_material(&mut ib2).unwrap();
        let node2 = NodeInfo {
            host: Host { addr: "1.2.3.4:22".into(), ..Default::default() },
            inbounds: crate::model::List(vec![ib2]),
            ..Default::default()
        };
        let cfg2 = generate_merged_node(&node2, &[], &[], &RoutingPlan::default(), "").unwrap();
        assert_eq!(cfg2.endpoints.len(), 0);
        assert!(cfg2.inbounds.iter().any(|v| v["type"] == "tun"), "kernel путь: TUN");
    }

    #[test]
    fn awg3_hpk_material_and_client_conf() {
        // материал AWG3: HPK hex(64), CPM/RAT "lo-hi", Rule 5 — ensure дважды
        let mut ib3 = ib("awg", 51845);
        ib3.awg_version = Some("3".into());
        crate::awg::ensure_inbound_awg_material(&mut ib3).unwrap();
        let hpk = crate::model::s(&ib3.awg3_header_protection_key).to_string();
        let cpa = crate::model::s(&ib3.awg3_content_padding_addition).to_string();
        let rat = crate::model::s(&ib3.awg3_rekey_after_time).to_string();
        assert_eq!(hpk.len(), 64, "HPK 32 байта hex");
        assert!(hpk.chars().all(|c| c.is_ascii_hexdigit()));
        let range_ok = |r: &str| {
            let (a, b) = r.split_once('-').unwrap();
            let (a, b): (i64, i64) = (a.parse().unwrap(), b.parse().unwrap());
            a < b
        };
        assert!(range_ok(&cpa), "CPM lo-hi: {cpa}");
        assert!(range_ok(&rat), "RAT lo-hi: {rat}");
        assert!(ib3.awg3_mode);
        crate::awg::ensure_inbound_awg_material(&mut ib3).unwrap();
        assert_eq!(crate::model::s(&ib3.awg3_header_protection_key), hpk, "Rule 5");

        // клиентский .conf: HPK в HEX + ТЕ ЖЕ поднятые S1-S4 (>= 12)
        let mut u = User {
            active: true,
            awg_private_key: Some("PRIV_AAAA=".into()),
            awg_public_key: Some("PUB1_AAAA=".into()),
            awg_address: Some("10.8.0.2/32".into()),
            ..Default::default()
        };
        let conf = crate::awg::inbound_client_conf(&ib3, "1.2.3.4", &u).unwrap();
        assert!(conf.contains(&format!("HeaderProtectionKey = {hpk}")), "HPK hex на клиенте");
        assert!(conf.contains(&format!("ContentPaddingAddition = {cpa}")));
        assert!(conf.contains(&format!("RekeyAfterTime = {rat}")));
        let s1 = conf
            .lines()
            .find(|l| l.starts_with("S1 = "))
            .unwrap()
            .split(" = ")
            .nth(1)
            .unwrap()
            .parse::<i32>()
            .unwrap();
        assert!(s1 >= 12, "клиент рендерит поднятые S1-S4: {s1}");
        // kernel-версия (2) — HPK на клиент не попадает
        let mut ib2 = ib3.clone();
        ib2.awg_version = Some("2".into());
        ib2.awg3_header_protection_key = None;
        let conf2 = crate::awg::inbound_client_conf(&ib2, "1.2.3.4", &u).unwrap();
        assert!(!conf2.contains("HeaderProtectionKey"), "v2 — без HPK");
        let _ = &mut u;
    }

    #[test]
    fn vless_reality_inbound_shape() {
        let cfg = generate_standalone_node(&[ib("vless-reality", 443)], "").unwrap();
        let json = serde_json::to_value(&cfg).unwrap();
        let arr = json["inbounds"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        let inb = &arr[0];
        assert_eq!(inb["type"], "vless");
        assert_eq!(inb["tag"], "inbound-0-vless-reality");
        assert_eq!(inb["listen_port"], 443);
        assert_eq!(inb["users"][0]["flow"], "xtls-rprx-vision");
        assert_eq!(inb["tls"]["enabled"], true);
        assert_eq!(inb["tls"]["reality"]["private_key"], "PRIVKEY");
        assert_eq!(inb["tls"]["reality"]["short_id"][0], "SID1");
        assert_eq!(inb["tls"]["reality"]["handshake"]["server"], DEFAULT_SNI);
        assert_eq!(inb["tls"]["reality"]["handshake"]["server_port"], 443);
        // корень: log, outbound direct-out, route.final
        assert_eq!(json["log"]["level"], "info");
        assert_eq!(json["outbounds"][0]["type"], "direct");
        assert_eq!(json["outbounds"][0]["tag"], "direct-out");
        assert_eq!(json["route"]["final"], "direct-out");
        assert_eq!(json["route"]["auto_detect_interface"], true);
    }

    #[test]
    fn tls_protocols_get_self_signed_cert() {
        let cfg = generate_standalone_node(
            &[ib("naive", 8443), ib("trusttunnel", 8444), ib("mieru", 8445)],
            "",
        )
        .unwrap();
        let arr = serde_json::to_value(&cfg).unwrap()["inbounds"]
            .as_array()
            .unwrap()
            .clone();
        let naive = &arr[0];
        assert_eq!(naive["type"], "naive");
        assert_eq!(naive["network"], "tcp");
        assert_eq!(naive["tls"]["alpn"][0], "h2");
        let cert = naive["tls"]["certificate"].as_str().unwrap();
        assert!(cert.contains("BEGIN CERTIFICATE"), "автоген самоподписанного");
        assert!(naive["tls"]["key"].as_str().unwrap().contains("BEGIN PRIVATE KEY"));

        let tt = &arr[1];
        assert_eq!(tt["type"], "trusttunnel");
        assert!(tt["tls"]["certificate"].as_str().unwrap().contains("BEGIN"));

        let mieru = &arr[2];
        assert_eq!(mieru["type"], "mieru");
        assert_eq!(mieru["transport"], "TCP");
        assert!(mieru.get("tls").is_none(), "mieru без TLS");
    }

    #[test]
    fn mieru_transport_from_inbound() {
        let mut m = ib("mieru", 8445);
        m.mieru_transport = Some("UDP".into());
        let cfg = generate_standalone_node(&[m], "sni.example.com").unwrap();
        let inb = &serde_json::to_value(&cfg).unwrap()["inbounds"][0];
        assert_eq!(inb["transport"], "UDP");
    }

    #[test]
    fn frozen_protocol_falls_back_to_ws_shape() {
        // неизвестный/замороженный протокол — Go default: vless+ws
        let cfg = generate_standalone_node(&[ib("tuic", 443)], "").unwrap();
        let inb = &serde_json::to_value(&cfg).unwrap()["inbounds"][0];
        assert_eq!(inb["type"], "vless");
        assert_eq!(inb["transport"]["type"], "ws");
    }

    #[test]
    fn client_uris_match_go_shape() {
        let u = User {
            name: "alice".into(),
            naive_username: Some("nv".into()),
            naive_password: Some("p w".into()),
            mieru_username: Some("mu".into()),
            mieru_password: Some("mp".into()),
            awg_preshared_key: Some("PSK VALUE".into()),
            ..Default::default()
        };
        // vless-reality: url.Values сортировка алфавитная + flow/fp/sid/pbk
        let uri = build_client_uri(ClientUriParams {
            proto: "vless-reality",
            ip: "1.2.3.4",
            port: 443,
            uuid: "U",
            pub_key: "PBK",
            short_id: "SID",
            name: "x",
            user: Some(&u),
            sni: "",
        });
        assert_eq!(
            uri,
            "vless://U@1.2.3.4:443?flow=xtls-rprx-vision&fp=chrome&pbk=PBK&security=reality&sid=SID&sni=www.microsoft.com&type=tcp#alice"
        );
        // naive: пробел и @ в кредах процент-кодируются
        let uri = build_client_uri(ClientUriParams {
            proto: "naive",
            ip: "1.2.3.4",
            port: 8443,
            uuid: "",
            pub_key: "",
            short_id: "",
            name: "n",
            user: Some(&u),
            sni: "",
        });
        assert_eq!(
            uri,
            "naive+https://nv:p%20w@1.2.3.4:8443?padding=true&sni=www.microsoft.com#n"
        );
        let uri = build_client_uri(ClientUriParams {
            proto: "mieru",
            ip: "1.2.3.4",
            port: 8445,
            uuid: "",
            pub_key: "",
            short_id: "",
            name: "m",
            user: Some(&u),
            sni: "",
        });
        assert_eq!(uri, "mierus://mu:mp@1.2.3.4:8445?transport=TCP#m");
        let uri = build_client_uri(ClientUriParams {
            proto: "awg",
            ip: "1.2.3.4",
            port: 51820,
            uuid: "",
            pub_key: "PUB",
            short_id: "",
            name: "a",
            user: Some(&u),
            sni: "",
        });
        assert_eq!(uri, "awg://1.2.3.4:51820?pub=PUB&psk=PSK%20VALUE&mtu=1420");
        let uri = build_client_uri(ClientUriParams {
            proto: "trusttunnel",
            ip: "1.2.3.4",
            port: 8446,
            uuid: "",
            pub_key: "",
            short_id: "",
            name: "t",
            user: Some(&u),
            sni: "",
        });
        assert_eq!(
            uri,
            "tt://:t@1.2.3.4:8446?security=tls&sni=www.microsoft.com&alpn=h2#t".replace(":t@", ":@")
        );
    }

    #[test]
    fn apply_knowledge_and_gen_together() {
        // мини-интеграция: нода в сторе + инбаунд → рендер и URI сходятся
        let mut sf = StoreFile::new();
        sf.node_infos.0.push(NodeInfo {
            host: Host { id: "n1".into(), ..Default::default() },
            inbounds: crate::model::List(vec![ib("vless-reality", 443)]),
            ..Default::default()
        });
        let node = &sf.node_infos[0];
        let cfg = generate_standalone_node(&node.inbounds, "").unwrap();
        let inb = &serde_json::to_value(&cfg).unwrap()["inbounds"][0];
        assert_eq!(inb["tls"]["reality"]["private_key"], "PRIVKEY");
        let (priv_b64, pub_b64) = crate::crypto::wg_keypair();
        let uri = build_client_uri(ClientUriParams {
            proto: "vless-reality",
            ip: "5.6.7.8",
            port: 443,
            uuid: "UUID-1",
            pub_key: &pub_b64,
            short_id: "SID1",
            name: "user",
            user: None,
            sni: "",
        });
        assert!(uri.starts_with("vless://UUID-1@5.6.7.8:443?"));
        assert!(uri.contains(&format!("pbk={pub_b64}")));
        assert!(uri.contains("sid=SID1"));
        let _ = priv_b64;
    }

    // ─── Срез 3: per-user / TUN-overlay / routing / merged ───────────────────

    fn user(id: &str, name: &str, uuid: &str) -> User {
        User {
            id: id.into(),
            name: name.into(),
            active: true,
            vless_uuid: Some(uuid.into()),
            ..Default::default()
        }
    }

    #[test]
    fn vless_multi_user_shared_first_then_per_client() {
        let ib = NodeInbound {
            protocol: "vless-reality".into(),
            port: 443,
            uuid: Some("SHARED".into()),
            server_priv_key: Some("PRIV".into()),
            short_id: Some("SID".into()),
            tag: Some("shop".into()),
            ..Default::default()
        };
        let users = vec![
            user("u1", "alice", "uuid-alice"),
            user("u2", "bob", "uuid-bob"),
            // дубль shared-UUID — не должен задвоиться
            user("u3", "dup", "SHARED"),
            user("u4", "off", "uuid-off"),
        ];
        let mut off = user("u4", "off", "uuid-off");
        off.active = false;

        let mut map = HashMap::new();
        map.insert("shop".to_string(), vec![&users[0], &users[1], &users[2]]);
        let users_slice = map.get("shop").unwrap().clone();

        let v = build_standalone_inout(&ib, "shop", &users_slice, "").unwrap();
        let inb = v.as_object().unwrap();
        let arr = inb["users"].as_array().unwrap();
        assert_eq!(arr.len(), 3, "shared + alice + bob");
        assert_eq!(arr[0]["uuid"], "SHARED");
        assert_eq!(arr[0]["name"], "user");
        assert_eq!(arr[1]["uuid"], "uuid-alice");
        assert_eq!(arr[1]["name"], "alice");
        assert_eq!(arr[2]["uuid"], "uuid-bob");
        assert_eq!(arr[2]["name"], "bob");
        // все с flow vision
        assert!(arr.iter().all(|u| u["flow"] == "xtls-rprx-vision"));
        let _ = off;
    }

    #[tokio::test]
    async fn merged_node_awg_tun_overlay_and_users() {
        let mut sf = StoreFile::new();
        sf.node_infos.0.push(NodeInfo {
            host: Host { id: "n1".into(), addr: "n1:22".into(), ..Default::default() },
            inbounds: crate::model::List(vec![
                NodeInbound {
                    protocol: "awg".into(),
                    port: 51820,
                    tag: Some("awg0-entry".into()),
                    ..Default::default()
                },
                NodeInbound {
                    protocol: "vless-reality".into(),
                    port: 443,
                    uuid: Some("SHARED".into()),
                    server_priv_key: Some("PRIV".into()),
                    short_id: Some("SID".into()),
                    tag: Some("shop".into()),
                    for_users: crate::model::List(vec!["u1".into()]),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        });
        let users = vec![user("u1", "alice", "uuid-alice"), user("u2", "bob", "uuid-bob")];
        let plan = RoutingPlan {
            direct_geoip: vec!["ru".into()],
            block_geosite: vec!["category-ads".into()],
            ..Default::default()
        };
        let node = &sf.node_infos[0];
        let cfg = generate_merged_node(node, &users, &[], &plan, "").unwrap();
        let json = serde_json::to_value(&cfg).unwrap();

        // TUN-overlay для kernel AWG: один tun-in, stack mixed, include awg0
        let inb = json["inbounds"].as_array().unwrap();
        assert_eq!(inb.len(), 2, "vless + tun (AWG в sing-box пуст)");
        let tun = &inb[1];
        assert_eq!(tun["type"], "tun");
        assert_eq!(tun["tag"], "tun-in");
        assert_eq!(tun["interface_name"], "sing-box-tun");
        assert_eq!(tun["address"][0], "172.16.250.1/30");
        assert_eq!(tun["mtu"], 1200);
        assert_eq!(tun["stack"], "mixed");
        assert_eq!(tun["auto_route"], true);
        assert_eq!(tun["auto_redirect"], false);
        assert_eq!(tun["include_interface"][0], "awg0");

        // vless инбаунд с per-user: for_users=[u1] → только alice после shared
        let vless = &inb[0];
        let vu = vless["users"].as_array().unwrap();
        assert_eq!(vu.len(), 2);
        assert_eq!(vu[1]["uuid"], "uuid-alice");

        // outbounds: direct-out + direct (overlay) + block (plan)
        let obs = json["outbounds"].as_array().unwrap();
        let tags: Vec<&str> = obs.iter().filter_map(|o| o["tag"].as_str()).collect();
        assert!(tags.contains(&"direct-out"));
        assert!(tags.contains(&"direct"));
        assert!(tags.contains(&"block"));

        // route: plan-правила (geoip ru direct) + overlay-правила в конце
        let rules = json["route"]["rules"].as_array().unwrap();
        assert_eq!(rules[0]["rule_set"][0], "geoip-ru");
        assert_eq!(rules[0]["outbound"], "direct-out");
        assert!(rules.iter().any(|r| r["action"] == "sniff"));
        assert!(rules.iter().any(|r| r["action"] == "hijack-dns"));
        assert!(rules.iter().any(|r| r["inbound"][0] == "tun-in" && r["outbound"] == "direct"));
        // rule_set URL: geoip-префикс → sing-geoip
        let rs = json["route"]["rule_set"].as_array().unwrap();
        assert_eq!(rs[0]["url"], format!("{RULESET_GEOIP_URL}/geoip-ru.srs"));
        // DNS для standalone merged-рендера не emitится (Go: gate AB_ROUTE_DNS;
        // detour на "пустой" direct-out sing-box 1.13 отвергает — живой баг n1)
        assert!(json["dns"].is_null(), "dns: {:?}", json["dns"]);
    }

    #[test]
    fn tun_overlay_balancer_and_forward() {
        // два exit-интерфейса + балансер → fallback group
        let (inb, obs, rules) = build_awg_tun_overlay(AwgTunOverlayParams {
            include_interfaces: vec![],
            exit_interfaces: vec!["awg-exit-n1".into(), "awg-exit-n2".into()],
            balancer_tag: "awg-balancer",
            forward_outbound: "",
            auto_redirect: None,
        });
        assert_eq!(inb[0]["include_interface"][0], "awg0", "пусто → дефолт awg0");
        let tags: Vec<&str> = obs.iter().filter_map(|o| o["tag"].as_str()).collect();
        assert!(tags.contains(&"direct"));
        assert!(tags.contains(&"direct-awg-exit-n1"));
        assert!(tags.contains(&"direct-awg-exit-n2"));
        assert!(tags.contains(&"awg-balancer"));
        let fb = obs.iter().find(|o| o["tag"] == "awg-balancer").unwrap();
        assert_eq!(fb["type"], "fallback");
        assert_eq!(fb["outbounds"][0], "direct-awg-exit-n1");
        assert_eq!(fb["blacklist_timeout"], "30s");
        assert!(rules.iter().any(|r| r.outbound.as_deref() == Some("awg-balancer")));

        // forward приоритетнее балансера
        let (_, _, rules2) = build_awg_tun_overlay(AwgTunOverlayParams {
            include_interfaces: vec![],
            exit_interfaces: vec!["awg-exit-n1".into()],
            balancer_tag: "b",
            forward_outbound: "chain-out",
            auto_redirect: None,
        });
        assert!(rules2.iter().any(|r| r.outbound.as_deref() == Some("chain-out")));
    }

    #[test]
    fn routing_plan_urls_and_block() {
        let plan = RoutingPlan {
            direct_geoip: vec!["ir".into()],
            direct_geosite: vec!["category-gov-ru".into()],
            direct_domains: vec![".ru".into()],
            block_geosite: vec!["category-ads".into()],
            ..Default::default()
        };
        let s = build_routing_section(&plan, "direct-out");
        assert_eq!(s.rules.len(), 4);
        assert_eq!(s.rules[0].rule_set[0], "geoip-ir");
        assert_eq!(s.rules[1].rule_set[0], "category-gov-ru");
        assert_eq!(s.rules[2].domain_suffix[0], ".ru");
        assert_eq!(s.rules[3].outbound.as_deref(), Some("block"));
        let urls: Vec<&str> = s.rule_set.iter().filter_map(|r| r.url.as_deref()).collect();
        assert!(urls.contains(&format!("{RULESET_GEOIP_URL}/geoip-ir.srs").as_str()));
        assert!(urls.contains(&format!("{RULESET_GEOSITE_URL}/geosite-category-ads.srs").as_str()));
        // detour + interval как в Go
        assert!(s.rule_set.iter().all(|r| r.download_detour.as_deref() == Some("direct-out")));
        assert!(s.rule_set.iter().all(|r| r.update_interval.as_deref() == Some("24h")));
        assert_eq!(s.default_domain_resolver.as_deref(), Some("dns-direct"));
    }

    #[test]
    fn mtproxy_secret_and_node_inbound() {
        assert_eq!(
            mtproxy_full_secret("00112233445566778899aabbccddeeff", "disk.yandex.ru"),
            format!("ee00112233445566778899aabbccddeeff{}", hex_lower(b"disk.yandex.ru"))
        );
        let v = build_mtproxy_node_inbound(
            "mt",
            2053,
            &[("alice".into(), "00112233445566778899aabbccddeeff".into(), "disk.yandex.ru".into())],
        );
        assert_eq!(v["type"], "mtproxy");
        assert_eq!(v["users"][0]["secret"].as_str().unwrap().starts_with("ee0011"), true);
    }

    fn hex_lower(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }
}

//! awg.rs — порт AWG-рендеров (срез 1 шага 5, roadmap v2):
//!   - awg_server.go: RenderServerAWGConf / writeAmneziaConfLines /
//!     writeAWG3ConfLines / writeCPSPostUp / RenderExitAWGConf;
//!   - clientconfig.go: renderAWGQuickConf (клиентский .conf);
//!   - тип AmneziaOptions (internal/singbox/config) + AWGObfsMaterial (awg_cps.go).
//!
//! Ключевые инварианты (нельзя нарушать — ломают awg-quick на ноде):
//!   - amnezia-блок ТОЛЬКО в [Interface], ДО [Peer];
//!   - Itime не пишется никогда (setconf и UAPI его отвергают);
//!   - I1-I5 (CPS) — только у ИНИЦИАТОРА; сервер conf их не пишет
//!     (kernel 6.12 setconf отвергает), клиент-инициатор получает их
//!     через PostUp `awg set` (exit-links) или в тело client .conf (приложения).
//!   - S3/S4 — только AWG >= 2 (1.5-сервер их отвергает).
//! Golden-векторы сняты с Go-рендера (cmd/abgolden2, см. тесты).

// API для шагов 6-7 (applier/подписки) пока не вызывается из бинара.
#![allow(dead_code)]

use crate::model::awg_version::{awg_version_at_least, AWG_VERSION_2, AWG_VERSION_3};
#[cfg(test)]
use crate::model::awg_version::AWG_VERSION_1X;
use crate::model::s;
use base64::engine::general_purpose::STANDARD as B64_STD;
use base64::Engine;
use serde::{Deserialize, Serialize};

// ─── Типы ────────────────────────────────────────────────────────────────────

/// Obfuscation-блок amnezia (internal/singbox/config AmneziaOptions).
/// holder/source-структура: в JSON sing-box endpoint поля копируются FLAT
/// (не nested `amnezia:{}` — amnezia-box 1.14 поле убрал). ITime — Go json:"-"
/// (никогда не сериализуется) → #[serde(skip)].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AmneziaOptions {
    pub jc: i32,
    pub jmin: i32,
    pub jmax: i32,
    pub s1: i32,
    pub s2: i32,
    pub s3: i32,
    pub s4: i32,
    pub h1: String,
    pub h2: String,
    pub h3: String,
    pub h4: String,
    pub i1: String,
    pub i2: String,
    pub i3: String,
    pub i4: String,
    pub i5: String,
    /// Только для awg-quick пути; sing-box/amnezia-box отвергают "itime".
    #[serde(skip)]
    pub itime: Option<String>,
}

/// CPS/AWG3 материал (awg_cps.go AWGObfsMaterial). I1-I5 — сырые захваченные
/// пакеты (строковая форма собирается отдельно); HPK персистится hex.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AwgObfsMaterial {
    pub i1: Vec<u8>,
    pub i2: Vec<u8>,
    pub i3: Vec<u8>,
    pub i4: Vec<u8>,
    pub i5: Vec<u8>,
    pub h1: String,
    pub h2: String,
    pub h3: String,
    pub h4: String,
    /// "quic" | "sip" | "dns" | "none"
    pub mimicry_profile: String,
    pub cps_level: i32,
    pub awg3_mode: bool,
    pub header_protection_key: String,
    pub content_padding_addition: String,
    pub rekey_after_time: String,
    pub random_trailers: bool,
    pub disable_cookies: bool,
}

/// HPK hex(32 байта) → base64 (как WG-ключ). Порт awg3HPKHexToBase64.
pub fn awg3_hpk_hex_to_base64(hex_key: &str) -> Option<String> {
    if hex_key.len() != 64 || !hex_key.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let bytes: Vec<u8> = (0..32)
        .map(|i| u8::from_str_radix(&hex_key[i * 2..i * 2 + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    Some(B64_STD.encode(bytes))
}

// ─── Серверный awg0.conf ─────────────────────────────────────────────────────

/// Один [Peer] серверного conf: pub юзера + его туннельный IP (AllowedIPs —
/// он же ключ per-client маршрута source_ip_cidr).
#[derive(Debug, Clone, Default)]
pub struct AwgServerPeer {
    pub public_key: String,
    pub allowed_ips: String,
    pub preshared_key: String,
}

/// Параметры kernel awg0.conf (Go: AWGServerConfParams).
#[derive(Debug, Clone, Default)]
pub struct AwgServerConfParams<'a> {
    pub server_private_key: String,
    pub listen_port: i32,
    /// "10.8.0.1/24" (chain entry) / "10.9.0.1/24" (transit). Пусто → дефолт.
    pub tunnel_address: String,
    /// 0 → 1420.
    pub mtu: i32,
    pub amnezia: Option<&'a AmneziaOptions>,
    /// "1.5"/"2"/"3" — гейт S3/S4. Пусто → "2".
    pub awg_version: String,
    /// AWG3 HPK/CPM/RAT для kernel-рендера v3 (PR #192 kernel нативно парсит).
    pub awg3: Option<&'a AwgObfsMaterial>,
    pub peers: Vec<AwgServerPeer>,
    /// TUN-overlay интерфейс (sing-box include_interface); пусто = без PostUp.
    pub tun_interface: String,
    /// awg0/awg1/...; пусто → awg0.
    pub interface_name: String,
}

/// RenderServerAWGConf: kernel awg-quick .conf сервера. Порт байт-в-байт
/// (проверен golden-вектором Go).
pub fn render_server_awg_conf(p: AwgServerConfParams) -> String {
    let tunnel = if p.tunnel_address.is_empty() {
        "10.8.0.1/24"
    } else {
        &p.tunnel_address
    };
    let mtu = if p.mtu == 0 { 1420 } else { p.mtu };
    let iface = if p.interface_name.is_empty() {
        "awg0"
    } else {
        &p.interface_name
    };

    let mut b = String::from("[Interface]\n");
    b.push_str(&format!("Address = {tunnel}\n"));
    if p.listen_port > 0 {
        b.push_str(&format!("ListenPort = {}\n", p.listen_port));
    }
    b.push_str(&format!("PrivateKey = {}\n", p.server_private_key));
    b.push_str(&format!("MTU = {mtu}\n"));

    if let Some(a) = p.amnezia {
        write_amnezia_conf_lines(&mut b, a, false, &p.awg_version);
    }
    if let Some(m) = p.awg3 {
        if !m.header_protection_key.is_empty() {
            write_awg3_conf_lines_kernel(&mut b, m);
        }
    }

    if !p.tun_interface.is_empty() {
        let tun = &p.tun_interface;
        b.push_str(&format!(
            "PostUp = echo 1 > /proc/sys/net/ipv4/ip_forward; \
             sysctl -w net.ipv4.conf.{iface}.rp_filter=0 2>/dev/null; \
             iptables -C FORWARD -i {iface} -o {tun} -j ACCEPT 2>/dev/null || iptables -A FORWARD -i {iface} -o {tun} -j ACCEPT; \
             iptables -C FORWARD -i {tun} -o {iface} -j ACCEPT 2>/dev/null || iptables -A FORWARD -i {tun} -o {iface} -j ACCEPT\n"
        ));
        b.push_str(&format!(
            "PostDown = iptables -D FORWARD -i {iface} -o {tun} -j ACCEPT 2>/dev/null || true; \
             iptables -D FORWARD -i {tun} -o {iface} -j ACCEPT 2>/dev/null || true\n"
        ));
    }

    for peer in &p.peers {
        if peer.public_key.is_empty() {
            continue; // некреденцированного юзера не эмитим (битый [Peer] хуже пропуска)
        }
        b.push_str("\n[Peer]\n");
        b.push_str(&format!("PublicKey = {}\n", peer.public_key));
        if !peer.preshared_key.is_empty() {
            b.push_str(&format!("PresharedKey = {}\n", peer.preshared_key));
        }
        let allowed = if peer.allowed_ips.is_empty() {
            "10.8.0.2/32"
        } else {
            &peer.allowed_ips
        };
        b.push_str(&format!("AllowedIPs = {allowed}\n"));
    }
    b
}

/// Jc/Jmin/Jmax/S1-S4/H1-H4 (+I1-I5 у инициатора) в [Interface] в порядке
/// awg-quick/awg setconf. Itime не пишется никогда.
fn write_amnezia_conf_lines(b: &mut String, a: &AmneziaOptions, include_cps: bool, version: &str) {
    let version = if version.is_empty() { AWG_VERSION_2 } else { version };
    b.push_str(&format!("Jc = {}\n", a.jc));
    b.push_str(&format!("Jmin = {}\n", a.jmin));
    b.push_str(&format!("Jmax = {}\n", a.jmax));
    b.push_str(&format!("S1 = {}\n", a.s1));
    b.push_str(&format!("S2 = {}\n", a.s2));
    // S3/S4 — AWG 2.0+; awg-quick 1.x их отвергает.
    if awg_version_at_least(version, AWG_VERSION_2) {
        b.push_str(&format!("S3 = {}\n", a.s3));
        b.push_str(&format!("S4 = {}\n", a.s4));
    }
    if !a.h1.is_empty() {
        b.push_str(&format!("H1 = {}\n", a.h1));
        b.push_str(&format!("H2 = {}\n", a.h2));
        b.push_str(&format!("H3 = {}\n", a.h3));
        b.push_str(&format!("H4 = {}\n", a.h4));
    }
    if include_cps && !a.i1.is_empty() {
        b.push_str(&format!("I1 = {}\n", a.i1));
        b.push_str(&format!("I2 = {}\n", a.i2));
        b.push_str(&format!("I3 = {}\n", a.i3));
        b.push_str(&format!("I4 = {}\n", a.i4));
        b.push_str(&format!("I5 = {}\n", a.i5));
    }
}

/// AWG3 в kernel conf: HPK hex→base64 (awg-quick ждёт форму WG-ключа),
/// CPM/RAT — "lo-hi" диапазоны, RandomTrailers/DisableCookies = on.
/// Битый HPK → не эмитим ничего (malformed ключ уронил бы весь conf).
fn write_awg3_conf_lines_kernel(b: &mut String, m: &AwgObfsMaterial) {
    let Some(hpk) = awg3_hpk_hex_to_base64(&m.header_protection_key) else {
        return;
    };
    b.push_str(&format!("HeaderProtectionKey = {hpk}\n"));
    if !m.content_padding_addition.is_empty() {
        b.push_str(&format!("ContentPaddingAddition = {}\n", m.content_padding_addition));
    }
    if !m.rekey_after_time.is_empty() {
        b.push_str(&format!("RekeyAfterTime = {}\n", m.rekey_after_time));
    }
    if m.random_trailers {
        b.push_str("RandomTrailers = on\n");
    }
    if m.disable_cookies {
        b.push_str("DisableCookies = on\n");
    }
}

/// PostUp `awg set <iface> i1..i5` — CPS декой для ИНИЦИАТОРА под awg-quick
/// (exit-link клиент). Значения в двойных кавычках (теги с пробелами "<b 0x..>").
fn write_cps_post_up(b: &mut String, iface: &str, a: &AmneziaOptions) {
    if a.i1.is_empty() {
        return;
    }
    b.push_str(&format!(
        "; awg set {iface} i1 \"{}\" i2 \"{}\" i3 \"{}\" i4 \"{}\" i5 \"{}\"",
        a.i1, a.i2, a.i3, a.i4, a.i5
    ));
}

// ─── Клиентский .conf (renderAWGQuickConf) ───────────────────────────────────

/// Параметры клиентского AWG .conf. Упрощение против Go: preset уже свёрстан
/// в AmneziaOptions вызывающим (BuildAWGAmnezia — на шаге пресетов 5b).
pub struct ClientAwgConfParams<'a> {
    pub host: String,
    pub port: i32,
    pub client_priv: String,
    pub server_pub: String,
    pub address: String,
    pub amnezia: Option<&'a AmneziaOptions>,
    pub material: Option<&'a AwgObfsMaterial>,
    /// Пусто → "2".
    pub version: String,
    pub psk: String,
}

/// Клиентский awg-quick/app .conf. Порт renderAWGQuickConf.
pub fn render_client_awg_conf(p: ClientAwgConfParams) -> String {
    let version = if p.version.is_empty() { AWG_VERSION_2 } else { &p.version };
    let address = if p.address.is_empty() { "10.8.0.2/24" } else { &p.address };
    let client_priv = if p.client_priv.is_empty() {
        "CLIENT_PRIVATE_KEY_HERE"
    } else {
        &p.client_priv
    };
    let server_pub = if p.server_pub.is_empty() {
        "SERVER_PUBLIC_KEY_HERE"
    } else {
        &p.server_pub
    };

    let mut b = String::from("[Interface]\n");
    b.push_str(&format!("Address = {address}\n"));
    b.push_str(&format!("PrivateKey = {client_priv}\n"));
    b.push_str("MTU = 1420\n");

    if let Some(amn) = p.amnezia {
        b.push_str(&format!("Jc = {}\n", amn.jc));
        b.push_str(&format!("Jmin = {}\n", amn.jmin));
        b.push_str(&format!("Jmax = {}\n", amn.jmax));
        b.push_str(&format!("S1 = {}\n", amn.s1));
        b.push_str(&format!("S2 = {}\n", amn.s2));
        if awg_version_at_least(version, AWG_VERSION_2) {
            b.push_str(&format!("S3 = {}\n", amn.s3));
            b.push_str(&format!("S4 = {}\n", amn.s4));
        }
        b.push_str(&format!("H1 = {}\n", amn.h1));
        b.push_str(&format!("H2 = {}\n", amn.h2));
        b.push_str(&format!("H3 = {}\n", amn.h3));
        b.push_str(&format!("H4 = {}\n", amn.h4));
        if !amn.i1.is_empty() && awg_version_at_least(version, AWG_VERSION_2) {
            b.push_str(&format!("I1 = {}\n", amn.i1));
            b.push_str(&format!("I2 = {}\n", amn.i2));
            b.push_str(&format!("I3 = {}\n", amn.i3));
            b.push_str(&format!("I4 = {}\n", amn.i4));
            b.push_str(&format!("I5 = {}\n", amn.i5));
        }
        // Itime — намеренно НЕ пишем (setconf отвергает).

        // AWG3 inline: клиентское приложение читает HPK в HEX (в отличие от
        // kernel conf, где hex→base64). Гейт: AWG3Mode && HPK && version>=3.
        if let Some(m) = p.material {
            if m.awg3_mode
                && !m.header_protection_key.is_empty()
                && awg_version_at_least(version, AWG_VERSION_3)
            {
                b.push_str(&format!("HeaderProtectionKey = {}\n", m.header_protection_key));
                if !m.content_padding_addition.is_empty() {
                    b.push_str(&format!(
                        "ContentPaddingAddition = {}\n",
                        m.content_padding_addition
                    ));
                }
                if !m.rekey_after_time.is_empty() {
                    b.push_str(&format!("RekeyAfterTime = {}\n", m.rekey_after_time));
                }
                if m.random_trailers {
                    b.push_str("RandomTrailers = on\n");
                }
                if m.disable_cookies {
                    b.push_str("DisableCookies = on\n");
                }
            }
        }
    }

    b.push_str("\n[Peer]\n");
    b.push_str(&format!("PublicKey = {server_pub}\n"));
    if !p.psk.is_empty() {
        b.push_str(&format!("PresharedKey = {}\n", p.psk));
    }
    b.push_str("AllowedIPs = 0.0.0.0/0, ::/0\n");
    b.push_str(&format!("Endpoint = {}:{}\n", p.host, p.port));
    b.push_str("PersistentKeepalive = 25\n");
    b
}

// ─── Exit-links (мульти-exit балансер) ───────────────────────────────────────

fn split_host_port(s: &str) -> (String, i32) {
    if let Some((h, p)) = s.rsplit_once(':') {
        if !h.is_empty() {
            if let Ok(port) = p.parse::<i32>() {
                return (h.to_string(), port);
            }
        }
    }
    (String::new(), 0)
}

/// Балансерная сторона awg-exit-nX.conf — клиентский туннель к exit-серверу.
/// Table = off КРИТИЧНО: без него awg-quick ставит default route через
/// туннель (AllowedIPs 0.0.0.0/0) и захватывает SSH — лок-аут VPS. Маршрутизацию
/// делает sing-box bind_interface.
pub struct ExitClientConfParams<'a> {
    /// Документационный (имя даёт filename); пусто → awg-exit-n0 в PostUp.
    pub interface_name: String,
    pub client_private_key: String,
    /// Пусто → 10.10.0.2/32.
    pub client_address: String,
    /// 0 = omit (awg-quick выберет сам).
    pub client_listen_port: i32,
    /// 0 → 1280.
    pub mtu: i32,
    pub exit_public_key: String,
    /// "host:port"; без порта → Endpoint не пишется.
    pub exit_endpoint: String,
    pub amnezia: Option<&'a AmneziaOptions>,
}

pub fn render_exit_awg_conf(p: ExitClientConfParams) -> String {
    let address = if p.client_address.is_empty() { "10.10.0.2/32" } else { &p.client_address };
    let mtu = if p.mtu == 0 { 1280 } else { p.mtu };
    let iface = if p.interface_name.is_empty() { "awg-exit-n0" } else { &p.interface_name };

    let mut b = String::from("[Interface]\n");
    b.push_str(&format!("Address = {address}\n"));
    b.push_str("Table = off\n");
    if p.client_listen_port > 0 {
        b.push_str(&format!("ListenPort = {}\n", p.client_listen_port));
    }
    b.push_str(&format!("PrivateKey = {}\n", p.client_private_key));
    b.push_str(&format!("MTU = {mtu}\n"));
    if let Some(a) = &p.amnezia {
        write_amnezia_conf_lines(&mut b, a, false, AWG_VERSION_2);
    }
    // rp_filter=0 КРИТИЧНО для egress балансера (live-verified 2026-07-04).
    b.push_str(&format!(
        "PostUp = sysctl -w net.ipv4.conf.{iface}.rp_filter=0 2>/dev/null"
    ));
    if let Some(a) = &p.amnezia {
        write_cps_post_up(&mut b, iface, a);
    }
    b.push('\n');

    b.push_str("\n[Peer]\n");
    b.push_str(&format!("PublicKey = {}\n", p.exit_public_key));
    let (host, port) = split_host_port(&p.exit_endpoint);
    if !host.is_empty() {
        b.push_str(&format!("Endpoint = {host}:{port}\n"));
    }
    b.push_str("AllowedIPs = 0.0.0.0/0, ::/0\n");
    b.push_str("PersistentKeepalive = 25\n");
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amn() -> AmneziaOptions {
        AmneziaOptions {
            jc: 4,
            jmin: 40,
            jmax: 70,
            s1: 15,
            s2: 25,
            s3: 35,
            s4: 45,
            h1: "111".into(),
            h2: "222".into(),
            h3: "333".into(),
            h4: "444".into(),
            ..Default::default()
        }
    }

    /// Golden с Go (cmd/abgolden2 → RenderServerAWGConf, генератор удалён).
    #[test]
    fn golden_server_conf_from_go() {
        let a = amn();
        let out = render_server_awg_conf(AwgServerConfParams {
            server_private_key: "8KxWByCSKmWCoXnv1ntFoIYmUZ4ihtG7D7eyzcTqbGg=".into(),
            listen_port: 51820,
            tunnel_address: "10.8.0.1/24".into(),
            mtu: 1420,
            amnezia: Some(&a),
            awg_version: "2".into(),
            awg3: None,
            peers: vec![
                AwgServerPeer { public_key: "PEER1PUB".into(), allowed_ips: "10.8.0.2/32".into(), preshared_key: String::new() },
                AwgServerPeer { public_key: "PEER2PUB".into(), allowed_ips: "10.8.0.3/32".into(), preshared_key: "PSK2".into() },
            ],
            tun_interface: "tun0".into(),
            interface_name: "awg0".into(),
        });
        assert_eq!(out, "[Interface]\n\
            Address = 10.8.0.1/24\n\
            ListenPort = 51820\n\
            PrivateKey = 8KxWByCSKmWCoXnv1ntFoIYmUZ4ihtG7D7eyzcTqbGg=\n\
            MTU = 1420\n\
            Jc = 4\n\
            Jmin = 40\n\
            Jmax = 70\n\
            S1 = 15\n\
            S2 = 25\n\
            S3 = 35\n\
            S4 = 45\n\
            H1 = 111\n\
            H2 = 222\n\
            H3 = 333\n\
            H4 = 444\n\
            PostUp = echo 1 > /proc/sys/net/ipv4/ip_forward; sysctl -w net.ipv4.conf.awg0.rp_filter=0 2>/dev/null; iptables -C FORWARD -i awg0 -o tun0 -j ACCEPT 2>/dev/null || iptables -A FORWARD -i awg0 -o tun0 -j ACCEPT; iptables -C FORWARD -i tun0 -o awg0 -j ACCEPT 2>/dev/null || iptables -A FORWARD -i tun0 -o awg0 -j ACCEPT\n\
            PostDown = iptables -D FORWARD -i awg0 -o tun0 -j ACCEPT 2>/dev/null || true; iptables -D FORWARD -i tun0 -o awg0 -j ACCEPT 2>/dev/null || true\n\
            \n\
            [Peer]\n\
            PublicKey = PEER1PUB\n\
            AllowedIPs = 10.8.0.2/32\n\
            \n\
            [Peer]\n\
            PublicKey = PEER2PUB\n\
            PresharedKey = PSK2\n\
            AllowedIPs = 10.8.0.3/32\n");
    }

    #[test]
    fn version_gates_s34_and_cps() {
        let mut a = amn();
        a.i1 = "<b 0xC3>".into();
        a.i2 = "I2".into();
        a.i3 = "I3".into();
        a.i4 = "I4".into();
        a.i5 = "I5".into();
        let mut b = String::new();
        write_amnezia_conf_lines(&mut b, &a, true, AWG_VERSION_2);
        assert!(b.contains("S3 = 35"));
        assert!(b.contains("I1 = <b 0xC3>"));

        let mut b15 = String::new();
        write_amnezia_conf_lines(&mut b15, &a, true, AWG_VERSION_1X);
        assert!(!b15.contains("S3 ="), "1.5 не знает S3/S4");
        // Go-поведение: в общем писателе CPS гейтится только include_cps,
        // version-гейт I1-I5 сидит в клиентском рендере.
        assert!(b15.contains("I1 ="));
        assert!(b15.contains("S1 = 15") && b15.contains("H1 = 111"));
    }

    #[test]
    fn server_never_writes_cps_or_itime() {
        let mut a = amn();
        a.i1 = "I1TAG".into();
        a.itime = Some("15".into());
        let out = render_server_awg_conf(AwgServerConfParams {
            server_private_key: "K".into(),
            listen_port: 51820,
            tunnel_address: "10.8.0.1/24".into(),
            mtu: 0,
            amnezia: Some(&a),
            awg_version: "2".into(),
            awg3: None,
            peers: vec![],
            tun_interface: String::new(),
            interface_name: String::new(),
        });
        assert!(!out.contains("I1"), "сервер — responder, CPS не пишутся");
        assert!(!out.contains("Itime"), "Itime ломает awg setconf");
        assert!(out.contains("MTU = 1420"), "дефолт MTU");
        assert!(out.contains("Address = 10.8.0.1/24"), "дефолт туннеля");
    }

    #[test]
    fn awg3_kernel_conf_hpk_hex_to_base64() {
        let m = AwgObfsMaterial {
            awg3_mode: true,
            // 32 байта 0xFF → base64 "/////w==" (padding), nopad "/////"
            header_protection_key: "f".repeat(64),
            content_padding_addition: "10-20".into(),
            rekey_after_time: "0-3600".into(),
            random_trailers: true,
            disable_cookies: true,
            ..Default::default()
        };
        let out = render_server_awg_conf(AwgServerConfParams {
            server_private_key: "K".into(),
            listen_port: 51820,
            tunnel_address: String::new(),
            mtu: 1420,
            amnezia: None,
            awg_version: "3".into(),
            awg3: Some(&m),
            peers: vec![],
            tun_interface: String::new(),
            interface_name: String::new(),
        });
        assert!(out.contains("HeaderProtectionKey = "), "HPK обязан быть");
        assert!(!out.contains("HeaderProtectionKey = ff"), "не hex в kernel conf");
        assert!(out.contains("ContentPaddingAddition = 10-20"));
        assert!(out.contains("RekeyAfterTime = 0-3600"));
        assert!(out.contains("RandomTrailers = on"));
        assert!(out.contains("DisableCookies = on"));
    }

    #[test]
    fn awg3_bad_hpk_emits_nothing() {
        let m = AwgObfsMaterial {
            awg3_mode: true,
            header_protection_key: "not-hex".into(),
            ..Default::default()
        };
        assert_eq!(awg3_hpk_hex_to_base64(&m.header_protection_key), None);
        let out = render_server_awg_conf(AwgServerConfParams {
            server_private_key: "K".into(),
            listen_port: 51820,
            tunnel_address: String::new(),
            mtu: 1420,
            amnezia: None,
            awg_version: "3".into(),
            awg3: Some(&m),
            peers: vec![],
            tun_interface: String::new(),
            interface_name: String::new(),
        });
        assert!(!out.contains("HeaderProtectionKey"));
    }

    #[test]
    fn client_conf_shapes() {
        let a = amn();
        let out = render_client_awg_conf(ClientAwgConfParams {
            host: "n1.example.com".into(),
            port: 51820,
            client_priv: String::new(),
            server_pub: String::new(),
            address: String::new(),
            amnezia: Some(&a),
            material: None,
            version: String::new(),
            psk: String::new(),
        });
        assert!(out.contains("PrivateKey = CLIENT_PRIVATE_KEY_HERE"));
        assert!(out.contains("PublicKey = SERVER_PUBLIC_KEY_HERE"));
        assert!(out.contains("Address = 10.8.0.2/24"));
        assert!(out.contains("MTU = 1420"));
        assert!(out.contains("AllowedIPs = 0.0.0.0/0, ::/0"));
        assert!(out.contains("Endpoint = n1.example.com:51820"));
        assert!(out.contains("PersistentKeepalive = 25"));
        assert!(out.contains("S3 = 35"), "v2 клиенту S3/S4 пишутся");
    }

    #[test]
    fn client_conf_15_omits_new_fields() {
        let a = amn();
        let mut m = AwgObfsMaterial {
            awg3_mode: true,
            header_protection_key: "ab".repeat(32),
            ..Default::default()
        };
        let out = render_client_awg_conf(ClientAwgConfParams {
            host: "h".into(),
            port: 51820,
            client_priv: "P".into(),
            server_pub: "S".into(),
            address: "10.8.0.5/32".into(),
            amnezia: Some(&a),
            material: Some(&m),
            version: AWG_VERSION_1X.into(),
            psk: "PSK".into(),
        });
        assert!(!out.contains("S3 ="));
        assert!(!out.contains("I1 ="));
        assert!(!out.contains("HeaderProtectionKey"), "AWG3 гейт version>=3");
        assert!(out.contains("PresharedKey = PSK"));
        assert!(out.contains("Address = 10.8.0.5/32"));

        // v3 клиент: HPK inline В HEX (приложение читает hex)
        m.header_protection_key = "ab".repeat(32);
        let out3 = render_client_awg_conf(ClientAwgConfParams {
            host: "h".into(),
            port: 51820,
            client_priv: "P".into(),
            server_pub: "S".into(),
            address: String::new(),
            amnezia: Some(&a),
            material: Some(&m),
            version: AWG_VERSION_3.into(),
            psk: String::new(),
        });
        assert!(out3.contains("HeaderProtectionKey = abab"));
    }

    #[test]
    fn exit_conf_table_off_and_cps_postup() {
        let mut a = amn();
        a.i1 = "<b 0xC3>".into();
        let out = render_exit_awg_conf(ExitClientConfParams {
            interface_name: "awg-exit-n1".into(),
            client_private_key: "PRIV".into(),
            client_address: String::new(),
            client_listen_port: 0,
            mtu: 0,
            exit_public_key: "EXITPUB".into(),
            exit_endpoint: "10.0.0.9:51821".into(),
            amnezia: Some(&a),
        });
        assert!(out.contains("Table = off"), "без этого лок-аут VPS");
        assert!(out.contains("MTU = 1280"));
        assert!(out.contains("Address = 10.10.0.2/32"));
        assert!(out.contains("net.ipv4.conf.awg-exit-n1.rp_filter=0"));
        assert!(out.contains("; awg set awg-exit-n1 i1 \"<b 0xC3>\""), "CPS через UAPI");
        assert!(out.contains("Endpoint = 10.0.0.9:51821"));
        assert!(out.contains("AllowedIPs = 0.0.0.0/0, ::/0"));
        assert!(out.contains("PersistentKeepalive = 25"));
        // Нет порта в endpoint → Endpoint не пишется
        let out2 = render_exit_awg_conf(ExitClientConfParams {
            interface_name: String::new(),
            client_private_key: "P".into(),
            client_address: String::new(),
            client_listen_port: 0,
            mtu: 0,
            exit_public_key: "K".into(),
            exit_endpoint: "host-only".into(),
            amnezia: None,
        });
        assert!(!out2.contains("Endpoint ="));
    }

    #[test]
    fn hpk_round_trip() {
        let hex = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        let b64 = awg3_hpk_hex_to_base64(hex).unwrap();
        assert_eq!(b64, "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=");
        assert_eq!(awg3_hpk_hex_to_base64("zz"), None);
        assert_eq!(awg3_hpk_hex_to_base64("ab"), None);
    }
}

// ─── Материал standalone AWG-инбаунда (kernel awg-quick путь) ────────────────

pub fn parse_preset_spec(spec: &str) -> (crate::presets::Profile, crate::presets::Mode) {
    // Спец в obfuscation: "bedrock"/"java" (Mode фиксирован Balanced до
    // появления выбора в форме — sane default каталога phenomenonRT).
    match spec.trim() {
        "java" => (crate::presets::Profile::Java, crate::presets::Mode::Balanced),
        _ => (crate::presets::Profile::Bedrock, crate::presets::Mode::Balanced),
    }
}

/// Параметры phenomenonRT-пресета для AWG-инбаунда (закон п.8): сид
/// персистится, параметры пересчитываются детерминированно (генератор
/// golden-лок) — сервер и клиент рендерят ОДИНАКОВЫЕ значения.
pub fn inbound_amnezia_options(
    ib: &crate::model::NodeInbound,
    node_ip: &str,
) -> Result<AmneziaOptions, String> {
    let (profile, mode) = parse_preset_spec(s(&ib.obfuscation));
    let params = crate::presets::generate(crate::presets::PresetOpts {
        profile,
        awg_version: if s(&ib.awg_version) == "3" { 3 } else { 2 },
        mode,
        mtu: 1420,
        ip: node_ip.to_string(),
        port: ib.port.max(0) as u32,
        seed: s(&ib.awg_seed).to_string(),
        header_key: None,
    })?;
    Ok(crate::presets::to_amnezia_options(&params))
}

/// Идемпотентный AWG-материал инбаунда (Rule 5: существующие ключи/сид не
/// трогаем — клиенты не переконфигурируются на редеплое). Заполняет missing:
/// серверная пара, сэмпл-пир клиента, адрес туннеля, сид пресета.
///
/// Ключи — StdEncoding (awg-quick/wg setconf ждёт WG-форму 44 символа с '=';
/// живой баг n1: RawURL-ключи отвергаются «Key is not the correct length or
/// format»). Ключ-валидатор регенерирует ТОЛЬКО malformed-материал (баг-
/// фикс: RawURL-материал не мог принять ни один клиент).
pub fn ensure_inbound_awg_material(ib: &mut crate::model::NodeInbound) -> Result<(), String> {
    if s(&ib.awg_version).is_empty() {
        ib.awg_version = Some("2".into());
    }
    let wg_std = |key: &str| key.len() == 44 && key.ends_with('=');
    if !wg_std(s(&ib.server_priv_key)) {
        let (priv_b64, pub_b64) = crate::crypto::wg_keypair_std();
        ib.server_priv_key = Some(priv_b64);
        ib.server_pub_key = Some(pub_b64);
    }
    if !wg_std(s(&ib.awg_client_priv)) {
        let (priv_b64, pub_b64) = crate::crypto::wg_keypair_std();
        ib.awg_client_priv = Some(priv_b64);
        ib.awg_client_pub = Some(pub_b64);
    }
    if s(&ib.awg_server_address).is_empty() {
        ib.awg_server_address = Some("10.8.0.1/24".into());
    }
    if s(&ib.awg_seed).is_empty() {
        ib.awg_seed = Some(crate::crypto::random_hex(8));
    }
    // AWG3 header protection материал: ОДИН раз на v3-инбаунд (Rule 5 —
    // существующие клиенты не переконфигурируются на редеплое).
    if s(&ib.awg_version) == "3" && s(&ib.awg3_header_protection_key).is_empty() {
        let m = generate_awg3_material();
        ib.awg3_mode = true;
        ib.awg3_header_protection_key = Some(m.header_protection_key);
        ib.awg3_content_padding_addition = Some(m.content_padding_addition);
        ib.awg3_rekey_after_time = Some(m.rekey_after_time);
    }
    Ok(())
}

// ─── Exit-сервер (Role=exit): серверный конец exit-линка ─────────────────────

/// Параметры kernel awg0.conf exit-ноды (Go: ExitServerConfParams).
#[derive(Debug, Clone, Default)]
pub struct ExitServerConfParams<'a> {
    pub server_private_key: String,
    pub listen_port: i32,
    /// Пусто → 10.11.0.1/24.
    pub tunnel_address: String,
    /// 0 → 1420.
    pub mtu: i32,
    /// Публичный ключ балансера — единственный [Peer].
    pub balancer_public_key: String,
    /// AllowedIPs пира — внутренний IP балансера. Пусто → 10.10.0.2/32.
    pub balancer_allowed_ips: String,
    pub amnezia: Option<&'a AmneziaOptions>,
    /// Подсети для MASQUERADE ("10.8.0.0/24,10.10.0.0/24": юзерская + линк
    /// балансера). Пусто = без NAT. Без этого egress молча умирает (ответы
    /// на приватный источник не маршрутизируются — live-verified 2026-07-04).
    pub masquerade_network: String,
    /// WAN-интерфейс; пусто → автодетект на ноде (`ip route show default`).
    pub wan_interface: String,
}

/// RenderExitServerAWGConf: awg0.conf exit-ноды — один [Peer] (балансер),
/// amnezia без CPS (responder), MASQUERADE + FORWARD для egress в интернет.
pub fn render_exit_server_awg_conf(p: ExitServerConfParams) -> String {
    let tunnel_address = if p.tunnel_address.is_empty() { "10.11.0.1/24" } else { &p.tunnel_address };
    let mtu = if p.mtu == 0 { 1420 } else { p.mtu };
    let allowed = if p.balancer_allowed_ips.is_empty() { "10.10.0.2/32" } else { &p.balancer_allowed_ips };
    let wan = if p.wan_interface.is_empty() {
        "$(ip -o route show default 0.0.0.0/0 2>/dev/null | awk '{print $5}' | head -1)"
    } else {
        p.wan_interface.as_str()
    };

    let mut b = String::from("[Interface]\n");
    b.push_str(&format!("Address = {tunnel_address}\n"));
    if p.listen_port > 0 {
        b.push_str(&format!("ListenPort = {}\n", p.listen_port));
    }
    b.push_str(&format!("PrivateKey = {}\n", p.server_private_key));
    b.push_str(&format!("MTU = {mtu}\n"));
    if let Some(a) = &p.amnezia {
        // Responder exit-линка — CPS I1-I5 не пишутся (ядро их не читает).
        write_amnezia_conf_lines(&mut b, a, false, AWG_VERSION_2);
    }
    if !p.masquerade_network.is_empty() {
        let mut masq_up = String::new();
        let mut masq_down = String::new();
        for n in p.masquerade_network.split([',', ' ', '\t']) {
            let n = n.trim();
            if n.is_empty() {
                continue;
            }
            masq_up.push_str(&format!(
                "iptables -t nat -C POSTROUTING -s {n} -o $WAN -j MASQUERADE 2>/dev/null || iptables -t nat -A POSTROUTING -s {n} -o $WAN -j MASQUERADE; "
            ));
            masq_down.push_str(&format!(
                "iptables -t nat -D POSTROUTING -s {n} -o $WAN -j MASQUERADE 2>/dev/null || true; "
            ));
        }
        b.push_str(&format!(
            "PostUp = echo 1 > /proc/sys/net/ipv4/ip_forward; \
sysctl -w net.ipv4.conf.awg0.rp_filter=0 2>/dev/null; \
WAN={wan}; {masq_up}\
iptables -C FORWARD -i awg0 -j ACCEPT 2>/dev/null || iptables -A FORWARD -i awg0 -j ACCEPT; \
iptables -C FORWARD -o awg0 -j ACCEPT 2>/dev/null || iptables -A FORWARD -o awg0 -j ACCEPT\n"
        ));
        b.push_str(&format!(
            "PostDown = WAN={wan}; {masq_down}\
iptables -D FORWARD -i awg0 -j ACCEPT 2>/dev/null || true; \
iptables -D FORWARD -o awg0 -j ACCEPT 2>/dev/null || true\n"
        ));
    }
    if !p.balancer_public_key.is_empty() {
        b.push_str("\n[Peer]\n");
        b.push_str(&format!("PublicKey = {}\n", p.balancer_public_key));
        b.push_str(&format!("AllowedIPs = {allowed}\n"));
    }
    b
}

/// Userspace AWG endpoint (AWG3 fallback): sing-box `type:"awg"` терминирует
/// протокол сам — kernel-модуль и awg-quick не участвуют, TUN-overlay и
/// awg0.conf не нужны. Порт buildAWGUserInboundMultiAddr: амнезия (Jc/S/H/I)
/// из сида инбаунда, peers — юзеры с AWG-кредами (плейсхолдер, когда юзеров
/// ещё нет — конфиг должен остаться валидным для sing-box).
/// AWG3 HPK-поля пишутся, когда материал персистен (sing-box на нодах
/// поддерживает header_protection_key — live-verified `sing-box check`).
pub fn build_userspace_awg_endpoint(
    ib: &crate::model::NodeInbound,
    tag: &str,
    node_ip: &str,
    users: &[&crate::model::User],
) -> Result<serde_json::Value, String> {
    let amnezia = inbound_amnezia_options(ib, node_ip)?;
    let mut peers: Vec<serde_json::Value> = users
        .iter()
        .filter(|u| !s(&u.awg_public_key).is_empty() && !s(&u.awg_address).is_empty())
        .map(|u| {
            serde_json::json!({
                "public_key": s(&u.awg_public_key),
                "preshared_key": s(&u.awg_preshared_key),
                "allowed_ips": [s(&u.awg_address)],
            })
        })
        .collect();
    if peers.is_empty() {
        // Нет юзеров с кредами: плейсхолдер, чтобы sing-box принял конфиг;
        // заменится реальным пиром, как только юзер получит AWG-креды.
        peers.push(serde_json::json!({"public_key": "CLIENT_PUBLIC_KEY_HERE", "allowed_ips": ["10.8.0.2/32"]}));
    }
    // Адрес сервера: /24-подсеть инбаунда → хост/32 (endpoint владеет одним
    // адресом; Go awgEndpointServerAddress — иначе сервер и пиры на разных /24).
    let raw = s(&ib.awg_server_address);
    let host = raw.split('/').next().unwrap_or("").trim();
    let server_addr = if host.is_empty() { "10.8.0.1/32".to_string() } else { format!("{host}/32") };
    let mut ep = serde_json::json!({
        "type": "awg",
        "tag": tag,
        "mtu": 1420,
        "address": [server_addr],
        "private_key": s(&ib.server_priv_key),
        "listen_port": ib.port,
        "jc": amnezia.jc, "jmin": amnezia.jmin, "jmax": amnezia.jmax,
        "s1": amnezia.s1, "s2": amnezia.s2, "s3": amnezia.s3, "s4": amnezia.s4,
        "h1": amnezia.h1, "h2": amnezia.h2, "h3": amnezia.h3, "h4": amnezia.h4,
        "i1": amnezia.i1, "i2": amnezia.i2, "i3": amnezia.i3, "i4": amnezia.i4, "i5": amnezia.i5,
        "peers": peers,
    });
    // AWG3 header protection (Go applyAWG3ToEndpoint): HPK hex→base64 + CPM/RAT
    // диапазоны; S1-S4 >= 12 (sing-box валидирует: «s1 must be at least 12»).
    if let Some(m) = inbound_awg3_material(ib) {
        if let Some(hpk) = awg3_hpk_hex_to_base64(&m.header_protection_key) {
            ep["header_protection_key"] = serde_json::json!(hpk);
            if !m.content_padding_addition.is_empty() {
                ep["content_padding_addition"] = serde_json::json!(m.content_padding_addition);
            }
            if !m.rekey_after_time.is_empty() {
                ep["rekey_after_time"] = serde_json::json!(m.rekey_after_time);
            }
            for k in ["s1", "s2", "s3", "s4"] {
                if ep[k].as_i64().unwrap_or(0) < 12 {
                    ep[k] = serde_json::json!(12);
                }
            }
        }
    }
    Ok(ep)
}

/// Материал AWG3 инбаунда (Go inboundAWG3MaterialForKernel): HPK hex + CPM/RAT.
/// None = материал ещё не сгенерирован (ensure не гонялся на v3).
pub fn inbound_awg3_material(ib: &crate::model::NodeInbound) -> Option<AwgObfsMaterial> {
    let hpk = s(&ib.awg3_header_protection_key);
    if hpk.is_empty() {
        return None;
    }
    Some(AwgObfsMaterial {
        awg3_mode: true,
        header_protection_key: hpk.to_string(),
        content_padding_addition: s(&ib.awg3_content_padding_addition).to_string(),
        rekey_after_time: s(&ib.awg3_rekey_after_time).to_string(),
        ..Default::default()
    })
}

/// Генерация AWG3-материала (Go GenerateAWG3Material): HPK 32 байта hex,
/// ContentPaddingAddition "lo-hi", RekeyAfterTime "lo-hi" (секунды — ритм
/// handshake не фингерпринтится). Вызывается ОДИН раз на v3-инбаунд (Rule 5:
/// существующие клиенты не переконфигурируются на редеплое).
pub fn generate_awg3_material() -> AwgObfsMaterial {
    AwgObfsMaterial {
        awg3_mode: true,
        header_protection_key: crate::crypto::random_hex(32),
        content_padding_addition: format!(
            "{}-{}",
            crate::crypto::random_range(1, 16),
            crate::crypto::random_range(17, 64)
        ),
        rekey_after_time: format!(
            "{}-{}",
            crate::crypto::random_range(90, 110),
            crate::crypto::random_range(130, 180)
        ),
        ..Default::default()
    }
}

// ─── Сборка конфига AmneziaOptions инбаунда из персистентного материала ──────
pub fn inbound_amnezia_ref(
    ib: &crate::model::NodeInbound,
    node_ip: &str,
) -> Result<AmneziaOptions, String> {
    inbound_amnezia_options(ib, node_ip)
}

/// Серверный awg-quick .conf для standalone AWG-инбаунда: пири-юзеры
/// (awg-протокол с ключами и адресами), TUN-overlay интерфейс, CPS-материал.
pub fn inbound_server_conf(
    ib: &crate::model::NodeInbound,
    node_ip: &str,
    users: &[&crate::model::User],
    iface: &str,
    tun_interface: &str,
) -> Result<String, String> {
    let amnezia = inbound_amnezia_options(ib, node_ip)?;
    let peers: Vec<AwgServerPeer> = users
        .iter()
        .filter(|u| !s(&u.awg_public_key).is_empty() && !s(&u.awg_address).is_empty())
        .map(|u| AwgServerPeer {
            public_key: s(&u.awg_public_key).to_string(),
            allowed_ips: s(&u.awg_address).to_string(),
            preshared_key: s(&u.awg_preshared_key).to_string(),
        })
        .collect();
    Ok(render_server_awg_conf(AwgServerConfParams {
        server_private_key: s(&ib.server_priv_key).to_string(),
        listen_port: ib.port,
        tunnel_address: s(&ib.awg_server_address).to_string(),
        mtu: 0,
        amnezia: Some(&amnezia),
        awg_version: s(&ib.awg_version).to_string(),
        awg3: None,
        peers,
        tun_interface: tun_interface.to_string(),
        interface_name: iface.to_string(),
    }))
}

/// Клиентский .conf для юзера через AWG-инбаунд (копируемый на устройство).
pub fn inbound_client_conf(
    ib: &crate::model::NodeInbound,
    node_ip: &str,
    user: &crate::model::User,
) -> Result<String, String> {
    let mut amnezia = inbound_amnezia_options(ib, node_ip)?;
    // v3: HPK-материал в клиентский .conf (приложение AmneziaWG 3.0 ждёт hex).
    let material = if s(&ib.awg_version) == "3" {
        inbound_awg3_material(ib)
    } else {
        None
    };
    // Сервер (endpoint) поднимает S1-S4 >= 12 при HPK — клиент рендерит ТЕ ЖЕ
    // значения, иначе header protection handshake расходится (Go-контракт).
    if material.is_some() {
        amnezia.s1 = amnezia.s1.max(12);
        amnezia.s2 = amnezia.s2.max(12);
        amnezia.s3 = amnezia.s3.max(12);
        amnezia.s4 = amnezia.s4.max(12);
    }
    Ok(render_client_awg_conf(ClientAwgConfParams {
        host: node_ip.to_string(),
        port: ib.port,
        client_priv: s(&user.awg_private_key).to_string(),
        server_pub: s(&ib.server_pub_key).to_string(),
        address: s(&user.awg_address).to_string(),
        amnezia: Some(&amnezia),
        material: material.as_ref(),
        version: s(&ib.awg_version).to_string(),
        psk: s(&user.awg_preshared_key).to_string(),
    }))
}

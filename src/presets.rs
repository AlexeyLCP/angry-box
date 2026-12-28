//! presets.rs — пресет-генератор амнезии, порт phenomenonRT/generatorM
//! (mimicry.py == app.js, побитово тот же PRNG). Источники пресетов по
//! приоритету (закон v2 п.8): phenomenonRT (этот модуль, самый актуальный) →
//! lucx-ui → pumbax (добавляются как статические записи того же реестра).
//!
//! Профили: bedrock (RakNet/UDP, I1-I5 шаблоны с RakNet magic) и java
//! (поверхностные TCP-сигнатуры — README честно предупреждает, что это не
//! маскировка транспорта). Режимы: fast/balanced/stealth — диапазоны J/S/CPA
//! и таймеры 3.x. Deterministic по seed; HeaderProtectionKey всегда
//! криптослучайный (seed его не фиксирует — как в оригинале).
//!
//! Golden-векторы сняты с mimicry.py (seed=demo и 2.x fast) — тесты ниже.

// API-потребители (UI-выбор пресета, CLI) — шаги 8-10; поля таймеров читает
// AWG3-материал при создании инбаундов.
#![allow(dead_code)]

use crate::awg::AmneziaOptions;

const MAGIC: &str = "00ffff00fefefefefdfdfdfd12345678";
const JAVA_PROTOCOL: u32 = 777; // Minecraft Java 26.3; обновлять при смене протокола игры

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Bedrock,
    Java,
}

impl Profile {
    pub fn default_port(self) -> u32 {
        match self {
            Profile::Bedrock => 19132,
            Profile::Java => 25565,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Profile::Bedrock => "bedrock",
            Profile::Java => "java",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Fast,
    Balanced,
    Stealth,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Fast => "fast",
            Mode::Balanced => "balanced",
            Mode::Stealth => "stealth",
        }
    }
    fn jc(self) -> (i32, i32) {
        match self {
            Mode::Fast => (2, 4),
            Mode::Balanced => (4, 7),
            Mode::Stealth => (7, 12),
        }
    }
    fn jmin(self) -> (i32, i32) {
        match self {
            Mode::Fast => (32, 64),
            Mode::Balanced => (48, 96),
            Mode::Stealth => (64, 128),
        }
    }
    fn jmax(self) -> (i32, i32) {
        match self {
            Mode::Fast => (160, 400),
            Mode::Balanced => (300, 800),
            Mode::Stealth => (700, 1200),
        }
    }
    /// AWG 3.x ContentPaddingAddition ("lo-hi").
    fn padding(self) -> &'static str {
        match self {
            Mode::Fast => "12-64",
            Mode::Balanced => "16-128",
            Mode::Stealth => "32-256",
        }
    }
    /// Таймеры 3.x (Go/README: rekey_after и т.д.).
    fn timings(self) -> [(&'static str, &'static str); 6] {
        match self {
            Mode::Fast => [
                ("rekey_after_time", "120"),
                ("rekey_timeout", "5"),
                ("reject_after_time", "180"),
                ("keepalive_timeout", "10"),
                ("max_handshake_attempts", "8"),
                ("keepalive", "25"),
            ],
            Mode::Balanced => [
                ("rekey_after_time", "120-150"),
                ("rekey_timeout", "5-8"),
                ("reject_after_time", "190-240"),
                ("keepalive_timeout", "10-20"),
                ("max_handshake_attempts", "8-12"),
                ("keepalive", "20-30"),
            ],
            Mode::Stealth => [
                ("rekey_after_time", "140-180"),
                ("rekey_timeout", "6-10"),
                ("reject_after_time", "220-280"),
                ("keepalive_timeout", "12-25"),
                ("max_handshake_attempts", "10-16"),
                ("keepalive", "20-30"),
            ],
        }
    }
}

// ─── PRNG (xmur3 + mulberry32, bit-совместимо с JS/Python) ───────────────────

fn u32_(v: u64) -> u32 {
    (v & 0xFFFF_FFFF) as u32
}

fn imul32(a: u32, b: u32) -> u32 {
    u32_(a as u64 * b as u64)
}

/// xmur3: JS итерирует UTF-16 code units (суррогаты для не-BMP) — зеркалим,
/// чтобы seed с эмодзи дал ту же последовательность, что и web-версия.
fn xmur3(text: &str) -> impl FnMut() -> u32 {
    let units: Vec<u32> = text.encode_utf16().map(|u| u as u32).collect();
    let mut h: u32 = 1779033703 ^ (units.len() as u32);
    for unit in units {
        h = imul32(h ^ unit, 3432918353);
        h = u32_(((h as u64) << 13 | (h >> 19) as u64) & 0xFFFF_FFFF);
    }
    move || {
        h = imul32(h ^ (h >> 16), 2246822507);
        h = imul32(h ^ (h >> 13), 3266489909);
        h ^= h >> 16;
        h
    }
}

struct Mulberry32 {
    a: u32,
}

impl Mulberry32 {
    fn next(&mut self) -> f64 {
        self.a = u32_(self.a as u64 + 0x6D2B79F5);
        let mut t = imul32(self.a ^ (self.a >> 15), 1 | self.a);
        t = u32_(t as u64 + imul32(t ^ (t >> 7), 61 | t) as u64) ^ t;
        t ^= t >> 14;
        (t as f64) / 4294967296.0
    }
}

fn make_rng(seed: &str) -> Mulberry32 {
    let seed = xmur3(seed)();
    Mulberry32 { a: seed }
}

/// Python int(): усечение к нулю (для неотрицательных — floor).
fn rand_int(rng: &mut Mulberry32, low: i32, high: i32) -> i32 {
    let (low, high) = if high < low { (high, low) } else { (low, high) };
    let span = (high - low + 1) as f64;
    low + (rng.next() * span) as i32
}

fn random_bytes_from_rng(rng: &mut Mulberry32, size: usize) -> Vec<u8> {
    (0..size)
        .map(|_| (rng.next() * 256.0) as i64 as u8)
        .collect()
}

/// count различных целых без повторов (pool pop по индексу rand_int).
fn pick_distinct(rng: &mut Mulberry32, low: i32, high: i32, count: usize) -> Vec<i32> {
    let mut pool: Vec<i32> = (low..=high).collect();
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let idx = rand_int(rng, 0, pool.len() as i32 - 1) as usize;
        out.push(pool.remove(idx));
    }
    out
}

// ─── Кодирование ─────────────────────────────────────────────────────────────

fn u16be(v: u32) -> String {
    format!("{:02x}{:02x}", (v >> 8) & 0xFF, v & 0xFF)
}

fn u24le(v: u32) -> String {
    let v = v & 0xFFFFFF;
    format!("{:02x}{:02x}{:02x}", v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0xFF)
}

fn u32be(v: u32) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        (v >> 24) & 0xFF,
        (v >> 16) & 0xFF,
        (v >> 8) & 0xFF,
        v & 0xFF
    )
}

fn varint_hex(mut v: u32) -> String {
    let mut out = String::new();
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push_str(&format!("{byte:02x}"));
        if v == 0 {
            break;
        }
    }
    out
}

fn utf16be_hex(text: &str) -> String {
    text.chars().map(|c| u16be(c as u32)).collect()
}

fn hex_encode(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// RakNet сериализует IPv4 после побитового NOT БЕЗ endian swap:
/// 192.0.2.1 → 3ffffdfe. Как-есть — мусорный адрес для DPI, парсящего RakNet.
fn ipv4_hex(text: &str) -> String {
    text.trim()
        .split('.')
        .filter_map(|p| p.parse::<i32>().ok())
        .map(|p| format!("{:02x}", (!p) & 0xFF))
        .collect()
}

fn is_ipv4(text: &str) -> bool {
    let parts: Vec<&str> = text.trim().split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    parts.iter().all(|p| {
        !p.is_empty()
            && p.len() <= 3
            && p.bytes().all(|b| b.is_ascii_digit())
            && !(p.len() > 1 && p.starts_with('0'))
            && p.parse::<i32>().map(|v| v <= 255).unwrap_or(false)
    })
}

/// ECMAScript String.trim() — только эта формула даёт тот же seed, что и web.
fn js_trim(value: &str) -> String {
    let is_ws = |c: char| {
        matches!(
            c,
            '\u{0009}' | '\u{000A}' | '\u{000B}' | '\u{000C}' | '\u{000D}' | '\u{0020}'
                | '\u{00A0}' | '\u{1680}'
        ) || ('\u{2000}'..='\u{200A}').contains(&c)
            || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}')
    };
    value.trim_matches(is_ws).to_string()
}

// ─── Генерация ───────────────────────────────────────────────────────────────

/// Сгенерированный набор параметров (как params dict в Python).
#[derive(Debug, Clone, Default)]
pub struct ParamSet {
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
    // AWG 3.x
    pub header_protection_key: Option<String>,
    pub content_padding_addition: Option<String>,
    pub random_trailers: Option<bool>,
    pub disable_cookies: Option<bool>,
    pub rekey_after_time: Option<String>,
    pub keepalive: String,
}

pub struct PresetOpts {
    pub profile: Profile,
    /// 2 или 3 (3 = AWG 3.1)
    pub awg_version: u32,
    pub mode: Mode,
    pub mtu: u32,
    /// IPv4 сервера для I3 (некорректный → 192.0.2.1)
    pub ip: String,
    pub port: u32,
    /// seed воспроизводимости; пустой = случайный
    pub seed: String,
    /// HPK base64/hex; None = криптослучайный
    pub header_key: Option<String>,
}

/// Порт generate(). Порядок потребления RNG = порядок Python (золотые тесты).
pub fn generate(opts: PresetOpts) -> Result<ParamSet, String> {
    if !(576..=1500).contains(&opts.mtu) {
        return Err("MTU должен быть в диапазоне 576–1500".into());
    }
    if !(1..=65535).contains(&opts.port) {
        return Err("порт должен быть в диапазоне 1–65535".into());
    }
    let seed = {
        let t = js_trim(&opts.seed);
        if t.is_empty() {
            crate::crypto::random_hex(8)
        } else {
            t
        }
    };
    let ip = js_trim(&opts.ip);
    let mode_cfg = opts.mode;
    let mut rng = make_rng(&format!(
        "{seed}|{}|{}|{}|{}|{ip}|{}",
        opts.profile.name(),
        opts.awg_version,
        mode_cfg.name(),
        opts.mtu,
        opts.port
    ));

    let safe_ip = if is_ipv4(&ip) { ip.clone() } else { "192.0.2.1".to_string() };

    // Junk train с клампами под MTU.
    let jmax_hi = 96.max(opts.mode.jmax().1.min(opts.mtu as i32 - 40));
    let jmax_lo = 64.max(opts.mode.jmax().0.min(jmax_hi - 32));
    let jmin_hi = 32.max(opts.mode.jmin().1.min(jmax_lo - 32));
    let jmin_lo = opts.mode.jmin().0.min(jmin_hi);
    let (jc0, jc1) = opts.mode.jc();
    let jc = rand_int(&mut rng, jc0, jc1);
    let jmin = rand_int(&mut rng, jmin_lo, jmin_hi);
    let jmax_floor = jmax_hi.min(jmax_lo.max(jmin + 32));
    let jmax = rand_int(&mut rng, jmax_floor, jmax_hi);

    // S-поля.
    let (s1, s2, s3, s4) = make_s(&mut rng, opts.awg_version, opts.mode);

    // Заголовки: 3.x — стандартные 1-4 (HPK их прикрывает); 2.x — подобранные
    // под направления профиля.
    let (h1, h2, h3, h4) = if opts.awg_version >= 3 {
        ("1".into(), "2".into(), "3".into(), "4".into())
    } else if opts.profile == Profile::Bedrock {
        // H1 — клиентский OCR1 (0x05); H2 — ответ сервера (Reply 0x06, не
        // клиентский OCR2); H3 — Unconnected Pong (0x1c); H4 — Frame Set ID.
        ("5".into(), "6".into(), "28".into(), "128-141".into())
    } else {
        ("254".into(), "253".into(), "252".into(), "248-251".into())
    };

    // CPS-сигнатуры.
    let (i1, i2, i3, i4, i5) = if opts.profile == Profile::Java {
        java_packets(&mut rng, opts.port)
    } else {
        // RakNet client GUID стабилен между I1 и I3 и НЕ съедает байты
        // основного RNG (отдельный identity_rng).
        let mut identity_rng = make_rng(&format!(
            "{seed}|{}|{}|{}|{}|{safe_ip}|{}|raknet-identity",
            opts.profile.name(),
            opts.awg_version,
            mode_cfg.name(),
            opts.mtu,
            opts.port
        ));
        bedrock_packets(&mut rng, opts.mode, opts.mtu as i32, &safe_ip, opts.port, &mut identity_rng)
    };

    // AWG 3.x extras.
    let (hpk, cpa, rt, dc, keepalive) = if opts.awg_version >= 3 {
        let key = match &opts.header_key {
            Some(k) => normalize_header_key(k)?,
            None => {
                let hex = crate::crypto::random_hex(32);
                crate::awg::awg3_hpk_hex_to_base64(&hex).unwrap_or_default()
            }
        };
        let keepalive = mode_cfg
            .timings()
            .iter()
            .find(|(k, _)| *k == "keepalive")
            .map(|(_, v)| v.to_string())
            .unwrap_or_else(|| "25".into());
        (
            Some(key),
            Some(opts.mode.padding().to_string()),
            Some(opts.mode != Mode::Fast),
            Some(true),
            keepalive,
        )
    } else {
        (None, None, None, None, "25".into())
    };

    Ok(ParamSet {
        jc,
        jmin,
        jmax,
        s1,
        s2,
        s3,
        s4,
        h1,
        h2,
        h3,
        h4,
        i1,
        i2,
        i3,
        i4,
        i5,
        header_protection_key: hpk,
        content_padding_addition: cpa,
        random_trailers: rt,
        disable_cookies: dc,
        rekey_after_time: if opts.awg_version >= 3 {
            Some(
                mode_cfg
                    .timings()
                    .iter()
                    .find(|(k, _)| *k == "rekey_after_time")
                    .map(|(_, v)| v.to_string())
                    .unwrap_or_default(),
            )
        } else {
            None
        },
        keepalive,
    })
}

/// S-поля по версии/режиму (Go/README-таблицы; RT-правила: on → равные,
/// off → различные — иначе ломается детект типа пакета).
fn make_s(rng: &mut Mulberry32, awg_version: u32, mode: Mode) -> (i32, i32, i32, i32) {
    if awg_version >= 3 {
        if mode == Mode::Fast {
            // RT off: различные S убирают постоянную дельту Init/Response 148+S1
            // vs 92+S2 = 56 байт.
            let d = pick_distinct(rng, 12, 20, 4);
            return (d[0], d[1], d[2], d[3]);
        }
        // RT on: receive-path ослабляет проверку длины до ">= ожидаемого",
        // апстрим требует S1=S2=S3=S4; HPK требует только >= 12.
        let (low, high) = if mode == Mode::Stealth { (24, 32) } else { (16, 28) };
        let base = rand_int(rng, low, high);
        return (base, base, base, base);
    }
    let (s1, s2, s3, s4) = match mode {
        Mode::Fast => (
            rand_int(rng, 16, 40),
            rand_int(rng, 16, 40),
            rand_int(rng, 8, 20),
            rand_int(rng, 0, 12),
        ),
        Mode::Stealth => (
            rand_int(rng, 72, 140),
            rand_int(rng, 72, 140),
            rand_int(rng, 24, 64),
            rand_int(rng, 20, 32),
        ),
        _ => (
            rand_int(rng, 40, 88),
            rand_int(rng, 40, 88),
            rand_int(rng, 16, 44),
            rand_int(rng, 8, 24),
        ),
    };
    let s2 = if s2 == s1 + 56 {
        if s2 < 1188 { s2 + 1 } else { s2 - 1 }
    } else {
        s2
    };
    (s1.min(1132), s2.min(1188), s3.min(1216), s4.min(32))
}

/// Bedrock/RakNet I1-I5 (README-таблица + mimicry.py; GUID общий для I1/I3).
fn bedrock_packets(
    rng: &mut Mulberry32,
    mode: Mode,
    mtu: i32,
    ip: &str,
    port: u32,
    identity_rng: &mut Mulberry32,
) -> (String, String, String, String, String) {
    let request1_size = 1400.min((mtu - 28).max(548));
    let request2_mtu = request1_size + 28;
    let client_guid = hex_encode(&random_bytes_from_rng(identity_rng, 8));
    let zero_padding = "00".repeat((request1_size - 18).max(0) as usize);

    let i1 = format!("<b 0x01><r 8><b 0x{MAGIC}><b 0x{client_guid}>");
    // Request 1 UDP payload = MTU − 20 (IPv4) − 8 (UDP).
    let i2 = format!("<b 0x05><b 0x{MAGIC}><b 0x0b><b 0x{zero_padding}>");
    // Request 2 рекламирует размер Request 1 + IPv4/UDP заголовки.
    let i3 = format!(
        "<b 0x07><b 0x{MAGIC}><b 0x04><b 0x{}><b 0x{}><b 0x{}><b 0x{client_guid}>",
        ipv4_hex(ip),
        u16be(port),
        u16be(request2_mtu as u32),
    );

    let base = match mode {
        Mode::Fast => (64, 160),
        Mode::Stealth => (192, 448),
        _ => (128, 288),
    };
    let cap = (mtu - 40).max(48);
    let n4 = cap.min(rand_int(rng, base.0, base.0 + 64));
    let n5 = cap.min(rand_int(rng, base.1, base.1 + 128));
    // Frame Set + sequence + один unreliable-кадр: непрозрачные байты вместо
    // «игровых данных» — это НЕ полноценная Minecraft-сессия.
    let i4 = format!(
        "<b 0x84><b 0x{}><b 0x00><b 0x{}><r {n4}>",
        u24le(0),
        u16be((n4 * 8) as u32)
    );
    let i5 = format!(
        "<b 0x84><b 0x{}><b 0x00><b 0x{}><r {n5}>",
        u24le(1),
        u16be((n5 * 8) as u32)
    );
    (i1, i2, i3, i4, i5)
}

/// Java-сигнатуры (поверхностные байты; UDP-туннель НЕ маскирует TCP — см.
/// предупреждение README). Порт java_packets.
fn java_packets(rng: &mut Mulberry32, port: u32) -> (String, String, String, String, String) {
    let host = "mc.example.com";
    let legacy = java_legacy_ping_hex(host, port);
    let handshake = java_handshake_hex(host, port, JAVA_PROTOCOL);
    let status = "0100".to_string();
    let ping = java_status_ping_hex(rng);
    let second_ping = java_status_ping_hex(rng);
    (
        format!("<b 0x{legacy}>"),
        format!("<b 0x{handshake}>"),
        format!("<b 0x{status}>"),
        format!("<b 0x{ping}>"),
        format!("<b 0x{second_ping}>"),
    )
}

fn java_legacy_ping_hex(host: &str, port: u32) -> String {
    let encoded_host = utf16be_hex(host);
    format!(
        "fe01fa000b{}{}4a{}{}{}",
        utf16be_hex("MC|PingHost"),
        u16be(7 + (encoded_host.len() as u32 / 2)),
        u16be(host.len() as u32),
        encoded_host,
        u32be(port),
    )
}

fn java_handshake_hex(host: &str, port: u32, protocol: u32) -> String {
    let host_bytes = host.as_bytes();
    let body = format!(
        "{}{}{}{}{}{}",
        varint_hex(0x00),
        varint_hex(protocol),
        varint_hex(host_bytes.len() as u32),
        hex_encode(host_bytes),
        u16be(port),
        varint_hex(1),
    );
    format!("{}{body}", varint_hex((body.len() / 2) as u32))
}

fn java_status_ping_hex(rng: &mut Mulberry32) -> String {
    let body = format!("{}{}", varint_hex(0x01), hex_encode(&random_bytes_from_rng(rng, 8)));
    format!("{}{body}", varint_hex((body.len() / 2) as u32))
}

// ─── CPS: размер и проверки ──────────────────────────────────────────────────

/// Размер CPS-спеки в байтах (порт cps_size: t/b/r/rc/rd/dz/d/ds).
pub fn cps_size(spec: &str) -> Result<i32, String> {
    let bytes = spec.as_bytes();
    let mut pos = 0usize;
    let mut total = 0i32;
    while pos < bytes.len() {
        if bytes[pos] != b'<' {
            return Err(format!("CPS: неизвестный тег в позиции {pos}"));
        }
        let end = spec[pos..]
            .find('>')
            .ok_or_else(|| format!("CPS: незакрытый тег на позиции {pos}"))?
            + pos;
        let inner = &spec[pos + 1..end];
        let (tag, arg) = match inner.split_once(' ') {
            Some((t, a)) => (t.to_lowercase(), a.trim().to_string()),
            None => (inner.to_lowercase(), String::new()),
        };
        match tag.as_str() {
            "t" => total += 4,
            "b" => {
                let value = arg
                    .strip_prefix("0x")
                    .or_else(|| arg.strip_prefix("0X"))
                    .unwrap_or(&arg);
                if value.is_empty()
                    || value.len() % 2 != 0
                    || !value.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err("CPS: некорректный тег <b>".into());
                }
                total += (value.len() / 2) as i32;
            }
            "r" | "rc" | "rd" => {
                let size: i32 = arg.parse().map_err(|_| format!("CPS: некорректный размер <{tag}>"))?;
                if !(0..=1000).contains(&size) {
                    return Err(format!("CPS: некорректный размер <{tag}>"));
                }
                total += size;
            }
            "dz" => {
                let size: i32 = arg.parse().map_err(|_| "CPS: некорректный размер <dz>".to_string())?;
                total += size;
            }
            "d" | "ds" => { /* динамическое содержимое: 0 у этого генератора */ }
            other => return Err(format!("CPS: неизвестный тег <{other}>")),
        }
        pos = end + 1;
    }
    Ok(total)
}

fn parse_h_range(v: &str) -> Option<(i32, i32)> {
    let v = v.trim();
    let (low, high) = match v.split_once('-') {
        Some((a, b)) => (a.parse().ok()?, b.parse().ok()?),
        None => (v.parse().ok()?, v.parse().ok()?),
    };
    (low <= high).then_some((low, high))
}

fn ranges_overlap(a: (i32, i32), b: (i32, i32)) -> bool {
    a.0 <= b.1 && b.0 <= a.1
}

/// Проверки внутренние (порт build_checks, существенный срез): то, что
/// `--check` в оригинале. Пустой вектор = всё OK.
pub fn checks(p: &ParamSet, profile: Profile, awg_version: u32, mtu: u32) -> Vec<String> {
    let mut fail: Vec<String> = Vec::new();
    let mut add = |ok: bool, text: String| {
        if !ok {
            fail.push(text);
        }
    };
    add((1..=128).contains(&p.jc), format!("Jc вне 1–128: {}", p.jc));
    add(
        p.jmin < p.jmax && p.jmax + 28 <= mtu as i32,
        format!("Jmin/Jmax против MTU: {} < {}; {}+28<={mtu}", p.jmin, p.jmax, p.jmax),
    );
    add(
        p.s1 <= 1132 && p.s2 <= 1188 && p.s3 <= 1216 && p.s4 <= 32,
        "S1–S4 вне допустимых пределов".into(),
    );
    add(p.s1 + 56 != p.s2, format!("S1+56 == S2 ({}+56={})", p.s1, p.s1 + 56));
    add(p.s3 != p.s2 + 28, format!("S3 == S2+28 ({}+28={})", p.s2, p.s2 + 28));
    add(p.s3 != p.s1 + 84, format!("S3 == S1+84 ({}+84={})", p.s1, p.s1 + 84));

    let h = [
        parse_h_range(&p.h1),
        parse_h_range(&p.h2),
        parse_h_range(&p.h3),
        parse_h_range(&p.h4),
    ];
    let parsed = h.iter().all(|x| x.is_some());
    let mut overlap = false;
    if parsed {
        for i in 0..4 {
            for j in i + 1..4 {
                if ranges_overlap(h[i].unwrap(), h[j].unwrap()) {
                    overlap = true;
                }
            }
        }
    }
    add(parsed && !overlap, "H1–H4 некорректны или пересекаются".into());

    let svals = [p.s1, p.s2, p.s3, p.s4];
    if awg_version >= 3 {
        add(svals.iter().all(|v| *v >= 12), "S1–S4 < 12 для Header Protection".into());
        let distinct = svals.iter().collect::<std::collections::HashSet<_>>().len() == svals.len();
        if p.random_trailers == Some(true) {
            add(!distinct, "S1–S4 различны при RandomTrailers=on".into());
        } else {
            add(distinct, "S1–S4 одинаковы при RandomTrailers=off".into());
        }
    } else {
        add(
            parsed && h.iter().flatten().all(|r| r.0 >= 5),
            "H1–H4 < 5 для AWG 2.0 (1-4 заняты стандартным WG)".into(),
        );
    }

    let ipkts = [(&p.i1, "I1"), (&p.i2, "I2"), (&p.i3, "I3"), (&p.i4, "I4"), (&p.i5, "I5")];
    let limit = mtu as i32 - 28;
    for (spec, name) in ipkts {
        let size = cps_size(spec).unwrap_or(-1);
        add(size >= 0 && size <= limit, format!("{name} превышает MTU−28: {size} > {limit}"));
    }
    if profile == Profile::Bedrock {
        // RakNet Request 1 и Request 2 согласуют MTU.
        let expected_i2 = 1400.min((mtu as i32 - 28).max(548));
        let fields: Vec<&str> = p.i3.split("<b 0x").collect();
        let advertised = fields
            .iter()
            .rev()
            .find_map(|f| f.split('>').next().and_then(|x| i64::from_str_radix(x, 16).ok()));
        let i2_size = cps_size(&p.i2).unwrap_or(-1);
        add(
            i2_size == expected_i2 && advertised == Some((expected_i2 + 28) as i64),
            format!(
                "RakNet MTU рассинхрон: I2={i2_size} (ожидалось {expected_i2}), I3 MTU={advertised:?} (ожидалось {})",
                expected_i2 + 28
            ),
        );
    }
    fail
}

// ─── Интеграция с awg.rs ─────────────────────────────────────────────────────

/// Параметры генератора → AmneziaOptions для рендеров awg.rs
/// (сервер/клиент .conf; BuildAWGAmnezia-эквивалент phenomenonRT).
pub fn to_amnezia_options(p: &ParamSet) -> AmneziaOptions {
    AmneziaOptions {
        jc: p.jc,
        jmin: p.jmin,
        jmax: p.jmax,
        s1: p.s1,
        s2: p.s2,
        s3: p.s3,
        s4: p.s4,
        h1: p.h1.clone(),
        h2: p.h2.clone(),
        h3: p.h3.clone(),
        h4: p.h4.clone(),
        i1: p.i1.clone(),
        i2: p.i2.clone(),
        i3: p.i3.clone(),
        i4: p.i4.clone(),
        i5: p.i5.clone(),
        // Itime оригиналом не задаётся (sane default на стороне AWG).
        itime: None,
    }
}

/// HPK base64 или hex 32 байт → base64 (порт normalize_header_key).
pub fn normalize_header_key(value: &str) -> Result<String, String> {
    let text = value.trim();
    if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return crate::awg::awg3_hpk_hex_to_base64(text)
            .ok_or_else(|| "HeaderProtectionKey должен быть 32-байтным ключом".to_string());
    }
    use base64::engine::general_purpose::STANDARD as B64;
    use base64::Engine;
    let raw = B64
        .decode(text)
        .map_err(|_| "HeaderProtectionKey должен быть 32-байтным ключом в base64 или hex".to_string())?;
    if raw.len() != 32 {
        return Err("HeaderProtectionKey должен быть 32-байтным ключом в base64 или hex".into());
    }
    Ok(B64.encode(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEMO_I1_GUID: &str = "db2af8a0d2b1cfa9";

    /// Golden с mimicry.py (seed=demo, bedrock, awg3, balanced, mtu 1280).
    /// HPK исключён — оригинал делает его криптослучайным (не из seed).
    #[test]
    fn golden_python_demo_balanced() {
        let p = generate(PresetOpts {
            profile: Profile::Bedrock,
            awg_version: 3,
            mode: Mode::Balanced,
            mtu: 1280,
            ip: "192.0.2.1".into(),
            port: 19132,
            seed: "demo".into(),
            header_key: None,
        })
        .unwrap();
        assert_eq!(p.jc, 5);
        assert_eq!(p.jmin, 84);
        assert_eq!(p.jmax, 504);
        assert_eq!((p.s1, p.s2, p.s3, p.s4), (16, 16, 16, 16), "RT=on → равные");
        assert_eq!(p.h1, "1");
        assert_eq!(p.h4, "4");
        assert!(p.i1.contains(DEMO_I1_GUID), "RakNet GUID: {}", p.i1);
        assert_eq!(cps_size(&p.i2).unwrap(), 1252, "Request 1 payload = MTU−28");
        assert!(p.i3.contains("3ffffdfe"), "IPv4 NOT: {}", p.i3);
        assert!(p.i3.contains("4abc"), "порт 19132");
        assert!(p.i3.contains("0500"), "MTU в I3 = 1280");
        assert_eq!(cps_size(&p.i4).unwrap(), 153);
        assert_eq!(cps_size(&p.i5).unwrap(), 368);
        assert!(p.i3.contains(DEMO_I1_GUID), "GUID общий I1/I3");
        assert_eq!(p.content_padding_addition.as_deref(), Some("16-128"));
        assert_eq!(p.random_trailers, Some(true));
        assert_eq!(p.disable_cookies, Some(true));
        // все внутренние проверки оригинала проходят
        assert!(
            checks(&p, Profile::Bedrock, 3, 1280).is_empty(),
            "checks: {:?}",
            checks(&p, Profile::Bedrock, 3, 1280)
        );
        // воспроизводимость: тот же seed → те же параметры
        let p2 = generate(PresetOpts {
            profile: Profile::Bedrock,
            awg_version: 3,
            mode: Mode::Balanced,
            mtu: 1280,
            ip: "192.0.2.1".into(),
            port: 19132,
            seed: "demo".into(),
            header_key: None,
        })
        .unwrap();
        assert_eq!(p.i4, p2.i4);
        assert_eq!(p.i1, p2.i1);
    }

    /// Golden AWG 2.x fast с mimicry.py: Jc=3, S=29/23/13/6, H RakNet-набор.
    #[test]
    fn golden_python_awg2_fast() {
        let p = generate(PresetOpts {
            profile: Profile::Bedrock,
            awg_version: 2,
            mode: Mode::Fast,
            mtu: 1280,
            ip: "192.0.2.1".into(),
            port: 19132,
            seed: "demo".into(),
            header_key: None,
        })
        .unwrap();
        assert_eq!(p.jc, 3);
        assert_eq!(p.jmin, 52);
        assert_eq!(p.jmax, 286);
        assert_eq!((p.s1, p.s2, p.s3, p.s4), (29, 23, 13, 6));
        assert_eq!(p.h1, "5");
        assert_eq!(p.h2, "6");
        assert_eq!(p.h3, "28");
        assert_eq!(p.h4, "128-141");
        assert!(p.header_protection_key.is_none(), "2.x без HPK");
        assert_eq!(p.keepalive, "25");
        assert!(checks(&p, Profile::Bedrock, 2, 1280).is_empty());
    }

    #[test]
    fn fast_mode_distinct_s() {
        let p = generate(PresetOpts {
            profile: Profile::Bedrock,
            awg_version: 3,
            mode: Mode::Fast,
            mtu: 1280,
            ip: "192.0.2.1".into(),
            port: 19132,
            seed: "demo".into(),
            header_key: None,
        })
        .unwrap();
        assert!(p.random_trailers == Some(false));
        let svals = [p.s1, p.s2, p.s3, p.s4];
        assert_eq!(
            svals.iter().collect::<std::collections::HashSet<_>>().len(),
            4,
            "RT=off → различные S"
        );
    }

    #[test]
    fn java_profile_shapes() {
        // Python-поведение: awg_version>=3 перекрывает java-H (1..4);
        // java-набор H (254/253/252/248-251) живёт только в 2.x.
        let p2 = generate(PresetOpts {
            profile: Profile::Java,
            awg_version: 2,
            mode: Mode::Stealth,
            mtu: 1280,
            ip: "1.2.3.4".into(),
            port: 25565,
            seed: "demo".into(),
            header_key: None,
        })
        .unwrap();
        assert_eq!(p2.h1, "254");
        assert_eq!(p2.h4, "248-251");
        assert!(p2.i2.starts_with("<b 0x"), "handshake шаблон");
        assert!(checks(&p2, Profile::Java, 2, 1280).is_empty());

        let p3 = generate(PresetOpts {
            profile: Profile::Java,
            awg_version: 3,
            mode: Mode::Stealth,
            mtu: 1280,
            ip: "1.2.3.4".into(),
            port: 25565,
            seed: "demo".into(),
            header_key: None,
        })
        .unwrap();
        assert_eq!(p3.h1, "1", "3.x перекрывает профильные H");
        assert!(checks(&p3, Profile::Java, 3, 1280).is_empty());
    }

    #[test]
    fn bad_ip_falls_to_test_net() {
        let p = generate(PresetOpts {
            profile: Profile::Bedrock,
            awg_version: 3,
            mode: Mode::Balanced,
            mtu: 1280,
            ip: "not-an-ip".into(),
            port: 19132,
            seed: "demo".into(),
            header_key: None,
        })
        .unwrap();
        assert!(p.i3.contains("3ffffdfe"), "192.0.2.1 fallback в I3");
    }

    #[test]
    fn preset_feeds_awg_renderer() {
        // интеграция: параметры генератора → AmneziaOptions → серверный conf
        let p = generate(PresetOpts {
            profile: Profile::Bedrock,
            awg_version: 3,
            mode: Mode::Balanced,
            mtu: 1280,
            ip: "192.0.2.1".into(),
            port: 19132,
            seed: "demo".into(),
            header_key: None,
        })
        .unwrap();
        let amn = to_amnezia_options(&p);
        let conf = crate::awg::render_server_awg_conf(crate::awg::AwgServerConfParams {
            server_private_key: "8KxWByCSKmWCoXnv1ntFoIYmUZ4ihtG7D7eyzcTqbGg=".into(),
            listen_port: 19132,
            tunnel_address: "10.8.0.1/24".into(),
            mtu: 1280,
            amnezia: Some(&amn),
            awg_version: "3".into(),
            awg3: None,
            peers: vec![crate::awg::AwgServerPeer {
                public_key: "PEER1PUB".into(),
                allowed_ips: "10.8.0.2/32".into(),
                preshared_key: String::new(),
            }],
            tun_interface: String::new(),
            interface_name: String::new(),
        });
        assert!(conf.contains("Jc = 5"));
        assert!(conf.contains("S4 = 16"));
        assert!(conf.contains("H1 = 1"));
        // I1-I5 на сервере НЕ пишутся (responder)
        assert!(!conf.contains("I1 = <b"));
    }

    #[test]
    fn header_key_normalization() {
        let hex = "0".repeat(64);
        let b64 = normalize_header_key(&hex).unwrap();
        assert_eq!(b64, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", "hex→base64");
        assert_eq!(normalize_header_key(&b64).unwrap(), b64);
        assert!(normalize_header_key("short").is_err());
    }

    #[test]
    fn cps_size_rejects_garbage() {
        assert!(cps_size("<b 0x01><r 8>").is_ok());
        assert!(cps_size("<b 0xZZ>").is_err());
        assert!(cps_size("<r 5000>").is_err(), ">1000 отказ");
        assert!(cps_size("no-tag").is_err());
    }
}

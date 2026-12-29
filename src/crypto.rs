//! crypto.rs — порт internal/chain/cryptogen.go (срез 1 шага 5, roadmap v2).
//! WG/AWG/Reality ключи — одна и та же зажатая X25519 пара (base64 raw url);
//! preshared — 32 случайных байта (base64 std); proxy password — 16 alnum.

// Потребители — шаги 6-7 (gen конфигов/юзеров) и UI.
#![allow(dead_code)]

use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use base64::Engine;
use rand::rngs::OsRng;
use rand::rngs::StdRng;
use rand::{Rng, RngCore, SeedableRng};
use x25519_dalek::{PublicKey, StaticSecret};

/// WG/AWG/Reality ключ-пара (Go: generateWGKeypair — clamp + X25519, base64
/// RawURL). Креды генерируются ОДИН раз и персистятся (правило #5).
pub fn wg_keypair() -> (String, String) {
    let mut priv_b = [0u8; 32];
    OsRng.fill_bytes(&mut priv_b);
    priv_b[0] &= 248;
    priv_b[31] &= 127;
    priv_b[31] |= 64;
    let secret = StaticSecret::from(priv_b);
    let pub_b = PublicKey::from(&secret);
    (B64_URL.encode(priv_b), B64_URL.encode(pub_b.as_bytes()))
}

/// Pub из приватного (для пер-синков и проверки золотых векторов).
pub fn wg_public(priv_b64: &str) -> Result<String, String> {
    let bytes = B64_URL
        .decode(priv_b64)
        .map_err(|e| format!("bad wg private key: {e}"))?;
    if bytes.len() != 32 {
        return Err(format!("bad wg private key length: {}", bytes.len()));
    }
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&bytes);
    let secret = StaticSecret::from(arr);
    Ok(B64_URL.encode(PublicKey::from(&secret).as_bytes()))
}

/// Reality pub из приватного С клампом (Go: publicKeyB64 — clamp перед
/// derive, чтобы hand-pasted неклампнутый ключ дал тот же pub, что xray).
pub fn reality_public(priv_b64: &str) -> Result<String, String> {
    let bytes = B64_URL
        .decode(priv_b64)
        .map_err(|e| format!("chain: decode private key: {e}"))?;
    if bytes.len() != 32 {
        return Err(format!("chain: bad private key length {}", bytes.len()));
    }
    let mut priv_arr = [0u8; 32];
    priv_arr.copy_from_slice(&bytes);
    priv_arr[0] &= 248;
    priv_arr[31] &= 127;
    priv_arr[31] |= 64;
    let secret = StaticSecret::from(priv_arr);
    Ok(B64_URL.encode(PublicKey::from(&secret).as_bytes()))
}

/// Preshared: base64 std 32 байт (Go: GenerateWGPresharedKey).
pub fn wg_preshared_key() -> String {
    let mut b = [0u8; 32];
    OsRng.fill_bytes(&mut b);
    B64_STD.encode(b)
}

/// Per-user AWG пара в base64 StdEncoding (Go: GenerateWireGuardKeypair —
/// именно Std, в отличие от транзитных ключей generateWGKeypair = RawURL).
pub fn wg_keypair_std() -> (String, String) {
    let mut priv_b = [0u8; 32];
    OsRng.fill_bytes(&mut priv_b);
    priv_b[0] &= 248;
    priv_b[31] &= 127;
    priv_b[31] |= 64;
    let secret = StaticSecret::from(priv_b);
    let pub_b = PublicKey::from(&secret);
    (B64_STD.encode(priv_b), B64_STD.encode(pub_b.as_bytes()))
}

/// UUIDv4 (36 символов) без uuid-крейта — Go: GenerateUUID.
pub fn uuid4() -> String {
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}{}{}{}-{}{}-{}{}-{}{}-{}{}{}{}{}{}",
        h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], h[8], h[9], h[10], h[11], h[12], h[13],
        h[14], h[15]
    )
}

/// Go: GenerateProxyPassword — 16 символов alnum, unbiased (indexed draw).
pub fn proxy_password() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut seed = [0u8; 32];
    OsRng.fill_bytes(&mut seed);
    let mut rng = StdRng::from_seed(seed);
    (0..16)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect()
}

/// Случайная hex-строка из n байт (HPK: hex 32 байт, mtproxy secret: 16 байт).
pub fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Случайное целое в [lo, hi] включительно (crypto/rand OsRng).
pub fn random_range(lo: i64, hi: i64) -> i64 {
    let span = (hi - lo + 1).max(1) as u64;
    let mut b = [0u8; 8];
    OsRng.fill_bytes(&mut b);
    lo + (u64::from_le_bytes(b) % span) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden из Go (cmd/abgolden2, снят и удалён): фиксированный зажатый
    /// скаляр → pub. Доказывает байт-совместимость ключей Go↔Rust.
    const GOLDEN_PRIV: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHl8";
    const GOLDEN_PUB: &str = "j0DFrbaPJWJK5bIU6nZ6bslNgp09e14a0bpvPiE4KF8";

    #[test]
    fn golden_x25519() {
        assert_eq!(wg_public(GOLDEN_PRIV).unwrap(), GOLDEN_PUB);
    }

    #[test]
    fn keypair_self_consistent() {
        let (priv_b64, pub_b64) = wg_keypair();
        assert_eq!(wg_public(&priv_b64).unwrap(), pub_b64);
        // ключи всегда 43 символа base64 raw url (32 байта)
        assert_eq!(priv_b64.len(), 43);
        assert_eq!(pub_b64.len(), 43);
    }

    #[test]
    fn psk_and_password() {
        let psk = wg_preshared_key();
        assert_eq!(psk.len(), 44); // 32 байта base64 std с паддингом
        let pw = proxy_password();
        assert_eq!(pw.len(), 16);
        assert!(pw.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn uuid_shape() {
        let u = uuid4();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[8..9], "-");
        assert_eq!(&u[13..14], "-");
        assert!(matches!(u.chars().nth(14), Some('4')), "v4");
        assert!(matches!(u.chars().nth(19).unwrap(), '8' | '9' | 'a' | 'b'));
    }

    #[test]
    fn hex_len() {
        assert_eq!(random_hex(32).len(), 64);
    }
}

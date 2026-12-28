//! store.rs — порт internal/chain/store_crypto.go + config.DefaultStorePath (v2).
//!
//! Формат файла байт-в-байт совместим с Go, поэтому v2 читает и пишет
//! существующие `store.json` / `store.json.key` БЕЗ миграции:
//!   encrypted = "ABENC1" || nonce(12) || AES-256-GCM(ciphertext || tag)
//! Файл без .key рядом — plaintext legacy, как в v1.

use crate::model;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::Value;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// 6-байтный заголовок зашифрованного стора ("Angry-Box Encrypted v1").
const ENC_MAGIC: &[u8; 6] = b"ABENC1";
const MASTER_KEY_SIZE: usize = 32;
const GCM_NONCE_SIZE: usize = 12;

#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    /// .key есть, но не 32 байта (Go: ErrShortMasterKey).
    ShortMasterKey,
    /// .key есть, но права шире 0600 (только Unix; Go: то же правило).
    #[cfg_attr(not(unix), allow(dead_code))]
    BadKeyMode(u32),
    /// Файл без magic "ABENC1" — расшифровывать нечего.
    NotEncrypted,
    Truncated,
    Decrypt(aes_gcm::Error),
    /// Стор зашифрован, но .key отсутствует.
    MissingKey,
    Json(serde_json::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Io(e) => write!(f, "store: io: {e}"),
            StoreError::ShortMasterKey => write!(f, "store: master key file must be 32 bytes"),
            StoreError::BadKeyMode(m) => {
                write!(f, "store: master key has mode {m:o}; require 0600")
            }
            StoreError::NotEncrypted => write!(f, "store: not encrypted (missing magic header)"),
            StoreError::Truncated => write!(f, "store: decrypt: truncated (no nonce)"),
            StoreError::Decrypt(_) => write!(f, "store: decrypt: cipher failure"),
            StoreError::MissingKey => write!(f, "store: encrypted store but .key file is missing"),
            StoreError::Json(e) => write!(f, "store: json: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        StoreError::Json(e)
    }
}

pub fn master_key_path(store_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.key", store_path.to_string_lossy()))
}

/// Пишет свежий 32-байтный ключ (0600 на Unix). Порт GenerateMasterKey.
pub fn generate_master_key(key_path: &Path) -> Result<(), StoreError> {
    let mut key = [0u8; MASTER_KEY_SIZE];
    OsRng.fill_bytes(&mut key);
    if let Some(dir) = key_path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)?;
        }
    }
    fs::write(key_path, key)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(key_path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Порт EnsureStoreKey: создаёт .key рядом со стором, если его нет, и
/// проверяет существующий. Возвращает путь к ключу.
pub fn ensure_store_key(store_path: &Path) -> Result<PathBuf, StoreError> {
    let kp = master_key_path(store_path);
    if !kp.exists() {
        generate_master_key(&kp)?;
    }
    load_master_key(&kp)?;
    Ok(kp)
}

/// None = файла нет (plaintext legacy mode, как в Go loadMasterKey).
fn load_master_key(key_path: &Path) -> Result<Option<[u8; MASTER_KEY_SIZE]>, StoreError> {
    let data = match fs::read(key_path) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(key_path)?.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(StoreError::BadKeyMode(mode));
        }
    }
    if data.len() != MASTER_KEY_SIZE {
        return Err(StoreError::ShortMasterKey);
    }
    let mut key = [0u8; MASTER_KEY_SIZE];
    key.copy_from_slice(&data);
    Ok(Some(key))
}

pub fn is_encrypted(data: &[u8]) -> bool {
    data.len() >= ENC_MAGIC.len() && &data[..ENC_MAGIC.len()] == ENC_MAGIC
}

/// Порт encryptStore: magic || nonce || GCM seal. Нонс случайный на каждую запись.
pub fn encrypt_store(data: &[u8], key: &[u8; MASTER_KEY_SIZE]) -> Result<Vec<u8>, StoreError> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| StoreError::ShortMasterKey)?;
    let mut nonce = [0u8; GCM_NONCE_SIZE];
    OsRng.fill_bytes(&mut nonce);
    let sealed = cipher
        .encrypt(Nonce::from_slice(&nonce), data)
        .map_err(StoreError::Decrypt)?;
    let mut out =
        Vec::with_capacity(ENC_MAGIC.len() + GCM_NONCE_SIZE + sealed.len());
    out.extend_from_slice(ENC_MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// Порт decryptStore. Ошибка NotEncrypted, если magic не совпал.
/// (Пока без вызовов в бинаре — станет used на шаге 2 roadmap; тест уже покрывает.)
#[allow(dead_code)]
pub fn decrypt_store(data: &[u8], key: &[u8; MASTER_KEY_SIZE]) -> Result<Vec<u8>, StoreError> {
    if !is_encrypted(data) {
        return Err(StoreError::NotEncrypted);
    }
    let rest = &data[ENC_MAGIC.len()..];
    if rest.len() < GCM_NONCE_SIZE {
        return Err(StoreError::Truncated);
    }
    let (nonce, ct) = rest.split_at(GCM_NONCE_SIZE);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| StoreError::ShortMasterKey)?;
    cipher
        .decrypt(Nonce::from_slice(nonce), ct)
        .map_err(StoreError::Decrypt)
}

/// Читает store.json: зашифрованный (если magic есть, нужен .key) или plaintext.
/// Возвращает (JSON, был_ли_шифрованный).
pub fn read_store(path: &Path) -> Result<(Value, bool), StoreError> {
    let data = fs::read(path)?;
    if is_encrypted(&data) {
        let key = load_master_key(&master_key_path(path))?.ok_or(StoreError::MissingKey)?;
        let plain = decrypt_store(&data, &key)?;
        Ok((serde_json::from_slice(&plain)?, true))
    } else {
        Ok((serde_json::from_slice(&data)?, false))
    }
}

/// Типизированное чтение: store.json → model::StoreFile (совместим с Go).
pub fn read_store_typed(path: &Path) -> Result<(model::StoreFile, bool), StoreError> {
    let (v, enc) = read_store(path)?;
    let sf = serde_json::from_value(v)?;
    Ok((sf, enc))
}

/// Типизированная запись стора.
pub fn write_store_file(path: &Path, sf: &model::StoreFile) -> Result<(), StoreError> {
    write_store(path, &serde_json::to_value(sf)?)
}

/// Пишет store.json (pretty JSON, как Go MarshalIndent). Если рядом есть .key —
/// шифрует (после ensure_store_key демон никогда не пишет plaintext).
/// (Пока без вызовов в бинаре — станет used на шаге 2 roadmap; тест уже покрывает.)
#[allow(dead_code)]
pub fn write_store(path: &Path, value: &Value) -> Result<(), StoreError> {
    let mut buf = Vec::new();
    serde_json::to_writer_pretty(&mut buf, value)?;
    match load_master_key(&master_key_path(path))? {
        Some(key) => fs::write(path, encrypt_store(&buf, &key)?),
        None => fs::write(path, buf),
    }?;
    Ok(())
}

/// Порт config.DefaultStorePath: root-aware, канонический абсолютный путь,
/// чтобы два инстанса всегда сходились на одном файле (split-brain защита v1).
pub fn default_store_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join("angry-box").join("store.json");
            }
        }
    }
    #[cfg(unix)]
    {
        if unsafe { libc::geteuid() } == 0 {
            return PathBuf::from("/var/lib/angry-box/store.json");
        }
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("angry-box").join("store.json");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("angry-box")
                    .join("store.json");
            }
        }
    }
    // Last-resort fallback v1: store рядом с cwd.
    PathBuf::from("store.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn golden_vector_from_go() {
        // Сгенерировано stdlib crypto/cipher GCM (схема chain.encryptStore):
        // key = 0xA5*32, nonce = 01..0c, payload = {"Revision":7}.
        let golden = unhex(
            "4142454e43310102030405060708090a0b0c\
             af54fde04f59155680229d8ccbd482d0c312c171deddf41d04a9a3dfc1f2",
        );
        let mut key = [0u8; MASTER_KEY_SIZE];
        key.fill(0xA5);
        assert!(is_encrypted(&golden));
        let plain = decrypt_store(&golden, &key).expect("Go-шифр обязан читаться в Rust");
        assert_eq!(plain, b"{\"Revision\":7}");
    }

    #[test]
    fn encrypted_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.json");
        ensure_store_key(&path).unwrap();
        let v = serde_json::json!({"Revision": 7, "Nodes": {}});
        write_store(&path, &v).unwrap();
        let (back, encrypted) = read_store(&path).unwrap();
        assert!(encrypted);
        assert_eq!(back, v);
    }

    #[test]
    fn plaintext_legacy_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.json");
        let v = serde_json::json!({"Revision": 1});
        write_store(&path, &v).unwrap(); // .key нет → plaintext
        let (back, encrypted) = read_store(&path).unwrap();
        assert!(!encrypted);
        assert_eq!(back, v);
    }

    #[test]
    fn typed_round_trip_and_schema_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.json");
        ensure_store_key(&path).unwrap();
        let mut sf = model::StoreFile::new();
        sf.revision = 9;
        sf.hosts = model::List(vec![model::Host {
            id: "h1".into(),
            addr: "1.2.3.4:22".into(),
            ..Default::default()
        }]);
        write_store_file(&path, &sf).unwrap();
        let (back, encrypted) = read_store_typed(&path).unwrap();
        assert!(encrypted);
        assert_eq!(back.schema_version, model::CURRENT_SCHEMA_VERSION);
        assert_eq!(back.revision, 9);
        assert_eq!(back.hosts[0].id, "h1");
        assert_eq!(back.hosts[0].addr, "1.2.3.4:22");
    }
}

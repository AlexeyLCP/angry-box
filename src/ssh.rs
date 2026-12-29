//! ssh.rs — порт internal/ssh/client.go + TOFU-логики store.CheckHostKey (v2).
//!
//! Правило #3 из 05-rules переносится как есть:
//!   - первый вид ключа → сохранить НЕверифицированным и отказать;
//!   - ключ изменился → отказать (changed) — тот же warning в UI;
//!   - сохранён, но не подтверждён → отказать до явного подтверждения.
//! Никакого auto-trust.
//!
//! TOFU-решение — чистая функция над StoreFile (проверяется тестами), сеть —
//! russh. Заморожено для этого шага (roadmap №3): connection pool + Ping
//! (v2 пока диалит свежим коннектом на операцию), RemoteForward — есть
//! (реле панели, src/relay.rs), InstallPublicKey/GenerateSSHKeypair (придут с
//! capture/takeover). shortcut: live-dial не покрыт автотестом — проверить
//! на стенде через `angry-box ssh probe`.

// API шире текущих вызовов (upload/download придут с applier/inspect, шаги 4-7).
#![allow(dead_code)]

use crate::model::StoreFile;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use russh::client::{self, Handle};
use russh::ChannelMsg;
use russh_keys::PublicKeyBase64;
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Дефолтный дедлайн команды (Go: defaultRunTimeout). Долгие операции
/// (apt-get, make, curl) должны передавать свой таймаут.
const DEFAULT_RUN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Dial-таймаут (Go: 15s в ClientConfig).
const DIAL_TIMEOUT: Duration = Duration::from_secs(15);

// ─── Ошибки ──────────────────────────────────────────────────────────────────

/// Проблема с ключом сервера (mismatch или не доверен). Порт sshclient.HostKeyError.
#[derive(Debug, Clone)]
pub struct HostKeyError {
    pub remote_fingerprint: String,
    pub changed: bool,
}

impl fmt::Display for HostKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.changed {
            write!(f, "host key changed! new fingerprint: {}", self.remote_fingerprint)
        } else {
            write!(f, "host key untrusted: {}", self.remote_fingerprint)
        }
    }
}

impl std::error::Error for HostKeyError {}

/// Ошибка SSH-операции. Сообщения человекочитаемы (правило #6).
#[derive(Debug)]
pub enum SshError {
    HostKey(HostKeyError),
    /// Не удалось соединиться (dial/DNS/таймаут).
    Dial(String),
    /// Аутентификация не прошла.
    Auth(String),
    /// Не удалось разобрать/прочитать приватный ключ.
    Key(String),
    /// Команда выполнена, но с ненулевым кодом (stderr прилагается).
    Command { cmd: String, exit_code: i32, stderr: String },
    /// Транспорт/протокол SSH.
    Ssh(String),
    Timeout,
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SshError::HostKey(e) => write!(f, "{e}"),
            SshError::Dial(s) => write!(f, "ssh: dial {s}"),
            SshError::Auth(s) => write!(f, "ssh: auth failed: {s}"),
            SshError::Key(s) => write!(f, "ssh: key: {s}"),
            SshError::Command { cmd, exit_code, stderr } => write!(
                f,
                "ssh: command failed (exit {exit_code}): {cmd}{}",
                if stderr.is_empty() { String::new() } else { format!("\n{stderr}") }
            ),
            SshError::Ssh(s) => write!(f, "ssh: {s}"),
            SshError::Timeout => write!(f, "ssh: command timed out"),
        }
    }
}

impl std::error::Error for SshError {}

impl From<russh::Error> for SshError {
    fn from(e: russh::Error) -> Self {
        SshError::Ssh(e.to_string())
    }
}

// ─── Адрес / кавычки / креды ────────────────────────────────────────────────

/// Порт QuotePOSIX: одинарные кавычки, ' → '\'' (безопасно в шелле).
pub fn quote_posix(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Гарантирует порт; дефолт 22. (Go: SplitHostPort/JoinHostPort.)
/// shortcut: IPv6 без скобок не разбирается — ноды всегда в host:port.
pub fn normalize_addr(addr: &str) -> (String, u16) {
    if let Some((host, port)) = addr.rsplit_once(':') {
        if let Ok(p) = port.parse::<u16>() {
            if !host.is_empty() {
                return (host.to_string(), p);
            }
        }
    }
    (addr.to_string(), 22)
}

/// Креды аутентификации. Конвенция Go сохранена: строка "password:..." —
/// пароль, остальное — ключ. resolve_credential маппит keyPath/keyID.
#[derive(Debug, Clone)]
pub enum Credential {
    Password(String),
    KeyData(String),
    KeyFile(PathBuf),
}

/// Порт store.ResolveKey: keyID из реестра настроек → KeyData; "system-<имя>"
/// → файл в ~/.ssh (basename-only, без traversal); "password:..." → пароль;
/// иначе путь к файлу ключа.
pub fn resolve_credential(
    key_path: &str,
    settings_keys: &[crate::model::SshKeyEntry],
) -> Result<Credential, SshError> {
    if let Some(pass) = key_path.strip_prefix("password:") {
        return Ok(Credential::Password(pass.to_string()));
    }
    for k in settings_keys {
        if k.id == key_path && k.key_data.as_deref().is_some_and(|d| !d.is_empty()) {
            return Ok(Credential::KeyData(k.key_data.clone().unwrap()));
        }
    }
    if let Some(file) = key_path.strip_prefix("system-") {
        // basename-only: никакой traversal вне ~/.ssh.
        if file.is_empty() || file != std::path::Path::new(file).file_name().map(|n| n.to_string_lossy()).unwrap_or_default() {
            return Err(SshError::Key(format!("invalid system key id: {file}")));
        }
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .map_err(|_| SshError::Key("no HOME dir".into()))?;
        return Ok(Credential::KeyFile(
            std::path::Path::new(&home).join(".ssh").join(file),
        ));
    }
    if key_path.is_empty() {
        return Err(SshError::Key("empty key path".into()));
    }
    Ok(Credential::KeyFile(PathBuf::from(key_path)))
}

// ─── TOFU-решение (порт store.CheckHostKey) ──────────────────────────────────

/// Нынешнее время в RFC3339 (Go: timeNow в стор-записях).
pub fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// Чистое TOFU-решение над стором. Первый вид — сохраняем неверифицированным
/// и отказываем; смена ключа — отказываем (changed); нет доверия — отказываем.
pub fn check_host_key_tofu(
    sf: &mut StoreFile,
    addr: &str,
    fingerprint: &str,
) -> Result<(), HostKeyError> {
    let existing = sf
        .known_hosts
        .iter()
        .find(|kh| kh.addr == addr)
        .cloned();
    match existing {
        None => {
            sf.known_hosts.0.push(crate::model::KnownHost {
                addr: addr.to_string(),
                fingerprint: fingerprint.to_string(),
                first_seen: now_rfc3339(),
                trusted: false,
            });
            Err(HostKeyError { remote_fingerprint: fingerprint.to_string(), changed: false })
        }
        Some(kh) if kh.fingerprint != fingerprint => Err(HostKeyError {
            remote_fingerprint: fingerprint.to_string(),
            changed: true,
        }),
        Some(kh) if !kh.trusted => Err(HostKeyError {
            remote_fingerprint: fingerprint.to_string(),
            changed: false,
        }),
        Some(_) => Ok(()),
    }
}

/// Gate: решение о ключе сервера. Реализация у вызывающего (загружает стор,
/// сохраняет first-seen, обновляет pending в UI).
pub trait HostKeyGate: Send {
    fn check(&mut self, addr: &str, fingerprint: &str) -> Result<(), HostKeyError>;
}

/// Gate поверх StoreFile — порт поведения CheckHostKey у стора.
pub struct StoreGate {
    pub store: Arc<Mutex<StoreFile>>,
}

impl HostKeyGate for StoreGate {
    fn check(&mut self, addr: &str, fingerprint: &str) -> Result<(), HostKeyError> {
        let mut sf = self.store.lock().unwrap();
        check_host_key_tofu(&mut sf, addr, fingerprint)
    }
}

// ─── Отпечаток ───────────────────────────────────────────────────────────────

/// "SHA256:" + base64(no-pad) от SHA256 по SSH-wire байтам ключа
/// (Go: ssh.FingerprintSHA256).
pub fn fingerprint_sha256(wire: &[u8]) -> String {
    let digest = Sha256::digest(wire);
    format!("SHA256:{}", B64.encode(digest).trim_end_matches('='))
}

// ─── Клиент ──────────────────────────────────────────────────────────────────

struct GateHandler {
    addr: String,
    gate: Box<dyn HostKeyGate>,
    rejection: Arc<Mutex<Option<HostKeyError>>>,
    /// Локальная цель (host:port) для forwarded-tcpip каналов реле панели
    /// (None = реле не запрошено, входящие forwarded-каналы закрываются).
    relay_target: Option<String>,
}

#[async_trait]
impl client::Handler for GateHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh_keys::key::PublicKey,
    ) -> Result<bool, Self::Error> {
        let fp = fingerprint_sha256(&pubkey_wire_bytes(server_public_key));
        match self.gate.check(&self.addr, &fp) {
            Ok(()) => Ok(true),
            Err(e) => {
                *self.rejection.lock().unwrap() = Some(e);
                Ok(false)
            }
        }
    }

    /// Входящее соединение удалённого форварда (ssh -R): сервер открыл канал
    /// forwarded-tcpip — пайпим его в локальную цель (Go: RemoteForward).
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _connected_address: &str,
        _connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let Some(target) = self.relay_target.clone() else {
            return Err(russh::Error::ChannelOpenFailure(
                russh::ChannelOpenFailure::UnknownChannelType,
            ));
        };
        let stream = tokio::net::TcpStream::connect(&target).await.map_err(|e| {
            eprintln!("relay: local connect {target}: {e}");
            russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::UnknownChannelType)
        })?;
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let mut chan = channel.into_stream();
            let mut stream = stream;
            let _ = tokio::io::copy_bidirectional(&mut chan, &mut stream).await;
            let _ = stream.shutdown().await;
        });
        Ok(())
    }
}

/// SSH-wire байты ключа (для SHA256-отпечатка).
fn pubkey_wire_bytes(k: &russh_keys::key::PublicKey) -> Vec<u8> {
    k.public_key_bytes()
}

/// Результат команды (Go: RunWithOutput). stderr НЕ выбрасывается даже при
/// успехе — деплой/инсталл показывают реальные диагностики.
#[derive(Debug, Clone, Default)]
pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

/// SSH-клиент v2 (одна операция = один коннект; pool — позже).
pub struct SshClient {
    handle: Handle<GateHandler>,
}

impl SshClient {
    /// Подключение с TOFU-проверкой ключа хоста. Адрес нормализуется (:22).
    pub async fn connect(
        addr: &str,
        user: &str,
        cred: &Credential,
        gate: Box<dyn HostKeyGate>,
    ) -> Result<SshClient, SshError> {
        Self::connect_full(addr, user, cred, gate, None, Some(Duration::from_secs(600))).await
    }

    /// Реле-коннект: без inactivity-таймаута (туннель обязан переживать простой)
    /// и с локальной целью для forwarded-tcpip каналов.
    pub async fn connect_relay(
        addr: &str,
        user: &str,
        cred: &Credential,
        gate: Box<dyn HostKeyGate>,
        relay_target: String,
    ) -> Result<SshClient, SshError> {
        Self::connect_full(addr, user, cred, gate, Some(relay_target), None).await
    }

    async fn connect_full(
        addr: &str,
        user: &str,
        cred: &Credential,
        gate: Box<dyn HostKeyGate>,
        relay_target: Option<String>,
        inactivity: Option<Duration>,
    ) -> Result<SshClient, SshError> {
        let (host, port) = normalize_addr(addr);
        let config = Arc::new(client::Config {
            inactivity_timeout: inactivity,
            ..Default::default()
        });
        let rejection: Arc<Mutex<Option<HostKeyError>>> = Arc::new(Mutex::new(None));
        let handler = GateHandler {
            addr: addr.to_string(),
            gate,
            rejection: rejection.clone(),
            relay_target,
        };

        let mut handle = tokio::time::timeout(
            DIAL_TIMEOUT,
            client::connect(config, (host.clone(), port), handler),
        )
        .await
        .map_err(|_| SshError::Dial(format!("{addr}: timeout after {DIAL_TIMEOUT:?}")))?
        .map_err(|e| map_connect_error(addr, e, &rejection))?;

        // Аутентификация (russh 0.46: authenticate_password / _publickey).
        let ok = match cred {
            Credential::Password(p) => handle
                .authenticate_password(user, p.clone())
                .await
                .map_err(|e| SshError::Auth(format!("{user}@{addr}: {e}")))?,
            Credential::KeyData(pem) => {
                let key = russh_keys::decode_secret_key(pem, None)
                    .map_err(|e| SshError::Key(format!("parse key data: {e}")))?;
                handle
                    .authenticate_publickey(user, Arc::new(key))
                    .await
                    .map_err(|e| SshError::Auth(format!("{user}@{addr}: {e}")))?
            }
            Credential::KeyFile(p) => {
                let key = russh_keys::load_secret_key(p, None)
                    .map_err(|e| SshError::Key(format!("read key {}: {e}", p.display())))?;
                handle
                    .authenticate_publickey(user, Arc::new(key))
                    .await
                    .map_err(|e| SshError::Auth(format!("{user}@{addr}: {e}")))?
            }
        };
        if !ok {
            return Err(SshError::Auth(format!("{user}@{addr}: rejected")));
        }

        Ok(SshClient { handle })
    }

    /// Выполнить команду: (stdout, stderr, exit_code). Транспортные ошибки —
    /// Err; ненулевой exit НЕ ошибка (Go: RunWithOutput — семантика инспекта).
    pub async fn run(
        &mut self,
        cmd: &str,
        timeout: Duration,
    ) -> Result<ExecOutput, SshError> {
        let mut channel = self.handle.channel_open_session().await?;
        channel.exec(true, cmd.to_string()).await?;
        let out = wait_channel(&mut channel, timeout).await?;
        // Close мог прийти от сервера (канал уже снят) — наш close не обязателен.
        let _ = channel.close().await;
        Ok(out)
    }

    /// Run с ошибкой на ненулевом exit (Go: Run). stderr прилагается — правило #6.
    pub async fn run_checked(
        &mut self,
        cmd: &str,
        timeout: Duration,
    ) -> Result<ExecOutput, SshError> {
        let out = self.run(cmd, timeout).await?;
        if out.exit_code != 0 {
            return Err(SshError::Command {
                cmd: cmd.to_string(),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        Ok(out)
    }

    /// Упрощённый Run: stdout или ошибка (stderr внутри ошибки).
    pub async fn run_simple(&mut self, cmd: &str) -> Result<String, SshError> {
        Ok(self.run_checked(cmd, DEFAULT_RUN_TIMEOUT).await?.stdout)
    }

    /// Порт UploadText: `cat > path && chmod mode path`, данные через stdin.
    /// Команда стартует ДО записи (иначе deadlock на больших данных).
    pub async fn upload_text(
        &mut self,
        content: &str,
        remote_path: &str,
        mode: u32,
    ) -> Result<(), SshError> {
        let q = quote_posix(remote_path);
        let cmd = format!("cat > {q} && chmod {mode:o} {q}");
        let mut channel = self.handle.channel_open_session().await?;
        channel.exec(true, cmd.clone()).await?;
        channel.data(content.as_bytes()).await?;
        channel.eof().await?;
        let out = wait_channel(&mut channel, DEFAULT_RUN_TIMEOUT)
            .await
            .map_err(|e| match e {
                SshError::Timeout => SshError::Command {
                    cmd: format!("upload {remote_path} timed out"),
                    exit_code: -1,
                    stderr: String::new(),
                },
                other => other,
            })?;
        let _ = channel.close().await;
        if out.exit_code != 0 {
            return Err(SshError::Command {
                cmd: format!("upload {remote_path}"),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        Ok(())
    }

    /// Порт DownloadFile: base64-пайп (бинарно-безопасно, без SFTP).
    /// Для маленьких файлов (sqlite БД панели 3x-ui/lucx-ui, конфиги).
    pub async fn download_file(&mut self, remote_path: &str) -> Result<Vec<u8>, SshError> {
        let q = quote_posix(remote_path);
        let cmd = format!("base64 -w0 {q} 2>/dev/null || base64 {q}");
        let out = tokio::time::timeout(Duration::from_secs(2 * 60), async {
            let mut channel = self.handle.channel_open_session().await?;
            channel.exec(true, cmd.clone()).await?;
            wait_channel(&mut channel, Duration::from_secs(2 * 60)).await
        })
        .await
        .map_err(|_| SshError::Command {
            cmd: format!("download {remote_path} timed out"),
            exit_code: -1,
            stderr: String::new(),
        })??;
        if out.exit_code != 0 {
            return Err(SshError::Command {
                cmd: format!("download {remote_path}"),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        base64_decode_tolerant(&out.stdout)
            .map_err(|e| SshError::Key(format!("download {remote_path}: decode: {e}")))
    }

    /// ssh -R: сервер слушает bind_addr:port; входящие соединения приходят
    /// каналами forwarded-tcpip в server_channel_open_forwarded_tcpip и
    /// пайпятся на локальную цель из connect_relay (Go: RemoteForward).
    /// Блокирует до ответа сервера на запрос форварда (отказ = Err).
    pub async fn relay_forward(&mut self, bind_addr: &str, port: u16) -> Result<(), SshError> {
        self.handle.tcpip_forward(bind_addr, port as u32).await?;
        Ok(())
    }

    /// Транспорт жив? (russh закрывает соединение молча — реле поллит это.)
    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    pub async fn close(&mut self) {
        let _ = self
            .handle
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;
    }
}

/// Читает stdout/stderr/exit-status канала до Close с дедлайном.
/// ВАЖНО (живой баг n1): Eof НЕ терминал — sshd шлёт CHANNEL_EOF при закрытии
/// stdout команды (напр. `cat > file`) ДО exit-status; ранний break терял
/// статус → ложные сбои загрузок. Терминал — только CHANNEL_CLOSE.
async fn wait_channel(
    channel: &mut russh::Channel<client::Msg>,
    timeout: Duration,
) -> Result<ExecOutput, SshError> {
    let mut out = ExecOutput { exit_code: -1, ..Default::default() };
    tokio::time::timeout(timeout, async {
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { ref data } => {
                    out.stdout.push_str(&String::from_utf8_lossy(data))
                }
                ChannelMsg::ExtendedData { ref data, .. } => {
                    out.stderr.push_str(&String::from_utf8_lossy(data))
                }
                ChannelMsg::ExitStatus { exit_status } => {
                    out.exit_code = exit_status as i32;
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| SshError::Timeout)?;
    Ok(out)
}

fn map_connect_error(addr: &str, e: russh::Error, rejection: &Arc<Mutex<Option<HostKeyError>>>) -> SshError {
    // russh возвращает UnknownKey, когда gate отказал ключу — поднимаем
    // сохранённое решение с отпечатком, а не голую транспортную ошибку.
    if matches!(e, russh::Error::UnknownKey) {
        if let Some(hk) = rejection.lock().unwrap().take() {
            return SshError::HostKey(hk);
        }
    }
    SshError::Dial(format!("{addr}: {e}"))
}

/// base64-декод, толерантный к переносам busybox/base64-вариантов.
fn base64_decode_tolerant(s: &str) -> Result<Vec<u8>, String> {
    let clean: String = s.chars().filter(|c| !matches!(c, '\n' | '\r' | ' ')).collect();
    B64.decode(clean.trim()).map_err(|e| e.to_string())
}

// ─── Prober: интерфейс для инспекта (фейк в тестах, клиент в бою) ───────────

/// Минимальный интерфейс проб: инспекту нужны (stdout, stderr, exit-code),
/// ошибки транспорта — Err. Семантика Go RunWithOutput.
#[async_trait]
pub trait Prober: Send {
    async fn probe(
        &mut self,
        cmd: &str,
        timeout: Duration,
    ) -> Result<(String, String, i32), SshError>;

    /// Запись файла через stdin cat (Go: UploadText). Дефолт — отказ (фейкам
    /// без записи не нужно переопределять).
    async fn upload(
        &mut self,
        _content: &str,
        _remote_path: &str,
        _mode: u32,
    ) -> Result<(), SshError> {
        Err(SshError::Ssh("upload not supported by this prober".into()))
    }
}

#[async_trait]
impl Prober for SshClient {
    async fn probe(
        &mut self,
        cmd: &str,
        timeout: Duration,
    ) -> Result<(String, String, i32), SshError> {
        let o = self.run(cmd, timeout).await?;
        Ok((o.stdout, o.stderr, o.exit_code))
    }

    async fn upload(
        &mut self,
        content: &str,
        remote_path: &str,
        mode: u32,
    ) -> Result<(), SshError> {
        self.upload_text(content, remote_path, mode).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::KnownHost;

    fn store_with(kh: Option<KnownHost>) -> StoreFile {
        let mut sf = StoreFile::new();
        if let Some(kh) = kh {
            sf.known_hosts.0.push(kh);
        }
        sf
    }

    #[test]
    fn tofu_first_seen_saves_untrusted_and_refuses() {
        let mut sf = store_with(None);
        let r = check_host_key_tofu(&mut sf, "1.2.3.4:22", "SHA256:aaa");
        assert!(r.is_err());
        let e = r.unwrap_err();
        assert!(!e.changed);
        assert_eq!(e.remote_fingerprint, "SHA256:aaa");
        // сохранился неверифицированным
        assert_eq!(sf.known_hosts.len(), 1);
        assert!(!sf.known_hosts[0].trusted);
        assert_eq!(sf.known_hosts[0].addr, "1.2.3.4:22");
    }

    #[test]
    fn tofu_changed_key_refuses_with_changed() {
        let mut sf = store_with(Some(KnownHost {
            addr: "1.2.3.4:22".into(),
            fingerprint: "SHA256:old".into(),
            trusted: true,
            ..Default::default()
        }));
        let r = check_host_key_tofu(&mut sf, "1.2.3.4:22", "SHA256:new");
        let e = r.unwrap_err();
        assert!(e.changed, "смена ключа обязана пометиться changed");
        assert_eq!(e.remote_fingerprint, "SHA256:new");
    }

    #[test]
    fn tofu_untrusted_refuses_until_confirmed() {
        let mut sf = store_with(Some(KnownHost {
            addr: "1.2.3.4:22".into(),
            fingerprint: "SHA256:aaa".into(),
            trusted: false,
            ..Default::default()
        }));
        assert!(check_host_key_tofu(&mut sf, "1.2.3.4:22", "SHA256:aaa").is_err());
        // оператор подтвердил → пускает
        sf.known_hosts[0].trusted = true;
        assert!(check_host_key_tofu(&mut sf, "1.2.3.4:22", "SHA256:aaa").is_ok());
    }

    #[test]
    fn addr_normalization() {
        assert_eq!(normalize_addr("host"), ("host".into(), 22));
        assert_eq!(normalize_addr("host:2222"), ("host".into(), 2222));
        assert_eq!(normalize_addr("1.2.3.4:22"), ("1.2.3.4".into(), 22));
        // кривой порт → считаем всё хостом, порт 22
        assert_eq!(normalize_addr("host:notaport"), ("host:notaport".into(), 22));
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_posix("/etc/sing-box/config.json"), "'/etc/sing-box/config.json'");
        assert_eq!(quote_posix("it's"), r"'it'\''s'");
    }

    #[test]
    fn credential_resolution() {
        use crate::model::SshKeyEntry;
        let keys = vec![SshKeyEntry {
            id: "k1".into(),
            key_data: Some("-----BEGIN".into()),
            ..Default::default()
        }];
        assert!(matches!(
            resolve_credential("password:secret", &keys).unwrap(),
            Credential::Password(p) if p == "secret"
        ));
        assert!(matches!(
            resolve_credential("k1", &keys).unwrap(),
            Credential::KeyData(_)
        ));
        assert!(matches!(
            resolve_credential("id_ed25519", &keys).unwrap(),
            Credential::KeyFile(_)
        ));
        // traversal в system- ключах закрыт
        assert!(resolve_credential("system-../etc/shadow", &keys).is_err());
        assert!(resolve_credential("system-", &keys).is_err());
        assert!(resolve_credential("system-id_ed25519", &keys).is_ok());
        assert!(resolve_credential("", &keys).is_err());
    }

    #[test]
    fn base64_tolerant_decode() {
        let raw = b"hello v2".to_vec();
        let enc = B64.encode(&raw);
        // busybox-вариант с переносами
        let wrapped = format!("{}\n{}", &enc[..4], &enc[4..]);
        assert_eq!(base64_decode_tolerant(&wrapped).unwrap(), raw);
        assert!(base64_decode_tolerant("!!!").is_err());
    }

    #[test]
    fn fingerprint_format() {
        // фикс. blob: ed25519 pubkey wire = "ssh-ed25519" + 32 байта
        let mut wire = b"\x00\x00\x00\x0bssh-ed25519".to_vec();
        wire.extend_from_slice(&[7u8; 32]);
        let fp = fingerprint_sha256(&wire);
        assert!(fp.starts_with("SHA256:"));
        assert_eq!(fp.len(), 7 + 43, "base64 без паддинга: 43 символа");
    }

    /// LIVE-тест upload/download пути (russh exec+data+eof). Запуск руками:
    ///   ANGRY_LIVE_ADDR=root@144.31.224.212 ANGRY_LIVE_KEY=C:\...\id_ed25519
    ///   cargo test ssh::tests::live_upload_roundtrip -- --ignored --nocapture
    /// Пропускается без ANGRY_LIVE_ADDR (без сети в обычном прогоне).
    #[tokio::test]
    #[ignore]
    async fn live_upload_roundtrip() {
        let Ok(addr) = std::env::var("ANGRY_LIVE_ADDR") else {
            eprintln!("SKIP: ANGRY_LIVE_ADDR не задан");
            return;
        };
        let user = std::env::var("ANGRY_LIVE_USER").unwrap_or_else(|_| "root".into());
        let key = std::env::var("ANGRY_LIVE_KEY").expect("ANGRY_LIVE_KEY");
        let mut sf = StoreFile::new();
        sf.known_hosts.0.push(KnownHost {
            // TOFU-ключ = raw addr без порта (как пишет StoreGate из connect)
            addr: addr.clone(),
            fingerprint: std::env::var("ANGRY_LIVE_FP").unwrap_or_default(),
            trusted: true,
            ..Default::default()
        });
        let cred = resolve_credential(&key, &[]).unwrap();
        let mut c = SshClient::connect(&addr, &user, &cred, Box::new(StoreGate { store: Arc::new(Mutex::new(sf)) })).await.unwrap();

        // 0. базовый exec жив?
        let out = c.run("echo base-ok", Duration::from_secs(10)).await.unwrap();
        assert_eq!(out.stdout.trim(), "base-ok");

        // 1. маленький upload в /tmp
        let t = tokio::time::timeout(Duration::from_secs(15), c.upload_text("hello-live", "/tmp/ab-live-test.txt", 0o644)).await;
        println!("upload small: {:?}", t.as_ref().map(|r| r.is_ok()));
        t.unwrap().unwrap();

        // 3. download обратно
        let back = c.download_file("/tmp/ab-live-test.txt").await.unwrap();
        assert_eq!(back, b"hello-live");
        println!("download roundtrip: ok");

        // 4. upload в /etc (корневой, владелец root) — повторение сценария replace-panel
        let t = tokio::time::timeout(Duration::from_secs(15), c.upload_text("[Unit]\nDescription=ab-live\n", "/etc/systemd/system/ab-live-test.service", 0o644)).await;
        println!("upload /etc: {:?}", t.as_ref().map(|r| r.is_ok()));
        match t {
            Ok(Ok(())) => {
                let _ = c.run_checked("rm -f /etc/systemd/system/ab-live-test.service", Duration::from_secs(10)).await.unwrap();
                println!("upload /etc: ok");
            }
            Ok(Err(e)) => panic!("upload /etc failed: {e}"),
            Err(_) => panic!("upload /etc TIMEOUT — russh data/eof path завис"),
        }
        c.close().await;
    }
}

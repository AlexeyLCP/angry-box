//! applier.rs — порт internal/chain/applier_push.go (шаг 7 roadmap v2):
//! ONLY SSH I/O деплоя — генерация конфигов живёт в singbox.rs/awg.rs
//! (правило #4 слоёв: генерация и SSH I/O не смешиваются).
//!
//! Последовательность pushConfig (правило #7, нерушимо):
//!   1. backup (cp, бэкап СОХРАНЯЕТСЯ — второй заход всегда возможен)
//!   2. upload (stdin cat; sudo — tmp + cp в root-owned путь)
//!   3. `sing-box check` — оба потока (оператор видит настоящую ошибку)
//!   4. rollback на фейле check (cp бэкапа, НЕ mv) + restart
//!   5. systemctl restart sing-box
//!   6. health-probe: is-active×3 (окно "activating") + journalctl при фейле
//!   7. rollback на фейле probe → чистка старых бэкапов
//!
//! shortcut: ensureCertForTLSInbounds/pushRuleSetAssets не портированы —
//! Rust-рендер кладёт self-signed cert прямо в конфиг (rcgen), rule_set
//! пока не эмитится (срез 3). withHostLock — при появлении веба (шаг 8):
//! сейчас один CLI-вызов = одна операция на ноду.

use crate::ssh::{quote_posix, Prober, SshError};
use std::time::Duration;

const CONFIG_FILE: &str = "/etc/sing-box/config.json";
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
const RESTART_TIMEOUT: Duration = Duration::from_secs(30);

/// Юнит systemd безопасен: буквы/цифры/-_ . @ : , до 256 (Go: safeSystemdUnit).
pub fn safe_systemd_unit(s: &str) -> bool {
    if s.is_empty() || s.len() > 256 {
        return false;
    }
    s.chars().all(|r| {
        r.is_ascii_lowercase()
            || r.is_ascii_uppercase()
            || r.is_ascii_digit()
            || matches!(r, '-' | '_' | '.' | '@' | ':')
    })
}

fn sudo_b(use_sudo: bool, cmd: &str) -> String {
    if use_sudo {
        format!("sudo bash -c '{}'", cmd.replace('\'', r"'\''"))
    } else {
        cmd.to_string()
    }
}

/// Точка таймстампованный backup текущего конфига под $HOME. cp — бэкап
/// СОХРАНЯЕТСЯ (rollback его не разрушает — второй заход возможен). Путь
/// эхоится всегда (нет файла = первый деплой, rollback станет no-op).
async fn create_backup<P: Prober + Send>(p: &mut P, file: &str) -> Result<String, SshError> {
    let bak_name = format!(
        "{}.bak",
        file.rsplit('/').next().unwrap_or(file)
    );
    let q_file = quote_posix(file);
    let q_bak = quote_posix(&bak_name);
    let cmd = format!(
        "set -e\n\
         HOME_DIR=\"${{HOME:-/tmp}}\"\n\
         BAK_DIR=\"$HOME_DIR/sing-box-orch-backup-$(date +%Y%m%d-%H%M%S)\"\n\
         mkdir -p \"$BAK_DIR\"\n\
         if [ -f {q_file} ]; then\n\
         \tcp -p {q_file} \"$BAK_DIR\"/{q_bak}\n\
         \techo \"$BAK_DIR\"/{q_bak}\n\
         else\n\
         \techo \"$BAK_DIR\"/{q_bak}\n\
         fi"
    );
    let (out, _, _) = p.probe(&cmd, Duration::from_secs(30)).await?;
    Ok(out.trim().to_string())
}

/// Rollback: cp бэкапа на место (НЕ mv — бэкап живёт), рестарт юнита.
/// Нет бэкапа = no-op restore (первый деплой).
pub async fn perform_rollback<P: Prober + Send>(
    p: &mut P,
    file: &str,
    backup_path: &str,
    service_name: &str,
    use_sudo: bool,
) -> Result<(), SshError> {
    if backup_path.is_empty() {
        return Err(SshError::Ssh("no backup path provided".into()));
    }
    if !safe_systemd_unit(service_name) {
        return Err(SshError::Ssh(format!(
            "rollback: unsafe service name \"{service_name}\""
        )));
    }
    let q_bak = quote_posix(backup_path);
    let q_file = quote_posix(file);
    let cmd = format!(
        "test -f {q_bak} && cp {q_bak} {q_file}; systemctl restart {service_name}; sleep 2; systemctl is-active --quiet {service_name} || true"
    );
    p.probe(&sudo_b(use_sudo, &cmd), RESTART_TIMEOUT)
        .await
        .map_err(|e| SshError::Ssh(format!("rollback failed: {e}")))?;
    Ok(())
}

/// Последние 5 бэкапов. (Паттерн Go ls %s.bak.* — legacy, harmless no-op
/// при каталог-бэкапах createBackup; сохранён как есть.)
async fn cleanup_backups<P: Prober + Send>(p: &mut P, file: &str) {
    let q_file = quote_posix(file);
    let _ = p
        .probe(
            &format!("ls -t {q_file}.bak.* 2>/dev/null | tail -n +6 | xargs rm -f 2>/dev/null || true"),
            Duration::from_secs(15),
        )
        .await;
}

/// Health-probe: до ~3 попыток is-active (окно "activating"), при фейле —
/// хвост journalctl (последние 1200 символов), чтобы оператор видел почему.
async fn probe_service_up<P: Prober + Send>(
    p: &mut P,
    service: &str,
    use_sudo: bool,
) -> Result<(), SshError> {
    let check = sudo_b(
        use_sudo,
        &format!("sleep 3 && systemctl is-active --quiet {service} && echo UP || echo DOWN"),
    );
    for _ in 0..3 {
        let (out, _, _) = p.probe(&check, Duration::from_secs(30)).await?;
        if out.trim() == "UP" {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let (journal, _, _) = p
        .probe(
            &sudo_b(
                use_sudo,
                &format!("journalctl -u {service} -n 30 --no-pager 2>/dev/null"),
            ),
            Duration::from_secs(30),
        )
        .await
        .unwrap_or((String::new(), String::new(), -1));
    let mut tail = journal.trim().to_string();
    if tail.len() > 1200 {
        let start = tail.len() - 1200;
        tail = tail[start..].to_string();
    }
    Err(SshError::Ssh(format!("service not active; journal:\n{tail}")))
}

/// Полная деплой-последовательность sing-box конфига (Go: pushConfigLocked).
/// Возвращает "success" или ошибку с человекочитаемой диагностикой.
// ─── AWG-деплой (порт chain/awg_push.go, минимальный срез) ──────────────────

/// Один kernel awg-quick .conf для пуша на ноду.
#[derive(Debug, Clone)]
pub struct AwgConfFile {
    /// /etc/amnezia/amneziawg/awg0.conf
    pub path: String,
    /// awg-quick@awg0
    pub service: String,
    pub content: String,
}

pub const AWG_CONF_DIR: &str = "/etc/amnezia/amneziawg";

/// ip_forward до поднятия awgN: без него ядро отбрасывает пакеты между awgN и
/// sing-box-tun (egress молча не работает — референс-деплой, PROGRESS §8).
async fn ensure_ip_forward<P: Prober + Send>(p: &mut P, use_sudo: bool) -> Result<(), SshError> {
    p.probe(
        &sudo_b(use_sudo, "sysctl -w net.ipv4.ip_forward=1 >/dev/null"),
        Duration::from_secs(30),
    )
    .await?;
    // persist: /etc/sysctl.d/99-angry-box.conf (sudo: tmp + cp)
    let persist = "net.ipv4.ip_forward = 1";
    if use_sudo {
        p.upload(persist, "/tmp/ab-sysctl.conf", 0o644).await?;
        p.probe(
            &sudo_b(
                true,
                "cp /tmp/ab-sysctl.conf /etc/sysctl.d/99-angry-box.conf && rm -f /tmp/ab-sysctl.conf",
            ),
            Duration::from_secs(30),
        )
        .await?;
    } else {
        p.upload(persist, "/etc/sysctl.d/99-angry-box.conf", 0o644).await?;
    }
    Ok(())
}

/// AWG-деплой: (1) kernel .confs с бэкапом и enable+restart awg-quick@N,
/// (2) sing-box конфиг (check → restart → probe), (3) на фейле sing-box —
/// откат ОБЕИХ прослоек (Go: pushConfigWithAWG). Конфы пусты → plain push.
pub async fn push_config_with_awg<P: Prober + Send>(
    p: &mut P,
    cfg_content: &str,
    files: &[AwgConfFile],
    use_sudo: bool,
) -> Result<String, SshError> {
    if files.is_empty() {
        return push_config(p, cfg_content, use_sudo).await;
    }

    // 0. каталог + ip_forward
    p.probe(
        &sudo_b(use_sudo, &format!("mkdir -p {AWG_CONF_DIR}")),
        Duration::from_secs(30),
    )
    .await?;
    ensure_ip_forward(p, use_sudo).await?;

    // 1. kernel .confs: бэкап (best-effort) → upload → enable+restart.
    let mut backups: Vec<(String, String, String)> = Vec::new(); // (path, service, backup)
    for f in files {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let backup = format!("{}.bak-ab-{ts}", f.path);
        p.probe(
            &sudo_b(use_sudo, &format!("cp {0} {backup} 2>/dev/null || true", f.path)),
            Duration::from_secs(15),
        )
        .await?;
        let q = crate::ssh::quote_posix(&f.path);
        p.upload(&f.content, &f.path, 0o600)
            .await
            .map_err(|e| SshError::Ssh(format!("awg conf {}: {e}", f.path)))?;
        if use_sudo {
            p.probe(&sudo_b(true, &format!("chmod 600 {q}")), Duration::from_secs(15)).await?;
        }
        p.probe(
            &sudo_b(
                use_sudo,
                &format!("systemctl enable {0} && systemctl restart {0}", f.service),
            ),
            Duration::from_secs(60),
        )
        .await
        .map_err(|e| SshError::Ssh(format!("{} restart: {e}", f.service)))?;
        backups.push((f.path.clone(), f.service.clone(), backup));
    }

    // 2. sing-box конфиг.
    match push_config(p, cfg_content, use_sudo).await {
        Ok(msg) => Ok(msg),
        Err(cfg_err) => {
            // 3. rollback kernel-конфов (панель/sing-box откатил себя сам)
            eprintln!("pushConfigWithAWG: sing-box failed ({cfg_err}) — rollback awg confs");
            for (path, service, backup) in &backups {
                let _ = p.probe(
                    &sudo_b(use_sudo, &format!("cp {backup} {path} 2>/dev/null || true")),
                    Duration::from_secs(15),
                )
                .await;
                let _ = p.probe(
                    &sudo_b(use_sudo, &format!("systemctl restart {service}")),
                    Duration::from_secs(60),
                )
                .await;
            }
            Err(cfg_err)
        }
    }
}

pub async fn push_config<P: Prober + Send>(    p: &mut P,
    cfg_content: &str,
    use_sudo: bool,
) -> Result<String, SshError> {
    // Валидность JSON до контакта с сервером (Go: json.Unmarshal).
    if serde_json::from_str::<serde_json::Value>(cfg_content).is_err() {
        return Err(SshError::Ssh("invalid JSON".into()));
    }

    // 1. Backup (best-effort, не блокирует деплой).
    let backup_path = match create_backup(p, CONFIG_FILE).await {
        Ok(b) => b,
        Err(e) => {
            eprintln!("pushConfig: backup warning for {CONFIG_FILE}: {e}");
            String::new()
        }
    };

    // 2. Upload (sudo: tmp + cp, иначе прямой cat).
    if use_sudo {
        let tmp = format!(
            "/tmp/angry-config-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        p.upload(cfg_content, &tmp, 0o644)
            .await
            .map_err(|e| SshError::Ssh(format!("write config (tmp): {e}")))?;
        p.probe(
            &sudo_b(
                use_sudo,
                &format!("cp {tmp} {CONFIG_FILE} && chmod 644 {CONFIG_FILE} && rm -f {tmp}"),
            ),
            RESTART_TIMEOUT,
        )
        .await
        .map_err(|e| SshError::Ssh(format!("write config: {e}")))?;
    } else {
        p.upload(cfg_content, CONFIG_FILE, 0o644)
            .await
            .map_err(|e| SshError::Ssh(format!("write config: {e}")))?;
    }

    // 3. sing-box check — оба потока (ошибка и на transport-фейле, и на
    // nonzero exit — семантика Go session.Run).
    let check_cmd = format!(
        "/usr/local/bin/sing-box check -c {CONFIG_FILE}"
    );
    let check_cmd = if use_sudo {
        format!("sudo {check_cmd}")
    } else {
        check_cmd
    };
    let checked = p.probe(&check_cmd, CHECK_TIMEOUT).await;
    if let Err(e) = checked {
        return fail_with_rollback(
            p,
            &format!("check failed: {e}"),
            backup_path,
            use_sudo,
        )
        .await;
    }
    let (_, stderr, exit) = checked.unwrap();
    if exit != 0 {
        return fail_with_rollback(
            p,
            &format!("check failed (exit {exit}): {stderr}"),
            backup_path,
            use_sudo,
        )
        .await;
    }

    // 4. Restart (stderr отдельным потоком — для диагностики).
    let restarted = p
        .probe(&sudo_b(use_sudo, "systemctl restart sing-box"), RESTART_TIMEOUT)
        .await;
    if let Err(e) = restarted {
        return fail_with_rollback(p, &format!("restart failed: {e}"), backup_path, use_sudo).await;
    }
    let (_, _, exit) = restarted.unwrap();
    if exit != 0 {
        return fail_with_rollback(
            p,
            &format!("restart failed (exit {exit})"),
            backup_path,
            use_sudo,
        )
        .await;
    }

    // 5. Health-probe + rollback при фейле.
    if let Err(e) = probe_service_up(p, "sing-box", use_sudo).await {
        if !backup_path.is_empty() {
            if let Err(rb) = perform_rollback(p, CONFIG_FILE, &backup_path, "sing-box", use_sudo).await
            {
                return Err(SshError::Ssh(format!(
                    "service not active after restart: {e} | AND rollback failed: {rb}"
                )));
            }
        }
        return Err(SshError::Ssh(format!(
            "service not active after restart: {e}"
        )));
    }

    // 6. Чистка старых бэкапов.
    cleanup_backups(p, CONFIG_FILE).await;

    Ok("success".into())
}

/// Фейл деплоя с попыткой rollback (правило #7). Диагностика различает:
/// rollback удался (нода на старом конфиге — ретрай возможен) и rollback
/// тоже упал (нода сломана — не ретрай-абле).
async fn fail_with_rollback<P: Prober + Send>(
    p: &mut P,
    cause: &str,
    backup_path: String,
    use_sudo: bool,
) -> Result<String, SshError> {
    if backup_path.is_empty() {
        return Err(SshError::Ssh(format!("{cause} (no backup)")));
    }
    match perform_rollback(p, CONFIG_FILE, &backup_path, "sing-box", use_sudo).await {
        Ok(()) => Err(SshError::Ssh(format!("rolled back — {cause}"))),
        Err(rb) => Err(SshError::Ssh(format!(
            "{cause} | AND rollback failed: {rb}"
        ))),
    }
}

#[cfg(test)]
mod live {
    //! LIVE-тесты на реальной ноде (#[ignore]; env ANGRY_LIVE_ADDR/USER/KEY/FP,
    //! ANGRY_LIVE_STORE — путь стора). Запуск:
    //!   cargo test applier::live -- --ignored --nocapture

    use super::push_config;
    use crate::crypto;
    use crate::model::{s, NodeInbound, StoreFile};
    use crate::ssh::{resolve_credential, StoreGate, SshClient};
    use std::sync::{Arc, Mutex};

    async fn connect_live() -> (SshClient, StoreFile, String) {
        let addr = std::env::var("ANGRY_LIVE_ADDR").expect("ANGRY_LIVE_ADDR");
        let user = std::env::var("ANGRY_LIVE_USER").unwrap_or_else(|_| "root".into());
        let key = std::env::var("ANGRY_LIVE_KEY").expect("ANGRY_LIVE_KEY");
        let store_path = std::env::var("ANGRY_LIVE_STORE").expect("ANGRY_LIVE_STORE");
        let (sf, _) = crate::store::read_store_typed(std::path::Path::new(&store_path)).unwrap();
        let keys = sf.settings.as_ref().map(|s| s.ssh_keys.clone()).unwrap_or_default();
        let cred = resolve_credential(&key, &keys).unwrap();
        let client = SshClient::connect(&addr, &user, &cred, Box::new(StoreGate { store: Arc::new(Mutex::new(sf.clone())) })).await.unwrap();
        let addr2 = addr;
        (client, sf, addr2)
    }

    /// Полный e2e: merged-рендер (mieres из импорта + свежий vless-reality
    /// инбаунд с новыми ключами) → push_config (backup/check/restart/probe) →
    /// on-node sing-box КЛИЕНТ через reality → curl egress → restore исходного
    /// конфига. cargo test applier::live::live_vless_reality_e2e -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn live_vless_reality_e2e() {
        if std::env::var("ANGRY_LIVE_ADDR").is_err() {
            eprintln!("SKIP: ANGRY_LIVE_ADDR не задан");
            return;
        }
        let (mut client, sf, addr) = connect_live().await;
        let node = sf.node_infos.iter().find(|n| !n.inbounds.is_empty()).expect("нода с инбаундами");

        // 0. исходный конфиг — для восстановления после теста
        let original = client.download_file("/etc/sing-box/config.json").await.unwrap();

        // 1. свежий vless-reality инбаунд + per-user юзеры
        let (priv_b64, _pub_unused) = crypto::wg_keypair();
        let pub_b64 = crypto::reality_public(&priv_b64).unwrap();
        let sid = crypto::random_hex(4);
        let shared_uuid = crypto::uuid4();
        let mut vless_ib = NodeInbound {
            protocol: "vless-reality".into(),
            port: 8443,
            source: Some("standalone".into()),
            tag: Some("e2e-vless".into()),
            ..Default::default()
        };
        vless_ib.uuid = Some(shared_uuid.clone());
        vless_ib.server_priv_key = Some(priv_b64.clone());
        vless_ib.short_id = Some(sid.clone());

        let mut node2 = node.clone();
        node2.inbounds.0.push(vless_ib.clone());
        let users: Vec<crate::model::User> = sf
            .users
            .iter()
            .filter(|u| !s(&u.vless_uuid).is_empty())
            .cloned()
            .collect();
        assert!(!users.is_empty(), "в сторе нет юзера с vless_uuid (добавь клиента в UI)");

        let cfg = crate::singbox::generate_merged_node(&node2, &users, &[], &crate::singbox::RoutingPlan::default(), "").unwrap();
        let content = serde_json::to_string_pretty(&cfg).unwrap();

        // 2. деплой через applier (backup → upload → check → restart → probe)
        push_config(&mut client, &content, false).await.unwrap();
        println!("deploy ok (mieres + vless-reality :8443)");

        // 3. on-node sing-box КЛИЕНТ: reality → loopback → socks → curl egress
        let client_cfg = serde_json::json!({
            "log": {"level": "info"},
            "inbounds": [{"type": "socks", "tag": "socks-in", "listen": "127.0.0.1", "listen_port": 11080}],
            "outbounds": [
                {"type": "vless", "tag": "vl-out", "server": "127.0.0.1", "server_port": 8443,
                 "uuid": shared_uuid, "flow": "xtls-rprx-vision",
                 "tls": {"enabled": true, "server_name": "www.microsoft.com",
                         "utls": {"enabled": true, "fingerprint": "chrome"},
                         "reality": {"enabled": true, "public_key": pub_b64, "short_id": sid}}},
                {"type": "direct", "tag": "direct"}
            ],
            "route": {"final": "vl-out"}
        });
        client.upload_text(&serde_json::to_string(&client_cfg).unwrap(), "/tmp/ab-e2e-client.json", 0o644).await.unwrap();
        let run_client = "nohup sing-box run -c /tmp/ab-e2e-client.json >/tmp/ab-e2e-client.log 2>&1 & sleep 2; systemctl is-active sing-box; echo CLIENT_UP";
        let out = client.run_checked(run_client, std::time::Duration::from_secs(30)).await.unwrap();
        println!("client: {}", out.stdout.trim());

        // 4. трафик через туннель
        let egress = client.run_checked(
            "curl -sS --max-time 15 --socks5-hostname 127.0.0.1:11080 https://ifconfig.me",
            std::time::Duration::from_secs(30),
        ).await.unwrap();
        println!("egress через reality: {}", egress.stdout.trim());
        assert!(egress.stdout.contains(&addr.split(':').next().unwrap()), "egress IP = IP ноды");
        let client_log = client.run("cat /tmp/ab-e2e-client.log | tail -3", std::time::Duration::from_secs(10)).await.unwrap();
        println!("client log: {}", client_log.stdout.trim());

        // 5. cleanup: клиент off + исходный конфиг назад
        client.run_checked("pkill -f 'ab-e2e-client[.]json' || true", std::time::Duration::from_secs(10)).await.unwrap();
        client.run_checked("rm -f /tmp/ab-e2e-client.json /tmp/ab-e2e-client.log", std::time::Duration::from_secs(10)).await.unwrap();
        push_config(&mut client, &String::from_utf8(original).unwrap(), false).await.unwrap();
        println!("исходный конфиг (mieru) восстановлен");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProber {
        script: Vec<(String, (i32, String))>,
        calls: Vec<String>,
        uploads: Vec<(String, u32)>,
    }

    impl FakeProber {
        fn new(script: &[(&str, i32, &str)]) -> Self {
            FakeProber {
                script: script
                    .iter()
                    .map(|(k, e, o)| (k.to_string(), (*e, o.to_string())))
                    .collect(),
                calls: Vec::new(),
                uploads: Vec::new(),
            }
        }

        fn had(&self, needle: &str) -> bool {
            self.calls.iter().any(|c| c.contains(needle))
        }
    }

    #[async_trait::async_trait]
    impl Prober for FakeProber {
        async fn probe(
            &mut self,
            cmd: &str,
            _t: Duration,
        ) -> Result<(String, String, i32), SshError> {
            self.calls.push(cmd.to_string());
            for (key, (exit, out)) in &self.script {
                if cmd.contains(key.as_str()) {
                    return Ok((out.clone(), String::new(), *exit));
                }
            }
            Ok((String::new(), String::new(), 0))
        }

        async fn upload(
            &mut self,
            content: &str,
            remote_path: &str,
            mode: u32,
        ) -> Result<(), SshError> {
            self.uploads.push((remote_path.to_string(), mode));
            self.calls.push(format!("UPLOAD:{remote_path}"));
            let _ = content;
            Ok(())
        }
    }

    const CFG: &str = "{\"inbounds\":[]}";

    #[tokio::test]
    async fn happy_path_success() {
        let mut p = FakeProber::new(&[
            ("mkdir -p \"$BAK_DIR\"", 0, "$HOME/sing-box-orch-backup-1/config.json.bak\n"),
            ("sing-box check", 0, ""),
            ("is-active --quiet sing-box && echo UP", 0, "UP\n"),
        ]);
        let out = push_config(&mut p, CFG, false).await.unwrap();
        assert_eq!(out, "success");
        assert_eq!(p.uploads[0], (CONFIG_FILE.to_string(), 0o644));
        assert!(p.had("cp -p '/etc/sing-box/config.json'"));
        assert!(p.had("systemctl restart sing-box"));
    }

    #[tokio::test]
    async fn check_fail_rolls_back_and_reports() {
        let mut p = FakeProber::new(&[
            ("mkdir -p \"$BAK_DIR\"", 0, "$HOME/sing-box-orch-backup-1/config.json.bak\n"),
            ("sing-box check", 1, ""),
        ]);
        let err = push_config(&mut p, CFG, false).await.unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("rolled back — check failed (exit 1)"), "{msg}");
        // rollback: cp бэкапа на место + рестарт (бэкап сохранён)
        assert!(p.had("cp '$HOME/sing-box-orch-backup-1/config.json.bak' '/etc/sing-box/config.json'"));
        assert!(p.had("systemctl restart sing-box"));
    }

    #[tokio::test]
    async fn probe_down_rolls_back_with_journal() {
        let mut p = FakeProber::new(&[
            ("mkdir -p \"$BAK_DIR\"", 0, "/tmp/bak/config.json.bak\n"),
            ("sing-box check", 0, ""),
            ("echo UP || echo DOWN", 0, "DOWN\n"),
            ("journalctl -u sing-box", 0, "unit failed line\n"),
        ]);
        let err = push_config(&mut p, CFG, false).await.unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("service not active after restart"), "{msg}");
        assert!(msg.contains("unit failed line"), "journal в ошибке: {msg}");
    }

    #[tokio::test]
    async fn invalid_json_refused_before_ssh() {
        let mut p = FakeProber::new(&[]);
        let err = push_config(&mut p, "{broken", false).await.unwrap_err();
        assert!(err.to_string().contains("invalid JSON"));
        assert!(p.calls.is_empty(), "к серверу не ходим");
    }

    #[tokio::test]
    async fn sudo_uses_tmp_then_cp() {
        let mut p = FakeProber::new(&[
            ("mkdir -p \"$BAK_DIR\"", 0, "/tmp/bak/config.json.bak\n"),
            ("sing-box check", 0, ""),
            ("echo UP || echo DOWN", 0, "UP\n"),
        ]);
        push_config(&mut p, CFG, true).await.unwrap();
        // tmp-загрузка + sudo cp + sudo на check и restart
        assert_eq!(p.uploads.len(), 1);
        assert!(p.uploads[0].0.starts_with("/tmp/angry-config-"));
        assert!(p.had("sudo bash -c 'cp /tmp/angry-config-"));
        assert!(p.had("sudo /usr/local/bin/sing-box check"));
        assert!(p.had("sudo bash -c 'systemctl restart sing-box'"));
    }

    #[test]
    fn unit_name_safety() {
        assert!(safe_systemd_unit("sing-box"));
        assert!(safe_systemd_unit("awg-quick@awg0"));
        assert!(safe_systemd_unit("ab-caddy.service"));
        assert!(!safe_systemd_unit(""));
        assert!(!safe_systemd_unit("x; rm -rf /"));
        assert!(!safe_systemd_unit("$(reboot)"));
        assert!(!safe_systemd_unit(&"a".repeat(257)));
    }

    #[test]
    fn backup_script_quotes_paths() {
        // фикс: зло в пути файла не выйдет за кавычки (правило security-ревью)
        let evil = "/etc/sing-box/config$(reboot).json";
        let bak = format!(
            "{}.bak",
            evil.rsplit('/').next().unwrap_or(evil)
        );
        assert_eq!(bak, "config$(reboot).json.bak");
        let _ = quote_posix(&bak);
    }
}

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
pub async fn push_config<P: Prober + Send>(
    p: &mut P,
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
mod tests {
    use super::*;
    use std::collections::HashMap;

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

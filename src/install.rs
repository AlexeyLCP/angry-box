//! install.rs — порт internal/backend/singbox/singbox.go (деплой/установка
//! бинарника amnezia-box) + флоу «Заменить панель» (запрос владельца v2:
//! кнопка на ноде со сторонней панелью — сохранить настройки, заменить на
//! наш поддерживаемый стек, откат к старой панели при фейле).
//!
//! Продуктовый контракт: ноды — только amd64/arm64 (бинарь публикуем только
//! под них). sha256 fail-closed: нет пина для арчи — отказ, никакой
//! непроверенный бинарь не станет root-процессом на флоте (CTO-review M1).
//! Зеркала (ANGRY_BINARY_MIRRORS) — все против пина.

use crate::applier;
use crate::inspect::{priv_cmd, sudo_bash};
use crate::ssh::{Prober, SshError};
use std::time::Duration;

// ─── Константы (singbox.go) ──────────────────────────────────────────────────

pub const SINGBOX_VERSION: &str = "922fc605";
pub const INSTALL_PATH: &str = "/usr/local/bin/sing-box";
pub const CONFIG_DIR: &str = "/etc/sing-box";
pub const CONFIG_FILE: &str = "/etc/sing-box/config.json";
pub const SYSTEMD_UNIT: &str = "/etc/systemd/system/sing-box.service";
pub const LOG_DIR: &str = "/var/log/sing-box";
pub const SYSTEMD_SERVICE: &str = "sing-box";

/// tarball с GitHub Release (слабые VPS не компилируют Go). amd64/arm64 only.
pub fn download_url(go_arch: &str) -> String {
    format!(
        "https://github.com/AlexeyLCP/angry-box/releases/download/v0.1.0/sing-box-{SINGBOX_VERSION}-amnezia-linux-{go_arch}.tar.gz"
    )
}

/// Пины sha256 tarball (scripts/build-singbox.sh → deps/checksums.txt).
/// Нет пина = отказ (fail-closed, CTO-review M1).
pub fn checksum_for_arch(go_arch: &str) -> Result<&'static str, SshError> {
    match go_arch {
        "amd64" => Ok("4272d04d9956b4b4f2fff2af5e50f836e728d34d6934bdd13cec36b2637a884a"),
        "arm64" => Ok("fe965bee0c59b14887587e66dff08b470cdf445a4e4a0a76908ac359ac16a798"),
        _ => Err(SshError::Ssh(format!(
            "singbox: нет пина sha256 для арчи \"{go_arch}\" — непроверенный бинарь не ставим (pin it in singBoxChecksums)"
        ))),
    }
}

/// uname -m → Go-арх. armv7 — для панели, НЕ для нод (refused дальше).
pub fn arch_to_go_arch(arch: &str) -> String {
    match arch.trim() {
        "x86_64" | "amd64" => "amd64".into(),
        "aarch64" | "arm64" => "arm64".into(),
        "armv7l" | "armv7" | "arm" => "armv7".into(),
        other => other.to_string(),
    }
}

/// Валидация URL до попадания в root-shell (interpolation в bash-цикл —
/// кавычка в операторском URL = произвольный код от root). Порт validateTarballURL.
pub fn validate_tarball_url(u: &str) -> Result<(), SshError> {
    if !(u.starts_with("https://") || u.starts_with("http://")) {
        return Err(SshError::Ssh(format!("URL должен быть http(s): {u}")));
    }
    if u.contains('\'') || u.contains('"') || u.chars().any(|c| c.is_whitespace()) {
        return Err(SshError::Ssh(format!("URL содержит недопустимые символы: {u}")));
    }
    Ok(())
}

/// Версия бинаря по ЯВНОМУ пути (другой sing-box на PATH не обманет проверку
/// и юнит не останется с отсутствующим бинарем). Порт installedVersion.
pub async fn installed_version<P: Prober + Send>(
    p: &mut P,
    use_sudo: bool,
) -> Result<String, SshError> {
    let cmd = priv_cmd(use_sudo, &format!("{INSTALL_PATH} version 2>/dev/null || echo NOT_INSTALLED"));
    let (out, _, _) = p.probe(&cmd, Duration::from_secs(30)).await?;
    Ok(out.trim().to_string())
}

/// Наш сборка? with_awg (амnezia-box) — уникальный тег; стоковый sing-box и
/// старый sing-box-extended его не несут. Порт isPatchedExtended.
pub fn is_patched_extended(ver: &str) -> bool {
    if ver.is_empty() || ver.contains("NOT_INSTALLED") {
        return false;
    }
    let lower = ver.to_lowercase();
    lower.contains("with_awg") || lower.contains("with_mtproxy")
}

/// systemd unit (Go: writeSystemdUnit) — capabilities для TUN + privileged
/// порты; After awg-quick@awg0 — ordering hint (на не-AWG нодах игнорируется);
/// RestartPreventExitStatus=23 — рестарт-сентинел не крутит цикл.
pub fn systemd_unit_content() -> String {
    format!(
        "[Unit]\n\
Description=sing-box-extended proxy service\n\
Documentation=https://sing-box.sagernet.org\n\
After=network.target nss-lookup.target awg-quick@awg0.service\n\
\n\
[Service]\n\
User=root\n\
CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_BIND_SERVICE CAP_SYS_PTRACE CAP_DAC_OVERRIDE\n\
AmbientCapabilities=CAP_NET_ADMIN CAP_NET_BIND_SERVICE CAP_SYS_PTRACE CAP_DAC_OVERRIDE\n\
NoNewPrivileges=true\n\
ExecStart={INSTALL_PATH} run -c {CONFIG_FILE}\n\
Restart=on-failure\n\
RestartPreventExitStatus=23\n\
LimitNPROC=10000\n\
LimitNOFILE=1048576\n\
\n\
[Install]\n\
WantedBy=multi-user.target\n"
    )
}

/// Установка (или пере-установка) пропатченного бинаря: arch → пин → скачка
/// с зеркалами → sha256 -c → extract (find -maxdepth 2) → install 0755.
/// Весь скрипт в `sudo bash -c` при use_sudo (sudo на каждую строку).
async fn install_patched_binary<P: Prober + Send>(p: &mut P, use_sudo: bool) -> Result<(), SshError> {
    let (arch_out, _, _) = p.probe("uname -m", Duration::from_secs(30)).await?;
    let go_arch = arch_to_go_arch(&arch_out);
    if go_arch != "amd64" && go_arch != "arm64" {
        return Err(SshError::Ssh(format!(
            "angry-box управляет нодами только на amd64/arm64 — эта нода \"{}\"",
            arch_out.trim()
        )));
    }
    let expected = checksum_for_arch(&go_arch)?;

    let mut urls = vec![download_url(&go_arch)];
    if let Ok(mirrors) = std::env::var("ANGRY_BINARY_MIRRORS") {
        for m in mirrors.split(',').map(str::trim).filter(|m| !m.is_empty()) {
            urls.push(m.to_string());
        }
    }
    if let Ok(env_url) = std::env::var("ANGRY_BINARY_URL") {
        if !env_url.is_empty() {
            urls[0] = env_url;
        }
    }
    for u in &urls {
        validate_tarball_url(u)?;
    }
    let quoted = urls
        .iter()
        .map(|u| format!("'{u}'"))
        .collect::<Vec<_>>()
        .join(" ");

    let script = format!(
        "set -e\n\
mkdir -p /tmp/sing-box-install\n\
cd /tmp/sing-box-install\n\
ok=0\n\
for u in {quoted}; do\n\
  if curl -fsSL --connect-timeout 15 \"$u\" -o sing-box.tar.gz && echo '{expected}  sing-box.tar.gz' | sha256sum -c -; then ok=1; break; fi\n\
  echo \"mirror failed: $u\" >&2\n\
done\n\
if [ \"$ok\" != 1 ]; then echo 'ERROR: all sing-box download mirrors failed' >&2; exit 1; fi\n\
tar -xzf sing-box.tar.gz\n\
SINGBOX_BIN=$(find /tmp/sing-box-install -maxdepth 2 -name sing-box -type f 2>/dev/null | head -1)\n\
if [ -z \"$SINGBOX_BIN\" ]; then echo 'ERROR: sing-box binary not found after tar' >&2; exit 1; fi\n\
install -m 0755 \"$SINGBOX_BIN\" {INSTALL_PATH}\n\
rm -rf /tmp/sing-box-install\n"
    );
    let (out, stderr, exit) = p.probe(&sudo_bash(use_sudo, &script), Duration::from_secs(600)).await?;
    if exit != 0 {
        return Err(SshError::Ssh(format!(
            "download/install (exit {exit}) {stderr}{out}"
        )));
    }
    Ok(())
}

/// Полный деплой ноды (Go: deployOptsAndClient): dirs+cert (best-effort) →
/// бинарь (если не наш) → systemd unit → минимальный конфиг → reload+enable+
/// restart → verify. Конфиг потом заменяет applier::push_config.
// ─── Self-install (п.4: установка панели на сервер через SSH) ────────────────

/// Stable-имена релизных артефактов v2: `ssh install-self` качает по
/// /releases/latest/download/ URL без знания версии. env ANGRY_SELF_URL
/// перекрывает (зеркала, тестовые сборки).
pub fn v2_tarball_url(go_arch: &str) -> String {
    if let Ok(u) = std::env::var("ANGRY_SELF_URL") {
        if !u.trim().is_empty() {
            return u.trim().to_string();
        }
    }
    format!(
        "https://github.com/AlexeyLCP/angry-box/releases/latest/download/angry-box-v2-linux-{go_arch}.tar.gz"
    )
}

pub fn v2_checksum_url() -> String {
    if let Ok(u) = std::env::var("ANGRY_SELF_CHECKSUM_URL") {
        if !u.trim().is_empty() {
            return u.trim().to_string();
        }
    }
    "https://github.com/AlexeyLCP/angry-box/releases/latest/download/angry-box-v2-checksums.txt"
        .to_string()
}

pub const V2_UNIT: &str = r#"[Unit]
Description=angry-box v2 — панель-швейцарский нож (SSH-конфигуратор, бот, подписки)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=/var/lib/angry-box
ExecStart=/usr/local/bin/angry-box serve
Restart=on-failure
RestartSec=5
NoNewPrivileges=false

[Install]
WantedBy=multi-user.target
"#;

/// Установка/обновление панели v2 на сервер: тарболл из релиза (sha256
/// fail-closed по checksums-файлу релиза) → /usr/local/bin/angry-box →
/// systemd unit → enable+start. Store: /var/lib/angry-box (headless-инстанс,
/// доступ извне через реле или ssh -L).
pub async fn install_self<P: Prober + Send>(
    p: &mut P,
    use_sudo: bool,
) -> Result<Vec<String>, SshError> {
    let mut rep = Vec::new();

    // 0. arch (fail-closed: только amd64/arm64)
    let (arch_out, _, _) = p.probe("uname -m", Duration::from_secs(30)).await?;
    let go_arch = arch_to_go_arch(&arch_out);
    if go_arch != "amd64" && go_arch != "arm64" {
        return Err(SshError::Ssh(format!(
            "angry-box v2 ставится только на amd64/arm64 — нода \"{}\"",
            arch_out.trim()
        )));
    }

    // 1. каталог + бинарь из релиза (sha256 fail-closed)
    p.probe(
        &sudo_bash(use_sudo, "mkdir -p /usr/local/bin /var/lib/angry-box /tmp/ab-self"),
        Duration::from_secs(30),
    )
    .await?;
    let tar_url = v2_tarball_url(&go_arch);
    let sum_url = v2_checksum_url();
    let script = format!(
        "set -e\ncd /tmp/ab-self\n\
if ! curl -fsSL --connect-timeout 15 '{sum_url}' -o v2-checksums.txt; then echo 'ERROR: checksums download failed' >&2; exit 1; fi\n\
if ! curl -fsSL --connect-timeout 15 '{tar_url}' -o v2.tar.gz; then echo 'ERROR: tarball download failed' >&2; exit 1; fi\n\
expected=$(grep 'angry-box-v2-linux-{go_arch}.tar.gz' v2-checksums.txt | awk '{{print $1}}')\n\
[ -n \"$expected\" ] || {{ echo 'ERROR: checksum entry not found' >&2; exit 1; }}\n\
echo \"$expected  v2.tar.gz\" | sha256sum -c -\n\
tar -xzf v2.tar.gz\n\
install -m 0755 angry-box-v2-linux-{go_arch}/angry-box /usr/local/bin/angry-box\n\
rm -rf /tmp/ab-self\n"
    );
    let (_, stderr, exit) = p
        .probe(&sudo_bash(use_sudo, &script), Duration::from_secs(600))
        .await?;
    if exit != 0 {
        return Err(SshError::Ssh(format!(
            "self-install download (exit {exit}) {stderr}"
        )));
    }
    rep.push(format!(
        "бинарь angry-box v2 установлен ({go_arch}, sha256 verified)"
    ));

    // 2. systemd unit (sudo: tmp + cp)
    upload_priv_unit(p, use_sudo).await?;
    rep.push("systemd unit angry-box.service установлен".into());

    // 3. enable + start + verify
    p.probe(
        &sudo_bash(
            use_sudo,
            "systemctl daemon-reload && systemctl enable angry-box.service && systemctl restart angry-box.service",
        ),
        Duration::from_secs(60),
    )
    .await?;
    let (active, _, _) = p
        .probe(
            &priv_cmd(use_sudo, "systemctl is-active angry-box.service"),
            Duration::from_secs(30),
        )
        .await?;
    if active.trim() != "active" {
        let (_, stderr, _) = p
            .probe(
                &priv_cmd(
                    use_sudo,
                    "journalctl -u angry-box.service -n 15 --no-pager 2>/dev/null",
                ),
                Duration::from_secs(30),
            )
            .await?;
        return Err(SshError::Ssh(format!(
            "angry-box.service не поднялся\n{stderr}"
        )));
    }
    rep.push(
        "angry-box.service активен (панель http://127.0.0.1:8080, store /var/lib/angry-box)".into(),
    );
    rep.push("пароль первого запуска: journalctl -u angry-box | grep PANEL_PASSWORD".into());
    rep.push("доступ извне: реле через панель-ноду caddy (panel.<домен>) или ssh -L 8080:127.0.0.1:8080".into());
    Ok(rep)
}

async fn upload_priv_unit<P: Prober + Send>(p: &mut P, use_sudo: bool) -> Result<(), SshError> {
    if use_sudo {
        p.upload(V2_UNIT, "/tmp/angry-box.service", 0o644).await?;
        p.probe(
            &sudo_bash(
                true,
                "cp /tmp/angry-box.service /etc/systemd/system/angry-box.service && rm -f /tmp/angry-box.service",
            ),
            Duration::from_secs(30),
        )
        .await?;
    } else {
        p.upload(V2_UNIT, "/etc/systemd/system/angry-box.service", 0o644).await?;
    }
    Ok(())
}

pub async fn deploy_singbox<P: Prober + Send>(
    p: &mut P,
    use_sudo: bool,
    // true = залить минимальный staging-конфиг (замена панели); false =
    // только бинарь+юнит+рестарт — кнопка UI не затирает живой конфиг
    stage_config: bool,
) -> Result<String, SshError> {
    // 0. dirs (cert — в рендере через rcgen, node-side openssl не нужен)
    p.probe(&priv_cmd(use_sudo, &format!("mkdir -p {CONFIG_DIR} {LOG_DIR}")), Duration::from_secs(60))
        .await?;

    // 1. бинарь: свой-ли? (проверка по явному пути)
    let ver = installed_version(p, use_sudo).await.unwrap_or_default();
    if !is_patched_extended(&ver) {
        install_patched_binary(p, use_sudo).await?;
    }

    // 2. systemd unit (sudo: tmp + cp + daemon-reload)
    let unit = systemd_unit_content();
    if use_sudo {
        p.upload(&unit, "/tmp/sing-box.service", 0o644).await?;
        p.probe(
            &sudo_bash(use_sudo, &format!("cp /tmp/sing-box.service {SYSTEMD_UNIT} && rm -f /tmp/sing-box.service && systemctl daemon-reload")),
            Duration::from_secs(60),
        )
        .await?;
    } else {
        p.upload(&unit, SYSTEMD_UNIT, 0o644).await?;
        p.probe("systemctl daemon-reload", Duration::from_secs(60)).await?;
    }

    // 3. минимальный валидный конфиг (свежий деплой не стартует с пустотой).
    // Только при stage_config: кнопка UI «обновить бинарь» живой конфиг не
    // трогает (n1: инбаунды должны пережить апгрейд).
    if stage_config {
        let minimal = "{\"log\":{\"level\":\"info\"},\"inbounds\":[],\"outbounds\":[{\"type\":\"direct\",\"tag\":\"direct\"}]}";
        if use_sudo {
            p.upload(minimal, "/tmp/angry-min-config.json", 0o644).await?;
            p.probe(
                &sudo_bash(true, &format!("cp /tmp/angry-min-config.json {CONFIG_FILE} && chmod 644 {CONFIG_FILE} && rm -f /tmp/angry-min-config.json")),
                Duration::from_secs(30),
            )
            .await?;
        } else {
            p.upload(minimal, CONFIG_FILE, 0o644).await?;
        }
    }

    // 4. reload + enable + reset-failed + restart (всё в одном bash)
    let restart_cmd = sudo_bash(
        use_sudo,
        &format!(
            "systemctl daemon-reload && systemctl enable {SYSTEMD_SERVICE} && systemctl reset-failed {SYSTEMD_SERVICE} ; systemctl restart {SYSTEMD_SERVICE}"
        ),
    );
    p.probe(&restart_cmd, Duration::from_secs(60)).await?;

    // 5. verify: сервис реально поднялся (не только exit 0 у restart)
    verify_service_up(p, SYSTEMD_SERVICE, use_sudo).await?;
    Ok(format!("sing-box {SINGBOX_VERSION} (patched) установлен и запущен"))
}

/// Health-probe деплоя (Go: verifyServiceUp) — идентичен applier::probe_service_up.
async fn verify_service_up<P: Prober + Send>(
    p: &mut P,
    service: &str,
    use_sudo: bool,
) -> Result<(), SshError> {
    let check = sudo_bash(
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
            &sudo_bash(use_sudo, &format!("journalctl -u {service} -n 30 --no-pager 2>/dev/null")),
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

// ─── «Заменить панель» (запрос владельца v2, 2026-12-28) ─────────────────────

/// Что вернул replace: импортированное + что делали (для UI/CLI отчёта).
pub struct ReplaceReport {
    pub imported: crate::foreign::PanelImportResult,
    pub steps: Vec<String>,
}

/// Замена сторонней панели на наш стек СОХРАНЯЯ настройки:
///   1. импорт БД панели (клиенты/инбаунды/правила → стор), бэкап DB на ноде;
///   2. запомнить состояние юнита панели (enabled?) → stop+disable;
///   3. деплой нашего sing-box (бинарь+юнит+минимальный конфиг);
///   4. push реального конфига из импортированных инбаундов (с rollback);
///   5. фейл шага 3/4 → восстановить старую панель (enable+start) — откат.
pub async fn replace_panel<P: Prober + Send>(
    p: &mut P,
    use_sudo: bool,
    panel_db_bytes: &[u8],
    node_id: &str,
    panel_unit: &str,
) -> Result<ReplaceReport, SshError> {
    let mut steps = Vec::new();

    // 1. Импорт (сохранение настроек)
    let db = crate::foreign::parse_panel_db(panel_db_bytes)
        .map_err(|e| SshError::Ssh(format!("panel db: {e}")))?;
    let imported = crate::foreign::convert_panel_import(node_id, &db);
    steps.push(format!(
        "импорт: {} инбаунд(ов), {} клиент(ов), {} правило(а)",
        imported.node_inbounds.len(),
        imported.users.len(),
        imported.route_rules.len()
    ));

    // 1b. Бэкап DB панели на ноде (cp, не mv — второй заход возможен)
    p.probe(
        &sudo_bash(
            use_sudo,
            &format!(
                "mkdir -p \"$HOME/sing-box-orch-backup-panel\" && cp {} \"$HOME/sing-box-orch-backup-panel/$(date +%Y%m%d-%H%M%S)-x-ui.db\"",
                crate::ssh::quote_posix(crate::inspect::PANEL_DB_PATH)
            ),
        ),
        Duration::from_secs(30),
    )
    .await?;
    steps.push("бэкап БД панели в ~/sing-box-orch-backup-panel/".into());

    // 2. Состояние юнита панели → stop + disable
    let was_enabled = {
        let cmd = priv_cmd(use_sudo, &format!("systemctl is-enabled {panel_unit} 2>/dev/null"));
        let (out, _, _) = p.probe(&cmd, Duration::from_secs(15)).await?;
        out.trim() == "enabled"
    };
    p.probe(
        &sudo_bash(use_sudo, &format!("systemctl stop {panel_unit} ; systemctl disable {panel_unit}")),
        Duration::from_secs(30),
    )
    .await?;
    steps.push(format!("панель {panel_unit} остановлена и выключена (was enabled={was_enabled})"));

    // 3-4. Деплой нашего sing-box + push конфига
    let deploy_result = async {
        deploy_singbox(p, use_sudo, true).await?;
        let cfg = crate::singbox::generate_merged_node_from_imports(&imported)
            .map_err(|e| SshError::Ssh(e.to_string()))?;
        let content = serde_json::to_string_pretty(&cfg).map_err(|e| SshError::Ssh(e.to_string()))?;
        applier::push_config(p, &content, use_sudo).await
    }
    .await;

    if let Err(e) = deploy_result {
        // 5. Откат: вернуть старую панель (нода продолжает работать как работала)
        let restore = sudo_bash(
            use_sudo,
            &format!(
                "systemctl enable {panel_unit} ; systemctl start {panel_unit} ; sleep 2 ; systemctl is-active --quiet {panel_unit} || true"
            ),
        );
        p.probe(&restore, Duration::from_secs(60)).await?;
        steps.push(format!("ОТКАТ: панель {panel_unit} восстановлена (enable+start)"));
        return Err(SshError::Ssh(format!(
            "замена провалилась, старая панель восстановлена: {e} | шаги: {}",
            steps.join(" → ")
        )));
    }

    steps.push("наш sing-box установлен, конфиг применён (с rollback-защитой)".into());
    Ok(ReplaceReport { imported, steps })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::Prober;
    use std::time::Duration;

    struct FakeProber {
        calls: Vec<String>,
        fail_on: Vec<(String, i32)>,
    }

    impl FakeProber {
        fn new() -> Self {
            FakeProber { calls: Vec::new(), fail_on: vec![] }
        }
        fn with_fail(mut self, needle: &str, exit: i32) -> Self {
            self.fail_on.push((needle.into(), exit));
            self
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
            for (needle, exit) in &self.fail_on {
                if cmd.contains(needle.as_str()) {
                    return Ok((String::new(), "boom".into(), *exit));
                }
            }
            // дефолты по содержимому
            if cmd.contains("uname -m") {
                return Ok(("x86_64\n".into(), String::new(), 0));
            }
            if cmd.contains("version 2>/dev/null") {
                return Ok(("sing-box version 1.14.0 Tags: with_awg,with_mtproxy\n".into(), String::new(), 0));
            }
            if cmd.contains("is-active") && cmd.contains("&& echo UP") {
                return Ok(("UP\n".into(), String::new(), 0));
            }
            Ok((String::new(), String::new(), 0))
        }

        async fn upload(
            &mut self,
            _content: &str,
            remote_path: &str,
            _mode: u32,
        ) -> Result<(), SshError> {
            self.calls.push(format!("UPLOAD:{remote_path}"));
            Ok(())
        }
    }

    #[tokio::test]
    async fn deploy_skips_binary_when_patched() {
        let mut p = FakeProber::new();
        deploy_singbox(&mut p, false, true).await.unwrap();
        // наш бинарь уже стоит → скачки не было
        assert!(!p.had("curl -fsSL"));
        assert!(p.had("systemctl daemon-reload"));
        assert!(p.had("UPLOAD:/etc/systemd/system/sing-box.service"));
        assert!(p.had("systemctl enable sing-box"));
    }

    #[tokio::test]
    async fn deploy_downloads_foreign_binary() {
        let mut p = FakeProber::new().with_fail("version 2>/dev/null", 1);
        deploy_singbox(&mut p, false, true).await.unwrap();
        assert!(p.had("curl -fsSL"));
        assert!(p.had("sha256sum -c -"));
        assert!(p.had("4272d04d"), "amd64 пин в скрипте");
        assert!(p.had("install -m 0755"));
    }

    #[tokio::test]
    async fn foreign_arch_refused() {
        let mut p = FakeProber::new();
        // подменяем arch через fail_on? нет — armv7 не refused в prober... проверяем
        // функцию напрямую
        assert_eq!(arch_to_go_arch("x86_64"), "amd64");
        assert_eq!(arch_to_go_arch("armv7l"), "armv7");
        assert!(checksum_for_arch("armv7").is_err(), "нет пина → fail-closed");
        assert!(checksum_for_arch("amd64").is_ok());
        let _ = &mut p;
    }

    #[test]
    fn url_validation() {
        assert!(validate_tarball_url("https://github.com/x/y.tar.gz").is_ok());
        assert!(validate_tarball_url("http://mirror.local/sb.tar.gz").is_ok());
        assert!(validate_tarball_url("file:///etc/passwd").is_err());
        assert!(validate_tarball_url("https://x/'$(reboot)'").is_err());
        assert!(validate_tarball_url("https://x/ a b").is_err());
    }

    #[test]
    fn unit_content_has_caps_and_awg_ordering() {
        let u = systemd_unit_content();
        assert!(u.contains("After=network.target nss-lookup.target awg-quick@awg0.service"));
        assert!(u.contains("CapabilityBoundingSet=CAP_NET_ADMIN"));
        assert!(u.contains("RestartPreventExitStatus=23"));
        assert!(u.contains("ExecStart=/usr/local/bin/sing-box run -c /etc/sing-box/config.json"));
    }

    #[test]
    fn patched_detection() {
        assert!(is_patched_extended("sing-box version 1.14.0 Tags: with_awg"));
        assert!(is_patched_extended("sing-box version unknown Tags: with_mtproxy"));
        assert!(!is_patched_extended("sing-box version 1.10.7"));
        assert!(!is_patched_extended("NOT_INSTALLED"));
        assert!(!is_patched_extended(""));
    }
}

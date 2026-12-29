//! caddy.rs — «спинной мозг» ноды (порт internal/chain/utility_install.go,
//! минимальный срез): официальный бинарь caddy + systemd-юнит + Caddyfile.
//!
//! Что даёт Caddyfile: TLS (auto_https, ACME самим caddy), статика подписок
//! /sub/<token> с Go-переговором (query format + UA) и реле панели
//! panel.<tls_domain> → 127.0.0.1:8900 (ssh -R, src/relay.rs).
//!
//! shortcut: без layer4-SNI-маршрутизации и ремапа портов — caddy идёт на
//! ноды, где 80/443 свободны (spare/утилитные); на нодах с sing-box на 443 —
//! громкий отказ. Полный layer4-диспатч (Go RenderCaddyfile) — отдельный срез.
//! shortcut: fakesite-камуфляж не рисуем — корень отвечает 404.

use crate::inspect::{priv_cmd, sudo_bash};
use crate::install::arch_to_go_arch;
use crate::model::NodeInfo;
use crate::ssh::{Prober, SshError};
use std::time::Duration;

/// Пины официальных релизов caddy (sha512 из caddy_2.11.9_checksums.txt,
/// скачан с GitHub по HTTPS 2026-12-28). bump = осознанный акт вместе с URL.
pub const CADDY_VERSION: &str = "2.11.9";

pub const CADDY_DIR: &str = "/opt/angry-box/caddy";
pub const CADDY_BIN: &str = "/opt/angry-box/caddy/caddy";
pub const CADDYFILE: &str = "/opt/angry-box/caddy/Caddyfile";
pub const CADDY_UNIT: &str = "/etc/systemd/system/ab-caddy.service";
pub const CADDY_SERVICE: &str = "ab-caddy";
/// Статика подписок (Go: chain.SubDir). Пушится subs::push_node_subscriptions.
pub const SUB_DIR: &str = "/opt/angry-box/sub";
/// ssh -R выход реле панели на ноде (Go: chain.PanelRelayPort).
pub const PANEL_RELAY_PORT: u16 = 8900;

/// sha512 per arch — fail-closed: неизвестный arch не ставится вовсе
/// (как caddyChecksums в Go, но с настоящими пинами).
fn checksum_for_arch(go_arch: &str) -> Result<&'static str, SshError> {
    match go_arch {
        "amd64" => Ok("0e85544340290a16ce4bfb76fe7d65e9de1bf3a6e67f5ccfff30b30d27ea4c73e078077b7bf3e58ae60b6b12e44327705287059c775bca5782e8ee85ea7edd75"),
        "arm64" => Ok("9e5e76d7888542924de2c25353ae87c5f77e2a22c5b1198633cae13688922282e05383d142599205c88d8d80eee5e967d291214d7abce4835329a191b20dd6e0"),
        other => Err(SshError::Ssh(format!(
            "caddy: нет чексуммы для архитектуры \"{other}\" — установка отказа (fail-closed)"
        ))),
    }
}

/// URL тарболла (env ANGRY_CADDY_URL перекрывает — как ANGRY_BINARY_URL).
pub fn download_url(go_arch: &str) -> String {
    if let Ok(u) = std::env::var("ANGRY_CADDY_URL") {
        if !u.trim().is_empty() {
            return u.trim().to_string();
        }
    }
    format!("https://github.com/caddyserver/caddy/releases/download/v{CADDY_VERSION}/caddy_{CADDY_VERSION}_linux_{go_arch}.tar.gz")
}

/// Порт chain.ValidTLSDomain: ^[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.…)+$ —
/// минимум две метки, без подчёркиваний. Граница доверия: домен попадает
/// в Caddyfile, валидатор закрывает инъекцию директив.
pub fn valid_tls_domain(d: &str) -> bool {
    let d = d.trim().to_lowercase();
    if d.is_empty() || d.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = d.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    labels.iter().all(|l| {
        !l.is_empty()
            && l.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && l.starts_with(|c: char| c.is_ascii_alphanumeric())
            && l.ends_with(|c: char| c.is_ascii_alphanumeric())
    })
}

/// Caddyfile (минимальный срез): auto_https (ACME самим caddy), реле панели
/// и статика подписок с Go-переговором (utilities.go, внутренний HTTPS).
/// Порядок handle — Go-вербат: панель первой, /sub, потом дефолт 404.
pub fn render_caddyfile(domain: &str, revision: i64) -> String {
    format!(
        "# Rendered by angry-box (store rev {revision}) — do not edit on the node\n\
{{\n\tadmin off\n}}\n\n\
{domain}, panel.{domain} {{\n\
\t@panel host panel.{domain}\n\
\thandle @panel {{\n\
\t\treverse_proxy 127.0.0.1:{PANEL_RELAY_PORT}\n\
\t}}\n\
\thandle_path /sub/* {{\n\
\t\troot * {SUB_DIR}\n\
\t\t@clash query format=clash\n\
\t\t@vpn query format=vpn\n\
\t\t@raw query format=raw\n\
\t\t@b64 query format=base64\n\
\t\t@browser header User-Agent *Mozilla*\n\
\t\trewrite @clash {{path}}.clash.yaml\n\
\t\trewrite @vpn {{path}}.vpn\n\
\t\trewrite @raw {{path}}.raw\n\
\t\trewrite @b64 {{path}}.b64\n\
\t\trewrite @browser {{path}}.html\n\
\t\ttry_files {{path}} {{path}}.b64\n\
\t\tfile_server\n\
\t}}\n\
\thandle {{\n\
\t\trespond 404\n\
\t}}\n}}\n"
    )
}

/// systemd-юнит (Go-вербат utility_install.go).
pub fn systemd_unit_content() -> String {
    format!(
        "[Unit]\n\
Description=angry-box caddy (spinal cord: SNI router + site + subscriptions)\n\
After=network-online.target\n\
Wants=network-online.target\n\n\
[Service]\n\
ExecStart={CADDY_BIN} run --config {CADDYFILE}\n\
ExecReload={CADDY_BIN} reload --config {CADDYFILE} --force\n\
Restart=on-failure\n\
LimitNOFILE=1048576\n\n\
[Install]\n\
WantedBy=multi-user.target\n"
    )
}

/// Установка caddy (Go: InstallCaddy, минимальный срез). Идемпотентно по
/// бинарю; Caddyfile и юнит пушатся всегда (последний конфиг побеждает).
/// Возвращает строки отчёта. Знания (utilities/tls_domain) метит вызывающий.
pub async fn install_caddy<P: Prober + Send>(
    p: &mut P,
    use_sudo: bool,
    node: &NodeInfo,
    domain: &str,
    revision: i64,
) -> Result<Vec<String>, SshError> {
    let mut rep = Vec::new();

    // Порт-конфликт: caddy владеет 80/443. Go ремапит инбаунды на внутренние
    // порты; наш минимальный срез требует свободные 80/443 (spare-ноды).
    if node.inbounds.iter().any(|ib| ib.port == 80 || ib.port == 443) {
        return Err(SshError::Ssh(
            "caddy: нода держит sing-box инбаунд на 80/443 — минимальный срез ставит caddy только на ноды со свободными 80/443 (ремап портов — отдельный срез)".into(),
        ));
    }
    if !valid_tls_domain(domain) {
        return Err(SshError::Ssh(format!("caddyfile: invalid domain \"{domain}\"")));
    }

    // 0. dirs
    p.probe(&priv_cmd(use_sudo, &format!("mkdir -p {CADDY_DIR} {SUB_DIR}")), Duration::from_secs(60)).await?;

    // 1. бинарь: уже есть? (идемпотентность — Go InstallCaddy)
    let ver_out = p.probe(&priv_cmd(use_sudo, &format!("test -x {CADDY_BIN} && {CADDY_BIN} version 2>/dev/null | head -1 || echo NOT_INSTALLED")), Duration::from_secs(30)).await?;
    let ver = ver_out.0.trim().to_string();
    if ver.is_empty() || ver == "NOT_INSTALLED" {
        install_caddy_binary(p, use_sudo).await?;
        rep.push(format!("caddy {CADDY_VERSION} установлен ({CADDY_BIN})"));
    } else {
        rep.push(format!("caddy уже установлен: {ver} — бинарь сохранён"));
    }

    // 2. Caddyfile (sudo: tmp + cp)
    let conf = render_caddyfile(domain, revision);
    upload_priv(p, use_sudo, &conf, CADDYFILE, 0o644, "/tmp/ab-caddyfile").await?;
    rep.push(format!("Caddyfile задеплоен (домены {domain}, panel.{domain})"));

    // 3. systemd unit + enable
    let unit = systemd_unit_content();
    upload_priv(p, use_sudo, &unit, CADDY_UNIT, 0o644, "/tmp/ab-caddy.service").await?;
    p.probe(
        &sudo_bash(use_sudo, &format!("systemctl daemon-reload && systemctl enable {CADDY_SERVICE}")),
        Duration::from_secs(60),
    ).await?;
    rep.push(format!("systemd unit {CADDY_SERVICE} установлен + enabled"));

    // 4. restart + health-probe (Go: verifyServiceUp ×3)
    p.probe(
        &sudo_bash(use_sudo, &format!("systemctl restart {CADDY_SERVICE}")),
        Duration::from_secs(60),
    ).await?;
    verify_up(p, use_sudo).await?;
    rep.push(format!("{CADDY_SERVICE} активен — https://panel.{domain} (реле) и https://{domain}/sub/<token> (подписки)"));
    Ok(rep)
}

async fn verify_up<P: Prober + Send>(p: &mut P, use_sudo: bool) -> Result<(), SshError> {
    let cmd = priv_cmd(use_sudo, &format!("systemctl is-active {CADDY_SERVICE}"));
    for _ in 0..3 {
        let (out, _, _) = p.probe(&cmd, Duration::from_secs(30)).await?;
        if out.trim() == "active" {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let (_, stderr, _) = p.probe(
        &priv_cmd(use_sudo, &format!("journalctl -u {CADDY_SERVICE} -n 15 --no-pager")),
        Duration::from_secs(30),
    ).await?;
    Err(SshError::Ssh(format!("caddy не поднялся после restart\n{stderr}")))
}

/// tmp-загрузка + sudo cp (правило applier: под root-владельцем).
async fn upload_priv<P: Prober + Send>(
    p: &mut P,
    use_sudo: bool,
    content: &str,
    dest: &str,
    mode: u32,
    tmp: &str,
) -> Result<(), SshError> {
    if use_sudo {
        p.upload(content, tmp, mode).await?;
        p.probe(
            &sudo_bash(true, &format!("cp {tmp} {dest} && chmod {mode:o} {dest} && rm -f {tmp}")),
            Duration::from_secs(60),
        ).await?;
    } else {
        p.upload(content, dest, mode).await?;
    }
    Ok(())
}

/// Скачивание + проверка sha512 + установка бинаря (шаблон install.rs,
/// sha512sum — официальный формат чексумм caddy).
async fn install_caddy_binary<P: Prober + Send>(p: &mut P, use_sudo: bool) -> Result<(), SshError> {
    let (arch_out, _, _) = p.probe("uname -m", Duration::from_secs(30)).await?;
    let go_arch = arch_to_go_arch(&arch_out);
    let expected = checksum_for_arch(&go_arch)?;
    let url = download_url(&go_arch);
    let script = format!(
        "set -e\n\
mkdir -p /tmp/ab-caddy-install\n\
cd /tmp/ab-caddy-install\n\
if ! curl -fsSL --connect-timeout 15 '{url}' -o caddy.tar.gz; then echo 'ERROR: caddy download failed' >&2; exit 1; fi\n\
echo '{expected}  caddy.tar.gz' | sha512sum -c -\n\
tar -xzf caddy.tar.gz\n\
BIN=$(find /tmp/ab-caddy-install -maxdepth 2 -name caddy -type f 2>/dev/null | head -1)\n\
if [ -z \"$BIN\" ]; then echo 'ERROR: caddy binary not found after tar' >&2; exit 1; fi\n\
install -m 0755 \"$BIN\" {CADDY_BIN}\n\
rm -rf /tmp/ab-caddy-install\n"
    );
    let (_, stderr, exit) = p.probe(&sudo_bash(use_sudo, &script), Duration::from_secs(600)).await?;
    if exit != 0 {
        return Err(SshError::Ssh(format!("caddy download/install (exit {exit}) {stderr}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NodeInbound;

    #[test]
    fn tls_domain_validator() {
        assert!(valid_tls_domain("vpn.example.com"));
        assert!(valid_tls_domain("  VPN.Example.COM "));
        assert!(valid_tls_domain("a-b.cd"));
        // инъекция/мусор
        assert!(!valid_tls_domain("evil\n{ }"));
        assert!(!valid_tls_domain("one_label"));
        assert!(!valid_tls_domain(""));
        assert!(!valid_tls_domain("-bad.example.com"));
        assert!(!valid_tls_domain("bad-.example.com"));
        assert!(!valid_tls_domain("under_score.example.com"));
        assert!(!valid_tls_domain(&"a".repeat(254)));
    }

    #[test]
    fn caddyfile_has_relay_and_sub_routes() {
        let cf = render_caddyfile("vpn.example.com", 42);
        assert!(cf.contains("store rev 42"));
        assert!(cf.contains("vpn.example.com, panel.vpn.example.com"));
        assert!(cf.contains("reverse_proxy 127.0.0.1:8900"));
        assert!(cf.contains("handle_path /sub/*"));
        assert!(cf.contains("root * /opt/angry-box/sub"));
        // Go-переговор формата: query + UA + fallback b64; try_files — на
        // уровне handle (в file_server это неизвестная под-директива —
        // живой баг n1, у Go-caddy сборка никогда не ставилась)
        assert!(cf.contains("rewrite @clash {path}.clash.yaml"));
        assert!(cf.contains("rewrite @raw {path}.raw"));
        assert!(cf.contains("try_files {path} {path}.b64"));
        assert!(cf.contains("respond 404"));
        assert!(cf.contains("admin off"));
    }

    #[test]
    fn unit_is_go_verbatim() {
        let u = systemd_unit_content();
        assert!(u.contains("ExecStart=/opt/angry-box/caddy/caddy run --config /opt/angry-box/caddy/Caddyfile"));
        assert!(u.contains("Restart=on-failure"));
        assert!(u.contains("WantedBy=multi-user.target"));
    }

    #[test]
    fn checksums_fail_closed() {
        assert!(checksum_for_arch("amd64").is_ok());
        assert!(checksum_for_arch("mips").is_err());
    }

    #[test]
    fn url_env_override() {
        // без env — официальный GitHub релиз
        assert!(download_url("amd64").contains("caddy_2.11.9_linux_amd64.tar.gz"));
    }

    #[test]
    fn port_conflict_inputs() {
        let mut n = NodeInfo::default();
        assert!(!n.inbounds.iter().any(|ib| ib.port == 80 || ib.port == 443));
        n.inbounds.0.push(NodeInbound {
            protocol: "vless".into(),
            port: 443,
            ..Default::default()
        });
        assert!(n.inbounds.iter().any(|ib| ib.port == 80 || ib.port == 443));
    }
}

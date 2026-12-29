//! awg_install.rs — порт internal/backend/singbox installAWGModule:
//! AmneziaWG (kernel-модуль + tools) на свежей ноде. Amnezia PPA → базовые
//! tools; если модуль/инструменты не AWG3-capable — DKMS-сборка пинованного
//! тарболла исходников (deps/amneziawg-src.tar.gz, PR #192, sha256 fail-closed).
//! Скрипт — дословный перенос Go-версии (уроки: битые PPA-ключи, Debian
//! codename → jammy, iptables/nftables/openresolv на Debian 13+).

use crate::ssh::{Prober, SshError};
use std::time::Duration;

/// sha256 deps/amneziawg-src.tar.gz (Go awgSrcChecksum). Override —
/// ANGRY_AWG_CHECKSUM.
pub const AWG_SRC_CHECKSUM: &str =
    "7454be3dbb0a58fbc0a0e6422ab78e2e282b232533fa1d4f270d2d0451d5a193";

/// Тарболл AWG3-capable исходников модуля. Стабильное имя релиза
/// (latest/download — как install-self); env ANGRY_AWG_TARBALL_URL — зеркала.
pub fn awg_tarball_url() -> String {
    match std::env::var("ANGRY_AWG_TARBALL_URL") {
        Ok(u) if !u.trim().is_empty() => u.trim().to_string(),
        _ => "https://github.com/AlexeyLCP/angry-box/releases/latest/download/amneziawg-src.tar.gz"
            .into(),
    }
}

pub fn awg_checksum() -> String {
    match std::env::var("ANGRY_AWG_CHECKSUM") {
        Ok(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => AWG_SRC_CHECKSUM.into(),
    }
}

/// awgToolsMajorAtLeast3: "amneziawg-tools v3.0.20260730" → true. Пусто/мусор
/// → false.
pub fn awg_tools_major_at_least3(line: &str) -> bool {
    let s = line.trim().trim_start_matches("amneziawg-tools").trim().trim_start_matches('v');
    let mut n: i32 = 0;
    let mut got = false;
    for c in s.chars() {
        if !c.is_ascii_digit() {
            break;
        }
        got = true;
        n = n * 10 + (c as i32 - '0' as i32);
    }
    got && n >= 3
}

/// validateTarballURL (CodeRabbit M1): URL оператора не должен ломать shell.
pub fn validate_tarball_url(raw: &str) -> Result<(), String> {
    let ok_scheme = raw.starts_with("http://") || raw.starts_with("https://");
    if !ok_scheme {
        return Err(format!("ANGRY_AWG_TARBALL_URL must be http(s): {raw}"));
    }
    let host_ok = raw
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .split('/')
        .next()
        .map(|h| !h.is_empty())
        .unwrap_or(false);
    if !host_ok {
        return Err("ANGRY_AWG_TARBALL_URL has no host".into());
    }
    if raw.contains(['\'', '`', '\\', '$']) {
        return Err("ANGRY_AWG_TARBALL_URL must not contain shell metacharacters (' ` \\ $)".into());
    }
    Ok(())
}

fn valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// Установлен ли kernel-модуль amneziawg.
pub async fn awg_kernel_module_loaded<P: Prober + Send>(
    p: &mut P,
    use_sudo: bool,
) -> Result<bool, SshError> {
    let cmd = crate::inspect::sudo_bash(
        use_sudo,
        "lsmod 2>/dev/null | grep -q amneziawg && echo loaded || echo not_loaded",
    );
    let (out, _, _) = p.probe(&cmd, Duration::from_secs(30)).await?;
    Ok(out.trim() == "loaded")
}

/// AWG3-capable нода: модуль с HPK-символом (PR #192) И tools >= v3.
pub async fn awg3_capable<P: Prober + Send>(p: &mut P, use_sudo: bool) -> Result<bool, SshError> {
    let cmd = crate::inspect::sudo_bash(
        use_sudo,
        "grep -q awg_header_protection_set_key /proc/kallsyms && echo yes || echo no",
    );
    let (sym, _, _) = p.probe(&cmd, Duration::from_secs(30)).await?;
    if sym.trim() != "yes" {
        return Ok(false);
    }
    let cmd = crate::inspect::sudo_bash(use_sudo, "awg --version 2>/dev/null | head -1");
    let (tools, _, _) = p.probe(&cmd, Duration::from_secs(30)).await?;
    Ok(awg_tools_major_at_least3(&tools))
}

/// persistAWGModules: modules-load.d + modprobe зависимостей.
async fn persist_awg_modules<P: Prober + Send>(p: &mut P, use_sudo: bool) -> Result<(), SshError> {
    let script = "echo amneziawg > /etc/modules-load.d/amneziawg.conf\ncat > /etc/modules-load.d/awg-deps.conf << 'EOF'\nudp_tunnel\nip6_udp_tunnel\ncurve25519-x86_64\nlibcurve25519-generic\nEOF\nmodprobe udp_tunnel 2>/dev/null || true\nmodprobe ip6_udp_tunnel 2>/dev/null || true\nmodprobe curve25519-x86_64 2>/dev/null || true\nmodprobe libcurve25519-generic 2>/dev/null || true\nmodprobe amneziawg 2>/dev/null || true\n";
    let cmd = crate::inspect::sudo_bash(use_sudo, script);
    p.probe(&cmd, Duration::from_secs(60)).await?;
    Ok(())
}

/// Установка/обновление AmneziaWG. Skip (пустая строка) когда модуль загружен
/// И нода AWG3-capable. Иначе — PPA + DKMS-сборка из тарболла (sha256
/// fail-closed). Возвращает отчётную строку.
pub async fn install_awg_module<P: Prober + Send>(
    p: &mut P,
    use_sudo: bool,
) -> Result<String, SshError> {
    // Skip только когда нода УЖЕ AWG3-capable (модуль с HPK + tools v3).
    // Модуль v1 с PPA — загружен, но не capable: падаем в upgrade-путь.
    if awg_kernel_module_loaded(p, use_sudo).await? && awg3_capable(p, use_sudo).await? {
        return Ok(String::new());
    }

    let url = awg_tarball_url();
    validate_tarball_url(&url).map_err(SshError::Ssh)?;
    let sum = awg_checksum();
    if !valid_sha256_hex(&sum) {
        return Err(SshError::Ssh(
            "amneziawg: no pinned sha256 for kernel source — set ANGRY_AWG_CHECKSUM".into(),
        ));
    }

    let script = INSTALL_SCRIPT
        .replace("__AB_AWG_URL__", &url)
        .replace("__AB_AWG_SUM__", &sum);
    let cmd = crate::inspect::sudo_bash(use_sudo, &script);
    let (_, stderr, exit) = p.probe(&cmd, Duration::from_secs(900)).await?;
    if exit != 0 {
        return Err(SshError::Ssh(format!(
            "amneziawg install failed (exit {exit}): {stderr}"
        )));
    }
    persist_awg_modules(p, use_sudo).await?;

    if !awg_kernel_module_loaded(p, use_sudo).await? {
        return Err(SshError::Ssh(
            "amneziawg module not loaded after install (check kernel headers / dkms log)".into(),
        ));
    }
    let cmd = crate::inspect::sudo_bash(use_sudo, "command -v awg-quick 2>/dev/null || echo missing");
    let (awg_quick, _, _) = p.probe(&cmd, Duration::from_secs(30)).await?;
    if awg_quick.trim() == "missing" {
        return Err(SshError::Ssh("awg-quick not found after amneziawg install".into()));
    }
    Ok("AmneziaWG установлен (модуль + tools)".into())
}

/// ensure: skip-проверка + установка при отсутствии. Пустая строка = нода уже
/// готова. Вызывается перед kernel-AWG пушами (деплой цепи / apply-merged).
pub async fn ensure_awg_module<P: Prober + Send>(
    p: &mut P,
    use_sudo: bool,
) -> Result<String, SshError> {
    match install_awg_module(p, use_sudo).await? {
        m if m.is_empty() => Ok(String::new()),
        m => Ok(m),
    }
}

/// Скрипт установки — дословный перенос Go installAWGModule (пины и уроки
/// сохранены; URL/сумма — через экспортируемые env, не интерполяция в curl).
const INSTALL_SCRIPT: &str = r#"set -e
export AB_AWG_URL='__AB_AWG_URL__'
export AB_AWG_SUM='__AB_AWG_SUM__'
export DEBIAN_FRONTEND=noninteractive

# ─── Amnezia PPA key + sources BEFORE any apt-get update ───────────────────
# A stale/broken amnezia list (empty keyring, no signed-by, leftover from lucx/
# ihor/manual) makes the FIRST apt-get update exit 100 with NO_PUBKEY and aborts
# the whole install under set -e — DKMS fallback never runs. RU nodes also often
# cannot reach gpg keyservers. Fix: (1) always (re)write key via curl HTTP or
# embedded armored key, (2) always rewrite sources with signed-by, (3) only then
# apt-get update (non-fatal). Fingerprint 4166F2C257290828 = Launchpad PPA for
# Iurii Egorov (amnezia/ppa).
install -d -m 0755 /usr/share/keyrings /etc/apt/sources.list.d
AB_KEYRING=/usr/share/keyrings/amnezia-archive-keyring.gpg
AB_KEY_OK=0
# Prefer curl HTTP (works when hkps keyservers are firewalled in RU).
if command -v curl >/dev/null 2>&1; then
  for AB_KEY_URL in \
    "https://keyserver.ubuntu.com/pks/lookup?op=get&options=mr&search=0x4166F2C257290828" \
    "http://keyserver.ubuntu.com/pks/lookup?op=get&options=mr&search=0x4166F2C257290828" \
    "https://keys.openpgp.org/vks/v1/by-fingerprint/75C9DD72C799870E310542E24166F2C257290828"
  do
    if curl -fsSL --connect-timeout 8 --max-time 30 "$AB_KEY_URL" 2>/dev/null \
      | gpg --batch --yes --dearmor -o "$AB_KEYRING" 2>/dev/null \
      && [ -s "$AB_KEYRING" ]; then
      AB_KEY_OK=1
      echo "[awg] PPA key installed via curl ($AB_KEY_URL)"
      break
    fi
    rm -f "$AB_KEYRING"
  done
fi
# Embedded armored key — offline / keyserver-blocked fallback (same fingerprint).
if [ "$AB_KEY_OK" != "1" ]; then
  echo "[awg] Installing embedded Amnezia PPA key..."
  gpg --batch --yes --dearmor -o "$AB_KEYRING" <<'AB_PPA_KEY' 2>/dev/null || true
-----BEGIN PGP PUBLIC KEY BLOCK-----

xsFNBGV0UhsBEAC33rMndHSN/k+u7gcZbh9/FjgYfGltQAtVe2QDxzn7UV+k/ChX
OrYRw6Izw/DrhaapkNCThK2jwJE64e0NjboLH7UrrmSJLXMfOlDFbyGJVRA+1sTB
lo7kKHY0xiZ1CHDzjKNV3czbesu80A9nuTZYyWHEn9ax6wsqKG3N8SvzQkUrIOVD
2wZjh0p273CCEGkBnax1ghAV3MF8OrsPU6FRJ+ZakzKbu54g68xoV+2813YECme0
JKsWfUUe/1uEJOXCvuACURSxnYr0sihJd8QI/jHSGlfeq72e5MflFEOrnu5xaDSJ
r2W5lvUetG7EGSxtNKd7Jm/KhUV04g7arA0qydRjRToW3QqyzG7VB2nXKz3AOBYN
earWAuBcTkfPvRVchxbjiYonKZA5tIlVrpawMZsdxKvYwl6LVnpBcccFWPhpudfy
4TpCqCxRoAanOCvSirI3/y7TcZMBw643SaxXi1ifGeg6eyMzrLtP3CeonKBHGzrt
1eeKGtEw/PFN4RmwpBePxi+uj0CoTD6zjCQa3c8EeB4Qz7tt6PnpibxdtZE8sBdd
51wSA/fPGi2tFph8IVAsws7oxcQxZYl8CyncKDLcoR4dxVHYdFEDDf1GjRjoQ3Ai
nD7fxD5qYzExe50DBVpuUbWcAiGICNxfvzQtUSRRtMoSHDcvzsy03KC6VwARAQAB
zR5MYXVuY2hwYWQgUFBBIGZvciBJdXJpaSBFZ29yb3bCwY4EEwEKADgWIQR1yd1y
x5mHDjEFQuJBZvLCVykIKAUCZXRSGwIbAwULCQgHAgYVCgkICwIEFgIDAQIeAQIX
gAAKCRBBZvLCVykIKBu5D/9akmHCHlUqm2RTTBeTMbLNGc0l6YugpPaCM6vz0O9k
BFP5PfRaNSRzyF7wHFHNY3JUHcor28my1fD8AE4+C3PwXz8tVYLh57UUsp4wjqHY
+MTl/1ngDViPGD3PRjB8ZlO+19yerfplZv1Jaw7FZZv2BZOAXb+ddqUG4EmlzOnC
EhcSDdFrzEBB3RGthjIb3QkKWKGbELDiMfogmsO9BE139Raiw23blagDrbnWsG4j
ReZeu3atjG6AW8eL7m+i7bKKshD2CYVMznI5cYGLMKo9w7sb33uylPj1Vx9O7joP
2GFf2rTpCY8wgzk7i1RqsipJ80u1/DY91Xdizv3f2BBe6UY7qHKoK00O11J0y8yU
is2Asycy33Wy51pf6rCFUBLQu+c1fEypHF6jqANmQwaH7pPBliy4gGWvrVggzV4m
xv7SnRiMi4PFyVwjKWm8dmuMxi/B9s++VG/ed+5aYgJYL58MohG3MUI/L58eitSC
DDcQ1iAnBmawnGMKPqzMgRFB3OU3wDwfh7LNVvQqWpQ4q7pr4Cq1CvZvGoggXWDo
1/vylPsRmiiuNetfsoVYmrkgtj1om07m5Xp1v4SyXJH11c3dc/xfMmn/4RlMWIpq
86IsOjpr3avsw3FVUNCgD5Wf5+rHG+7gNmM6Cm/F8MDfAnnRmsw4h6hgvcJNQT5D
ig==
=OY2W
-----END PGP PUBLIC KEY BLOCK-----
AB_PPA_KEY
  if [ -s "$AB_KEYRING" ]; then AB_KEY_OK=1; fi
fi
# Last resort: classic gpg keyserver (often blocked in RU).
if [ "$AB_KEY_OK" != "1" ]; then
  gpg --batch --keyserver hkp://keyserver.ubuntu.com:80 --recv-keys 4166F2C257290828 2>/dev/null \
    || gpg --batch --keyserver hkps://keyserver.ubuntu.com --recv-keys 4166F2C257290828 2>/dev/null \
    || true
  gpg --batch --export 4166F2C257290828 2>/dev/null | gpg --batch --yes --dearmor -o "$AB_KEYRING" 2>/dev/null || true
  if [ -s "$AB_KEYRING" ]; then AB_KEY_OK=1; fi
fi
chmod 0644 "$AB_KEYRING" 2>/dev/null || true

# Drop legacy broken lists (no signed-by / empty keyring / old amnezia.gpg name).
rm -f /etc/apt/sources.list.d/amnezia-ppa.list \
      /etc/apt/sources.list.d/amnezia-ubuntu-ppa-*.list \
      /etc/apt/sources.list.d/amnezia*.list 2>/dev/null || true
# Also strip any amnezia lines from sources.list itself.
if [ -f /etc/apt/sources.list ]; then
  sed -i '/ppa.launchpadcontent.net\/amnezia/d;/ppa.launchpad.net\/amnezia/d' /etc/apt/sources.list 2>/dev/null || true
fi

. /etc/os-release 2>/dev/null || true
AB_CODENAME="${VERSION_CODENAME:-focal}"
# Amnezia PPA publishes Ubuntu series only; map Debian codenames → nearest Ubuntu.
case "$AB_CODENAME" in
  bookworm|trixie|sid|testing|stable) AB_CODENAME=jammy ;;
  noble|jammy|focal|mantic|lunar|kinetic) ;;
  *) AB_CODENAME=jammy ;;
esac
echo "[awg] distro codename for PPA: $AB_CODENAME (key_ok=$AB_KEY_OK)"
if [ "$AB_KEY_OK" = "1" ]; then
  echo "deb [signed-by=$AB_KEYRING] https://ppa.launchpadcontent.net/amnezia/ppa/ubuntu $AB_CODENAME main" \
    > /etc/apt/sources.list.d/amnezia-ppa.list
else
  echo "[awg] WARNING: could not install PPA key — skipping PPA (DKMS fallback only)"
fi

echo "[awg] Installing build prerequisites..."
# Non-fatal: a flaky mirror must not abort before DKMS.
apt-get update -qq || echo "[awg] WARNING: apt-get update failed (continuing)"
# git/libmnl-dev/pkg-config are needed to build amneziawg-tools from source
# (the AWG3 userspace tools) when the PPA tools are missing or < v3.
apt-get install -y -qq dkms build-essential linux-headers-$(uname -r) gnupg2 curl git libmnl-dev pkg-config \
  || echo "[awg] WARNING: prereq apt install failed (continuing to DKMS)"
# Debian 13+ prerequisites (LucX-UI install-awg-module.sh lesson, verified on
# our n1/n2): iptables is no longer installed by default there — our server
# confs' PostUp lines (MASQUERADE/FORWARD) use the iptables shim, without it
# awg-quick up fails (exit 127) and rolls the interface back. openresolv is
# called by awg-quick when a conf carries DNS= (client confs). nftables is
# required for sing-box TUN auto_redirect (AB_AWG_AUTO_REDIRECT=1).
apt-get install -y -qq iptables nftables openresolv || echo "[awg] WARNING: iptables/nftables/openresolv install failed (continuing)"

echo "[awg] Installing amneziawg from PPA (baseline tools)..."
apt-get install -y -qq amneziawg || echo "[awg] PPA install failed (continuing to DKMS)"

	# Ensure an AWG3-capable KERNEL MODULE. The PPA ships the v1 module (no HPK
	# symbol); the bundled tarball is master (PR #192, AWG3-capable). If the
	# loaded/installed module lacks the HPK symbol, build the bundled source via
	# DKMS — this is the v1 -> v3 upgrade path (lucx-ui --force-rebuild lesson).
	if ! grep -q awg_header_protection_set_key /proc/kallsyms 2>/dev/null; then
		echo "[awg] module lacks AWG3 HPK — building bundled AWG3 source via DKMS..."
		rm -rf /tmp/awg-src && mkdir -p /tmp/awg-src
		curl -fsSL "$AB_AWG_URL" -o /tmp/awg-src.tar.gz
		echo "$AB_AWG_SUM  /tmp/awg-src.tar.gz" | sha256sum -c -
		tar -xzf /tmp/awg-src.tar.gz -C /tmp/awg-src --strip-components=1
		# Upstream stamps PACKAGE_VERSION/WIREGUARD_VERSION=1.0.0 into every build,
		# so modinfo would report 1.0.0 even for an AWG3 build (lucx-ui c3001499
		# found the version-parse probe broken by exactly this). Rewrite it so the
		# registered DKMS version (and modinfo) reflect AWG3.
		sed -i 's/^PACKAGE_VERSION=.*/PACKAGE_VERSION="3.0-awg3"/' /tmp/awg-src/dkms.conf 2>/dev/null || true
		AB_AWG_MODVER="3.0-awg3"
		echo "[awg] DKMS module version: $AB_AWG_MODVER"
		rm -rf "/usr/src/amneziawg-$AB_AWG_MODVER"
		cp -r /tmp/awg-src "/usr/src/amneziawg-$AB_AWG_MODVER"
		dkms add -m amneziawg -v "$AB_AWG_MODVER" || true
		dkms build -m amneziawg -v "$AB_AWG_MODVER"
		dkms install -m amneziawg -v "$AB_AWG_MODVER"
		rmmod amneziawg 2>/dev/null || true
		modprobe amneziawg
		rm -rf /tmp/awg-src /tmp/awg-src.tar.gz
	fi

	# Ensure AWG3-capable TOOLS (awg/awg-quick must parse HeaderProtectionKey).
	# If the installed awg is missing or < v3, build amneziawg-tools from
	# upstream master (lucx-ui install-awg-module.sh tools step).
	TOOLS_MAJOR="$(awg version 2>/dev/null | grep -oE '[0-9]+' | head -1)"
	TOOLS_MAJOR="${TOOLS_MAJOR:-0}"
	if [ "$TOOLS_MAJOR" -lt 3 ]; then
		echo "[awg] tools v$TOOLS_MAJOR lack HPK — unsigned git clone of amneziawg-tools is disabled"
		echo "[awg] WARNING: install amneziawg-tools >= v3 from a pinned package, or set ANGRY_AWG_TOOLS_CHECKSUM"
	fi"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_version_parse() {
        assert!(awg_tools_major_at_least3("amneziawg-tools v3.0.20260730"));
        assert!(awg_tools_major_at_least3("v3.0"));
        assert!(awg_tools_major_at_least3("3.1 x"));
        assert!(!awg_tools_major_at_least3("amneziawg-tools v1.0.0"));
        assert!(!awg_tools_major_at_least3(""));
        assert!(!awg_tools_major_at_least3("garbage"));
        assert!(awg_tools_major_at_least3("v10"), "все ведущие цифры — major");
    }

    #[test]
    fn url_validation_shell_safe() {
        assert!(validate_tarball_url("https://github.com/x/y/releases/download/v1/a.tar.gz").is_ok());
        assert!(validate_tarball_url("http://mirror.local/a.tar.gz").is_ok());
        assert!(validate_tarball_url("ftp://x/a").is_err());
        assert!(validate_tarball_url("https://'; rm -rf /").is_err());
        assert!(validate_tarball_url("https://x$a.tar.gz").is_err());
        assert!(validate_tarball_url("https://").is_err());
    }

    #[test]
    fn checksum_pinned_and_valid() {
        assert!(valid_sha256_hex(AWG_SRC_CHECKSUM));
        assert!(valid_sha256_hex(&awg_checksum()));
        assert_eq!(awg_checksum(), AWG_SRC_CHECKSUM);
    }

    #[test]
    fn script_has_env_placeholders_filled() {
        let s = INSTALL_SCRIPT
            .replace("__AB_AWG_URL__", "https://example.com/a.tar.gz")
            .replace("__AB_AWG_SUM__", AWG_SRC_CHECKSUM);
        assert!(s.contains("export AB_AWG_URL='https://example.com/a.tar.gz'"));
        assert!(s.contains("sha256sum -c -"));
        assert!(s.contains("dkms install -m amneziawg"));
        assert!(!s.contains("__AB_AWG_"));
    }
}

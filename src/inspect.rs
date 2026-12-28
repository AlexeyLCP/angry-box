//! inspect.rs — inspect-on-connect (roadmap №4, философия v2 п.3): приложение
//! помнит, где что находится, но при подключении переоткрывает сервер.
//!
//! Реестр детекторов — ДАННЫЕ, не код (08-v2-rust.md «Сторонние установки»):
//! каждый объект описан юнитом/путями/командой версии → Detected. Новая
//! панель/тулза = новая запись REGISTRY, без новой логики. Уровни управления
//! observed→managed→adopted навешиваются на kind в UI (шаг 8).
//!
//! Порт эталона: internal/takeover/detect.go (юниты/конфиги/docker-проба/
//! фильтр пустого sing-box scaffold/панель x-ui) + utility-пути utilities.go.
//! shortcut: имена бинарей pumbax-тулз (awg-toolza и т.д.) уточнить при первом
//! живом инспекте — правка одной записи REGISTRY, код не трогаем.

use crate::model::StoreFile;
use crate::ssh::{quote_posix, Prober, SshError};
use std::time::Duration;

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

// ─── Реестр ──────────────────────────────────────────────────────────────────

/// Роль найденного объекта (уровень управления навешивается в UI).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Role {
    /// Чужой VPN — кандидат на adopted (импорт конфига/пиров).
    #[default]
    Vpn,
    /// Панель управления (3x-ui/lucx-ui) — кандидат на adopted (импорт из БД).
    Panel,
    /// Наша утилита «спинного мозга» (caddy/acme/fakesite/sub).
    Utility,
    /// Сторонние тулзы (pumbax и пр.) — observed/managed.
    Tool,
}

/// Спецификация детектора: описана данными.
#[derive(Debug, Clone, Copy)]
pub struct DetectorSpec {
    /// "singbox" | "awg" | "xray" | "mtproxy" | "xui" | "caddy" | "acme" | ...
    pub kind: &'static str,
    /// systemd unit; "" = юнита нет (файлы/бинари).
    pub unit: &'static str,
    /// Конфиг-пути (cat, первый непустой хит).
    pub config_paths: &'static [&'static str],
    /// Бинари (command -v) или полные пути (test -x, если начинается с /).
    pub bins: &'static [&'static str],
    /// Команда версии; "" = нет.
    pub version_cmd: &'static str,
    /// Каталог-признак (test -d); "" = нет (fakesite/sub).
    pub dir: &'static str,
    pub role: Role,
}

const SINGBOX_CONFIGS: &[&str] = &[
    "/etc/sing-box/config.json",
    "/usr/local/etc/sing-box/config.json",
];
const XRAY_CONFIGS: &[&str] = &["/usr/local/etc/xray/config.json", "/etc/xray/config.json"];

/// Реестр. Порядок = порядок проб; Vpn-спеки впереди (primary выбирается из них).
pub const REGISTRY: &[DetectorSpec] = &[
    DetectorSpec {
        kind: "singbox",
        unit: "sing-box",
        config_paths: SINGBOX_CONFIGS,
        bins: &["sing-box"],
        version_cmd: "sing-box version 2>/dev/null | head -1",
        role: Role::Vpn,
        dir: "",
    },
    DetectorSpec {
        kind: "awg",
        unit: "awg-quick@awg0",
        config_paths: &["/etc/amnezia/amneziawg/awg0.conf"],
        bins: &["awg", "awg-quick"],
        version_cmd: "awg --version 2>/dev/null | head -1",
        role: Role::Vpn,
        dir: "",
    },
    DetectorSpec {
        kind: "xray",
        unit: "xray",
        config_paths: XRAY_CONFIGS,
        bins: &["xray"],
        version_cmd: "xray version 2>/dev/null | head -1",
        role: Role::Vpn,
        dir: "",
    },
    DetectorSpec {
        kind: "mtproxy",
        unit: "mtg",
        config_paths: &["/etc/mtg/mtg.conf"],
        bins: &["mtg"],
        version_cmd: "mtg --version 2>/dev/null | head -1",
        role: Role::Vpn,
        dir: "",
    },
    DetectorSpec {
        kind: "mtproxy",
        unit: "mtproxymax",
        config_paths: &[],
        bins: &["mtproxymax"],
        version_cmd: "",
        role: Role::Vpn,
        dir: "",
    },
    DetectorSpec {
        kind: "mtproxy",
        unit: "telemt",
        config_paths: &[],
        bins: &["telemt"],
        version_cmd: "",
        role: Role::Vpn,
        dir: "",
    },
    DetectorSpec {
        kind: "xui",
        unit: "x-ui",
        config_paths: &["/usr/local/x-ui/bin/config.json"],
        bins: &["x-ui"],
        version_cmd: "x-ui version 2>/dev/null | head -1",
        role: Role::Panel,
        dir: "",
    },
    DetectorSpec {
        kind: "caddy",
        unit: "ab-caddy",
        config_paths: &["/opt/angry-box/caddy/Caddyfile"],
        bins: &["/opt/angry-box/caddy/caddy"],
        version_cmd: "/opt/angry-box/caddy/caddy version 2>/dev/null | head -1",
        role: Role::Utility,
        dir: "",
    },
    DetectorSpec {
        kind: "acme",
        unit: "",
        config_paths: &[],
        bins: &["/root/.acme.sh/acme.sh"],
        version_cmd: "/root/.acme.sh/acme.sh --version 2>/dev/null | head -1",
        role: Role::Utility,
        dir: "",
    },
    DetectorSpec {
        kind: "fakesite",
        unit: "",
        config_paths: &[],
        bins: &[],
        version_cmd: "",
        role: Role::Utility,
        dir: "/opt/angry-box/site",
    },
    DetectorSpec {
        kind: "sub",
        unit: "",
        config_paths: &[],
        bins: &[],
        version_cmd: "",
        role: Role::Utility,
        dir: "/opt/angry-box/sub",
    },
    // pumbax (github.com/pumbax): имена бинарей уточняются живьём; правка —
    // одна запись ниже, код не трогается.
    DetectorSpec {
        kind: "pumbax-awg-multi",
        unit: "",
        config_paths: &[],
        bins: &["awg-multi", "awg-multi-script"],
        version_cmd: "",
        role: Role::Tool,
        dir: "",
    },
    DetectorSpec {
        kind: "pumbax-awg-toolza",
        unit: "",
        config_paths: &[],
        bins: &["awg-toolza"],
        version_cmd: "",
        role: Role::Tool,
        dir: "",
    },
    DetectorSpec {
        kind: "pumbax-telemt-manager",
        unit: "",
        config_paths: &[],
        bins: &["telemt-manager"],
        version_cmd: "",
        role: Role::Tool,
        dir: "",
    },
    DetectorSpec {
        kind: "pumbax-naiv",
        unit: "",
        config_paths: &[],
        bins: &["naiv"],
        version_cmd: "",
        role: Role::Tool,
        dir: "",
    },
];

/// Канонические пути x-ui-семейства (порт panelDBPath/panelKindMarker/panelUnit).
pub const PANEL_DB_PATH: &str = "/etc/x-ui/x-ui.db";
pub const PANEL_KIND_MARKER: &str = "/etc/x-ui/install-source";
pub const PANEL_UNIT: &str = "x-ui";

// ─── Результаты ──────────────────────────────────────────────────────────────

/// Один найденный объект (что показываем в UI карточкой ноды).
#[derive(Debug, Clone, Default)]
pub struct Detected {
    pub kind: String,
    pub role: Role,
    pub unit: Option<String>,
    pub active: bool,
    pub enabled: bool,
    pub config_path: Option<String>,
    pub config_content: Option<String>,
    pub version: Option<String>,
    pub note: Option<String>,
}

/// Найденная панель 3x-ui/lucx-ui (кандидат на adopted: импорт из SQLite).
#[derive(Debug, Clone)]
pub struct PanelInfo {
    /// "3x-ui" | "lucx-ui"
    pub kind: String,
    pub db_path: String,
    pub service: String,
    pub active: bool,
}

/// Отчёт инспекта ноды: что реально стоит на сервере прямо сейчас.
#[derive(Debug, Clone, Default)]
pub struct InspectReport {
    pub addr: String,
    pub os: Option<String>,
    /// Всё найденное по реестру (карточки UI).
    pub items: Vec<Detected>,
    /// Чужой VPN для adopted (активный сервис > включённый > конфиг без юнита).
    pub primary_vpn: Option<Detected>,
    /// Прочие VPN (warning: больше одного VPN на ноде).
    pub other_vpns: Vec<String>,
    pub panel: Option<PanelInfo>,
}

// ─── Проба ───────────────────────────────────────────────────────────────────

/// sudo-обёртки (порт priv/sudoBash из detect.go).
pub fn priv_cmd(use_sudo: bool, cmd: &str) -> String {
    if use_sudo {
        format!("sudo {cmd}")
    } else {
        cmd.to_string()
    }
}

pub fn sudo_bash(use_sudo: bool, cmd: &str) -> String {
    if use_sudo {
        format!("sudo bash -c '{}'", cmd.replace('\'', r"'\''"))
    } else {
        cmd.to_string()
    }
}

/// Проба с игнором ошибки (Go: RunWithOutput с забытой err — инспект не должен
/// падать от единичного фейла).
async fn try_probe<P: Prober + Send>(p: &mut P, cmd: &str) -> (String, String, i32) {
    p.probe(cmd, PROBE_TIMEOUT)
        .await
        .unwrap_or((String::new(), String::new(), -1))
}

/// Полный инспект ноды по SSH: реестр + docker + панель. Порт DetectVPN,
/// расширенный до реестра (философия v2: подтянуть знания о ВСЁМ найденном).
pub async fn inspect_node<P: Prober + Send>(
    p: &mut P,
    use_sudo: bool,
    addr: &str,
) -> Result<InspectReport, SshError> {
    let mut report = InspectReport {
        addr: addr.to_string(),
        ..Default::default()
    };

    // OS/версия ядра — одна проба.
    let (os_out, _, os_exit) =
        try_probe(p, &priv_cmd(use_sudo, "uname -o 2>/dev/null || uname -s")).await;
    if os_exit == 0 {
        let t = os_out.trim();
        if !t.is_empty() {
            report.os = Some(t.to_string());
        }
    }

    let mut vpn_hits: Vec<Detected> = Vec::new();
    for spec in REGISTRY {
        let mut d = Detected {
            kind: spec.kind.to_string(),
            role: spec.role,
            unit: (!spec.unit.is_empty()).then(|| spec.unit.to_string()),
            ..Default::default()
        };
        let mut hit = false;

        if !spec.unit.is_empty() {
            let (a_out, _, _) = try_probe(
                p,
                &priv_cmd(use_sudo, &format!("systemctl is-active {} 2>/dev/null", spec.unit)),
            )
            .await;
            let (e_out, _, _) = try_probe(
                p,
                &priv_cmd(use_sudo, &format!("systemctl is-enabled {} 2>/dev/null", spec.unit)),
            )
            .await;
            d.active = a_out.trim() == "active";
            d.enabled = e_out.trim() == "enabled";
            hit |= d.active || d.enabled;
        }

        for path in spec.config_paths {
            let (out, _, exit) =
                try_probe(p, &priv_cmd(use_sudo, &format!("cat {} 2>/dev/null", quote_posix(path)))).await;
            if exit == 0 && !out.trim().is_empty() {
                d.config_path = Some((*path).to_string());
                d.config_content = Some(out);
                hit = true;
                break;
            }
        }

        if !spec.bins.is_empty() {
            let bins = spec.bins.iter().map(|b| quote_posix(b)).collect::<Vec<_>>().join(" ");
            let (b_out, _, b_exit) =
                try_probe(p, &sudo_bash(use_sudo, &format!("command -v {bins} 2>/dev/null"))).await;
            let found = b_exit == 0 && !b_out.trim().is_empty();
            hit |= found;
            if found && !spec.version_cmd.is_empty() {
                let (v_out, _, v_exit) = try_probe(p, &priv_cmd(use_sudo, spec.version_cmd)).await;
                if v_exit == 0 {
                    let v = v_out.lines().next().unwrap_or("").trim();
                    if !v.is_empty() {
                        d.version = Some(v.to_string());
                    }
                }
            }
        } else if !spec.dir.is_empty() {
            // Каталог-признак (fakesite/sub).
            let (_, _, x) = try_probe(p, &priv_cmd(use_sudo, &format!("test -d {}", spec.dir))).await;
            hit |= x == 0;
        }

        if hit {
            if spec.kind == "singbox" {
                // Свой пустой scaffold angry-box — НЕ чужой VPN (Go: skippedEmptySingBox).
                let conv = d
                    .config_content
                    .as_deref()
                    .map(singbox_config_convertible)
                    .unwrap_or(true);
                if !conv {
                    d.note = Some("empty/minimal sing-box config — наш scaffold, не чужой VPN".into());
                }
            }
            if spec.role == Role::Vpn {
                vpn_hits.push(d.clone());
            }
            report.items.push(d);
        }
    }

    // Docker-проба amnezia (порт из detect.go).
    let (d_out, _, d_exit) =
        try_probe(p, &priv_cmd(use_sudo, "docker ps --format '{{.Names}}' 2>/dev/null")).await;
    if d_exit == 0 {
        for name in d_out.lines() {
            let name = name.trim();
            if name == "amnezia-awg"
                || name.starts_with("amnezia-awg")
                || name == "amnezia-wireguard"
                || name.starts_with("amnezia-wireguard-")
            {
                let hit = Detected {
                    kind: "awg".into(),
                    role: Role::Vpn,
                    unit: Some(format!("docker:{name}")),
                    config_path: Some(format!("docker:{name}")),
                    config_content: Some("amnezia-docker".into()),
                    note: Some("amnezia docker container".into()),
                    ..Default::default()
                };
                report.items.push(hit.clone());
                vpn_hits.push(hit);
                break;
            }
        }
    }

    // Primary: активный сервис > включённый > только конфиг. Свой scaffold
    // sing-box выпадает из кандидатов ЦЕЛИКОМ (Go: filteredCfg), оставаясь в items.
    let foreign: Vec<Detected> = vpn_hits
        .iter()
        .filter(|d| !(d.kind == "singbox" && d.note.is_some()))
        .cloned()
        .collect();
    let mut candidates: Vec<&Detected> = foreign.iter().filter(|d| d.active).collect();
    if candidates.is_empty() {
        candidates = foreign.iter().filter(|d| d.enabled).collect();
    }
    if candidates.is_empty() {
        candidates = foreign.iter().filter(|d| d.config_path.is_some()).collect();
    }
    if let Some(first) = candidates.first() {
        let mut primary = (*first).clone();
        if primary.unit.is_none() {
            primary.unit = Some(default_unit_for(&primary.kind).to_string());
        }
        report.primary_vpn = Some(primary);
        // Другие VPN (dedupe по kind).
        let mut seen: Vec<&str> = vec![&report.primary_vpn.as_ref().unwrap().kind];
        for d in &foreign {
            if !seen.contains(&d.kind.as_str()) {
                seen.push(&d.kind);
                report.other_vpns.push(format!(
                    "{} ({})",
                    d.kind,
                    d.unit.clone().unwrap_or_default()
                ));
            }
        }
    }

    // Панель x-ui-семейства: отдельное решение (импорт из SQLite БД).
    let (db_out, _, db_exit) =
        try_probe(p, &priv_cmd(use_sudo, &format!("test -f {PANEL_DB_PATH} && echo FOUND"))).await;
    if db_exit == 0 && db_out.contains("FOUND") {
        let (mk, _, mk_exit) =
            try_probe(p, &priv_cmd(use_sudo, &format!("test -f {PANEL_KIND_MARKER} && echo LUCX"))).await;
        let kind = if mk_exit == 0 && mk.contains("LUCX") {
            "lucx-ui"
        } else {
            "3x-ui"
        };
        let (a_out, _, _) =
            try_probe(p, &priv_cmd(use_sudo, &format!("systemctl is-active {PANEL_UNIT} 2>/dev/null"))).await;
        report.panel = Some(PanelInfo {
            kind: kind.to_string(),
            db_path: PANEL_DB_PATH.to_string(),
            service: PANEL_UNIT.to_string(),
            active: a_out.trim() == "active",
        });
    }

    Ok(report)
}

/// Есть ли в конфиге sing-box хотя бы один пользовательский инбаунд
/// (Go: singBoxConfigConvertible). Пустой scaffold (наш деплой) и TUN/direct
/// — не чужой VPN. Битый JSON → true (ошибку покажет конвертер, не молчим).
pub fn singbox_config_convertible(cfg_json: &str) -> bool {
    if cfg_json.trim().is_empty() {
        return false;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(cfg_json) else {
        return true;
    };
    let Some(inbounds) = v.get("inbounds").and_then(|x| x.as_array()) else {
        return false;
    };
    for raw in inbounds {
        let ty = raw.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match ty {
            "" | "tun" | "direct" | "block" | "dns" => continue,
            _ => return true,
        }
    }
    false
}

/// Угадать unit по kind, когда найден только конфиг (для rollback).
pub fn default_unit_for(kind: &str) -> &'static str {
    match kind {
        "singbox" => "sing-box",
        "xray" => "xray",
        "mtproxy" => "mtg",
        "awg" => "awg-quick@awg0",
        _ => "",
    }
}

// ─── Кэш знаний (философия v2 п.3) ───────────────────────────────────────────

/// Обновить знания о ноде в сторе по отчёту: инбаунды/креды НЕ трогаем
/// (они — только наше писательство), обновляем «что стоит» — утилиты и
/// свободные поля NodeInfo (os/статусы через metrics не пишем здесь).
pub fn apply_knowledge(sf: &mut StoreFile, addr: &str, report: &InspectReport) -> usize {
    let node = match sf.node_infos.iter_mut().find(|n| n.host.addr == addr) {
        Some(n) => n,
        None => return 0,
    };
    let mut updates = 0usize;
    for it in &report.items {
        if it.role != Role::Utility {
            continue;
        }
        let name = match it.kind.as_str() {
            "caddy" => crate::model::UTILITY_CADDY,
            "acme" => crate::model::UTILITY_ACME,
            "fakesite" => crate::model::UTILITY_FAKESITE,
            "sub" => crate::model::UTILITY_SUB,
            _ => continue,
        };
        match node.utilities.iter_mut().find(|u| u.name == name) {
            Some(u) => {
                u.installed = true;
                if let Some(v) = &it.version {
                    u.version = Some(v.clone());
                }
                u.status = Some("ok".into());
            }
            None => {
                node.utilities.0.push(crate::model::UtilityState {
                    name: name.to_string(),
                    installed: true,
                    version: it.version.clone(),
                    status: Some("ok".into()),
                    ..Default::default()
                });
                updates += 1;
            }
        }
    }
    if let Some(tls) = &report.os {
        if node.host.id.is_empty() {
            // shortcut: новых NodeInfo здесь не создаём (их пишет capture/аддинг
            // ноды в UI); инспект обновляет только существующие знания.
            let _ = tls;
        }
    }
    updates
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Фейковый SSH: сценарий «подстрока команды → (exit, stdout)».
    /// Порядок правил ВАЖЕН (первое совпадение) — поэтому Vec, не HashMap.
    /// Порт идеи client_test.go с fake-коннектором.
    struct FakeProber {
        script: Vec<(String, (i32, String))>,
        pub calls: Vec<String>,
    }

    impl FakeProber {
        fn new(script: &[(&str, i32, &str)]) -> Self {
            FakeProber {
                script: script
                    .iter()
                    .map(|(k, e, o)| (k.to_string(), (*e, o.to_string())))
                    .collect(),
                calls: Vec::new(),
            }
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
            Ok((String::new(), String::new(), 127))
        }
    }

    fn no_sudo() -> bool {
        false
    }

    #[tokio::test]
    async fn bare_node_reports_nothing() {
        let mut p = FakeProber::new(&[("uname", 0, "GNU/Linux\n")]);
        let r = inspect_node(&mut p, no_sudo(), "n1.example.com:22").await.unwrap();
        assert_eq!(r.addr, "n1.example.com:22");
        assert_eq!(r.os.as_deref(), Some("GNU/Linux"));
        assert!(r.items.is_empty());
        assert!(r.primary_vpn.is_none());
        assert!(r.panel.is_none());
        // пробы системных юнитов шли
        assert!(p.calls.iter().any(|c| c.contains("is-active sing-box")));
    }

    #[tokio::test]
    async fn foreign_xray_active_is_primary() {
        let mut p = FakeProber::new(&[
            // негативные бинари: только xray реально стоит
            ("command -v 'sing-box'", 1, ""),
            ("command -v 'awg'", 1, ""),
            ("command -v 'mtg'", 1, ""),
            ("command -v 'mtproxymax'", 1, ""),
            ("command -v 'telemt'", 1, ""),
            ("command -v 'x-ui'", 1, ""),
            ("command -v '/opt/angry-box/caddy/caddy'", 1, ""),
            ("command -v '/root/.acme.sh/acme.sh'", 1, ""),
            ("is-active xray ", 0, "active\n"),
            ("is-enabled xray ", 0, "enabled\n"),
            ("/usr/local/etc/xray/config.json", 0, "{\n\"log\":{}\n}"),
            ("command -v", 0, "/usr/bin/xray\n"),
            ("xray version", 0, "Xray 24.9.30\n"),
            ("docker ps", 127, ""),
        ]);
        let r = inspect_node(&mut p, no_sudo(), "n1:22").await.unwrap();
        let pv = r.primary_vpn.expect("xray обязаны найти");
        assert_eq!(pv.kind, "xray");
        assert!(pv.active && pv.enabled);
        assert_eq!(pv.version.as_deref(), Some("Xray 24.9.30"));
        assert!(r.other_vpns.is_empty());
        assert!(r.panel.is_none());
    }

    #[tokio::test]
    async fn empty_singbox_scaffold_is_not_foreign() {
        let mut p = FakeProber::new(&[
            // чужих бинарей нет: только наш sing-box
            ("command -v 'xray'", 1, ""),
            ("command -v 'awg'", 1, ""),
            ("command -v 'mtg'", 1, ""),
            ("command -v 'mtproxymax'", 1, ""),
            ("command -v 'telemt'", 1, ""),
            ("command -v 'x-ui'", 1, ""),
            ("command -v '/opt/angry-box/caddy/caddy'", 1, ""),
            ("command -v '/root/.acme.sh/acme.sh'", 1, ""),
            ("is-active sing-box", 0, "active\n"),
            ("/etc/sing-box/config.json", 0, "{\"inbounds\":[]}"),
            ("command -v", 0, "/usr/bin/sing-box\n"),
            ("docker ps", 127, ""),
        ]);
        let r = inspect_node(&mut p, no_sudo(), "n1:22").await.unwrap();
        assert!(r.primary_vpn.is_none(), "свой scaffold не чужой VPN");
        let sb = r.items.iter().find(|d| d.kind == "singbox").unwrap();
        assert!(sb.note.as_deref().unwrap_or("").contains("scaffold"));
    }

    #[tokio::test]
    async fn xui_panel_detected_with_kind() {
        let mut p = FakeProber::new(&[
            ("is-active x-ui ", 0, "active\n"),
            ("/usr/local/x-ui/bin/config.json", 0, "{}"),
            ("command -v", 0, "/usr/bin/x-ui\n"),
            ("test -f /etc/x-ui/x-ui.db", 0, "FOUND"),
            ("test -f /etc/x-ui/install-source", 0, "LUCX"),
            ("is-active x-ui 2>/dev/null", 0, "active\n"),
        ]);
        let r = inspect_node(&mut p, no_sudo(), "n1:22").await.unwrap();
        let panel = r.panel.expect("панель обязана найтись");
        assert_eq!(panel.kind, "lucx-ui");
        assert!(panel.active);
        assert_eq!(panel.db_path, "/etc/x-ui/x-ui.db");
    }

    #[tokio::test]
    async fn two_vpns_other_warns() {
        let mut p = FakeProber::new(&[
            // не-цели закрываем негативами
            ("command -v 'awg'", 1, ""),
            ("command -v 'mtproxymax'", 1, ""),
            ("command -v 'telemt'", 1, ""),
            ("command -v 'x-ui'", 1, ""),
            ("command -v '/opt/angry-box/caddy/caddy'", 1, ""),
            ("command -v '/root/.acme.sh/acme.sh'", 1, ""),
            ("is-active sing-box", 0, "active\n"),
            ("/etc/sing-box/config.json", 0, "{\"inbounds\":[{\"type\":\"vless\"}]}"),
            ("is-active mtg", 0, "active\n"),
            ("command -v", 0, "/usr/bin/sing-box\n/usr/bin/mtg\n"),
            ("docker ps", 127, ""),
        ]);
        let r = inspect_node(&mut p, no_sudo(), "n1:22").await.unwrap();
        assert_eq!(r.primary_vpn.as_ref().unwrap().kind, "singbox");
        assert!(r.other_vpns.iter().any(|o| o.contains("mtproxy")));
    }

    #[test]
    fn convertible_semantics() {
        assert!(!singbox_config_convertible(""));
        assert!(!singbox_config_convertible("{\"inbounds\":[]}"));
        assert!(!singbox_config_convertible(
            "{\"inbounds\":[{\"type\":\"tun\"},{\"type\":\"dns\"}]}"
        ));
        assert!(singbox_config_convertible(
            "{\"inbounds\":[{\"type\":\"vless-reality\"}]}"
        ));
        // битый JSON → true (ошибку покажет конвертер)
        assert!(singbox_config_convertible("{broken"));
    }

    #[test]
    fn sudo_wrappers() {
        assert_eq!(priv_cmd(false, "ls"), "ls");
        assert_eq!(priv_cmd(true, "ls"), "sudo ls");
        assert_eq!(sudo_bash(false, "command -v x"), "command -v x");
        assert_eq!(
            sudo_bash(true, "command -v 'a b'"),
            "sudo bash -c 'command -v '\\''a b'\\'''"
        );
    }

    #[test]
    fn registry_is_sane() {
        for spec in REGISTRY {
            assert!(!spec.kind.is_empty());
            assert!(
                !spec.unit.is_empty()
                    || !spec.config_paths.is_empty()
                    || !spec.bins.is_empty()
                    || !spec.dir.is_empty(),
                "{} должен иметь хоть один пробующий признак",
                spec.kind
            );
        }
        // Vpn-спеки идут первыми (порядок проб)
        assert!(REGISTRY.first().unwrap().role == Role::Vpn);
    }

    #[tokio::test]
    async fn apply_knowledge_updates_utilities_only() {
        let sf0 = serde_json::json!({
            "schema_version": 3,
            "node_infos": [{"ID":"n1","Addr":"n1:22","User":"root","KeyPath":"/k",
                "country":"RU"}]
        });
        let mut sf: StoreFile = serde_json::from_value(sf0).unwrap();
        let report = InspectReport {
            addr: "n1:22".into(),
            items: vec![
                Detected {
                    kind: "caddy".into(),
                    role: Role::Utility,
                    version: Some("v2.9.1".into()),
                    ..Default::default()
                },
                Detected {
                    kind: "xray".into(),
                    role: Role::Vpn,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let added = apply_knowledge(&mut sf, "n1:22", &report);
        assert_eq!(added, 1);
        let n = &sf.node_infos[0];
        assert_eq!(n.utilities.len(), 1);
        assert_eq!(n.utilities[0].name, "caddy");
        assert!(n.utilities[0].installed);
        assert_eq!(n.utilities[0].version.as_deref(), Some("v2.9.1"));
        // повторный инспект не плодит дубли
        let added2 = apply_knowledge(&mut sf, "n1:22", &report);
        assert_eq!(added2, 0);
        assert_eq!(sf.node_infos[0].utilities.len(), 1);
    }
}

//! panel.rs — порт internal/domain/model/panel.go.
//! User / PanelSettings / NodeInfo / NodeInbound / метрики / аудит /
//! роут-правила / MtproxyUser / ConnectionLink / AWGOutbound.

use crate::model::awg_version;
use crate::model::backend::Host;
use crate::model::{is_set, s, List, Map};
use serde::{Deserialize, Serialize};

// ─── User ────────────────────────────────────────────────────────────────────

/// Стратегия истечения (Marzneshin-модель).
pub const EXPIRE_FIXED_DATE: &str = "fixed_date";
pub const EXPIRE_START_ON_FIRST_USE: &str = "start_on_first_use";
pub const EXPIRE_NEVER: &str = "never";

/// Derived lifecycle status (ComputeStatus).
pub const STATUS_ACTIVE: &str = "active";
pub const STATUS_DISABLED: &str = "disabled";
pub const STATUS_LIMITED: &str = "limited";
pub const STATUS_EXPIRED: &str = "expired";
pub const STATUS_ON_HOLD: &str = "on_hold";

/// Прокси-пользователь: предпочтения протоколов + креды per-user + подписка.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: String,
    pub name: String,
    /// Свободный текст @username (бот им написать не может).
    pub telegram: Option<String>,
    /// Числовой Telegram ID (привязка через /start <код>); 0 = не привязан.
    pub telegram_id: Option<i64>,
    /// Одноразовый код от админа (/link), короткоживущий.
    pub telegram_bind_code: Option<String>,
    pub telegram_bind_code_at: Option<String>,
    pub email: Option<String>,
    pub expires_at: Option<String>,
    pub active: bool,
    /// Протоколы, под которые генерируются клиентские конфиги.
    pub protocols: List<String>,
    /// Импортированный внешний ключ (WireGuard/TUIC/VLESS) для миграции.
    pub imported_secret: Option<String>,
    /// "awg" | "tuic" | "vless-reality"
    pub secret_type: Option<String>,
    /// Цепочки, доступные пользователю.
    pub chain_names: List<String>,

    // Per-user креды (генерируются ОДИН раз, стабильны между apply).
    pub vless_uuid: Option<String>,
    pub tuic_uuid: Option<String>,
    pub tuic_password: Option<String>,
    pub hysteria2_password: Option<String>,
    pub naive_username: Option<String>,
    pub naive_password: Option<String>,
    pub mieru_username: Option<String>,
    pub mieru_password: Option<String>,
    pub trusttunnel_username: Option<String>,
    pub trusttunnel_password: Option<String>,

    // AWG per-user peer: приватный — в клиентский .conf, публичный — в Peers[]
    // сервера; address = туннельный IP (AllowedIPs + source_ip_cidr правил).
    pub awg_private_key: Option<String>,
    pub awg_public_key: Option<String>,
    pub awg_address: Option<String>,
    pub awg_preshared_key: Option<String>,

    // Накопленные счётчики AWG-трафика (фолд из `awg show transfer`).
    pub awg_rx_bytes: i64,
    pub awg_tx_bytes: i64,
    pub awg_rx_rate: i64,
    pub awg_tx_rate: i64,
    pub awg_traffic_at: Option<String>,

    // MTProxy (Telegram FakeTLS): пустой secret = не MTProxy-клиент.
    pub mtproxy_secret: Option<String>,
    pub mtproxy_domain: Option<String>,
    pub mtproxy_order_index: i32,
    /// ID нод, где пользователь — MTProxy-клиент.
    pub mtproxy_nodes: List<String>,

    /// Пин пользователя к выходу цепочки: ключ = имя цепочки, значение =
    /// ChainNode.id выхода. Пустая карта = дефолтный выход (последняя нода).
    pub chain_exit: Map<String, String>,

    /// Не omitempty в Go — пишется всегда (zero → нулевое время).
    pub created_at: String,

    // Подписка / стратегия истечения / квоты (аддитивные, P0b).
    pub subscription_token: Option<String>,
    pub expire_strategy: Option<String>,
    /// Секунды для start_on_first_use.
    pub usage_duration: i64,
    pub activation_deadline: Option<String>,
    /// Байты; 0 = безлимит (enforce — P0b-2).
    pub data_limit: i64,
    /// no_reset | day | week | month
    pub data_limit_reset_strategy: Option<String>,
    pub used_traffic: i64,
    pub lifetime_used_traffic: i64,
    pub first_use_at: Option<String>,
    pub status: Option<String>,
    pub service_id: Option<String>,
    /// Дедуп предупреждений бота об истечении.
    pub expiry_notified_at: Option<String>,
}

impl User {
    /// Go: IsExpired — ненулевое ExpiresAt в прошлом.
    pub fn is_expired(&self) -> bool {
        let Some(ts) = self.expires_at.as_deref() else {
            return false;
        };
        if ts.is_empty() || ts.starts_with("0001-01-01") {
            return false;
        }
        match time::OffsetDateTime::parse(ts, &time::format_description::well_known::Rfc3339) {
            Ok(t) => time::OffsetDateTime::now_utc() > t,
            Err(_) => false,
        }
    }

    /// Derived lifecycle status. Чистая функция без часов для "limited"
    /// (его ставит только P0b-2 poller). "never" игнорирует ExpiresAt.
    pub fn compute_status(&self) -> &'static str {
        if !self.active {
            return STATUS_DISABLED;
        }
        if s(&self.expire_strategy) != EXPIRE_NEVER && self.is_expired() {
            return STATUS_EXPIRED;
        }
        if s(&self.expire_strategy) == EXPIRE_START_ON_FIRST_USE && !is_set(&self.first_use_at) {
            return STATUS_ON_HOLD;
        }
        STATUS_ACTIVE
    }
}

// ─── PanelSettings ───────────────────────────────────────────────────────────

/// Глобальная конфигурация панели.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelSettings {
    pub admin_password_hash: String,
    /// "RU" | "IR" | "CN" ...
    pub panel_country: Option<String>,
    pub language: Option<String>,
    /// Минуты, дефолт 15.
    pub metrics_interval: i32,
    pub ssh_keys: List<SshKeyEntry>,
    /// "awg" | "tuic" | "vless-reality"
    pub default_protocol: Option<String>,
    /// Пользовательские пресеты обфускации (JSON-массив ConnectionPreset).
    pub custom_presets: Option<serde_json::Value>,
    pub default_preset_by_protocol: Map<String, String>,
    pub default_ssh_key_id: Option<String>,
    /// Глобальный дефолт SNI для REALITY/TUIC (ResolveServerName fallback).
    pub default_reality_sni: Option<String>,
    /// Каталог Services — хранится как raw JSON (Go json.RawMessage).
    pub services: Option<serde_json::Value>,
    pub offsite_backup: Option<OffsiteBackupConfig>,
    pub auto_relocate: Option<AutoRelocateConfig>,
    pub telegram_bot: Option<TelegramBotConfig>,
}

/// Конфигурация флотового телеграм-бота (long-polling в панели; токен — в
/// шифрованном сторе). v2: бот может быть установлен на сервер отдельным
/// режимом (roadmap №10), структура та же.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TelegramBotConfig {
    pub enabled: bool,
    pub token: Option<String>,
    pub admin_ids: List<i64>,
    /// Кат чата операционных уведомлений; 0 = некуда.
    pub notify_chat_id: i64,
}

/// Автоперенос упавшей ноды на тёплый spare (P2b). Гарды: глобальный switch +
/// per-node opt-in + cooldown + наличие spare-ноды.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoRelocateConfig {
    pub enabled: bool,
    /// Минимальный интервал между автопереносами ОДНОЙ ноды; 0 = дефолт 6.
    pub cooldown_hours: i32,
}

/// Зашифрованный offsite-бэкап стора (P2a). Passphrase НЕ мастер-ключ —
/// KDF от passphrase; мастер-ключ не покидает хост.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OffsiteBackupConfig {
    pub enabled: bool,
    pub host: Option<String>,
    pub user: Option<String>,
    pub ssh_key_id: Option<String>,
    pub remote_path: Option<String>,
    pub passphrase: Option<String>,
    /// 0 = дефолт 360 (6ч).
    pub interval_min: i32,
    pub last_backup_at: Option<String>,
    /// Сколько свежих блобов хранить (ротация); 0 = дефолт 5.
    pub retention: i32,
    /// Переопределение scrypt N (дефолт 2^16); N хранится per-blob.
    pub scrypt_n: i32,
}

/// Операторский «продуктовый тариф»: бандл цепочек + протоколов + пина
/// выхода, одной кнопкой в визарде пользователя (раскрывается в поля User).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Service {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub chain_names: List<String>,
    pub default_exit_by_chain: Map<String, String>,
    pub protocols: List<String>,
    pub routing_preset_ids: List<String>,
    pub mtproxy: ServiceMtproxy,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceMtproxy {
    pub enabled: bool,
    pub domain: Option<String>,
    pub order_index: i32,
    pub node_ids: List<String>,
}

// ─── SSH keys ────────────────────────────────────────────────────────────────

pub const SOURCE_STORED: &str = "stored";
pub const SOURCE_SYSTEM: &str = "system";
pub const SOURCE_AUTO: &str = "auto";
pub const SOURCE_MANUAL: &str = "manual";

/// SSH-ключ в реестре панели.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SshKeyEntry {
    pub id: String,
    pub name: String,
    pub key_path: Option<String>,
    pub key_data: Option<String>,
    pub source: String,
    pub fingerprint: Option<String>,
}

// ─── Node health / metrics ───────────────────────────────────────────────────

pub const NODE_STATE_HEALTHY: &str = "healthy";
pub const NODE_STATE_SUSPECT: &str = "suspect";
pub const NODE_STATE_DOWN: &str = "down";
pub const NODE_STATE_UNREACHABLE: &str = "unreachable";
/// Оператор-отметка DPI-блока; снимается только unblock-хендлером.
pub const NODE_STATE_BLOCKED: &str = "blocked";
pub const NODE_STATE_UNKNOWN: &str = "unknown";

/// Гистерезис state machine (чтобы один таймаут не флапал нодой в "down").
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HysteresisConfig {
    pub down_threshold: i32,
    pub recover_threshold: i32,
}

/// Baked-in дефолт (P1a): 3 фейла ≈ 45 мин при интервале 15 мин; 2 ОК на
/// восстановление.
pub fn default_hysteresis() -> HysteresisConfig {
    HysteresisConfig {
        down_threshold: 3,
        recover_threshold: 2,
    }
}

/// Последний снимок здоровья/метрик ноды (пишется в стор — durable).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeMetrics {
    pub host_id: String,
    /// back-compat bool, выводится из State в metrics-цикле.
    pub online: bool,
    pub state: Option<String>,
    pub state_reason: Option<String>,
    pub version: Option<String>,
    pub latency_ms: i64,
    pub bytes_sent: i64,
    pub bytes_recv: i64,
    /// Не omitempty в Go — пишется всегда.
    pub last_checked: String,
    pub state_changed_at: Option<String>,
    pub consecutive_fails: i32,
    pub consecutive_oks: i32,
    pub os: Option<String>,
    pub sing_box_installed: bool,
    pub awg_module_installed: bool,
    /// `awg show <iface> transfer`: pubkey → [rx, tx] — база для фолда
    /// per-user дельт (v0.7).
    pub awg_peer_transfer: Map<String, [i64; 2]>,
}

// ─── NodeInfo ────────────────────────────────────────────────────────────────

/// Нода + метаданные для UI. В Go Host встроен анонимно — поля ID/Addr/User/
/// KeyPath лежат в JSON на верхнем уровне (#[serde(flatten)]).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeInfo {
    #[serde(flatten)]
    pub host: Host,

    pub country: Option<String>,
    /// Человекочитаемое: "100 Mbps", "1 Gbps".
    pub bandwidth: Option<String>,
    /// "ssh_key" | "password" | "captured"
    pub source: Option<String>,
    /// Фоновый SSH-деплой при CRUD клиентов/инбаундов (гибридный режим).
    pub auto_apply: bool,
    /// Заворачивать привилегированные команды в sudo (не-root SSH юзер).
    pub use_sudo: bool,
    /// sha256 hex последнего успешно применённого рендера + когда.
    pub last_deployed_hash: Option<String>,
    pub last_deployed_at: Option<String>,
    /// Координаты в паутине (0 = дефолтная круговая раскладка).
    pub pos_x: Option<f64>,
    pub pos_y: Option<f64>,
    /// Пользовательские инбаунды на ноде (генерация per-user конфигов).
    pub inbounds: List<NodeInbound>,
    /// Kernel AWG клиентские туннели (awgo-N) к вышестоящему AWG-серверу.
    pub awg_outbounds: List<AwgOutbound>,
    /// Отпечаток, наблюдённый при провале TOFU (CTO-review §6 HIGH): /trust
    /// обязан свериться с ним, чтобы CSRF/MitM не доверил произвольный ключ.
    pub pending_host_key_fingerprint: Option<String>,
    /// Состояние захвата (takeover) существующего VPN — для UI и rollback.
    pub takeover: Option<TakeoverState>,
    /// Тёплый spare (P2b): здоровый VPS без юзеров/цепочек, резерв автопереноса.
    pub spare: bool,
    /// Per-node opt-in автопереноса (двойной opt-in с глобальным).
    pub auto_relocate: bool,
    pub last_auto_relocate_at: Option<String>,
    /// Основной TLS-домен ноды (caddy + ACME HTTP-01); поддомены протоколов,
    /// путь подписок и panel-relay выводятся из него. Пустой = TLS-утилиты
    /// не настроены (инбаунды рендерятся напрямую).
    pub tls_domain: Option<String>,
    /// «Спинной мозг» (caddy/acme/fakesite/sub). Единственный писатель —
    /// оркестратор (панель/приложение).
    pub utilities: List<crate::model::UtilityState>,
    /// Per-node opt-in реле панели (ssh -R на 127.0.0.1:8900, caddy фронтирует
    /// panel.<tls_domain>). Двойной opt-in: нужен ещё установленный caddy.
    pub panel_relay: bool,
    /// Последняя проба kernel AWG 3.0 (detectKernelAWG3); персистится, чтобы
    /// deploy-status не пере-рендерил userspace fallback как "pending".
    pub kernel_awg3_supported: bool,
}

/// Что было найдено на ноде при захвате (takeover) и куда легли бэкапы —
/// UI показывает «захвачено у Xray», rollback знает, что возвращать.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TakeoverState {
    /// awg | singbox | xray | mtproxy
    pub detected_type: String,
    pub old_service_name: Option<String>,
    pub old_config_path: Option<String>,
    pub old_config_backup: Option<String>,
    pub old_unit_backup: Option<String>,
    pub old_enabled: bool,
    pub converted_inbounds: i32,
    pub converted_at: Option<String>,
    /// "taken" | "rolled-back" | "failed-both" | "detected"
    pub status: Option<String>,
    /// ID User'ов, материализованных из awg0-пиров (per-client source_ip_cidr);
    /// rollback удаляет их — никаких фантомных юзеров.
    pub synthesized_user_ids: List<String>,
}

/// Kernel AWG клиентский туннель ноды (awgo-N) к вышестоящему AWG-серверу.
/// Трафик рулится через sing-box bind_interface, не через default route.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AwgOutbound {
    pub id: String,
    pub tag: Option<String>,
    pub enabled: bool,
    pub private_key: String,
    pub address: String,
    pub mtu: i32,
    pub public_key: String,
    pub preshared_key: Option<String>,
    pub endpoint: String,
    pub allowed_ips: Option<String>,
    pub keepalive: i32,
    pub jc: i32,
    pub jmin: i32,
    pub jmax: i32,
    pub s1: i32,
    pub s2: i32,
    pub s3: i32,
    pub s4: i32,
    pub h1: Option<String>,
    pub h2: Option<String>,
    pub h3: Option<String>,
    pub h4: Option<String>,
    pub header_protection_key: Option<String>,
    pub awg_version: Option<String>,
}

impl AwgOutbound {
    /// Kernel-интерфейс awgo-<id-suffix> (Go: IfaceName).
    pub fn iface_name(&self) -> String {
        let id = if !self.id.is_empty() {
            self.id.clone()
        } else {
            s(&self.tag).to_string()
        };
        if id.is_empty() {
            return "awgo-1".to_string();
        }
        format!("awgo-{id}")
    }
}

/// Пользовательский инбаунд на ноде. Материализованная копия InboundProfile
/// с собственными серверными кредами — креды живут ТОЛЬКО здесь.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeInbound {
    /// "awg" | "tuic" | "vless-reality" | "mtproxy" | "naive" | "mieru" | ...
    pub protocol: String,
    pub port: i32,
    /// Пресет обфускации (AWG) / заметки.
    pub obfuscation: Option<String>,
    /// ID пользователей, которых обслуживает инбаунд.
    pub for_users: List<String>,
    /// Целевой outbound-тег; пусто = "direct-out".
    pub outbound_tag: Option<String>,
    /// "standalone" | "chain:<chain_name>"
    pub source: Option<String>,
    /// Стабильный идентификатор; пусто = legacy "sa-<i>-<proto>".
    pub tag: Option<String>,
    /// Ссылка на InboundProfile. ЕДИСТВЕННЫЙ source of truth «на каких нодах
    /// профиль X» — вычисляется сканом этого поля (store.ProfileNodes).
    pub profile_id: Option<String>,

    // Серверные креды (persisted).
    pub uuid: Option<String>,
    pub server_priv_key: Option<String>,
    pub server_pub_key: Option<String>,
    pub short_id: Option<String>,
    /// Override Reality SNI / FakeTLS dest (из профиля).
    pub server_name: Option<String>,
    /// Per-node Hysteria2 salamander obfs (у каждой ноды свой).
    pub obfs_password: Option<String>,

    // TLS-инбаунды (TUIC/Hysteria2 и т.п.).
    pub tls_certificate: Option<String>,
    pub tls_private_key: Option<String>,

    // AWG standalone: сэмпл-пир для приёма соединений сервером.
    pub awg_client_pub: Option<String>,
    pub awg_client_priv: Option<String>,
    /// Kernel AWG туннель этого инбаунда ("10.8.1.1/24"); пусто = дефолт
    /// 10.8.0.1/24 (коллизия с chain AWG entry на той же ноде = MergeReport
    /// warning). Разные /24 — способ разнести подсети.
    pub awg_server_address: Option<String>,

    // AWG CPS/H материал (генерируется ОДИН раз, чтобы сервер и клиент
    // рендерили ОДИНАКОВЫЕ значения; пресет-изменение инвалидирует кэш).
    pub awg_cps_level: i32,
    pub awg_cps_mimicry: Option<String>,
    pub awg_cps_i1: Option<String>,
    pub awg_cps_i2: Option<String>,
    pub awg_cps_i3: Option<String>,
    pub awg_cps_i4: Option<String>,
    pub awg_cps_i5: Option<String>,
    pub awg_h1: Option<String>,
    pub awg_h2: Option<String>,
    pub awg_h3: Option<String>,
    pub awg_h4: Option<String>,

    /// Селектор версии AWG; пусто = "2" (kernel+CPS). См. awg_version.rs.
    pub awg_version: Option<String>,

    /// Seed phenomenonRT-пресета (закон п.8): параметры (Jc/S1-S4/H/I)
    /// пересчитываются детерминированно из сида — сервер и клиент рендерят
    /// ОДИНАКОВЫЕ значения, Rule 5 (редеплой не переконфигурирует клиентов).
    /// Пусто = материал ещё не генерировался.
    pub awg_seed: Option<String>,

    // AWG 3.0 (legacy-тоггл v0.8.10, алиас AWGVersion=="3"). При эффективной
    // "3" инбаунд рендерится userspace sing-box `type:"awg"` endpoint.
    pub awg3_mode: bool,
    pub awg3_header_protection_key: Option<String>,
    pub awg3_content_padding_addition: Option<String>,
    pub awg3_rekey_after_time: Option<String>,

    /// "TCP" | "UDP" (валидация форка). Пусто = TCP.
    pub mieru_transport: Option<String>,
}

impl NodeInbound {
    pub fn effective_awg_version(&self) -> String {
        awg_version::effective_awg_version(self.awg3_mode, s(&self.awg_version))
    }
}

// ─── Graph / audit / routing / mtproxy ───────────────────────────────────────

/// Ребро паутины: source of truth ТОПОЛОГИИ; Chain.Nodes остаётся
/// материализованным путём деплоя (синкаются spider-хендлерами).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionLink {
    pub id: String,
    pub from_node_id: String,
    pub to_node_id: String,
    pub transport: String,
    pub chain_name: Option<String>,
    pub label: Option<String>,
}

/// Одна операторская/системная операция. target_id — всегда строка.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AuditLog {
    pub id: String,
    pub actor: String,
    pub action: String,
    pub target_type: String,
    pub target_id: Option<String>,
    pub payload_json: Option<String>,
    /// Не omitempty в Go — пишется всегда.
    pub ts: String,
}

/// Операторское правило маршрутизации, скоуп = нода. MatchType выбирает,
/// какие поля заполняются; гео — через rule_set (.srs пушатся на ноду).
/// user_ids: пусто = все; AWG-пользователи матчатся по туннельному IP
/// (source_ip_cidr), остальные — auth_user на входе.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RouteRule {
    pub id: String,
    pub node_id: String,
    /// Меньше = раньше.
    pub priority: i32,
    /// domain|domain_suffix|domain_keyword|ip_cidr|protocol|preset|geosite|geoip
    pub match_type: String,
    /// Строки через перевод строки или запятую.
    pub match_values: String,
    /// route|direct|reject|block|sniff|hijack-dns
    pub action: String,
    pub outbound_tag: Option<String>,
    pub user_ids: List<String>,
    pub comment: Option<String>,
    pub enabled: bool,
    /// Не omitempty в Go.
    pub created_at: String,
}

/// MTProxy FakeTLS-клиент (legacy per-node слой; User.MTProxyNodes заменил
/// NodeID, но стор совместим). Полный секрет = "ee" + SecretHex + hex(domain).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MtproxyUser {
    pub id: String,
    pub node_id: String,
    pub name: String,
    pub secret_hex: String,
    pub fake_tls_domain: String,
    pub order_index: i32,
    pub enabled: bool,
    /// Не omitempty в Go.
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_status_lifecycle() {
        let disabled = User {
            active: false,
            expires_at: Some("2020-01-01T00:00:00Z".into()),
            ..Default::default()
        };
        assert_eq!(disabled.compute_status(), STATUS_DISABLED);

        let expired = User {
            active: true,
            expires_at: Some("2020-01-01T00:00:00Z".into()),
            ..Default::default()
        };
        assert_eq!(expired.compute_status(), STATUS_EXPIRED);

        // "never" игнорирует истекший ExpiresAt.
        let never = User {
            active: true,
            expires_at: Some("2020-01-01T00:00:00Z".into()),
            expire_strategy: Some(EXPIRE_NEVER.into()),
            ..Default::default()
        };
        assert_eq!(never.compute_status(), STATUS_ACTIVE);

        // start_on_first_use без первого использования → on_hold.
        let on_hold = User {
            active: true,
            expire_strategy: Some(EXPIRE_START_ON_FIRST_USE.into()),
            ..Default::default()
        };
        assert_eq!(on_hold.compute_status(), STATUS_ON_HOLD);

        let future = User {
            active: true,
            expires_at: Some("2999-01-01T00:00:00Z".into()),
            ..Default::default()
        };
        assert_eq!(future.compute_status(), STATUS_ACTIVE);
    }

    #[test]
    fn is_expired_zero_time_and_garbage() {
        // Нулевое время Go — не истекшее.
        let zero = User {
            expires_at: Some("0001-01-01T00:00:00Z".into()),
            ..Default::default()
        };
        assert!(!zero.is_expired());
        let garbage = User {
            expires_at: Some("не-время".into()),
            ..Default::default()
        };
        assert!(!garbage.is_expired());
    }

    #[test]
    fn iface_name_fallbacks() {
        assert_eq!(AwgOutbound::default().iface_name(), "awgo-1");
        assert_eq!(
            AwgOutbound {
                tag: Some("x".into()),
                ..Default::default()
            }
            .iface_name(),
            "awgo-x"
        );
    }
}

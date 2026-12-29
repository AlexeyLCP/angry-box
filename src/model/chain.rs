//! chain.rs — порт internal/domain/model/chain.go.
//! Chain = упорядоченный многоузловой путь. Levels — v2-модель авторизации
//! и source of truth; плоский Nodes читается только v1→v2 миграцией.

use crate::model::inbound::ChainLevel;
use crate::model::panel::NodeInbound;
use crate::model::{s, List};
use serde::{Deserialize, Serialize};

// ─── Строковые константы (как в Go: без enum, форвард-совместимы) ───────────

pub const STRATEGY_URLTEST: &str = "urltest";
pub const STRATEGY_FAILOVER: &str = "failover";
pub const STRATEGY_SELECTOR: &str = "selector";
pub const STRATEGY_BOND: &str = "bond";
/// Round-robin (fallback) — ПРОД-дефолт групп мульти-нод уровней; urltest —
/// явный opt-in (пробы сквозь транзит флакуют).
pub const STRATEGY_FALLBACK: &str = "fallback";

pub const NODE_ROLE_ENTRY: &str = "entry";
pub const NODE_ROLE_TRANSIT: &str = "transit";
pub const NODE_ROLE_EXIT: &str = "exit";

pub const USER_PROTOCOL_VLESS_REALITY: &str = "vless-reality";
pub const USER_PROTOCOL_TUIC: &str = "tuic";
pub const USER_PROTOCOL_AWG: &str = "awg";
pub const USER_PROTOCOL_MTPROXY: &str = "mtproxy";

pub const TRANSPORT_REALITY: &str = "reality";
pub const TRANSPORT_XHTTP: &str = "xhttp";
pub const TRANSPORT_AWG: &str = "awg";
pub const TRANSPORT_HYSTERIA2: &str = "hysteria2";

// ─── Типы ────────────────────────────────────────────────────────────────────

/// Kernel AWG клиентский туннель балансера к одному exit-таргету.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AwgExitLink {
    pub target_id: String,
    /// awg-exit-n1, awg-exit-n2, ...
    pub interface_name: Option<String>,
    pub client_priv: Option<String>,
    pub client_pub: Option<String>,
    /// Внутренний IP балансера, 10.10.0.X/32.
    pub address: Option<String>,
    /// Фиксированный source/listen порт awg-exit-nX.
    pub client_port: i32,
}

/// Один хоп цепочки. Транзитные креды генерируются ОДИН раз и персистятся
/// (правило #5 — ссылки не ломаются при редеплое).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChainNode {
    pub id: String,
    /// SSH-адрес (IP:port). ВАЖНО: ключ "keyPath" (camelCase) — так в Go.
    #[serde(rename = "keyPath")]
    pub key_path: String,
    pub addr: String,
    pub user: String,
    /// Порт транспорта на этой ноде.
    pub port: i32,
    /// Явная роль; пусто = auto (index 0 — entry, остальные transit).
    pub role: Option<String>,

    // Reality-транзит.
    pub transit_priv_key: Option<String>,
    pub transit_short_id: Option<String>,
    pub transit_uuid: Option<String>,

    // Inter-node AWG транспорт (подсеть 10.9.0.0/24, отдельно от 10.8.0.0/24).
    pub transit_awg_server_priv: Option<String>,
    pub transit_awg_server_pub: Option<String>,
    pub transit_awg_client_priv: Option<String>,
    pub transit_awg_client_pub: Option<String>,
    pub transit_awg_address: Option<String>,
    /// Фиксированный source-port AWG-клиента: без него NAT'нутый VPS теряет
    /// ответ пира после re-handshake. 0 = детерминированный 51820+index+1.
    pub transit_awg_client_port: i32,

    // Мульти-exit AWG балансер: таргеты с role=exit + их link-материал.
    pub exit_targets: List<String>,
    pub exit_awg_links: List<AwgExitLink>,
    // Kernel AWG exit-сервер (нода с role=exit принимает awg-exit-nX на awg0).
    pub exit_awg_server_priv: Option<String>,
    pub exit_awg_server_pub: Option<String>,
    pub exit_awg_listen_port: i32,

    /// Ссылка на InboundProfile.ID, материализованный на этой ноде (entry —
    /// пользовательский слушатель; transit/exit — параметризация транспорта).
    pub inbound_ref: Option<String>,
    /// Standalone-инбаунды этой ноды.
    pub inbounds: List<NodeInbound>,
}

/// Цепочка. Levels — source of truth топологии; Nodes — производная плоская
/// копия (legacy + миграция).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Chain {
    pub name: String,
    /// Плоский путь — читается только v1→v2 миграцией; читайте all_nodes().
    pub nodes: List<ChainNode>,
    /// v2: упорядоченные уровни хопов; level 0 — вход, последний — выход.
    pub levels: List<ChainLevel>,
    pub strategy: String,
    /// Транспорт между нодами (xhttp/reality/awg).
    pub transport: Option<String>,
    /// Протокол пользовательского входа (tuic/awg/vless-reality).
    pub user_protocol: Option<String>,
    /// Явный override профиля обфускации ("china_2026").
    pub obfuscation_profile: Option<String>,
    /// Override порта входа (8443); 0 = дефолт. Нужен, когда фаервол пустил
    /// только 443.
    pub user_entry_port: i32,

    // Стабильные креды входа (генерируются при создании цепочки, ломать
    // клиента нельзя — ротация только явно).
    pub awg_entry_server_priv: Option<String>,
    pub awg_entry_server_pub: Option<String>,
    pub awg_entry_client_pub: Option<String>,

    // AWG CPS материал (I1-I5) — генерируется ОДИН раз, сервер и клиенты
    // рендерят ОДИНАКОВЫЕ значения; без этого CPS-хендшейк ломается.
    pub awg_cps_level: i32,
    pub awg_cps_mimicry: Option<String>,
    /// Домен для LIVE QUIC-захвата сигнатур (mimicry quic-live).
    pub awg_cps_capture_domain: Option<String>,
    /// С какого домена текущие I1-I5 (смена домена = перезахват).
    pub awg_cps_captured_domain: Option<String>,
    /// Последний домен, на котором capture FAILED (не даемить снова каждый
    /// редеплой). Сброс — сменой домена или явным re-capture.
    pub awg_cps_capture_failed_domain: Option<String>,
    pub awg_cps_i1: Option<String>,
    pub awg_cps_i2: Option<String>,
    pub awg_cps_i3: Option<String>,
    pub awg_cps_i4: Option<String>,
    pub awg_cps_i5: Option<String>,

    // AWG H1-H4: корректные квадрантные диапазоны (4 непересекающихся в
    // [5, 2^31-1], ширина >= 1000); без них — вырожденные "N-N" (стелс-регресс).
    pub awg_h1: Option<String>,
    pub awg_h2: Option<String>,
    pub awg_h3: Option<String>,
    pub awg_h4: Option<String>,
    /// v2: сид phenomenonRT-пресета AWG user-entry — параметры (Jc/S/H)
    /// пересчитываются детерминированно, сервер=клиент. Новое поле — Go его
    /// игнорирует (serde default, байт-совместимость стора).
    pub awg_seed: Option<String>,

    pub tuic_entry_user_uuid: Option<String>,
    pub tuic_entry_user_password: Option<String>,
}

impl Chain {
    /// v2-модель (levels) или legacy плоская?
    pub fn is_levelized(&self) -> bool {
        !self.levels.is_empty()
    }

    /// Плоский список нод: level 0 (entry) → далее по порядку. ЕДИНСТВЕННЫЙ
    /// способ читать ноды; legacy (немигрированные) цепочки отдают flat slice.
    pub fn all_nodes(&self) -> Vec<ChainNode> {
        if !self.is_levelized() {
            return self.nodes.to_vec();
        }
        let mut out = Vec::new();
        for lv in self.levels.iter() {
            out.extend(lv.nodes.iter().cloned());
        }
        out
    }

    pub fn node_by_id(&self, id: &str) -> Option<&ChainNode> {
        if self.is_levelized() {
            for lv in self.levels.iter() {
                if let Some(n) = lv.nodes.iter().find(|n| n.id == id) {
                    return Some(n);
                }
            }
            return None;
        }
        self.nodes.iter().find(|n| n.id == id)
    }

    /// Мутабельный поиск: levels сначала, потом legacy flat.
    pub fn node_by_id_mut(&mut self, id: &str) -> Option<&mut ChainNode> {
        if self.is_levelized() {
            for lv in self.levels.iter_mut() {
                if let Some(n) = lv.nodes.iter_mut().find(|n| n.id == id) {
                    return Some(n);
                }
            }
            return None;
        }
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    /// Индекс уровня, содержащего nodeID; None = не найдено. Для legacy
    /// плоских цепочек уровень = позиция (entry=0, transit по порядку).
    pub fn level_index_of(&self, node_id: &str) -> Option<usize> {
        if !self.is_levelized() {
            return self.nodes.iter().position(|n| n.id == node_id);
        }
        self.levels.iter().position(|lv| lv.nodes.iter().any(|n| n.id == node_id))
    }

    /// Ноды СЛЕДУЮЩЕГО уровня за уровнем nodeID (нижняя группа). Пусто для
    /// последнего уровня / неизвестного id.
    pub fn next_level_nodes(&self, node_id: &str) -> Vec<ChainNode> {
        let Some(li) = self.level_index_of(node_id) else {
            return Vec::new();
        };
        if self.is_levelized() {
            return match self.levels.get(li + 1) {
                Some(lv) => lv.nodes.0.clone(),
                None => Vec::new(),
            };
        }
        match self.nodes.get(li + 1) {
            Some(n) => vec![n.clone()],
            None => Vec::new(),
        }
    }

    /// Стратегия уровня, содержащего nodeID. Для legacy = chain.strategy.
    /// Пусто = дефолт (fallback для мульти-нод нижней группы).
    pub fn level_strategy(&self, node_id: &str) -> String {
        if !self.is_levelized() {
            return self.strategy.clone();
        }
        match self.level_index_of(node_id) {
            Some(li) => s(&self.levels[li].strategy).to_string(),
            None => String::new(),
        }
    }

    /// each_node: мутирующий проход в плоском порядке (level 0 первым) С
    /// записью в source of truth (levels для v2, flat для legacy). Писатели
    /// per-node материала ОБЯЗАНЫ использовать его — мутация all_nodes()
    /// ушла бы в throwaway-копию (Go-ловушка, сохранена намеренно).
    pub fn each_node(&mut self, mut f: impl FnMut(usize, &mut ChainNode)) {
        let mut i = 0usize;
        if self.is_levelized() {
            for lv in self.levels.iter_mut() {
                for n in lv.nodes.iter_mut() {
                    f(i, n);
                    i += 1;
                }
            }
            return;
        }
        for n in self.nodes.iter_mut() {
            f(i, n);
            i += 1;
        }
    }

    /// Записать плоский список обратно: для v2 раскладывает по уровням в
    /// плоском порядке (длина должна совпадать с all_nodes); для legacy
    /// заменяет flat slice. Так ResolveNodes возвращал resolved-копии,
    /// не теряя levels.
    pub fn set_all_nodes(&mut self, nodes: Vec<ChainNode>) {
        if !self.is_levelized() {
            self.nodes = List(nodes);
            return;
        }
        let mut k = 0usize;
        for lv in self.levels.iter_mut() {
            for slot in lv.nodes.iter_mut() {
                if k < nodes.len() {
                    *slot = nodes[k].clone();
                    k += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str) -> ChainNode {
        ChainNode {
            id: id.into(),
            addr: format!("{id}.example.com:22"),
            ..Default::default()
        }
    }

    fn levelized() -> Chain {
        Chain {
            name: "c1".into(),
            levels: List(vec![
                ChainLevel {
                    id: "l0".into(),
                    strategy: None,
                    nodes: List(vec![node("a"), node("b")]),
                },
                ChainLevel {
                    id: "l1".into(),
                    strategy: Some(STRATEGY_URLTEST.into()),
                    nodes: List(vec![node("c")]),
                },
            ]),
            strategy: STRATEGY_FALLBACK.into(),
            ..Default::default()
        }
    }

    #[test]
    fn levelized_flat_view() {
        let c = levelized();
        assert!(c.is_levelized());
        let flat = c.all_nodes();
        assert_eq!(flat.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(c.level_index_of("b"), Some(0));
        assert_eq!(c.level_index_of("c"), Some(1));
        assert_eq!(c.level_index_of("zz"), None);
        assert_eq!(c.level_strategy("c"), STRATEGY_URLTEST);
        // level 0 без стратегии → "" (Go-поведение: пусто = дефолт fallback)
        assert_eq!(c.level_strategy("a"), "");
        // нижняя группа для a — уровень 1
        assert_eq!(
            c.next_level_nodes("a").iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            ["c"]
        );
        assert!(c.next_level_nodes("c").is_empty()); // последний уровень
    }

    #[test]
    fn legacy_flat_chain() {
        let c = Chain {
            name: "old".into(),
            nodes: List(vec![node("a"), node("c")]),
            strategy: STRATEGY_FAILOVER.into(),
            ..Default::default()
        };
        assert!(!c.is_levelized());
        assert_eq!(c.all_nodes().len(), 2);
        assert_eq!(c.level_index_of("c"), Some(1));
        assert_eq!(c.level_strategy("a"), STRATEGY_FAILOVER);
        assert_eq!(c.next_level_nodes("a")[0].id, "c");
    }

    #[test]
    fn set_all_nodes_preserves_levels() {
        let mut c = levelized();
        let mut flat = c.all_nodes();
        flat[0].addr = "patched:22".into();
        c.set_all_nodes(flat);
        // мутация легла в levels, а не в throwaway-копию
        assert_eq!(c.levels[0].nodes[0].addr, "patched:22");
        assert!(c.node_by_id("b").is_some());
        assert!(c.node_by_id_mut("zz").is_none());
    }
}

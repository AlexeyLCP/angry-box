//! inbound.rs — порт internal/domain/model/inbound.go.
//! InboundProfile — first-class описание слушателя БЕЗ ноды и БЕЗ секретов;
//! на ноду он материализуется как NodeInbound с profile_id (там живут креды).

use crate::model::chain::ChainNode;
use crate::model::{s, List};
use serde::{Deserialize, Serialize};

/// Протоколы профилей: "awg" | "vless-reality" | "mtproxy" | "naive" |
/// "mieru" | "trusttunnel".
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InboundProfile {
    pub id: String,
    pub name: String,
    pub protocol: String,
    /// Дефолтный порт новых материализаций.
    pub port: i32,
    /// Пресет обфускации (AWG) / заметки.
    pub obfuscation: Option<String>,

    /// Домен для LIVE QUIC-захвата CPS (переехал из Chain.AWGCPSCaptureDomain).
    pub awg_cps_capture_domain: Option<String>,
    /// Override mimicry: "" = из пресета, "quic-live" = live-захват,
    /// quic/sip/dns/none — синтезированный генератор в этом режиме.
    pub awg_cps_mimicry: Option<String>,

    // Общий live-capture материал (один захват на профиль+домен, разделяется
    // всеми материализованными инбаундами — все ноды одного профиля мимикрят
    // один домен).
    pub awg_cps_level: i32,
    pub awg_cps_i1: Option<String>,
    pub awg_cps_i2: Option<String>,
    pub awg_cps_i3: Option<String>,
    pub awg_cps_i4: Option<String>,
    pub awg_cps_i5: Option<String>,
    pub awg_h1: Option<String>,
    pub awg_h2: Option<String>,
    pub awg_h3: Option<String>,
    pub awg_h4: Option<String>,
    pub awg_cps_captured_domain: Option<String>,
    pub awg_cps_capture_failed_domain: Option<String>,

    /// Селектор версии AWG (1.5/2/3/3.1); пусто = "2". Legacy-сторы без
    /// этого поля держат AWG3Mode bool и резолвятся через effective.
    pub awg_version: Option<String>,

    // AWG 3.0 (legacy-алиас AWGVersion=="3"): HPK — hex 32 случайных байт;
    // ContentPaddingAddition/RekeyAfterTime — строки "lo-hi"; S1-S4 >= 12
    // при установленном HPK (HeaderCipherNonceSize=12).
    pub awg3_mode: bool,
    pub awg3_header_protection_key: Option<String>,
    pub awg3_content_padding_addition: Option<String>,
    pub awg3_rekey_after_time: Option<String>,

    /// "TCP" | "UDP" (валидация форка). Пусто = TCP.
    pub mieru_transport: Option<String>,

    /// Dest протокола: Reality SNI для vless-reality, FakeTLS домен для
    /// mtproxy. Пусто = пресет / глобальный дефолт.
    pub server_name: Option<String>,

    /// Не omitempty в Go.
    pub created_at: String,
}

impl InboundProfile {
    pub fn effective_awg_version(&self) -> String {
        crate::model::awg_version::effective_awg_version(self.awg3_mode, s(&self.awg_version))
    }
}

/// Один уровень хопа: группа из одной и более нод; трафик уровня
/// распределяется по группе согласно Strategy.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChainLevel {
    pub id: String,
    /// Тип sing-box группы, оборачивающей outbounds СЛЕДУЮЩЕГО уровня.
    /// Имеет смысл только при >1 ноде внизу; пусто + мульти-нода = fallback
    /// (round-robin, прод-проверенный путь). urltest — явный opt-in.
    pub strategy: Option<String>,
    pub nodes: List<ChainNode>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_effective_version() {
        let p = InboundProfile {
            awg3_mode: true,
            ..Default::default()
        };
        assert_eq!(p.effective_awg_version(), crate::model::AWG_VERSION_3);
        let p2 = InboundProfile {
            awg_version: Some("1.5".into()),
            ..Default::default()
        };
        assert_eq!(p2.effective_awg_version(), "1.5");
    }
}

//! awg_version.rs — порт internal/domain/model/awg_version.go.
//! Таксономия версий AWG (1.5 / 2 / 3 / 3.1) и их примирение с legacy-флагом
//! AWG3Mode. Чистые строковые функции — гейтят emit полей в конфигах.

/// AmneziaWG 1.x: Jc/Jmin/Jmax + S1-S2 + фиксированные H1-H4. Без S3-S4/CPS.
pub const AWG_VERSION_1X: &str = "1.5";
/// AmneziaWG 2.0: + S3-S4, I1-I5 (CPS), диапазонные H1-H4, Itime. Дефолт.
pub const AWG_VERSION_2: &str = "2";
/// AmneziaWG 3.0: + HeaderProtectionKey / ContentPaddingAddition / RekeyAfterTime.
pub const AWG_VERSION_3: &str = "3";
pub const AWG_VERSION_31: &str = "3.1";

/// Примирение нового AWGVersion с legacy AWG3Mode: флаг всегда побеждает как
/// "3" (v0.8.10 тоггл), пустое/неизвестное значение → "2".
pub fn effective_awg_version(awg3_mode: bool, version: &str) -> String {
    if version == AWG_VERSION_31 {
        return AWG_VERSION_31.to_string();
    }
    if awg3_mode || version == AWG_VERSION_3 {
        return AWG_VERSION_3.to_string();
    }
    match version {
        AWG_VERSION_1X | AWG_VERSION_2 => version.to_string(),
        _ => AWG_VERSION_2.to_string(),
    }
}

/// Каноничная ли версия (пресеты + UI-валидация).
pub fn is_known_awg_version(v: &str) -> bool {
    matches!(
        v,
        AWG_VERSION_1X | AWG_VERSION_2 | AWG_VERSION_3 | AWG_VERSION_31
    )
}

pub fn is_awg3_family(v: &str) -> bool {
    matches!(
        effective_awg_version(false, v).as_str(),
        AWG_VERSION_3 | AWG_VERSION_31
    )
}

/// v >= floor в порядке 1.5 < 2 < 3 (v нормализуется через effective, floor —
/// каноничная константа). Гейт per-version emit в клиентских/серверных конфигах.
pub fn awg_version_at_least(v: &str, floor: &str) -> bool {
    awg_version_order(&effective_awg_version(false, v)) >= awg_version_order(floor)
}

fn awg_version_order(v: &str) -> i32 {
    match v {
        AWG_VERSION_1X => 1,
        AWG_VERSION_3 => 3,
        AWG_VERSION_31 => 4,
        _ => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_reconciliation() {
        // legacy флаг побеждает
        assert_eq!(effective_awg_version(true, ""), AWG_VERSION_3);
        assert_eq!(effective_awg_version(true, "1.5"), AWG_VERSION_3);
        // пустое/неизвестное → 2
        assert_eq!(effective_awg_version(false, ""), AWG_VERSION_2);
        assert_eq!(effective_awg_version(false, "9"), AWG_VERSION_2);
        // явные версии сохраняются
        assert_eq!(effective_awg_version(false, AWG_VERSION_1X), AWG_VERSION_1X);
        assert_eq!(effective_awg_version(false, AWG_VERSION_3), AWG_VERSION_3);
        assert_eq!(effective_awg_version(false, AWG_VERSION_31), AWG_VERSION_31);
    }

    #[test]
    fn known_and_order() {
        assert!(is_known_awg_version("3.1"));
        assert!(!is_known_awg_version("9"));
        assert!(is_awg3_family("3"));
        assert!(is_awg3_family("3.1"));
        assert!(!is_awg3_family("2"));
        assert!(awg_version_at_least("3", AWG_VERSION_2));
        assert!(!awg_version_at_least("1.5", AWG_VERSION_2));
        assert!(awg_version_at_least("", AWG_VERSION_2)); // "" → 2
    }
}

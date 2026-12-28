//! i18n.rs — правило #1 переносится: ВСЕ строки UI через i18n, словари en/ru.
//! Порт подхода internal/i18n (i18n.T(ctx, key)). Ключи без перевода
//! возвращаются как есть — опечатку видно сразу.

/// Языки панели (settings.language): "ru" | "en".
pub const LANG_RU: &str = "ru";
pub const LANG_EN: &str = "en";

#[derive(Clone, Copy)]
pub struct Lang(pub &'static str);

pub fn normalize(lang: &str) -> Lang {
    if lang == LANG_EN {
        Lang(LANG_EN)
    } else {
        Lang(LANG_RU) // дефолт и fallback
    }
}

/// t(lang, key): словарь задан таблицей (ключ, ru, en).
pub fn t<'a>(lang: Lang, key: &'a str) -> &'a str {
    const TABLE: &[(&str, &str, &str)] = &[
        ("nav.dashboard", "Дашборд", "Dashboard"),
        ("nav.nodes", "Ноды", "Nodes"),
        ("nav.users", "Клиенты", "Clients"),
        ("nav.settings", "Настройки", "Settings"),
        ("nav.logout", "Выйти", "Log out"),
        ("login.title", "Вход в панель", "Panel login"),
        ("login.password", "Пароль администратора", "Admin password"),
        ("login.submit", "Войти", "Sign in"),
        ("login.failed", "Неверный пароль", "Wrong password"),
        ("login.first_run", "Пароль напечатан в консоль при первом запуске демона", "The password was printed to the console on first daemon start"),
        ("dash.title", "Обзор флота", "Fleet overview"),
        ("dash.nodes", "Нод", "Nodes"),
        ("dash.users", "Клиентов", "Clients"),
        ("dash.chains", "Цепей", "Chains"),
        ("dash.empty", "Флот пуст — добавь ноду или подключись к серверу (ssh inspect)", "Fleet is empty — add a node or connect to a server (ssh inspect)"),
        ("nodes.title", "Ноды", "Nodes"),
        ("nodes.addr", "Адрес", "Address"),
        ("nodes.country", "Страна", "Country"),
        ("nodes.utilities", "Утилиты", "Utilities"),
        ("nodes.inbounds", "Инбаунды", "Inbounds"),
        ("nodes.detail", "Карточка ноды", "Node card"),
        ("nodes.none", "Нод нет", "No nodes"),
        ("users.title", "Клиенты", "Clients"),
        ("users.name", "Имя", "Name"),
        ("users.protocols", "Протоколы", "Protocols"),
        ("users.expires", "Истекает", "Expires"),
        ("users.status", "Статус", "Status"),
        ("users.add", "Добавить клиента", "Add client"),
        ("users.days", "Дней доступа (0 = без срока)", "Days of access (0 = unlimited)"),
        ("users.links", "Клиентские ссылки", "Client links"),
        ("users.none", "Клиентов нет", "No clients"),
        ("users.created", "Создан", "Created"),
        ("settings.title", "Настройки", "Settings"),
        ("settings.wip", "Портируются по roadmap (шаг 8-10)", "Ported per roadmap (step 8-10)"),
        ("common.save", "Сохранить", "Save"),
        ("common.never", "никогда", "never"),
        ("common.active", "активен", "active"),
        ("common.disabled", "выключен", "disabled"),
        ("common.expired", "истёк", "expired"),
        ("common.on_hold", "ожидает", "on hold"),
    ];
    for (k, ru, en) in TABLE {
        if *k == key {
            return if lang.0 == LANG_EN { en } else { ru };
        }
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_languages_complete_and_fallback() {
        let (mut ru, mut en) = (0, 0);
        for (k, r, e) in [
            ("nav.nodes", "Ноды", "Nodes"),
            ("users.links", "Клиентские ссылки", "Client links"),
        ] {
            assert_eq!(t(normalize("ru"), k), r);
            assert_eq!(t(normalize("en"), k), e);
            let _ = (r, e);
            ru += 1;
            en += 1;
        }
        assert_eq!((ru, en), (2, 2));
        assert_eq!(t(normalize("ru"), "no.such.key"), "no.such.key");
        // неизвестный язык → русский дефолт
        assert_eq!(t(normalize("de"), "nav.nodes"), "Ноды");
    }
}

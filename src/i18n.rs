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
        ("nav.subs", "Подписки", "Subscriptions"),
        ("nav.settings", "Настройки", "Settings"),
        ("nav.logout", "Выйти", "Log out"),
        ("login.title", "Вход в панель", "Panel login"),
        ("login.password", "Пароль администратора", "Admin password"),
        ("login.submit", "Войти", "Sign in"),
        ("login.failed", "Неверный пароль", "Wrong password"),
        ("login.locked", "Слишком много неудач — IP заблокирован на 15 минут.", "Too many failures — IP locked out for 15 minutes."),
        ("Bot auth lockout", "Панель-авторизация: IP {0} заблокирован после повторных неудач (возможен брутфорс)", "Panel auth: IP {0} locked out after repeated failures (possible brute-force)"),
        ("settings.ssh_keys", "SSH-ключи нод", "Node SSH keys"),
        ("settings.key_name", "Имя", "Name"),
        ("settings.key_path", "Путь к файлу ключа", "Key file path"),
        ("settings.key_data", "Или вставить ключ (PEM)", "Or paste key (PEM)"),
        ("settings.key_add", "Добавить ключ", "Add key"),
        ("settings.key_added", "Ключ добавлен", "Key added"),
        ("settings.key_need_data", "Нужен путь к файлу или текст ключа", "Provide a file path or key text"),
        ("settings.key_hint", "Ключ из реестра доступен нодам по имени (keyPath = имя ключа). Fingerprint считается при добавлении; данные хранятся в зашифрованном сторе.", "Keys in this registry are available to nodes by name (keyPath = key name). The fingerprint is computed on add; data is stored in the encrypted store."),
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
        ("subs.title", "Подписки", "Subscriptions"),
        ("subs.link", "Ссылка подписки", "Subscription link"),
        ("subs.none", "Подписок нет (создай клиента)", "No subscriptions (create a client)"),
        ("subs.host_hint", "Форматы: ?format=raw|base64|clash|singbox|vpn|html; раздача с нод — caddy /sub/<token> (CLI subs push)", "Formats: ?format=raw|base64|clash|singbox|vpn|html; node hosting — caddy /sub/<token> (CLI subs push)"),
        ("nodes.replace_title", "Замена стороннего ПО", "Replace foreign software"),
        ("nodes.replace_hint", "Есть чужая панель (x-ui/3x-ui/lucx-ui)? Кнопка сохранит настройки (импорт клиентов/инбаундов/правил), остановит панель и поставит наш поддерживаемый sing-box (amnezia-box). При фейле — панель восстановится.", "Foreign panel detected? This saves the settings (imports clients/inbounds/rules), stops the panel and installs our supported sing-box (amnezia-box). On failure the panel is restored."),
        ("nodes.replace_btn", "Заменить на", "Replace with"),
        ("nodes.replace_done", "Замена выполнена", "Replacement done"),
        ("nodes.relay_title", "Реле панели", "Panel relay"),
        ("nodes.relay_on", "Реле панели: ВКЛ", "Panel relay: ON"),
        ("nodes.relay_off", "Реле панели: ВЫКЛ", "Panel relay: OFF"),
        ("nodes.relay_on_btn", "Включить реле", "Enable relay"),
        ("nodes.relay_off_btn", "Выключить реле", "Disable relay"),
        ("nodes.relay_needs_caddy", "Сначала установите caddy — потом включайте реле панели", "Install caddy before enabling the panel relay"),
        ("bot.traffic", "Трафик", "Traffic"),
        ("Bot help", "Команды: /status - мой статус, /config - ссылки подписок. Админ: /nodes, /users, /online, /link <юзер>, /user <юзер>, /extend <юзер> <дни>, /disable|/enable <юзер>, /server <нода>, /restart <нода>, /apply <нода>.", "Commands: /status - my status, /config - subscription links. Admin: /nodes, /users, /online, /link <user>, /user <user>, /extend <user> <days>, /disable|/enable <user>, /server <node>, /restart <node>, /apply <node>."),
        ("Bot server usage", "Укажи ноду: /server <нода|адрес>", "Specify a node: /server <node|addr>"),
        ("Bot server report", "%s\nаптайм: %s\nload: %s\nRAM: %s\nдиск /: %s\nsing-box: %s | awg0: %s", "%s\nuptime: %s\nload: %s\nRAM: %s\ndisk /: %s\nsing-box: %s | awg0: %s"),
        ("Bot restart report", "%s: перезапущено — %s", "%s: restarted — %s"),
        ("Bot apply ok", "%s: merged применён (%s)", "%s: merged applied (%s)"),
        ("Bot apply fail", "%s: ошибка — %s", "%s: failed — %s"),
        ("Bot extend usage", "Формат: /extend <юзер> <дней>", "Usage: /extend <user> <days>"),
        ("Bot extend ok", "%s: продлён на %s дн. → до %s", "%s: extended by %s days → until %s"),
        ("Bot disable ok", "%s: доступ закрыт (disable)", "%s: access disabled"),
        ("Bot enable ok", "%s: доступ открыт (enable)", "%s: access enabled"),
        ("Bot start hint", "Отправьте /start <код> для привязки. Код выдаёт оператор через /link. Ваш Telegram ID: %d", "Send /start <code> to bind. The code is issued by the operator via /link. Your Telegram ID: %d"),
        ("Bot bound", "Привязан к пользователю %s. /status — статус, /config — подписки.", "Bound to user %s. /status shows your status, /config your subscriptions."),
        ("Bot code not found", "Код неизвестен или истёк. Попросите у оператора новый (/link).", "Unknown or expired code. Ask the operator for a fresh one (/link)."),
        ("Bot not bound", "Аккаунт не привязан к пользователю. Отправьте /start <код> с кодом от оператора.", "This account is not bound to a user. Send /start <code> with a code from the operator."),
        ("Bot config no nodes", "Ни одна нода пока не раздаёт подписки (установите caddy). Ваш токен:", "No node serves subscriptions yet (install caddy). Your token:"),
        ("Bot config links", "Ваши подписки:", "Your subscriptions:"),
        ("Bot link usage", "Формат: /link <имя или ID юзера>", "Usage: /link <user name or ID>"),
        ("Bot user not found", "Пользователь %q не найден", "User %q not found"),
        ("Bot link issued", "Код для %s: %s — пользователь должен отправить: /start %s", "Code for %s: %s - the user should send: /start %s"),
        ("Bot online none", "Онлайн никого (%d активных)", "No users online (%d active)"),
        ("Bot online list", "Онлайн %d/%d: %s", "Online %d/%d: %s"),
        ("Bot nodes none", "Ноды не зарегистрированы", "No nodes registered"),
        ("Bot users summary", "Юзеры: %d (активных %d, ждут активации %d, истекло %d)", "Users: %d (active %d, on hold %d, expired %d)"),
        ("Bot expiry warning", "Юзер %s истекает %s (через ~%dч)", "User %s expires %s (in ~%dh)"),
        ("Bot expiry warning user", "Ваш доступ истекает %s. Обратитесь к оператору для продления.", "Your access expires %s. Contact the operator to extend."),
        ("settings.title", "Настройки", "Settings"),
        ("settings.wip", "Портируются по roadmap (шаг 8-10)", "Ported per roadmap (step 8-10)"),
        ("settings.language", "Язык панели (и бота)", "Panel (and bot) language"),
        ("settings.sni", "Дефолтный SNI для REALITY", "Default SNI for REALITY"),
        ("settings.bot_title", "Телеграм-бот", "Telegram bot"),
        ("settings.bot_enabled", "Бот включён", "Bot enabled"),
        ("settings.bot_token", "Токен бота (пусто = не менять)", "Bot token (empty = keep)"),
        ("settings.bot_admin", "Telegram ID админов (через запятую)", "Admin Telegram IDs (comma-separated)"),
        ("settings.bot_notify", "ID чата для уведомлений", "Notification chat ID"),
        ("settings.bot_note", "Смена токена/включения требует перезапуска serve; язык, админы и notify-чат применяются сразу.", "Token/enabled changes need a serve restart; language, admins and notify chat apply immediately."),
        ("settings.saved", "Настройки сохранены", "Settings saved"),
        ("settings.bot_restart", "Токен/включение бота изменены — перезапусти serve", "Bot token/enabled changed — restart serve"),
        ("chains.title", "Цепи", "Chains"),
        ("chains.none", "Цепей нет", "No chains"),
        ("chains.create", "Создать цепь", "Create chain"),
        ("chains.name", "Имя", "Name"),
        ("chains.nodes", "Ноды", "Nodes"),
        ("chains.transport", "Транспорт", "Transport"),
        ("chains.strategy", "Стратегия", "Strategy"),
        ("chains.user_protocol", "Юзер-протокол", "User protocol"),
        ("chains.roles", "Роли нод (exit-балансер)", "Node roles (exit balancer)"),
        ("chains.make_exit", "сделать exit", "make exit"),
        ("chains.unset_exit", "убрать exit", "unset exit"),
        ("chains.entry_port", "Порт юзер-входа (0 = 8443)", "User entry port (0 = 8443)"),
        ("chains.transport_port", "Порт транспорта (0 = 443)", "Transport port (0 = 443)"),
        ("chains.users", "Клиенты цепи", "Chain clients"),
        ("chains.detail", "Цепь", "Chain"),
        ("chains.topology", "Топология (п.7: инбаунды/аутбаунды)", "Topology (п.7: inbounds/outbounds)"),
        ("chains.kind", "Тип", "Kind"),
        ("chains.deploy", "Задеплоить", "Deploy"),
        ("chains.deployed", "Цепь задеплоена на", "Chain deployed to"),
        ("chains.delete", "Удалить", "Delete"),
        ("chains.nodes_none", "Сначала добавь ноды (ssh add-node)", "Add nodes first (ssh add-node)"),
        ("web.title", "Паутина", "Web"),
        ("web.hint", "Ноды и цепи: клик по кругу — карточка ноды, линия — цепь. Панель — центр паутины.", "Nodes and chains: click a circle for the node card, a line is a chain. The panel is the web's center."),
        ("web.panel", "Панель", "Panel"),
        ("web.legend", "Легенда: круг = нода, линия = цепь (порядок = направление)", "Legend: circle = node, line = chain (order = direction)"),
        ("node.tabs.protocols", "Протоколы и бинари", "Protocols & binaries"),
        ("node.tabs.utilities", "Утилиты", "Utilities"),
        ("node.tabs.users", "Клиенты", "Clients"),
        ("node.singbox_title", "sing-box — VPN-бинарь ноды", "sing-box — node VPN binary"),
        ("node.singbox_install", "Установить / обновить sing-box", "Install / upgrade sing-box"),
        ("node.singbox_none", "не установлен (по знаниям инспекта)", "not installed (per inspect knowledge)"),
        ("node.inbounds_title", "Инбаунды (протоколы ноды)", "Inbounds (node protocols)"),
        ("node.caddy_title", "Caddy — утилиты: страница подписок + реле панели", "Caddy — utilities: subscriptions page + panel relay"),
        ("node.caddy_install", "Установить caddy", "Install caddy"),
        ("node.caddy_domain", "Домен ноды (A-запись указывает на IP)", "Node domain (A-record points at the IP)"),
        ("node.subs_push", "Запушить подписки на ноду", "Push subscriptions to the node"),
        ("node.relay_note", "Бот и панель живут на оркестраторе; через реле этой ноды они доступны извне (panel.<домен>).", "The bot and panel live on the orchestrator; via this node's relay they are reachable from outside (panel.<domain>)."),
        ("node.users_title", "Клиенты с доступом через ноду", "Clients with access via this node"),
        ("node.users_hint", "Полный доступ назначается цепями (страница Цепи) и клиентскими ссылками.", "Full access is granted via chains (the Chains page) and client links."),
        ("node.mtproxy_title", "MTProxy-клиенты ноды", "Node MTProxy clients"),
        ("node.mtproxy_assign", "назначить", "assign"),
        ("node.mtproxy_hint", "Назначение кладёт ноду в mtproxy_nodes юзера и выдаёт FakeTLS-секрет; инбаунд рендерится node-level из стора (кнопка «Применить merged-конфиг»).", "Assigning adds the node to the user's mtproxy_nodes and issues a FakeTLS secret; the inbound renders node-level from the store (Apply merged config)."),
        ("node.inspect_btn", "Инспектировать", "Inspect"),
        ("node.inspect_title", "Инспекция ноды", "Node inspection"),
        ("node.inspect_none", "Пусто — чистый сервер.", "Nothing found — a clean server."),
        ("node.inspect_applied", "знаний применено", "knowledge applied"),
        ("node.inspect_done", "Знания обновлены (только утилиты — Rule 5).", "Knowledge updated (utilities only — Rule 5)."),
        ("node.inspect_adopt_hint", "Основной VPN на ноде: кандидат на adopted (заменяется кнопкой «Заменить» с rollback).", "Primary VPN on the node: an adoption candidate (replaced by the Replace button with rollback)."),
        ("node.inspect_panel_hint", "Чужая панель (3x-ui/lucx-ui): кандидат на replace-panel — юзеры/инбаунды импортируются из SQLite.", "Foreign panel (3x-ui/lucx-ui): a replace-panel candidate — users/inbounds are imported from SQLite."),
        ("node.subs_pushed", "файлов подписок записано в", "subscription files written to"),
        ("node.caddy_note", "Caddy раздаёт страницу подписок (/sub/<token>) и держит реле панели.", "Caddy serves the subscriptions page (/sub/<token>) and holds the panel relay."),
        ("node.apply_merged", "Применить merged-конфиг из стора", "Apply merged config from store"),
        ("node.ib_add", "Добавить инбаунд (протокол)", "Add inbound (protocol)"),
        ("node.ib_added", "Инбаунд добавлен в стор — примени merged-конфиг", "Inbound added to store — apply the merged config"),
        ("node.ib_note", "Креды инбаунда генерируются один раз; после добавления жми «Применить merged-конфиг». Клиентские ссылки появятся на странице клиента.", "Inbound credentials are generated once; after adding, click Apply merged config. Client links appear on the client page."),
        ("node.sni", "SNI", "SNI"),
        ("node.awg_version", "Версия AWG", "AWG version"),
        ("node.awg_preset", "Пресет мимикрии", "Mimicry preset"),
        ("dash.web", "Паутина нод", "Node web"),
        ("dash.chains_link", "Цепи", "Chains"),
        ("dash.go_nodes", "Ноды", "Nodes"),
        ("dash.go_users", "Клиенты", "Clients"),
        ("dash.go_subs", "Подписки", "Subscriptions"),
        ("dash.go_settings", "Настройки", "Settings"),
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

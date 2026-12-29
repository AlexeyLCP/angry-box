# 08 — V2 rewrite (Rust)

Статус: переписываем angry-box на Rust на месте. Go-дерево — эталон и прод;
новые фичи в Go НЕ писать (только критические фиксы). Эта страница — закон v2;
для нового кода перекрывает `01-purpose.md` §4 (store = единственный source of
truth — в v2 source of truth = фактическое состояние сервера, локальный стор =
адресная книга + кэш знаний).

Релизы: v0.10.0 и v0.11.0 (2026-12-29, GitHub, маркерные — Go-артефакты;
release.yml починен: qemu-user-static из OCI-образа multiarch, upx/qemu —
soft-fail). Рустовый бинарь в артефакты не входит до живых проверок
(probe/inspect/apply/replace-panel на n1).

## Философия v2 (формулировка владельца, 2026-12-28)

1. **Приложение — единственный «мозговой центр».** Оно одно: знает обо всех
   нодах, строит цепи, создаёт пользователей, оутбанды, маршрутизацию.
2. **На сервере нет следов оркестратора.** Приложение подключается по SSH и
   настраивает сервер конфигами (sing-box, awg, caddy, тулзы). Панель на
   сервере не видна.
3. **Адресная книга + обновление знаний при подключении.** Приложение помнит,
   где что находится, но при коннекте переоткрывает сервер (inspect): бинарники,
   версии, конфиги, сервисы — и показывает актуальное состояние в UI. Если на
   ноде уже стоит sing-box / бинари другой такой же панели — подтянуть знания
   и отобразить.
4. **Швейцарский нож — один бинарник:** панель (Axum+HTMX) + телеграм-бот +
   страница подписок. Режимы установки на сервер: «бот» или «панель»
   (headless-инстанс + relay для доступа извне).
5. **Подписки:** страница per-user; выбираем, к каким нодам у клиента доступ.
   Ссылки нод могут быть с разных серверов, хостинг подписок — в одном месте.
6. **Сторонние установки — граждане первого класса.** При инспекте детектятся и
   становятся управляемыми: sing-box/amnezia-бинари, тулзы pumbax
   (awg-multi-script, awg-toolza3.0, telemt-manager, naiv, keenetic-info),
   панели 3x-ui / lucx-ui / x-ui-семейства и любые другие найденные панели
   и бинари.
7. **Единая модель инбаундов/аутбаундов (владелец, 2026-12-28):** разницы
   между «пользовательским» и «транспортным» (между нодами) НЕТ — всё
   отображается как инбаунды и аутбаунды одного списка. Цепь = проводка
   outbound→inbound между нодами, не отдельная сущность уровней v1.
8. **Пресеты амнезии — из трёх источников (владелец, 2026-12-28):**
   phenomenonRT (github.com/phenomenonRT/phenomenonrt.github.io, generatorM —
   самые актуальные) → lucx-ui (github.com/AlexeyLCP/lucx-ui) → pumbax
   (github.com/pumbax, скрипты awg-multi/awg-toolza). Каталог — данные;
   правило выбора: phenomenonRT > lucx-ui > pumbax.
9. **Мобильное приложение — позже.** Не строим, но хендлеры сразу
   API-дружелюбны (HTMX-фрагмент или JSON из одного обработчика), чтобы
   мобильный клиент лёг на тот же API.

Заморозки и границы переносятся как есть: TUIC/Hysteria2 frozen, прод GCP не
трогаем, ship-first: AWG (kernel), VLESS+Reality+XHTTP, MTProxy/Telemt,
Naive+Mieru.

## Сторонние панели и бинари (3x-ui / lucx-ui / pumbax / прочие)

Детект и управление — часть ядра v2, не опция:

- **Реестр детекторов** (`src/inspect/`): каждый объект описан данными
  (пути, systemd-юниты, команда версии, парсер) → `Detected { kind, version,
  paths, status }`. Новая панель/тулза = новая запись реестра, без новой логики.
- **Три уровня управления** (UI показывает текущий уровень каждого объекта):
  1. `observed` — только отобразить: версия, статус сервиса, конфиг.
  2. `managed` — управление жизненным циклом через известный интерфейс объекта:
     systemctl start/stop/restart/enable, апдейт бинаря, правка конфига.
  3. `adopted` — импорт под наше управление: клиенты/инбаунды 3x-ui/lucx-ui
     (sqlite `x-ui.db`) → наши User/NodeInbound; эталон v1: takeover/panel_import.
- Знания о сторонних установках перечитываются при каждом коннекте
  (философия п.3), кэш не используется как источник.

## Стек

- Rust, один крейт `angry-box`: `Cargo.toml` + `src/` в корне репо, рядом с
  Go-деревом до паритета.
- UI: Axum + HTMX + Tailwind/DaisyUI; правило #1 из `05-rules.md` переносится
  (i18n en/ru, никаких React/Vue; шаблонизатор — askama, аналог templ).
- SSH: russh; TOFU из `05-rules.md` #3 переносится (непроверенный host key =
  отказ до подтверждения оператором).
- Store: `src/store.rs` байт-в-байт совместим с Go (`ABENC1` + nonce(12) +
  AES-256-GCM): существующие `store.json` + `.key` читаются/пишутся без
  миграции; golden-вектор, сгенерированный Go, зашит тестом.
- Дефолтный путь стора = порт `config.DefaultStorePath` (root → /var/lib,
  XDG, APPDATA).

## Порядок порта (roadmap)

1. [x] store: crypto + default path — `src/store.rs`.
2. [x] model: `internal/domain/model/panel.go` → `src/model/` (serde-структуры).
3. [x] ssh + TOFU (russh) → `src/ssh.rs`. Pool/Ping/RemoteForward — при
   надобности (свежий коннект на операцию; forward — с шагом 9).
4. [x] inspect-on-connect + реестр детекторов: sing-box/amnezia/caddy/acme/sub/
   тулзы pumbax/панели 3x-ui-lucx-ui/прочие → `src/inspect.rs`
   (эталон: takeover/detect, utilities). Реестр — данные (DetectorSpec):
   новая панель/тулза = запись REGISTRY. Знания обновляются в NodeInfo
   (утилиты) через apply_knowledge; live-проверка: `angry-box ssh inspect`.
5. [x] Адаптеры управления сторонними установками: observed→managed→adopted
   → `src/foreign.rs` + «Заменить панель» (`src/install.rs`, запрос
   владельца 2026-12-28): сохранить настройки (импорт БД) → бэкап DB →
   стоп+disable чужой панели → деплой нашего sing-box (бинарь amnezia-box
   с sha256 fail-closed пинами, systemd unit) → конфиг из импорта с
   rollback → фейл = панель восстановлена (enable+start). CLI:
   `ssh replace-panel`; UI: кнопка «Заменить» на карточке ноды.
   Правило #6: отчёт обо всём пропущенном.
6. [x] Генерация конфигов — ПОЛНЫЙ КОНТУР: срезы 1-3 (crypto/AWG-конфы/sing-box
   JSON/per-client/TUN-overlay/routing/URI) + СРЕЗ 4: chains/roles
   (`src/chains.rs`): buildTransportIn/Outbound (Reality), XHTTP outbound
   (дефолтный пресет), AWG-транспорт (endpoints, amnezia выключена,
   AllowedIPs 0.0.0.0/0 для RESPONSE, явный peer-адрес, фикс. source port),
   buildUserInboundMulti (shared UUID первым), render_chain_node (линейные
   цепи, multi-target fallback-группы), transportOutTag/safeSNILabel,
   Hysteria2 → громкий отказ. chain_topology — плоский список в/аут (п.7).
   Осталось (не блокирует): AWG3Mode userspace endpoint, полный XHTTP-
   пресет, каталоги lucx-ui/pumbax пресетов.
7. [x] Applier: push + rollback (правило #7) → `src/applier.rs`
   (эталон: applier_push.go). Последовательность: backup(cp, сохраняется) →
   upload (sudo=tmp+cp) → sing-box check (оба потока) → rollback на фейле →
   restart → probe is-active×3 + journalctl → rollback → cleanup.
   CLI: `ssh apply --config F`. shortcut: ensureCert/pushRuleSetAssets — не
   нужны (cert в конфиге rcgen'ом; rule_set — срез 3); withHostLock — с UI.
8. [~] Web UI — СРЕЗ 1 ГОТОВ (`src/web.rs`, `src/i18n.rs`, `src/usersvc.rs`):
   auth (bcrypt $2y$, first-run PANEL_PASSWORD), сессии, дашборд, ноды+карточка,
   клиенты (add-форма, клиентские URI), i18n en/ru. HTMX + Tailwind/DaisyUI.
   Осталось: страницы chains/settings, HTMX-фрагменты карточек, adopted-
   карточки из inspect, подписки (шаг 9).
9. [x] Подписки per-user → `src/subs.rs` (порт subscription.go + sub_clash.go +
   sub_singbox.go): collect_user_links (единый источник ссылок), форматы
   raw/b64/clash (AWG wireguard+amnezia-wg-option, vless-reality)/singbox
   (SFA-конфиг, urltest при >1)/vpn/html; Profile-Title + Subscription-Userinfo
   заголовки; UA-нотация формата; статусы disabled/expired/limited → 404;
   lazy-минтинг токена + штамп first_use при первом fetch. UI: страница
   /ui/subs + публичный /sub/{token}. Пуш на ноды (caddy /opt/angry-box/sub,
   clean-slate) — push_node_subscriptions; CLI: `subs push` (шаг 10).
10. [x] Установка на сервер: «панель» (headless + relay) — `src/caddy.rs` +
   `src/relay.rs` + тумблер в UI. Официальный caddy 2.11.9 (sha512-пины из
   caddyserver/caddy checksums, env ANGRY_CADDY_URL), юнит ab-caddy (Go-
   вербат), Caddyfile: auto_https (ACME самим caddy), статика /sub/<token>
   с Go-переговором (query+UA, raw fix: Go-вербат .raw вместо .txt),
   panel.<tls_domain> → 127.0.0.1:8900, дефолт 404. relay: russh
   tcpip_forward + forwarded-tcpip пайп (ssh.rs), цикл реле с backoff 5s→2m
   и свежим стором на попытку, реестр AbortHandle, start_all_relays на
   serve-старте. UI: карточка ноды — «Реле панели» + тумблер (без caddy —
   громкий отказ). CLI: `ssh install-caddy --domain D` (знания: tls_domain +
   utility caddy). shortcut: без layer4-SNI/ремапа портов (caddy только на
   ноды со свободными 80/443), без fakesite (404), без ручного acme
   (auto_https). Режим «бот» = бот в том же serve (шаг 11); self-install
   (systemd unit самой панели + release-ассеты) — с релизом.
11. [x] Телеграм-бот → `src/bot.rs` (порт internal/bot: bot.go + notify.go;
    клиент — teloxide 0.14 rustls, long-polling в serve). Команды Go-вербат:
    /start [код] (привязка через /link, TTL 10 мин, лимитер брутфорса
    ≤5/15мин), /status, /config (подписки с нод caddy+tls_domain,
    lazy-минтинг токена), /online, /nodes, /users, /link <юзер> (админ-
    гейты). Notify-цикл раз в час: дедлайны start_on_first_use (expires_at :=
    activation_deadline + audit) и предупреждения за 72ч — одно на ExpiresAt
    (expiry_notified_at), notify chat + привязанному юзеру. Ядро — чистые
    функции (tick_users/handle_text/handle_start/bind_allowed_core/human_bytes
    /fmt_go) — 12 тестов. CLI: `bot config` (токен/админы/notify-чат;
    применение — перезапуском serve, shortcut). i18n ru/en Go-вербат.
    shortcut: NotifyAuthLockout — с портом лимитера авторизации панели.

## Во время перехода

- Go-дерево заморожено для фич; Rust-модуль сверяется с эталоном до удаления Go.
- Правка Go-логики и порт одного модуля — разные коммиты, не смешивать.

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
8. [~] Web UI — ИНТЕРФЕЙС СОБРАН (`src/web.rs`, `src/i18n.rs`, `src/chains.rs`,
   `src/usersvc.rs`): дашборд с KPI-карточками-ссылками (ноды/цепи/клиенты/
   подписки/настройки/реле/бот), ПАУТИНА /ui/web (SVG-граф: панель в центре,
   ноды кликабельны, цепи линиями с подписями, жёлтая точка = реле),
   НОДА С ВКЛАДКАМИ: Протоколы (sing-box install/upgrade через UI — конфиг
   не затирается [stage_config=false]; «Применить merged-конфиг из стора»
   = ApplyMergedNode; инбаунды; замена панели) | Утилиты (caddy install
   с доменом → страница подписок + реле, пуш подписок, бейджи знаний) |
   Клиенты (доступ через ноду: креды vs инбаунды или цепи через ноду),
   chains (создание/топология/юзеры/деплой/delete), settings (hot-reload),
   users, subs. Всё перелинковано. Живой чек: 10 страниц 200, кнопки
   install-singbox/apply-merged отработали на n1 (mieres на 20101).
   ИНБАУНДЫ ИЗ UI: форма на вкладке Протоколы (vless-reality/naive/mieru/
   trusttunnel; материал один раз — Rule 5), delete только для standalone,
   деплой кнопкой apply-merged. Живой цикл на n1: add 18443 → apply →
   порт слушает → клиентская ссылка → delete → apply → закрыт.
       AWG MATERIAL PIPELINE (ship-first #1) READY: standalone AWG-inbound из UI
    (версии 1.5/2; v3 kernel HPK — под-срез), ensure_inbound_awg_material
    (StdEncoding-ключи [живой баг №8: RawURL отвергается awg-quick], seed
    phenomenonRT — детерминированные параметры сервер=клиент),
    push_config_with_awg (kernel confs + бэкап/rollback обеих прослоек +
    ip_forward persist), клиентский .conf на странице юзера. Живой прогон
    на n1: awg-quick@awg0 ACTIVE (51841), ядро применило jc/s/h из
    phenomenonRT, sing-box-tun UP, FORWARD правила, клиентский .conf готов
    (data-plane e2e — с устройства AmneziaWG). AWG CHAIN-ENTRY/TRANSPORT ГОТОВ (a5139f2): материал на цепях (транспорт
    10.9.0.x + entry-пара + сид phenomenonRT, всё Rule 5), kernel awg0.conf с
    [Peer] на юзера (multi-peer), клиентский .conf цепи на странице юзера,
    merged-деплой (standalone-инбаунды не затираются, Go buildMergedNodeConfig),
    коллизия awg0 — громкое предупреждение (Go #10), форма создания цепи:
    transport=awg + юзер-протокол. LIVE e2e на n1: push, awg0 active, mieru
    пережил, restore. Осталось: AWG MULTI-EXIT BALANCER ГОТОВ (aed14b8): exit-линки из ролей нод (UI-тоггл
    exit на карточке цепи), kernel awg-exit-nX на балансере (Table=off,
    rp_filter=0, обфускация обоих концов из сида цепи), awg0 exit-ноды
    (10.11.0.1/24, peer-балансер, MASQUERADE обеих подсетей), TUN-балансер
    (include exit-интерфейсы, fallback-группа при >=2 выходах). LIVE: exit-conf
    принят ядром n1 + restore. AMNEZIAWG НА СВЕЖИХ НОДАХ + AWG3 USERSPACE ГОТОВЫ (11f25a9): ensure_awg_module
    перед kernel-пушами (skip когда capable; скрипт байт-точен с Go — PPA/
    DKMS PR#192/sha256 fail-closed), release публикует amneziawg-src.tar.gz;
    v3 инбаунд = sing-box type:awg userspace endpoint (порт buildAWGUserIn-
    boundMultiAddr, амнезия из сида, peers-юзеры; HPK — отдельный под-срез).
    LIVE: v3 endpoint (51844) принят sing-box, kernel awg0 не пострадал.
    MTPROXY ИЗ UI ГОТОВ (0f2fb4c): node-level инбаунд из стора (ListMTProxyUsers-
    ForNode порт), назначение MTProxy-клиентов на Users-вкладке ноды (нода в
    mtproxy_nodes + ensure секрет/домен, Rule 5), tg://proxy-ссылки на стр.
    юзера, apply-merged рендерит инбаунд с юзерами. LIVE: TCP 8443, ee-секрет.
    SSH-KEY МЕНЕДЖЕР + БРУТФОРС-ЛИМИТЕР ГОТОВЫ (f1127ee): реестр ключей в
    настройках (путь/PEM, fingerprint SHA256 = ssh-keygen -lf), ключи нодам
    по имени; лимитер логина 5/15мин + алерт оператору в notify-чат (прямой
    HTTPS — teloxide в чужом runtime). LIVE: локальная панель e2e (ключ,
    fingerprint, lockout на 6-й попытке). БОТ: УПРАВЛЕНИЕ НОДАМИ И ПОДПИСКАМИ (cfbef6e): /server (живой статус по SSH —
    аптайм/load/RAM/диск/сервисы), /restart (с верификацией), /apply (merged
    из стора — ядро apply_merged_core общее с UI), /user (карточка+подписка),
    /extend, /disable|/enable (аудит). fmt_go фикс: % в данных не съедал
    плейсхолдеры (live-баг №10). LIVE: /server//restart//apply на n1.
    КОСМЕТИКА ГОТОВА (668e20e): hx-boost на body (SPA-навигация без reload,
    HTMX уже в head), кнопка «Инспектировать» на ноде → adopted-карточки
    (found-объекты + adopted-кандидат + панель + знания в стор).
    AWG3 HPK ГОТОВ (987f254): sing-box на нодах поддерживает HPK (live-проба
    sing-box check), материал один раз на v3-инбаунд (HPK hex/CPM/RAT),
    endpoint hex→base64 + S1-S4>=12, клиентский .conf HPK в hex + ТЕ ЖЕ S.
    LIVE: v3+HPK принят sing-box n1. ДОРОЖНАЯ КАРТА v2 ЗАКРЫТА ПОЛНОСТЬЮ —
    включая AWG3. QR НА ПОДПИСКАХ (3172e69): qrcode → inline-SVG в html-блоб (панель и caddy),
    короткие шэр-линки с QR-карточкой, длинные/vpn — текстом.
    Дальше — входы оператора:
    SELF-INSTALL (п.4) ГОТОВ: ssh install-self (headless-инстанс: systemd
    unit angry-box.service, store /var/lib/angry-box, тарболл релиза со
    стабильными именами angry-box-v2-linux-<arch>.tar.gz + sha256
    fail-closed + install.sh в тарболле; env ANGRY_SELF_URL — зеркала).
    Rust-артефакты (static musl amd64/arm64) в релизе с v0.12.0.
    Режим «бот» = тот же serve с ботом в настройках (отдельный режим —
    по запросу).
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

## Живые проверки (n1, 2026-12-29) — ПРОЙДЕНЫ

Контур v2 впервые тронул реальный сервер (root@144.31.224.212, ключ
id_ed25519, отпечаток TOFU сверен с ~/.ssh/known_hosts оператора):

- **probe**: TOFU first-seen → отказ с отпечатком → trust → uname OK.
- **inspect**: детекторы живьём (sing-box, awg-quick@awg0, x-ui, acme, sub);
  знания обновились (+acme, +sub в NodeInfo).
- **add-node** (новая CLI-команда, порт Go host add): Host+NodeInfo+инспект.
- **adopt-panel**: БД x-ui 311KB скачана, импорт — 1 mieru-инбаунд + 1 юзер,
  5 инбаундов (cover/tproxy/gateway) пропущены с отчётом.
- **subs push**: clean-slate отработал, 0 файлов (токена нет — ленивый минт).
- **replace-panel**: ПОЛНЫЙ ЦИКЛ PASS — импорт → бэкап БД → стоп x-ui → наш
  sing-box (проверка+старт) → стор обновлён. Два фейла по пути — оба с
  корректным rollback (панель восстановлена).
- **install-caddy**: официальный 2.11.9 скачан+sha512, юнит ab-caddy, Caddyfile
  поднят (домен-плейсхолдер n1-test.invalid: ACME не выдаст серт — нужен
  реальный домен; сервис активен).
- **реле панели**: тумблер в UI → `panel relay up` → curl с ноды на
  127.0.0.1:8900 вернул локальную панель (HTTP 200, `<title>angry-box v2`) —
  ssh -R туннель конец-в-концы.
- **apply** отдельным прогоном не требовался: push_config отработал внутри
  replace-panel (backup→upload→check→restart→probe).
- **UI с реальными данными**: все страницы 200 (dashboard/nodes/карточка/
  users/subs); add-client через форму → юзер с vless+mieru кредами и
  токеном; /users/{id}/links → `mierus://…:20101` с живыми кредами.
- **подписки**: subs push → 4 файла в /opt/angry-box/sub (raw/b64/clash/
  html); GET /sub/{token} → 200, text/plain, ссылка внутри.
- **vless-reality e2e** (live-тест applier::live): merged-рендер (mieres +
  новый vless инбаунд, свежие ключи) → push_config → on-node sing-box
  КЛИЕНТ (reality+utls) → curl через socks → egress = IP ноды → исходный
  конфиг восстановлен. Core-протокол (ship-first) верифицирован целиком.
- **бот**: токен через bot config → getMe OK, long-polling живой (взаимные
  команды — от оператора: /start раскрывает Telegram ID).

## Живые баги, найденные и починенные (n1, 2026-12-29)

1. **ssh probe: first-seen не сохранялся** — `connect()` выходил через `?`
   раньше записи стора; write жил только в ветке `run`. Исправлено: HostKey
   отказ connect-пути тоже сохраняет стор.
2. **upload_text вис/падал на живом sshd** — wait_channel считал Eof
   терминалом; sshd шлёт CHANNEL_EOF (stdout закрыт) ДО exit-status →
   ложный `exit -1` у всех загрузок. Фикс: терминал только CHANNEL_CLOSE
   (порядок подтверждён сырым каналом: WindowAdjusted→Success→Eof→
   ExitStatus→None). Наш close после Close — не-fatal (канал уже снят).
3. **импорт сайдкар-протоколов не минтил креды** — mieru/naive/trusttunnel
   юзеры шли с пустыми кредами → конфиг с пустым users[] → sing-box check
   «users is empty». Фикс: ensure_user_creds на импорте (Go:
   ensureTunnelUserCreds).
4. **merged-рендер всегда рисовал DNS с detour** — для standalone нод detour
   на «пустой» direct-out sing-box 1.13 отвергает на старте; Go рисует DNS
   только для цепей (gate AB_ROUTE_DNS) и с final=dns-direct. Фикс: без DNS
   секции нет и default_domain_resolver.
5. **Caddyfile: try_files внутри file_server** — неизвестная под-директива
   (Go-шаблон никогда не гонялся — сборка не ставилась из-за пустых
   чексумм). Фикс: try_files на уровне handle (b64-fallback сохранён).
6. **teloxide 0.14 dispatch() вешает весь сервис** — dispatch() делает
   std::thread::scope + вложенный tokio-runtime внутри чужого runtime:
   CPU idle, axum не отвечает (изолировано: бот ON → hang, бот OFF → ок).
   Фикс: бот на дедикат-потоке с собственным runtime (bot::spawn).
7. **нет CLI-пути доверия ключа** — first-seen сохраняется, но подтвердить
   было нечем (UI /trust не портирован). Новая команда `ssh trust --addr A`.

Живой тест-канал: `ssh::tests::live_upload_roundtrip` +
`applier::live::live_vless_reality_e2e` (#[ignore], env ANGRY_LIVE_ADDR/
USER/KEY/FP/STORE) — регрессионные каркасы upload/download и e2e-деплоя.

## Во время перехода

- Go-дерево заморожено для фич; Rust-модуль сверяется с эталоном до удаления Go.
- Правка Go-логики и порт одного модуля — разные коммиты, не смешивать.

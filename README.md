<p align="center">
  <img src="docs/images/banner.png" alt="DUORAY" width="100%">
</p>

<p align="center">
  <a href="https://github.com/m-a-prod/DUORAY/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/m-a-prod/DUORAY?style=flat-square&color=f4c2d7&labelColor=141118"></a>
  <a href="https://github.com/m-a-prod/DUORAY/actions/workflows/release.yml"><img alt="Build" src="https://img.shields.io/github/actions/workflow/status/m-a-prod/DUORAY/release.yml?style=flat-square&labelColor=141118"></a>
  <a href="LICENSE"><img alt="License: GPL-3.0" src="https://img.shields.io/badge/license-GPL--3.0-c97fa3?style=flat-square&labelColor=141118"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-fdebf3?style=flat-square&labelColor=141118">
  <a href="https://duoray.pro"><img alt="Downloads" src="https://img.shields.io/endpoint?url=https%3A%2F%2Fduoray.pro%2Fv1%2Fbadge%2Fdownloads.json&cacheSeconds=3600&style=flat-square"></a>
  <a href="https://duoray.pro"><img alt="Active installs" src="https://img.shields.io/endpoint?url=https%3A%2F%2Fduoray.pro%2Fv1%2Fbadge%2Finstalls.json&cacheSeconds=3600&style=flat-square"></a>
</p>

**DUORAY** — клиент [Xray-core](https://github.com/XTLS/Xray-core) для Windows,
macOS и Linux, сделанный с упором на защиту от утечек DNS.

<p align="center">
  <img src="docs/images/screenshot.png" alt="Окно DUORAY" width="820">
</p>

## Возможности

**Подписки**
- Полные JSON-конфиги Xray передаются в ядро без упрощений: балансировщики,
  `burstObservatory`, мосты, маршрутизация и DNS панели сохраняются.
  Ссылки `vless://`, `vmess://`, `trojan://`, `ss://` поддерживаются как запасной формат.
- Метаданные панели: название, трафик и срок (`subscription-userinfo`), объявление,
  интервал автообновления, страница подписки и поддержки, описание серверов,
  переезд подписки (`new-url`, `new-domain`) и резервный адрес (`fallback-url`).
- Заголовки запроса: `User-Agent: Duoray/<версия>` и `x-hwid` для панелей с лимитом
  устройств; режим совместимости с Happ.

**Подключение**
- Собственный TUN ([DUOTUN](https://github.com/m-a-prod/DUOTUN)): весь трафик и DNS
  идут через сервер, DNS-запросы в обход туннеля блокируются
  (pf, nftables, брандмауэр Windows). IPv6 не уходит мимо туннеля.
- Режим системного прокси без TUN: HTTP и SOCKS5 на одном локальном порту.
- Подключение примерно за секунду; права администратора нужны один раз, при
  установке системного помощника.
- Автоматическое восстановление сети при закрытии или сбое приложения.

**Маршрутизация**
- Простой режим: российские сайты, белые списки мобильных операторов, локальная
  сеть и игровые сервисы (Steam и CS2, FACEIT, Riot, Battle.net, Epic, EA, Ubisoft)
  напрямую.
- В продвинутом режиме для каждого профиля можно задать правила по доменам,
  IP, геобазам, портам и протоколам. Срабатывает первое подходящее правило.
- Правила можно искать, фильтровать по действию и менять их порядок
  перетаскиванием. Внизу списка выбирается маршрут для остального трафика.
- Раздельное туннелирование по приложениям: выбранные программы в обход VPN или
  только они через VPN.
- Пользовательские правила применяются поверх правил подписки, не нарушая их.

**Диагностика и обслуживание**
- Пинг через сам сервер (HTTP GET/HEAD), TCP и ICMP, сортировка по задержке,
  контроль задержки активного подключения.
- Обновления подписываются Ed25519 и устанавливаются по подтверждению пользователя.
- Отчёты об ошибках — только с согласия пользователя, без адресов серверов и ключей.

## Платформы

| Система | Архитектуры | Пакет | Обновление |
|---|---|---|---|
| Windows 10, 11 | x64, x86 | установщик `.exe` | автоматически |
| macOS 13+ | Apple Silicon, Intel | `.dmg` | автоматически |
| Linux (glibc 2.28+) | x86_64, aarch64 | AppImage | автоматически |
| Debian, Ubuntu, Mint | amd64, arm64 | `.deb` | через менеджер пакетов |
| Fedora, openSUSE, RHEL | x86_64, aarch64 | `.rpm` | через менеджер пакетов |
| Arch, CachyOS, Manjaro | x86_64, aarch64 | репозиторий pacman | через менеджер пакетов |

## Установка

Сборки для всех платформ публикуются в
[Releases](https://github.com/m-a-prod/DUORAY/releases/latest).

- **Windows:** запустите установщик. Он установит приложение, Xray-core, драйвер
  Wintun и системный помощник.
- **macOS:** для встроенного Xray нужна macOS 13 или новее. Перенесите
  DUORAY в «Программы». При первом запуске откройте
  приложение через контекстное меню → «Открыть».
- **Linux:** AppImage работает без установки; пакеты ставятся штатно:

```sh
sudo apt install ./duoray_<версия>-1_amd64.deb        # Debian, Ubuntu
sudo dnf install ./duoray-<версия>-1.x86_64.rpm       # Fedora, RHEL
```

**Arch Linux и производные** — подписанный репозиторий:

```sh
curl -fsSL https://duoray.dualizm.space/arch/duoray.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key 13F077054DB026DC11D58144254C5F497BDAC7B9
printf '\n[duoray]\nServer = https://duoray.dualizm.space/arch/$arch\n' | sudo tee -a /etc/pacman.conf
sudo pacman -Sy duoray
```

### Виджеты на macOS

На macOS 14 и новее перенесите DUORAY в «Программы» и запустите его.
Нажмите правой кнопкой на рабочем столе, выберите «Изменить виджеты»
и найдите DUORAY. Виджеты также доступны в Центре уведомлений.

- **Кнопка** подключает выбранный сервер или отключает VPN.
- **Подключение** показывает страну выхода, сервер, пинг и трафик.
- **Подробно** добавляет длительность сеанса. В большом размере отдельно
  видны объёмы полученных и отправленных данных.
- **Избранное** показывает первые три или шесть серверов со звёздочкой.
  Нажатие на строку подключает этот сервер, в том числе при уже работающем VPN.

Карточки работают, пока DUORAY запущен, даже если его окно закрыто в меню.
При блокировке PIN названия скрываются, а для переключения нужно открыть
приложение. Цвета берутся из текущей темы DUORAY.

Частоту обновления показателей системных виджетов выбирает WidgetKit.
Для ежесекундного обновления скорости откройте меню значка DUORAY в строке
меню и выберите **«Виджеты на рабочем столе»**. Эти карточки открывает
само приложение через AppKit. Чтобы убрать карточку, снимите отметку в меню.
Положение карточек сохраняется между запусками.

### Тест скорости через свой сервер iPerf3

1. На машине, до которой хотите измерить скорость, запустите
   [iPerf3](https://software.es.net/iperf/invoking.html) командой `iperf3 -s`.
   По умолчанию используется TCP-порт 5201. Для другого порта подойдёт, например,
   `iperf3 -s -p 5208`.
2. В DUORAY выберите VPN-сервер. Откройте **Настройки → Тест скорости**,
   выберите **iPerf3** и укажите домен или IP, порт и время одного замера.
   Адрес должен быть доступен с выбранного VPN-сервера. Клиент iPerf3 встроен.
3. Нажмите **Проверить скорость**. DUORAY измерит загрузку и отдачу по очереди,
   по одному TCP-потоку в каждом направлении. Результаты в Мбит/с появятся в
   списке серверов. При выборе 10 секунд оба замера займут около 20 секунд.

В меню подписки **Проверить скорость всех** запустит тот же тест для каждого
сервера по очереди. Учитывайте расход трафика. Для проверки файла по HTTP
или HTTPS по-прежнему доступен вариант **Файл по URL**.

### Выбор стека TUN

Откройте **«Настройки → Подключение → Стек TUN»**. Схема под списком сразу
покажет, кто обрабатывает TCP и UDP по пути из TUN к Xray. Выбор сохраняется
и применяется при следующем подключении. Чтобы сменить стек при работающем
VPN, переподключитесь. В режиме системного прокси список скрыт.

| Стек | Обработка трафика |
|---|---|
| System | TCP обрабатывает операционная система, UDP — DUOTUN. Выбран по умолчанию. |
| gVisor | TCP и входящие UDP-пакеты обрабатывает gVisor внутри DUOTUN. |
| Mixed | TCP обрабатывает система, входящие UDP-пакеты — gVisor. |

gVisor и Mixed доступны на Windows (x64 и x86), macOS и Linux (arm64 и x86_64).
Если в Windows остался старый помощник, при первом подключении с gVisor или
Mixed DUORAY предложит переустановить его. Подтвердите запрос Windows.
После обновления до 0.5.4 на macOS и Linux DUORAY предложит обновить
системный помощник, если осталась предыдущая версия. Это нужно и для System,
чтобы при отключении сохранялись ранее настроенные маршруты.
Для проверки соединения используйте HTTP GET или HEAD.
Обычный ICMP-пинг через DUOTUN не проходит.

### MTU туннеля

Откройте **«Настройки → Подключение → MTU (байт)»** и задайте максимальный размер
IP-пакета в туннеле от 1280 до 9000 байт. Кнопка **«Сбросить»** возвращает
исходное значение 9000. Настройка общая для всех серверов и стеков TUN.
Она применяется при следующем подключении. Если VPN уже включён, переподключитесь.
При выборе другого MTU может потребоваться обновление помощника TUN.
В режиме системного прокси поле скрыто.

### Совместная работа с Tailscale на macOS

Если macOS использует Tailscale для всех DNS-запросов, защита от утечек
DUORAY блокирует их за пределами туннеля. Перед подключением DUORAY
предложит временно отключать DNS Tailscale. Разрешение действует только
на этом Mac. Его можно отозвать в «Настройки → Подключение → Временно
отключать DNS Tailscale».

Tailscale остаётся подключённым. Пока работает туннель, имена MagicDNS
могут быть недоступны. После отключения DUORAY возвращает прежнюю настройку
в исходном профиле Tailscale, а после сбоя повторяет попытку при следующем
запуске. Если DNS уже выключен, DUORAY не меняет его. В режиме системного
прокси эта функция не применяется.

## Архитектура

```
DUORAY (интерфейс, пользовательские права)
 ├─ подписки, пинг, маршрутизация, обновления
 ├─ Xray-core: SOCKS только на 127.0.0.1, со случайными учётными данными
 └─ локальный сокет / именованный канал
     └─ duoray-helper (системная служба)
         └─ DUOTUN: TUN, маршруты, DNS, защита от утечек
```

Права администратора есть только у помощника. Он доступен только локально (на
macOS и Linux — только пользователю, установившему DUORAY) и поднимает туннель
только к Xray на 127.0.0.1. Сессия живёт, пока открыто
соединение с приложением: если оно закрыто или аварийно завершилось, помощник
снимает туннель и восстанавливает исходные маршруты и DNS.

| Компонент | Назначение |
|---|---|
| `crates/duoray-core` | подписки, разбор ссылок, сборка конфигурации Xray, протокол помощника |
| `crates/duoray-gui` | приложение `duoray` |
| `crates/duoray-helper` | системный помощник: LaunchDaemon (macOS), служба systemd / OpenRC / runit (Linux), служба Windows |
| [DUOTUN](https://github.com/m-a-prod/DUOTUN) | TUN-туннель и сетевые настройки |

## Безопасность и приватность

- Отчёты об ошибках отправляются только после явного согласия; отключаются в
  настройках. Ссылки подписок, адреса серверов, ключи и UUID не передаются.
- Обновления проверяются по подписи Ed25519 до установки.
- Xray-core поставляется из официальных релизов с проверкой SHA-256.

Подробнее — в [docs/telemetry.md](docs/telemetry.md). Сообщения об уязвимостях
просим направлять в Telegram [@dualizm_support](https://t.me/dualizm_support), а не в
публичные Issues.

## Для владельцев панелей

DUORAY показывает описания серверов из панели. Для Remnawave достаточно одного
правила ответа — см. [docs/remnawave.md](docs/remnawave.md).

## Источники данных маршрутизации

| Данные | Источник |
|---|---|
| Российские IP, белые списки IP | [runetfreedom/russia-v2ray-rules-dat](https://github.com/runetfreedom/russia-v2ray-rules-dat) (`geoip:ru`, `geoip:ru-whitelist`), обновляется ежедневно |
| Дополнительные белые списки IP | снимок AyuGram `rumap-2026-11-03-1650.txt` (6 082 префикса), встроен в приложение и обновляется через DUORAY hub |
| Белые списки доменов | [hxehex/russia-mobile-internet-whitelist](https://github.com/hxehex/russia-mobile-internet-whitelist) |
| Российские домены, игровые сервисы | `geosite.dat` из [v2fly/domain-list-community](https://github.com/v2fly/domain-list-community) |
| Серверы CS2 и Dota 2 | Steam Web API `GetSDRConfig`, подсети Valve (AS32590) |
| Riot, Blizzard | подсети AS6507, AS57976 (RIPEstat) |

## Сборка из исходников

Для сборки нужны Rust (stable) и [DUOTUN](https://github.com/m-a-prod/DUOTUN)
версии 0.4.0 в соседнем каталоге. Для сборки помощника на поддерживаемых
платформах нужны Go 1.23.1 или новее с cgo и компилятор C для целевой платформы.

```sh
git clone https://github.com/m-a-prod/DUOTUN.git
git clone https://github.com/m-a-prod/DUORAY.git
cd DUORAY
cargo build --release -p duoray-helper
cargo run --release -p duoray-gui
```

Для работы нужен `xray`: рядом с бинарником, в `PATH` или в `/usr/lib/duoray` (Linux).

<details>
<summary>Сборка дистрибутивов</summary>

| Цель | Команда | Результат |
|---|---|---|
| Linux AppImage | `packaging/linux/appimage.sh` | `dist/DUORAY-<версия>-x86_64.AppImage` |
| Установка в систему (Linux) | `packaging/linux/install.sh` | `/usr/lib/duoray`, служба помощника |
| Windows | `packaging/windows/build.sh x64` (или `x86`) | `dist/DUORAY-Setup-<версия>-<arch>.exe` |
| macOS | `packaging/macos/build.sh` | `dist/DUORAY-<версия>-macos-<arch>.dmg` |

Установщик Windows собирается на Linux или macOS: нужны `cargo-xwin`, цели
`x86_64-pc-windows-msvc` / `i686-pc-windows-msvc`, LLVM (`llvm-lib`, `lld-link`)
и NSIS (`makensis`), а также `jq` и GCC из MinGW-w64 для целевой архитектуры.
Установщик кладёт `duotun_netstack.dll` рядом с `duoray-helper.exe`.
Скрипты загружают официальный Xray-core с проверкой SHA-256.
Релизные сборки для всех платформ выполняет GitHub Actions
(`.github/workflows/release.yml`).

</details>

## Лицензия

DUORAY распространяется по лицензии [GNU GPL v3](LICENSE).
[Дополнительное разрешение](LICENSE-EXCEPTION.md) допускает поставку с драйвером
Wintun. Сторонние компоненты перечислены в [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md),
лицензии Rust-зависимостей — в [THIRD-PARTY-CRATES.txt](THIRD-PARTY-CRATES.txt).

---

<p align="center">Разработка — <b>DUALIZM</b> · <a href="https://t.me/dualizm_vpn">Telegram</a></p>

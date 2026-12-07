# Интеграция с иконкой в системном трее

<cite>
**Файлы, на которые ссылается этот документ**   
- [tray.rs](file://crates/app/src/tray.rs)
- [main.rs](file://crates/app/src/main.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [Cargo.toml](file://Cargo.toml)
- [make-tray-icons.py](file://tools/make-tray-icons.py)
</cite>

## Содержание
1. [Введение](#введение)
2. [Структура проекта](#структура-проекта)
3. [Ключевые компоненты](#ключевые-компоненты)
4. [Обзор архитектуры](#обзор-архитектуры)
5. [Подробный разбор компонентов](#подробный-разбор-компонентов)
6. [UX balloon-подтверждений](#ux-balloon-подтверждений)
7. [Анализ зависимостей](#анализ-зависимостей)
8. [Вопросы производительности](#вопросы-производительности)
9. [Руководство по устранению неполадок](#руководство-по-устранению-неполадок)
10. [Заключение](#заключение)

## Введение

Документ описывает иконку системного трея — возможность только для Windows, реализованную в `crates/app/src/tray.rs`. Трей не косметический: сборки до релиза стартуют без всякого консольного окна, поэтому иконка в трее — **единственный** способ поставить движок на паузу, снять с паузы или выйти из программы, если приложение запустили двойным кликом по `switch.exe`. Без неё оставался бы только `taskkill`.

Трей реализует двойную модель взаимодействия, выбор целиком определяет нажатая кнопка мыши:

| Действие | Ввод мыши | Поведение |
| --- | --- | --- |
| Пауза/возобновление | Левый клик (отпускание) | Инвертирует флаг `enabled` движка; иконка перерисовывается, подсказка меняется; результат подтверждает balloon |
| Контекстное меню | Правый клик | Показывает пункты назначить одиночный хоткей, назначить двойной хоткей и выход |

Обе ветки скрыты за `#[cfg(windows)]`: на macOS и Linux используются совершенно другие библиотеки трея, и эквивалентной точки интеграции там нет. Нужная зависимость объявлена в условном блоке `crates/app/Cargo.toml`: `tray-icon = "0"`, плюс крейт `windows` — из него берут `PostThreadMessageW` / `PostQuitMessage`, а также `Shell_NotifyIconW(NIM_MODIFY, NIF_INFO)`.

В основе — `spawn(journal, engine)`: он создаёт отдельный поток с message-only окном, чей цикл сообщений (`GetMessageW`) даёт работать оконной процедуре из крейта `tray-icon`. Слот `thread_local` хранит дескриптор `TrayIcon`, чтобы глобальные колбэки `set_event_handler` могли его обновлять — это важно, потому что `TrayIcon` построен на `Rc` и не является `Send`, так что за `Mutex` его не спрячешь. Колбэк переключает флаг `enabled` внутри `Arc<Mutex<Engine>>`, пока поток хука сидит заблокированным в `backend.listen(handler)`. Всё это участвует в перезапуске: `restart_self()` вызывает `quit()` / `shutdown()` перед стартом нового процесса, чтобы мёртвая иконка не висела над свежим экземпляром.

Теперь любой видимый итог взаимодействия с треем — успешное переключение, неудачный запуск окна настройки и отравленный мьютекс движка — вызывает balloon-подтверждение, нацеленное на существующую иконку; уже открытое окно настройки вместо подсказки просто поднимается на передний план. Реализация сохраняет пару `(hWnd, uID)` иконки в статических атомиках (`TRAY_HWND`, `TRAY_UID`), чтобы win32-вызов `Shell_NotifyIconW(NIM_MODIFY, NIF_INFO)` мог обратиться к существующей иконке, хотя в `tray-icon` 0.28 публичного API для этого нет.

Сопутствующий конвейер ресурсов лежит в `tools/make-tray-icons.py`. Он рисует два состояния 32×32 (зелёная стрелка — «кодирование работает», жёлтая перечёркнутая стрелка — «пауза») средствами Pillow: 4-кратное суперсэмплирование, затем уменьшение LANCZOS; пишет ровно `32*32*4` байт RGBA в `crates/app/assets/tray-on.rgba` и `crates/app/assets/tray-off.rgba` (их забирает `include_bytes!`) и выдаёт превью в `.sandbox/tray-*.png`.

**Источники раздела**
- [tray.rs:1-80](file://crates/app/src/tray.rs#L1-L80)
- [main.rs:1-60](file://crates/app/src/main.rs#L1-L60)
- [Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)

## Структура проекта

Функциональность трея охватывает четыре слоя репозитория:

```mermaid
graph TB
    subgraph "Слой приложения (crates/app)"
        MAIN["main.rs<br/>spawn + обработчик IPC + перезапуск"]
        TRAY["tray.rs<br/>spawn / quit / toggle / меню / balloon-уведомления"]
        WINDOW["switch-ui.exe<br/>окно настройки, которое поднимает трей"]
        ASSETS["assets/*.rgba<br/>встроенные PNG-данные RGBA"]
    end

    subgraph "Ядро (crates/core)"
        ENGINE["engine.rs<br/>Engine::set_enabled / is_enabled"]
        JOURNAL["journal.rs<br/>Journal::line"]
        REC["record.rs<br/>запись --set-hotkey (в ядре)"]
    end

    subgraph "Бэкенд Windows (crates/win)"
        WINLIB["lib.rs<br/>stop_listen / listen"]
        IPC["ipc.rs<br/>отправка сигнала / shutdown"]
        HOOK["hook.rs<br/>здесь блокирует listen"]
    end

    subgraph "Инструменты (tools/)"
        PY["make-tray-icons.py<br/>генератор на Pillow"]
    end

    MAIN --> TRAY
    TRAY --> WINDOW
    MAIN --> REC
    TRAY --> ENGINE
    TRAY --> JOURNAL
    MAIN --> ENGINE
    MAIN --> IPC
    IPC --> WINLIB
    WINLIB --> HOOK
    PY -.-> ASSETS
    TRAY -. reads .bytes .-> ASSETS
```

**Источники диаграммы**
- [tray.rs:1-60](file://crates/app/src/tray.rs#L1-L60)
- [main.rs:1-60](file://crates/app/src/main.rs#L1-L60)
- [engine.rs:1-60](file://crates/core/src/engine.rs#L1-L60)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

**Источники раздела**
- [tray.rs:1-60](file://crates/app/src/tray.rs#L1-L60)
- [main.rs:1-60](file://crates/app/src/main.rs#L1-L60)
- [Cargo.toml:1-25](file://Cargo.toml#L1-L25)

## Ключевые компоненты

### `spawn(journal, engine)`

`spawn` — публичная точка входа, вызывается из `run()` после создания `Engine` и до старта низкоуровневого хука клавиатуры. Его обязанности:

1. Собрать именованный поток ("switch-tray"), выполняющий `run(journal, engine)`.
2. Записать получившийся `JoinHandle` в статический `WORKER`, чтобы `quit()` мог его дождаться.

Ошибки при старте намеренно отбрасываются — отсутствующая иконка трея никогда не должна мешать перехвату клавиш.

**Источники раздела**
- [tray.rs:315-320](file://crates/app/src/tray.rs#L315-L320)
- [main.rs:735-740](file://crates/app/src/main.rs#L735-L740)

### Цикл сообщений message-only окна

Функция `run()` строит `Menu`, добавляет идентификаторы пунктов `SET_HOTKEY` и `SET_DOUBLE_HOTKEY`, затем три `CheckMenuItem`, чьи ID — это имена принадлежащих им полей конфигурации: `caps_switches_layout`, `recode_switches_layout`, `smart_replace`, — разделитель и, наконец, `QUIT`; после этого собирает `TrayIconBuilder` с `with_menu_on_left_click(false)`, чтобы левые клики переключали состояние, а не открывали меню. Построив иконку, функция записывает `tray.window_handle()` в статическую атомику `TRAY_HWND`, а `TRAY_UID` выставляется лениво через цикл проб внутри `balloon()`.

Колбэк `TrayIconEvent::set_event_handler`:

- Глотает двойной левый клик, чтобы подавить немедленное событие `Up`, идущее следом за двойным кликом Win32.
- На `Up` левой кнопки вызывает `toggle(&journal, &engine, &suppress)`.

`MenuEvent::set_event_handler` обрабатывает `QUIT` (шлёт `WM_QUIT` в тот же поток), `SET_HOTKEY` и `SET_DOUBLE_HOTKEY` (делегируют `open_settings(tab, …)`, которая запускает `switch-ui.exe` с `--tab hotkey` / `--tab double-hotkey` и собственным путём `--config` слушателя), а также три ID пунктов с галочками — каждый вызывает `toggle_flag(&journal, &config, Flag::…)`.

`toggle_flag` читает `config.json`, записывает новое логическое значение, затем подаёт работающему слушателю сигнал на перезагрузку; состояние галочки в меню заново выводится из файла (`Flag::read`), а не из того, что сообщает muda: галочка могла устареть, если слушатель перезапустился с другой конфигурацией.

После сохранения `TrayIcon` в слот `thread_local` `TRAY` и регистрации `THREAD_ID` цикл разбирает сообщения, пока `GetMessageW` не вернёт ≤ 0 (то есть `WM_QUIT`). Это обязательно: оконной процедурой владеет крейт `tray-icon`, а Windows направляет уведомления в `GetMessageW` того потока, который создал иконку.

**Источники раздела**
- [tray.rs:479-649](file://crates/app/src/tray.rs#L479-L649)
- [tray.rs:552-628](file://crates/app/src/tray.rs#L552-L628)

### `quit()` / Точки завершения работы

`quit()` выполняет двухшаговое закрытие:

1. Забирает `THREAD_ID` (сбрасывая в 0) и, если он ненулевой, шлёт потоку трея `PostThreadMessageW(WM_QUIT, …)` — это разблокирует цикл `GetMessageW`, потому что `PostQuitMessage` работает только «изнутри».
2. Забирает сохранённый дескриптор воркера и ждёт его (join): `TrayIcon` уничтожается и убирается из области уведомлений оболочки.

`tray::quit()` вызывается внутри `restart_self()` сразу после `switch_win::ipc::shutdown()` и перед запуском дочернего процесса. Порядок осмыслен: если сначала закрыть message-only окно и убрать иконку, новый экземпляр не подхватит устаревшую.

IPC-обработчик в `main.rs` в ветке `Reload` также вызывает `switch_win::stop_listen()`: цикл `listen` потока хука возвращается, и `run()` освобождает мьютекс экземпляра.

**Источники раздела**
- [tray.rs:326-337](file://crates/app/src/tray.rs#L326-L337)
- [main.rs:264-332](file://crates/app/src/main.rs#L264-L332)
- [lib.rs:47-54](file://crates/win/src/lib.rs#L47-L54)

### Интеграция с движком через `Arc<Mutex<Engine>>`

Трей хранит клон `Arc<Mutex<Engine>>`, переданный из `main.rs`. В `toggle()` он:

1. Проверяет и сбрасывает атомарный флаг `suppress` (защита от двойного клика).
2. Берёт лок движка, читает `is_enabled()` и вызывает `set_enabled(!enabled)`.
3. Строит новую иконку через `icon(!enabled)` и вызывает `tray.set_icon(Some(picture))`.
4. Обновляет подсказку через `tray.set_tooltip(Some(tooltip(enabled)))`.

Поскольку `Engine::set_enabled(on)` при выключении обнуляет внутреннее состояние (клавиши, удерживаемые во время паузы, не всплывают позже), переключение атомарно относительно потока хука: хотя `backend.listen(handler)` блокирует, мьютекс сериализует доступ из обоих потоков. Когда мьютекс движка отравлен, `toggle()` пишет в журнал содержательную ошибку и вызывает warning-balloon вместо молчаливого игнорирования клика.

**Источники раздела**
- [tray.rs:749-818](file://crates/app/src/tray.rs#L749-L818)
- [engine.rs:228-249](file://crates/core/src/engine.rs#L228-L249)

### Пункты контекстного меню

`MenuEvent::set_event_handler` один на процесс, поэтому все шесть идентификаторов разбирает сам поток трея:

| ID | Заголовок | Эффект |
| --- | --- | --- |
| `SET_HOTKEY` | "Назначить одиночный хоткей" | Открывает окно настройки на вкладке одиночного хоткея (`switch-ui.exe --tab hotkey --config <путь>`); balloon подсказывает, что нажимать дальше |
| `SET_DOUBLE_HOTKEY` | "Назначить двойной хоткей" | То же, но с `--tab double-hotkey` |
| `caps_switches_layout` | "Менять раскладку по Caps" | Пункт с галочкой; переключение перезаписывает поле конфига и подаёт сигнал reload, после чего balloon сообщает новое поведение |
| `recode_switches_layout` | "Менять раскладку при перекодировке" | Пункт с галочкой; когда выключено, перекодировка подставляет символы только через буфер обмена, не эмулируя системный переключатель раскладок |
| `smart_replace` | "Умная замена" | Пункт с галочкой; когда включено, конвейер расширяет выделение пословно и правит только латинские куски рядом с кириллицей (см. «Умная замена» ниже) |
| `QUIT` | "Выход" | Ставит флаг `quit` и постит `WM_QUIT`, чтобы `GetMessageW` вернулся |

Запуск окна записи дедуплицирован: хранится `static RECORD: Mutex<Option<Child>>`. Пока прежнее окно настройки живо, повторный клик не открывает второе и не предупреждает — `open_settings` даёт окну право выйти на передний план (`allow_foreground(child.id())`) и поднимает его по заголовку (`raise_by_title(SETTINGS_TITLE)`), записывая в журнал «tray: окно настройки уже открыто (вкладка {tab}, pid {pid}) — поднимаю его: …». На просьбу человека, смотрящего в трей, отвечает фокус, а не balloon. Как только `try_wait()` сообщает, что потомок завершился, слот очищается, и следующий клик открывает свежее окно. Если сама `try_wait()` падает, слот тоже очищается, а неудача попадает в журнал: неизвестное состояние дочернего процесса не должно блокировать меню навсегда.

`settings_exe(journal)` ищет `switch-ui.exe` в каталоге запущенного `switch.exe` и больше нигде; если файл отсутствует, пункт пишет в журнал «tray error: окно настройки не найдено: …», показывает balloon с предложением собрать его через `cargo build --release -p switch-ui` и положить рядом со слушателем, и возвращается без запуска — слушатель и его галочки продолжают работать без окна настройки.

**Источники раздела**
- [tray.rs:166-190](file://crates/app/src/tray.rs#L166-L190)
- [tray.rs:552-628](file://crates/app/src/tray.rs#L552-L628)
- [tray.rs:749-818](file://crates/app/src/tray.rs#L749-L818)

## Обзор архитектуры

Диаграмма ниже показывает взаимодействие во время работы: главный поток, поток трея и бэкенд хука — вместе с путём balloon-уведомлений.

```mermaid
sequenceDiagram
    participant Main as "main.rs run()"
    participant TrayT as "поток трея run()"
    participant Win as "Win32 GetMessageW"
    participant Engine as "Arc<Mutex<Engine>>"
    participant Hook as "backend.listen(handler)"
    participant Shell as "balloon-уведомления оболочки Windows"

    Main->>TrayT: spawn(journal, engine)
    TrayT->>TrayT: строит Menu + TrayIconBuilder
    TrayT->>Win: цикл сообщений message-only окна
    TrayT->>Engine: кладёт Arc в thread_local TRAY
    TrayT->>Shell: set TRAY_HWND / TRAY_UID
    Note over TrayT,Win: цикл ждёт WM_QUIT

    Main->>Hook: backend.listen(handler)
    Hook-->>Main: заблокирован (обработка хука)

    alt Левый клик (отпускание)
        Win->>TrayT: TrayIconEvent::Click(Left, Up)
        TrayT->>Engine: lock -> is_enabled()
        Engine-->>TrayT: bool
        TrayT->>Engine: set_enabled(!enabled)
        TrayT->>TrayT: set_icon / set_tooltip
        TrayT->>Shell: send_balloon(info balloon)
        TrayT-->>Win: ждёт дальше
    end

    alt Пункт меню Quit
        Win->>TrayT: MenuEvent::QUIT
        TrayT->>TrayT: quit.store(true)
        TrayT->>Win: PostQuitMessage(0)
        Win->>TrayT: GetMessageW <= 0
        TrayT->>Hook: switch_win::stop_listen()
        TrayT-->>Main: join() returns
    end

    alt Сигнал Reload
        Main->>TrayT: PostThreadMessageW(WM_QUIT)
        Win->>TrayT: GetMessageW <= 0
        TrayT->>Hook: stop_listen()
    end
```

**Источники диаграммы**
- [tray.rs:479-649](file://crates/app/src/tray.rs#L479-L649)
- [main.rs:365-473](file://crates/app/src/main.rs#L365-L473)
- [engine.rs:228-249](file://crates/core/src/engine.rs#L228-L249)

## Подробный разбор компонентов

### Компонент: цикл сообщений трея и автомат состояний иконки

```mermaid
flowchart TD
    Start(["spawn() → run()"]) --> Menu["Строит Menu с пунктами<br/>SET_HOTKEY, SET_DOUBLE_HOTKEY, QUIT"]
    Menu --> Icon["icon(false) → иконка 'on'"]
    Icon --> Builder["TrayIconBuilder<br/>with_menu_on_left_click(false)<br/>tooltip(tooltip(true))"]
    Builder --> TrayOk{"build() ок?"}
    TrayOk -->|Нет| LogErr["journal.line('tray error: ...')"] --> Exit
    TrayOk -->|Да| Store["TRAY slot = tray.clone()"]
    Store --> Hwnd["TRAY_HWND = tray.window_handle()"]
    Hwnd --> Handler["set_event_handler:<br/>DoubleClick.Left=suppress<br/>Click(Left,Up)=toggle()"]
    Handler --> MenuHandler["MenuEvent::set_event_handler:<br/>QUIT / SET_HOTKEY / SET_DOUBLE_HOTKEY"]
    MenuHandler --> ThreadId["THREAD_ID = GetCurrentThreadId()"]
    ThreadId --> Pump["цикл GetMessageW"]
    Pump --> Event{"результат GetMessage"}
    Event -->|"Translate/Dispatch, > 0"| Pump
    Event -->|"<= 0 (WM_QUIT)"| CheckQuit{"флаг quit?"}
    CheckQuit -->|Да| StopListen["switch_win::stop_listen()"] --> DropIcon["drop(tray)"] --> Exit
    CheckQuit -->|Нет| DropIcon --> Exit
```

**Источники диаграммы**
- [tray.rs:479-649](file://crates/app/src/tray.rs#L479-L649)

### Компонент: `toggle()` — смена состояния, перерисовка и balloon-подтверждение

`toggle()` — единственное место, где трей меняет поведение приложения. Схема ниже отражает его логику, включая путь balloon-подтверждения, который делает итог переключения видимым, даже когда смена иконки в свёрнутом трее Windows 11 не видна.

```mermaid
flowchart TD
    Entry(["toggle(journal, engine, suppress)"]) --> SuppressCheck{"suppress.swap(false)?"}
    SupressCheck -->|true| ReturnEarly(["return — проигнорированный двойной клик"])
    SupressCheck -->|false| LockEngine["engine.lock()"]
    LockEngine --> LockOk{"guard получен?"}
    LockOk -->|Нет| Poisoned["пишет ошибку poison<br/>+ balloon(warn=true)<br/>return"]
    LockOk -->|Да| ReadFlag["next = !guard.is_enabled()"]
    ReadFlag --> SetFlag["guard.set_enabled(next)"]
    SetFlag --> BuildIcon["icon(!enabled)"]
    BuildIcon --> IconOk{"ok?"}
    IconOk -->|Нет| LogIconErr["пишет ошибку иконки"] --> Return
    IconOk -->|Да| GetSlot["TRAY slot.borrow().clone()"]
    GetSlot --> SlotOk{"слот есть?"}
    SlotOk -->|Нет| LogNoSlot["log 'иконка недоступна'<br/>return"]
    SlotOk -->|Да| SetIcon["tray.set_icon(Some(picture))"]
    SetIcon --> SetTooltip["tray.set_tooltip(Some(tooltip(enabled)))"]
    SetTooltip --> LogState["запись состояния переключения в журнал"]
    LogState --> BalloonInfo["balloon(title + text,<br/>warn=false)"]
    BalloonInfo --> Return(["return"])
```

**Источники диаграммы**
- [tray.rs:749-818](file://crates/app/src/tray.rs#L749-L818)

### Компонент: конвейер ресурсов — `tools/make-tray-icons.py`

Генератор создаёт ровно два файла, потребляемых на этапе компиляции. Его проектные решения задокументированы прямо в шапке скрипта и в комментариях.

| Аспект | Деталь |
| --- | --- |
| Размер вывода | `SIZE = 32`; суперсэмплинг `SCALE = 4` → холст `(128, 128)` |
| Уменьшение | `Image.LANCZOS` до 32×32 |
| Политика альфы | `small.putalpha(255)` форсит полную непрозрачность |
| Записываемые байты | Ровно `32*32*4` RGBA на файл |
| Пути вывода | `crates/app/assets/tray-on.rgba`, `crates/app/assets/tray-off.rgba` |
| Превью | `.sandbox/tray-on.png`, `.sandbox/tray-off.png` (растяжение ×4 методом ближайшего соседа) |
| Команда пересборки | `python tools/make-tray-icons.py`, затем пересборка `switch-app` |

**Источники раздела**
- [make-tray-icons.py:1-97](file://tools/make-tray-icons.py#L1-L97)

#### Константы цветов и хелперы отрисовки

| Константа | Значение | Смысл |
| --- | --- | --- |
| `BG` | `(16, 23, 32, 255)` | Тёмная фоновая плашка у обоих состояний — иконка не «прыгает» |
| `ON_ARROW` | `(61, 220, 130, 255)` | Зелёная двойная стрелка ⇄ — кодирование работает |
| `OFF_ARROW` | `(240, 176, 32, 255)` | Жёлтая двойная стрелка ⇄ — пауза, отличие только цветом |
| `SLASH` | `(226, 68, 68, 255)` | Красная перечёркивающая линия поверх стрелки |
| `SLASH_HALO` | `BG` | Бороздка цвета фона под красной линией |

Хелперы:

| Хелпер | Назначение |
| --- | --- |
| `u(v)` | Единицы раскладки → пиксели (`v * SCALE`) |
| `key(d)` | Скруглённая прямоугольная плашка фона на весь холст |
| `arrow(d, color)` | Двойная горизонтальная стрелка: ось плюс левый/правый полигоны |
| `slash(d)` | Штрих из двух линий: широкая бороздка цвета BG, затем более тонкая линия `SLASH` |
| `build(off)` | Сборка состояния: `key` → `arrow` (off-arrow если `off`, иначе on-arrow) → опциональный `slash` → уменьшение LANCZOS → принудительная альфа 255 |

**Источники раздела**
- [make-tray-icons.py:38-97](file://tools/make-tray-icons.py#L38-L97)

#### Почему фон полностью непрозрачен

Критичная деталь описана в шапке скрипта и обеспечена в `build()`: Windows читает AND-маску `HICON` как **по байту на пиксель**, а не по биту. Поэтому используются только первые 128 байт маски, а решение «прозрачно/непрозрачно» для целых строк берётся из альфы первых строк. На полупрозрачных пикселях это вырывает куски изображения. При `alpha = 255` везде AND-маска нулевая, и иконка рисуется ровно как задумано. Отсюда обязательность `small.putalpha(255)`.

**Источники раздела**
- [make-tray-icons.py:1-35](file://tools/make-tray-icons.py#L1-L35)
- [make-tray-icons.py:73-90](file://tools/make-tray-icons.py#L73-L90)

### Компонент: поток перезапуска

Последовательность перезапуска обеспечивает чистую передачу: над свежезапущенным слушателем не остаётся мёртвой иконки трея:

```mermaid
sequenceDiagram
    participant Caller as "Сторона записи конфига"
    participant Main as "main.rs send_signal"
    participant IPC as "switch_win::ipc"
    participant OldProc as "Старый процесс-слушатель"
    participant TrayOld as "tray::quit()"
    participant NewProc as "Новый switch.exe"

    Caller->>Main: --signal reload
    Main->>IPC: post(Reload)
    IPC->>OldProc: сигнал WM_USER доставлен
    OldProc->>OldProc: RESTART.store(true)
    OldProc->>IPC: ipc.shutdown()
    OldProc->>TrayOld: tray::quit()
    TrayOld->>TrayOld: PostThreadMessageW(WM_QUIT)
    TrayOld->>OldProc: поток трея завершился (join), иконка убрана
    OldProc->>OldProc: spawn(дочерний с теми же аргументами)
    OldProc->>OldProc: выход (RESTART == true → снова restart_self? Нет, уже сделано)
    NewProc->>IPC: ipc.spawn(monitor)
    NewProc->>IPC: IPC-обработчик видит Reload, ставит RESTORE
    NewProc->>OldProc: (старый к тому моменту уже вышел)
```

Ключевые гарантии порядка из комментариев в исходниках:

- `restart_self()` вызывает `switch_win::ipc::shutdown()`, затем `tray::quit()` **до** запуска дочернего процесса. Стартовать потомка раньше было бы ошибкой: `FindWindowExW` нового процесса мог бы совпасть с оконным классом умирающего родителя, и над живым экземпляром висела бы мёртвая иконка.
- `tray::quit()` постит `WM_QUIT` потоку трея; `GetMessageW` возвращает ≤ 0, цикл выходит, и `stop_listen()` будит поток хука.
- `DETACHED_PROCESS` = `0x0000_0008` (исправлено с `0x0000_0010`, что было `CREATE_NEW_CONSOLE`); комбинируется с `CREATE_NEW_PROCESS_GROUP = 0x0000_0200`.

**Источники раздела**
- [main.rs:264-332](file://crates/app/src/main.rs#L264-L332)
- [tray.rs:326-337](file://crates/app/src/tray.rs#L326-L337)

## UX balloon-подтверждений

Подсистема balloon отвечает на конкретную проблему удобства, о которой сообщили 2026-12-06: пользователь не видит, сработало ли действие с треем, когда иконка лежит в свёрнутом трее Windows 11 («не вижу, что сработало»). Поскольку в `tray-icon` 0.28 нет публичного API для balloon-уведомлений, код использует нижележащий канал Win32 — `Shell_NotifyIconW(NIM_MODIFY, NIF_INFO)` — нацеленный ровно на ту пару `(hWnd, uID)`, которой библиотека зарегистрировала иконку.

### Статический захват хэндла окна и ID иконки

Два атомика захватывают идентификаторы иконки сразу после её постройки, независимо от thread_local слота:

- `TRAY_HWND: AtomicIsize` — сырой `HWND` message-only окна, созданного `tray-icon`. Ставится один раз сразу после `TrayIconBuilder.build()` и обнуляется при выходе потока.
- `TRAY_UID: AtomicU32` — `uID` иконки. Поскольку `tray-icon` выводит его из внутреннего счётчика и ничего не публикует, значение находится экспериментально: `balloon()` перебирает `[cached]`, затем `1..=8`, и кэширует первое успешное число.

`copy_wide()` конвертирует вход UTF-8 в буфер `u16` с завершающим нулём, ограничиваясь `dst.len() - 1`, чтобы не затерминатор. Оба строковых буфера — заголовок и текст — лежат в массивах фиксированного размера (`szInfoTitle: [u16; 64]`, `szInfo: [u16; 256]`).

### `send_balloon(hwnd, uid, title, text, warn)`

Самый нижний отправитель собирает структуру `NOTIFYICONDATAW` с `cbSize`, равным `std::mem::size_of::<NOTIFYICONDATAW>() as u32`, заполняет `hWnd` и `uID` из переданных параметров, ставит `uFlags = NIF_INFO`, копирует обе строки и выбирает `dwInfoFlags` по аргументу `warn`:

- `NIIF_WARNING` (жёлтый треугольник) — когда что-то пошло не так.
- `NIIF_INFO` (синяя «i») — для информационных итогов.

Затем он вызывает `Shell_NotifyIconW(NIM_MODIFY, &nid)` и возвращает `!= FALSE`. Ранний возврат означает, что вызывающий видит, приняла ли оболочка уведомление на самом деле; когда все пробы `uID` падают, `balloon()` откатывается к записи в журнал вместо вложенного balloon-уведомления о неудаче — нельзя просить оболочку, отвергнувшую balloon, показать другой balloon.

### `balloon(title, text, warn, journal)`

Публичный хелпер читает `TRAY_HWND` и, если он ненулевой, перебирает кандидатные `uID`, начиная с закэшированного, выходит сразу при успехе `send_balloon` и запоминает успешный ID для последующих вызовов. Если не сработал ни один проб, он пишет в журнал «tray error: уведомление не принято оболочкой (иконка по (hwnd, uID) не найдена)» и возвращает `()`. Нулевой `TRAY_HWND` коротко замыкается сразу с «tray: уведомление не показать — иконка уже снята».

### Где срабатывают balloon

Теперь каждое видимое решение на стороне трея, которое может удивить пользователя, шлёт balloon вместе с обычной строкой журнала:

| Путь | Условие | Флаг | Заголовок balloon | Примечание |
| --- | --- | --- | --- | --- |
| `toggle()` успех | Мьютекс движка взят и флаг переключён | `false` (info) | "Перекодировка включена" / "Перекодировка на паузе" | Подтверждает новое состояние; видно даже когда перерисовка иконки невидима |
| `toggle()` отравленный движок | `engine.lock()` вернул `Err` | `true` (warning) | "Состояние не изменилось" | Левый клик пользователя проигнорирован; объясняет почему |
| `toggle()` нет слота | Слот `TRAY` — `None` | — | — | В журнал пишет «иконка недоступна»; balloon нет, ведь самой иконки уже нет |
| `open_settings()` уже открыто | Слот `RECORD` хранит живого `Child` (`try_wait()` → `Ok(None)`) | нет | — | Balloon не показывается: живое окно должно получить фокус, а не объяснение. Окно поднимается по заголовку, право на передний план отдаётся его pid, в журнал идёт «tray: окно настройки уже открыто (вкладка {tab}, pid {pid}) — поднимаю его: …» |
| `open_settings()` состояние потомка не узнать | `try_wait()` вернул `Err` | нет | — | Слот обнуляется, чтобы меню не блокировалось навсегда; пишется «tray error: состояние окна настройки не узнать: …» |
| `open_settings()` сбой поиска своего пути | ошибка `current_exe()` | `true` (warning) | "Окно настройки не открыто" | Ошибка передаётся дословно в тело balloon |
| `open_settings()` запуск удался | `Command::new(switch-ui.exe) --tab … --config …` вернул `Ok` | `false` (info) | "Окно настройки открыто" | Подсказывает нажать «Записать», затем комбинацию и «Сохранить»; PID потомка и путь конфига пишутся в журнал |
| `open_settings()` запуск не удался | `switch-ui.exe` не стартовал | `true` (warning) | "Окно настройки не открыто" | Исходная `Error` попадает в тело balloon |

### Заметность в свёрнутом трее Windows 11

На современных Windows иконка трея часто живёт в скрытой части, поэтому визуальные обновления могут быть не видны. Различение `NIIF_INFO` и `NIIF_WARNING` осмысленно: предупреждения выделяются на фоне информационных всплывашек, так что неудачное действие отличается от смены статуса, даже если не читать текст balloon.

**Источники раздела**
- [tray.rs:216-307](file://crates/app/src/tray.rs#L216-L307)
- [tray.rs:552-628](file://crates/app/src/tray.rs#L552-L628)
- [tray.rs:749-818](file://crates/app/src/tray.rs#L749-L818)

### Умная замена и то, что меняет галочка

`smart_replace` — обычный булев флаг в `config.json`, и трей лишь переключает его; само поведение живёт в конвейере перекодировки. При включённой галочке совпадение хоткея без выделения перекодирует уже не ровно одно слово: конвейер тапает правую связку `RCtrl+RShift+Left` (`TapKeys::word`) и перечитывает буфер обмена после каждого смоделированного `Ctrl+C`, останавливаясь, когда скопированный текст содержит пробельный символ, когда выделение перестаёт расти, после `MAX_EXPAND` (10) тапов или когда в копии появляется перевод строки — последний случай даёт `Outcome::CrossedLine` и ничего не вставляет. Латинские куски выросшего текста затем правит `recode_smart`, поэтому «моя k.,jdm» превращается в «моя любовь», а уже корректное кириллическое слово остаётся в покое. При выключенной галочке конвейер работает в один проход: выделение пользователя, если оно есть, иначе ровно последнее слово, и `recode` по всей строке.

Три пункта с галочками делят один путь кода (`Flag`, `ALL`, `field()`, `title()`, `read()`, `done_text()`), поэтому добавить четвёртую галочку — значит добавить вариант enum и четыре ветки match; меню собирает `items: [CheckMenuItem; 3]` из `ALL`, а обработчик событий сравнивает `event.id` с константами имён полей.

**Источники раздела**
- [tray.rs:97-190](file://crates/app/src/tray.rs#L97-L190)
- [tray.rs:597-648](file://crates/app/src/tray.rs#L597-L648)
- [tray.rs:664-745](file://crates/app/src/tray.rs#L664-L745)
- [clipboard.rs:207-330](file://crates/core/src/clipboard.rs#L207-L330)

## Анализ зависимостей

Диаграмма ниже показывает, от чего зависит модуль трея и как эти зависимости складываются.

```mermaid
graph LR
    SWITCH_APP["switch-app (crate/app)"]
    SWITCH_WIN["switch-win (crate/win)"]
    SWITCH_CORE["switch-core (crate/core)"]
    TRAY_ICON["tray-icon (внешний)"]
    WINDOWS_CRATE["windows (внешний)"]
    PILLOW["Pillow (инструмент разработки)"]
    EMB_BYTES["ассеты include_bytes!"]

    SWITCH_APP --> SWITCH_WIN
    SWITCH_APP --> SWITCH_CORE
    SWITCH_APP -.cfg(windows).-> TRAY_ICON
    SWITCH_APP -.cfg(windows).-> WINDOWS_CRATE
    SWITCH_APP --> EMB_BYTES
    TRAY_ICON -.uses.-> WINDOWS_CRATE
    TRAY_ICON --> WINDOWS_CRATE
    PILLOW -.generates.-> EMB_BYTES
```

**Источники диаграммы**
- [Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)
- [tray.rs:60-70](file://crates/app/src/tray.rs#L60-L70)
- [make-tray-icons.py:1-20](file://tools/make-tray-icons.py#L1-L20)

Корневой `Cargo.toml` явно объявляет у крейта `windows` фичу `Win32_UI_Shell`, потому что balloon-путь трея нуждается в `Shell_NotifyIconW`, `NOTIFYICONDATAW`, `NIM_MODIFY`, `NIF_INFO`, `NIIF_INFO` и `NIIF_WARNING` с этого API-среза — фичи, которые были не нужны до появления balloon-слоя.

**Источники раздела**
- [Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)
- [Cargo.toml:1-78](file://Cargo.toml#L1-L78)
- [tray.rs:60-70](file://crates/app/src/tray.rs#L60-L70)

## Вопросы производительности

- **`set_event_handler` вместо опроса.** Комментарий модуля объясняет, почему выбран глобальный `set_event_handler`, а не опрос `TrayIconEvent::receiver()`: эмпирическая проверка 2026-12-05 показала, что восемь переходов состояний накапливались за одну миллисекунду. Оболочка доставляет уведомления через `SendMessage` в оконную процедуру, пока `GetMessageW` ещё блокирован, поэтому посланные события складывались в пачку и обрабатывались разом, когда приходило следующее реально посланное сообщение, — пара кликов возвращала состояние к исходному («кликаю, ничего не меняется»). Обработчик библиотеки выполняется синхронно из оконной процедуры, так что очередь событий опустошается сразу.
- **Накладные расходы мьютекса.** Каждый toggle берёт `Mutex<Engine>`; `on_key` движка тоже его захватывает. Оба случая ограничены по частоте (на клик / на событие) и ничтожны по сравнению с захватом буфера обмена и запуском подпроцессов.
- **Аллокация иконки.** `icon(...)` каждый раз копирует встроенные байты в новый `Vec<u8>`. Это ничтожно на фоне перерисовки UI и освобождает `Icon` от требования `Sync` в глобальном замыкании.
- **Подавление двойного клика.** Атомарный `suppress` спасает от двух вызовов `toggle()` на двойной клик, вдвое сокращая лишнюю блокировочную работу.
- **Дедупликация окна записи.** Статический страж `RECORD` не даёт разрастись цепочке процессов-рекордеров, если пользователь быстро гоняет меню туда-сюда.
- **Кэш проб balloon.** `TRAY_UID` запоминает успешный ID иконки после первого пробного прохода, так что последующие balloon — это один вызов `Shell_NotifyIconW`, а не последовательный перебор: частый случай остаётся дешёвым. Платить перебором приходится только пока `TRAY_UID == 0`.
- **Короткое замыкание на снятой иконке.** `balloon()` проверяет `TRAY_HWND` до выделения `NOTIFYICONDATAW`; нулевой хэндл выходит до любого вызова Win32.

**Источники раздела**
- [tray.rs:1-40](file://crates/app/src/tray.rs#L1-L40)
- [tray.rs:216-307](file://crates/app/src/tray.rs#L216-L307)
- [tray.rs:166-190](file://crates/app/src/tray.rs#L166-L190)
- [tray.rs:749-818](file://crates/app/src/tray.rs#L749-L818)

## Руководство по устранению неполадок

### Иконка в трее не появляется

| Симптом | Вероятная причина | Решение |
| --- | --- | --- |
| Нет иконки, процесс висит | Запуск под `--selftest` | `--selftest` намеренно пропускает создание трея; `run()` оборачивает `tray::spawn(...)` условием `if opts.selftest.is_none()` |
| Нет иконки, процесс вроде жив | У GUI-процесса нет консоли | Бинарник помечен `#![cfg_attr(windows, windows_subsystem = "windows")]`. Стандартные хэндлы готовит `prepare_stdio`; ошибки надо читать из файла журнала (`--print-log`), а не из stdout |
| Нет иконки, мелькнула и пропала | Устаревшие ассеты `*.rgba` | Перегенерировать: `python tools/make-tray-icons.py`, затем пересобрать `switch-app` |
| Нет иконки, крах при загрузке | Несовпадение размера ассета | Генератор обязан выдавать ровно `32*32*4` байт; константа `ICON_SIZE` в модуле должна совпадать |
| Balloon игнорируются молча | `TRAY_HWND` уже 0 либо все пробы `uID` вернули FALSE | Убедиться, что поток трея ещё работает; искать в журнале «уведомление не принять оболочкой (иконка по (hwnd, uID) не найдена)» |

### Другие частые проблемы

| Симптом | Причина | Решение |
| --- | --- | --- |
| Левый клик открывает меню вместо переключения | Не применён `with_menu_on_left_click(false)` | Убедиться, что `tray.rs` строит `TrayIconBuilder` с этим флагом (он стоит в `run()`) |
| Двойной клик ничего не делает | Логика флага suppress это предполагает | Обработчик двойного клика ставит `suppress = true`; последующее событие `Up` пропускается в `toggle` |
| Окно рекордера запускается много раз | Отравление слота `RECORD` | Статика защищена `Mutex<Option<Child>>`; отравенный лок пишет ошибку и сбрасывает слот |
| Сигнал Reload попал не в тот экземпляр | Поиск IPC-окна | `send_signal` нацеливается на первое подходящее окно через `switch_win::ipc::post`; убедитесь, что только один слушатель держит мьютекс экземпляра |
| После выхода иконка осталась | Цикл `get_message` не получил `WM_QUIT` | `quit()` постит через `PostThreadMessageW` по записанному `THREAD_ID`; проверьте, что `THREAD_ID` был ненулевым (на выходе из цикла он сбрасывается в 0) |
| Левый клик ничего не переключает, хотя состояние верное | Balloon показывает "Состояние не изменилось" с warning-всплывашкой | Мьютекс движка отравлен запаниковавшим потоком; перезапустите `switch.exe`, чтобы сбросить его |
| Пункт назначения хоткея будто не реагирует | Окно настройки уже открыто | `open_settings` намеренно не шлёт balloon — он поднимает живое окно по заголовку и отдаёт ему право на передний план. Ищите в журнале «tray: окно настройки уже открыто (вкладка …, pid …) — поднимаю его: окно найдено …, право на передний план выдано …»; если один из флагов `false`, Windows оставил окно под другими |
| Balloon гласит "Окно настройки не открыто: ..." | `switch-ui.exe` нет рядом с `switch.exe` либо `spawn()` не удался | Соберите его (`cargo build --release -p switch-ui`) и положите рядом со слушателем; сырая ошибка ОС — в строке журнала перед balloon. Запись через `--set-hotkey` в консоли работает и без окна |

**Источники раздела**
- [tray.rs:352-431](file://crates/app/src/tray.rs#L352-L431)
- [tray.rs:479-649](file://crates/app/src/tray.rs#L479-L649)
- [tray.rs:552-628](file://crates/app/src/tray.rs#L552-L628)
- [tray.rs:749-818](file://crates/app/src/tray.rs#L749-L818)
- [make-tray-icons.py:1-35](file://tools/make-tray-icons.py#L1-L35)

## Заключение

Системный трей Windows — целевой минимальный UI для паузы/возобновления и выхода из слушателя, когда консольного окна нет. Это достигается так:

- Отдельный поток трея с message-only окном на цикле `GetMessageW`, чтобы оконная процедура крейта `tray-icon` работала рядом с собственным циклом сообщений хука.
- Хранение `Arc<Mutex<Engine>>`, чтобы `toggle()` мог безопасно переключать флаг `enabled`, пока `backend.listen(handler)` заблокирован.
- Слот `thread_local! { static TRAY }` — чтобы не требовать от `TrayIcon` быть `Send`.
- Плотная интеграция с потоком перезапуска: `tray::quit()` вызывается до того, как `restart_self()` запустит дочерний процесс, а `PostThreadMessageW` разблокирует поток трея, чтобы тот отпустил хук через `stop_listen()`.
- Встроенные заранее сгенерированные 32×32 RGBA-иконки (`include_bytes!("../assets/tray-*.rgba")`), которые готовит `tools/make-tray-icons.py` на Pillow: 4-кратный суперсэмплинг, уменьшение LANCZOS и принудительная полностью непрозрачная альфа — иначе AND-маска Windows по байту на пиксель рвёт изображение.
- Канал balloon-подтверждений поверх `Shell_NotifyIconW(NIM_MODIFY, NIF_INFO)`, нацеленный на захваченную пару `(hWnd, uID)` из `TRAY_HWND` / `TRAY_UID`, так что каждый заметный пользователю итог — успешное переключение, игнор из-за отравленного движка и неудачный запуск окна настройки — доходит до человека как всплывашка `NIIF_INFO` или `NIIF_WARNING`, а уже открытое окно не получает подсказку, а поднимается на передний план. Это компенсирует то, что Windows 11 часто прячет иконки трея в скрытую часть.

Для обновления графики нужно запустить Python-скрипт и пересобрать `switch-app`; иначе встроенные байты останутся устаревшими. Правки текста balloon или флагов требуют только пересборки `switch-app` (перегенерация ассетов не нужна).

[Источники не нужны: раздел подводит итог без разбора конкретных файлов]

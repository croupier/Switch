# Интеграция с иконкой в системном трее

<cite>
**Файлы, на которые ссылается этот документ**
- [tray.rs](file://crates/app/src/tray.rs)
- [main.rs](file://crates/app/src/main.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [console_window.rs](file://crates/win/src/console_window.rs)
- [Cargo.toml](file://crates/app/Cargo.toml)
- [make-tray-icons.py](file://tools/make-tray-icons.py)
</cite>

## Содержание
1. [Введение](#введение)
2. [Структура проекта](#структура-проекта)
3. [Ключевые компоненты](#ключевые-компоненты)
4. [Обзор архитектуры](#обзор-архитектуры)
5. [Подробный разбор компонентов](#подробный-разбор-компонентов)
6. [Анализ зависимостей](#анализ-зависимостей)
7. [Вопросы производительности](#вопросы-производительности)
8. [Руководство по устранению неполадок](#руководство-по-устранению-неполадок)
9. [Заключение](#заключение)

## Введение

Документ описывает иконку системного трея — возможность только для Windows, реализованную в `crates/app/src/tray.rs`. Трей не косметический: сборки до релиза стартуют без всякого консольного окна, поэтому иконка в трее — **единственный** способ поставить движок на паузу, снять с паузы или выйти из программы, если приложение запустили двойным кликом по `switch.exe`. Без неё оставался бы только `taskkill`.

Трей реализует двойную модель взаимодействия, выбор целиком определяет нажатая кнопка мыши:

| Действие | Ввод мыши | Поведение |
| --- | --- | --- |
| Пауза/возобновление | Левый клик (отпускание) | Инвертирует флаг `enabled` движка; иконка перерисовывается, подсказка меняется |
| Контекстное меню | Правый клик | Показывает три пункта: назначить одиночный хоткей, назначить двойной хоткей, выход |

Обе ветки скрыты за `#[cfg(windows)]`: на macOS и Linux используются совершенно другие библиотеки трея, и эквивалентной точки интеграции там нет. Нужная зависимость объявлена в условном блоке `crates/app/Cargo.toml`: `tray-icon = "0"`, плюс крейт `windows` — из него берут `PostThreadMessageW` / `PostQuitMessage`.

В основе — `spawn(journal, engine)`: он создаёт отдельный поток с message-only окном, чей цикл сообщений (`GetMessageW`) даёт работать оконной процедуре из крейта `tray-icon`. Слот `thread_local` хранит дескриптор `TrayIcon`, чтобы глобальные колбэки `set_event_handler` могли его обновлять — это важно, потому что `TrayIcon` построен на `Rc` и не является `Send`, так что за `Mutex` его не спрячешь. Колбэк переключает флаг `enabled` внутри `Arc<Mutex<Engine>>`, пока поток хука сидит заблокированным в `backend.listen(handler)`. Всё это участвует в перезапуске: `restart_self()` вызывает `quit()` / `shutdown()` перед стартом нового процесса, чтобы мёртвая иконка не висела над свежим экземпляром.

Сопутствующий конвейер ресурсов лежит в `tools/make-tray-icons.py`. Он рисует два состояния 32×32 (зелёная стрелка — «кодирование работает», жёлтая перечёркнутая стрелка — «пауза») средствами Pillow: 4-кратное суперсэмплирование, затем уменьшение LANCZOS; пишет ровно `32*32*4` байт RGBA в `crates/app/assets/tray-on.rgba` и `crates/app/assets/tray-off.rgba` (их забирает `include_bytes!`) и выдаёт превью в `.sandbox/tray-*.png`.

**Источники раздела**
- [tray.rs:1-60](file://crates/app/src/tray.rs#L1-L60)
- [main.rs:1-60](file://crates/app/src/main.rs#L1-L60)
- [Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)

## Структура проекта

Функциональность трея охватывает четыре слоя репозитория:

```mermaid
graph TB
    subgraph "Слой приложения (crates/app)"
        MAIN["main.rs<br/>spawn + обработчик IPC + перезапуск"]
        TRAY["tray.rs<br/>spawn / quit / toggle / menu"]
        RECORD["record.rs<br/>рекордер --set-hotkey"]
        ASSETS["assets/*.rgba<br/>встроенные PNG-данные RGBA"]
    end

    subgraph "Ядро (crates/core)"
        ENGINE["engine.rs<br/>Engine::set_enabled / is_enabled"]
        JOURNAL["journal.rs<br/>Journal::line"]
    end

    subgraph "Бэкенд Windows (crates/win)"
        WINLIB["lib.rs<br/>stop_listen / listen"]
        IPC["ipc.rs<br/>отправка сигнала / shutdown"]
        HOOK["hook.rs<br/>здесь блокирует listen"]
        CONSOLE_WIN["console_window.rs<br/>set_title / raise / протокол подъёма"]
    end

    subgraph "Инструменты (tools/)"
        PY["make-tray-icons.py<br/>генератор на Pillow"]
    end

    MAIN --> TRAY
    MAIN --> RECORD
    TRAY --> ENGINE
    TRAY --> JOURNAL
    TRAY --> CONSOLE_WIN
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
- [lib.rs:1-53](file://crates/win/src/lib.rs#L1-L53)
- [console_window.rs:1-469](file://crates/win/src/console_window.rs#L1-L469)

**Источники раздела**
- [tray.rs:1-60](file://crates/app/src/tray.rs#L1-L60)
- [main.rs:1-60](file://crates/app/src/main.rs#L1-L60)
- [Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)

## Ключевые компоненты

### `spawn(journal, engine)`

`spawn` — публичная точка входа, вызывается из `run()` после создания `Engine` и до старта низкоуровневого хука клавиатуры. Его обязанности:

1. Собрать именованный поток ("switch-tray"), выполняющий `run(journal, engine)`.
2. Записать получившийся `JoinHandle` в статический `WORKER`, чтобы `quit()` мог его дождаться.

Ошибки при старте намеренно отбрасываются — отсутствующая иконка трея никогда не должна мешать перехвату клавиш.

**Источники раздела**
- [tray.rs:105-115](file://crates/app/src/tray.rs#L105-L115)
- [main.rs:365-385](file://crates/app/src/main.rs#L365-L385)

### Цикл сообщений message-only окна

Функция `run()` строит `Menu`, добавляет пункты `SET_HOTKEY`, `SET_DOUBLE_HOTKEY` и `QUIT`, затем собирает `TrayIconBuilder` с `with_menu_on_left_click(false)`, чтобы левые клики переключали состояние, а не открывали меню. Колбэк `TrayIconEvent::set_event_handler`:

- Глотает двойной левый клик, чтобы подавить немедленное событие `Up`, идущее следом за двойным кликом Win32.
- На `Up` левой кнопки вызывает `toggle(&journal, &engine, &suppress)`.

После сохранения `TrayIcon` в слот `thread_local` `TRAY` и регистрации `THREAD_ID` цикл разбирает сообщения, пока `GetMessageW` не вернёт ≤ 0 (то есть `WM_QUIT`). Это обязательно: оконной процедурой владеет крейт `tray-icon`, а Windows направляет уведомления в `GetMessageW` того потока, который создал иконку.

**Источники раздела**
- [tray.rs:190-320](file://crates/app/src/tray.rs#L190-L320)

### `quit()` / Точки завершения работы

`quit()` выполняет двухшаговое закрытие:

1. Забирает `THREAD_ID` (сбрасывая в 0) и, если он ненулевой, шлёт потоку трея `PostThreadMessageW(WM_QUIT, …)` — это разблокирует цикл `GetMessageW`, потому что `PostQuitMessage` работает только «изнутри».
2. Забирает сохранённый дескриптор воркера и ждёт его (join): `TrayIcon` уничтожается и убирается из области уведомлений оболочки.

`tray::quit()` вызывается внутри `restart_self()` сразу после `switch_win::ipc::shutdown()` и перед запуском дочернего процесса. Порядок осмыслен: если сначала закрыть message-only окно и убрать иконку, новый экземпляр не подхватит устаревшую.

IPC-обработчик в `main.rs` в ветке `Reload` также вызывает `switch_win::stop_listen()`: цикл `listen` потока хука возвращается, и `run()` освобождает мьютекс экземпляра.

**Источники раздела**
- [tray.rs:117-135](file://crates/app/src/tray.rs#L117-L135)
- [main.rs:225-290](file://crates/app/src/main.rs#L225-L290)
- [lib.rs:40-51](file://crates/win/src/lib.rs#L40-L51)

### Интеграция с движком через `Arc<Mutex<Engine>>`

Трей хранит клон `Arc<Mutex<Engine>>`, переданный из `main.rs`. В `toggle()` он:

1. Проверяет и сбрасывает атомарный флаг `suppress` (защита от двойного клика).
2. Берёт лок движка, читает `is_enabled()` и вызывает `set_enabled(!enabled)`.
3. Строит новую иконку через `icon(!enabled)` и вызывает `tray.set_icon(Some(picture))`.
4. Обновляет подсказку через `tray.set_tooltip(Some(tooltip(enabled)))`.

Поскольку `Engine::set_enabled(on)` при выключении обнуляет внутреннее состояние (клавиши, удерживаемые во время паузы, не всплывают позже), переключение атомарно относительно потока хука: хотя `backend.listen(handler)` блокирует, мьютекс сериализует доступ из обоих потоков.

**Источники раздела**
- [tray.rs:322-358](file://crates/app/src/tray.rs#L322-L358)
- [engine.rs:96-125](file://crates/core/src/engine.rs#L96-L125)

### Пункты контекстного меню

`MenuEvent::set_event_handler` обрабатывает три идентификатора:

| ID | Заголовок | Эффект |
| --- | --- | --- |
| `SET_HOTKEY` | "Назначить одиночный хоткей" | Запускает новую консоль через `cmd.exe` с тем же exe и `--set-hotkey` |
| `SET_DOUBLE_HOTKEY` | "Назначить двойной хоткей" | То же, но с `--set-double-hotkey` |
| `QUIT` | "Выход" | Ставит флаг `quit` и постит `WM_QUIT`, чтобы `GetMessageW` вернулся |

Запуск окна записи дедуплицирован, но дедупликация больше не означает «клик отброшен». В статике `RECORD: Mutex<Option<(Child, String)>>` лежат живой ребёнок `cmd.exe` и маркер токена его окна. Пока этот ребёнок жив (`child.try_wait()` даёт `Ok(None)`), второй клик по тому же пункту не плодит второй рекордер, а поднимает существующее окно: вызывается `switch_win::console_window::raise(&token)`, в журнал идёт `tray: окно записи уже открыто (<flag>, токен <token>) — поднимаем: <protocol>`, а balloon «Окно записи поднято» говорит человеку, что рекордер ждёт именно в том окне. `Ok(Some(_))` (процесс исчез) либо ошибка сначала очищают слот, и такой клик уже открывает новое окно.

Токен придумывает трей, а не рекордер: `format!("{}-{}", std::process::id(), RECORD_SEQ.fetch_add(1, Ordering::SeqCst) + 1)` — pid трея плюс монотонный счётчик, потому что один pid не отличит первое окно записи от второго после перезапуска. Вниз токен уходит аргументом `--record-token <token>` в командной строке ребёнка. Только знающий токен способен снова найти окно, а само окно не принадлежит ни одному из наших процессов: у `cmd.exe` есть хост терминала, и из-под ConPTY `GetConsoleWindow()` отдаёт служебное невидимое окно `PseudoConsoleWindow` вместо того, что видно на экране, так что поиск по pid изначально бессмысленен.

После удачного запуска подъём делается не в этом потоке: отдельный поток `switch-record-raise` зовёт `raise_after_spawn(&token)`, который ждёт появления маркера до `SPAWN_ATTEMPTS = 30` раз с шагом `SPAWN_STEP_MS = 100` (хост переписывает заголовок асинхронно, поэтому маркера нет в тот же миг стартов ребёнка) и затем проходит цепочку подъёма. Поток трея сразу возвращается к циклу `GetMessageW` и продолжает отвечать на клики, пока тот поток ждёт.

**Источники раздела**
- [tray.rs:58-68](file://crates/app/src/tray.rs#L58-L68)
- [tray.rs:221-357](file://crates/app/src/tray.rs#L221-L357)
- [tray.rs:435-450](file://crates/app/src/tray.rs#L435-L450)
- [console_window.rs:258-329](file://crates/win/src/console_window.rs#L258-L329)

## Обзор архитектуры

Диаграмма ниже показывает взаимодействие во время работы: главный поток, поток трея и бэкенд хука.

```mermaid
sequenceDiagram
    participant Main as "main.rs run()"
    participant TrayT as "поток трея run()"
    participant Win as "Win32 GetMessageW"
    participant Engine as "Arc<Mutex<Engine>>"
    participant Hook as "backend.listen(handler)"

    Main->>TrayT: spawn(journal, engine)
    TrayT->>TrayT: строит Menu + TrayIconBuilder
    TrayT->>Win: цикл сообщений message-only окна
    TrayT->>Engine: кладёт Arc в thread_local TRAY
    Note over TrayT,Win: цикл ждёт WM_QUIT

    Main->>Hook: backend.listen(handler)
    Hook-->>Main: заблокирован (обработка хука)

    alt Левый клик (отпускание)
        Win->>TrayT: TrayIconEvent::Click(Left, Up)
        TrayT->>Engine: lock -> is_enabled()
        Engine-->>TrayT: bool
        TrayT->>Engine: set_enabled(!enabled)
        TrayT->>TrayT: set_icon / set_tooltip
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
- [tray.rs:190-320](file://crates/app/src/tray.rs#L190-L320)
- [main.rs:365-473](file://crates/app/src/main.rs#L365-L473)
- [engine.rs:96-125](file://crates/core/src/engine.rs#L96-L125)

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
    Store --> Handler["set_event_handler:<br/>DoubleClick.Left=suppress<br/>Click(Left,Up)=toggle()"]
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
- [tray.rs:190-320](file://crates/app/src/tray.rs#L190-L320)

### Компонент: `toggle()` — смена состояния и перерисовка

`toggle()` — единственное место, где трей меняет поведение приложения. Логика на схеме ниже:

```mermaid
flowchart TD
    Entry(["toggle(journal, engine, suppress)"]) --> SuppressCheck{"suppress.swap(false)?"}
    SupressCheck -->|true| ReturnEarly(["return — проигнорированный двойной клик"])
    SupressCheck -->|false| LockEngine["engine.lock()"]
    LockEngine --> LockOk{"guard получен?"}
    LockOk -->|Нет| LogPoisoned["log 'двигок недоступен'<br/>return"]
    LockOk -->|Да| ReadFlag["next = !guard.is_enabled()"]
    ReadFlag --> SetFlag["guard.set_enabled(next)"]
    SetFlag --> BuildIcon["icon(!enabled)"]
    BuildIcon --> IconOk{"ok?"}
    IconOk -->|Нет| LogIconErr["пишет ошибку иконки"] --> Return
    IconOk -->|Да| GetSlot["TRAY slot.borrow().clone()"]
    GetSlot --> SlotOk{"слот есть?"}
    SlotOk -->|Нет| LogNoSlot["log 'иконка недоступна'"] --> Return
    SlotOk -->|Да| SetIcon["tray.set_icon(Some(picture))"]
    SetIcon --> SetTooltip["tray.set_tooltip(Some(tooltip(enabled)))"]
    SetTooltip --> LogState["запись состояния переключения в журнал"]
    LogState --> Return(["return"])
```

**Источники диаграммы**
- [tray.rs:322-358](file://crates/app/src/tray.rs#L322-L358)

### Компонент: `spawn_record()` — одно окно, которое ищут по маркеру в заголовке

```mermaid
flowchart TD
    Click(["MenuEvent: SET_HOTKEY / SET_DOUBLE_HOTKEY"]) --> Lock["RECORD.lock()"]
    Lock --> State{"child.try_wait()"}
    State -->|"Ok(None) — окно живо"| Raise["console_window::raise(token)"]
    Raise --> LogRaise["журнал: «окно записи уже открыто … поднимаем: …»"]
    LogRaise --> BalloonUp["balloon: «Окно записи поднято»"] --> End(["выход — второго рекордера нет"])
    State -->|"Ok(Some(_)) или Err"| Reset["слот = None"]
    Reset --> Token["токен = pid + счётчик RECORD_SEQ"]
    Token --> Spawn["cmd.exe /c chcp 65001 >nul & switch.exe <flag> --record-token <токен> & echo. & pause<br/>CREATE_NEW_CONSOLE"]
    Spawn -->|Ok| BalloonOpen["журнал + balloon: «Окно записи открыто»"]
    BalloonOpen --> Thread["поток 'switch-record-raise'<br/>raise_after_spawn(token): до 30 × 100 мс"]
    Thread --> LogRaise2["журнал: «подъём окна записи (токен …): …»"]
    Spawn -->|Err| BalloonFail["журнал error + balloon: «Окно записи не открыто»"]
```

Сам подъём — не один вызов, а цепочка, потому что окно чужое. `raise()` сначала ищет верхнее окно, в заголовке которого лежит маркер `#QEXSW<токен>#` (`EnumWindows`, совпадение «содержит»: Windows Terminal дописывает к заголовку имя профиля). Поиск повторяется `SEARCH_ATTEMPTS = 12` раз с шагом `SEARCH_STEP_MS = 25`, так как хост применяет новый заголовок асинхронно. Если маркер так и не появился, модуль откатывается к собственному дескриптору из `GetConsoleWindow()`.

Дальше `attempt()` ведёт эскалацию и после каждого шага проверяет `GetForegroundWindow()` — сравнивая его с целевым окном и напрямую, и через `GetAncestor(…, GA_ROOT)`: фокус может держать дочерний элемент терминала, и тогда верхний уровень всё ещё наш:

1. `ShowWindow(SW_RESTORE)`, если `IsIconic()` сообщает, что окно свёрнуто.
2. `BringWindowToTop`, затем `SetForegroundWindow`.
3. `SwitchToThisWindow` — механизм переключения задач оболочки, который правилами защиты переднего плана не связан.
4. Если передний план так и не достался — `FlashWindowEx(FLASHW_ALL, 3)` как подстраховка, чтобы окно нашли хотя бы глазами.

Коды возврата этих функций намеренно не считаются признаком успеха: Windows регулярно отказывает в переднем плане, и трактовать отказ как ошибку значит потерять случай, когда `SwitchToThisWindow` всё-таки довёл дело. Итог и весь протокол попыток одной строкой через ` → ` уходят в журнал — только так потом понятно, какой именно вызов сработал.

**Источники диаграммы**
- [tray.rs:238-357](file://crates/app/src/tray.rs#L238-L357)
- [console_window.rs:157-179](file://crates/win/src/console_window.rs#L157-L179)
- [console_window.rs:263-363](file://crates/win/src/console_window.rs#L263-L363)

**Источники раздела**
- [tray.rs:58-68](file://crates/app/src/tray.rs#L58-L68)
- [console_window.rs:1-33](file://crates/win/src/console_window.rs#L1-L33)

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
| `ON_ARROW` | `(61, 220, 130, 255)` | Зелёная двойная стрелка ↔ — кодирование работает |
| `OFF_ARROW` | `(240, 176, 32, 255)` | Жёлтая двойная стрелка ↔ — пауза, отличие только цветом |
| `SLASH` | `(226, 68, 68, 255)` | Красная перечёркивающая линия поверх стрелки |
| `SLASH_HALO` | `BG` | Фоновая бороздка под красной линией |

Хелперы:

| Хелпер | Назначение |
| --- | --- |
| `u(v)` | Единицы раскладки → пиксели (`v * SCALE`) |
| `key(d)` | Скруглённая прямоугольная плашка фона на весь холст |
| `arrow(d, color)` | Двойная горизонтальная стрелка ←→: ось плюс левый/правый полигоны |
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
- [main.rs:225-290](file://crates/app/src/main.rs#L225-L290)
- [tray.rs:117-135](file://crates/app/src/tray.rs#L117-L135)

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

**Источники раздела**
- [Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)
- [tray.rs:60-70](file://crates/app/src/tray.rs#L60-L70)

## Вопросы производительности

- **`set_event_handler` вместо опроса.** Комментарий модуля объясняет, почему выбран глобальный `set_event_handler`, а не опрос `TrayIconEvent::receiver()`: эмпирическая проверка 2026-12-05 показала, что восемь переходов состояний накапливались за одну миллисекунду. Оболочка доставляет уведомления через `SendMessage` в оконную процедуру, пока `GetMessageW` ещё блокирован, поэтому посланные события складывались в пачку и обрабатывались разом, когда приходило следующее реально посланное сообщение, — пара кликов возвращала состояние к исходному («кликаю, ничего не меняется»). Обработчик библиотеки выполняется синхронно из оконной процедуры, так что очередь событий опустошается сразу.
- **Накладные расходы мьютекса.** Каждый toggle берёт `Mutex<Engine>`; `on_key` движка тоже его захватывает. Оба случая ограничены по частоте (на клик / на событие) и ничтожны по сравнению с захватом буфера обмена и запуском подпроцессов.
- **Аллокация иконки.** `icon(...)` каждый раз копирует встроенные байты в новый `Vec<u8>`. Это ничтожно на фоне перерисовки UI и освобождает `Icon` от требования `Sync` в глобальном замыкании.
- **Подавление двойного клика.** Атомарный `suppress` спасает от двух вызовов `toggle()` на двойной клик, вдвое сокращая лишнюю блокировочную работу.
- **Дедупликация окна записи.** Статический страж `RECORD` не даёт разрастись цепочке процессов-рекордеров, если пользователь быстро гоняет меню туда-сюда: повторный клик поднимает уже открытое окно вместо нового запуска. Ожидание маркера и сам подъём идут в отдельном потоке `switch-record-raise`, чтобы цикл `GetMessageW` трея не спал до трёх секунд; inline-подъём по второму клику ограничен `SEARCH_ATTEMPTS × SEARCH_STEP_MS` = те же ~300 мс.

**Источники раздела**
- [tray.rs:1-40](file://crates/app/src/tray.rs#L1-L40)
- [tray.rs:137-188](file://crates/app/src/tray.rs#L137-L188)
- [tray.rs:322-358](file://crates/app/src/tray.rs#L322-L358)

## Руководство по устранению неполадок

### Иконка в трее не появляется

| Симптом | Вероятная причина | Решение |
| --- | --- | --- |
| Нет иконки, процесс висит | Запуск под `--selftest` | `--selftest` намеренно пропускает создание трея; `run()` оборачивает `tray::spawn(...)` условием `if opts.selftest.is_none()` |
| Нет иконки, процесс вроде жив | У GUI-процесса нет консоли | Бинарник помечен `#![cfg_attr(windows, windows_subsystem = "windows")]`. Стандартные хэндлы готовит `prepare_stdio`; ошибки надо читать из файла журнала (`--print-log`), а не из stdout |
| Нет иконки, мелькнула и пропала | Устаревшие ассеты `*.rgba` | Перегенерировать: `python tools/make-tray-icons.py`, затем пересобрать `switch-app` |
| Нет иконки, крах при загрузке | Несовпадение размера ассета | Генератор обязан выдавать ровно `32*32*4` байт; константа `ICON_SIZE` в модуле должна совпадать |

### Другие частые проблемы

| Симптом | Причина | Решение |
| --- | --- | --- |
| Левый клик открывает меню вместо переключения | Не применён `with_menu_on_left_click(false)` | Убедиться, что `tray.rs` строит `TrayIconBuilder` с этим флагом (он стоит в `run()`) |
| Двойной клик ничего не делает | Логика флага suppress это предполагает | Обработчик двойного клика ставит `suppress = true`; последующее событие `Up` пропускается в `toggle` |
| Окно рекордера запускается много раз | Отравление слота `RECORD` | Статика защищена `Mutex<Option<(Child, String)>>`; отравенный лок пишет «tray error: состояние окна записи не узнать», сбрасывает слот, и следующий клик открывает новое окно |
| Второй клик отвечает «подняли», но окно не появилось | Право на передний план у чужого окна не выиграли | `raise()` пишет в журнал весь протокол («по маркеру → BringWindowToTop → SetForegroundWindow=… → SwitchToThisWindow → итог: foreground=…»). Отказ Windows — норма; подстраховка — `FlashWindowEx`, который мигает три раза, поэтому ищите мигающую плитку, а в заголовке окна маркер `#QEXSW<токен>#` |
| Маркер в заголовке так и не нашёлся | Рекордер ещё не стартовал, либо хост не успел переписать заголовок | Маркер пишет ребёнок (`record_and_save` → `console_window::set_title`), а не трей: смотрите в журнале строку `record: токен окна <token> заголовок=<true|false>`. Ложь вместе с «консоли нет» означает, что у ребёнка консоли нет вовсе |
| Сигнал Reload попал не в тот экземпляр | Поиск IPC-окна | `send_signal` нацеливается на первое подходящее окно через `switch_win::ipc::post`; убедитесь, что только один слушатель держит мьютекс экземпляра |
| После выхода иконка осталась | Цикл `get_message` не получил `WM_QUIT` | `quit()` постит через `PostThreadMessageW` по записанному `THREAD_ID`; проверьте, что `THREAD_ID` был ненулевым (на выходе из цикла он сбрасывается в 0) |

**Источники раздела**
- [tray.rs:105-135](file://crates/app/src/tray.rs#L105-L135)
- [tray.rs:190-320](file://crates/app/src/tray.rs#L190-L320)
- [console_window.rs:279-363](file://crates/win/src/console_window.rs#L279-L363)
- [make-tray-icons.py:1-35](file://tools/make-tray-icons.py#L1-L35)

## Заключение

Системный трей Windows — целевой минимальный UI для паузы/возобновления и выхода из слушателя, когда консольного окна нет. Это достигается так:

- Отдельный поток трея с message-only окном на цикле `GetMessageW`, чтобы оконная процедура крейта `tray-icon` работала рядом с собственным циклом сообщений хука.
- Хранение `Arc<Mutex<Engine>>`, чтобы `toggle()` мог безопасно переключать флаг `enabled`, пока `backend.listen(handler)` заблокирован.
- Использование `arc<Mutex<TrayIcon>>` через слот `thread_local`, чтобы не требовать от `TrayIcon` быть `Send`.
- Плотная интеграция с потоком перезапуска: `tray::quit()` вызывается до того, как `restart_self()` запустит дочерний процесс, а `PostThreadMessageW` разблокирует поток трея, чтобы тот отпустил хук через `stop_listen()`.
- Одно окно записи на пункт меню: `RECORD` хранит пару «живой ребёнок + маркер токена», повторный клик поднимает это окно средствами `switch_win::console_window` (поиск по `#QEXSW<токен>#`, цепочка подъёма, balloon), а ожидание маркера живёт в отдельном потоке `switch-record-raise`, чтобы иконка не выглядела зависшей.
- Встроенные заранее сгенерированные 32×32 RGBA-иконки (`include_bytes!("../assets/tray-*.rgba")`), которые готовит `tools/make-tray-icons.py` на Pillow: 4-кратный суперсэмплинг, уменьшение LANCZOS и принудительная полностью непрозрачная альфа — иначе AND-маска Windows по байту на пиксель рвёт изображение.

Для обновления графики нужно запустить Python-скрипт и пересобрать `switch-app`; иначе встроенные байты останутся устаревшими.

[Источники не нужны: раздел подводит итог без разбора конкретных файлов]

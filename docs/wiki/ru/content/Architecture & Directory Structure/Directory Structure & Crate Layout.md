# Структура каталогов и разбивка на крейты

<cite>
**Файлы, на которые ссылается этот документ**   
- [Cargo.toml](file://Cargo.toml)
- [switch.bat](file://switch.bat)
- [.gitignore](file://.gitignore)
- [.gitattributes](file://.gitattributes)
- [crates/core/Cargo.toml](file://crates/core/Cargo.toml)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/app/Cargo.toml](file://crates/app/Cargo.toml)
- [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml)
- [crates/core/src/lib.rs](file://crates/core/src/lib.rs)
- [crates/core/src/hotkey.rs](file://crates/core/src/hotkey.rs)
- [crates/core/src/input.rs](file://crates/core/src/input.rs)
- [crates/core/src/engine.rs](file://crates/core/src/engine.rs)
- [crates/core/src/config.rs](file://crates/core/src/config.rs)
- [crates/core/src/action.rs](file://crates/core/src/action.rs)
- [crates/core/src/journal.rs](file://crates/core/src/journal.rs)
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
- [crates/stub/src/main.rs](file://crates/stub/src/main.rs)
</cite>

## Содержание
1. [Введение](#введение)
2. [Структура проекта](#структура-проекта)
3. [Основные компоненты](#основные-компоненты)
4. [Обзор архитектуры](#обзор-архитектуры)
5. [Подробный разбор компонентов](#подробный-разбор-компонентов)
6. [Анализ зависимостей](#анализ-зависимостей)
7. [Вопросы производительности](#вопросы-производительности)
8. [Руководство по поиску неисправностей](#руководство-по-поиску-неисправностей)
9. [Заключение](#заключение)

## Введение

В документе описана верхняя компоновка workspace QEX Switch и объясняется, зачем каждый крейт лежит в `crates/`. Разобрано определение workspace в корневом `Cargo.toml` (resolver "3", список members, `[workspace.package]` с version/edition и общие `[workspace.dependencies]`), то, как каждый дочерний крейт закрепляет `serde`, `thiserror`, `chrono` и нужную часть фич `windows`, а также граф зависимостей из четырёх крейтов.

Workspace разделён на четыре крейта:

| Крейт | Ответственность |
| --- | --- |
| `switch-core` | Движок правил, разбор спецификаций хоткеев, таблицы перекодировки, загрузчик конфига, журнал; внутренних зависимостей нет. |
| `switch-win` | Реализация `InputBackend` на Win32: hook/inject/clipboard/console/instance/ipc/focus/window/vk. |
| `switch-app` | Разбор CLI для `switch.exe`, рекордер, трей. |
| `stub` | Отладочное действие `stub.exe`. |

Пятым членом workspace идёт окно настройки `switch-ui` (`crates/ui`) — отдельный короткий процесс на Tauri. Оно перечислено в `members`, но исключено из `default-members` и собирается своей командой `cargo build --release -p switch-ui`; почему так — в разделе про корневой манифест.

**Источники раздела**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)

## Структура проекта

Весь код на Rust лежит в `crates/`. Корень репозитория содержит только конфигурацию workspace и помощники запуска. В таблице ниже — роль каждого файла.

| Путь | Роль |
| --- | --- |
| `Cargo.toml` | Описание workspace: resolver = "3", members, значения пакета по умолчанию, общие зависимости. |
| `Cargo.lock` | Зафиксированное дерево зависимостей, которое строит Cargo. |
| `crates/core/` | Не зависящий от платформы движок правил, спецификация хоткея, таблицы перекодировки, конфиг, журнал, действия. |
| `crates/win/` | Бэкенд для Windows, реализующий `switch_core::input::InputBackend`. |
| `crates/app/` | CLI `switch.exe`, рекордер, иконка в трее; цель `[[bin]] name = "switch"`. |
| `crates/stub/` | Отладочное действие `stub.exe`, цель `[[bin]] name = "stub"`. |
| `switch.bat` | Меню запуска на Windows: находит `switch.exe` и вычисляет пути конфига и журнала. |
| `.gitignore` | Исключает `/target`, `/app`, `/.sandbox` и `*.log`. |
| `.gitattributes` | Правила EOL: LF для текста, CRLF для `*.bat`, binary для `*.exe`/`*.png`. |

Про `crates/` всё просто: каталог отделяет библиотечные крейты от корня workspace, держит артефакты сборки (`/target`) вне контроля версий и даёт каждому крейту собственный `Cargo.toml`. Корневой `Cargo.toml` перечисляет `members` явно, чтобы Cargo знал, какие каталоги входят в workspace.

```mermaid
graph TB
    Root["Cargo.toml<br/>workspace, резолвер 3"]
    Core["crates/core<br/>switch-core"]
    Win["crates/win<br/>switch-win"]
    App["crates/app<br/>switch-app / switch.exe"]
    Stub["crates/stub<br/>switch-stub / stub.exe"]
    Bat["switch.bat"]
    GitIgnore[".gitignore"]
    GitAttr[".gitattributes"]

    Root --> Core
    Root --> Win
    Root --> App
    Root --> Stub
    Bat --> App
    Root --> GitIgnore
    Root --> GitAttr
```

**Источники схемы**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [switch.bat:1-118](file://switch.bat#L1-L118)

**Источники раздела**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [.gitignore:1-4](file://.gitignore#L1-L4)
- [.gitattributes:1-4](file://.gitattributes#L1-L4)
- [switch.bat:1-118](file://switch.bat#L1-L118)

## Основные компоненты

### Корневой манифест workspace: `Cargo.toml`

Корневой манифест задаёт форму workspace:

- `resolver = "3"` — включает резолвер Cargo v3, который нужен `thiserror` 2.x и `windows` 0.62.
- `members` перечисляет крейты в порядке зависимостей: `crates/core`, `crates/win`, `crates/app`, `crates/stub` и окно настройки `crates/ui` (`switch-ui.exe`).
- `default-members` намеренно меньше списка `members`: в нём нет `crates/ui`. Окно собирается отдельной командой `cargo build --release -p switch-ui`, потому что Cargo объединяет features крейта `windows` между всеми пакетами одного запуска: вместе с Tauri к набору добавляется `Win32_UI_Controls`, в импортах `switch.exe` появляется `TaskDialogIndirect` из comctl32 версии 6, а её в системе нет без манифеста Common-Controls — слушатель умирает в загрузчике с `0xC0000139`, не успев написать в журнал ни строки.
- `[workspace.package]` задаёт `version = "0.1.0"` и `edition = "2024"`, дети наследуют их через `version.workspace = true` / `edition.workspace = true`.
- `[workspace.dependencies]` централизует общие зависимости: `serde` (version "1", `derive`), `serde_json` (version "1", `preserve_order`), `thiserror` ("2"), `chrono` ("0.4", default-features off, фичи `std` + `clock`), плюс целиком зависимость `windows`.

Зависимость `windows` закрепляет точный набор фич вместо включения всего подряд. Включены: `Win32_Foundation`, `Win32_UI_Input_KeyboardAndMouse`, `Win32_UI_WindowsAndMessaging`, `Win32_System_LibraryLoader`, `Win32_Security`, `Win32_System_Threading`, `Win32_System_DataExchange`, `Win32_System_Memory`, `Win32_System_Ole`, `Win32_System_Com`, `Win32_System_Com_StructuredStorage`, `Win32_System_Graphics_Gdi`, `Win32_System_Console` и `Win32_Storage_FileSystem`. Каждая соответствует реальному использованию:

| Фича | Зачем она нужна |
| --- | --- |
| `Win32_Foundation` | Базовые типы: `HWND`, `HANDLE`, `HGLOBAL`. |
| `Win32_UI_Input_KeyboardAndMouse` | `SendInput` и структуры событий клавиатуры/мыши. |
| `Win32_UI_WindowsAndMessaging` | `MessageBoxW`, циклы сообщений, оконные сообщения. |
| `Win32_System_LibraryLoader` | Динамическая загрузка системных DLL. |
| `Win32_Security` | Сигнатура `CreateMutexW` ссылается на `SECURITY_ATTRIBUTES`. |
| `Win32_System_Threading` | Примитивы потоков, нужные IPC. |
| `Win32_System_DataExchange` | `OpenClipboard`/`SetClipboardData`/`EnumClipboardFormats`. |
| `Win32_System_Memory` | `GlobalAlloc`/`GlobalLock`/`GlobalSize` для `CF_UNICODETEXT`. |
| `Win32_System_Ole` | Полный снимок буфера обмена через `OleGetClipboard`. |
| `Win32_System_Com` | `IDataObject`, `FORMATETC`, `STGMEDIUM`. |
| `Win32_System_Com_StructuredStorage` | Нужно объединённое поле `STGMEDIUM.hGlobal`; дополнительно требуется `Graphics_Gdi`. |
| `Win32_System_Graphics_Gdi` | Поддержка поверхностей GDI для structured storage. |
| `Win32_System_Console` | Консольная подсистема (привязка консоли, `CONOUT$`/`CONIN$`/`NUL`). |
| `Win32_Storage_FileSystem` | `CreateFileW` для консольных дескрипторов. |

**Источники раздела**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)

### Крейт `switch-core`

`crates/core/Cargo.toml` объявляет `name = "switch-core"` и наследует `version`/`edition` из workspace. Единственные зависимости — `serde`, `serde_json`, `thiserror` и `chrono`, все взяты из `[workspace.dependencies]` через `workspace = true`.

`lib.rs` реэкспортирует `Config`, `Engine`, `Fire`, `Outcome`, `Rule`, `RuleKind` из движка, `KeyId`, `PhysicalKey`, `Side`, `Spec`, `SpecError` из модуля hotkey и `BackendError`, `Control`, `EventHandler`, `InputBackend`, `KeyEvent` из input. Значит, `switch-core` показывает API без привязки к платформе, которое обязаны реализовать конкретные бэкенды.

**Источники раздела**
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/core/src/lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)

### Крейт `switch-win`

`crates/win/Cargo.toml` называет крейт `switch-win` и наследует version/edition. Он зависит от `switch-core`, `thiserror` и `windows` (всё через `workspace = true`). Примечательно: `serde` и `chrono` здесь не объявлены, потому что оконному бэкенду нужны только типы хоткеев и ввода из `switch-core`.

`lib.rs` реализует `InputBackend` как `WindowsBackend`, наружу выходят `listen` (через `KeyboardHook`) и `inject` (через `inject::send_keys`). Там же публикуется `stop_listen()` — помощник уровня процесса, который выключает единственный хук без экземпляра; он нужен консольному режиму записи, где поток хука приходится будить даже после того, как пользователь перестал печатать.

**Источники раздела**
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

### Крейт `switch-app`

`crates/app/Cargo.toml` называет крейт `switch-app` и объявляет `[[bin]] name = "switch" path = "src/main.rs"`. Обычные зависимости — `switch-core`, `chrono`, `serde`, `serde_json`. В `[target.'cfg(windows)'.dependencies]` добавлены `switch-win` и крейт `windows`, плюс `tray-icon = "0"` для иконки в трее (тот же `windows`-фон, что у проекта). Крейт `windows` здесь нужен, потому что цикл трея напрямую вызывает `GetMessageW`.

Отметим, что `switch-app` не закрепляет отдельный список фич `windows` — он наследует всё определение `[workspace.dependencies.windows]` ровно в том виде, в каком оно объявлено в корневом манифесте.

**Источники раздела**
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/app/src/main.rs:1-148](file://crates/app/src/main.rs#L1-L148)

### Крейт `stub`

`crates/stub/Cargo.toml` называет крейт `switch-stub` и объявляет `[[bin]] name = "stub" path = "src/main.rs"`. Зависимости: только `switch-core`, а в `[target.'cfg(windows)'.dependencies]` — `windows`. Крейт `windows` нужен здесь исключительно ради `MessageBoxW` для необязательного всплывающего окна, что закрыто `#[cfg(windows)]`.

**Источники раздела**
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)

## Обзор архитектуры

Четыре крейта образуют строгий слойный граф зависимостей. У `switch-core` внутренних зависимостей нет — он задаёт контракт. `switch-win` зависит от `switch-core` и `windows`. `switch-app` зависит и от `switch-core`, и от `switch-win`. `stub` зависит только от `switch-core`.

```mermaid
graph TD
    Core["switch-core<br/>crates/core"]
    Win["switch-win<br/>crates/win"]
    App["switch-app<br/>crates/app / switch.exe"]
    Stub["switch-stub<br/>crates/stub / stub.exe"]

    Core -- "без внутренних зависимостей" --> Core
    Win -- "зависит от switch-core" --> Core
    Win -- "зависит от крейта windows" --> Core
    App -- "зависит от switch-core" --> Core
    App -- "зависит от switch-win" --> Win
    App -- "зависит от крейта windows" --> Win
    Stub -- "зависит от switch-core" --> Core
```

**Источники схемы**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)

## Подробный разбор компонентов

### Таблица ответственности крейтов

| Крейт | Бинарник | Внутренние зависимости | Внешние зависимости | Ключевые модули |
| --- | --- | --- | --- | --- |
| `switch-core` | нет | нет | serde, serde_json, thiserror, chrono | action, config, engine, hotkey, input, journal, recode |
| `switch-win` | нет | `switch-core` | thiserror, windows | clipboard, console, focus, hook, inject, instance, ipc, vk, window |
| `switch-app` | `switch.exe` | `switch-core`, `switch-win` | chrono, serde, serde_json, windows, tray-icon | main, record, (трей) |
| `stub` | `stub.exe` | `switch-core` | windows | main |

**Источники раздела**
- [crates/core/src/lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/app/src/main.rs:1-148](file://crates/app/src/main.rs#L1-L148)
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)

### Диаграмма классов модулей `switch-core`

Библиотека ядра показывает немного модулей с понятными границами. На схеме ниже — их связи.

```mermaid
classDiagram
    class Config {
        +String hotkey
        +String double_hotkey
        +u64 double_press_window_ms
        +bool consume
        +Vec~Action~ actions
    }
    class Action {
        +String program
        +Vec~String~ args
        +BTreeMap env
    }
    class Engine {
        +Rules rules
        +Fire fire(spec, keys) Outcome
    }
    class Rule {
        +RuleKind kind
        +Spec spec
        +u8 press_count
        +u64 window_ms
        +bool consume
    }
    class Hotkey {
        +KeyId key_id
        +PhysicalKey physical_key
        +Side side
        +Spec spec
    }
    class InputBackend {
        <<trait>>
        +listen(on_event) Result
        +inject(keys, down) Result
    }
    class KeyEvent {
        +PhysicalKey key
        +bool down
        +bool injected
        +u64 at_ms
    }
    class Journal {
        +PathBuf path
        +open(path, mirror) Journal
        +stamp() String
    }
    class Recode {
        +recode_selection(text, rules) Outcome
    }

    Config --> Action : "содержит"
    Engine --> Rule : "использует"
    Rule --> Spec : "разбирает"
    InputBackend --> KeyEvent : "выдаёт"
    Journal --> Action : "пишет события"
    Recode --> Action : "запускает действие после перекодировки"
```

**Источники схемы**
- [crates/core/src/lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [crates/core/src/config.rs:1-40](file://crates/core/src/config.rs#L1-L40)
- [crates/core/src/engine.rs:1-40](file://crates/core/src/engine.rs#L1-L40)
- [crates/core/src/hotkey.rs:1-60](file://crates/core/src/hotkey.rs#L1-L60)
- [crates/core/src/input.rs:1-50](file://crates/core/src/input.rs#L1-L50)
- [crates/core/src/journal.rs:1-40](file://crates/core/src/journal.rs#L1-L40)

### Диаграмма классов бэкенда `switch-win`

```mermaid
classDiagram
    class InputBackend {
        <<trait>>
        +listen(on_event) Result
        +inject(keys, down) Result
    }
    class KeyboardHook {
        +listen(handler) Result
        +quit()
    }
    class WindowsBackend {
        -hook: KeyboardHook
        +new() WindowsBackend
        +default() WindowsBackend
    }
    class Inject {
        +send_keys(keys, down) Result
    }

    WindowsBackend ..|> InputBackend : "реализует"
    WindowsBackend --> KeyboardHook : "хранит"
    WindowsBackend --> Inject : "делегирует inject"
```

**Источники схемы**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/core/src/input.rs:1-50](file://crates/core/src/input.rs#L1-L50)

### Последовательность основного потока `switch.exe`

Функция `main()` в `crates/app/src/main.rs` разбирает аргументы, загружает конфиг, открывает журнал, а затем крутит слушатель и рекордер. Последовательность ниже повторяет реальный набор вызовов.

```mermaid
sequenceDiagram
    participant User as "Пользователь / switch.bat"
    participant Main as "main() в switch.exe"
    participant Args as "parse_args()"
    participant Cfg as "config::load()"
    participant Jnl as "Journal::open()"
    participant Run as "run() & listen()"
    participant Hook as "KeyboardHook.listen()"
    participant Engine as "Engine.fire()"
    participant Act as "action::resolve()"

    User->>Main: запуск switch.exe [args]
    Main->>Main: prepare_stdio() (cfg windows)
    Main->>Args: parse_args(env::args().skip(1))
    Args-->>Main: Options
    alt --help / --print-config / --print-log
        Main-->>User: печать и выход
    else обычный запуск
        Main->>Cfg: load(opts.config)
        Cfg-->>Main: LoadedConfig
        Main->>Jnl: Journal::open(resolve(dir, log_file), true)
        Jnl-->>Main: Journal
        Main->>Run: run(&loaded, &journal, &opts)
        Run->>Hook: listen(on_event)
        Hook->>Engine: передача KeyEvent
        Engine->>Act: resolve(action, config_dir, exe_dir)
        Act-->>Engine: ResolvedAction
        Engine-->>Hook: Control::{Pass,Consume,Stop}
    end
```

**Источники схемы**
- [crates/app/src/main.rs:1-148](file://crates/app/src/main.rs#L1-L148)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/core/src/config.rs:1-40](file://crates/core/src/config.rs#L1-L40)
- [crates/core/src/action.rs:1-40](file://crates/core/src/action.rs#L1-L40)

### Отладочное действие `stub.exe`

Бинарник `stub` читает переменные окружения, которые установило `switch-app` (`QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, `QEX_AT_MS`), и пишет помеченную строку либо в stdout, либо в файл журнала в режиме дополнения; по желанию он показывает окно сообщения Windows.

```mermaid
flowchart TD
    Start([stub main]) --> ParseArgs["Разбор --log / --popup / --note / --help"]
    ParseArgs --> HasHelp{"--help?"}
    HasHelp -->|Да| PrintHelp["вывод помощи через eprintln и возврат"]
    HasHelp -->|Нет| BuildLine["Сбор строки журнала: stamp(), pid, переменные окружения"]
    BuildLine --> HasLog{"передан --log?"}
    HasLog -->|Да| OpenLog["OpenOptions create append truncate=false open(path)"]
    OpenLog --> WriteLog["writeln(line) либо ошибка в eprintln"]
    HasLog -->|Нет| SkipLog["Пропуск записи в файл"]
    WriteLog --> PrintLine["println(line)"]
    SkipLog --> PrintLine
    PrintLine --> HasPopup{"--popup?"}
    HasPopup -->|Да| ShowPopup["MessageBoxW (Windows) либо eprintln"]
    HasPopup -->|Нет| End([выход])
    ShowPopup --> End
    PrintHelp --> End
```

**Источники схемы**
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)

**Источники раздела**
- [crates/app/src/main.rs:1-148](file://crates/app/src/main.rs#L1-L148)
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)

## Анализ зависимостей

### Использование фич `windows` по крейтам

Фичу `windows` включают только два крейта — `switch-win` и `switch-app`, и оба берут её целиком из `[workspace.dependencies]` корневого `Cargo.toml`. Ни один крейт не переопределяет и не сужает список фич, поэтому каждая фича из корневого манифеста транзитивно доступна везде, где используется `windows`:

- `switch-win` применяет `win32_input`, `win32_window_and_messaging`, `win32_system_dataexchange`, `win32_system_memory`, `win32_system_ole`, `win32_system_com_*`, `win32_system_gdi`, `win32_system_console` и `win32_storage_filesystem`.
- `switch-app` использует `windows` косвенно через `switch-win` (сам крейт объявляет `windows.workspace = true` в `[target.'cfg(windows)'.dependencies]`) и дополнительно напрямую вызывает `GetMessageW` через `windows`.
- `stub` применяет `windows` только ради `MessageBoxW`, что закрыто `#[cfg(windows)]`.

Зачем бинарнику приложения `windows_subsystem = "windows"`: атрибут объявлен в `crates/app/src/main.rs` строкой `#![cfg_attr(windows, windows_subsystem = "windows")]`. Он помечает процесс `switch.exe` GUI-приложением, поэтому двойной клик по исполняемому файлу не открывает окно консоли. Тот же файл всё равно подготавливает потоки через `prepare_stdio()` из `switch-win::console`, так что вывод уходит либо в родительскую консоль (запуск из `switch.bat`), либо в `NUL` (запуск двойным кликом).

Файлы вне крейтов, влияющие на сборку и запуск:

| Файл | Эффект |
| --- | --- |
| `.gitignore` | Исключает `/target`, `/app`, `/.sandbox` и `*.log`, чтобы артефакты сборки и рабочие журналы не попадали в историю изменений. |
| `.gitattributes` | Навязывает LF для текстовых файлов, кроме `*.bat` (CRLF); считает `*.exe`/`*.png` бинарниками. Так diffs в git остаются чистыми на любой платформе. |
| `switch.bat` | Ищет `switch.exe` сначала в `app\`, затем в `target\release`, потом в `target\debug`; опрашивает `--print-config` и `--print-log`, чтобы разложить относительные пути; поднимает GUI-бинарник через `start /wait`, чтобы интерактивные меню работали корректно. |

```mermaid
graph LR
    Root["корневой Cargo.toml<br/>[workspace.dependencies] windows"]
    SWin["switch-win<br/>windows.workspace = true"]
    SApp["switch-app<br/>windows.workspace = true (cfg windows)"]
    Stub["switch-stub<br/>windows.workspace = true (cfg windows)"]

    Root --> SWin
    Root --> SApp
    Root --> Stub
```

**Источники схемы**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)

**Источники раздела**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [.gitignore:1-4](file://.gitignore#L1-L4)
- [.gitattributes:1-4](file://.gitattributes#L1-L4)
- [switch.bat:1-118](file://switch.bat#L1-L118)
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)

## Вопросы производительности

- Крейт `windows` собирается с явным узким списком фич, а не со всеми сразу. Сгенерированные привязки остаются маленькими, и время сборки заметно меньше, чем при `* = true`.
- `chrono` подключён с `default-features = false` и фичами только `std` + `clock` — тяжёлое форматирование на регулярках, которое не используется, отключено.
- `thiserror` 2.x требует резолвер v3, он уже объявлен, поэтому костылей совместимости нет.
- Так как у `switch-core` нет внутренних зависимостей, он собирается очень быстро и агрессивно кэшируется.
- Относительные зависимости `path = "crates/..."` означают, что Cargo не обращается к registry за этими крейтами, поэтому локальная сборка проходит без сетевых запросов.

## Руководство по поиску неисправностей

Частые проблемы сборки и запуска с причинами — всё взято из реальной конфигурации:

1. **"Бинарник switch.exe не найден"** — `switch.bat` не обнаружил ни `app\switch.exe`, ни `target\release\switch.exe`, ни `target\debug\switch.exe`. Решается штатной сборкой `cargo build --release` (или просто `cargo build` для профиля dev); окно настройки собирается отдельно — `cargo build --release -p switch-ui`. Сборка всего workspace одной командой `--workspace --release` — не решение: она объединяет features крейта `windows`, и получившийся `switch.exe` умирает в загрузчике с кодом `0xC0000139`. После этого скрипт опрашивает `--print-config` и `--print-log`, чтобы не хардкодить пути.

2. **"Программа не вернула путь к конфигу"** — `--print-config` ничего не напечатал. Обычно собранный бинарник не смог подготовить stdio; убедитесь, что процесс реально стартовал (появляется ли новый процесс) и что `prepare_stdio()` отработал.

3. **Хоткеи не доходят до приложений** — флаг `consume` решает, скрывать ли событие от приложений. Используйте `--consume`, чтобы скрывать принудительно вопреки конфигу, или посмотрите путь журнала из `--print-log`.

4. **Отладочное действие заглушки не пишет журнал** — передайте `stub.exe` аргумент `--log <path>`; файл открывается с `create(true)`/`append(true)`/`truncate(false)`. Если путь некорректный, ошибки печатаются в stderr.

5. **Консоль не видна при двойном клике** — ожидаемое поведение. `windows_subsystem = "windows"` убирает консоль; берите её через `switch.bat` или запускайте из уже открытого терминала.

**Источники раздела**
- [switch.bat:1-118](file://switch.bat#L1-L118)
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)
- [crates/app/src/main.rs:1-148](file://crates/app/src/main.rs#L1-L148)

## Заключение

Workspace QEX Switch построен по чистой слоистой схеме: `crates/core` — полностью самодостаточный не зависящий от платформы движок правил; `crates/win` даёт единственную реализацию `InputBackend` на Win32, спрятанную за точным набором фич `windows`; `crates/app` обвязывает этими абстракциями CLI, рекордер и трей; `crates/stub` оставляет минимальное отладочное действие. Все крейты живут в `crates/` и находятся списком members корневого `[workspace]`, а `path = "crates/..."` разрешается локально, поэтому публикация на docsrs не требуется. Корневой `Cargo.toml` централизует версии и набор фич `windows`, так что каждый крейт закрепляет одинаковые варианты зависимостей. Файлы вне крейтов (`switch.bat`, `.gitignore`, `.gitattributes`) дополняют картину, делая семантику сборки, запуска и контроля версий одинаковой у всех разработчиков.

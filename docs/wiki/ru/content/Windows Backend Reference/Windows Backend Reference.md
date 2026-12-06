# Справочник по бэкенду Windows

<cite>
**Файлы, на которые ссылается этот документ**
- [Cargo.toml](file://Cargo.toml)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/core/Cargo.toml](file://crates/core/Cargo.toml)
- [crates/core/src/lib.rs](file://crates/core/src/lib.rs)
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/win/src/hook.rs](file://crates/win/src/hook.rs)
- [crates/win/src/inject.rs](file://crates/win/src/inject.rs)
- [crates/win/src/clipboard.rs](file://crates/win/src/clipboard.rs)
- [crates/win/src/console.rs](file://crates/win/src/console.rs)
- [crates/win/src/instance.rs](file://crates/win/src/instance.rs)
- [crates/win/src/ipc.rs](file://crates/win/src/ipc.rs)
- [crates/win/src/focus.rs](file://crates/win/src/focus.rs)
- [crates/win/src/window.rs](file://crates/win/src/window.rs)
- [crates/win/src/vk.rs](file://crates/win/src/vk.rs)
</cite>

## Содержание
1. [Введение](#введение)
2. [Структура проекта](#структура-проекта)
3. [Основные компоненты](#основные-компоненты)
4. [Обзор архитектуры](#обзор-архитектуры)
5. [Подробный анализ компонентов](#подробный-анализ-компонентов)
6. [Анализ зависимостей](#анализ-зависимостей)
7. [Вопросы производительности](#вопросы-производительности)
8. [Руководство по устранению неполадок](#руководство-по-устранению-неполадок)
9. [Заключение](#заключение)
10. [Приложения](#приложения)

## Введение

Крейт `switch-win` — бэкенд под Windows, реализующий платформонезависимый трейт `InputBackend` из `switch-core`. Задача в том, чтобы перевести абстрактную модель ввода (физические клавиши, события клавиш, правила хоткеев, снимки буфера обмена) в настоящие вызовы Win32, спрятав каждую системную деталь за чистым интерфейсом Rust — так основной движок не узнает, что работает под Windows.

Дерево модулей намеренно плоское: каждый файл владеет одной подсистемой и отдаёт только то, что нужно остальному крейту. Слой реэкспорта живёт в `lib.rs`: там собран `KeyboardHook` и наружу отданы `WindowsBackend` плюс общепроцессный помощник завершения `stop_listen()`.

Этот документ объясняет, как каждая подсистема изолирована за границей трейта, как договариваются потоки и циклы сообщений и как большое подмножество фич крейта `windows`, объявленное в workspace `Cargo.toml`, ложится на реальные места вызова.

## Структура проекта

Бэкенд Windows — девять сфокусированных модулей плюс маленький входной слой реэкспорта:

```mermaid
graph TB
    subgraph "switch-core"
        CoreLib["src/lib.rs<br/>реэкспорт InputBackend, KeyEvent,<br/>PhysicalKey, Control"]
        CoreInput["src/input.rs<br/>трейт InputBackend"]
        CoreHotkey["src/hotkey.rs<br/>PhysicalKey, Side, NamedKey"]
    end

    subgraph "switch-win"
        Lib["src/lib.rs<br/>WindowsBackend, stop_listen"]
        Hook["src/hook.rs<br/>цикл WH_KEYBOARD_LL + quit"]
        Inject["src/inject.rs<br/>синтетические клавиши через SendInput"]
        Clipboard["src/clipboard.rs<br/>OpenClipboard/Snapshot/OleGetClipboard"]
        Console["src/console.rs<br/>stdio для CONOUT$/CONIN$/NUL"]
        Instance["src/instance.rs<br/>CreateMutexW: единственный экземпляр"]
        Ipc["src/ipc.rs<br/>PostThreadMessageW: сигнальное окно"]
        Focus["src/focus.rs<br/>контекст окна фокуса"]
        Window["src/window.rs<br/>HWND владельца для буфера обмена"]
        Vk["src/vk.rs<br/>сопоставление Virtual-Key"]
    end

    Lib --> CoreInput
    Lib --> Hook
    Lib --> Inject
    Lib --> VK
    Hook --> VK
    Inject --> VK
    Clipboard --> CoreInput
    Ipc --> Hook
    Window --> Clipboard
    Focus --> Clipboard
    Console --> AppMain["app main<br/>(windows_subsystem windows)"]
```

**Источники схемы**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/win/src/clipboard.rs:1-1047](file://crates/win/src/clipboard.rs#L1-L1047)
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)
- [crates/win/src/instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)
- [crates/win/src/focus.rs:1-246](file://crates/win/src/focus.rs#L1-L246)
- [crates/win/src/window.rs:1-115](file://crates/win/src/window.rs#L1-L115)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

**Источники раздела**
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)

## Основные компоненты

Публичная поверхность бэкенда намеренно крошечная. `WindowsBackend` хранит единственный `KeyboardHook`, передаёт ему `listen` и `inject`, а `stop_listen()` гасит поток хука из любого другого потока.

| Символ | Модуль | Назначение |
| --- | --- | --- |
| `WindowsBackend` | `lib.rs` | Структурная реализация `InputBackend`; владеет `KeyboardHook` |
| `KeyboardHook` | `hook.rs` | Низкоуровневый хук `WH_KEYBOARD_LL` с собственным потоком цикла сообщений |
| `quit()` | `hook.rs` | Потокобезопасная остановка через `PostThreadMessageW(WM_QUIT)` |
| `send_keys` | `inject.rs` | Выдаёт синтетические нажатия через `SendInput` |
| `wait_for_release` / `force_release` | `inject.rs` | Обеспечивают отпускание физических клавиш перед синтетическим Ctrl+C |
| `acquire(name)` / `Guard` | `instance.rs` | Именованный мьютекс против второго слушателя |
| `spawn` / `shutdown` / `post` | `ipc.rs` | Окно-приёмник сигналов и межпроцессная маршрутизация |
| `current` / `blocked_reason` | `focus.rs` | Контекст окна фокуса для этапа-фильтра |
| `owner` | `window.rs` | HWND владельца на поток, требуемый `OpenClipboard` |
| `decode` / `encode` | `vk.rs` | Двустороннее сопоставление `PhysicalKey` и кодов Virtual-Key |

**Источники раздела**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Обзор архитектуры

Бэкенд Windows состоит из нескольких работающих вместе циклов сообщений. Понимание обязательно: часть сбоев рождается из времени жизни потоков и порядка в очередях.

```mermaid
sequenceDiagram
    participant App as "App main"
    participant Backend as "WindowsBackend"
    participant Hook as "KeyboardHook"
    participant Win as "Подсистема хуков Win32"
    participant Pump as "поток pump_messages"
    participant Handler as "замыкание EventHandler"

    App->>Backend: listen(on_event)
    Backend->>Hook: listen(on_event)
    Hook->>Pump: spawn pump_messages()
    Pump->>Win: SetWindowsHookExW(WH_KEYBOARD_LL, ...)
    Win-->>Pump: WH_KEYBOARD_LL callbacks
    Pump->>Hook: hook_proc(code, wparam, lparam)
    Hook->>Handler: dispatch(KeyEvent)
    Handler-->>Hook: Control::Pass / Consume / Stop
    Hook-->>Pump: LRESULT(1) if consumed
    Note over Pump: Loop until WM_QUIT or Stop
    App->>Hook: quit()
    Hook->>Pump: PostThreadMessageW(WM_QUIT)
    Pump->>Win: UnhookWindowsHookEx
```

**Источники схемы**
- [crates/win/src/lib.rs:25-51](file://crates/win/src/lib.rs#L25-L51)
- [crates/win/src/hook.rs:44-121](file://crates/win/src/hook.rs#L44-L121)

Второй независимый цикл живёт в `ipc.rs` и маршрутизирует сигналы `Reload`/`Takeover` из другого процесса через message-only окно собственного класса. Третий оконный объект живёт в `window.rs` и создаётся на каждый поток только затем, чтобы удовлетворить требование `OpenClipboard` к владельцу.

```mermaid
flowchart TD
    Start(["Пуск приложения"]) --> PrepareStdio["console::prepare_stdio()"]
    PrepareStdio --> AcquireInstance{"instance::acquire<br/>CreateMutexW"}
    AcquireInstance -->|Already exists| Abort["Выход: слушатель уже запущен"]
    AcquireInstance -->|Acquired| SpawnIpc["ipc::spawn(on_signal)"]
    SpawnIpc --> RunBackend["WindowsBackend.listen(on_event)"]
    RunBackend --> PumpLoop["цикл pump_messages"]
    PumpLoop --> GetMessage["GetMessageW"]
    GetMessage -->|MSG| Dispatch["TranslateMessage + DispatchMessageW"]
    GetMessage -->|<= 0| ExitHook["Unhook + выход"]
    Dispatch --> HookProc["hook_proc -> dispatch"]
    HookProc --> RuleMatch{"Control?"}
    RuleMatch -->|Pass| CallNext["CallNextHookEx"]
    RuleMatch -->|Consume| Hide["Вернуть LRESULT(1)"]
    RuleMatch -->|Stop| Quit["PostQuitMessage"]
```

**Источники схемы**
- [crates/win/src/console.rs:108-187](file://crates/win/src/console.rs#L108-L187)
- [crates/win/src/instance.rs:60-84](file://crates/win/src/instance.rs#L60-L84)
- [crates/win/src/ipc.rs:99-198](file://crates/win/src/ipc.rs#L99-L198)
- [crates/win/src/hook.rs:64-121](file://crates/win/src/hook.rs#L64-L121)

## Подробный анализ компонентов

### KeyboardHook — цикл сообщений

`KeyboardHook` — сердце бэкенда. Сам он хук не крутит: `listen` устанавливает его внутри внутренней функции `pump_messages`, которой принадлежит поток. Дизайн следует двум ограничениям, описанным в комментариях исходника:

1. Процедура хука обязана быть свободной функцией, поэтому замыкание-обработчик хранится в статическом мьютексе `HANDLER`, а не передаётся напрямую.
2. `PostQuitMessage` работает лишь на том потоке, который его вызвал, поэтому id потока хука прячется в статическом атомарном `HOOK_THREAD`, чтобы `quit()` мог попросить его завершиться.

| Аспект | Подробность |
| --- | --- |
| Общее состояние | `HANDLER: Mutex<Option<EventHandler>>`, `HOOK_THREAD: AtomicU32` |
| Установка | `SetWindowsHookExW(WH_KEYBOARD_LL, hook_proc, module_handle, 0)` |
| Цикл сообщений | цикл `GetMessageW`, `TranslateMessage`, `DispatchMessageW`, `UnhookWindowsHookEx` на выходе |
| Остановка | `quit()` отправляет `WM_QUIT` в `HOOK_THREAD` |
| Декодирование события | `vk::decode(vkCode, LLKHF_EXTENDED)` даёт `KeyEvent` |
| Поглощение | `LRESULT(1)` прячет клавишу от целевого приложения |

```mermaid
flowchart TD
    Entry(["set_win_hook_proc"]) --> HC_ACTION{"code == HC_ACTION?"}
    HC_ACTION -->|No| Next["CallNextHookEx(None, ...)"]
    HC_ACTION -->|Yes| Decode["vk::decode(vkCode, extended)"]
    Decode --> NoneKey{"Клавиша распознана?"}
    NoneKey -->|No| Next
    NoneKey -->|Yes| BuildEvent["Собрать KeyEvent{down, injected, at_ms}"]
    BuildEvent --> Dispatch["dispatch(event)"]
    Dispatch --> Result{"Control?"}
    Result -->|Pass| PassThrough["вернуть LRESULT(0)"]
    Result -->|Consume| Hide["вернуть LRESULT(1)"]
    Result -->|Stop| QuitMsg["PostQuitMessage(0) + вернуть LRESULT(1)"]
```

**Источники схемы**
- [crates/win/src/hook.rs:64-121](file://crates/win/src/hook.rs#L64-L121)

**Источники раздела**
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)

### inject.rs — выдача синтетического ввода

`send_keys` собирает массив структур `INPUT { type: INPUT_KEYBOARD }`, разрешает каждую `PhysicalKey` через `vk::encode`, переводит виртуальный код в скан-код вызовом `MapVirtualKeyW(MAPVK_VK_TO_VSC)`, ставит `KEYEVENTF_EXTENDEDKEY` когда нужно и `KEYEVENTF_KEYUP` для последовательностей отпускания, после чего один раз вызывает `SendInput`. Если принятых событий меньше запрошенных, возвращается `BackendError::Inject`.

Два помощника верхнего уровня защищают от классического залипания модификаторов, когда хук срабатывает, а пользователь ещё держит Ctrl:

- `wait_for_release(keys, timeout)` опрашивает `GetAsyncKeyState` по тем самым клавишам, которые вызвали хоткей, и возвращает те, что всё ещё нажаты после дедлайна.
- `force_release(keys)` синтезирует события отпускания для оставшихся клавиш, чтобы следующий синтетический Ctrl+C не прочитался как Ctrl+Shift+C.

**Источники раздела**
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)

### clipboard.rs — полный снимок буфера обмена

Модуль буфера обмена — самый большой компонент. Главная его сложность: снимок обязан вернуть *каждый* формат, который прежнее копирование положило в буфер, включая форматы с отложенной отрисовкой — они сообщают о своём существовании, но не держат байт по собственному `GetClipboardData`. Стратегия обработки:

- Классифицировать каждый перечисленный формат как текст (`CF_TEXT`, `CF_OEMTEXT`, `CF_UNICODETEXT`, `CF_LOCALE`, `CF_NULL`), содержимое (`CF_BITMAP`, `CF_DIB`, `CF_DIBV5`, `CF_ENHMETAFILE`, `CF_TIFF`, `CF_HDROP`, варианты DSP для изображений, плюс известные имена вроде `HTML Format`, `Rich Text Format`, `XML Spreadsheet`), объектный дескриптор (`CF_BITMAP`, `CF_ENHMETAFILE`, `DataObject`, `Ole Private Data`), маркер копирования строки (`MSDEVLineSelect`, `VisualStudioEditorOperationsLineCutCopyClipboardTag`) либо формат по имени файла/картинки.
- Вывести `BufferKind` (`Empty`, `Text`, `Image`, `Files`, `Mixed`) до чтения байт: от него зависит, как пересобирать буфер.
- Читать сырые байты через `GlobalAlloc`/`GlobalLock`/`GlobalSize`/`GlobalUnlock`, для дескрипторов, принадлежащих OLE, — отдельная обработка.
- Для форматов с отложенной отрисовкой, у которых `GetClipboardData` возвращает нулевой указатель, откатываться к `OleGetClipboard` → `IDataObject::GetData`, закрывая буфер обмена на время вызова, чтобы владелец мог в него отрисовать.

Критичные замечания по безопасности, задокументированные в модуле:

| Риск | Мера |
| --- | --- |
| `SetClipboardData` передаёт владение блоком системе — освобождать его нельзя | Блоки принадлежат буферу обмена, пока приложение их не отпустит |
| `GetClipboardData` возвращает заблокированный системный блок — не менять и не разблокировать сверх использования | Схема: заблокировать, взять срез, использовать, разблокировать |
| Форматы с отложенной отрисовкой возвращают нулевые указатели | Откат через `OleGetClipboard` |
| Зарегистрированные редакторские форматы вложили данные в дескриптор, а не в память — `GlobalLock` портит кучу | Классифицируются и пропускаются через `is_content_format` |
| Объектные дескрипторы падают на `GlobalLock` | Классифицируются как объектные и обходятся |

**Источники раздела**
- [crates/win/src/clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)

### console.rs — stdio в GUI-режиме

Когда бинарник собран с `#![cfg_attr(windows, windows_subsystem = "windows")]`, консоли у процесса нет вовсе, и `println!` паникует на первой записи. Помощник `prepare_stdio` решает это: он выполняется ровно один раз и возвращает, присоединился ли к родительской консоли и сколько дескрипторов заменил.

Его логика ветвится по трём наблюдаемым на практике условиям:

1. **Родительская консоль присоединена** (`AttachConsole(ATTACH_PARENT_PROCESS)` проходит) — перебиндить stdin/stdout/stderr на `CONIN$` и `CONOUT$` родителя.
2. **Консоли нет вовсе** (запуск двойным кликом) — направить все три потока в `NUL`, чтобы журналирование никогда не паниковало.
3. **Потоки уже перенаправлены** (канал, захват `cargo test`) — не трогать, иначе захваченный вывод сломается.

Существующая консоль обнаруживается рано через `GetConsoleWindow`, каналы и дисковые цели — через `GetStdHandle` плюс `GetFileType`, а устройства открываются `CreateFileW` с `OPEN_EXISTING`. Глобальный `PREPARED: OnceLock<(bool, u8)>` гарантирует идемпотентность. Диагностический `probe()` печатает получившиеся типы дескрипторов для отладки.

```mermaid
flowchart TD
    Start(["prepare_stdio"]) --> HasConsole{"GetConsoleWindow != NULL?"}
    HasConsole -->|Yes| Done(["Уже консольный процесс"])
    HasConsole -->|No| Attach["AttachConsole(PARENT)"]
    Attach --> LoopStd["Перебор STD_INPUT_HANDLE / OUTPUT / ERROR"]
    LoopStd --> Redirected{"Дескриптор перенаправлен?"}
    Redirected -->|Yes| Skip["Оставить дескриптор как есть"]
    Redirected -->|No| Decide{"Присоединились к родителю?"}
    Decide -->|Yes| OpenDevice["open_device(CONIN$ или CONOUT$)"]
    Decide -->|No| UseNul["open_device(NUL)"]
    OpenDevice --> SetStd["SetStdHandle (при сбое оставить прежний)"]
    UseNul --> SetStd
    SetStd --> More{"Ещё дескрипторы?"}
    More -->|Yes| LoopStd
    More -->|No| ClearErr["SetLastError(0)"]
    ClearErr --> Done
```

**Источники схемы**
- [crates/win/src/console.rs:108-187](file://crates/win/src/console.rs#L108-L187)

**Источники раздела**
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)

### instance.rs — запрет второго экземпляра

Низкоуровневый хук ставится на процесс, а хуки срабатывают в обратном порядке установки, поэтому два одновременно запущенных `switch.exe` сталкиваются: поздний поглощает клавиши, которые увидел бы ранний, и получается молчаливый симптом «программа не работает». Решение — целиком отказать второму слушателю через именованный мьютекс.

| Аспект | Подробность |
| --- | --- |
| Имя мьютекса | `Local\QEX.Switch.listener` (префикс области видимости сессии) |
| Создание | `CreateMutexW(None, true, name)` — `true` значит немедленное владение |
| Поиск коллизии | `GetLastError() == ERROR_ALREADY_EXISTS` |
| Владение | Структура `Guard` вокруг `HANDLE`; `Drop` зовёт `CloseHandle` |
| Путь ошибки | Возвращает `String` — CLI печатает причину и перестаёт слушать |

**Источники раздела**
- [crates/win/src/instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)

### ipc.rs — маршрутизация сигналов через оконное сообщение

Подсистема IPC позволяет новому процессу приказать работающему слушателю перечитать конфигурацию или корректно завершиться. Вместо глобального события регистрируется уникальный оконный класс `QEX.Switch.listener`, и отправитель находит окно по имени. Идентификаторы сообщений берутся из `RegisterWindowMessageW("QEX.Switch.reload")` и `"QEX.Switch.takeover"`, поэтому те же числовые id возвращаются в каждом процессе без договорённостей.

```mermaid
sequenceDiagram
    participant Sender as "Новый switch.exe"
    participant IPC as "ipc::post"
    participant Win as "FindWindowExW / PostMessageW"
    participant Receiver as "ipc::run()"
    participant Handler as "замыкание on_signal"

    Sender->>IPC: post(Signal::Reload)
    IPC->>Win: FindWindowExW(class="QEX.Switch.listener")
    Win-->>IPC: HWND
    IPC->>Win: PostMessageW(reload_msg_id, lParam=pid)
    Win->>Receiver: queued message
    Receiver->>Handler: handle(Signal::Reload, pid)
    Handler-->>Receiver: done
    Note over Receiver: Loop continues waiting for next message
```

Важные детали:

- `spawn(on_signal)` создаёт отдельный поток `"switch-ipc"`, регистрирует оконный класс (терпя `ERROR_CLASS_ALREADY_EXISTS`), создаёт окно `HWND_MESSAGE` и прячет и его `THREAD_ID`, и `IDS` сообщений в статических мьютексах.
- `shutdown()` отправляет `WM_QUIT` рабочему потоку и присоединяется к нему, так что окно умершего процесса уничтожено раньше, чем следующий экземпляр заявит имя класса.
- `wnd_proc` сверяет входящие id сообщений с зарегистрированными и передаёт обработчику `lParam`, приведённый к PID отправителя (зажат до ненулевого через `.max(0)`). Неизвестные сообщения уходят в `DefWindowProcW`, поэтому `WM_DESTROY` всё равно дренирует цикл.

**Источники раздела**
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)

### focus.rs — контекст окна фокуса

Фильтр фокуса отвечает на вопрос «стоит ли вообще пробовать перекодировать здесь?». Достаточно двух строк: имя процесса окна фокуса и имя его класса. Если хоть одна совпадает с эвристикой терминала, действие блокируется, а причина возвращается для журнала.

Эвристики разделены на два списка:

- `CONSOLE_CLASSES` — классы терминальных окон верхнего уровня (`CASCADIA_HOSTING_WINDOW_CLASS`, `PseudoConsoleWindow`, `ConsoleWindowClass`).
- `CONSOLE_PROCESSES` — длинный список терминальных бинарников от `alacritty.exe` до `zsh.exe`; сравнение регистронезависимое и без пути.

`current()` находит HWND фокуса, извлекает PID через `GetWindowThreadProcessId` и достаёт и имя класса (до 256 символов), и имя образа процесса (через `QueryFullProcessImageNameW` с `PROCESS_QUERY_LIMITED_INFORMATION`). Ошибки доступа трактуются как «обычный GUI», а не как блокировка: молча пропустить хоткей безопаснее, чем пробовать перекодировать во враждебном контексте.

**Источники раздела**
- [crates/win/src/focus.rs:1-246](file://crates/win/src/focus.rs#L1-L246)

### window.rs — HWND владельца буфера обмена

`OpenClipboard` требует окно-владелец; передача `NULL` привязывает буфер обмена к текущей задаче, ссылка на сервисное окно теряется, и последующие чтения того же буфера перечисляют ноль форматов. Решение — отдельное скрытое окно, регистрируемое один раз на процесс и создаваемое один раз на поток.

| Аспект | Подробность |
| --- | --- |
| Класс окна | `QEX.Switch.ClipboardOwner` |
| Заголовок | `QEX Switch clipboard owner` |
| Видимость | `HWND_MESSAGE` — невидимо, в Alt-Tab не попадает |
| Жизненный цикл | Создаётся один раз на поток через `thread_local! OWNER`, далее переиспользуется |
| Регистрация | Флаг `OnceLock<bool>` на весь процесс |
| Процедура | Всё отдаётся `DefWindowProcW`; собственной откачки сообщений нет |

Комментарий точно объясняет требование на поток: `OpenClipboard` отвергает окно чужого потока с `ERROR_INVALID_WINDOW_HANDLE (0x80070578)`.

**Источники раздела**
- [crates/win/src/window.rs:1-115](file://crates/win/src/window.rs#L1-L115)

### vk.rs — таблица констант Virtual-Key

Модуль — общий слой перевода между платформонезависимой моделью `PhysicalKey` и кодами виртуальных клавиш Win32. Он объявляет константы левых/правых модификаторов и специальных клавиш, держит таблицу `EXTENDED_VKS`, по которой синтетическому вводу ставится `KEYEVENTF_EXTENDEDKEY`, и даёт симметричные `decode` (путь хука) и `encode` (путь инъекции).

Заметные решения по сопоставлению:

- Различие левый/правый берётся из самого VK-кода (`VK_LCONTROL` против `VK_RCONTROL`), а не из опроса состояния модификаторов.
- Диапазоны покрывают ASCII-буквы (`0x41..=0x5A`), цифры (`0x30..=0x39`), функциональные клавиши (`0x70..=0x87`), цифровой блок (`0x60..=0x69`), а для остатка есть запасной путь `named_from_vk`.
- `encode` зеркалит это: буквы поднимаются в верхний регистр, цифры и функции мапятся по диапазону, именованные клавиши идут через `vk_from_named`.
- Enter цифрового блока помечается расширенным, чтобы нажатие ушло в Enter на NUM-клавиатуре, а не в обычный Enter.

```mermaid
classDiagram
    class PhysicalKey {
        +KeyId id
        +Side side
    }
    class KeyId {
        <<enum>>
        Ctrl
        Shift
        Alt
        Win
        Char
        Digit
        Function
        Numpad
        Named
    }
    class Side {
        <<enum>>
        Left
        Right
        Any
    }
    class VkModule {
        +u32 VK_LSHIFT
        +u32 VK_RSHIFT
        +u32 VK_LCONTROL
        +u32 VK_RCONTROL
        +u32 VK_RETURN
        -u32[] EXTENDED_VKS
        +decode(vk, extended) Option~PhysicalKey~
        +encode(key) Option~(u32, bool)~
        +is_extended(vk) bool
    }
    PhysicalKey --> KeyId : "содержит"
    PhysicalKey --> Side : "содержит"
    VkModule --> PhysicalKey : "декодирует в"
    VkModule --> PhysicalKey : "кодирует из"
```

**Источники схемы**
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

**Источники раздела**
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

## Анализ зависимостей

Крейт `switch-win` зависит только от `switch-core`, `thiserror` и крейта `windows`. Зависимость `windows` подтягивается через секцию `[workspace.dependencies]`, где подмножество фич объявлено явно, рядом с комментариями-обоснованиями.

| Группа фич | Включённые фичи | Кем используются |
| --- | --- | --- |
| Фундамент + потоки | `Win32_Foundation`, `Win32_System_Threading` | Все компоненты |
| Ввод | `Win32_UI_Input_KeyboardAndMouse` | `inject.rs` |
| Сообщения | `Win32_UI_WindowsAndMessaging` | `hook.rs`, `ipc.rs`, `window.rs` |
| Загрузчик библиотек | `Win32_System_LibraryLoader` | `hook.rs`, `ipc.rs`, `window.rs` |
| Атрибуты безопасности | `Win32_Security` | `instance.rs` (сигнатура `CreateMutexW`) |
| Обмен данными буфера обмена | `Win32_System_DataExchange` | `clipboard.rs` |
| Глобальная память | `Win32_System_Memory` | `clipboard.rs` |
| OLE + COM | `Win32_System_Ole`, `Win32_System_Com`, `Win32_System_Com_StructuredStorage`, `Win32_Graphics_Gdi` | `clipboard.rs` |
| Консоль | `Win32_System_Console` | `console.rs` |
| Файловая система | `Win32_Storage_FileSystem` | `console.rs` |

```mermaid
graph LR
    Core["switch-core<br/>InputBackend, KeyEvent,<br/>PhysicalKey, Control"]
    Hook["hook.rs"]
    Inject["inject.rs"]
    Clipboard["clipboard.rs"]
    Console["console.rs"]
    Instance["instance.rs"]
    Ipc["ipc.rs"]
    Focus["focus.rs"]
    Window["window.rs"]
    Vk["vk.rs"]
    Lib["lib.rs"]

    Lib --> Hook
    Lib --> Inject
    Lib --> Vk
    Hook --> Vk
    Inject --> Vk
    Clipboard --> Core
    Console --> Core
    Instance --> Core
    Ipc --> Hook
    Window --> Clipboard
    Focus --> Core
```

**Источники схемы**
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)

**Источники раздела**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Вопросы производительности

- **Отдача хука блокируется лишь на мгновение.** `dispatch` берёт статический мьютекс `HANDLER`, клонирует замыкание, отпускает страж и лишь затем берёт внутренний `Mutex<Option<EventHandler>>`. Так статический мьютекс не удерживается во время сопоставления правил, и поток хука остаётся отзывчивым.
- **Интервал опроса `GetAsyncKeyState`.** `wait_for_release` спит 10 мс между опросами — сознательный компромисс: достаточно часто, чтобы вовремя отклеить модификаторы, и не часто, чтобы не крутить холостой цикл.
- **`SendInput` собирается в пакет.** Все клавиши последовательности упаковываются в один массив `INPUT` и отправляются одним вызовом; возвращённое число проверяется, так что частичная отправка сообщается, а не теряется молча.
- **Регистрация класса кешируется.** И `window.rs::class_registered`, и `ipc.rs` рассчитывают на идемпотентность `RegisterClassW`, избегая повторных затрат на регистрацию.
- **Классификация буфера обмена идёт до чтения байт.** `buffer_kind` один раз проходит по списку форматов и заранее решает стратегию пересборки, поэтому на пустой или чисто текстовый буфер аллокации не тратятся.
- **Подмножество фич минимизировано.** workspace `Cargo.toml` перечисляет только реально используемые гейты фич `Win32_*`, что экономит время компиляции и размер бинарника против всего крейта `windows`.

[Источники не нужны: раздел даёт общие рекомендации]

## Руководство по устранению неполадок

### Хук не устанавливается при ограниченных правах

`SetWindowsHookExW` способен вернуть ошибку, когда процессу не хватает уровня привилегий. В `pump_messages` это превращается в `BackendError::Listen(e.to_string())`. Установка происходит на вызывающем потоке (не на потоке цикла), поэтому `BackendError` уходит прямо наружу из `listen`. Совет по диагностике: посмотреть строку ошибки в журнале и проверить, есть ли у вызывающего кода повышение UIPI относительно принимающих приложений.

### Несовпадение форматов даёт пустые снимки

Если в буфере обмена лежит зарегистрированный редакторский формат вроде `MSDEVLineSelect` или `VisualStudioEditorOperationsLineCutCopyClipboardTag`, вызов `GlobalLock` на нём портит кучу и способен завершить процесс с `STATUS_HEAP_CORRUPTION`. Модуль защищается, классифицируя такие записи как маркеры содержимого и пропуская их. Если новый редакторский формат роняет снимок — добавить его имя в подходящий список классификации (`CONTENT_NAMES`, `OBJECT_HANDLE_NAMES` или `IMAGE_NAMES`) и отметить как содержимое, чтобы снимок по-прежнему сообщал непустой результат.

### Застрявшие циклы сообщений

И `pump_messages` (хук), и `run` (IPC) крутятся на `GetMessageW`, пока тот не вернёт `<= 0`. Если ни туда, ни туда не пришёл `WM_QUIT`, поток живёт вечно:

- Поток хука останавливает `quit()`, отправляющий `WM_QUIT` в `HOOK_THREAD`. Если `HOOK_THREAD` всё ещё читается как `0`, хук не был установлен до конца, и отправлять нечему. От устаревших хуков защищаются проверкой результата установки до записи id потока.
- Поток IPC останавливает `shutdown()`: он отправляет `WM_QUIT` в `THREAD_ID` и присоединяется к рабочему. `WM_DESTROY` тоже отправляет `WM_QUIT`, поэтому уничтожение окна — второй путь дренажа цикла.
- Проверить совпадение имени оконного класса: `FindWindowExW` внутри `post` возвращает ошибку, если окна класса `QEX.Switch.listener` нет, что случается, когда слушатель запущен из другой пользовательской сессии.

### Паники stdio в GUI-режиме

Если `println!` паникует после `prepare_stdio`, вероятнее всего `SetStdHandle` не прошёл на одном из дескрипторов и прежний некорректный дескриптор сохранился. Модуль терпит это намеренно (при сбое возвращается `Ok(())`), но итоговый вывод в журнал потеряется. Фактические дескрипторы показывает `console::probe()` вместе с `--stdio-probe`; несовпадение типов между унаследованными `CHAR`-дескрипторами и новооткрытыми `CONOUT$` значит, что `AttachConsole` не присоединился.

### Второй слушатель молча конфликтует

Если запущены две копии программы, вторая выигрывает хук, но крадёт событие клавиши, из-за чего первая выглядит сломанной. `instance::acquire` замечает это через `CreateMutexW` плюс `ERROR_ALREADY_EXISTS` и возвращает ошибку со строкой "уже запущен". Проследить, чтобы вызывающий код считал любую ошибку `acquire` фатальной для слушателя, а `Guard` не отпускался раньше времени (иначе имя освободится досрочно).

### Синтетические клавиши ведут себя странно (залипшие модификаторы)

Даже после срабатывания хоткея пользователь может физически удерживать Ctrl/Shift: двойное правило решает на нажатии, и клавиши ещё в руках, тогда как одиночное срабатывает лишь когда зажатых не осталось, — там ожидание работает страховкой. Обычный синтетический Ctrl+C целевое приложение тогда читает как Ctrl+Shift+C. Перед синтетическим вводом нужен `wait_for_release`, а затем `force_release`, как документирует модуль инъекций. Без этого последующее синтетическое отпускание приходит поздно, а приложение видит настоящее (несинтетическое) отпускание, которое просто убирает клавишу из множества нажатых.

**Источники раздела**
- [crates/win/src/hook.rs:64-121](file://crates/win/src/hook.rs#L64-L121)
- [crates/win/src/clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)
- [crates/win/src/console.rs:108-187](file://crates/win/src/console.rs#L108-L187)
- [crates/win/src/instance.rs:60-84](file://crates/win/src/instance.rs#L60-L84)
- [crates/win/src/inject.rs:70-108](file://crates/win/src/inject.rs#L70-L108)

## Заключение

Бэкенд `switch-win` чисто прячет всё взаимодействие с Win32 за трейтом `InputBackend`, реализованным в `crates/win/src/lib.rs`. Каждая подсистема владеет ровно одной заботой:

- `hook.rs` ставит низкоуровневый хук клавиатуры и владеет потоком цикла сообщений плюс потокобезопасным путём остановки `quit()`.
- `inject.rs` выдаёт синтетические нажатия через `SendInput` и доводит до конца отпускание физических клавиш.
- `clipboard.rs` снимает и пересобирает буфер обмена целиком: текст, изображения, файлы и форматы с отложенной отрисовкой.
- `console.rs` даёт GUI-процессам возможность печатать логи, подключая `CONOUT$`/`CONIN$`/`NUL`.
- `instance.rs` оставляет единственный слушатель через именованный мьютекс области сессии.
- `ipc.rs` маршрутизирует команды перезагрузки (reload) и вытеснения (takeover) из другого процесса через message-only окно.
- `focus.rs` распознаёт терминальный контекст, чтобы фильтр перекодировки там молчал.
- `window.rs` даёт нужные буферу обмена HWND владельцев на поток.
- `vk.rs` обеспечивает двустороннее сопоставление `PhysicalKey` ↔ Virtual-Key, общее для хука и инъекции.

workspace `Cargo.toml` объявляет точное подмножество фич `windows`, каждая запись снабжена комментарием о месте вызова, поэтому след сборки остаётся маленьким.

[Источники не нужны: раздел подводит итог без разбора конкретных файлов]

## Приложения

### Итог ответственности модулей

| Модуль | Что видно за границей трейта | Основные внешние вызовы |
| --- | --- | --- |
| `hook.rs` | `KeyboardHook` реализует `InputBackend` | `SetWindowsHookExW`, `GetMessageW`, `PostQuitMessage`, `CallNextHookEx` |
| `inject.rs` | `send_keys` | `SendInput`, `MapVirtualKeyW`, `GetAsyncKeyState` |
| `clipboard.rs` | Логика полного снимка буфера | `OpenClipboard`, `EnumClipboardFormats`, `GetClipboardData`, `SetClipboardData`, `OleGetClipboard` |
| `console.rs` | `prepare_stdio`, `probe` | `AttachConsole`, `GetStdHandle`, `GetFileType`, `CreateFileW`, `SetStdHandle` |
| `instance.rs` | `acquire`, `Guard` | `CreateMutexW`, `CloseHandle`, `GetLastError` |
| `ipc.rs` | `spawn`, `shutdown`, `post` | `RegisterWindowMessageW`, `CreateWindowExW`, `FindWindowExW`, `PostMessageW`, `PostThreadMessageW` |
| `focus.rs` | `current`, `blocked_reason` | `GetForegroundWindow`, `GetWindowThreadProcessId`, `GetClassNameW`, `OpenProcess`, `QueryFullProcessImageNameW` |
| `window.rs` | `owner` | `RegisterClassW`, `CreateWindowExW` |
| `vk.rs` | `decode`, `encode`, `is_extended` | нет (чистое преобразование) |

**Источники раздела**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

# Компоненты бэкенда Windows (hook, inject, clipboard, ipc, instance, console, focus, window, vk)

<cite>
**Файлы, на которые ссылается этот документ**   
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/win/src/hook.rs](file://crates/win/src/hook.rs)
- [crates/win/src/inject.rs](file://crates/win/src/inject.rs)
- [crates/win/src/clipboard.rs](file://crates/win/src/clipboard.rs)
- [crates/win/src/ipc.rs](file://crates/win/src/ipc.rs)
- [crates/win/src/instance.rs](file://crates/win/src/instance.rs)
- [crates/win/src/console.rs](file://crates/win/src/console.rs)
- [crates/win/src/console_window.rs](file://crates/win/src/console_window.rs)
- [crates/win/src/focus.rs](file://crates/win/src/focus.rs)
- [crates/win/src/window.rs](file://crates/win/src/window.rs)
- [crates/win/src/vk.rs](file://crates/win/src/vk.rs)
- [crates/core/src/input.rs](file://crates/core/src/input.rs)
- [crates/core/src/hotkey.rs](file://crates/core/src/hotkey.rs)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
</cite>

## Содержание
1. Введение
2. Структура проекта
3. Основные компоненты
4. Обзор архитектуры
5. Подробный разбор компонентов
6. Анализ зависимостей
7. Вопросы производительности
8. Руководство по поиску неисправностей
9. Заключение

## Введение

Крейт `switch-win` реализует сторону Windows в бэкенде клавиатурного ввода, которым пользуется Switch. Он превращает сырые низкоуровневые события клавиатуры Win32 в `KeyEvent` для `switch-core`, при необходимости выполняет инъекцию синтетических нажатий, сохраняет и восстанавливает буфер обмена, не допускает второго процесса-слушателя, предоставляет наружу межпроцессную сигнализацию перезагрузки (`reload`) и вытеснения (`takeover`), возвращает стандартные потоки GUI-процесса в пригодную для работы консоль и — поскольку рекордер хоткеев живёт в консоли, окном которой мы не владеем, — находит и поднимает окно терминала, где эта консоль видна.

Публичный контракт живёт в `lib.rs`: одна структура `WindowsBackend`, реализующая `switch_core::input::InputBackend`, плюс глобальная функция `stop_listen()`, которая принудительно останавливает любой работающий цикл `listen()`. Именно этот интерфейс вызывает `crates/app/src/main.rs`, и там же `KeyboardHook.listen(...)` подключается к движку. Модули в `lib.rs` перечислены по алфавиту: `clipboard`, `console`, `console_window`, `focus`, `hook`, `inject`, `instance`, `ipc`, `vk`, `window`.

В этом документе разобран каждый модуль из `crates/win/src/`: ответственность, точки входа, стратегия синхронизации и режимы отказа, а в конце показано, как всё это собирается вместе.

## Структура проекта

Крейт объявляет десять модулей и одну строку зависимости сверх `windows`, `thiserror` и `switch-core`. Все FFI-привязки даёт крейт `windows`; прямых системных вызовов нет, только типизированные обёртки.

```mermaid
graph TB
    subgraph "Слой приложения"
        app_main["app/src/main.rs<br/>run(), подключение обработчика, listen()"]
    end

    subgraph "крейт switch-win"
        win_lib["win/src/lib.rs<br/>WindowsBackend, stop_listen()"]
        hook_mod["win/src/hook.rs<br/>KeyboardHook, pump_messages()"]
        inject_mod["win/src/inject.rs<br/>send_keys(), force_release()"]
        clipboard_mod["win/src/clipboard.rs<br/>Clipboard: снимок/запись"]
        ipc_mod["win/src/ipc.rs<br/>spawn(), post(), shutdown()"]
        instance_mod["win/src/instance.rs<br/>acquire(), Guard"]
        console_mod["win/src/console.rs<br/>prepare_stdio(), probe()"]
        console_window_mod["win/src/console_window.rs<br/>set_title(), top_window(), raise()"]
        focus_mod["win/src/focus.rs<br/>Focus, blocked_reason()"]
        window_mod["win/src/window.rs<br/>owner(), HWND только для сообщений"]
        vk_mod["win/src/vk.rs<br/>decode(), encode()"]
    end

    app_main --> win_lib
    win_lib --> hook_mod
    win_lib --> inject_mod
    hook_mod --> vk_mod
    inject_mod --> vk_mod
    clipboard_mod --> window_mod
    app_main --> ipc_mod
    app_main --> instance_mod
    app_main --> console_mod
    app_main --> console_window_mod
    app_main --> focus_mod
```

**Источники диаграммы**  
- [crates/win/src/lib.rs:1-53](file://crates/win/src/lib.rs#L1-L53)
- [crates/app/src/main.rs:360-642](file://crates/app/src/main.rs#L360-L642)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

**Источники раздела**  
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Основные компоненты

| Модуль | Ответственность | Точки входа | Стратегия синхронизации | Режимы отказа |
|---|---|---|---|---|
| `hook` | Ставит `WH_KEYBOARD_LL`, передаёт события движку правил, при необходимости поглощает или останавливает | `KeyboardHook::new`, `listen(on_event)`, `quit()` | Статик `Mutex<Option<EventHandler>>`; `AtomicU32 HOOK_THREAD`; блокировка на каждое событие и снятие перед колбэком | сбой `SetWindowsHookExW` → `BackendError::Listen`; отравленный мьютекс превращается в `Pass`; неотображённый `vkCode` молча уходит через `CallNextHookEx` |
| `inject` | Синтезирует последовательности клавиш через `SendInput` | `send_keys(keys, down)`, `wait_for_release`, `force_release` | Нет; расчёт на очередь ввода ОС | неизвестная `PhysicalKey` даёт `UnknownKey`; неполный счётчик `SendInput` даёт `Inject`; необработанные залипшие клавиши остаются вызывающему |
| `clipboard` | Полный снимок и восстановление форматов буфера обмена Win32, включая отложенную отрисовку | Структуры модуля `Clipboard`, `Peek`, `Backup`; чтение и запись через `OpenClipboard` | Пара open/close на каждую операцию; OLE-`STGMEDIUM` освобождается через `ReleaseStgMedium` | `GlobalLock` на ручках объектов портит кучу; неизвестный именованный формат приводит к порче кучи в `SetClipboardData`; `OleGetClipboard` с закрытым буфером блокирует отрисовщика |
| `ipc` | Односторонние сигналы Reload/Takeover уже слушающему процессу | `spawn(handler)`, `Signal::post`, `shutdown()` | Обработчики и идентификаторы в статиках под `Mutex`; join воркера в `shutdown` | `FindWindowExW` не находит класс → строковая ошибка; сбой `PostMessageW` → строковая ошибка наружу; отсутствие ID целевого потока в `shutdown` превращается в пустой вызов |
| `instance` | Ровно один слушатель на сеанс | `LISTENER`, `acquire(name)` возвращает `Guard` | Мьютекс ядра с именем `Local\QEX.Switch.listener` | сбой `CreateMutexW` → отформатированная строковая ошибка; `ERROR_ALREADY_EXISTS` → ошибка «уже запущено»; вызывающий обязан держать `Guard` живым до выхода |
| `console` | Делает `stdout`/`stderr`/`stdin` пригодными для работы внутри бинарника с `windows_subsystem = "windows"` | `prepare_stdio()`, `probe()` | Результат в общепроцессном `OnceLock<(bool, u8)>`; паник не бывает | сбой `AttachConsole` → молчаливый откат на `NUL`; перенаправленные ручки не трогаются, чтобы тестовые обёртки продолжали работать |
| `console_window` | Показывает человеку то окно терминала, где видно нашу консоль (окно записи хоткея) | `hwnd()`, `title_for(token)`, `own_token()`, `set_title(token)`, `top_window(token)`, `info(window)`, `describe(token)`, `raise(token)`, `raise_after_spawn(token)` | Синхронизации нет; состояние колбэка `EnumWindows` живёт на стеке вызывающего, ожидания сделаны через `thread::sleep` | нет консоли → `hwnd()` отдаёт `None`, а `describe()` пишет «консоли нет»; маркер не появился → поиск откатывается к `GetConsoleWindow()`; передний план не отдали → вместо подъёма окно мигает через `FlashWindowEx`, и `raise()` возвращает строку протокола, а не ошибку |
| `focus` | Определяет окно фокуса и решает, заблокировано ли перекодирование | `Focus`, `current()`, `blocked_reason(&Focus)` | Нет (чистая функция поверх маленькой структуры) | некорректное окно фокуса даёт `None`; отказ в ручке процесса даёт пустые имя и класс — и то и другое читается как «не терминал», что намеренно консервативно |
| `window` | HWND окна-владельца (только для сообщений), который требует `SetClipboardData` | `owner()` | thread-local `RefCell<Option<Option<HWND>>>`; класс регистрируется один раз на процесс через `OnceLock` | сбой регистрации класса даёт `None`; владение окном не на своём потоке вызывает `ERROR_INVALID_WINDOW_HANDLE (0x80070578)`, если ручку переиспользуют между потоками |
| `vk` | Соответствие между не зависящей от платформы `PhysicalKey` и кодами `VK_*` и флагами extended | `decode(vk, extended)`, `encode(key)`, `is_extended` | Нет; чистые константы и поиск по таблицам | неотображённый виртуальный код даёт `None` (событие пропускается); не-буквенный символ или цифра вне диапазона дают `None` |

**Источники раздела**  
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/win/src/clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)
- [crates/win/src/instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)
- [crates/win/src/console_window.rs:1-469](file://crates/win/src/console_window.rs#L1-L469)
- [crates/win/src/focus.rs:1-200](file://crates/win/src/focus.rs#L1-L200)
- [crates/win/src/window.rs:1-115](file://crates/win/src/window.rs#L1-L115)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

## Обзор архитектуры

На старте `main` готовит stdio, читает конфиг и журнал, захватывает мьютекс экземпляра, разбирает правила, создаёт действия, при желании прогоняет инъекцию в self-test, собирает замыкание-обработчик, поднимает трей, запускает приём IPC, строит движок, поднимает воркер-поток и в конце передаёт замыкание в `backend.listen(...)`. Этот вызов блокируется в `pump_messages()`: она ставит хук и владеет циклом `GetMessageW`. `Control::Stop`, пришедший из потока хука, корректно завершает цикл.

```mermaid
sequenceDiagram
    participant App as "main run()"
    participant Instance as "instance::acquire"
    participant IPC as "ipc::spawn"
    participant Engine as "Engine"
    participant Hook as "KeyboardHook.listen"
    participant Pump as "pump_messages"
    participant Proc as "hook_proc"
    participant Focus as "focus::current"

    App->>Instance: acquire(LISTENER)
    Instance-->>App: Guard
    App->>IPC: spawn(|signal,pid| ...)
    IPC-->>App: воркер-поток запущен
    App->>Engine: new(rules, ignore_injected)
    App->>Hook: listen(handler closure)
    Hook->>Pump: SetWindowsHookExW(WH_KEYBOARD_LL)
    Pump->>Pump: GetMessageW() loop
    Note over Pump: блокирует поток и владеет им до WM_QUIT
    Proc->>Proc: decode(vk, flags) -> KeyEvent
    Proc->>Hook: dispatch(event)
    Hook->>Engine: on_key(KeyEvent)
    Engine->>Focus: current() / blocked_reason()
    Focus-->>Engine: None or reason
    Engine-->>Hook: Control Pass|Consume|Stop
    alt Consume
        Hook-->>Proc: LRESULT(1), событие скрыто
    else Stop
        Proc->>Pump: PostQuitMessage(0)
        Pump выходит, UnhookWindowsHookEx
    else Pass
        Proc->>Proc: CallNextHookEx()
    end
```

**Источники диаграммы**  
- [crates/app/src/main.rs:360-642](file://crates/app/src/main.rs#L360-L642)
- [crates/win/src/hook.rs:40-121](file://crates/win/src/hook.rs#L40-L121)
- [crates/win/src/focus.rs:88-115](file://crates/win/src/focus.rs#L88-L115)

### Сквозной путь нажатия клавиши

```mermaid
flowchart TD
    A["ядро доставляет низкоуровневое событие клавиатуры"] --> B{"code == HC_ACTION?"}
    B -->|Нет| C["CallNextHookEx(code,wparam,lparam)"]
    B -->|Да| D["читать KBDLLHOOKSTRUCT"]
    D --> E["vk::decode(vkCode, LLKHF_EXTENDED)"]
    E -->|None| C
    E -->|Some| F["Build KeyEvent{down=!LLKHF_UP,<br/>injected=LLKHF_INJECTED, at_ms}"]
    F --> G["HANDLER.lock() -> clone -> drop"]
    G --> H{"handler Ok?"}
    H -->|Нет| C
    H -->|Да| I["on_event.invoke(Event)"]
    I --> J{"Control"}
    J -->|Pass| C
    J -->|Consume| K["вернуть LRESULT(1)"]
    J -->|Stop| L["PostQuitMessage(0)<br/>вернуть LRESULT(1)"]
    K --> M["система скрывает событие от приложений"]
    L --> N["pump_messages прерывает цикл GetMessageW<br/>UnhookWindowsHookEx()"]
```

**Источники диаграммы**  
- [crates/win/src/hook.rs:74-121](file://crates/win/src/hook.rs#L74-L121)
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

## Подробный разбор компонентов

### `hook.rs` — низкоуровневый хук клавиатуры

`KeyboardHook` намеренно не хранит состояние и весит один байт; всё настоящее состояние — статики модуля. Так выбрали, потому что процедура хука обязана быть свободной функцией, а свободная функция не может нести `self` напрямую. Перенос замыкания в `HANDLER` решает эту проблему и одновременно оставляет горячий путь дешёвым: `dispatch` копирует `Arc` под мьютексом и снимает блокировку до вызова.

Точки входа:

- `KeyboardHook::new()` — тривиальный конструктор.
- `listen(on_event)` — кладёт обработчик в `HANDLER`, вызывает `pump_messages()` и после этого очищает `HANDLER` независимо от результата.
- `quit()` — шлёт `WM_QUIT` в `HOOK_THREAD` из любого потока.

Стратегия синхронизации:

- `static HANDLER: Mutex<Option<EventHandler>>` сериализует присваивание во время `listen()` и одновременные колбэки хука, но дорогая часть сопоставления выполняется вне блокировки. Если мьютекс отравлен паникующим обработчиком, `dispatch` возвращает `Pass`, а не вешает приложения на дедлок.
- `static HOOK_THREAD: AtomicU32` хранит поток, которому принадлежит цикл сообщений. Порядок `SeqCst` консервативен, но здесь безвреден: значение пишут один раз на старте и читают при разборе.
- Сама процедура хука не держит ни одного Rust-лока через границы кода приложения.

Регистрация хука и цикл разбора сообщений:

- `SetWindowsHookExW(WH_KEYBOARD_LL, ...)` передаёт как `hmod` ручку *модуля*, которую вернул `GetModuleHandleW(None)`. Передача `NULL` ограничила бы установку таблицей хуков текущего рабочего стола/сеанса и нужна, чтобы хук надёльно срабатывал из бинарника GUI-подсистемы.
- `GetMessageW(&mut msg, None, 0, 0)` — классический цикл разбора сообщений. `got <= 0` означает, что пришёл `WM_QUIT` либо перебор завершился ошибкой: цикл выходит, вызывается `UnhookWindowsHookEx`, а `HOOK_THREAD` обнуляется.
- `TranslateMessage` вызывается безусловно для каждого сообщения; для клавиатурных сообщений её эффект почти идемпотентен, но так цикл остаётся идиоматичным.

Каналы завершения:

- **`Control::Stop`**: `hook_proc` шлёт `WM_QUIT` самому себе через `PostQuitMessage(0)`. Так умеет делать только владеющий поток, поэтому идентификатор потока сохраняли ещё при регистрации, а не искали на каждое событие.
- **`quit()`**: из другого потока отправляет `WM_QUIT` через `PostThreadMessageW`. Если `HOOK_THREAD` всё ещё ноль — то есть хук либо ещё не поставлен, либо цикл уже вышел, — вызов молча пропускается. Так намеренно избегается падение CLI-запусков, которые зовут `stop_listen()` в рамках обычного завершения после короткого `--selftest`.
- Отравленные мьютексы у вызывающих `quit()` не перехватываются; они проявляются паниками. Поскольку `quit` читает только атомик, отравление способно дойти до него лишь из тела `listen()` после того, как `pump_messages()` вернула ошибку, и даже тогда сохранённый идентификатор может быть валидным, поэтому попытка выполняется одна.

Частые ловушки и их митигации:

1. **Долгая работа внутри `dispatch`** — снята копированием ссылки на обработчик и снятием guard до вызова. Паника не оставляет зажатым ни одного Rust-лока, но приложения уже получили семантику `Control::Stop` либо не получили — зависит от тайминга; исход фиксирует журнал.
2. **Забытый `UnhookWindowsHookEx`** — вызов стоит в блоке после цикла, поэтому выполняется даже тогда, когда `GetMessageW` возвращает отрицательное значение. Ранние выходы внутри `unsafe`-области его бы пропустили; сегодня их нет.
3. **`PostQuitMessage` из чужого потока** — исключён: `GetCurrentThreadId()` читается до цикла, а запросы из других потоков идут через `PostThreadMessageW`.
4. **Порядок в цепочке `WH_KEYBOARD_LL`** — поздняя установка перекрывает ранних установщиков. `instance.rs` существует именно для того, чтобы на сеанс был только один установщик switch.

**Источники раздела**  
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/lib.rs:40-51](file://crates/win/src/lib.rs#L40-L51)

### `inject.rs` — синтетический ввод через `SendInput`

Модуль превращает `PhysicalKey` в настоящие нажатия системы: так self-test может сам вызывать свои хоткеи, а конвейер перекодировки — выдавать `Ctrl+C`/`Ctrl+V`.

Ответственность:

- `send_keys(keys, down)` прогоняет каждую `PhysicalKey` через `vk::encode`, переводит получившийся `VK_*` в код клавиши через `MapVirtualKeyW(VT_MAP_KEY)`, выставляет `KEYEVENTF_EXTENDEDKEY` и (или) `KEYEVENTF_KEYUP`, собирает всё в структуры `INPUT` и вызывает `SendInput`.
- `wait_for_release(keys, timeout)` опрашивает `GetAsyncKeyState` каждые десять миллисекунд, пока все целевые клавиши не сообщат «не удерживается» либо не наступит дедлайн, и возвращает всё ещё удерживаемые.
- `held_keys(keys)` отфильтровывает клавиши, у которых в `GetAsyncKeyState` стоит старший бит `0x8000`.
- `force_release(keys)` выдаёт синтетические `KEYEVENTF_KEYUP` для таких удерживаемых клавиш и возвращает их отображаемые имена для журнала.

Стратегия синхронизации: отсутствует. Это короткие функции с побочными эффектами, рассчитанные на выделенный воркер-поток, который запускает `main`. Они не трогают ни Rust-локи, ни поток хука.

Режимы отказа:

- `vk::encode`, вернувший `None`, даёт `BackendError::UnknownKey(key.display())`.
- Если `SendInput` принял меньше записей, чем передано, возвращается `BackendError::Inject(...)` с указанием несовпадения счётчиков.
- `wait_for_release` не отпускает залипшие модификаторы; вызывающий получает их явно и обязан передать в `force_release`. Документация этот контракт описывает прямо.

Зачем отличать синтетические события:

Клавиша, нажатая через `SendInput`, приходит в `hook_proc` с выставленным `LLKHF_INJECTED`, поэтому получается `KeyEvent { injected: true }`. Движок правил применяет `ignore_injected` из конфига (`false` для `--selftest`, иначе настроенное значение), чтобы синтетические нажатия не попали в правила и действия дважды. Без этой защиты цикл рекурсивно закрутился бы: отправка `Ctrl+C` вызывает действие, действие шлёт ещё нажатия, они вызывают его снова.

```mermaid
flowchart LR
    A["PhysicalKey[] + down"] --> B["vk::encode"]
    B -->|None| E["BackendError::UnknownKey"]
    B -->|OK| C["MapVirtualKeyW(vk, MAPVK_VK_TO_VSC)"]
    C --> D["собрать INPUT KEYBDINPUT<br/>wVk + wScan + dwFlags"]
    D --> F["SendInput()"]
    F --> G{"sent == inputs.len()?"}
    G -->|Нет| H["BackendError::Inject"]
    G -->|Да| I["Ok(())"]
```

**Источники диаграммы**  
- [crates/win/src/inject.rs:20-49](file://crates/win/src/inject.rs#L20-L49)
- [crates/win/src/vk.rs:118-157](file://crates/win/src/vk.rs#L118-L157)

**Источники раздела**  
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)

### `clipboard.rs` — снимок всех форматов, восстановление и отложенная отрисовка

Работа с буфером обмена — самый насыщенный модуль. Его задокументированная цель — чтобы перекодирование *работало*, а не просто копировался текст: современные приложения публикуют сразу несколько связанных форматов.

Что важно в области модуля:

- Константы задают стандартные форматы: `CF_TEXT`, `CF_OEMTEXT`, `CF_UNICODETEXT`, `CF_HDROP`, `CF_LOCALE`, `CF_NULL`, плюс семейства растровых изображений, метафайлов и картинок, а также DSP-варианты.
- `is_text_format` распознаёт обычный текст и маркеры локали, так что локаль трактуется как метаданные, а не отдельное содержимое.
- `CONTENT_NAMES` перечисляет известные *имена* форматов, несущих содержимое (`"HTML Format"`, `"Rich Text Format"`, `"XML Spreadsheet"`), потому что у части зарегистрированных форматов с содержимым идентификатор динамический и разрешается только по имени.
- `is_content_format` относит формат к читаемому содержимому: текст, растровые изображения, метафайлы, `CF_HDROP` и имена, связанные с картинками. Специфические маркеры редакторов — `MSDEVLineSelect` и `VisualStudioEditorOperationsLineCutCopyClipboardTag` — намеренно исключены.
- `OBJECT_HANDLE_NAMES` перечисляет `"DataObject"` и `"Ole Private Data"`: их опорные объекты — ручки Windows, а не блоки `HGLOBAL`. Применение `GlobalLock` к ним давало порчу кучу, наблюдавшуюся в `.sandbox/wer.txt` и `.sandbox/npp/live7.log`.
- `buffer_kind` сводит перечисленный список форматов к `BufferKind::Empty`/`Text`/`Image`/`Files`/`Mixed` при помощи трёх бит. Классификация выполняется *до* чтения байтов и определяет, как данные будут записаны обратно.
- `is_line_copy_marker` находит индикаторы в духе Notepad++, которые сообщают «копировать строку целиком без выделения». Их присутствие значит, что реального выделения текста не было, поэтому конвейер пропускает логику вставки. В комментарии зафиксировано, что чтение этих форматов на деле завершается ошибкой `ERROR_INVALID_HANDLE (6)`, а обратная запись роняет процесс, — поэтому как содержимое они игнорируются полностью.

Путь чтения:

1. Открыть буфер обмена окном-владельцем сообщений, которое возвращает `window::owner()`.
2. Перечислить все форматы через `EnumClipboardFormats`.
3. Для каждого прочитать `GetClipboardFormatNameW`, классифицировать и далее один из вариантов:
   - скопировать байты напрямую из `HGLOBAL` через `GlobalLock` и срез — для безопасных форматов с содержимым;
   - получить данные отложенной отрисовки через `OleGetClipboard` → `IDataObject::GetData` для форматов, у которых `GetClipboardData` вернул нулевой указатель;
   - пропустить форматы с ручкой объекта, не пробуя `GlobalLock`.

Путь записи:

- Выделить перемещаемую память через `GlobalAlloc(GMEM_MOVEABLE, size)`.
- Заблокировать, записать байты, разблокировать и передать `HANDLE` в `SetClipboardData`. После этого вызова право владения переходит системе; двойное освобождение фатально и описано в шапке модуля.
- Закрыть буфер обмена через `CloseClipboard`.

Оговорка про отложенную отрисовку:

Многие приложения регистрируют формат, но заполняют его только к следующему `GetClipboardData`. Тогда `GetClipboardData` возвращает `NULL`, и нужно пользоваться `OleGetClipboard`. Ключевое ограничение: на время OLE-получения буфер обязан оставаться *открытым*, потому что владельцу для отрисовки нужен тот же cookie `OpenClipboard`. Если закрыть буфер слишком рано, OLE либо падёт, либо отдаст устаревшие данные.

```mermaid
stateDiagram-v2
    [*] --> Open : "owner() + OpenClipboard(hwnd)"
    Open --> Enumerate : "EnumClipboardFormats()"
    Enumerate --> Classify : "для каждого формата"
    Classify --> ReadGDI : "содержимое + перемещаемый HGLOBAL"
    Classify --> DelayedOLE : "GetClipboardData == NULL"
    Classify --> SkipObject : "формат с ручкой объекта"
    Classify --> SkipMarker : "формат-маркер редактора"
    ReadGDI --> StoreBytes : "GlobalLock -> memcpy -> GlobalUnlock"
    DelayedOLE --> ReadOLE : "OleGetClipboard + GetData"
    ReadOLE --> StoreBytes
    StoreBytes --> WriteBack : "SetClipboardData(id, HANDLE)"
    WriteBack --> Close : "CloseClipboard()"
    Close --> [*]
```

**Источники диаграммы**  
- [crates/win/src/clipboard.rs:200-260](file://crates/win/src/clipboard.rs#L200-L260)
- [crates/win/src/window.rs:76-115](file://crates/win/src/window.rs#L76-L115)

**Источники раздела**  
- [crates/win/src/clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)

### `ipc.rs` — межпроцессная сигнализация перезагрузки и вытеснения

Модуль обеспечивает одностороннюю сигнализацию из свежего запуска командной строки в уже работающий слушатель. Сигнала два: `Reload` (пользователь поменял настройку в другом месте, например через `--set-hotkey`) и `Takeover` (новый слушатель должен вытеснить старый).

Проектные решения, зафиксированные в шапке файла:

- *Событие* имеет глобальные границы внутри сеанса входа, поэтому откликнулся бы любой процесс switch, — бесполезно.
- *Окно только для сообщений* с классом `QEX.Switch.listener` адресуется по имени, а `lParam` несёт PID отправителя, так что в журнале видно, кто именно просил.
- `RegisterWindowMessageW` вместо вручную выбранных значений `WM_APP + n` гарантирует, что все процессы сойдутся на одном числовом идентификаторе по зарегистрированной строке, и не даёт посторонним окнам случайно ответить.

Публичный API:

- `spawn(handler)` — кладёт `Arc<Handler>` в `HANDLER`, запускает `run` потоком `"switch-ipc"`, сохраняет `JoinHandle` в `WORKER`, а идентификатор потока — в `THREAD_ID`. Если запуск не удался, очистка убирает ссылки из статиков.
- `Signal::message_id(self)` — кодирует `"QEX.Switch.reload"` или `"QEX.Switch.takeover"` в UTF-16 и вызывает `RegisterWindowMessageW`. Это безопасно: ASCII-литералы корректны как UTF-16 и завершены нулём.
- `Signal::post(signal)` — находит окно только для сообщений через `FindWindowExW(None, None, CLASS, None)`, читает `GetWindowThreadProcessId` владельца найденного окна и отправляет `PostMessageW(message_id, WPARAM(0), LPARAM(sender_pid))`. При успехе возвращает pid слушателя — именно этот номер печатают CLI и журнал. Возвращает `Err(String)`, если окно не найдено (слушатель не запущен либо работает под другой учётной записью) или при сбое ОС.
- `shutdown()` — отправляет `WM_QUIT` сохранённому идентификатору потока, делает join воркера и очищает `HANDLER`.

Цикл сообщений и разбор:

- `run()` регистрирует класс (допуская `ERROR_CLASS_ALREADY_EXISTS`), создаёт окно `HWND_MESSAGE`, затем крутится в `GetMessageW`, пока не получит `WM_QUIT`.
- `WM_DESTROY` в `wnd_proc` шлёт `WM_QUIT` самому себе, чтобы владеющий поток чисто вышел из своего цикла.
- Неизвестные сообщения уходят в `DefWindowProcW`, чтобы сохранить поведение завершения, унаследованное от стандартной процедуры окна.
- Известные сообщения reload/takeover вызывают обработчик с `(signal, lparam as u32)`; обработчик получает `u32::max(0)` от pid отправителя — это защита от некорректного `lParam` от произвольных сторонних программ, зарегистрировавших то же имя сообщения.

Вопрос порядка при завершении:

Поскольку `post` разрешает имя окна динамически, выходящий процесс выглядел бы владельцем класса, пока не случится `WM_DESTROY` и окно не исчезнет. Пока `WORKER` жив (а вместе с ним и `WndClass` в памяти), старый слушатель остаётся находимым ровно столько, сколько нужно для финальной очистки. Поэтому `shutdown()` делает join, а не забывает воркера.

Частая ловушка — `PostThreadMessageW` без целевого потока:

Аналогичный механизм в `hook.rs` читает `HOOK_THREAD`, сравнивает с нулём и пропускает вызов, если слушать некому. `ipc::shutdown()` делает ту же проверку через `THREAD_ID.take()` и отбрасывает значение, если его нет. Оба защищают от `PostThreadMessageW` в отсутствующий или уже завершившийся поток, что закончилось бы ошибкой. `PostMessageW` внутри `post` нацелен на окно, найденное по имени, поэтому отсутствующий слушатель виден как явная ошибка, а не как молчаливое ничего — это важно, потому что вызывающий показывает пользователю «слушатель не найден».

```mermaid
sequenceDiagram
    participant A as "новый switch.exe<br/>--signal reload"
    participant B as "ipc::post"
    participant C as "работающий слушатель<br/>ipc::run"
    participant D as "ipc::shutdown"
    participant E as "другой процесс<br/>--signal takeover"

    A->>B: Signal::post(Reload)
    B->>B: FindWindowExW("QEX.Switch.listener")
    B->>B: GetWindowThreadProcessId → listener pid
    B->>C: PostMessageW(id, 0, pid_of_A)
    B-->>A: Ok(listener_pid)
    C->>D: handler(Signal::Reload, pid_of_A)
    D->>D: RESTART.store(true), stop_listen()
    A-->>E: выход, родитель перезапускает ребёнка
    E->>B: Signal::post(Takeover)
    note over B,E: то же имя, другой экземпляр
```

**Источники диаграммы**  
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)
- [crates/win/src/hook.rs:56-72](file://crates/win/src/hook.rs#L56-L72)

**Источники раздела**  
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)
- [crates/app/src/main.rs:642-830](file://crates/app/src/main.rs#L642-L830)

### `instance.rs` — единственный экземпляр через именованный мьютекс

Шапка точно описывает конфликт: хуки `WH_KEYBOARD_LL` действуют в пределах процесса, а Windows вызывает их в обратном порядке установки. Второй switch, который поглощает нажатия, прячет их от первого: тот кажется сломанным, хотя события честно получает. Вместо попыток разобраться, кому из них уступить, программа отказывается запускать второй слушатель.

Реализация:

- `LISTENER = "Local\\QEX.Switch.listener"` экспортируется. Префикс `Local\` ограничивает имя текущим сеансом входа, поэтому другой интерактивный пользователь на той же машине может запустить свой экземпляр.
- `struct Guard(HANDLE)` закрывает ручку в `Drop`. Без явного `CloseHandle` мьютекс ядра жил бы до завершения процесса, что ломало бы тесты, проверяющие повторный захват после drop.
- `acquire(name)` выделяет UTF-16, передаёт `true` в `bInitialOwner`, чтобы `CreateMutexW` сразу выдал владение, и проверяет `GetLastError() == ERROR_ALREADY_EXISTS`. При коллизии временная ручка закрывается, возвращается строковая ошибка с объяснением: второй экземпляр отобрал бы клавиши у первого.
- Тесты покрывают отказ на дублирующем имени, независимость разных имён и возврат доступности после drop.

Что видит пользователь при коллизии:

- Первый экземпляр пишет в журнал «слушатель единственный (мьютекс занят)».
- Второй экземпляр возвращает ошибку, и `main` печатает «второй экземпляр не запускаем: {reason}» и выходит, не трогая клавиатуру.

Частая ловушка: держать `Guard` в переменной `let _` — намеренный шаг, он *не* неиспользуемый. Если убрать, мьютекс освободится до возврата из `run()`, и откроется ровно то окно гонки, о котором предупреждает комментарий.

**Источники раздела**  
- [crates/win/src/instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)
- [crates/app/src/main.rs:360-380](file://crates/app/src/main.rs#L360-L380)

### `console.rs` — подключение stdio для бинарника с `windows_subsystem = "windows"`

Атрибут в `crates/app/src/main.rs` даёт бинарник GUI-подсистемы. Такой процесс не наследует консоль, поэтому `println!` упал бы паникой на первой же записи — кроме случаев запуска из `switch.bat`, где важна консоль родителя, и случаев, когда вывод уходит в трубу `cargo test` или PowerShell: замена ручек там сломала бы захват вывода тестов.

`prepare_stdio` разбирает все три случая:

1. Если `GetConsoleWindow()` уже возвращает ненулевое окно, процесс действительно консольный (типично для `cargo run` внутри терминала), и ничего не меняется.
2. Иначе предпринимается попытка `AttachConsole(ATTACH_PARENT_PROCESS)`. Успех означает, что нас запустили `cmd`/PowerShell, и `CONIN$`/`CONOUT$` доступны.
3. Для каждой из `STD_INPUT_HANDLE`, `STD_OUTPUT_HANDLE`, `STD_ERROR_HANDLE` сначала проверяется `redirected(which)` — она смотрит `GetStdHandle` плюс `GetFileType` на `FILE_TYPE_DISK`, `FILE_TYPE_PIPE` или `FILE_TYPE_REMOTE`. Перенаправленные ручки сохраняются как есть, чтобы тестовые обёртки продолжали работать.
4. Неперенаправленные ручки получают консольное устройство, созданное `AttachConsole`, а при неудаче подключения — `NUL`. Оба открываются через `CreateFileW` в специальном пространстве имён `\.\` с именами `CONIN$`, `CONOUT$` и `NUL`.
5. Заменённые ручки устанавливаются через `SetStdHandle`, а число замен считается для диагностики. В конце вызывается `SetLastError(WIN32_ERROR(0))`, чтобы снять остаточные коды ошибки: последующий код вроде `instance::acquire` читает `GetLastError()` и сам его не очищает.

`probe()` отражает подготовленное состояние в диагностическую строку, которую читает `--stdio-probe`; этот режим `main` вызывает до разбора аргументов в очень узкой тестовой ветке.

Почему `CONIN$` открывается только для чтения, а `CONOUT$` — для чтения и записи:

Константа `SHARE_READ_WRITE` объединяет `FILE_SHARE_READ | FILE_SHARE_WRITE`, и это необходимо: консолью одновременно пользуются несколько команд. Открытие `CONOUT$` на эксклюзивных правах заткнуло бы других потребителей.

Частая ловушка — изменять унаследованные трубы:

Комментарий прямо говорит, что сохранение дисковых и трубных ручек — намеренный шаг. Нарушение этого инварианта обрушает вывод `cargo test` и конвейеры `-Redirect` в PowerShell. Реализация защищает его корректно.

**Источники раздела**  
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)
- [crates/win/src/console_window.rs:1-469](file://crates/win/src/console_window.rs#L1-L469)
- [crates/app/src/main.rs:65-100](file://crates/app/src/main.rs#L65-L100)

### `console_window.rs` — окно терминала, в котором видно нашу консоль

`console.rs` делает рабочими потоки; этот модуль делает видимым окно. Их легко спутать, и путать не стоит: из-под ConPTY `GetConsoleWindow()` отдаёт служебное невидимое окно `PseudoConsoleWindow` процесса `cmd.exe`, а то, что человек видит на экране, — верхний уровень хоста терминала (`windowsterminal.exe` с классом `CASCADIA_HOSTING_WINDOW_CLASS`, либо `conhost.exe` с `ConsoleWindowClass` на легаси-пути). Наш процесс этому окну не хозяин: по pid оно не ищется, а право выйти на передний план ему дают не всегда.

Поэтому окно помечается изнутри. `title_for(token)` собирает `QEX Switch · запись хоткея · #QEXSW<токен>#`, и закрывающая решётка здесь не украшение: без неё поиск токена `1` нашёл бы окно токена `12`. `set_title(token)` отдаёт эту строку в `SetConsoleTitleW` и возвращает `false`, если `hwnd()` сообщает, что консоли нет вовсе: `SetConsoleTitleW` умеет отвечать «успех» GUI-процессу, которому показывать нечего.

`top_window(token)` перечисляет верхние окна через `EnumWindows` и ищет «содержит» (хост дописывает к заголовку имя профиля), останавливаясь на первом совпадении; `wait_for_marker()` повторяет перечисление `SEARCH_ATTEMPTS = 12` раз с шагом `SEARCH_STEP_MS = 25`, потому что хост применяет заголовок асинхронно. И только если маркера так и нет, модуль откатывается к `GetAncestor(GetConsoleWindow(), GA_ROOT)`, а затем к самой псевдоконсоли.

`info(window)` за один проход собирает всё, что нужно журналу: `Info { hwnd, host_pid, host, class, title, visible, iconic, foreground }`, где `host` получен через `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` и `QueryFullProcessImageNameW` и приведён к нижнему регистру. `Info::line()` печатает это одной строкой, `describe(token)` использует её для ответа «что видно сейчас», а `raise(token)` возвращает весь протокол попыток, склеенный через ` → `.

`raise()` — попытка, а не транзакция: `ShowWindow(SW_RESTORE)` для свёрнутого (`IsIconic()`), затем `BringWindowToTop` + `SetForegroundWindow`, затем `SwitchToThisWindow` (механизм переключения задач оболочки, который правилами защиты переднего плана не связан), и в конце `FlashWindowEx(FLASHW_ALL, 3)`, если окно так и не стало передним. После каждого шага `on_top()` сравнивает `GetForegroundWindow()` с целью и напрямую, и через `GetAncestor(…, GA_ROOT)`: фокус может держать дочерний элемент терминала. Коды возврата сознательно игнорируются — отказ Windows здесь норма, и считать его ошибкой значило бы выбросить единственный осмысленный признак, а именно фактическое состояние окна. `raise_after_spawn(token)` оборачивает тот же вызов с более долгим ожиданием маркера (30 × 100 мс) и задокументирована как «только из отдельного потока»: цикл сообщений трея обязан продолжать отвечать на клики.

Четыре юнит-теста закрывают чистую половину модуля (маркер внутри заголовка, несовпадение маркеров разных запусков, обычные заголовки вроде `QEX Switch` или голого `#QEXSW` не подходят, `own_token()` равен pid); Win32-часть проверяется не тестами, а протоколом в журнале.

**Источники раздела**
- [crates/win/src/console_window.rs:1-469](file://crates/win/src/console_window.rs#L1-L469)
- [crates/app/src/main.rs:950-1050](file://crates/app/src/main.rs#L950-L1050)
- [crates/app/src/tray.rs:238-357](file://crates/app/src/tray.rs#L238-L357)

### `focus.rs` — отслеживание окна фокуса и фильтр консоли

Модуль отвечает на один вопрос: *является ли окно в фокусе терминалом, а значит, должно ли совпадение хоткея считаться невидимым?*

Структура:

- `Focus { pid, process, class }` строится в `current()`. Если `GetForegroundWindow()` возвращает некорректное значение, `current()` даёт `None` — это сигнал «значимого окна фокуса нет»; вызывающий трактует его как обычное GUI, что верно, потому что перекодировать всё равно нечего.

`process_name(pid)` открывает процесс с `PROCESS_QUERY_LIMITED_INFORMATION`, вызывает `QueryFullProcessImageNameW` с `PROCESS_NAME_FORMAT(0)` (форма пути Win32), безусловно закрывает ручку, вычленяет последний компонент пути разбиением по `\` и `/` и переводит в нижний регистр. Пустая строка при отказе доступа или ошибке запроса — намеренное поведение: тогда фильтр пропускает совпадение, а не блокирует приложение только потому, что у Switch нет прав его рассмотреть.

`class_name(hwnd)` использует фиксированный буфер из 256 элементов `u16` (столько же, сколько исторически разрешено для имён классов в Win32) и декодирует через `String::from_utf16_lossy`. Пустой результат означает нечитаемый класс.

`blocked_reason(focus)` сначала сверяет класс со списком `CONSOLE_CLASSES`, затем имя процесса в нижнем регистре — с `CONSOLE_PROCESSES`. Вместе эти два списка покрывают `CASCADIA_HOSTING_WINDOW_CLASS` и `PseudoConsoleWindow` (семейство Windows Terminal), легаси-`ConsoleWindowClass`, плюс двадцать один известный шелл и эмулятор (`powershell.exe`, `pwsh.exe`, `conhost.exe`, `openconsole.exe`, `wt.exe`, `terminal.exe`, `alacritty.exe`, `wezterm.exe`, `fish.exe`, `zsh.exe` и другие).

Где стоит фильтр:

В замыкании-обработчике `main` движок выдаёт `fires`. За каждым срабатыванием идёт `current().and_then(blocked_reason)`. Если результат — `Some(reason)`, в воркер ставится задача `Task::Skipped(reason)` и возвращается `Control::Pass`: действие не выполняется, нажатия не скрываются. Это критично, потому что терминал понимает `Ctrl+C` как *завершение процесса*, и скрытие этой комбинации сделало бы терминалы неуправляемыми.

```mermaid
flowchart TD
    A["хоткей совпал"] --> B["focus::current()"]
    B -->|None| D["считать обычным GUI"]
    B -->|Some focus| C["blocked_reason(&focus)"]
    C -->|Some class| E["пропуск: вернуть Control::Pass"]
    C -->|Some process| E
    C -->|None| D
    D --> F["доставить срабатывание через Task::Deliver"]
    E --> G["лог 'gate: пропуск срабатывания'"]
```

**Источники диаграммы**  
- [crates/win/src/focus.rs:1-200](file://crates/win/src/focus.rs#L1-L200)
- [crates/app/src/main.rs:510-600](file://crates/app/src/main.rs#L510-L600)

**Источники раздела**  
- [crates/win/src/focus.rs:1-200](file://crates/win/src/focus.rs#L1-L200)

### `window.rs` — окно только для сообщений как владелец буфера обмена

Win32 требует `HWND` для `OpenClipboard`, и после вызова `EmptyClipboard` это окно становится владельцем новых данных буфера. Передача `NULL` привязывает данные к текущей *задаче* и снимает владельца; последующие читатели из того же процесса видят пустой список форматов, хотя содержимое на месте. Тесты от 2026-12-05 подтвердили именно этот сценарий отказа.

Окно:

- Зарегистрированный класс `QEX.Switch.ClipboardOwner` с заголовком `QEX Switch clipboard owner`; оба видны только инспекторам окон.
- `wnd_proc` переправляет всё в `DefWindowProcW`; собственных сообщений не обрабатывается.
- Создаётся через `CreateWindowExW` с родителем `HWND_MESSAGE`, то есть это окно только для сообщений: оно не видно в Alt+Tab и в инспекторах окон.
- `class_registered()` кеширует статус регистрации в общепроцессном `OnceLock<bool>`, чтобы второй поток, регистрирующий тот же класс, не получил ошибку.
- `owner()` хранит состояние в `thread_local!` как `Option<Option<HWND>>`: `None` — «ещё не пробовали», `Some(None)` — «пробовали, не вышло, не повторять», `Some(Some(hwnd))` — успех. Так избегают повторных заведомо неудачных попыток на каждой операции с буфером.

Привязка к потоку:

В документации отмечено, что `OpenClipboard` требует, чтобы окно принадлежало вызывающему потоку. Создание окна в одном потоке и передача ручки в другой на тестовой машине давали `ERROR_INVALID_WINDOW_HANDLE (0x80070578)`. Поэтому `OWNER` — thread-local.

Жизненный цикл:

Окно живёт до завершения владеющего его потока. Поскольку зарегистрированный класс живёт до конца процесса, это гарантирует: все данные буфера обмена, добавленные этим потоком, будут забраны, когда поток завершится, — ровно то поведение, которое описано в шапке модуля.

Частая ловушка: создать глобальный `HWND` и раздавать его между потоками. Правильный образец — тот, что реализован здесь: по одному окну-владельцу только для сообщений на поток, регистрация класса общая.

**Источники раздела**  
- [crates/win/src/window.rs:1-115](file://crates/win/src/window.rs#L1-L115)
- [crates/win/src/clipboard.rs:380-410](file://crates/win/src/clipboard.rs#L380-L410)

### `vk.rs` — соответствие констант виртуальных клавиш

`vk` — переводной слой между `switch_core::hotkey::PhysicalKey` и пространством `VK_*` в Win32, включая различие по флагу extended, которое отделяет правые модификаторы и навигацию с цифровой клавиатуры.

Экспорты:

- Псевдонимы VK: `VK_LSHIFT`, `VK_RSHIFT`, `VK_LCONTROL`, `VK_RCONTROL`, `VK_LMENU`, `VK_RMENU`, `VK_LWIN`, `VK_RWIN`, `VK_APPS`, `VK_RETURN`.
- `EXTENDED_VKS`: правые модификаторы плюс Home, End, PageUp, PageDown, Delete, Insert, Numpad Divide. `is_extended(vk)` проверяет вхождение в список.
- `decode(vk, extended)`: восстанавливает `PhysicalKey`. Отдельные случаи — `VK_APPS` → `Named(Menu)`, Enter с цифровой клавиатуры определяется исключительно по `extended` (потому что `VK_RETURN` с флагом extended приходит от Enter на NUM-блоке, а не от обычного Enter), диапазоны букв `0x41..=0x5A`, диапазоны цифр `0x30..=0x39`, диапазоны функциональных клавиш `0x70..=0x87` (смещение `0x6F`), диапазоны цифровой клавиатуры `0x60..=0x69`, а для именованных клавиш — запасной путь через `named_from_vk`.
- `encode(key)`: обратное отображение. Неопределённость левая/правая снимается выбором левой вариации, когда для Ctrl/Shift/Alt/Win запрошен `Side::Any`. Символы переводятся в верхний регистр и отбраковываются, если это не ASCII-буква. Цифры отображаются в `0x30 + d`, функциональные — в `0x6F + f` только внутри `1..=24`, цифровая клавиатура — в `0x60 + n` только при `< 10`, именованные клавиши идут через `vk_from_named`. Флаг extended считается из `is_extended(vk)` плюс явное исключение для `NamedKey::NumpadEnter`.
- `vk_from_named(n)`: отображает каждый поддерживаемый вариант `NamedKey` в его `VK_*`. Примечательно: `NamedKey::Enter` и `NamedKey::NumpadEnter` оба дают `VK_RETURN`; различие возможно только если вызывающий смотрит на `extended`.

Семантика возврата:

Оба направления возвращают `Option`. Если отображения нет, событие отбрасывается, а не подменяется мусором. Для декодирования это значит, что неотображённые OEM-клавиши молча проходят дальше; для кодирования `send_keys` превращает это в `BackendError::UnknownKey`. Асимметрия намеренная: сбои ввода должны редко ломать интерфейс, тогда как синтез непонятной клавиши — всегда ошибка конфигурации.

```mermaid
flowchart TD
    A["PhysicalKey{id, side}"] --> B{"id == Char?"}
    B -->|Да| C["to_ascii_uppercase()<br/>отказать, если не буква"]
    B -->|Нет| D{"id == Digit/Function/Numpad/Named?"}
    D -->|Range OK| E["0x30+d / 0x6F+f / 0x60+n"]
    D -->|Named| F["vk_from_named(n)"]
    D -->|Mod| G{"side == Right?"}
    G -->|Да| H["вариант R*"]
    G -->|Left/Any| I["вариант L*"]
    C --> J["vk + is_extended?"]
    E --> J
    F --> J
    I --> J
    H --> J
    J --> K{"is_extended or NumpadEnter"}
    K --> L["Option((vk, bool))"]
```

**Источники диаграммы**  
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

**Источники раздела**  
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

## Анализ зависимостей

```mermaid
graph LR
    core_input["core::input<br/>InputBackend, Control, KeyEvent"] --> win_lib["win/lib.rs"]
    core_hotkey["core::hotkey<br/>PhysicalKey, Side, KeyId, NamedKey"] --> vk_mod
    core_clipboard["core::clipboard<br/>Clipboard, Backup"] --> clipboard_mod
    win_lib --> hook_mod
    win_lib --> inject_mod
    hook_mod --> vk_mod
    inject_mod --> vk_mod
    clipboard_mod --> window_mod
    app_main["app/main.rs"] --> win_lib
    app_main --> ipc_mod
    app_main --> instance_mod
    app_main --> console_mod
    app_main --> console_window_mod["win/console_window.rs<br/>set_title(), top_window(), raise()"]
    app_main --> focus_mod
```

**Источники диаграммы**  
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/win/src/hook.rs:1-18](file://crates/win/src/hook.rs#L1-L18)
- [crates/win/src/inject.rs:1-18](file://crates/win/src/inject.rs#L1-L18)
- [crates/win/src/clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)
- [crates/app/src/main.rs:360-642](file://crates/app/src/main.rs#L360-L642)

Сводка связности:

- `hook.rs` зависит от `vk`, `core::input` и пространств имён `Win32`: хуки, потоки, обработка сообщений. Наружу отдаёт `KeyboardHook` и `quit`.
- `inject.rs` зависит только от `vk` и `core::input`; он намеренно автономен и концептуально мог бы управлять чем угодно из выделенного воркер-потока.
- `clipboard.rs` зависит от `core::clipboard` плюс от многих подсистем Win32 (`Foundation`, `System::Com`, `System::DataExchange`, `System::Memory`, `System::Ole`) и от `window::owner`.
- `ipc.rs` зависит от оконных, поточных, загрузочных и посылающих сообщения API Win32. От хука не зависит; их связывает `main`.
- `instance.rs` зависит только от `Foundation`, `Threading` и `core::PCWSTR`.
- `console.rs` зависит от `Foundation`, `Storage::FileSystem` и `System::Console`.
- `console_window.rs` зависит от `System::Console` (`GetConsoleWindow`, `SetConsoleTitleW`), `Threading` (`OpenProcess`, `QueryFullProcessImageNameW`) и `UI::WindowsAndMessaging` (`EnumWindows`, `ShowWindow`, `SetForegroundWindow`, `SwitchToThisWindow`, `FlashWindowEx`). До `WindowsBackend` он не доходит: вызывают его рекордер (`--set-hotkey`) и поток трея из `crates/app`, а собственная копия `process_name()` держится потому, что `focus::current()` всегда смотрит на переднее окно, а здесь нужно конкретное — консольное.
- `focus.rs` зависит от `Foundation`, `Threading` и `UI::WindowsAndMessaging`.
- `window.rs` зависит от `Foundation`, `LibraryLoader` и `UI::WindowsAndMessaging`.
- `vk.rs` зависит только от `core::hotkey`.

Циклических зависимостей между самими модулями `win` нет. `hook` и `ipc` независимо используют одну и ту же пару приёмов: `PostThreadMessageW`, а затем `GetMessageW`.

## Вопросы производительности

Горячий путь намеренно крошечный:

- `hook_proc` делает только приведение указателя к структуре и четыре чтения битовых флагов, после чего конструирует `KeyEvent`. Внутри колбэка хука аллокаций нет; `Vec` полей `KeyEvent` лежит по сути на стеке и сразу перемещается в скопированную ссылку `Arc`.
- `dispatch` выполняет ровно один `Mutex::lock` и одну копию, снимая guard до входа в код приложения под `Arc`/`Mutex`. Поэтому сопоставление правил и записи в журнал никогда не держат статическую блокировку хука.
- `vk::decode` — чистые ветвления по диапазонам и константам, без обращения к куче.
- `send_keys` аллоцирует один раз: `Vec` входных данных с размером по числу клавиш, поэтому синтетическое нажатие стоит одну ограниченную аллокацию на запуск — приемлемо для пути хоткея, который вызывается куда реже самих нажатий.
- Форматирование в `clipboard` не обходит вложенности глубоко, пока классификация не подтвердит, что восстанавливать есть смысл. Байты читаются только для безопасных форматов с содержимым; самые опасные категории отсекаются заранее.
- Запросы `handle` в `focus::process_name` дёшевы, при этом ручка не закрывается отложенно: закрытие происходит в области видимости `query`.

Что видно в коде как резерв оптимизации:

- `is_extended` при каждой записи синтетической клавиши линейно сканирует `EXTENDED_VKS`. Таблица поиска по `VK_*` убрала бы перебор на клавишу, хотя вектор остаётся читаемым человеком, а стоимость пренебрежима рядом с `SendInput`.
- `held_keys` вызывает `GetAsyncKeyState` по разу на каждую запрошенную клавишу за опрос; при длинных таймаутах это и есть основная часть ожидания. Частота опроса уже ограничена десятью миллисекундами, дальнейшая подстройка меняет отзывчивость на CPU.
- `CLASS` и `WINDOW_TITLE` всякий раз упаковываются в векторы UTF-16 при вызовах `owner()` и `ipc::spawn`. Кеширование сократило бы аллокации, но это холодные пути.
- `OleGetClipboard` вызывается на каждый формат при сканировании отложенной отрисовки; кеширование возвращённого `IDatatableObject` помогло бы для буферов со множеством отложенных форматов.

[Источники не нужны: раздел даёт общие рекомендации]

## Руководство по поиску неисправностей

| Симптом | Вероятная причина | Где смотреть |
|---|---|---|
| Клавиши появляются дважды или исчезают после срабатывания хоткея | Синтетическое нажатие снова совпало с тем же правилом | Проверьте поток `ignore_injected` в `main`; убедитесь, что в конструктор движка попало значение из конфига |
| Хоткей работает из CLI, но не при запуске двойным кликом | `prepare_stdio` не подключился к консоли, либо откат на `NUL` заменил нужные ручки | Включите `--stdio-probe` и сравните напечатанные типы ручек |
| Ошибка вида `create-mutex-w: ERROR_ALREADY_EXISTS` при втором запуске | Это правильно: второй экземпляр отвергнут | Посмотрите строку ошибки `instance::acquire` в журнале |
| Изменения конфига не применяются | Окно слушателя не найдено или не отвечает | Разберите ошибку `ipc::post`: класс не найден либо сбой `PostMessageW`; убедитесь, что `FindWindowExW` видит `QEX.Switch.listener` |
| При восстановлении буфера теряются HTML или картинки | Формат отнесён к ручкам объектов или к именованным маркерам | Проверьте списки `is_object_handle`, `is_content_format` и `CONTENT_NAMES` |
| Процесс падает с `STATUS_HEAP_CORREPTION` во время снимка буфера | `GlobalLock` попробовали на ручке растра/метафайла | Убедитесь, что до `GlobalLock` доходят только варианты `SAFE_CONTENT_FORMAT` |
| Синтетический `Ctrl+C` открывает контекстное меню вместо копирования | Модификатор всё ещё удерживается по данным `GetAsyncKeyState` | Проверьте, что `wait_for_release` завершился до копирования; посмотрите возврат `force_release` на остаточные клавиши |
| `send_keys` сообщает, что принято меньше записей, чем отправлено | Частичный успех `SendInput` | Изучите детали `BackendError::Inject` |
| Хук никак не реагирует | `SetWindowsHookExW` не удалась или ручка модуля некорректна | Запишите `BackendError::Listen`; убедитесь, что вызов `GetModuleHandleW(None)` в GUI-подсистеме завершается успешно |
| `listen()` висит навсегда | Цикл разбора сообщений ждёт, а источника `WM_QUIT` нет | Убедитесь, что `quit()` вызывается через `stop_listen()` при выходе из режимов record или spy, либо что из движка приходит `Control::Stop` |
| Консоль рекордера открылась, но осталась под другими окнами или только мигает | Хост терминала не отдал передний план, либо `GetConsoleWindow()` указывает на невидимое `PseudoConsoleWindow` | Прочитайте журнальную строку `record: токен окна ... окно:` из `console_window::describe()` — в ней названы процесс-хост, класс окна, `visible`/`iconic`/`foreground`; отсутствие маркера `#QEXSW<токен>#` значит, что заголовок до хоста не дошёл |

Шаблоны обработки отказов, которые нужно соблюдать:

- Не держать `GlobalLock` через yield или sleep. Любой метод `clipboard`, читающий данные GDI, обязан заблокировать, скопировать в локальное хранилище и разблокировать до любых других действий. Задокументированное в шапке модуля правило требует ровно этого.
- Всегда спаривать `OpenClipboard` с `CloseClipboard`. Пропуск блокирует весь последующий доступ к буферу обмена, включая отрисовку через `OleGetClipboard` для того же процесса.
- Соблюдать порядок завершения: `ipc::shutdown()` уничтожает окно и делает join воркера; `tray::quit()` освобождает ресурсы трея; `restart_self` в `main` вызывает их *до* запуска потомка. Обратный порядок позволяет потомку привязаться к исчезающему классу окна и отправить сообщение мёртвому процессу.
- `PostThreadMessageW` требует валидный `THREAD_ID` живого цикла сообщений. `hook::quit` пропускает вызов, когда `HOOK_THREAD` равен нулю; `ipc::shutdown` пропускает, когда `THREAD_ID` — `None`. Ни там, ни там паники нет.
- `PostMessageW` в `ipc::post` возвращает `Err`, если класс окна не найден. Трактуйте это как «слушатель — не наш адресат» и предложите пользователю запустить слушателя либо войти под той же учётной записью.

**Источники раздела**  
- [crates/win/src/clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)
- [crates/win/src/ipc.rs:190-251](file://crates/win/src/ipc.rs#L190-L251)
- [crates/win/src/hook.rs:40-90](file://crates/win/src/hook.rs#L40-L90)
- [crates/app/src/main.rs:680-760](file://crates/app/src/main.rs#L680-L760)

## Заключение

Крейт `switch-win` разлагает платформенные заботы Windows на десять сфокусированных модулей: каждый наружу отдаёт минимальную публичную поверхность и падает либо громко, либо оборонительно — в зависимости от окружающего контекста. Поток хука владеет циклом разбора сообщений и завершается либо изнутри через `Control::Stop`, либо снаружи через `quit()` с `PostThreadMessageW`. `inject.rs` переводит `PhysicalKey` в пакеты `SendInput` с корректными флагами extended и отличает синтетический ввод по флагу `injected`. `clipboard.rs` аккуратно снимает все форматы целиком, избегает небезопасного доступа к GDI-ручкам у объектов и поддерживает отложенную отрисовку через `OleGetClipboard`, пока буфер обмена открыт. `ipc.rs` решает задачу обновления конфигурации без слежения за файлами: поднимает окно только для сообщений в рамках сеанса и шлёт зарегистрированные оконные сообщения. `instance.rs` гарантирует ровно один слушатель через `Local\QEX.Switch.listener`. `console.rs` делает `println!` безопасным при `windows_subsystem = "windows"`: подключается к консоли родителя либо откатывается на `NUL`, не трогая перенаправленные ручки. `console_window.rs` делает эту консоль видимой: ставит маркер `#QEXSW<токен>#` в заголовок, находит верхний уровень того хоста терминала, который и рисует пиксели, и поднимает окно цепочкой `ShowWindow`/`BringWindowToTop`/`SetForegroundWindow`/`SwitchToThisWindow`/`FlashWindowEx`, сознательно не считая коды возврата признаком успеха — блокировка переднего плана отказывает по правилам, а не по ошибкам. `focus.rs` включает фильтр перекодирования по распознаванию терминала — по спискам классов и процессов, а `vk.rs` даёт двунаправленное соответствие между `PhysicalKey` и `VK_*`, включая различие extended. Главные опасности — держать `GlobalLock` через yield, забывать `CloseClipboard`, уничтожать окно до join принимающего и звать `PostThreadMessageW` в отсутствующий целевой поток, — закрыты явными проверками и описаны в соответствующих модулях.

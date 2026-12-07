# Низкоуровневый хук клавиатуры и инъекция синтетического ввода

<cite>
**Файлы, на которые ссылается этот документ**   
- [hook.rs](file://crates/win/src/hook.rs)
- [inject.rs](file://crates/win/src/inject.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [vk.rs](file://crates/win/src/vk.rs)
- [Cargo.toml](file://crates/win/Cargo.toml)
- [input.rs](file://crates/core/src/input.rs)
- [record.rs](file://crates/core/src/record.rs)
</cite>

## Содержание
1. [Введение](#введение)
2. [Структура проекта](#структура-проекта)
3. [Основные компоненты](#основные-компоненты)
4. [Обзор архитектуры](#обзор-архитектуры)
5. [Подробный анализ компонентов](#подробный-анализ-компонентов)
6. [Анализ зависимостей](#анализ-зависимостей)
7. [Соображения производительности](#соображения-производительности)
8. [Руководство по устранению неполадок](#руководство-по-устранению-неполадок)
9. [Заключение](#заключение)

## Введение
Документ описывает подсистему Windows из двух взаимодействующих частей:
- глобальный низкоуровневый хук клавиатуры, видящий каждое нажатие во всех приложениях;
- помощник синтетического ввода, нажимающий и отпускающий клавиши, чтобы действия хоткеев выполнялись без физического нажатия того же сочетания пользователем.

Разделение сознательное: `hook.rs` превращает сообщения Windows в события уровня процесса, а `inject.rs` синтезирует нажатия через API Windows и согласует тайминг между реальным вводом и инъекцией.

## Структура проекта
На уровне пакетов документ освещает три взаимодействующих исходника и их сквозные интерфейсы:

- `crates/win/src/hook.rs` — устанавливает хук `WH_KEYBOARD_LL`, крутит собственный поток с циклом сообщений и передаёт декодированные события клавиш зарегистрированному обработчику.
- `crates/win/src/inject.rs` — синтезирует нажатия через `SendInput`, ждёт отпускания реальных модификаторов и при необходимости отпускает их сам.
- `crates/win/src/vk.rs` — отображает платформенно-независимые значения `PhysicalKey` в virtual-key коды Windows и обратно.
- `crates/core/src/input.rs` — задаёт платформенно-независимый формат события, решение управления, тип ошибки и трейт бэкенда.
- `crates/win/src/lib.rs` — подключает `KeyboardHook` к `WindowsBackend` и предоставляет `stop_listen`.
- `crates/core/src/record.rs` — показывает, как рабочий процесс записи останавливает поток-слушатель, отправляя сообщение `WM_QUIT` из другого потока.

```mermaid
graph TB
    App["Рекодер приложения"]
    Backend["WindowsBackend"]
    Hook["KeyboardHook<br/>поток цикла сообщений"]
    WinAPI["Windows API<br/>WH_KEYBOARD_LL / SendInput"]
    VK["Преобразователь VK"]
    Core["Типы ядра<br/>KeyEvent, Control, BackendError"]

    App -->|"stop_listen"| Backend
    App -->|"listen(handler)"| Backend
    Backend -->|"делегует"| Hook
    Hook -->|"SetWindowsHookExW, GetMessageW"| WinAPI
    Hook -->|"Декодирование события"| VK
    Hook -->|"Отправка KeyEvent"| Core
    Backend -->|"inject()"| Inject["Синтетический ввод"]
    Inject -->|"SendInput, MapVirtualKeyW"| WinAPI
    Inject --> "Декодирование PhysicalKey"
    Inject --> Core
```

**Источники диаграммы**
- [hook.rs:1-206](file://crates/win/src/hook.rs#L1-L206)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [record.rs:97-148](file://crates/core/src/record.rs#L97-L148)

**Источники раздела**
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [hook.rs:1-206](file://crates/win/src/hook.rs#L1-L206)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Основные компоненты
- **Низкоуровневый клавиатурный бэкенд**: вызывающий код создаёт `KeyboardHook` и обращается к `InputBackend::listen`; тот сохраняет обработчик в статике, устанавливает хук и блокируется на цикле сообщений Windows.
- **Владение хуком через статику**: `HANDLER` хранит ровно один обработчик на процесс через `Mutex<Option<EventHandler>>`. Комментарий в исходнике объясняет: колбэк хука обязан быть свободной функцией, а статика заодно ограничивает процесс одним экземпляром хука.
- **Управление потоком**: `HOOK_THREAD` хранит id владеющего потока в `AtomicU32`. Поэтому `quit()` попадает точно в поток цикла сообщений через `PostThreadMessageW(WM_QUIT)`, даже если вызван из другого места.
- **Конвейер событий**: `dispatch` захватывает `HANDLER`, возвращает `Control::Pass` при отравленном локе или отсутствии обработчика, освобождает guard до запуска движка правил, затем вызывает обработчик под его внутренним мьютексом.
- **Реализация колбэка**: `hook_proc` — функция `extern "system"`, вызываемая при `HC_ACTION`. Она приводит `lparam` к `KBDLLHOOKSTRUCT`, декодирует клавишу через `vk::decode`, собирает `KeyEvent`, разветвляется по `Control::{Pass, Consume, Stop}` и иначе передаёт событие через `CallNextHookEx`.
- **Синтетический ввод**: `send_keys` превращает `PhysicalKey` в VK-коды и скан-коды, собирает `KEYBD_INPUT` и проверяет число, возвращённое `SendInput`; при несовпадении отдаёт `BackendError::Inject`.
- **Уборка модификаторов**: `wait_for_release` опрашивает `GetAsyncKeyState`, пока запрошенные клавиши не отпустят или не истечёт дедлайн. `held_keys` оставляет только клавиши со старшим битом. `force_release` синтезирует key-up для всё ещё нажатых модификаторов, чтобы последующая синтетика `Ctrl+C` не читалась как `Ctrl+Shift+C`.

**Источники раздела**
- [hook.rs:1-206](file://crates/win/src/hook.rs#L1-L206)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

## Обзор архитектуры
Система складывается из четырёх слоёв:

1. **Слой вызывающего кода** — например, утилита записи — обращается к `WindowsBackend::listen` или `inject`.
2. **Слой обвязки бэкенда** передаёт работу в `KeyboardHook` и `inject::send_keys`.
3. **Платформенный слой** владеет хуками Windows, сообщениями и `SendInput`.
4. **Слой ядра** даёт типы событий, решения управления и ошибки.

```mermaid
sequenceDiagram
    participant Caller as "Поток-инициатор"
    participant Backend as "WindowsBackend"
    participant Hook as "KeyboardHook"
    participant HookThread as "Поток цикла сообщений хука"
    participant Win as "ОС Windows"
    participant Injector as "inject.rs"

    Caller->>Backend: "listen(handler)"
    Backend->>Hook: "listen(handler)"
    Hook->>Win: "SetWindowsHookExW(WH_KEYBOARD_LL)"
    Win-->>Hook: "хэндл хука"
    Hook->>HookThread: "Сохранить id текущего потока"
    HookThread->>Win: "цикл GetMessageW"
    Win-->>HookThread: "сообщение клавиатуры"
    HookThread->>Hook: "hook_proc(HC_ACTION, ...)"
    HookThread->>Hook: "dispatch(KeyEvent)"
    Hook-->>HookThread: "Control"
    HookThread->>Win: "Pass / Consume / Stop"
    Caller->>Backend: "inject(keys, down)"
    Backend->>Injector: "send_keys"
    Injector->>Win: "SendInput"
    Win-->>Injector: "число принятых вводов"
```

**Источники диаграммы**
- [hook.rs:1-206](file://crates/win/src/hook.rs#L1-L206)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)

## Подробный анализ компонентов

### Почему выбран WH_KEYBOARD_LL, а не RegisterHotKey
Заголовочный комментарий модуля прямо излагает причины. По сравнению с `RegisterHotKey`, `WH_KEYBOARD_LL`:
- различает левые и правые модификаторы, а не смешивает их;
- поддерживает поведение за пределами фиксированных хоткеев, включая распознавание двойного нажатия;
- доставляет события вне конкретной оконной процедуры, потому что работает глобально, а не привязан к очереди одного окна.

Простая регистрация хоткеев не даёт ни идентичности физической клавиши, ни различения сторон, ни произвольного наблюдения за всеми приложениями.

**Источники раздела**
- [hook.rs:1-4](file://crates/win/src/hook.rs#L1-L4)

### Модель состояния KeyboardHook
`KeyboardHook` — юнит-структура; всё постоянное состояние живёт в двух статиках уровня модуля:

- `HANDLER` — это `Mutex<Option<EventHandler>>`. Он нужен, потому что нативный колбэк хука не может захватывать замыкания. Одна статика означает и одного владельца хука на процесс.
- `HOOK_THREAD` — `AtomicU32` со стартовым `0`. Хранит id потока, выполняющего цикл `GetMessageW`, чтобы `quit()` мог доставить `WM_QUIT` из любого другого потока.

```mermaid
classDiagram
    class KeyboardHook {
        +new() KeyboardHook
        +listen(on_event) Result
    }
    class HandlerStorage {
        -handler : Mutex~Option~EventHandler~~
        -threadId : AtomicU32
        +get_handler() Option~EventHandler~
        +set_thread_id(id) void
        +quit_message() void
    }
    KeyboardHook --> HandlerStorage : "использует статическое хранилище"
```

**Источники диаграммы**
- [hook.rs:23-55](file://crates/win/src/hook.rs#L23-L55)

### Жизненный цикл прослушивания и глобальная установка
`listen` делает четыре шага:

1. Захватить `HANDLER` и заменить содержимое новым `EventHandler`. Если предыдущий лок отравлен, `expect` внутри `listen` паникует, а не продолжает молча.
2. Вызвать `pump_messages()`. После успеха или неудачи сохранённый обработчик сбрасывается в `None`, если отравление не мешает захвату.
3. Установить `WH_KEYBOARD_LL` с id потока `0`. Нулевой id означает глобальный хук вместо привязки к вызывающему потоку.
4. Сохранить id текущего потока, запомнить миг установки в `PUMP_FROM` и сесть в `GetMessageW`, транслируя и разбирая каждое сообщение. Возврат `0` (в очереди висит `WM_QUIT`) штатно завершает цикл; отрицательный код фиксируется как настоящая ошибка (`PUMP_EXIT = 2`, код Windows в `PUMP_ERR`) и превращается в `BackendError::Listen`. Оба пути снимают хук и обнуляют сохранённый id потока.

```mermaid
flowchart TD
    StartListen["listen(handler)"]
    StoreHandler["Захватить HANDLER и сохранить обработчик"]
    PumpStart["pump_messages()"]
    GetModule["GetModuleHandleW"]
    InstallHook["SetWindowsHookExW(WH_KEYBOARD_LL,<br/>hook_proc,module,threadId=0)"]
    StoreThreadId["Сохранить id текущего потока в HOOK_THREAD"]
    GetMessage["GetMessageW(&msg)"]
    ShouldExit{"return <= 0?"}
    Translate["TranslateMessage(&msg)"]
    Dispatch["DispatchMessageW(&msg)"]
    Unhook["UnhookWindowsHookEx(hook)"]
    ResetThreadId["Записать 0 в HOOK_THREAD"]
    End["Вернуть результат в listen"]

    StartListen --> StoreHandler
    StoreHandler --> PumpStart
    PumpStart --> GetModule
    GetModule --> InstallHook
    InstallHook --> StoreThreadId
    StoreThreadId --> GetMessage
    GetMessage --> ShouldExit
    ShouldExit -->|No| Translate
    Translate --> Dispatch
    Dispatch --> GetMessage
    ShouldExit -->|Yes| Unhook
    Unhook --> ResetThreadId
    ResetThreadId --> End
```

**Источники диаграммы**
- [hook.rs:57-164](file://crates/win/src/hook.rs#L57-L164)

**Источники раздела**
- [hook.rs:25-164](file://crates/win/src/hook.rs#L25-L164)

### dispatch и стратегия блокировок
`dispatch(event)` реализует продуманную стратегию блокировок:

- Попытка захватить `HANDLER`. Мьютекс отравлен — сразу `Control::Pass`.
- Сохранённый обработчик равен `None` — тоже `Control::Pass`.
- Внешний guard освобождается до захвата внутреннего `Mutex` обработчика.
- Вызов внутреннего обработчика; не удалось захватить лок — откат на `Control::Pass`.

Это держит дорогой движок правил вне критических секций, удерживающих `handle`. Пока движок работает, других вызывающих может блокировать лишь собственный мьютекс обработчика; нативный хук не удерживает лок статики `HANDLER` во время сопоставления правил.

```mermaid
flowchart TD
    Entry["dispatch(event)"]
    Acquire["Захватить мьютекс HANDLER"]
    Poisoned{"Лок отравлен?"}
    NoneStored{"Обработчика нет?"}
    ReleaseOuter["Освободить внешний guard"]
    Inner["Захватить внутренний мьютекс"]
    CallHandler["Вызвать on_event(event)"]
    InnerFailed{"Внутренний лок не удался?"}
    Pass["Вернуть Control::Pass"]
    ReturnResult["Вернуть результат обработчика"]

    Entry --> Acquire
    Acquire --> Poisoned
    Poisoned -->|Yes| Pass
    Poisoned -->|No| NoneStored
    NoneStored -->|Yes| Pass
    NoneStored -->|No| ReleaseOuter
    ReleaseOuter --> Inner
    Inner --> CallHandler
    CallHandler --> ReturnResult
    Inner --> InnerFailed
    InnerFailed -->|Yes| Pass
```

**Источники диаграммы**
- [hook.rs:166-180](file://crates/win/src/hook.rs#L166-L180)

**Источники раздела**
- [hook.rs:166-180](file://crates/win/src/hook.rs#L166-L180)
- [input.rs:19-27](file://crates/core/src/input.rs#L19-L27)

### Детали колбэка hook_proc
`hook_proc(code, wparam, lparam)` помечена `unsafe extern "system"`: подобный Windows ABI требует C-совместимого указателя функции. Её поведение при `HC_ACTION`:

1. Привести `lparam` к ссылке на `KBDLLHOOKSTRUCT`.
2. Декодировать сырой virtual-код в `PhysicalKey` через `vk::decode`.
3. Собрать `KeyEvent`:
   - `down` истинно, когда `LLKHF_UP` НЕ выставлен.
   - `injected` отражает наличие `LLKHF_INJECTED`.
   - `at_ms` берётся из обёртки часов ядра `now_ms()`.
4. Ветвление по значению `Control` из `dispatch`:
   - `Pass` идёт дальше.
   - `Consume` возвращает `LRESULT(1)`, скрывая событие от последующих получателей.
   - `Stop` дополнительно шлёт `WM_QUIT` для завершения потока хука и тоже возвращает `LRESULT(1)`.
5. Иначе событие передаётся следующему хуку через `CallNextHookEx(None, ...)`.

```mermaid
flowchart TD
    Entry["hook_proc(code, wparam, lparam)"]
    CheckAction{"code == HC_ACTION?"}
    ReadStruct["Читать KBDLLHOOKSTRUCT"]
    Decode["vk::decode(vkCode, extended)"]
    DecodeNone{"Декодировано?"}
    Build["Собрать KeyEvent"]
    Dispatch["dispatch(event)"]
    Decision{"Control"}
    Pass["Идти дальше"]
    Consume["Вернуть LRESULT(1)<br/>событие скрыто"]
    Stop["PostQuitMessage(0)<br/>Return LRESULT(1)"]
    Forward["CallNextHookEx(None, ...)"]

    Entry --> CheckAction
    CheckAction -->|Yes| ReadStruct
    CheckAction -->|No| Forward
    ReadStruct --> Decode
    Decode --> DecodeNone
    DecodeNone -->|No| Forward
    DecodeNone -->|Yes| Build
    Build --> Dispatch
    Dispatch --> Decision
    Decision -->|Pass| Forward
    Decision -->|Consume| Consume
    Decision -->|Stop| Stop
```

**Источники диаграммы**
- [hook.rs:182-206](file://crates/win/src/hook.rs#L182-L206)
- [vk.rs:42-64](file://crates/win/src/vk.rs#L42-L64)
- [input.rs:8-27](file://crates/core/src/input.rs#L8-L27)

**Источники раздела**
- [hook.rs:182-206](file://crates/win/src/hook.rs#L182-L206)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

### quit и завершение цикла сообщений
`quit()` читает `HOOK_THREAD` и при ненулевом значении постит `WM_QUIT` тому потоку через `PostThreadMessageW`. В цикле `GetMessageW` в итоге возвращает `0`: цикл выходит, отрабатывает `UnhookWindowsHookEx`, id потока обнуляется. Вызов безопасен и без установленного хука — сохранённый id тогда равен `0`.

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Running : "запуск listen"
    Running --> QuitSent : "quit() шлёт WM_QUIT"
    Running --> Idle : "GetMessageW возвращает <= 0,<br/>снятие хука, обнуление id"
    QuitSent --> Running : "WM_QUIT доставлен потоку хука"
    Idle --> Stopped : "HOOK_THREAD = 0,<br/>нет действий"
    Running --> Stopped : "Хук снят,<br/>поток умирает"
```

**Источники диаграммы**
- [hook.rs:27-76](file://crates/win/src/hook.rs#L27-L76)
- [lib.rs:47-54](file://crates/win/src/lib.rs#L47-L54)

**Источники раздела**
- [hook.rs:27-76](file://crates/win/src/hook.rs#L27-L76)
- [record.rs:97-148](file://crates/core/src/record.rs#L97-L148)

### send_keys и проверка SendInput
`send_keys(keys, down)`:

- Каждый `PhysicalKey` превращается через `vk::encode` в пару `(vk_code, extended)`. Неизвестная клавиша даёт `BackendError::UnknownKey`.
- Скан-код получается через `MapVirtualKeyW(vk, MAPVK_VK_TO_VSC)`.
- При необходимости ставится `KEYEVENTF_EXTENDEDKEY`, при отпускании — `KEYEVENTF_KEYUP`.
- В список добавляется запись `INPUT` с `INPUT_KEYBOARD` и собранным `KEYBDINPUT`.
- Вызывается `SendInput` с размером одного `INPUT`.
- Число принятых вводов сравнивается с собранным. При несовпадении — `BackendError::Inject` с фактическим и ожидаемым количеством.

Проверка важна: частичный `SendInput` оставил бы часть клавиш нажатой, и следующее действие увидело бы несогласованное состояние модификаторов.

**Источники раздела**
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)
- [vk.rs:101-136](file://crates/win/src/vk.rs#L101-L136)

### wait_for_release, held_keys и force_release
Три функции согласуют тайминг между поведением пользователя и инъекциями:

- `wait_for_release(keys, timeout)`:
  - Считает дедлайн как `Instant::now() + timeout`.
  - Повторяет опрос `held_keys(keys)`.
  - Возвращается сразу, когда все запрошенные клавиши отпущены или дедлайн прошёл.
  - Между опросами спит десять миллисекунд.
  - По таймауте возвращает оставшиеся нажатыми клавиши.

- `held_keys(keys)`:
  - Кодирует каждую запрошенную клавишу через `vk::encode`.
  - Читает `GetAsyncKeyState` и проверяет старший бит `0x8000`.
  - Возвращает только клавиши со старшим битом.
  - Скрытые нажатия сюда не попадают — их спрятал `Control::Consume`; это согласуется с целью отпускать лишь то, что способно повлиять на будущий синтетический ввод.

- `force_release(keys)`:
  - Зовёт `held_keys` и выходит рано, если ничего не осталось.
  - Синтезирует `KEYEVENTF_KEYUP` через `send_keys(&held, false)`.
  - Возвращает отображаемые имена реально отпущенных клавиш для отчёта в журнале.

```mermaid
flowchart TD
    Start["wait_for_release(keys, timeout)"]
    Deadline["deadline = now() + timeout"]
    LoopStart["Вычислить дедлайн и опросить held_keys"]
    Poll["held_keys(keys)"]
    Encode["Кодировать запрошенные клавиши"]
    Async["GetAsyncKeyState(key)"]
    HighBit{"Старший бит выставлен?"}
    EmptyOrTimeout{"Пусто или дедлайн?"}
    Sleep["sleep(10 ms)"]
    ReturnHeld["Вернуть оставшиеся нажатые клавиши"]

    Start --> Deadline
    Deadline --> LoopStart
    LoopStart --> Poll
    Poll --> Encode
    Encode --> Async
    Async --> HighBit
    HighBit -->|Yes| Keep["Оставить клавишу"]
    HighBit -->|No| Drop["Убрать клавишу"]
    Keep --> EmptyOrTimeout
    Drop --> EmptyOrTimeout
    EmptyOrTimeout -->|No| Sleep
    Sleep --> LoopStart
    EmptyOrTimeout -->|Yes| ReturnHeld
```

**Источники диаграммы**
- [inject.rs:61-108](file://crates/win/src/inject.rs#L61-L108)
- [vk.rs:101-136](file://crates/win/src/vk.rs#L101-L136)

**Источники раздела**
- [inject.rs:61-108](file://crates/win/src/inject.rs#L61-L108)

### Интеграция через WindowsBackend
`WindowsBackend` оборачивает `KeyboardHook` для `listen` и делегирует `inject` в `inject::send_keys`. Он же предоставляет `stop_listen`, который просто зовёт `hook::quit`. Благодаря этому рекордер способен вызвать `WM_QUIT` без экземпляра `WindowsBackend` — опора на значение статики `HOOK_THREAD`.

```mermaid
sequenceDiagram
    participant Record as "Рекордер"
    participant Backend as "WindowsBackend"
    participant Hook as "KeyboardHook"
    participant Inject as "inject"
    participant Win as "Windows API"

    Record->>Backend: "listen(handler)"
    Backend->>Hook: "listen(handler)"
    Record->>Backend: "inject(keys, true)"
    Backend->>Inject: "send_keys(keys, true)"
    Inject->>Win: "SendInput"
    Win-->>Inject: "число принятых"
    Record->>Backend: "stop_listen()"
    Backend->>Hook: "quit()"
```

**Источники диаграммы**
- [lib.rs:21-45](file://crates/win/src/lib.rs#L21-L45)
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)
- [hook.rs:49-66](file://crates/win/src/hook.rs#L49-L66)

**Источники раздела**
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Анализ зависимостей
Подсистема зависит от трёх больших поверхностей:

- **Типы ядра**: `KeyEvent`, `Control`, `BackendError`, `InputBackend`, `EventHandler` и `now_ms`.
- **Отображение платформы**: `vk.rs` задаёт константы virtual-key и двустороннюю логику преобразования.
- **Зависимости крейта win**: `switch-core`, `thiserror` и `windows`.

```mermaid
graph LR
    Core["switch-core<br/>input.rs"]
    Hook["hook.rs"]
    Inject["inject.rs"]
    VK["vk.rs"]
    Lib["win/src/lib.rs"]
    WinPkg["win/Cargo.toml"]

    Core --> Hook
    Core --> Inject
    Core --> Lib
    VK --> Hook
    VK --> Inject
    WinPkg --> Lib
    Lib --> Hook
    Lib --> Inject
```

**Источники диаграммы**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [hook.rs:1-206](file://crates/win/src/hook.rs#L1-L206)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)

**Источники раздела**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

## Соображения производительности
- **Цена хука против цены правил**: мьютекс статики `HANDLER` намеренно освобождается до запуска пользовательского обработчика. Медленный движок сопоставления не блокирует последующие доставки хука Windows.
- **Накладные расходы цикла сообщений**: каждое клавиатурное сообщение проходит `GetMessageW → TranslateMessage → DispatchMessageW`. Чистому наблюдателю нужны быстрые обработчики; тяжёлый анализ стоит уносить с основного пути обработки.
- **Опрос с паузами**: `wait_for_release` спит десять миллисекунд за итерацию. Крупнее гранулярность — меньше CPU, больше задержка; для синхронизации модификаторов десять миллисекунд — хороший баланс отзывчивости и расходов.
- **Глобальная область хука**: `SetWindowsHookExW` с нулевым id потока эффективен, но действует через процессы. В быстром пути не заводят крупных аллокаций на событие.
- **Проверка инъекций**: сверка числа принятых `SendInput` защищает от частично применённого состояния модификаторов важнее, чем влияет на обычную пропускную способность: сбой обрывает цепочку до дополнительных инъекций.

[Источники не нужны: раздел даёт общие рекомендации на основе проанализированного поведения]

## Руководство по устранению неполадок

### Хук как будто установлен, но нажатий нет
Симптом: `listen` проходит успешно, а правила никогда не срабатывают — будто хук существует.

Вероятные причины:
- Контекст с ограниченными правами, где `SetWindowsHookExW` молча падает.
- Ненулевой результат цикла сообщений из-за битых сообщений или некорректной маршрутизации `DispatchMessageW`.
- Хук установлен, но id текущего потока не обновился, потому что установка ранее не удалась.

Что проверить:
- `BackendError::Listen` распространяется, а не игнорируется.
- Цикл в `pump_messages` продолжается только при результате `GetMessageW` больше нуля.
- Процесс — владелец `HOOK_THREAD` — тот же, что принимает сообщения.

**Источники раздела**
- [hook.rs:116-164](file://crates/win/src/hook.rs#L116-L164)

### ignore_injected не спасает от самосрабатываний при неверном использовании пути инъекции
Хотя `KeyEvent::injected` заполняется из `LLKHF_INJECTED`, игнор внедрённых нажатий не предотвращает зацикливание при неверной настройке: инъектор может слать клавиши по другому пути, а вызывающий код — ошибочно трактовать синтетические события.

Меры:
- До синтеза убедиться, что `vk::encode` отображает каждый переданный `PhysicalKey`.
- Всегда звать `force_release` для сброса модификаторов перед запросом синтетической `Ctrl+C`.
- Считать несовпадение счётчика `SendInput` фатальным и прекращать дальнейшие инъекции в этой попытке.
- Не слать через инъектор те же модификаторы, что у активных хоткеев, пока они физически нажаты.

**Источники раздела**
- [hook.rs:182-206](file://crates/win/src/hook.rs#L182-L206)
- [inject.rs:17-108](file://crates/win/src/inject.rs#L17-L108)
- [input.rs:8-41](file://crates/core/src/input.rs#L8-L41)

### Зависший цикл сообщений, когда quit не доходит до потока хука
Если `listen` блокируется навсегда, обычная причина — отсутствие `WM_QUIT`. `GetMessageW` будит поток только ради постовых или оконных сообщений, поэтому рабочий процесс записи без явной остановки повиснет навсегда.

Проверки:
- `stop_listen` вызывается каждый раз, когда рекордер завершается, уходит по таймауту или отменяется.
- `HOOK_THREAD` ненулевой до отправки `WM_QUIT`.
- Возвращал ли обработчик вообще `Stop`; `Stop` сам шлёт `WM_QUIT` и заодно скрывает событие.
- `UnhookWindowsHookEx` всегда выполняется до обнуления `HOOK_THREAD`, чтобы повторные quit не целились в несуществующий поток.

**Источники раздела**
- [hook.rs:27-76](file://crates/win/src/hook.rs#L27-L76)
- [record.rs:97-148](file://crates/core/src/record.rs#L97-L148)
- [lib.rs:47-54](file://crates/win/src/lib.rs#L47-L54)

## Заключение
Подсистема использует глобально установленный низкоуровневый хук клавиатуры, потому что обычная регистрация хоткеев не различает левые и правые модификаторы, не выражает продвинутые поведения на основе тапов и доставляет события только внутри оконной процедуры. Отдельный поток цикла сообщений владеет хуком, атомарно хранит свой id и корректно завершается при приходе `WM_QUIT`.

Обработчик не держит лок статики во время дорогого сопоставления правил, а подсистема инъекций аккуратно кодирует virtual-клавиши и скан-коды, проверяет `SendInput` и сверяет реальное состояние модификаторов перед синтезом. Вместе эти решения дают предсказуемый, наблюдаемый и управляемый мост между живыми нажатиями и автоматическими действиями приложений.

[Источники не нужны: раздел подводит итог без анализа дополнительных файлов]

# Абстракция ядра и бэкенда (core + InputBackend)

<cite>
**Файлы, на которые ссылается этот документ**   
- [lib.rs](file://crates/core/src/lib.rs)
- [input.rs](file://crates/core/src/input.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [action.rs](file://crates/core/src/action.rs)
- [config.rs](file://crates/core/src/config.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [hook.rs](file://crates/win/src/hook.rs)
- [main.rs](file://crates/app/src/main.rs)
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
10. [Приложения](#приложения)

## Введение

Креиты намеренно держат ядро переключения клавиш независимым от платформы и запирают весь обмен с операционной системой за `InputBackend`. Модуль core наружу отдаёт только абстрактные события, состояние правил, информацию о срабатывании, разрешение действий, контракты буфера обмена и форму конфигурации; Windows API он не импортирует.

`WindowsBackend` из крейта win — единственный работающий под Windows `InputBackend`: он оборачивает статический поток низкоуровневого хука и переправляет `listen` и `inject` в платформенный код. `main.rs` строит этот бэкенд, собирает правила из конфигурации, устанавливает обработчик `Engine`, а остальную работу — перекодировку буфера обмена, синтетические нажатия и запуск дочерних процессов — отдаёт стабильным интерфейсам из core.

Этот документ объясняет:

- Зачем абстракция ввода на трейтах отделяет логику от платформ.
- Какие типы реэкспортирует `crates/core/src/lib.rs`.
- Точные контракты `InputBackend::listen` и `inject`, включая обработку ошибок и требования к потокобезопасности.
- Как маршрутизация в Windows превращает колбэк `WH_KEYBOARD_LL` в `Engine::on_key`.
- Полный конвейер от физического нажатия до переменных окружения `QEX_*` и перекодировки буфера обмена.
- Сквозные политики: устаревший разрыв в 3 секунды, отслеживание вооружённого двойного нажатия, серии одиночных правил, потребление удерживаемых клавиш, защита от циклов инъекции.
- Что обязан реализовать новый не-Windows бэкенд: скелет контракта и чек-лист тестов.

## Структура проекта

```mermaid
graph TB
    Core["crates/core<br/>ядро"]
    Win["crates/win<br/>платформенный слой Windows"]
    App["crates/app<br/>(switch.exe)<br/>CLI + трей + воркер"]
    Config["Файл конфигурации<br/>config.json"]

    App --> Config
    App --> Win
    App --> Core
    Win --> Core

    subgraph CoreModules
        LibReexport["Публичная поверхность<br/>lib.rs"]
        Engine["Машина состояний<br/>engine.rs"]
        Action["Запуск действий<br/>action.rs"]
        ClipboardContract["Трейты буфера обмена и хоткеев"]
        Recoder["Конвейер перекодировки"]
        SpecTypes["PhysicalKey, Side, Spec<br/>hotkey.rs"]
        InputAbstraction["InputBackend<br/>input.rs"]
    end

    Core --> LibReexport
    Core --> Engine
    Core --> Action
    Core --> ClipboardContract
    Core --> Recoder
    Core --> SpecTypes
    Core --> InputAbstraction
```

Комментарий в корне `lib.rs` прямо формулирует контракт: ядро содержит сопоставление состояний движка плюс чистое выполнение действий, а платформа остаётся снаружи. `lib.rs` объявляет модули, затем реэкспортирует `Engine`, `Fire`, `Outcome`, `Rule`, `RuleKind`, `Config`, типы хоткеев рядом с `PhysicalKey` и группу абстракций ввода: `KeyEvent`, `Control { Pass, Consume, Stop }`, `EventHandler`, `BackendError`.

**Источники раздела**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)

## Ключевые компоненты

### Публичная поверхность, реэкспортируемая ядром

| Символ | Источник | Ответственность |
|---|---|---|
| `Engine` | `engine.rs` | Ведёт вооружённые слоты, серии одиночных правил, удерживаемые клавиши, флаг включения и порядок меток времени; на каждое событие отдаёт `Outcome`. |
| `Rule` | `engine.rs` | Одна сопоставляемая комбинация: вид, спецификация, число нажатий, окно, флаг потребления. |
| `RuleKind` | `engine.rs` | `Hotkey` или `DoubleHotkey`. |
| `Fire` | `engine.rs` | Неизменяемое описание одного совпавшего правила, отдаётся без ссылок на внутреннее состояние. |
| `Outcome` | `engine.rs` | Контейнер раздачи: ноль или больше `Fire` плюс признак, прятать ли это событие. |
| `Config` | `config.rs` | Структура конфигурации: обе спецификации хоткеев, тайминг окна, поведение consume, политика синтетического ввода, путь журнала и действия по умолчанию. |
| `KeyId`, `PhysicalKey`, `Side`, `Spec`, `SpecError` | `hotkey.rs` | Грамматика хоткеев, физическая идентичность клавиши с разбором левой и правой стороны, проверка и отображение спецификации. |
| `KeyEvent` | `input.rs` | Идентификация сырой клавиши, направление нажатие/отпускание, флаг синтетичности и монотонная стартовая метка времени. |
| `Control` | `input.rs` | Ответ обработчика: `Pass`, `Consume` или `Stop`. |
| `EventHandler` | `input.rs` | Разделяемое блокируемое замыкание, возвращающее `Control`. |
| `InputBackend` | `input.rs` | Платформенный трейт для прослушивания и инъекции. |
| `BackendError` | `input.rs` | Ошибки прослушивания, неизвестной клавиши, инъекции, буфера обмена и неподдерживаемой платформы. |
| `now_ms` | `input.rs` | Монотонные миллисекунды процесса, общие через `OnceLock`. |

Публичная поверхность не открывает внутренние поля движка вроде `armed`, `held` или `ignore_injected`; добраться до них можно только через `new`, `on_key`, `rules`, `is_enabled` и `set_enabled`.

**Источники раздела**
- [lib.rs:9-21](file://crates/core/src/lib.rs#L9-L21)
- [input.rs:9-59](file://crates/core/src/input.rs#L9-L59)
- [engine.rs:8-106](file://crates/core/src/engine.rs#L8-L106)
- [config.rs:14-68](file://crates/core/src/config.rs#L14-L68)

### Контракт трейта `InputBackend`

```mermaid
classDiagram
    class KeyEvent {
        +PhysicalKey key
        +bool down
        +bool injected
        +u64 at_ms
    }

    class Control {
        <<enumeration>>
        Pass
        Consume
        Stop
    }

    class EventHandler {
        <<Arc+Mutex closure>>
        "FnMut(KeyEvent) -> Control<br/>требует Send"
    }

    class BackendError {
        <<enumeration>>
        Listen(String)
        UnknownKey(String)
        Inject(String)
        Clipboard(String)
        Unsupported
    }

    class InputBackend {
        <<trait>>
        +listen(on_event) Result~() , BackendError~
        +inject(keys, down) Result~() , BackendError~
    }

    class WindowsBackend {
        -KeyboardHook hook
        +new() Self
    }

    class KeyboardHook {
        +listen(on_event) Result~() , BackendError~
    }

    EventHandler --> KeyEvent : "производит"
    EventHandler --> Control : "возвращает"
    InputBackend --> BackendError : "использует"
    InputBackend --> EventHandler : "вызывает"
    InputBackend --> KeyEvent : "оборачивает"
    InputBackend <|-- WindowsBackend : "реализует"
    WindowsBackend --> KeyboardHook : "владеет"
    KeyboardHook --> InputBackend : "тоже реализует"
```

**Источники диаграмм**
- [input.rs:9-59](file://crates/core/src/input.rs#L9-L59)
- [lib.rs:22-51](file://crates/win/src/lib.rs#L22-L51)
- [hook.rs:28-46](file://crates/win/src/hook.rs#L28-L46)

#### `listen(&mut self, on_event)`

| Аспект | Контракт |
|---|---|
| Владение | Принимает `&mut self`; бэкенд может держать экземпляр всё время жизни слушателя. |
| Блокировка | Обязан блокировать вызывающий поток, пока обработчик не вернёт `Control::Stop` либо не случится невосстановимый сбой бэкенда. |
| Жизненный цикл | Каждая успешная подписка заканчивается явным снятием — после `Stop` или при ошибке. |
| Контракт ошибок | `Err(BackendError::Listen(...))`, если регистрация не удалась; текст внутри нужен для диагностики. |
| Потокобезопасность | `self` перемещается в цикл слушателя, но `EventHandler` несёт `Send`. Реализация Windows хранит обработчик в статическом мьютексе и вызывает его синхронно в своём потоке перекачки сообщений. |
| Жизнь обработчика | Обработчик владеет `Engine`, значит меняет состояние движка внутри каждого вызова. Обёртка хука кратко держит лок статического слота, клонирует обработчик и отпускает лок до обращения к индивидуальному `Arc<Mutex<...>>`. |
| Отмена | Вызывающий останавливает цикл косвенно — возвращая `Control::Stop` из последнего вызванного `EventHandler`. Отдельная `stop_listen()` шлёт `WM_QUIT` в поток хука даже без живого экземпляра `InputBackend`. |

У `InputBackend::listen` нет реализации по умолчанию, поэтому каждый бэкенд обязан её предоставить.

#### `inject(&self, keys: &[PhysicalKey], down: bool)`

| Аспект | Контракт |
|---|---|
| Владение | Заимствованная неизменяемая ссылка; рассчитана на повторные вызовы во время перекодировки и выделения слова. |
| По умолчанию | `Err(BackendError::Unsupported)`, если не переопределено. |
| Поведение Windows | Перенаправляет в `inject::send_keys`, которая использует `SendInput`. Поэтому может вернуть `BackendError::Inject(...)`, когда система не способна поставить событие. |
| Распространение ошибок | Вызовы перекодировки возвращают её через `BackendError`, а `main.rs` пишет в журнал вместо паники. |
| Ожидания по потокам | Синтетический ввод не должен возвращаться в тот же обработчик хука как значимое нажатие, если только `ignore_injected` это не разрешает; иначе получится рекурсивный цикл «совпало — сработало». |

Так как по умолчанию возвращается `Unsupported`, новый бэкенд на время первичной интеграции может безопасно реализовать только `listen`.

#### Итог по потокобезопасности

`EventHandler = Arc<Mutex<dyn FnMut(KeyEvent) -> Control + Send>>` гарантирует:

1. Обработчиком могут делиться несколько потоков.
2. Менять состояние обработчика может только один поток за раз.
3. Обработчик вправе выполняться на потоке доставки событий.
4. Долгая работа в обработчике блокирует последующие события; Windows снимает хук, если колбэк выполняется слишком долго.

Сам `InputBackend` расширяет `Send`, поэтому владение им можно передавать между потоками.

**Источники раздела**
- [input.rs:33-56](file://crates/core/src/input.rs#L33-L56)
- [lib.rs:22-51](file://crates/win/src/lib.rs#L22-L51)
- [hook.rs:46-73](file://crates/win/src/hook.rs#L46-L73)

## Обзор архитектуры

```mermaid
sequenceDiagram
    participant User as "Пользователь / ОС"
    participant Hook as "WH_KEYBOARD_LL"
    participant HookThread as "Поток перекачки сообщений"
    participant Dispatcher as "dispatch → EventHandler"
    participant Engine as "Engine::on_key"
    participant MainHandler as "обработчик main.rs"
    participant Outcome as "Побочные эффекты вывода"
    participant OS as "Приложения / буфер обмена"

    User->>Hook: Физическое нажатие клавиши
    Hook->>HookThread: TranslateMessage + DispatchMessage
    HookThread->>Hook: hook_proc(code == HC_ACTION)
    Hook->>Dispatcher: Оборачивает KBDLLHOOKSTRUCT в KeyEvent
    Dispatcher->>Engine: Обработка на владеющей копии замыкания
    Engine-->>MainHandler: Control
    alt Control::Consume
        MainHandler-->>HookThread: LRESULT(1)
        HookThread-->>OS: Запрет нативной доставки
    else Control::Pass
        HookThread->>OS: CallNextHookEx
    else Control::Stop
        HookThread-->>Hook: PostQuitMessage + подавленный результат
        HookThread-->>OS: Снятие хука
    end
```

**Источники диаграмм**
- [hook.rs:97-121](file://crates/win/src/hook.rs#L97-L121)
- [hook.rs:86-95](file://crates/win/src/hook.rs#L86-L95)
- [input.rs:20-31](file://crates/core/src/input.rs#L20-L31)

На Windows `KeyboardHook` не хранит состояния кроме статического слота обработчика. Его `listen` обновляет этот слот, запускает цикл сообщений и очищает обработчик перед возвратом. Колбэк хука расшифровывает виртуальный код и флаг extended в `PhysicalKey`, ставит `down` из `LLKHF_UP`, копирует `LLKHF_INJECTED` в `KeyEvent.injected` и отмечает время через `now_ms`.

```mermaid
flowchart TD
    Start([Engine::on_key]) --> CheckInjected{"ignore_injected<br/>и injected?"}
    CheckInjected -->|"Да"| ReturnEmpty["Outcome по умолчанию"]
    CheckInjected -->|"Нет"| Stale{"Разрыв с<br/>предыдущим<br/>событием больше STALE_GAP_MS?"}
    Stale -->|"Да"| Reset["Очистить held, armed и episode"]
    Stale -->|"Нет"| UpdateTime["Сохранить last_event_ms"]
    Reset --> UpdatedTime["Обновить last_event_ms"]
    UpdatedTime --> Enabled{"Включён?"}
    Enabled -->|"Нет"| ClearAndReturn["Сброс и возврат Outcome по умолчанию"]
    Enabled -->|"Да"| IsRelease{"ev.down == false?"}
    IsRelease -->|"Да"| ReleaseLogic["Удалить подходящую запись held<br/>consume только если ранее скрывали;<br/>когда в held не осталось не-переключателей,<br/>одиночные правила с целой серией выдают Fire"]
    IsRelease -->|"Нет"| IsAutoRepeat{"Такая клавиша уже удерживается?"}
    IsAutoRepeat -->|"Да"| PropagateConsume["Передать существующий флаг hidden"]
    IsAutoRepeat -->|"Нет"| PushHeld["Добавить Held{key:false}"]
    PushHeld --> EpisodeUp["Обновить серию одиночного правила:<br/>лишняя клавиша — foreign, группа собрана — complete"]
    EpisodeUp --> ArmClear["Сбросить слот armed,<br/>если правило не принимает лишнюю клавишу"]
    ArmClear --> TryRules{"Двойное правило завершилось?"}
    TryRules -->|"Окно ок"| Fire["Добавить Fire"]
    TryRules -->|"Нужен первый тап"| Arm["Записать Armed at_ms + pressed"]
    TryRules -->|"Нет совпадения"| Finish["Сохранить слоты armed"]
    Fire --> SetHidden{"rule.consume?"}
    SetHidden -->|"Да"| MarkHidden["Пометить потреблённой<br/>и выставить hidden в true"]
    SetHidden -->|"Нет"| Finish
    MarkHidden --> Finish
    ReleaseLogic --> End([Outcome])
    PropagateConsume --> End
    Finish --> End
    ReturnEmpty --> End
    ClearAndReturn --> End
```

**Источники диаграмм**
- [engine.rs:108-150](file://crates/core/src/engine.rs#L108-L150)
- [engine.rs:268-466](file://crates/core/src/engine.rs#L268-L466)

Машина состояний накладывает четыре основных ограничения, прежде чем отдать `Fire`:

1. Синтетические события можно отбрасывать целиком через `ignore_injected`.
2. События с разрывом больше `STALE_GAP_MS = 3_000` стирают частично удерживаемое, вооружённое и эпизодное состояние.
3. Неожиданная клавиша между двумя половинками двойного нажатия сбрасывает только затронутый слот armed.
4. Одиночное правило выжидает до момента, когда зажатых клавиш не осталось вовсе; посторонняя клавиша внутри серии дисквалифицирует её до полного отпускания.

**Источники раздела**
- [engine.rs:8-106](file://crates/core/src/engine.rs#L8-L106)
- [engine.rs:92-216](file://crates/core/src/engine.rs#L92-L216)
- [hook.rs:97-121](file://crates/win/src/hook.rs#L97-L121)

## Подробный разбор компонентов

### Windows-реализация `InputBackend`

`WindowsBackend` намеренно крошечный. Он собирает `KeyboardHook` по умолчанию и делегирует обе операции:

- `listen` → `KeyboardHook::listen`.
- `inject` → `inject::send_keys(keys, down)`.

Наружу также отдаётся `stop_listen()` — общепроцессная функция, которая шлёт `WM_QUIT` в поток перекачки сообщений хука. Она нужна потому, что `KeyboardHook` не может надёжно разбудить заблокированный `listen` из другого потока; вместо этого используется статически записанный id потока.

```mermaid
sequenceDiagram
    participant Main as "main.run"
    participant WinBackend as "WindowsBackend"
    participant Hook as "KeyboardHook"
    participant StaticSlot as "статический HANDLER"
    participant Pump as "поток pump_messages"
    participant Callback as "hook_proc"
    participant Inject as "inject::send_keys"

    Main->>WinBackend: new()
    WinBackend-->>Main: WindowsBackend
    Main->>WinBackend: listen(handler)
    WinBackend->>Hook: listen(handler)
    Hook->>StaticSlot: Сохранить EventHandler
    Hook->>Pump: SetWindowsHookExW + цикл GetMessage
    Pump->>Callback: сообщения WH_KEYBOARD_LL
    Callback->>StaticSlot: dispatch → получить EventHandler
    StaticSlot-->>Callback: клонированный обработчик
    Callback->>Pump: Вернуть Pass / Consume / Stop
    Main->>WinBackend: inject(keys, down)
    WinBackend->>Inject: send_keys
    Inject-->>WinBackend: Ok или BackendError
```

**Источники диаграмм**
- [lib.rs:22-51](file://crates/win/src/lib.rs#L22-L51)
- [hook.rs:46-73](file://crates/win/src/hook.rs#L46-L73)
- [hook.rs:74-96](file://crates/win/src/hook.rs#L74-L96)
- [hook.rs:97-121](file://crates/win/src/hook.rs#L97-L121)

Колбэк хука возвращает `LRESULT(1)` для подавленных событий, чтобы приложения их не получили. Когда обработчик возвращает `Control::Stop`, хук ставит собственное сообщение выхода и всё равно подавляет текущее событие.

`KeyboardHook` реализует `InputBackend`, поэтому его можно использовать там, где нужна только прослушка — например, для записи хоткея без передачи инъекций.

**Источники раздела**
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)

### Как `main.rs` получает движок и управляет им

`main.rs` загружает конфигурацию, открывает журнал, разрешает действия, а затем крутит фоновый цикл задач, вызывая `backend.listen(handler)`. Важна сама обвязка:

1. Собрать `ActionConfig` из `Config.hotkey`, `double_hotkey`, `consume_hotkey` и необязательного `double_action`.
2. Разрешить абсолютные и относительные пути программ через директорию конфигурации, директорию исполняемого файла и системный поиск.
3. Создать `Engine::new(rules, ignore_injected)`.
4. Зарегистрировать замыкание `EventHandler` как `move |event| -> Control`.
5. Внутри него вызывать `engine.on_key(event)` и превращать `consume` в `Control::Consume`, иначе — `Pass`.
6. Поднять именованный поток-воркер (`worker`), принимающий `Task::Deliver(Fire)` и делающий тяжёлую по вводу-выводу работу вне диспетчера хука; каждое его действие завёрнуто в `guarded`.
7. Заблокироваться на `backend.listen(...)`, дождаться воркера и перевести полученный `BackendError` в понятный пользователю текст. Если рабочий поток умер, `run()` отдаёт ошибку `рабочий поток умер: перекодировка больше невозможна`, и процесс выходит вместе с иконкой трея.

`deliver` выполняется в именованном потоке-воркере, чтобы журнал, доступ к буферу обмена, запуск процессов и паузы синтетических нажатий не морили голодом колбэк хука. Голых `println!` на путях воркера не осталось: в консоль смотрит только зеркало журнала, а паника одной задачи не останавливает поток ([main.rs:1072-1121](file://crates/app/src/main.rs#L1072-L1121), [main.rs:1195-1206](file://crates/app/src/main.rs#L1195-L1206), [main.rs:930-981](file://crates/app/src/main.rs#L930-L981)).

**Источники раздела**
- [main.rs:560-676](file://crates/app/src/main.rs#L560-L676)

### Полный конвейер событий: от нажатия до переменных окружения

```mermaid
sequenceDiagram
    participant OS as "Подсистема клавиатуры Windows"
    participant Hook as "hook_proc"
    participant VK as "vk::decode"
    participant Handler as "EventHandler из main.rs"
    participant Engine as "Engine::on_key"
    participant Deliver as "deliver в воркере"
    participant Recode as "recode_selection"
    participant Action as "action::run"
    participant Child as "stub.exe"

    OS->>Hook: KBDLLHOOKSTRUCT
    Hook->>VK: Разбор vkCode + флага extended
    VK-->>Hook: PhysicalKey либо пусто
    Hook->>Handler: Доставка KeyEvent
    Handler->>Engine: on_key(KeyEvent)
    Engine-->>Handler: Outcome
    Handler->>HookThread: Вернуть Control
    alt в Outcome.fires есть записи
        Handler->>Deliver: Task::Deliver(Fire)
        Deliver->>Deliver: wait_hotkey_release
        Deliver->>Recode: Ctrl+C снимок → recode → Ctrl+V → восстановление
        Deliver->>Action: resolve + spawn
        Action->>Child: env(QEX_RULE, QEX_SPEC, QEX_KEYS, QEX_AT_MS)
        Action-->>Deliver: строка статуса с pid
    else Пусто
        Handler-->>HookThread: Нет действия
    end
```

**Источники диаграмм**
- [hook.rs:97-121](file://crates/win/src/hook.rs#L97-L121)
- [engine.rs:92-216](file://crates/core/src/engine.rs#L92-L216)
- [main.rs:560-790](file://crates/app/src/main.rs#L560-L790)
- [action.rs:15-99](file://crates/core/src/action.rs#L15-L99)

`Action::describe` превращает `Fire` в карту переменных окружения `QEX_*`:

| Переменная | Значение |
|---|---|
| `QEX_RULE` | `hotkey` или `double_hotkey` |
| `QEX_SPEC` | Человекочитаемая спецификация вроде `ctrl+shift` |
| `QEX_KEYS` | Отображаемые имена из `PhysicalKey::display`, соединённые плюсом |
| `QEX_AT_MS` | Монотонная стартовая метка времени, связанная с совпадением |

`Action::resolve` перебирает три стратегии пути: абсолютный путь, путь относительно директории конфигурации и относительно директории исполняемого файла. Для относительных бинарников дополнительно пробуется исходное расширение плюс `.exe`. Рабочая директория разрешённого действия — директория конфигурации, а `spawn` прикладывает настроенные `env` рядом с переменными `QEX_*`. На Windows дочерние процессы стартуют с флагом скрытой консоли, чтобы срабатывание хоткея не открывало лишнее окно терминала.

Перекодировка буфера обмена идёт до внешнего действия. Она ждёт отпускания физических модификаторов, снимает копию буфера обмена, при отсутствии выделения пробует запасной путь через правый Ctrl, перекодирует по настроенной таблице, вставляет, восстанавливает исходный тип буфера и лишь потом запускает настроенное действие-заглушку.

**Источники раздела**
- [action.rs:15-99](file://crates/core/src/action.rs#L15-L99)
- [main.rs:677-839](file://crates/app/src/main.rs#L677-L839)

### Политика устаревания разрыва (`STALE_GAP_MS = 3_000`)

`STALE_GAP_MS` страхует UI-сценарии, где хук видит не все нажатия: окна повышения прав UAC или полноэкранные запросы безопасности. Логика такая:

1. До обновления внутреннего состояния сравнить `ev.at_ms` с `last_event_ms`.
2. Если разница больше 3 секунд, вызвать `reset()` — он стирает `held`, возвращает каждый `episode` к значению по умолчанию, заполняет `armed` значением `None` и забывает открытое нажатие Caps.
3. Затем сохранить текущую метку времени независимо от включённости.
4. Если выключено или приглушено — сразу сбросить снова и вернуть пустой результат.

Тесты показывают: физически удерживаемый control стирается, когда следующее наблюдаемое событие приходит после порога, поэтому позже нужна свежая комбинация с настоящим нажатием после возобновления работы, а не воскресение прежней.

**Источники раздела**
- [engine.rs:105-110](file://crates/core/src/engine.rs#L105-L110)
- [engine.rs:268-285](file://crates/core/src/engine.rs#L268-L285)
- [engine.rs:531-542](file://crates/core/src/engine.rs#L531-L542)

### Отслеживание вооружённых слотов в `Armed`

`Engine::armed` — вектор слотов с индексацией по позиции правила, а не по спецификации. Каждая запись хранит:

- `at_ms`: метку времени первого подходящего нажатия.
- `keys`: активный стек клавиш в момент этого нажатия.

Второе нажатие засчитывается только когда:

- Разница текущей метки и `at_ms` не превышает `Rule::window_ms`.
- Оба снимка нажатия содержат одинаковые физические клавиши, включая различие левой и правой.
- Между ними не было посторонней клавиши; иначе слот явно возвращается в `None`.

Первое нажатие двойного хоткея никогда не срабатывает и не помечается потреблённым, потому что итоговый замысел в этот момент неизвестен.

**Источники раздела**
- [engine.rs:14-21](file://crates/core/src/engine.rs#L14-L21)
- [engine.rs:57-61](file://crates/core/src/engine.rs#L57-L61)
- [engine.rs:143-190](file://crates/core/src/engine.rs#L143-L190)
- [engine.rs:165-216](file://crates/core/src/engine.rs#L165-L216)

### Потребление удерживаемых клавиш

Удерживаемые клавиши отслеживаются отдельно от правил. `Engine::held` помнит каждое нажатие вместе с тем, просили ли прятать его вывод. Отсюда три поведения:

1. **Первое нажатие.** Спрятать могут только завершённое двойное правило (и политика тапа Caps) — тогда бит `Held.hidden` становится истинным. Одиночные правила ничего не прячут: их решение принимается на отпускании, когда клавиши уже ушли приложениям; тест `single_rule_hides_nothing` фиксирует это как договор, а не случайность.
2. **Автоповтор.** Последующее нажатие той же удерживаемой клавиши не даёт `Fire`, но сохраняет прежнее решение `consume`.
3. **Отпускание.** Отпускание сопоставляется с удерживаемой клавишей; если она скрыта, `Outcome.consume` истинен, и приложение не видит лишнего key-up. После удаления из `held` дальнейшие отпускания прозрачны.

Два теста проверяют, что отпускание скрытого модификатора не оставляет рассогласованное состояние модификаторов, а второе физическое завершение после отпускания трактуется как новая допустимая комбинация.

**Источники раздела**
- [engine.rs:42-51](file://crates/core/src/engine.rs#L42-L51)
- [engine.rs:142-150](file://crates/core/src/engine.rs#L142-L150)
- [engine.rs:288-300](file://crates/core/src/engine.rs#L288-L300)
- [engine.rs:447-464](file://crates/core/src/engine.rs#L447-L464)
- [engine.rs:762-778](file://crates/core/src/engine.rs#L762-L778)

### Как `ignore_injected` разрывает циклы синтетического ввода

Синтетический ввод после перекодировки помечен `injected = true`. Отнесись движок к нему как к настоящему аппаратному, возник бы небезопасный цикл:

1. Настоящий хоткей совпадает → движок срабатывает.
2. `main.rs` вызывает перекодировку.
3. Перекодировка синтезирует `Ctrl+C` и `Ctrl+V`.
4. Хук наблюдает синтетический `Ctrl+C`.
5. Если это сочетание тоже совпадает с правилом, начинается новое срабатывание.
6. Операции с буфером обмена и дочерние процессы повторяются бесконечно.

Решение в два слоя:

- `Engine::on_key` сразу возвращает пустой результат, когда `ignore_injected` включён и `ev.injected` установлен.
- Конструкция движка по умолчанию использует `true`, поэтому обычный пользователь защищён ещё до того, как код приложения добавит свои страховки.

Тесты подтверждают: синтетическое нажатие не завершает комбинацию `ctrl+shift`, а движок с `ignore_injected = false` её принимает.

**Источники раздела**
- [engine.rs:92-106](file://crates/core/src/engine.rs#L92-L106)
- [engine.rs:447-466](file://crates/core/src/engine.rs#L447-L466)
- [config.rs:49-68](file://crates/core/src/config.rs#L49-L68)

## Анализ зависимостей

```mermaid
graph LR
    App["crates/app/main.rs"]
    WinLib["crates/win/lib.rs"]
    WinHook["crates/win/hook.rs"]
    CoreLib["crates/core/lib.rs"]
    CoreInput["crates/core/input.rs"]
    CoreEngine["crates/core/engine.rs"]
    CoreAction["crates/core/action.rs"]
    CoreConfig["crates/core/config.rs"]

    App --> CoreLib
    App --> WinLib
    WinLib --> CoreInput
    WinLib --> WinHook
    WinHook --> CoreInput
    CoreLib --> CoreEngine
    CoreLib --> CoreAction
    CoreLib --> CoreConfig
    CoreEngine --> CoreInput
    CoreEngine --> CoreConfig
    CoreEngine --> CoreInput
    CoreAction --> CoreConfig
    CoreAction --> CoreEngine
```

**Источники диаграмм**
- [lib.rs:9-21](file://crates/core/src/lib.rs#L9-L21)
- [input.rs:9-15](file://crates/core/src/input.rs#L9-L15)
- [engine.rs:1-10](file://crates/core/src/engine.rs#L1-L10)
- [action.rs:1-8](file://crates/core/src/action.rs#L1-L8)
- [config.rs:1-8](file://crates/core/src/config.rs#L1-L8)
- [lib.rs:1-10](file://crates/win/src/lib.rs#L1-L10)
- [hook.rs:1-11](file://crates/win/src/hook.rs#L1-L11)

Важные структурные моменты:

- Ядро зависит от нижележащих хоткеев, контрактов буфера обмена, журнала и перекодировки, но никогда от платформенных крейтов.
- `WindowsBackend` зависит от `switch_core::input` и `switch_core::hotkey`, но не от `switch_core::engine`. Маршрутизация живёт в слое приложения.
- `Engine` зависит от `KeyEvent` и `PhysicalKey`/`Spec`; в `Engine` никто не знает про `SendInput`, хуки или API буфера обмена.
- `Action::run` зависит только от `Action`, `Fire` и стандартных API процессов.
- Циклических зависимостей между этими четырьмя компонентами верхнего слоя нет.

**Источники раздела**
- [lib.rs:9-21](file://crates/core/src/lib.rs#L9-L21)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [hook.rs:1-27](file://crates/win/src/hook.rs#L1-L27)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Вопросы производительности

Реализация делает несколько осознанных выборов вокруг задержки потока хука:

| Аспект | Текущее поведение | Обоснование |
|---|---|---|
| Сопоставление правил | Один проход по зарегистрированным правилам на каждое нажатие. | Сопоставление остаётся быстрым и детерминированным; этого хватает для типовых пользовательских списков. |
| Блокировка `EventHandler` | Статический мьютекс обработчика отпускается перед вызовом замыкания, а само замыкание держит собственный `Arc<Mutex<...>>`. | Колбэк хука не держит остальные очереди дольше необходимого. |
| Изменение состояния | Мутации движка идут только внутри лока владельца вызова. | Нет конкуренции дальше одной критической секции на событие. |
| Выполнение действия | Запуск внешних процессов и перекодировка буфера идут в отдельном потоке-воркере на `mpsc`. | Решения о возврате из хука не зависят от диска, IPC и блокирующего ввода-вывода. |
| Записи журнала | Журналирование происходит в `deliver`, а не в `on_key`. | Меньше синхронных файловых записей на самом нижнем уровне хука. |
| Паузы инъекции | Параметры `hold_ms` и `settle_ms` ограничивают, как долго синтетические нажатия остаются активными. | Модификаторы не залипают на неопределённое время. |
| Принудительное отпускание | Физическое отпускание модификатора ждётся до 1.5 секунды, затем оно имитируется синтетическими key-up. | Последующие инъекции ведут себя предсказуемо, а не накапливают состояние модификаторов. |
| Сброс по устареванию | После большого разрыва движок сразу стирает held и armed. | Призрачные комбинации не срабатывают после невидимого переключения окна или повышения прав. |

Для очень больших наборов правил точками оптимизации могут стать индексация по основной клавише и фильтрация вооружённых слотов по вхождению частичной спецификации — при сохранении постоянства времени обработки на событие.

**Источники раздела**
- [engine.rs:111-190](file://crates/core/src/engine.rs#L111-L190)
- [hook.rs:86-95](file://crates/win/src/hook.rs#L86-L95)
- [main.rs:581-676](file://crates/app/src/main.rs#L581-L676)
- [main.rs:677-755](file://crates/app/src/main.rs#L677-L755)

## Руководство по устранению неполадок

| Симптом | Вероятная причина | Где смотреть |
|---|---|---|
| Правила не срабатывают в автоматизации | Синтетический ввод приходит с `injected = true`, а `ignore_injected` включён. | Значения `ignore_injected` по умолчанию и ранний выход в движке. |
| Двойное нажатие не срабатывает после любого другого набора | Иная клавиша сбросила вооружённый слот этого правила. | Ветка `Rule::accepts`, обнуляющая `armed[i]`. |
| После окна UAC хоткей работает, но прежние модификаторы игнорируются | Прошло больше `STALE_GAP_MS`, сработал `reset`. | Сравнение разрыва и `reset`. |
| Модификатор залип после сбоя автоматизации | Таймаут ожидания отпускания истёк, синтетический key-up не прошёл. | Ветки `wait_for_release` и `force_release`. |
| Буфер обмена отдаёт старые данные | Период устояния выделения короче, чем приложение читает буфер. | `settle_ms`, передаваемый в `recode_selection`. |
| Хоткей срабатывает рекурсивно | Неверный или отсутствующий `ignore_injected` вместе с возвратом инъекций. | Проверка синтетики в движке и путь перекодировки буфера. |
| Дочерний процесс действия показывает консоль | Сборка не под Windows или потерян флаг создания. | `CommandExt::creation_flags`. |
| `listen` сразу возвращается, не приняв событий | Регистрация хука упала с `BackendError::Listen`. | Разбор ошибок `SetWindowsHookExW`. |

Журнал помнит старт прослушивания, сработавшие правила, результаты и ошибки перекодировки и исходы действий — по нему видно, на каком этапе остановилась обработка.

**Источники раздела**
- [engine.rs:92-118](file://crates/core/src/engine.rs#L92-L118)
- [engine.rs:143-163](file://crates/core/src/engine.rs#L143-L163)
- [main.rs:581-790](file://crates/app/src/main.rs#L581-L790)

## Заключение

Главное проектное решение: логика сопоставления ядра заперта внутри закрытой границы трейта. `InputBackend` отделяет сбор событий и инъекцию от переходов состояния `Engine`, оценки правил и запуска действий. Благодаря этому:

- `Engine` детерминированно тестируется только на `KeyEvent` и `PhysicalKey`.
- `Action::run` потребляет лишь `Fire`, поэтому слой запуска потомков изолирован.
- Интеграция с Windows зажата в `WindowsBackend`, `KeyboardHook`, `vk::decode` и `inject::send_keys`.
- Будущая реализация для macOS или Linux обязана поставлять производителей `KeyEvent` и семантику `Control`, не трогая внутренности `Engine`.
- Циклы синтетического ввода исключены структурно: события помечаются как инъекции и отсекаются политикой `ignore_injected`.

Будущим сопровождающим стоит держать правило: никаких платформенных импортов выше ядра, никаких прямых API хуков внутри `Engine`, и любой поток синтетических нажатий наблюдаем через тот же интерфейс `InputBackend`.

[Источники не нужны: раздел подводит итог без разбора конкретных файлов]

## Приложения

### Чек-лист нового реализатора `InputBackend`

1. **Дать блокирующую подписку**
   - Реализовать `listen(&mut self, on_event)`, регистрирующий нативный хук или поток ОС.
   - Вызывать `on_event` для каждого `KeyEvent`.
   - Толковать `Control::Consume` как «не передавать это событие приложению».
   - Толковать `Control::Stop` как «завершить цикл событий и снять хук».
   - Переводить ошибки ОС в `BackendError::Listen`, `BackendError::Inject` или `BackendError::Clipboard` с человекочитаемым контекстом.

2. **Выполнить требования потокобезопасности**
   - Замыкание обработчика обязано быть `Send`.
   - Долгая работа не должна блокировать поток хука.
   - Если `listen` нельзя остановить из другого потока, предусмотрите собственный механизм отмены по образцу `stop_listen` либо примите, что вызывающий должен доводить до `Control::Stop`.

3. **Реализовать инъекцию аккуратно**
   - Переопределять `inject`, как только синтетический ввод поддержан.
   - Помечать новые события `injected = true`, чтобы движок их пропускал.
   - При неудаче возвращать `BackendError::Inject`, а не игнорировать её.
   - Не пускать инъекцию в тот же источник событий без отличия искусственного ввода.

4. **Сохранять монотонность меток времени**
   - Использовать часы от старта процесса, подобные `now_ms`, а не календарное время.
   - Сохранять порядок «нажатие — отпускание».

5. **Проверить контракты событий**
   - `KeyEvent.key` описывает только физические клавиши; перевод в виртуальные коды — дело бэкенда.
   - `KeyEvent.down` корректно отражает отпускание после нажатия.
   - `KeyEvent.injected` ложен для настоящего железа и истинен для имитации.

6. **Проверить поведение жизненного цикла**
   - `listen` одинаково успешно или одинаково неудачно работает в одинаковых условиях.
   - Снятие хука происходит после `Stop`, после успеха или после ошибки.
   - Повторный `listen` заменяет прежний обработчик либо явно падает.

### Пример минимального скелета

Новый бэкенд структурно должен выглядеть так:

```rust
struct MyBackend { /* platform subscriber handle */ }

impl InputBackend for MyBackend {
    fn listen(&mut self, on_event: EventHandler) -> Result<(), BackendError> {
        // Attach callback
        // Run blocking loop
        // Call on_event(key_event)
        // If on_event returns Control::Stop, break
        // Unhook
        // Clean up state
        Ok(())
    }

    fn inject(&self, keys: &[PhysicalKey], down: bool) -> Result<(), BackendError> {
        Err(BackendError::Unsupported)
    }
}
```

Реализации `inject` по умолчанию достаточно для стартового бэкенда, который ещё не обязан воспроизводить нажатия.

### Чек-лист тестов контракта

| Категория | Обязательный тест |
|---|---|
| Жизненный цикл | Успешный `listen` принимает одно событие и корректно останавливается. |
| Жизненный цикл | Ошибка регистрации возвращает `BackendError::Listen`. |
| Control | `Control::Pass` позволяет приложению получить клавишу. |
| Control | `Control::Consume` предотвращает передачу дальше. |
| Control | `Control::Stop` завершает цикл подписки. |
| Потоки | Обработчик можно вызывать параллельно из нескольких потоков, и он всё равно меняет своё состояние. |
| Инъекция по умолчанию | `inject` возвращает `BackendError::Unsupported`. |
| Переопределение инъекции | Реализованная инъекция отправляет реальный ввод ОС и распространяет ошибки. |
| Метки времени | Монотонные миллисекунды растут от события к событию. |
| Идентичность клавиш | Левые и правые модификаторы сохраняют отдельные идентичности. |
| Совместимость с движком | `Engine` принимает минимальную последовательность `KeyEvent` и отдаёт ожидаемый `Outcome`. |
| Защита от циклов | Синтетические события отличимы от настоящих через `KeyEvent.injected`. |
| Освобождение | Ресурсы отпускаются после `Stop`, ошибки или обычного возврата. |

**Источники раздела**
- [input.rs:33-56](file://crates/core/src/input.rs#L33-L56)
- [lib.rs:22-51](file://crates/win/src/lib.rs#L22-L51)
- [engine.rs:8-106](file://crates/core/src/engine.rs#L8-L106)

# Трейт InputBackend и сборка WindowsBackend

<cite>
**Файлы, на которые ссылается этот документ**   
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/core/src/input.rs](file://crates/core/src/input.rs)
- [crates/core/src/lib.rs](file://crates/core/src/lib.rs)
- [crates/win/src/hook.rs](file://crates/win/src/hook.rs)
- [crates/win/src/inject.rs](file://crates/win/src/inject.rs)
- [crates/win/src/vk.rs](file://crates/win/src/vk.rs)
- [crates/win/src/clipboard.rs](file://crates/win/src/clipboard.rs)
- [crates/win/src/console.rs](file://crates/win/src/console.rs)
- [crates/win/src/focus.rs](file://crates/win/src/focus.rs)
- [crates/win/src/instance.rs](file://crates/win/src/instance.rs)
- [crates/win/src/ipc.rs](file://crates/win/src/ipc.rs)
- [crates/win/src/window.rs](file://crates/win/src/window.rs)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
</cite>

## Содержание

1. [Введение](#введение)
2. [Структура проекта](#структура-проекта)
3. [Основные компоненты](#основные-компоненты)
4. [Обзор архитектуры](#обзор-архитектуры)
5. [Подробный анализ компонентов](#подробный-анализ-компонентов)
6. [Анализ зависимостей](#анализ-зависимостей)
7. [Соображения по производительности](#соображения-по-производительности)
8. [Руководство по устранению неполадок](#руководство-по-устранению-неполадок)
9. [Заключение](#заключение)

## Введение

Крейт `switch-win` — это реализация для Windows, спрятанная за единственным трейтом из `switch-core`: `InputBackend`. Разделение нужно ради одного: держать `switch-core` без единой зависимости от Windows и системных библиотек, чтобы логика ядра (разбор хоткеев, сопоставление правил, перекодирование буфера обмена, ведение журнала, загрузка конфигурации) компилировалась без Windows SDK. Всё, что касается Win32, живёт в `crates/win/src`, а наружу отдаётся только через этот маленький контракт плюс одна свободная функция верхнего уровня.

Здесь подробно разобрано, как именно `crates/win/src/lib.rs` собирает этот контракт: чем владеет `WindowsBackend`, как `listen` и `inject` проходят через платформенную границу, почему `stop_listen()` реализована как свободная функция уровня модуля, а не ещё один метод, какие модули win экспортируются и что делает каждый из них. Описаны также формы ошибок, которые видят потребители, и типовые режимы отказа.

## Структура проекта

```mermaid
graph TB
    subgraph "Независимое ядро"
        Core["switch-core<br/>input::InputBackend,<br/>KeyEvent, Control,<br/>BackendError"]
        Hotkey["switch-core<br/>hotkey::PhysicalKey"]
    end

    subgraph "Бэкенд Windows switch-win"
        Lib["crates/win/src/lib.rs<br/>pub struct WindowsBackend<br/>impl Default<br/>impl InputBackend<br/>pub fn stop_listen()"]
        Hook["hook.rs<br/>KeyboardHook +<br/>поток WH_KEYBOARD_LL"]
        Inject["inject.rs<br/>send_keys +<br/>force_release"]
        Vk["vk.rs<br/>decode / encode<br/>Virtual-Key ↔ PhysicalKey"]
        Ipc["ipc.rs<br/>QEX.Switch.listener<br/>Reload / Takeover"]
        Instance["instance.rs<br/>Local\\QEX.Switch.listener<br/>мьютекс экземпляра"]
        Window["window.rs<br/>владелец буфера обмена,<br/>окно только для сообщений"]
        Clipboard["clipboard.rs"]
        Console["console.rs<br/>подготовка stdio"]
        Focus["focus.rs"]
    end

    subgraph "Бинарник приложения"
        AppMain["app/src/main.rs<br/>make_backend()<br/>make_injector()<br/>stop_listen()"]
    end

    Core --> Hook
    Core --> Inject
    Core --> Lib
    Hotkey --> Lib
    Lib --> Hook
    Lib --> Inject
    Hook --> Vk
    Inject --> Vk
    Lib --> Ipc
    Lib --> Instance
    Lib --> Window
    AppMain --> Lib
```

**Источники диаграммы**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [crates/app/src/main.rs:1119-1224](file://crates/app/src/main.rs#L1119-L1224)

В манифесте крейт объявляет четыре зависимости: `switch-core` — платформенно-нейтральная поверхность API, `thiserror` — форматирование ошибок, `windows` — все биндинги Win32, плюс неявная зависимость от хэндла собственного исполняемого модуля процесса, который используют все компоненты цикла сообщений.

**Источники раздела**
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/core/src/lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)

## Основные компоненты

### Граница трейта `InputBackend`

`InputBackend` объявлен в `switch-core` и помечен как `Send`, поэтому владение может передаваться между потоками — но сами методы трейта не имеют права делать системные вызовы. Ответственностей две:

| Элемент | Форма сигнатуры | Назначение | По умолчанию |
|---|---|---|---|
| `listen` | `fn(&mut self, on_event: EventHandler) -> Result<(), BackendError>` | Заблокировать вызывающий поток, превращать сырые события клавиатуры в `KeyEvent` и вызывать `on_event` на каждое событие. `Control::Stop` обязан снять подписку и разблокировать цикл. | Обязателен |
| `inject` | `fn(&self, keys: &[PhysicalKey], down: bool) -> Result<(), BackendError>` | Выдать синтетический клавиатурный ввод в систему. Нужен для самопроверки хоткеев и для отправки нажатий при перекодировании текста. | Возвращает `BackendError::Unsupported` |

Дефолтный `inject` даёт неподдерживаемым платформам компилироваться без претензий — слой приложения уже проверяет это в `make_injector()` и пишет в лог, что инъекция недоступна, когда результат — `None`.

**Источники раздела**
- [crates/core/src/input.rs:28-53](file://crates/core/src/input.rs#L28-L53)
- [crates/app/src/main.rs:1159-1179](file://crates/app/src/main.rs#L1159-L1179)

### `WindowsBackend`

`WindowsBackend` намеренно тривиален. Его поля и конструкторы выглядят так:

| Элемент | Вид | Видимость | Роль |
|---|---|---|---|
| `hook: KeyboardHook` | поле | приватное | Хранит активный хук клавиатуры; это owning-обёртка над ним нулевого размера. |
| `new()` | метод | публичный | Собирает бэкенд со свежим `KeyboardHook`. |
| Реализация `Default` | impl трейта | выводится кодом | Делегирует `new()`, чтобы там, где нужно владение, вызывающие могли написать `WindowsBackend::default()`. |
| `listen` | impl трейта | видимость наследуется | Дословно передаёт вызов в `KeyboardHook::listen(on_event)`. |
| `inject` | impl трейта | видимость наследуется | Передаёт вызов в `inject::send_keys(keys, down)`. |

Обе реализации трейта — однострочные пробросы, поэтому `lib.rs` — чистая сборочная склейка: он соединяет платформенно-нейтральный API с тремя слоями под ним — `hook` для наблюдения, `inject` для синтеза и `vk` для перевода в обе стороны. Тип `KeyboardHook` тоже публично реэкспортируется, так что тесты и слои выше могут строить его напрямую и одновременно оставаться способными достучаться через трейт.

**Источники раздела**
- [crates/win/src/lib.rs:16-46](file://crates/win/src/lib.rs#L16-L46)

### Почему `stop_listen()` — не метод

`stop_listen()` объявлена на уровне крейта и напрямую вызывает `hook::quit()`. Привязать её к `InputBackend` нельзя, потому что `InputBackend::listen` забирает себя (`&mut self`) и возвращается только после завершения цикла сообщений. Значит, в момент, когда другой части программы нужно сказать «проснись сейчас», стабильной ссылки на экземпляр просто нет.

Конструкция намеренно не имеет состояния со стороны вызывающего: идентификатор потока хука лежит в модульной статической атомарной переменной `HOOK_THREAD` в `hook.rs`, поэтому подать сигнал завершения может любой поток — включая режим записи в консоли, который запускает работу рекордера, а потом обязан её прервать, — не храня ссылку на тот объект, который изначально вызвал `listen`.

Это решает ровно ту проблему, что описана в док-комментарии функции: когда пользователь записал комбинацию хоткея и убрал руки, новые события клавиатуры не приходят, пока снова что-нибудь не нажмут. Без явного сигнала выхода поток `listen` вечно сидел бы в `GetMessageW`, и запись зависла.

**Источники раздела**
- [crates/win/src/lib.rs:47-51](file://crates/win/src/lib.rs#L47-L51)
- [crates/win/src/hook.rs:25-53](file://crates/win/src/hook.rs#L25-L53)
- [crates/app/src/main.rs:1139-1154](file://crates/app/src/main.rs#L1139-L1154)

## Обзор архитектуры

```mermaid
sequenceDiagram
    participant App as "App main.rs"
    participant Back as "WindowsBackend"
    participant HK as "KeyboardHook / hook.rs"
    participant Sys as "Windows WH_KEYBOARD_LL"
    participant VK as "vk.rs"
    participant SND as "inject.rs"

    App->>Back: new()
    Note over App,Back: Box<dyn InputBackend> сохраняется при старте процесса
    App->>Back: listen(handler)
    Back->>HK: listen(handler)
    HK->>Sys: SetWindowsHookExW(WH_KEYBOARD_LL)
    Sys-->>HK: хэндл хука
    HK->>HK: HOOK_THREAD = GetCurrentThreadId()
    HK->>HK: цикл GetMessageW / DispatchMessageW
    Sys-->>HK: KBDLLHOOKSTRUCT при нажатии/отпускании
    HK->>VK: decode(vkCode, extended flag)
    VK-->>HK: Option<PhysicalKey>
    HK->>HK: dispatch → handler.on_event(KeyEvent)
    App-->>Back: inject(keys, down)
    Back->>SND: send_keys(keys, down)
    SND->>VK: encode(PhysicalKey)
    VK-->>SND: (virtual_key, is_extended)
    SND->>Sys: SendInput(INPUT_KEYBOARD[], size)
    Sys-->>SND: число принятых
```

**Источники диаграммы**
- [crates/win/src/lib.rs:34-41](file://crates/win/src/lib.rs#L34-L41)
- [crates/win/src/hook.rs:40-121](file://crates/win/src/hook.rs#L40-L121)
- [crates/win/src/inject.rs:17-60](file://crates/win/src/inject.rs#L17-L60)
- [crates/win/src/vk.rs:39-84](file://crates/win/src/vk.rs#L39-L84)

Диаграмма показывает полный путь через границу: вход через `WindowsBackend`, перевод через `vk` и две отдельные используемые подсистемы Windows — `WH_KEYBOARD_LL` для чтения событий и `SendInput` для их записи.

## Подробный анализ компонентов

### Экспорты модулей `lib.rs` и их ответственность

```mermaid
graph LR
    Root["switch_win (lib.rs)"]
    Root --> C["clipboard — чтение/запись данных буфера обмена<br/>владеет окном только для сообщений через window::owner()"]
    Root --> CO["console — prepare_stdio + probe"]
    Root --> F["focus — вспомогательные функции активного окна"]
    Root --> H["hook — KeyboardHook,<br/>цикл SetWindowsHookExW,<br/>HANDLER, HOOK_THREAD"]
    Root --> I["inject — send_keys, force_release,<br/>wait_for_release"]
    Root --> N["instance — имя мьютекса LISTENER,<br/>acquire() + Guard"]
    Root --> P["ipc — QEX.Switch.listener<br/>класс окна, сигналы Reload/Takeover"]
    Root --> V["vk — Virtual-Key ↔ PhysicalKey"]
    Root --> W["window — окно только для сообщений<br/>HWND владельца буфера обмена"]
```

**Источники диаграммы**
- [crates/win/src/lib.rs:3-11](file://crates/win/src/lib.rs#L3-L11)
- [crates/win/src/hook.rs:25-29](file://crates/win/src/hook.rs#L25-L29)
- [crates/win/src/ipc.rs:68-83](file://crates/win/src/ipc.rs#L68-L83)
- [crates/win/src/window.rs:56-115](file://crates/win/src/window.rs#L56-L115)
- [crates/win/src/instance.rs:17-84](file://crates/win/src/instance.rs#L17-L84)

| Модуль | Ответственность | Публичная поверхность | Зависит от других модулей win |
|---|---|---|---|
| `clipboard` | Мост между clipboard API из `switch-core` и настоящими вызовами `OpenClipboard` / `SetClipboardData`; управляет форматами буфера обмена, снимками и восстановлением | Реэкспортируемые элементы, которые использует конвейер буфера обмена core | `window` (HWND-владелец), `focus`, `instance` |
| `console` | Делает стандартные потоки пригодными для бинарника с GUI-подсистемой; даёт диагностический вывод-зонд | `prepare_stdio`, вспомогательные функции зонда | внутренних нет |
| `focus` | Находит сфокусированное окно приложения или взаимодействует с ним | Хелперы окна фокуса | `instance`, `window` |
| `hook` | Ставит и крутит `WH_KEYBOARD_LL`; превращает `KBDLLHOOKSTRUCT` в `KeyEvent`; хранит текущий `EventHandler` в статическом мьютексе | `KeyboardHook`, `quit`, внутренности `pump_messages` видны через `InputBackend` | `vk`, `switch_core::input` |
| `inject` | Синтезирует события клавиатуры через `SendInput`; ждёт и принудительно отпускает зажатые модификаторы перед синтетическими командами | `send_keys`, `wait_for_release`, `force_release` | `vk`, `switch_core::hotkey` |
| `instance` | Шлюз единственного экземпляра: именованный мьютекс уровня сессии, чтобы два слушателя не перехватывали друг у друга уже потреблённые хоткеи | `LISTENER`, `Guard`, `acquire` | внутренних нет |
| `ipc` | Окно только для сообщений `QEX.Switch.listener` для межпроцессных `Reload` / `Takeover`; следит за id рабочего потока и синхронизацией остановки | `Signal`, `spawn`, `shutdown`, `Handler` | внутренних нет |
| `vk` | Переводит между `PhysicalKey` и виртуальными кодами Windows плюс решает вопрос флага extended | `decode`, `encode`, `is_extended`, константы | внутренних нет |
| `window` | Создаёт принадлежащее текущему потоку окно только для сообщений `QEX.Switch.ClipboardOwner` — это нужно, потому что `OpenClipboard` привязывает данные к реальному окну | `owner`, `create`, `class_registered` | внутренних нет |

Заметьте: `instance.rs` и `ipc.rs` используют один и тот же шаблон имени мьютекса (`Local\QEX.Switch...`) и оба опираются на глобальные именованные объекты в границах интерактивной сессии, тогда как `window.rs` держит своё окно thread-local именно потому, что `OpenClipboard` требует, чтобы окно-владелец принадлежало вызывающему потоку.

**Источники раздела**
- [crates/win/src/lib.rs:3-13](file://crates/win/src/lib.rs#L3-L13)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)
- [crates/win/src/instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)
- [crates/win/src/window.rs:1-115](file://crates/win/src/window.rs#L1-L115)

#### Форма класса `KeyboardHook`

```mermaid
classDiagram
    class KeyboardHook {
        +new() KeyboardHook
    }

    class InputBackend {
        <<trait>>
        +listen(on_event) Result
        +inject(keys, down) Result
    }

    class Handler {
        +on_event(event) Control
    }

    class KeyEvent {
        +PhysicalKey key
        +bool down
        +bool injected
        +u64 at_ms
    }

    KeyboardHook ..|> InputBackend : реализует
    KeyboardHook --> Handler : хранит в HANDLER
    Handler --> KeyEvent : производит
```

**Источники диаграммы**
- [crates/win/src/hook.rs:25-52](file://crates/win/src/hook.rs#L25-L52)
- [crates/core/src/input.rs:28-53](file://crates/core/src/input.rs#L28-L53)

#### Поток от события к отправке внутри `listen`

```mermaid
flowchart TD
    Start(["KeyboardHook::listen"]) --> Store["Захват блокировки HANDLER,<br/>замена текущего EventHandler"]
    Store --> Pump["Вызов pump_messages()<br/>блокирующий цикл"]
    Pump --> HookInstall["GetModuleHandleW<br/>+ SetWindowsHookExW"]
    HookInstall --> InstallOk{"Хук установлен?"}
    InstallOk -->|Нет| ReturnListen["Возврат BackendError::Listen"]
    InstallOk -->|Да| SaveId["Сохранить id потока в HOOK_THREAD"]
    SaveId --> Loop["GetMessageW / TranslateMessage / DispatchMessageW"]
    Loop --> Quit{"Получен WM_QUIT?"}
    Quit -->|Нет| Handle["hook_proc:<br/>vk::decode, сборка KeyEvent, dispatch"]
    Handle --> Ctrl{"Результат Control"}
    Ctrl -->|Pass| Loop
    Ctrl -->|Consume| Loop
    Ctrl -->|Stop| QuitMsg["PostQuitMessage"]
    QuitMsg --> Loop
    Quit -->|Да| Unhook["UnhookWindowsHookEx<br/>очистка HOOK_THREAD"]
    Unhook --> ReleaseHandler["Очистить слот HANDLER"]
    ReleaseHandler --> Ok(["Возврат Ok(()))])
    ReturnListen --> End(["Выход"])
    Ok --> End
```

**Источники диаграммы**
- [crates/win/src/hook.rs:40-96](file://crates/win/src/hook.rs#L40-L96)

Важная деталь: `listen` ставит хук **в вызывающем потоке**, а не в свежезапущенном — `pump_messages` крутит `GetMessageW` синхронно. Поэтому `HOOK_THREAD` — это `AtomicU32` с id вызывающего потока: так `quit()` попадает в нужный цикл, хотя сам `quit()` никогда не блокируется.

#### Путь `inject` через кодирование в `vk`

```mermaid
flowchart TD
    S(["inject::send_keys"]) --> Build["Итерация среза PhysicalKey"]
    Build --> Encode{"vk::encode(key)?"}
    Encode -->|UnknownKey| ErrU["Err(BackendError::UnknownKey)"]
    Encode -->|VK + extended| Map["MapVirtualKeyW(VK_TO_VSC)<br/>для wScan"]
    Map --> Flags["Сборка KEYBD_EVENT_FLAGS:<br/>расширенная клавиша? key-up?"]
    Flags --> Push["Добавить INPUT_KEYBOARD"]
    Push --> Next{"Ещё клавиши?"}
    Next -->|Да| Build
    Next -->|Нет| Send["SendInput(inputs.len(), size_of<INPUT>)"]
    Send --> Count{"sent == inputs.len()?"}
    Count -->|Нет| ErrI["Err(BackendError::Inject(format))"]
    Count -->|Да| OK(["Возврат Ok(())"])
```

**Источники диаграммы**
- [crates/win/src/inject.rs:17-60](file://crates/win/src/inject.rs#L17-L60)
- [crates/win/src/vk.rs:106-139](file://crates/win/src/vk.rs#L106-L139)

Отсюда могут выйти две разные ошибки, и значат они разное:

| Ошибка | Где возникает | Значение | Вероятная причина |
|---|---|---|---|
| `BackendError::UnknownKey(String)` | `inject::send_keys` во время кодирования | У данного `PhysicalKey` нет отображения на виртуальный код Windows | Нестандартная аппаратная раскладка, необычный id клавиши или клавиша, отклонённая `encode` |
| `BackendError::Inject(String)` | `inject::send_keys` после `SendInput` | `SendInput` вернул меньше принятых событий, чем было передано | Отказ на уровне системы — правила фокуса, ограничения безопасности, гонки по времени с модификаторами, уже внедрённое состояние |

Третий вариант, который стоит назвать, приходит из слоя выше: если инжектор создан для не-Windows конфигурации, `make_injector` возвращает `None`, и приложение пишет, что инъекция недоступна на текущей платформе, даже не пытаясь ничего вызывать.

**Источники раздела**
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/app/src/main.rs:1171-1197](file://crates/app/src/main.rs#L1171-L1197)

#### Ошибки отравения мьютекса считаются невосстановимыми

В `hook.rs` трижды встречается `expect("handler lock poisoned")` на статическом мьютексе `HANDLER`, и ещё дважды в `ipc.rs` защищены `IDS`, `THREAD_ID` и `WORKER`. Логика везде последовательная:

- `HANDLER` содержит единственный живой `EventHandler`, вызываемый из `hook_proc`. Если этот мьютекс отравлен, значит более ранняя паника произошла при исполнении пользовательского замыкания-колбэка. Тогда вызов `OnEvent` изнутри низкоуровневого хука либо уйдёт в рекурсию по сломанному состоянию, либо потеряется на отравленном мьютексе. Возврат `Control::Pass` — и так безопасное поведение при отсутствующем или занятом обработчике, поэтому отравение `HANDLER` считается фатальным: восстановиться невозможно, не потеряв установленный хук целиком.
- `HOOK_THREAD` — это `AtomicU32`, а не мьютекс, именно потому, что её пишут вне синхронизируемых контекстов и читают из `quit()` на произвольных потоках. Рисков отравения здесь нет.
- В `ipc.rs` отравение `THREAD_ID`/`WORKER` означает, что IPC-воркер не запустился или не завершился корректно, и окно слушателя осталось в несогласованном состоянии жизненного цикла. От этих `expect` вызывающий `spawn` или `shutdown` всё равно не получает никакой осмысленной дополнительной диагностики.

Коротко: отравленный статический мьютекс — признак уже случившейся порчи общего рантайм-состояния, а не временного условия, которое разумно повторить.

**Источники раздела**
- [crates/win/src/hook.rs:25-52](file://crates/win/src/hook.rs#L25-L52)
- [crates/win/src/hook.rs:70-96](file://crates/win/src/hook.rs#L70-L96)
- [crates/win/src/ipc.rs:129-190](file://crates/win/src/ipc.rs#L129-L190)

#### Когда пользователь отпускает клавиши во время записи

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Listening : "record(backend, stop)"
    Listening --> WaitingForRelease : "пользователь убрал руки,<br/>событий больше нет"
    WaitingForRelease --> Timeout : "новые нажатия не приходят"
    Timeout --> Stuck : "старый дизайн: listen() не возвращается"
    WaiterStops : "stop_listen() шлёт WM_QUIT<br/>в сохранённый HOOK_THREAD"
    Stuck --> Resolved : "stop_listen() доходит до hook::quit()"
    Quitting : "HOOK_THREAD = 0,<br/>хук снят, обработчик очищен"
    Listening --> Quitting : "Control::Stop либо quit()"
    Quitting --> Closed : "поток завершается"
```

**Источники диаграммы**
- [crates/win/src/hook.rs:40-53](file://crates/win/src/hook.rs#L40-L53)
- [crates/win/src/lib.rs:47-51](file://crates/win/src/lib.rs#L47-L51)

Режим записи зависит от `stop_listen()`, потому что до заблокированного цикла сообщений больше нечем достучаться. Как только все физические клавиши из записанной последовательности отпущены, следующее прерывание клавиатуры может не прийти вовсе. Чтобы освободить фоновый рекордер, нужно прервать `GetMessageW`, а надёжно это делается только через `PostThreadMessageW(id, WM_QUIT)`.

**Источники раздела**
- [crates/win/src/lib.rs:47-51](file://crates/win/src/hook.rs#L47-L51)
- [crates/win/src/hook.rs:40-53](file://crates/win/src/hook.rs#L40-L53)

## Анализ зависимостей

```mermaid
graph TD
    SW["crates/win"]
    SC["crates/core"]
    A["crates/app"]

    SW -- "использует" SC
    A -- "использует" SW
    A -- "использует" SC

    H["hook.rs"]
    INJ["inject.rs"]
    VK["vk.rs"]
    IPC["ipc.rs"]
    INST["instance.rs"]
    WIN["window.rs"]
    CL["clipboard.rs"]
    FO["focus.rs"]
    CO["console.rs"]

    H --> VK
    H --> SC
    INJ --> VK
    INJ --> SC
    CL --> WIN
    CL --> FO
    CL --> INST
    IPC --> None
    INST --> None
    WIN --> None
    CO --> None
```

**Источники диаграммы**
- [crates/win/src/lib.rs:3-11](file://crates/win/src/lib.rs#L3-L11)
- [crates/win/src/hook.rs:1-10](file://crates/win/src/hook.rs#L1-L10)
- [crates/win/src/inject.rs:1-12](file://crates/win/src/inject.rs#L1-L12)
- [crates/win/src/clipboard.rs](file://crates/win/src/clipboard.rs)
- [crates/win/src/window.rs:1-15](file://crates/win/src/window.rs#L1-L15)
- [crates/win/src/instance.rs:1-12](file://crates/win/src/instance.rs#L1-L12)

Круговой зависимости между `hook` и `ipc` нет, хотя оба хранят статические слоты обработчиков и управляют временем жизни воркеров. `hook` зависит только от `vk` и `switch-core`; `ipc` вообще не импортирует внутренних модулей win. `clipboard` — самый глубокий потребитель: зависит от `window` и косвенно от `focus` и `instance`. `lib.rs` сводит всё, кроме приватной обвязки, в одно плоское пространство имён.

Единственная внешняя зависимость самого бэкенда — `switch-core`; обратное направление появляется в местах вызова в `app/src/main.rs`, где `make_backend`, `make_injector` и `stop_listen` закрыты `#[cfg(windows)]`.

**Источники раздела**
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/src/main.rs:1119-1179](file://crates/app/src/main.rs#L1119-L1179)

## Соображения по производительности

- **Диспетч хука не держит блокировки долго.** `dispatch` захватывает `HANDLER`, клонирует `Arc` с замыканием, отпускает блокировку и только потом вызывает замыкание отдельно. Держать `Mutex` во время сопоставления правил на слое приложения значило бы, что каждое нажатие ждёт все последующие. Это разделение важно уже при обычном темпе печати, потому что callback хука исполняется в контексте `DispatchMessageW`.
- **Размер пакета `SendInput` равен числу клавиш.** Один `Vec::with_capacity(keys.len())` на вызов исключает перевыделение под каждую клавишу в составных хоткеях вроде `Ctrl+Alt+Shift+Delete`.
- **Проверка `SendInput` дешёвая, но жёсткая.** Сравнивается только возвращённое количество с длиной собранного вектора — без повторов и без разбора частичного приёма. Критический путь остаётся быстрым, а вызывающий обязан громогласно ошибаться, когда система отвергает события.
- **IPC-сообщения переиспользуют зарегистрированные id.** `Signal::message_id` вызывает `RegisterWindowMessageW` один раз на вариант enum-а `Signal` и кэширует при повторных вызовах, поэтому межпроцессные сигналы reload не платят за регистрацию каждый раз.
- **Владелец буфера обмена кэшируется на процесс по классу.** `class_registered` использует `OnceLock`, так что регистрация `QEX.Switch.ClipboardOwner` происходит один раз, сколько бы потоков ни открывали буфер обмена.
- **Никакого оверхеда пула потоков.** И цикл хука, и IPC-воркер — выделенные потоки: нет затрат на создание пула, а протокол остановки остаётся простым и детерминированным.

## Руководство по устранению неполадок

| Симптом | Наблюдаемая ошибка | Где корень | Что смотреть |
|---|---|---|---|
| Приложение отказывается начинать слушать хоткеи | `BackendError::Listen(String)` | `hook.rs`, `pump_messages`, после `GetModuleHandleW` или `SetWindowsHookExW` | Ограниченный контекст (приложение с повышенными правами зовёт неповышенный сервис, процесс уже зацеплен другим агентом, некорректный хэндл модуля, сбой загрузки DLL). Проверьте токен процесса и нет ли уже другого хука. |
| Синтетическая команда молча проигнорирована или применена частично | `BackendError::Inject(String)` со счётчиком принятых | `inject.rs` после `SendInput` | Принято меньше ввода, чем отправлено. Проверьте состояние зажатых модификаторов, тайминг `wait_for_release`, не перехватила ли клавиши другая программа, допускает ли целевое окно синтетический ввод. |
| Неизвестная клавиша при повторе или инъекции | `BackendError::UnknownKey(name)` | `inject.rs` | `vk::encode` вернул `None`; проверьте источник клавиши и раскладку. |
| Второй экземпляр `switch` не запускается | Строка со «already started» | `instance.rs::acquire` | Сессионный мьютекс `Local\QEX.Switch.listener` всё ещё удерживается предыдущим процессом. |
| IPC reload/takeover как будто ничего не делает | Несовпадение при поиске класса окна | `ipc.rs` | Слушатель обязан был вызвать `spawn`; id сообщений зависят от того, что `RegisterWindowMessageW` возвращает один и тот же id для одной и той же строки. |
| Снимок буфера обмена пуст после попытки копирования | Пустой перечень форматов | `window.rs` | Нужно окно — владелец буфера обмена; передача `NULL` привязывает владение к задаче, а уничтожение оставляет висячие ссылки. Используйте `owner()`. |
| Зависание по таймауту записи | Прямого `BackendError` нет | `hook.rs`, `HOOK_THREAD` | Без `stop_listen()` у `GetMessageW` нет выхода из цикла, когда все физические клавиши уже отпущены. |
| Падение или немедленный выход потока хука | Паника из `expect("handler lock poisoned")` | `hook.rs` | Более ранняя паника внутри замыкания-обработчика отравила `HANDLER`. Ищите в логах сбои колбэка, вместо того чтобы ловить отравение. |

Полезная эксплуатационная грань: `BackendError::Listen` и `BackendError::Inject` доходят до бинарника приложения и превращаются в читаемые человеком строки в stderr, а паники отравения обходят штатную обработку ошибок целиком. Относитесь к `Listen` как к восстановимой ошибке на старте (повторить, смягчить логирование, сообщить причину), к `Inject` — как к условному отказу (часть клавиш всё же могла долететь до системы), а к отравленным мьютексам — как к следу уже случившейся невосстановимой порчи.

**Источники раздела**
- [crates/win/src/hook.rs:64-96](file://crates/win/src/hook.rs#L64-L96)
- [crates/win/src/inject.rs:17-60](file://crates/win/src/inject.rs#L17-L60)
- [crates/win/src/instance.rs:56-83](file://crates/win/src/instance.rs#L56-L83)
- [crates/win/src/window.rs:66-115](file://crates/win/src/window.rs#L66-L115)
- [crates/core/src/input.rs:30-41](file://crates/core/src/input.rs#L30-L41)

## Заключение

`crates/win/src/lib.rs` — точка сборки между намеренно минимальным платформенно-нейтральным контрактом и шестью взаимодействующими подсистемами Windows. `InputBackend` нужен, чтобы в `switch-core` не было ни одного Windows-символа; каждый вызов Win32 пересекает границу ровно один раз — через `KeyboardHook::listen` для наблюдения и через `inject::send_keys` для синтеза. Собственной логики у `WindowsBackend` нет, поэтому границу легко проверить простым просмотром кода.

`stop_listen()` живёт на уровне крейта, а не на трейте, потому что в блокирующем цикле сообщений хука в момент прерывания нет пригодного экземпляра, а id потока хранится статически именно для того, чтобы послать терминальный сигнал из любого места. Это одно проектное решение снимает взаимоблокировку «запись при отпущенных клавишах».

Остальные модули win специализированы узко: `vk` — перевод кодов клавиш, `hook` — наблюдение, `inject` — синтез, `ipc` — межпроцессное управление, `instance` — семантика синглтона, `window` — владение буфером обмена, а `clipboard`, `focus` и `console` — платформенная интеграция слоёв выше. Ошибки честно ложатся на эти подсистемы, а отравленные мьютексы справедливо считаются невосстановимыми: это порча общего рантайм-состояния, а не ошибка, которую можно повторить.

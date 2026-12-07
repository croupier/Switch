# Публичная API-поверхность ядра

<cite>
**Файлы, на которые ссылается этот документ**   
- [lib.rs](file://crates/core/src/lib.rs)
- [config.rs](file://crates/core/src/config.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [hotkey.rs](file://crates/core/src/hotkey.rs)
- [input.rs](file://crates/core/src/input.rs)
- [Cargo.toml](file://crates/core/Cargo.toml)
- [main.rs](file://crates/app/src/main.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [main.rs](file://crates/stub/src/main.rs)
</cite>

## Содержание
1. Введение
2. Структура проекта
3. Основные компоненты
4. Обзор архитектуры
5. Подробный разбор компонентов
6. Анализ зависимостей
7. Замечания по совместимости
8. Заключение

## Введение
Это краткая справочная запись про публичную поверхность, которую реэкспортирует `switch-core`. Сам крейт намеренно тонкий: он задаёт форму конфигурации, правил, событий ввода и разбор спецификации хоткеев, а платформенно-специфичное поведение живёт в соседних крейтах вроде `switch-win`. Внешние потребители видят только перечисленные ниже элементы; приватные модули вроде `action`, `clipboard` и `journal` остаются внутренними, хотя их имена заметны по объявлениям `pub mod` в манифесте библиотеки ядра.

Таблица в следующем разделе один раз перечисляет каждый элемент `pub use`: модуль-источник, атрибуты derive там, где они важны, основные методы, типы параметров и возврата, а также соседний крейт, который даёт настоящую реализацию. Дальше объясняется, как `Engine` связывает вызывающий код с конвейером правил, как работает разбор `Spec` и как бэкенд Windows удовлетворяет `InputBackend`.

## Структура проекта
Расположение крейтов компактно и ложится на публичную поверхность напрямую:

```mermaid
graph TB
    subgraph "switch-core"
        CORE["крейт lib.rs<br/>реэкспорты"]
        CFG["config.rs<br/>Config"]
        ENG["engine.rs<br/>Engine, Fire, Outcome, Rule, RuleKind"]
        HK["hotkey.rs<br/>KeyId, PhysicalKey, Side, Spec, SpecError"]
        INP["input.rs<br/>BackendError, Control, EventHandler,<br/>InputBackend, KeyEvent"]
        PRIVATE["Приватные модули<br/>action, clipboard, journal, recode"]
    end

    subgraph "Потребители"
        APP["app/main.rs"]
        WIN["win/lib.rs"]
        STUB["stub/main.rs"]
    end

    CORE --> CFG
    CORE --> ENG
    CORE --> HK
    CORE --> INP
    CORE --> PRIVATE

    APP --> CORE
    WIN --> CORE
    STUB --> CORE
```

**Источники диаграммы**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [main.rs:1-108](file://crates/app/src/main.rs#L1-L108)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [main.rs:1-40](file://crates/stub/src/main.rs#L1-L40)

**Источники раздела**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)

## Основные компоненты
Каждый публичный тип, доступный через `switch_core`, определён ровно в одном из четырёх соседних модулей. Ниже они записаны один раз, чтобы читателю не пришлось искать по файлам.

| Элемент | Модуль-источник | Важные атрибуты derive / трейты | Основные функции или методы | Типы параметров | Тип возврата | Где реализовано поведение |
|---|---|---|---|---|---|---|
| `Config` | `config` | `Serialize`, `Deserialize` | Значения конфигурации всего приложения, включая пути к папкам и параметры логирования | Н/Д (объект конфигурации) | None (сохранением занимается `serde_json`) | Загружается через `config::load`; потребляется точками входа приложения. |
| `Engine` | `engine` | — | Доступные способы построить плюс обработка событий | Параметры сборки описывают набор правил; `on_key` получает событие | Исход события, управляющий инъекцией | Внутреннее сопоставление правил в `engine`; `EventHandler` поставляет вызывающая сторона. |
| `Fire` | `engine` | — | Несёт действие, которое надо запустить для совпавшего правила | None (вариант, несущий событие) | Потребляется при срабатывании правила | `engine` выбирает его после сопоставления с `Rule`. |
| `Outcome` | `engine` | — | Описывает, как вызывающему коду обращаться с потоком клавиш | None | Возвращается из колбэков `on_key` | `engine` решает, внедрять ли физические клавиши. |
| `Rule` | `engine` | — | Правило: какие последовательности клавиш запускают действие | None (строится разбором конфигурации) | Сопоставляется с входящими `KeyEvent` | `engine` сравнивает правила с историей нажатий. |
| `RuleKind` | `engine` | — | Дискриминант, различающий одиночный и двойной хоткей | Используется как переключатель в рабочих процессах записи | Значение enum | Разбирается из файла конфигурации. |
| `KeyId` | `hotkey` | — | Стабильный идентификатор токена клавиши | None | Сопоставляется с разобранными токенами | Сканер `hotkey` порождает их во время разбора спецификации. |
| `PhysicalKey` | `hotkey` | `Copy`, `Clone`, `Debug`, `PartialEq`, `Eq`, `Hash` | Числовой код виртуальной клавиши, общий со слоем ОС | Целые числа платформы, обычно `u32` или `u16` в зависимости от ОС | Передаётся в бэкенды инъекции | Потребляется `windows::Win32::UI::WindowsAndMessaging::SendInput` через `win/inject.rs`. |
| `Side` | `hotkey` | `Copy`, `Clone`, `Debug`, `PartialEq`, `Eq` | Группировка сторон модификаторов, например левый и правый варианты | None | Значение enum | Разбирается из токенов модификаторов в строке спецификации. |
| `Spec` | `hotkey` | — | Разобранное представление пользовательской спецификации хоткея | Н/Д (создаётся разбором) | Проверенные данные, далее сериализуется | `hotkey::Spec::parse`. |
| `SpecError` | `hotkey` | `Debug`, `Display`, `Error` | Диагностическое сообщение для некорректной спецификации | Нагрузка ошибки, прикреплённая к `Err` | Возвращается вместе с `Result` | `hotkey::Spec::parse` сводит сбои лексера и парсера в этот тип. |
| `BackendError` | `input` | `Debug`, `Display`, `Error` | Ошибка из любого вызова уровня операционной системы | Нагрузка ошибки, прикреплённая к `Err` | Возвращается из `listen`/`inject` | Формируется в `switch_win::hook` и `switch_win::inject`. |
| `Control` | `input` | — | Решение обработчика по одному событию клавиши | None (вариант, который возвращает колбэк) | Возвращается сразу для каждого события | Потребляется конвейером ядра после `on_key` вызывающей стороны. |
| `EventHandler` | `input` | Псевдоним типа-функции | Колбэк, который пишет вызывающая сторона: получает событие клавиши и решает, что дальше | `KeyEvent`, полученный от слушателя | Экземпляр `Control` на каждое событие | Пишется приложением (`app`) либо обёрткой бэкенда Windows (`win`). |
| `InputBackend` | `input` | Трейт | Захват клавиатуры на уровне ОС и инъекция синтетических нажатий | `EventHandler`, срез `PhysicalKey`, булев флаг down | Результат с `BackendError` | Реализовано в `win::WindowsBackend`. |
| `KeyEvent` | `input` | `Copy`, `Clone`, `Debug`, `PartialEq`, `Eq`, `Hash` | Неизменяемый снимок одной нажатой или отпущенной клавиши | Отметки времени и идентификаторы внутри структуры | Создаётся бэкендами и передаётся в `on_key` | Конструируется в `switch_win::hook` до попадания в обработчик. |

**Источники раздела**
- [lib.rs:14-21](file://crates/core/src/lib.rs#L14-L21)
- [config.rs:1-30](file://crates/core/src/config.rs#L1-L30)
- [engine.rs:1-60](file://crates/core/src/engine.rs#L1-L60)
- [hotkey.rs:1-50](file://crates/core/src/hotkey.rs#L1-L50)
- [input.rs:1-50](file://crates/core/src/input.rs#L1-L50)

## Обзор архитектуры
`switch-core` показывает узкие ворота: конфигурация входит через `Config`, платформенный ввод приходит через `InputBackend`, а движок превращает последовательности клавиш в действия. Ничего остальное — действия, работа с буфером обмена, таблицы перекодировки, запись журнала — в устойчивый контракт реэкспорта не входит.

```mermaid
graph LR
    subgraph "Внешние потребители"
        APP["app/main.rs"]
        WIN["win/lib.rs<br/>WindowsBackend"]
        STUB["stub/main.rs"]
    end

    subgraph "Публичный API switch-core"
        CONFIG["Config"]
        ENGINE["Engine<br/>on_key(Fn(KeyEvent)<br/> -> Outcome)"]
        INPUT["InputBackend<br/>listen(on_event)<br/>inject(keys, down)"]
        HOTKEY["Spec<br/>parse(spec)<br/>-> Result<Spec, SpecError>"]
        EVENT["KeyEvent"]
        CONTROL["Control"]
    end

    subgraph "Приватное внутри switch-core"
        ACTION["action"]
        CLIP["clipboard"]
        JOURNAL["journal"]
        RECODE["recode"]
    end

    APP --> CONFIG
    APP --> ENGINE
    APP --> HOTKEY
    APP --> EVENT

    WIN --> INPUT
    WIN --> ENGINE
    WIN --> HOTKEY

    STUB --> JOURNAL

    ENGINE --> ACTION
    ENGINE --> CLIP
    ENGINE --> RECODE
    ENGINE --> JOURNAL

    CONFIG --> ENGINE
    CONFIG --> ACTION
```

**Источники диаграммы**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [main.rs:1-138](file://crates/app/src/main.rs#L1-L138)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [main.rs:1-40](file://crates/stub/src/main.rs#L1-L40)

## Подробный разбор компонентов

### Engine: конструирование и контракт on_key
`Engine` — главная точка оркестрации для внешнего кода. Его строят из загруженных настроек и зарегистрированных правил, а затем устанавливают одно замыкание `on_key`. Оно обязано прочитать `KeyEvent` и вернуть `Control`, описывающий, следует ли событие внедрить, спрятать или прервать работу. Движок отдаёт исходы только через собственный интерфейс и не показывает сырое замыкание наружу; подпись замыкания — та обязанность, которую выполняет вызывающая сторона.

```mermaid
sequenceDiagram
    participant APP as "app/main.rs"
    participant CORE as "switch_core::engine"
    participant INP as "switch_core::input"
    participant WIN as "win::WindowsBackend"
    participant HOOK as "switch_win::hook"

    APP->>CORE: "Engine::new(Config)"
    CORE-->>APP: "engine handle"
    APP->>CORE: "engine.on_key(|event| { ... })"
    CORE-->>APP: "listener ready"

    WIN->>INP: "listen(handler)"
    INP->>HOOK: "install keyboard hook"
    HOOK-->>INP: "KeyEvent"
    INP-->>CORE: "invoke on_key(KeyEvent)"
    CORE-->>WIN: "Outcome"
    WIN->>WIN: "inject or pass-through"
```

**Источники диаграммы**
- [lib.rs:16-16](file://crates/core/src/lib.rs#L16-L16)
- [main.rs:1-138](file://crates/app/src/main.rs#L1-L138)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

Важные ожидания:
- `on_key` получает один `KeyEvent` и обязан решить его судьбу через вариант `Control`.
- `Engine` потребляет получившийся исход, чтобы определить, будет ли синтетическая инъекция.
- `Fire`, `Rule` и `RuleKind` относятся к тому же модулю `engine` и участвуют внутри него в выборе правила.
- Точный путь конструирования и регистрация `on_key` объявлены в `engine.rs` и потребляются в `app/main.rs`.

**Источники раздела**
- [lib.rs:16-16](file://crates/core/src/lib.rs#L16-L16)
- [engine.rs:1-60](file://crates/core/src/engine.rs#L1-L60)
- [main.rs:1-138](file://crates/app/src/main.rs#L1-L138)

### Разбор Spec: репрезентативная сигнатура
Спецификации хоткеев приходят из файла конфигурации строками. Парсер превращает их в проверенный `Spec`, иначе — в `SpecError`.

Репрезентативная сигнатура разбора:

- `fn parse(spec: &str) -> Result<Spec, SpecError>`

Ожидаемые входы и выходы:

- Вход `"Ctrl+Shift+a"` → `Ok(Spec)` с токенами для `Ctrl`, `Shift` и строчной латинской буквы.
- Вход `"Alt+F1"` → `Ok(Spec)`, связывающий `Alt` с функциональной клавишей `F1`.
- Вход `"Ctrl++"` → `Err(SpecError)`, потому что второй плюс не является распознанным токеном.
- Вход `"LeftCtrol+A"` → `Err(SpecError)`, потому что написание модификатора не совпадает ни с одним известным идентификатором клавиши.

`SpecError` получает derive `Debug`, `Display` и стандартный трейт `Error`, поэтому вызывающий код может писать его в обычные каналы ошибок. Сам `Spec` хранит проверенные токены; сериализация, если она понадобится ниже по потоку, идёт через собственный механизм на serde.

**Источники раздела**
- [hotkey.rs:1-50](file://crates/core/src/hotkey.rs#L1-L50)
- [lib.rs:18-18](file://crates/core/src/lib.rs#L18-L18)

### Config: контейнер настроек
`Config` — пользовательский контейнер данных с derive и для сериализации, и для десериализации. Ему принадлежат пути, настройки логирования и прочее поведение, которое задаёт пользователь. Приложение создаёт или обновляет его через приватные хелперы модуля `config`, доступные внутри `switch_core`, но сам тип публично реэкспортируется, чтобы вызывающий код мог брать его напрямую.

Из-за derive `Serialize` и `Deserialize` файлы конфигурации и программные правки имеют одну и ту же форму. Изменение его полей считается ломающим изменением для любого потребителя, который читает или пишет этот формат.

**Источники раздела**
- [lib.rs:15-15](file://crates/core/src/lib.rs#L15-L15)
- [config.rs:1-30](file://crates/core/src/config.rs#L1-L30)

### Бэкенд ввода и события: где живёт поведение
`InputBackend` объявляет две операции: слушать события клавиш через `EventHandler` и внедрять синтезированные нажатия срезом `PhysicalKey` плюс булев флаг down. Обе возвращают `BackendError`, поэтому ошибки, рождённые вне крейта, остаются выразимыми без утечки внутренних деталей платформы.

`KeyEvent` — неизменяемая единица данных, которая течёт между операционной системой и `EventHandler`. `Control` — встречный ответ: внедрять, подавить, завершить либо иначе поправить конвейер. Конкретная реализация живёт в крейте Windows: `WindowsBackend` перенаправляет `listen` платформенному хуку, а `inject` прогоняет через подсистему ввода Windows.

```mermaid
classDiagram
    class InputBackend {
        +listen(on_event) Result~void, BackendError~
        +inject(keys, down) Result~void, BackendError~
    }

    class EventHandler {
        +closure: Fn(KeyEvent) -> Control
    }

    class KeyEvent {
        +timestamp
        +key_id
        +physical_key
        +modifiers
    }

    class Control {
        +continue_()
        +suppress()
        +stop()
    }

    class BackendError {
        +Debug
        +Display
        +Error
    }

    class WindowsBackend {
        +listen(on_event) Result~void, BackendError~
        +inject(keys, down) Result~void, BackendError~
    }

    InputBackend <|.. WindowsBackend : "реализует"
    EventHandler --> KeyEvent : "получает"
    EventHandler --> Control : "возвращает"
```

**Источники диаграммы**
- [input.rs:1-50](file://crates/core/src/input.rs#L1-L50)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

**Источники раздела**
- [input.rs:1-50](file://crates/core/src/input.rs#L1-L50)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Анализ зависимостей
Потребители импортируют только реэкспортированные элементы. Диаграмма показывает, от какого публичного типа зависит каждая точка входа, и отсекает всё, что живёт в `action`, `clipboard`, `journal` и `recode`: эти модули остаются приватными, несмотря на отметку видимости в манифесте крейта.

```mermaid
graph LR
    CORE["switch_core<br/>публичные реэкспорты"]

    APP["app/main.rs"]
    WIN["win/lib.rs"]
    STUB["stub/main.rs"]

    APP -->|"импортирует"| Config
    APP -->|"импортирует"| Engine
    APP -->|"импортирует"| Spec
    APP -->|"импортирует"| KeyEvent
    APP -->|"импортирует"| Control
    APP -->|"импортирует"| BackendError

    WIN -->|"реализует"| InputBackend
    WIN -->|"импортирует"| PhysicalKey
    WIN -->|"импортирует"| BackendError
    WIN -->|"импортирует"| EventHandler

    STUB -->|"использует приватно"| Journal
```

**Источники диаграммы**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [main.rs:1-138](file://crates/app/src/main.rs#L1-L138)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [main.rs:1-40](file://crates/stub/src/main.rs#L1-L40)

Потребители зависят и от приватных модулей, но косвенно: эти зависимости идут через публичные контракты движка и ввода, а не через прямые импорты.

## Замечания по совместимости
- У `switch-core` нет отдельной опубликованной версии помимо значения workspace в его Cargo-метаданных. Дата публикации на crates.io не фиксирует эту поверхность, однако существующие внутренние потребители уже относятся к реэкспортам как к границе совместимости.
- Изменение любого поля `Config`, добавление или удаление вариантов у `Control` или `Outcome`, переименование `SpecError`, правка сигнатуры `InputBackend::listen` или `InputBackend::inject` ломают `app/main.rs`, `win/lib.rs` или `stub/main.rs`.
- `KeyEvent` получает derive `Copy`, `Clone`, `Debug`, `PartialEq`, `Eq` и `Hash`; добавление нового не-`Copy` поля меняет ограничения по трейтам, которые нужны вызывающему коду, хранящему или сравнивающему события.
- Из-за derive `Debug`, `Display` и `Error` у `SpecError` добавление полей в него затрагивает вывод ошибок и форматирование отладки, которыми пользуются потребители.
- Приватные модули намеренно недоступны по имени в крейтах-потребителях. Полагаться на них было бы неверно независимо от наличия `pub mod` в `lib.rs`; правильное направление зависимости — через `Engine`, `Config` и `InputBackend`.

[Источники не нужны: этот раздел обобщает политику стабильности, а не разбирает конкретные строки]

## Заключение
Публичная поверхность `switch-core` — это ровно девятнадцать реэкспортируемых символов, разложенных по четырём смысловым областям: конфигурация, движок правил, спецификация хоткеев и абстрагированный от ОС ввод. Всё, что нужно остальному workspace, — построить движок, написать `EventHandler`, описать `Spec`, загрузить `Config` или реализовать `InputBackend`, — достижимо оттуда. Приватные модули существуют для реализации поведения, а не для публичного контракта. Считайте задокументированные выше сигнатуры устойчивыми для внутренних потребителей, пока крейт не получит собственный релизный контур; любое их изменение — ломающее.

[Источники не нужны: этот раздел подводит итог без разбора конкретных файлов]

# Обзор проекта

<cite>
**Файлы, на которые ссылается этот документ**
- [Cargo.toml](file://Cargo.toml)
- [switch.bat](file://switch.bat)
- [crates/core/Cargo.toml](file://crates/core/Cargo.toml)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/app/Cargo.toml](file://crates/app/Cargo.toml)
- [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml)
- [crates/core/src/lib.rs](file://crates/core/src/lib.rs)
- [crates/core/src/engine.rs](file://crates/core/src/engine.rs)
- [crates/core/src/config.rs](file://crates/core/src/config.rs)
- [crates/core/src/hotkey.rs](file://crates/core/src/hotkey.rs)
- [crates/core/src/input.rs](file://crates/core/src/input.rs)
- [crates/core/src/action.rs](file://crates/core/src/action.rs)
- [crates/core/src/journal.rs](file://crates/core/src/journal.rs)
- [crates/core/src/recode.rs](file://crates/core/src/recode.rs)
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/win/src/hook.rs](file://crates/win/src/hook.rs)
- [crates/win/src/vk.rs](file://crates/win/src/vk.rs)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
- [crates/stub/src/main.rs](file://crates/stub/src/main.rs)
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

QEX Switch — утилита для Windows, которая перехватывает глобальный ввод с клавиатуры и переназначает набранный текст по физическому коду клавиши, а не по текущей языковой раскладке. Она вдохновлена Punto Switcher, но идёт другим путём: вместо определения или предположения об активной раскладке программа сопоставляет символы по физическому положению нажатой клавиши и меняет русские и английские символы местами в обе стороны. Поведение задаётся конфигурацией, а не зашитыми допущениями о раскладках.

Целевая аудитория — опытные пользователи Windows, которые печатают и на русской, и на английской раскладке; разработчики, которым нужен такой же перехват и переназначение текста в собственных приложениях; интеграторы, которым нужно поведение переключения, не зависящее от раскладки и управляемое из JSON-конфигурации и произвольных действий. По сравнению с готовыми решениями в QEX Switch правила задаются конфигурацией, совпадение правила проверяется явно через `Spec`, хоткеи выражаются физическими комбинациями, а произвольный процесс запускается так, что контекст приходит через переменные окружения, а не через разбор аргументов.

Если смотреть на самый верхний уровень, нажатие клавиши становится событием платформы, затем `KeyEvent`, затем проверкой правил через `Engine`, затем одной или несколькими записями `Fire`, которые порождают результат: перекодировку текста, запуск действия, запись в журнал, обновление состояния трея или скрытую инъекцию ввода. Платформо-зависимая логика вынесена в `crates/win`, а логика решений живёт в `crates/core` без прямых зависимостей от ОС.

Здесь дана концептуальная модель — до разбора по модулям. Читателю без глубокой технической подготовки удобно воспринимать `Engine` как мозг, `Rule`/`RuleKind` — как именованные поведения, `Spec` — как синтаксис комбинаций для людей, `KeyEvent` — как одно сырое нажатие, а `InputBackend` — как границу с операционной системой.

[Источники не нужны: раздел описывает назначение и ментальную модель без разбора конкретных файлов реализации]

## Структура проекта

Workspace состоит из четырёх крейтов:

| Крейт | Роль | Область платформ | Заметная публичная поверхность |
|---|---|---:|---|
| `switch-core` | Независимый от платформы движок, конфигурация, спецификация клавиш, совпадение хоткеев, перекодировка текста, журнал и описание действий | нет | `Config`, `Engine`, `Rule`, `RuleKind`, `Fire`, `KeyId`, `PhysicalKey`, `Spec`, `InputBackend`, `KeyEvent`, `Control` |
| `switch-win` | Низкоуровневый хук ввода Windows, отображение virtual-key, доступ к буферу обмена, помощники фокуса и окон, мьютекс экземпляра, IPC и инъекция ввода | Windows | `WindowsBackend`, `KeyboardHook`, `stop_listen` и внутренние модули |
| `switch-app` | Исполняемый файл приложения: читает конфигурацию, запускает бэкенд, ставит обработчик, показывает меню трея, обрабатывает сигналы CLI и передаёт результаты | преимущественно Windows | парсер CLI, режим записи, переключатель трея, перезапуск при изменении конфигурации |
| `switch-stub` | Маленькая демонстрационная программа, действие по умолчанию | кросс-платформенная, всплывающее окно на Windows | читает переменные окружения `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS` и `QEX_AT_MS` |

```mermaid
graph TB
    subgraph "Корень workspace"
        Workspace["Cargo workspace"]
        Bat["запускатель switch.bat"]
    end

    subgraph "Слой без зависимости от платформы"
        Core["switch-core<br/>конфиг + движок + хоткеи + перекодировка + журнал"]
    end

    subgraph "Слой Windows"
        Win["switch-win<br/>хук + vk + буфер обмена + инъекция + ipc + экземпляр"]
    end

    subgraph "Исполняемые файлы"
        App["switch-app<br/>switch.exe"]
        Stub["switch-stub<br/>stub.exe"]
    end

    Workspace --> Core
    Workspace --> Win
    Workspace --> App
    Workspace --> Stub

    Win --> Core
    App --> Core
    App --> Win
    App --> Stub

    Bat --> App
    Core --> Stub
```

**Источники схемы**
- [Cargo.toml:1-8](file://Cargo.toml#L1-L8)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)
- [switch.bat:1-118](file://switch.bat#L1-L118)

`crates/core` сознательно обходится без зависимостей от Windows. Его пакет зависит только на `serde`, `serde_json`, `thiserror` и `chrono`. Напротив, `crates/win` напрямую зависит от `switch-core` и крейта `windows`, `crates/app` подтягивает `switch-win` в конфигурации под цель Windows, а `crates/stub` подтягивает `windows` только при сборке под Windows. Главный контракт дизайна — `InputBackend`: всё ниже этого слоя может различаться по платформам, а всё выше обращается в ядро через `Engine` и `Config`.

**Источники раздела**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)

## Основные компоненты

### Назначение и цели

Утилита нужна, чтобы русский и английский текст оставался корректным, когда печать идёт физически, а не логически. Её цели:

- переназначение, не зависящее от раскладки, на основе физических кодов Virtual-Key вместо догадок об активной раскладке;
- хоткеи на правилах: поведение выбирается строкой `Spec`, например «модификаторы плюс клавиши»;
- действия через окружение: дочерний процесс получает `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS` и `QEX_AT_MS` и не обязан разбирать аргументы приложения;
- небольшая исполняемая поверхность: прослушивание, запись, самотестирование, отправка сигнала и диагностика конфигурации;
- бэкенд только под Windows, чтобы `switch-core` оставался тестируемым без системных хуков.

### Модель терминов

| Термин | Значение | Где определён или применён |
|---|---|---|
| `KeyEvent` | Сырое нажатие: физическая клавиша, направление, флаг инъекции и монотонная метка времени | `core::input` |
| `InputBackend` | Трейт, скрывающий слушание и инъекцию конкретной ОС | `core::input` |
| Ядро в стиле `Engine` | Хранит объекты `Rule` и проверяет входящие события против них | `core::engine` |
| `Rule` | Именованная комбинация плюс тайминг, флаг consume и число нажатий | `core::engine` |
| `RuleKind` | `Hotkey` или `DoubleHotkey` | `core::engine` |
| `Spec` | Строка комбинации для людей, разбирается в токены `PhysicalKey` | `core::hotkey` |
| `PhysicalKey` | Независящий от платформы идентификатор клавиши плюс необязательная сторона | `core::hotkey` |
| `Fire` | Запись о совпавшем правиле: отображаемая спецификация, нажатые клавиши и метка времени | `core::engine` |
| `Action` | Настроенная внешняя программа, аргументы и карта переменных окружения | `core::config` |
| `Journal` | Журнал с дозаписью и отметками времени, используется приложением и заглушкой | `core::journal` |
| `recode` | Двусторонняя таблица замены символов по позициям Virtual-Key | `core::recode` |

Точка входа для межкрейтовых имён — `core::lib.rs`: он реэкспортирует важные типы, которые используют бэкенд Windows и слой приложения. Там же зафиксирован замысел: конфигурация задаёт поведение, `hotkey` описывает синтаксис комбинаций, `input` скрывает системные вызовы, `engine` сопоставляет события правилам, `action` запускает программы, `recode` меняет набранный текст, `config` читает настройки.

**Источники раздела**
- [crates/core/src/lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [crates/core/src/engine.rs:1-90](file://crates/core/src/engine.rs#L1-L90)
- [crates/core/src/config.rs:1-120](file://crates/core/src/config.rs#L1-L120)
- [crates/core/src/hotkey.rs:1-70](file://crates/core/src/hotkey.rs#L1-L70)
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

## Обзор архитектуры

Во время исполнения виден явный путь от события к результату. Нажатие приходит через низкоуровневый хук клавиатуры Windows в `KeyboardHook`. Тот выдаёт `KeyEvent`, который передаётся в обработчик `EventHandler`, предоставленный приложением. Внутри обработчика `Engine` проверяет каждое правило по текущей удерживаемой последовательности клавиш. Когда правило завершается, приложение решает: перекодировать выделение в буфере обмена или последнее слово, записать событие в журнал, обновить состояние трея, запустить действие или выполнить синтетический ввод.

```mermaid
sequenceDiagram
    participant User as "Клавиатура пользователя"
    participant Hook as "WH_KEYBOARD_LL / KeyboardHook"
    participant Backend as "WindowsBackend"
    participant Engine as "Engine"
    participant Outcome as "Действие / журнал / буфер обмена / трей"

    User->>Hook: Physical key down/up
    Hook->>Backend: decode VK → KeyEvent
    Backend->>Engine: on_key(KeyEvent)
    Engine-->>Backend: Outcome with fires and consume
    Backend-->>Outcome: Control::Pass, Consume, or Stop

    Outcome->>Outcome: Spawn configured process with QEX_* environment
    Outcome->>Outcome: Recode selection or last word
    Outcome->>Outcome: Append timestamped Journal line
    Outcome->>Outcome: Update tray toggle state
```

**Источники схемы**
- [crates/win/src/hook.rs:85-121](file://crates/win/src/hook.rs#L85-L121)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/core/src/input.rs:20-59](file://crates/core/src/input.rs#L20-L59)
- [crates/core/src/engine.rs:70-200](file://crates/core/src/engine.rs#L70-L200)
- [crates/core/src/action.rs:70-99](file://crates/core/src/action.rs#L70-L99)
- [crates/core/src/journal.rs:1-54](file://crates/core/src/journal.rs#L1-L54)

Слой конфигурации стоит между командной строкой и поведением во время работы. Приложение находит `config.json`, при необходимости создаёт значения по умолчанию, читает `hotkey`, `double_hotkey`, окно двойного нажатия, флаги consume, обработку инъекций, путь журнала, основное действие и необязательное двойное действие. Относительные пути к программам разрешаются относительно папки конфигурации и папки исполняемого файла, прежде чем попасть в исполнитель действий.

**Источники раздела**
- [crates/app/src/main.rs:1-138](file://crates/app/src/main.rs#L1-L138)
- [crates/core/src/config.rs:1-180](file://crates/core/src/config.rs#L1-L180)

## Подробный анализ компонентов

### Ядро: конфигурация, клавиши, движок и текст

`switch-core` — платформа-нейтральный фундамент. Он определяет, как записывается правило, как разбирается комбинация, как клавиши запоминаются между нажатиями, как повторяемые нажатия превращаются в совпадение двойного нажатия и как текст меняется местами без опоры на активный язык ввода.

#### Модель данных

```mermaid
classDiagram
    class Config {
        +string hotkey
        +string double_hotkey
        +u64 double_press_window_ms
        +bool consume_hotkey
        +bool ignore_injected
        +string log_file
        +Action action
        +Option~Action~ double_action
    }

    class Action {
        +string program
        +Vec~String~ args
        +BTreeMap~string,string~ env
    }

    class Spec {
        +accepts(key) bool
        +completes(keys, key) bool
        +display() string
        +same_keys(a, b) bool
    }

    class PhysicalKey {
        +KeyId id
        +Side side
        +display() string
    }

    class Rule {
        +RuleKind kind
        +Spec spec
        +u8 press_count
        +u64 window_ms
        +bool consume
    }

    class RuleKind {
        Hotkey
        DoubleHotkey
        +as_str() string
    }

    class Fire {
        +RuleKind kind
        +string spec
        +Vec~PhysicalKey~ keys
        +u64 at_ms
    }

    class KeyEvent {
        +PhysicalKey key
        +bool down
        +bool injected
        +u64 at_ms
    }

    class InputBackend {
        <<trait>>
        +listen(on_event) Result
        +inject(keys, down) Result
    }

    class Engine {
        -Vec~Rule~ rules
        -bool enabled
        +new(rules, ignore_injected)
        +on_key(event) Outcome
        +set_enabled(on)
        +rules() &Rule[]
        +is_enabled() bool
    }

    Config --> Action : "содержит"
    Config --> RuleKind : "выбирает"
    Rule --> RuleKind : "имеет"
    Rule --> Spec : "совпадает"
    Spec --> PhysicalKey : "строит"
    Engine --> Rule : "хранит"
    Engine --> KeyEvent : "потребляет"
    Engine --> Fire : "порождает"
```

**Источники схемы**
- [crates/core/src/config.rs:1-120](file://crates/core/src/config.rs#L1-L120)
- [crates/core/src/engine.rs:1-120](file://crates/core/src/engine.rs#L1-L120)
- [crates/core/src/hotkey.rs:1-100](file://crates/core/src/hotkey.rs#L1-L100)
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

#### Поток событий через движок

```mermaid
flowchart TD
    Start(["Engine::on_key"]) --> InjectedCheck{"ignore_injected и event.injected?"}
    InjectedCheck -->|Yes| ReturnEmpty["Вернуть пустой Outcome"]
    InjectedCheck -->|No| StaleCheck{"Промежуток больше STALE_GAP_MS?"}
    StaleCheck -->|Yes| ResetState["Сбросить состояние взведённых и удерживаемых клавиш"]
    StaleCheck -->|No| EnabledCheck{"enabled?"}
    EnabledCheck -->|No| CleanAndReturn["Сбросить и вернуть пустой Outcome"]
    EnabledCheck -->|Yes| DownCheck{"event.down?"}
    DownCheck -->|No| HandleUp["Снять удерживаемую клавишу и вернуть consume, если она скрыта"]
    DownCheck -->|Yes| AutoRepeat{"Та же клавиша уже удерживается?"}
    AutoRepeat -->|Yes| ReturnConsume["Вернуть прежнее значение consume"]
    AutoRepeat -->|No| PushHeld["Добавить удерживаемую клавишу"]
    PushHeld --> InvalidateRules["Аннулировать двойные правила, не принимающие постороннюю клавишу"]
    InvalidateRules --> MatchRules["Проверить завершённые и взведённые правила"]
    MatchRules --> Complete{"Правило завершается сейчас?"}
    Complete -->|No| ArmDouble["Взвести двойное состояние на следующее окно"]
    ArmDouble --> End(["Вернуть частичный Outcome"])
    Complete -->|Yes| DecideConsumed{"rule.consume?"}
    DecideConsumed --> SetHidden["Пометить удерживаемую клавишу скрытой"]
    SetHidden --> AddFire["Добавить запись Fire"]
    AddFire --> End
```

**Источники схемы**
- [crates/core/src/engine.rs:70-210](file://crates/core/src/engine.rs#L70-L210)
- [crates/core/src/hotkey.rs:80-160](file://crates/core/src/hotkey.rs#L80-L160)

#### Переназначение текста по физическому коду

Переназначение текста не предполагает, какая раскладка активна. Строки вида `0x41..=0x5A` трактуются как физические позиции букв, и для них ищутся пары «без Shift» и «с Shift» для английского и русского вариантов. Неоднозначные пары пунктуации исключены из автоматической замены и сообщаются через `skipped`. Публичный API даёт обход строк, отображение с сохранением регистра, замену и явно задокументированный список пропусков.

Поведение проще всего понять по тестам в реализации: латинские буквы, набранные на русских позициях, меняются на кириллицу, кириллица — обратно; в тексте со смешанным регистром регистр сохраняется; пунктуация с однозначными буквенными отображениями меняется правильно; цифры и пробелы остаются как есть, если не попадают в разрешённые буквенные позиции; неоднозначные символы не трогаются.

**Источники раздела**
- [crates/core/src/recode.rs:1-243](file://crates/core/src/recode.rs#L1-L243)

### Бэкенд Windows

Крейт для Windows представляет `WindowsBackend` как реализацию `InputBackend`. Внутри используется `KeyboardHook` для слушания `WH_KEYBOARD_LL` и `inject::send_keys` для проверки синтетического ввода.

Хук регистрирует низкоуровневый хук клавиатуры, запоминает ID потока с циклом сообщений, крутит `GetMessageW`, переводит сообщения и передаёт расшифрованные события в статический обработчик. Когда обработчик возвращает `Control::Consume`, хук отдаёт `LRESULT(1)` и событие исчезает для остальных обработчиков. Когда он возвращает `Control::Stop`, хук постит `WM_QUIT` и выходит из своего цикла сообщений.

Декодирование virtual-key различает левые и правые модификаторы, отображает буквенный и цифровой диапазоны в `KeyId::Char` и `KeyId::Digit`, обрабатывает функциональные клавиши и клавиши цифрового блока, разрешает именованные клавиши вроде Enter, Space, Escape, Backspace, Delete, клавиш навигации, пунктуации, Caps Lock, Print Screen и Menu. Кодирование разворачивает отображение обратно и помечает расширенные клавиши, нужные для корректной работы `SendInput`, — правые модификаторы и клавиши блока навигации.

```mermaid
sequenceDiagram
    participant System as "Цикл сообщений Windows"
    participant Hook as "hook_proc"
    participant Decode as "vk::decode"
    participant Dispatch as "dispatch"
    participant Handler as "EventHandler приложения"
    participant Backend as "WindowsBackend"

    System->>Hook: WH_KEYBOARD_LL callback
    Hook->>Decode: Convert vkCode and flags
    Decode-->>Hook: Option<PhysicalKey>
    alt key recognized
        Hook->>Dispatch: KeyEvent
        Dispatch->>Handler: on_event(KeyEvent)
        Handler-->>Dispatch: Control
        alt Control::Consume
            Hook->>System: LRESULT(1)
        else Control::Stop
            Hook->>System: PostQuitMessage
        else Control::Pass
            Hook->>System: CallNextHookEx
        end
    else key unrecognized
        Hook->>System: CallNextHookEx
    end
```

**Источники схемы**
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

**Источники раздела**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

### Исполняемый файл приложения

Исполняемый файл объединяет конфигурацию, журнал, запись хоткеев, управление из трея, самотестирование, отправку сигналов и жизненный цикл слушателя. При неверных аргументах печатает usage, поддерживает `--print-config`, `--print-log`, `--init`, `--signal reload|takeover`, режим spy, режимы записи, команды самотестирования и обычное прослушивание.

Важные эксплуатационные особенности:

- атрибут GUI-подсистемы отключает консоль при прямом запуске;
- стандартные потоки подготавливаются до первого вывода, поэтому скрипты надёжно получают пути к конфигурации и журналу;
- тихие сигналы позволяют перезапустить другой экземпляр со свежей конфигурацией, не вмешиваясь в интерфейс вручную;
- перезагрузка конфигурации выполняется через глобальный атомарный флаг и выход процесса, чтобы родитель поднял новую копию;
- ошибки журнала звучат громко через stderr: молчаливое логирование скрыло бы проблемы запуска;
- конфигурация по умолчанию создаёт действия-заглушки, по умолчанию подавляет хоткеи, по умолчанию игнорирует инъекции и хранит файл рядом с исполняемым файлом, а не в профиле пользователя.

**Источники раздела**
- [crates/app/src/main.rs:1-218](file://crates/app/src/main.rs#L1-L218)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [switch.bat:1-118](file://switch.bat#L1-L118)

### Действие-заглушка

Заглушка демонстрирует работу через переменные окружения. Она принимает `--log`, `--popup`, `--note` и `--help`, по запросу пишет строку с отметкой времени в выбранный файл, всегда печатает ту же структурированную строку в stdout, а на Windows может показать поверх остальных окон окно сообщения. Разбирать аргументы конкретного приложения ей не нужно: вызывающая сторона передаёт `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS` и `QEX_AT_MS`.

Благодаря этому заглушка полезна для проверки, что хоткеи доходят до реального процесса, какое правило сработало, в каком порядке шли клавиши и как соотносятся отметки времени событий.

**Источники раздела**
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)
- [crates/core/src/action.rs:70-99](file://crates/core/src/action.rs#L70-L99)

## Анализ зависимостей

Зависимости образуют двуслойное дерево. `switch-core` зависит только от сериализации, отображения ошибок и работы со временем. `switch-win` зависит от `switch-core` и фасада Windows SDK. `switch-app` зависит от обоих, подтягивая `switch-win` в конфигурации под Windows. `switch-stub` зависит от `switch-core` всегда и от привязок Windows — условно.

```mermaid
graph TB
    Core["switch-core<br/>без зависимостей от ОС"] --> Serde["serde + serde_json"]
    Core --> ThisError["thiserror"]
    Core --> Chrono["chrono"]

    Win["switch-win"] --> Core
    Win --> WindowsSdk["крейт windows"]
    Win --> ThisError

    App["switch-app"] --> Core
    App --> ThisError
    App --> Serde
    App --> Chrono
    App --> Win
    App --> Tray["tray-icon"]

    Stub["switch-stub"] --> Core
    Stub --> WindowsSdk
```

**Источники схемы**
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)

Циклической зависимости между `switch-core` и `switch-win` нет: крейт для Windows импортирует типы ядра, а ядро ничего не знает о типах Windows, кроме общих трейтов вроде `InputBackend` и `KeyEvent`. Главное место связности, за которым нужно следить, — расширение `KeyEvent`, `PhysicalKey` и `InputBackend`: новое поле меняет контракт, который используют все платформенные слои.

Корень workspace централизует версии и флаги возможностей Windows. Среди них намеренно включены ввод с клавиатуры и мыши, обмен сообщениями, потоки, обмен через буфер обмена, выделение памяти, COM, структурированное хранилище, GDI, подключение к консоли и файловые функции. Это необходимо, потому что бэкенд использует `WH_KEYBOARD_LL`, операции со снимком буфера обмена, `CreateMutexW`, `CreateFileW` для перенаправления консоли и доступ к буферу через OLE.

**Источники раздела**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)

## Вопросы производительности

На отзывчивость влияет несколько конструктивных решений:

- Проверка совпадения с правилами идёт вне критической статической блокировки. Хук блокирует слот обработчика, копирует замыкание, сразу снимает блокировку и только затем вызывает `EventHandler` приложения. Так затратная по CPU проверка правил не попадает в колбэк с минимальной задержкой.
- `Engine` сбрасывает взведённое состояние двойного нажатия после `STALE_GAP_MS` без ввода, поэтому не остаётся устаревших состояний от экрана UAC или переключения окна.
- Когда выставлен `ignore_injected`, уже синтезированные события по умолчанию игнорируются, что снижает рекурсивные срабатывания от собственного `SendInput` приложения.
- Таблица перекодировки строится один раз через `OnceLock`, поэтому повторяющиеся замены не пересобирают хеш-таблицу.
- Журнал открывает файлы на дозапись и сбрасывает буфер после каждой строки. При активном логировании это безопасно, но синхронно; большие логи заметно разрастаются.
- Разбор хоткеев выполняется при загрузке конфигурации, а не на каждое нажатие, поэтому на событие остаются только булевы проверки и сравнения коротких векторов.

Оптимизации сначала должны сохранить гарантии корректности: не убирать сброс по устаревшему промежутку без учёта поведения UAC и переключения сессий, и не кэшировать разобранные правила между перезагрузками, если конфигурация может измениться извне.

[Источники не нужны: раздел обсуждает общую производительность без цитирования конкретных строк]

## Руководство по устранению неполадок

Частые ситуации и то, как проект объясняет их сам:

| Симптом | Вероятная причина | Что видно в проекте |
|---|---|---|
| Хоткей не записывается, пока не остановишь вручную | Режим записи ждёт новых событий; сам он не проснётся, если железом ничего не нажато | `WindowsBackend::stop_listen` постит `WM_QUIT` в поток хука из потока записи |
| Одна клавиша срабатывает дважды, потому что слушателей два | Прежний `switch.exe` убит запускатором, но несколько стартованных экземпляров короткое время могут перекрываться | `switch.bat` вызывает `taskkill` перед запуском режима слушания |
| Журнала нет, хотя старт прошёл успешно | Файл не создался на старте либо путь логирования не открылся | `Journal::open` хранит `Option<File>`, а `file_failed()` сообщает об отсутствии |
| Пунктуация не меняется | Некоторые пары знаков одинаковы в обе стороны и явно пропущены | `recode::skipped()` документирует неоднозначные пары |
| Синтетический ввод снова и снова вызывает правила | Созданные события идут мимо обычного потока ввода, если инъекции не игнорируются | `Engine::on_key` проверяет `injected` и `ignore_injected` |
| Перезагрузка будто применяется только после рестарта | Конфигурацию применяет свежий процесс, потому что состояние задаётся в пяти местах | Глобальная атомарная `RESTART` даёт выход, а родитель перезапускает |
| Двойное нажатие никогда не срабатывает | Посторонняя клавиша аннулировала взведённое состояние либо второе нажатие вышло за `window_ms` | Движок аннулирует взведённые правила от посторонних клавиш и сравнивает отметки прибытия |
| Действие не запускается | Путь к программе не разрешился или создание процесса не удалось | `resolve` ищет в папках конфигурации и исполняемого файла, затем в PATH; `run` возвращает подробную ошибку |

Запускатель — практичный диагностический слой. Он печатает найденный исполняемый файл, спрашивает у работающего бинарника пути к конфигурации и журналу, открывает Notepad++ для редактирования, убивает предыдущий слушатель перед новым запуском и предлагает ручные варианты: режим spy, запись, самотестирование и выход.

**Источники раздела**
- [switch.bat:1-118](file://switch.bat#L1-L118)
- [crates/win/src/lib.rs:33-51](file://crates/win/src/lib.rs#L33-L51)
- [crates/core/src/journal.rs:17-54](file://crates/core/src/journal.rs#L17-L54)
- [crates/core/src/recode.rs:160-243](file://crates/core/src/recode.rs#L160-L243)
- [crates/core/src/engine.rs:90-140](file://crates/core/src/engine.rs#L90-L140)
- [crates/core/src/action.rs:20-60](file://crates/core/src/action.rs#L20-L60)

## Заключение

QEX Switch — небольшая слоистая утилита для Windows с сознательно чистой границей между поведением и платформой. Ядро даёт совпадение, независимое от раскладки, загрузку конфигурации, текстовое переназначение по физическим кодам клавиш, журнал и описание действий через окружение. Бэкенд Windows владеет `WH_KEYBOARD_LL`, преобразованием virtual-key, работой с буфером обмена, инъекцией, деталями экземпляра и IPC и настройкой консоли. Приложение связывает всё это командами CLI, переключением из трея, перезагрузкой конфигурации и самотестированием. Заглушка остаётся минимальным доказательством интеграции: действия получают осмысленный контекст, не разбирая сложные контракты аргументов.

Для новичка рабочая модель простая: нажатие становится `KeyEvent`, `Engine` решает, относится ли оно к `Rule`, а полученный `Fire` может вызвать перекодировку текста, запуск внешнего процесса, запись в журнал или скрытый ввод. Для продвинутого пользователя точки расширения — трейт `InputBackend`, спецификации правил, переменные окружения и схема конфигурации. Самое важное в поддержке — сохранить инвариант: `switch-core` остаётся без зависимостей от Windows, а `KeyEvent`, `PhysicalKey` и `InputBackend` расширяются осторожно.

[Источники не нужны: раздел подводит итоги без разбора конкретных строк реализации]

## Приложения

### Матрица возможностей

| Возможность | Статус | Где смотреть |
|---|---:|---|
| Глобальный перехват клавиатуры | Реализовано | хук `WH_KEYBOARD_LL` и `KeyboardHook::listen` |
| Совпадение одиночного хоткея | Реализовано | `RuleKind::Hotkey` и одиночный `press_count` |
| Совпадение двойного нажатия | Реализовано | `RuleKind::DoubleHotkey` с `window_ms` и взведённым состоянием |
| Перекодировка текста по таблицам VK | Реализовано | `recode` на буквенных, цифровых и OEM-строках |
| Список пропусков неоднозначной пунктуации | Реализовано | `skipped()` возвращает задокументированные пары |
| Журнал | Реализовано | `Journal` с дозаписью по времени и необязательным дублированием в консоль |
| Трей: переключатель, вытеснение, выход | Реализовано | `tray.rs`: левый клик приостанавливает перекодировку, меню правой кнопки с двумя пунктами хоткеев, тремя галочками (раскладка по Caps, раскладка при перекодировке, умная замена) и «Выход»; при выходе — `WM_QUIT` на поток трея |
| Мьютекс экземпляра | Реализовано | мьютекс `instance.rs` `Local\QEX.Switch.listener`; `acquire_listener()` ждёт владельца, затем снимает его (замеры: 51 мс вежливо, 2 015 мс силой) |
| IPC-сигналы | Реализовано | сигнальное окно `ipc.rs` только для сообщений `QEX.Switch.listener` и сигналы `RegisterWindowMessageW` `Reload`/`Takeover`/`Pause`/`Resume`, pid отправителя в `lParam`, `ipc::owner()` определяет текущего владельца |
| Запуск произвольного действия | Реализовано | `Action`, `ResolvedAction`, `describe` и `run` |
| Конфигурация через JSON | Реализовано | `Config`, `locate`, `load`, разрешение относительных путей |
| Поведение без зависимости от раскладки | Реализовано | таблицы Virtual-Key не смотрят на активную раскладку |
| Умная замена смешанного текста | Реализовано | `smart_replace` (по умолчанию включена) плюс галочка в трее; меняет только случай без выделения: `recode_smart` чинит латинские куски рядом с кириллицей, а `recode_selection` расширяет набор слово за словом (правые `RCtrl+RShift+Left`, до `MAX_EXPAND` = 10); хвостовые переводы строк и пробелы возвращаются при вставке как стояли. Своё выделение переписывается целиком |

### Схема пути события верхнего уровня

```mermaid
flowchart LR
    Press["Нажатие пользователя"] --> Hook["хук WH_KEYBOARD_LL"]
    Hook --> Decode["VK → PhysicalKey"]
    Decode --> KeyEvent["KeyEvent"]
    KeyEvent --> Engine["Engine"]
    Engine --> Match["Совпадение правил"]
    Match --> Fire["Fire"]
    Fire --> Recode["Перекодировка выделения / последнего слова"]
    Fire --> Action["Запуск процесса"]
    Fire --> Log["Запись в журнал"]
    Fire --> Tray["Состояние трея"]
    Engine --> Inject["Необязательная инъекция"]
```

[Источники не нужны: схема даёт общую ориентировку по потоку и не цитирует строки реализации]

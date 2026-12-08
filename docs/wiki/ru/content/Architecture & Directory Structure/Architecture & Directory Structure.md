# Архитектура и структура каталогов

<cite>
**Файлы, на которые ссылается этот документ**   
- [Cargo.toml](file://Cargo.toml)
- [crates/core/Cargo.toml](file://crates/core/Cargo.toml)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/app/Cargo.toml](file://crates/app/Cargo.toml)
- [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml)
- [switch.bat](file://switch.bat)
- [crates/core/src/lib.rs](file://crates/core/src/lib.rs)
- [crates/core/src/engine.rs](file://crates/core/src/engine.rs)
- [crates/core/src/input.rs](file://crates/core/src/input.rs)
- [crates/core/src/hotkey.rs](file://crates/core/src/hotkey.rs)
- [crates/core/src/action.rs](file://crates/core/src/action.rs)
- [crates/core/src/config.rs](file://crates/core/src/config.rs)
- [crates/core/src/recode.rs](file://crates/core/src/recode.rs)
- [crates/core/src/journal.rs](file://crates/core/src/journal.rs)
- [crates/core/src/clipboard.rs](file://crates/core/src/clipboard.rs)
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/win/src/hook.rs](file://crates/win/src/hook.rs)
- [crates/win/src/inject.rs](file://crates/win/src/inject.rs)
- [crates/win/src/vk.rs](file://crates/win/src/vk.rs)
- [crates/win/src/clipboard.rs](file://crates/win/src/clipboard.rs)
- [crates/win/src/instance.rs](file://crates/win/src/instance.rs)
- [crates/win/src/focus.rs](file://crates/win/src/focus.rs)
- [crates/win/src/window.rs](file://crates/win/src/window.rs)
- [crates/win/src/ipc.rs](file://crates/win/src/ipc.rs)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
- [crates/core/src/record.rs](file://crates/core/src/record.rs)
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
10. [Приложения](#приложения)

## Введение
В документе описаны архитектура и структура каталогов workspace QEX Switch — утилиты перекодировки раскладки клавиатуры. Она перехватывает комбинации клавиш и либо переписывает текст в буфере обмена, либо запускает внешний вспомогательный процесс. Workspace объявляет пять крейтов с разделением по платформам: `switch-core` хранит не зависящий от платформы движок; `switch-win` отвечает за интеграцию с железом на Windows; `switch-app` собирает пользовательский бинарник `switch.exe`; `switch-stub` даёт `stub.exe` — проверочную программу, которая читает переменные окружения `QEX_*`, установленные приложением при срабатывании действия; `switch-ui` собирает окно настройки на Tauri — `switch-ui.exe`. В `default-members` входят только первые четыре, поэтому обычный `cargo build` крейт Tauri не трогает.

Вся конструкция держится на одной абстракции — `InputBackend`: это единственная точка интеграции с железом, поэтому вызовы Win32 спрятаны за трейтом. Бэкенд для другой ОС сводится к реализации того же трейта — логику ядра трогать не нужно.

**Источники раздела**
- [crates/core/src/lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [main.rs:1-40](file://crates/app/src/main.rs#L1-L40)
- [crates/stub/src/main.rs:1-37](file://crates/stub/src/main.rs#L1-L37)

## Структура проекта
В корне репозитория объявлен Cargo workspace с пятью крейтами-участниками; четыре из них перечислены в `default-members` (окно на Tauri `switch-ui` собирается отдельно). Общие метаданные пакета (`version`, `edition`) и версии зависимостей живут в корневом манифесте; каждый крейт перечисляет только то, чем действительно пользуется.

```mermaid
graph TB
    subgraph "Корень workspace"
        Root["Cargo.toml"]
        Bat["switch.bat"]
    end

    subgraph "Независимое от платформы ядро"
        Core["switch-core<br/>engine / config / hotkey / recode / journal / action"]
    end

    subgraph "Бэкенд Windows"
        Win["switch-win<br/>hook / inject / vk / clipboard / focus / instance / ipc / window"]
    end

    subgraph "Пользовательское приложение"
        App["switch-app (switch.exe)<br/>CLI / рекордер / трей"]
        Ui["switch-ui (switch-ui.exe)<br/>окно настройки на Tauri"]
    end

    subgraph "Проверочная заглушка"
        Stub["switch-stub (stub.exe)<br/>читает переменные окружения QEX_*"]
    end

    Root --> Core
    Root --> Win
    Root --> App
    Root --> Stub

    Win --> Core
    App --> Core
    App --> Win
    App -->|"запускает"| Stub
    Ui --> Core
    Ui --> Win
    Stub --> Core
```

**Источники схемы**
- [Cargo.toml:5-44](file://Cargo.toml#L5-L44)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)

Что важно в такой компоновке:
- `switch-core` не зависит от `windows`, поэтому его легко тестировать и переносить.
- `switch-win` зависит и от `switch-core`, и от крейта `windows`.
- `switch-app` зависит от `switch-core` и условно — от `switch-win` через `[target.'cfg(windows)'.dependencies]`.
- `switch-stub` зависит от `switch-core` (метка времени журнала) и под `cfg(windows)` — от `windows` ради `MessageBoxW`.
- `switch-ui` зависит от `switch-core`, `serde` и `tauri`, а под `cfg(windows)` ещё и от `switch-win`; в `default-members` он не входит.

**Источники раздела**
- [Cargo.toml:5-44](file://Cargo.toml#L5-L44)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)

## Основные компоненты
`switch-core` открывает публичную поверхность движка через `lib.rs`, который реэкспортирует `Config`, `Engine`, `Fire`, `Outcome`, `Rule`, `RuleKind`, `Spec`, `PhysicalKey`, `Side`, `KeyId`, `SpecError` и типы бэкенда ввода (`InputBackend`, `BackendError`, `Control`, `EventHandler`, `KeyEvent`). У каждого модуля одна ответственность:

- `hotkey` — клавиши, модификаторы и разбор спецификаций комбинаций из конфига.
- `input` — абстракция платформы (`KeyEvent`, `Control`, `InputBackend`) плюс доступ к монотонным часам.
- `engine` — сопоставление правил с потоком событий клавиатуры, включая состояние двойного нажатия и сброс по длинному перерыву.
- `action` — поиск исполняемого файла и запуск с переменными окружения `QEX_*`.
- `config` — поиск, разбор, запись `config.json` и значения по умолчанию.
- `recode` — таблицы посимвольного соответствия, ключ — код физической клавиши.
- `journal` — журнал с метками времени, дописываемый в файл, плюс необязательное зеркало в консоль.
- `clipboard` — договорённость приложения и бэкенда о резервной копии, снимке, чтении и ожидании, плюс оркестрация `recode_selection`.

**Источники раздела**
- [crates/core/src/lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [crates/core/src/engine.rs:8-137](file://crates/core/src/engine.rs#L8-L137)
- [crates/core/src/action.rs:1-104](file://crates/core/src/action.rs#L1-L104)
- [crates/core/src/config.rs:171-315](file://crates/core/src/config.rs#L171-L315)
- [crates/core/src/recode.rs:26-90](file://crates/core/src/recode.rs#L26-L90)
- [crates/core/src/journal.rs:1-54](file://crates/core/src/journal.rs#L1-L54)
- [clipboard.rs:21-151](file://crates/core/src/clipboard.rs#L21-L151)

## Обзор архитектуры
Во время работы приложение поднимает поток с циклом сообщений Windows, который ставит низкоуровневый хук клавиатуры. Входящие нажатия превращаются в `KeyEvent` и подаются в движок, а тот отдаёт `Outcome{fires, consume, caps}`. Потреблённое событие не доходит до приложений; срабатывание запускает действие или перекодировку буфера обмена. Одинарная комбинация решается на отпускании всего набора, поэтому задним числом она ничего не прячет; `consume` — у двойного правила и тапа Caps.

```mermaid
graph TB
    subgraph "Ядро (switch-core)"
        Engine["Engine::on_key()"]
        Rules["rules + armed[] + held[]"]
        Outcome["Outcome{fires, consume, caps}"]
        Recode["recode()"]
        Action["action::resolve + run()"]
        Journal["Journal"]
        Clipboard["Протокол Clipboard"]
    end

    subgraph "ОС (switch-win)"
        Hook["поток хука WH_KEYBOARD_LL"]
        VK["vk::decode/encode"]
        Inject["SendInput"]
        ClipboardWin["COM-буфер обмена Win32"]
        Instance["Именной мьютекс (один экземпляр)"]
        IPC["PostMessageW reload/takeover/pause/resume"]
        Focus["Фильтр фокуса (стоп-лист консолей)"]
    end

    Hook --> VK
    VK --> Engine
    Hook --> Inject
    Hook --> Focus
    Engine --> Outcome
    Outcome --> Journal
    Outcome --> Action
    Outcome --> Clipboard
    Clipboard --> ClipboardWin
    App["switch.exe main"] --> Hook
    App --> Engine
    App --> Instance
    App --> IPC
```

**Источники схемы**
- [crates/win/src/hook.rs:73-162](file://crates/win/src/hook.rs#L73-L162)
- [crates/core/src/engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)
- [crates/core/src/action.rs:1-104](file://crates/core/src/action.rs#L1-L104)
- [crates/core/src/recode.rs:91-197](file://crates/core/src/recode.rs#L91-L197)
- [crates/core/src/journal.rs:1-54](file://crates/core/src/journal.rs#L1-L54)
- [crates/win/src/instance.rs:14-71](file://crates/win/src/instance.rs#L14-L71)
- [crates/win/src/ipc.rs:45-105](file://crates/win/src/ipc.rs#L45-L105)
- [crates/win/src/focus.rs:22-95](file://crates/win/src/focus.rs#L22-L95)

## Подробный разбор компонентов

### Абстракция InputBackend
`InputBackend` — единственная точка интеграции с железом во всей кодовой базе. Она задаёт два метода: `listen` (блокирует вызывающий поток и передаёт по одному событию клавиатуры в `on_event`, где `Control::Stop` разрывает подписку) и `inject` (необязательная самопроверка инъекцией, по умолчанию возвращает `Unsupported`). `KeyEvent` несёт `key`, `down`, `injected` и монотонную метку `at_ms`.

Зачем это нужно: все вызовы Win32 (`SetWindowsHookExW`, `GetAsyncKeyState`, `SendInput`, дескрипторы COM буфера обмена) спрятаны за трейтом, поэтому перенос на другую ОС требует только новой реализации — движок, правила, таблицы перекодировки и запуск действий остаются нетронутыми.

```mermaid
classDiagram
    class InputBackend {
        <<trait>>
        +listen(on_event) Result~<(), BackendError~
        +inject(keys, down) Result~<(), BackendError~
    }

    class KeyEvent {
        +PhysicalKey key
        +bool down
        +bool injected
        +u64 at_ms
    }

    class Control {
        Pass
        Consume
        Stop
    }

    class WindowsBackend {
        +KeyboardHook hook
        +listen()
        +inject()
    }

    class KeyboardHook {
        +listen()
    }

    class EventHandler {
        <<dyn FnMut(KeyEvent) -> Control>>
    }

    InputBackend <|.. WindowsBackend
    WindowsBackend --> KeyboardHook
    KeyboardHook --> EventHandler
    EventHandler --> KeyEvent
    KeyEvent --> PhysicalKey
```

**Источники схемы**
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [crates/win/src/lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [crates/win/src/hook.rs:44-63](file://crates/win/src/hook.rs#L44-L63)

**Источники раздела**
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [crates/win/src/lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)

### Сопоставление правил в Engine
`Engine` владеет `rules`, `armed`, `episode`, `held`, `ignore_injected`, `last_event_ms`, двумя независимыми выключателями `enabled` и `muted` и полями Caps — `caps_hold_ms` и `caps_press`. Каждый вызов `on_key` выполняет: отсев инъекций, сброс по длинному перерыву (порог 3 с), гейт enabled/muted, обработку отпускания, подавление автоповтора, чистку состояния armed, когда в серию вмешалась посторонняя клавиша, и оценку завершения правил. Одинарное правило срабатывает на отпускании всей комбинации и ничего не прячет; двойные хоткеи используют отметки времени `Armed` и `window_ms`, и только они — вместе с тапом Caps — ставят `consume` и помечают зажатую клавишу `hidden`, чтобы её отпускание тоже пропало.

```mermaid
flowchart TD
    Start(["on_key(ev)"]) --> CheckInjected{"ev.injected && ignore_injected?"}
    CheckInjected -->|Да| ReturnEmpty["return Outcome::default()"]
    CheckInjected -->|Нет| Stale{"ev.at_ms - last > STALE_GAP_MS?"}
    Stale -->|Да| Reset["reset()"]
    Stale -->|Нет| LastMs["last_event_ms = ev.at_ms"]
    Reset --> Enabled{"enabled?"}
    LastMs --> Enabled
    Enabled -->|Нет| ReturnEmpty2["reset(), return Outcome::default()"]
    Enabled -->|Да| IsRelease{"!ev.down?"}
    IsRelease -->|Да| ReleaseHandled["скрытые отпускания потребляющих клавиш?"]
    IsRelease -->|Нет| AutoRepeat{"клавиша уже зажата?"}
    AutoRepeat -->|Да| ReturnConsume["вернуть только outcome.consume"]
    AutoRepeat -->|Нет| PushHeld["held.push(key)"]
    PushHeld --> PruneArmed["чистка armed по другим клавишам"]
    PruneArmed --> EvaluateRules["оценка каждого rule.spec.completes"]
    EvaluateRules --> Decide{"press_count == 1 или валидное двойное?"}
    Decide -->|Да| MarkConsume{"rule.consume?"}
    Decide -->|Нет| NextRule["следующее правило"]
    MarkConsume --> SetHidden["held.hidden = true"]
    SetHidden --> Emit["out.fires.push(Fire)"]
    Emit --> NextRule
    NextRule --> Done(["return Outcome"])
    ReleaseHandled --> Done
```

**Источники схемы**
- [crates/core/src/engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)

**Источники раздела**
- [crates/core/src/engine.rs:165-482](file://crates/core/src/engine.rs#L165-L482)

### Разбор спецификации хоткея
`hotkey` задаёт `Side`, `NamedKey`, `KeyId`, `PhysicalKey`, а также `Spec` и `SpecError`. Имена клавиш нормализуются без учёта регистра, поддерживаются алиасы вроде `win/windows/super/meta/cmd`, `ctrl/control`, `alt/option`, `backspace/bs`, цифры дополнительного блока с префиксом `num`, `f1..f24` и именованные клавиши `space`, `enter`, `tab`, `escape`, знаки препинания. Весь словарь держат `KeyId::parse` и `parse_named`; отдельного списка имён в коде нет, а тест `every_displayed_name_parses_back` следит, что напечатанное имя снова разбирается.

**Источники раздела**
- [crates/core/src/hotkey.rs:6-150](file://crates/core/src/hotkey.rs#L6-L150)
- [crates/core/src/hotkey.rs:249-421](file://crates/core/src/hotkey.rs#L249-L421)

### Таблицы перекодировки для буфера обмена
`recode` сопоставляет коды виртуальных клавиш (`Virtual-Key`) парам символов латиницы и кириллицы в статических массивах: `LETTERS` (0x41..=0x5A), `DIGITS` (0x30..=0x39) и пунктуация `OEM`. Таблица поиска строится лениво один раз через `OnceLock` и поддерживает замену в обе стороны, кроме неоднозначных пар, которые отдаёт `skipped()`. Тесты закрепляют оба направления и описанные неоднозначности.

Кроме посимвольного `recode` модуль даёт `recode_smart` — умную замену для смешанного текста. Если в строке есть и кириллица, и латиница, направление выбирается один раз на весь вызов: чинятся только латинские куски (человек бил по русским клавишам с английской раскладкой), а уже правильные кириллические слова не трогаются. При одном алфавите в тексте результат совпадает с `recode`. Этот режим включает галочка трея `smart_replace`, и работает она только когда выделения нет: вместе с ней конвейер сам расширяет набор аккордом правых `RCtrl+RShift+←` — не больше `MAX_EXPAND = 10` тапов и только пока в набранном нет границы слова, а перевод строки — такая же граница, только хвост из переводов и пробелов возвращается при вставке как стоял. Выделение, которое человек сделал сам, переписывается целиком обычным `recode` и при включённой галочке: на «ффф aaa» это даёт «aaa ффф».

Известное ограничение: строки — это кортежи `(vk, en0, en1, ru0, ru1)`, а не структуры. Записи короткие, но смысл полей зависит от позиции и зафиксирован только в комментариях.

**Источники раздела**
- [crates/core/src/recode.rs:26-197](file://crates/core/src/recode.rs#L26-L197)

### Определение и запуск действия
`action::resolve` принимает абсолютный путь либо относительный, который сначала разрешается относительно каталога конфига, затем каталога исполняемого файла, и в конце — по `PATH`; если точного имени нет, добавляется `.exe`. `describe` сериализует контекст срабатывания в `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, `QEX_AT_MS`. `run` запускает дочерний процесс с этими переменными окружения, передаёт текущий каталог, дополнительные переменные из конфига и обнуляет stdio; в Windows добавляется `CREATE_NO_WINDOW`, поэтому окна потомка не видны.

**Источники раздела**
- [crates/core/src/action.rs:1-104](file://crates/core/src/action.rs#L1-L104)

### Загрузка конфигурации
`config` ищет `config.json` по порядку: явный путь → рядом с бинарником → `./config.json`; если файла нет, создаётся конфигурация по умолчанию. `LoadedConfig` хранит путь, родительский каталог, разобранную конфигурацию, флаг `created` и предупреждения. Значения по умолчанию фиксируют `hotkey = "ctrl+shift"`, `double_hotkey = "shift"`, `double_press_window_ms = 350`, `consume_hotkey = true`, `ignore_injected = true` и действие по умолчанию `stub.exe --log stub.log`.

**Источники раздела**
- [crates/core/src/config.rs:41-125](file://crates/core/src/config.rs#L41-L125)
- [crates/core/src/config.rs:155-297](file://crates/core/src/config.rs#L155-L297)

### Ведение журнала
`Journal` открывает настроенный путь журнала в режиме дополнения (создавая файл), ставит в начало строки `stamp()` в локальном формате `%Y-%m-%d %H:%M:%S%.3f` и два пробела, пишет под одним `Mutex<Sink>`, у которого поле `file` — это `Option<File>`, и при желании дублирует строки в stderr. После `log_max_bytes` (по умолчанию 1 МиБ) файл перекатывается в `<name>.1`, а всё, что было в этой копии, теряется — кольцо из одного перекатывания, а не архив; `log_max_bytes = 0` снимает потолок, пустой `log_file` значит «только консоль». Неоткрываемый журнал не фатален: журнал продолжает работать и сообщает `file_failed()`. Запись потому с метками времени, но ограниченная.

**Источники раздела**
- [crates/core/src/journal.rs:21-142](file://crates/core/src/journal.rs#L21-L142)

### Бэкенд Windows: поток хука и цикл сообщений
`hook.rs` реализует `InputBackend` через `WH_KEYBOARD_LL`. Свободная функция `hook_proc` превращает поля `KBDLLHOOKSTRUCT` в `KeyEvent` (флаг `LLKHF_INJECTED` попадает в `event.injected`), вызывает обработчик из статической `HANDLER` под `Mutex` и при пропуске возвращает `CallNextHookEx`. `pump_messages` регистрирует хук, сохраняет id потока-владельца в `HOOK_THREAD` и крутит цикл `GetMessageW`, который выходит по `WM_QUIT`; `quit()` отправляет `WM_QUIT` в другой поток.

Так как обработчик живёт в статической переменной, хук и цикл сообщений фактически одиночны на процесс, а межпоточная пробудка избегает взаимных блокировок, когда запись нужно прекратить досрочно.

**Источники раздела**
- [crates/win/src/hook.rs:73-162](file://crates/win/src/hook.rs#L73-L162)

### Бэкенд Windows: инъекция, виртуальные клавиши, фокус и владелец окна
- `inject.rs` вызывает `SendInput` через `vk::encode`, ждёт физического отпускания клавиш по `GetAsyncKeyState` перед синтетическим `Ctrl+C` и даёт `force_release`, чтобы снять залипшие модификаторы.
- `vk.rs` разбирает входящие виртуальные клавиши в `PhysicalKey` (в том числе определяет левую или правую сторону модификатора) и кодирует их обратно для инъекции, различая расширенные клавиши (правые модификаторы и блок навигации).
- `focus.rs` хранит стоп-списки классов консолей (`CASCADIA_HOSTING_WINDOW_CLASS`, `PseudoConsoleWindow`, `ConsoleWindowClass`) и терминальных процессов; `blocked_reason` не даёт перекодировать текст в терминалах, где `Ctrl+C` завершил бы процесс.
- `window.rs` создаёт служебное окно (message-only), зарегистрированное один раз на процесс: оно становится владельцем для операций с буфером обмена и убирает гонку с пустым снимком.
- `instance.rs` оставляет единственный слушатель через мьютекс экземпляра с именем `Local\QEX.Switch.listener`; если имя занято, новый запуск не отказывается от старта, а вытесняет работающую копию: `acquire_listener` в `main.rs` шлёт `ipc::Signal::Takeover`, до двух секунд ждёт освобождения мьютекса и лишь потом снимает старого владельца принудительно через `process::terminate`.

**Источники раздела**
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [crates/win/src/focus.rs:22-149](file://crates/win/src/focus.rs#L22-L149)
- [crates/win/src/window.rs:29-101](file://crates/win/src/window.rs#L29-L101)
- [crates/win/src/instance.rs:14-71](file://crates/win/src/instance.rs#L14-L71)

### Бэкенд Windows: полный снимок буфера обмена
`clipboard.rs` реализует договор о полном снимке, который нужен конвейеру: перечислить все форматы, отнести каждый к тексту/изображению/файлам/смешанному содержимому, прочитать текст, байт в байт скопировать всё, кроме неподдерживаемых дескрипторов объектов, и позже восстановить. Там же объяснено, почему часть форматов (`MSDEVLineSelect`, теги построчного копирования Visual Studio, `DataObject`, `Ole Private Data`) приходится пропускать — они чреваты порчей кучи, — и почему копии изображений и файлов сознательно сохраняются, хотя их данные могут потеряться.

**Источники раздела**
- [crates/win/src/clipboard.rs:46-198](file://crates/win/src/clipboard.rs#L46-L198)

### IPC: сигналы через PostMessageW — Reload, Takeover, Pause, Resume
`ipc.rs` реализует односторонние сигналы `Reload`, `Takeover`, `Pause` и `Resume` между разными копиями `switch.exe`. Сообщения различаются строками `RegisterWindowMessageW` — `QEX.Switch.reload`, `QEX.Switch.takeover`, `QEX.Switch.pause` и `QEX.Switch.resume`; получатель регистрирует класс `QEX.Switch.listener`, находит его через `FindWindowExW` и доставляет сигнал через `PostMessageW`, кладя PID отправителя в `lParam`. Рабочий поток получателя крутит цикл `GetMessageW`; `shutdown()` завершает его, отправляя `WM_QUIT` через `PostThreadMessageW`. Такой путь выбран сознательно вместо `ReadDirectoryChangesW`: он сглаживает сохранения редактора и отделяет намеренную перезагрузку от случайной правки.

**Источники раздела**
- [crates/win/src/ipc.rs:49-193](file://crates/win/src/ipc.rs#L49-L193)
- [crates/win/src/ipc.rs:333-377](file://crates/win/src/ipc.rs#L333-L377)

### Приложение пользователя: CLI, рекордер и трей
`main.rs` разбирает аргументы `--config`, `--send`, `--selftest`, `--set-hotkey`, `--set-double-hotkey`, `--spy`, `--spy-keys`, `--signal reload|takeover`, `--count`, `--gap-ms`, `--hold-ms`, `--linger-ms`, `--settle-ms`, `--init`, `--print-config`, `--print-log` и `--stdio-probe`. В Windows он подготавливает stdio для GUI-подсистем, открывает `Journal`, собирает `Options`, а затем входит в `run`. Статический атомарный флаг `RESTART` вызывает самоперезапуск после `--signal reload`, чтобы записанный конфиг вступил в силу. `crates/core/src/record.rs` — уже не крейт приложения — реализует интерактивный рекордер комбинаций: отдельный поток слушателя присылает `KeyEvent` по каналу `mpsc`, рекордер ждёт через `recv_timeout`, следит за `held`, чтобы гасить повторы, трактует Backspace как откат, а Escape как отмену, и по завершении вызывает `stop_listen()`, чтобы разблокировать слушателя.

Заметное ограничение: `main.rs` монолитен — разбор CLI, сборка опций и оркестрация конвейера лежат в одном большом файле вместо более дробных модулей.

**Источники раздела**
- [main.rs:147-285](file://crates/app/src/main.rs#L147-L285)
- [main.rs:1863-1910](file://crates/app/src/main.rs#L1863-L1910)
- [crates/core/src/record.rs:97-274](file://crates/core/src/record.rs#L97-L274)

### Проверочная заглушка
`stub.exe` разбирает `--log`, `--popup`, `--note` и `--help`, печатает единую строку с `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS` и текстом заметки (`QEX_AT_MS` приходит потомку, но не печатается), дописывает её в указанный файл журнала, а в Windows по желанию показывает `MessageBoxW`. Это самый маленький возможный потребитель договора о действиях: он доказывает, что сопоставление правил дошло до запуска процесса.

**Источники раздела**
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)

## Анализ зависимостей
Граф зависимостей крейтов — строгая ациклическая цепочка: `core` не зависит ни от чего платформенного, `win` зависит от `core`, `app` зависит от обоих, `stub` зависит от `core`, а `ui` — от `core` и на Windows от `win`; это единственный крейт, тянущий Tauri, и потому его нет в `default-members`.

```mermaid
graph LR
    Core["switch-core<br/>(без зависимостей от ОС)"] 
    Win["switch-win"] 
    App["switch-app (switch.exe)"] 
    Stub["switch-stub (stub.exe)"]
    Ui["switch-ui (switch-ui.exe)"] 
    WinCore["крейт windows"]

    App --> Core
    App --> Win
    Win --> Core
    Stub --> Core
    Ui --> Core
    Ui --> Win
    Win --> WinCore
```

**Источники схемы**
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)
- [Cargo.toml:5-44](file://Cargo.toml#L5-L44)
- [crates/ui/Cargo.toml:1-28](file://crates/ui/Cargo.toml#L1-L28)

Межкрейтовые контракты держатся на трейтах:
- `InputBackend` — единственная граница с ОС; `switch-win` даёт `WindowsBackend`.
- `Hotkeys` и `Clipboard` — абстракции, от которых зависит приложение; `switch-win::clipboard` реализует `Clipboard`.
- `Peek`, `Backup`, `BufferKind`, `Outcome` (приложение импортирует его как `RecodeOutcome`) — протокол буфера обмена, который показывает `core::clipboard`.

**Источники раздела**
- [clipboard.rs:50-151](file://crates/core/src/clipboard.rs#L50-L151)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Вопросы производительности
- Таблица поиска перекодировки строится один раз на процесс через `OnceLock`; поиск — это `HashMap<char,char>` за `O(1)` в среднем, применённая к каждому символу, то есть `O(n)` на весь текст.
- `Engine::on_key` проходит по всем правилам на каждое нажатие, поэтому сопоставление стоит `O(rules × pressed_keys)`; при типичном числе правил это незаметно, но разрастание правил масштабируется линейно.
- `STALE_GAP_MS` не даёт состоянию двойного нажатия пережить такие перерывы, как экран UAC.
- `wait_for_release` опрашивает состояние каждые 10 мс с дедлайном на `Instant`, поэтому процессор не нагружен, даже если модификатор физически удерживают.
- `Journal::line` берёт `Mutex` на каждую запись; частота обращений к журналу задаётся срабатываниями и потому остаётся ограниченной.

[Источники не нужны: раздел даёт общие рекомендации]

## Руководство по поиску неисправностей
Частые симптомы и их источник в коде:

- **Второй `switch.exe` вытесняет первого**: `instance::acquire` сообщает `ERROR_ALREADY_EXISTS`, после чего `acquire_listener` шлёт `Takeover`, ждёт шагами по 50 мс до двух секунд и лишь потом зовёт `process::terminate` — так задумано, чтобы собранная заново программа заменила висячую иконку со старыми правилами, а не два слушателя спорили за хоткей. См. `crates/win/src/instance.rs`.
- **Хоткеи не срабатывают**: проверьте сбросы по истечении `STALE_GAP_MS` из-за перерывов длиннее 3 с (например, экран UAC); сверьте `ignore_injected` со своей нагрузкой; посмотрите ошибки `Journal::open`, идущие из `config::log_path`. См. `crates/core/src/engine.rs`.
- **Перекодировка буфера прервана**: если снимок сообщает о потерянных данных (форматы изображений, файлов или дескрипторов объектов), возвращается `Outcome::NotRestorable`, и исходный буфер идеально не восстановить. См. `crates/win/src/clipboard.rs`.
- **Мешает терминал**: `focus::blocked_reason` блокирует классы и процессы консоли; если в терминале перекодировки нет, посмотрите `CONSOLE_CLASSES` и `CONSOLE_PROCESSES`. См. `crates/win/src/focus.rs`.
- **Перезагрузка не применяется**: убедитесь, что `--signal reload` доходит до работающего слушателя; проверьте, что класс сообщения `QEX.Switch.listener` существует и `PostMessageW` до его окна достаёт. См. `crates/win/src/ipc.rs`.
- **Заглушка не получает `QEX_*`**: убедитесь, что `action::describe` заполнил переменные окружения и что `action::resolve` не сорвался на пустом или неразрешённом имени программы. См. `crates/core/src/action.rs`.

**Источники раздела**
- [crates/win/src/instance.rs:45-73](file://crates/win/src/instance.rs#L45-L73)
- [crates/core/src/engine.rs:278-296](file://crates/core/src/engine.rs#L278-L296)
- [crates/win/src/clipboard.rs:134-198](file://crates/win/src/clipboard.rs#L134-L198)
- [crates/win/src/focus.rs:34-88](file://crates/win/src/focus.rs#L34-L88)
- [crates/win/src/ipc.rs:333-377](file://crates/win/src/ipc.rs#L333-L377)
- [crates/core/src/action.rs:1-104](file://crates/core/src/action.rs#L1-L104)

## Заключение
QEX Switch разделяет платформенно-нейтральное поведение и системную обвязку за счёт чистого деления на ядро и бэкенд. `switch-core` владеет правилами, таблицами перекодировки, конфигом, журналом и запуском действий; `switch-win` прячет каждый вызов Win32 за трейтом `InputBackend` и смежными протоколами. Благодаря этому движок остаётся тестируемым на синтетических `KeyEvent`, а бэкенд для другой ОС — вопрос реализации трейта, а не правок логики движка. Мьютекс экземпляра с вытеснением, IPC через PostMessageW, дополняемый с перекатыванием журнал и включение Win32 через `#[cfg(windows)]` дают устойчивость в эксплуатации. Известные ограничения — позиционные кортежи в таблицах перекодировки и монолитный `main.rs` — это осознанные инженерные компромиссы, а не финальные проектные решения.

[Источники не нужны: раздел подводит итог без разбора конкретных файлов]

## Приложения

### Сводка по сквозным аспектам
- **Мьютекс экземпляра**: именной мьютекс `Local\QEX.Switch.listener` не даёт двум слушателям затенить друг друга; пришелец вытесняет прежнего, а не выходит сам.
- **IPC**: `PostMessageW` доставляет `Reload`/`Takeover`/`Pause`/`Resume` через границы процессов, используя зарегистрированные сообщения `QEX.*`; `PostThreadMessageW` нужен лишь чтобы разбудить цикл сообщений через `WM_QUIT`.
- **Журнал**: `Journal::open` создаёт и дополняет файл с метками времени, дублирует строки в stderr и перекатывает файл в `<name>.1` после `log_max_bytes`.
- **Условная компиляция `#[cfg(windows)]`**: последовательно применяется во всём `win`, плюс отдельная компиляция подсистем трея, консоли и окон во флагах `app` и `stub`.

**Источники раздела**
- [crates/win/src/instance.rs:16-71](file://crates/win/src/instance.rs#L16-L71)
- [crates/win/src/ipc.rs:49-105](file://crates/win/src/ipc.rs#L49-L105)
- [crates/core/src/journal.rs:49-124](file://crates/core/src/journal.rs#L49-L124)
- [main.rs:1-48](file://crates/app/src/main.rs#L1-L48)

### Последовательность данных: от нажатия клавиши до перекодировки буфера обмена
```mermaid
sequenceDiagram
    participant User as "Пользователь"
    participant Hook as "WH_KEYBOARD_LL (поток хука)"
    participant VK as "vk::decode"
    participant Eng as "Engine::on_key()"
    participant Out as "Outcome{fires, consume, caps}"
    participant Act as "action::resolve + run()"
    participant Clip as "Clipboard.snapshot/peek"
    participant Re as "recode()"

    User->>Hook: физическое нажатие клавиши
    Hook->>VK: decode(vkCode, extended)
    VK-->>Hook: PhysicalKey
    Hook->>Eng: KeyEvent(key, down, injected, at_ms)
    Eng->>Eng: перерыв / включённость / зажатые клавиши
    Eng->>Out: оценка правил
    Out-->>Eng: Outcome{fires, consume}
    alt consume
        Eng->>Hook: вернуть LRESULT(1), чтобы скрыть
    else fires
        Eng->>Act: найти программу, describe(fire)
        Act->>Act: запуск с окружением QEX_*
        Note over Act,Clip: ветка действия
        Eng->>Clip: поток recode_selection
        Clip->>Clip: снимок + peek
        Clip->>Re: recode(text)
        Re-->>Clip: текст с заменёнными символами
        Clip->>Clip: восстановить снимок
        Clip-->>Eng: Outcome::Done
    end
```

**Источники схемы**
- [crates/win/src/hook.rs:141-162](file://crates/win/src/hook.rs#L141-L162)
- [crates/win/src/vk.rs:42-137](file://crates/win/src/vk.rs#L42-L137)
- [crates/core/src/engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)
- [crates/core/src/action.rs:1-104](file://crates/core/src/action.rs#L1-L104)
- [crates/core/src/recode.rs:106-186](file://crates/core/src/recode.rs#L106-L186)

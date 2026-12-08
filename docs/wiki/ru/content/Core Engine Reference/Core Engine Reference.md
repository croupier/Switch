# Справочник по основному движку

<cite>
**Файлы, на которые ссылается этот документ**   
- [lib.rs](file://crates/core/src/lib.rs)
- [Cargo.toml](file://crates/core/Cargo.toml)
- [engine.rs](file://crates/core/src/engine.rs)
- [hotkey.rs](file://crates/core/src/hotkey.rs)
- [config.rs](file://crates/core/src/config.rs)
- [action.rs](file://crates/core/src/action.rs)
- [journal.rs](file://crates/core/src/journal.rs)
- [input.rs](file://crates/core/src/input.rs)
- [recode.rs](file://crates/core/src/recode.rs)
- [clipboard.rs](file://crates/core/src/clipboard.rs)
- [switch.bat](file://switch.bat)
</cite>

## Содержание
1. [Введение](#введение)
2. [Структура проекта](#структура-проекта)
3. [Основные компоненты](#основные-компоненты)
4. [Обзор архитектуры](#обзор-архитектуры)
5. [Подробный разбор компонентов](#подробный-разбор-компонентов)
6. [Анализ зависимостей](#анализ-зависимостей)
7. [Соображения по производительности](#соображения-по-производительности)
8. [Устранение неполадок](#устранение-неполадок)
9. [Заключение](#заключение)
10. [Приложения](#приложения)

## Введение

`switch-core` — независимое от платформы сердце QEX Switch. Это библиотека на чистом Rust (`switch-core`), которой целиком принадлежит логика клавиатурных хоткеев, перекодировки раскладки, загрузки конфигурации, сопоставления правил и запуска действий; при этом Windows API намеренно спрятан за тонким трейтом `InputBackend`, чтобы то же ядро позже работало и на других целях. Док-комментарий верхнего уровня крейта формулирует этот контракт прямо: *платформа не протекает в ядро* ([lib.rs](file://crates/core/src/lib.rs)).

Публичная поверхность, которую экспортирует `lib.rs`, состоит из:

| Экспортируемый элемент | Модуль | Назначение |
| --- | --- | --- |
| `Config` | `config` | Настройки JSON в читаемом виде, со значениями по умолчанию и предупреждениями проверки |
| `Engine`, `Fire`, `Outcome`, `Rule`, `RuleKind` | `engine` | Машина состояний сопоставления правил, управляемая событиями клавиш |
| `KeyId`, `PhysicalKey`, `Side`, `Spec`, `SpecError` | `hotkey` | Идентификация клавиш и разбор спецификации комбинации |
| `InputBackend`, `EventHandler`, `KeyEvent`, `Control`, `BackendError` | `input` | Контракт абстракции ввода для платформы |
| `Action` (через реэкспортируемый `config::Action`) | `action` / `config` | Исполняемая цель и метаданные окружения для срабатываний правил |
| `Journal` | `journal` | Дополняемый журнал с отметками времени и зеркалом вывода |
| Таблицы и функции `Recode` (`rows`, `recode`, `recode_smart`, `skipped`) | `recode` | Таблица замены «физическая клавиша → символ» |
| `Clipboard`, `Hotkeys`, `BufferKind`, `Peek`, `Backup`, `recode_selection` | `clipboard` | Конвейер перекодировки выделения поверх контракта буфера обмена |
| `Capture`, `Recorded`, `Note`, `record()`, `hint` | `record` | Запись нажатой комбинации в консоли для редактирования хоткея |

Движок проверяется сквозными тестами на синтетических потоках `KeyEvent` — без железа и без обращений к ОС. Отсюда его прямо тестируемость и переносимость.

**Источники раздела**
- [lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)

## Структура проекта

На уровне исходников крейт плоский — по модулю на ответственность, и все девять модулей, объявленных в `lib.rs`, публичны; `clipboard` и `record` просто не переэкспортированы в корень креята.

```mermaid
graph TB
    subgraph "switch-core"
        lib["lib.rs<br/>реэкспорты"]
        hotkey["hotkey.rs<br/>KeyId, Spec, PhysicalKey"]
        engine["engine.rs<br/>Engine, Rule, Fire, Outcome"]
        config["config.rs<br/>Config, Action, LoadedConfig"]
        recode["recode.rs<br/>таблицы ROW, rows(), recode()"]
        action["action.rs<br/>resolve(), describe(), run()"]
        journal["journal.rs<br/>Journal, stamp()"]
        input["input.rs<br/>InputBackend, KeyEvent, Control"]
        clipboard["clipboard.rs<br/>конвейер перекодировки выделения"]
        record["record.rs<br/>запись комбинации"]
    end

    lib --> hotkey
    lib --> engine
    lib --> config
    lib --> recode
    lib --> journal
    lib --> input
    lib --> clipboard
    lib --> record
    engine --> hotkey
    engine --> input
    config --> hotkey
    config --> engine
    action --> config
    action --> engine
```

**Источники диаграммы**
- [lib.rs:10-23](file://crates/core/src/lib.rs#L10-L23)
- [engine.rs:1-5](file://crates/core/src/engine.rs#L1-L5)
- [config.rs:1-10](file://crates/core/src/config.rs#L1-L10)
- [action.rs:1-8](file://crates/core/src/action.rs#L1-L8)

Разрешение конфигурации идёт через `locate` / `load`: они питают `Config::rules()` и отдают `Vec<Rule>` для `Engine::new`. Хостный слой поставляет `KeyEvent` через замыкание `EventHandler`, установленное в `InputBackend`; каждое событие возвращает `Outcome`, который и решает, поглощать ли клавиши.

**Источники раздела**
- [lib.rs:10-23](file://crates/core/src/lib.rs#L10-L23)
- [config.rs:155-296](file://crates/core/src/config.rs#L155-L296)

## Основные компоненты

### `Config`, `Action`, `LoadedConfig`

`Config` описывает весь пользовательский объект конфигурации. У каждого поля есть задокументированное значение по умолчанию, которое применяет `Config::default`:

| Поле | Тип | По умолчанию | Смысл |
| --- | --- | --- | --- |
| `hotkey` | `String` | `"ctrl+shift"` | Основная комбинация; правило одиночного нажатия |
| `double_hotkey` | `String` | `"shift"` | Правило двойного нажатия; пустая строка его отключает |
| `double_press_window_ms` | `u64` | `350` | Окно между двумя нажатиями для двойных правил |
| `consume_hotkey` | `bool` | `true` | Скрывать от приложений совпавшие нажатие и отпускание. Относится только к двойному правилу: одиночное решает на отпускании, и его клавиши уже нельзя спрятать задним числом |
| `ignore_injected` | `bool` | `true` | Игнорировать синтетический ввод, чтобы собственный `SendInput` не запускал правила повторно |
| `log_file` | `String` | `"switch.log"` | Имя файла журнала |
| `action` | `Action` | `stub.exe --log stub.log` | Целевая программа для основных правил |
| `double_action` | `Option<Action>` | `Some(stub.exe --log stub.log)` | Цель для двойных правил; при `None` используется `action` |

`LoadedConfig` несёт не только разобранное значение, но и `path`, `dir` (для разрешения относительных путей), флаг `created` и `warnings`, полученные `Config::validate`. Порядок поиска файла такой: **явный путь → `config.json` рядом с exe → `config.json` в текущей папке**; если ничего нет, создаётся файл по умолчанию и сообщается `created = true`.

`validate()` выдаёт читаемые предупреждения, когда оба правила пусты, когда `double_press_window_ms == 0` при непустой двойной спецификации и — что важнее всего — когда `double_hotkey` разделяет хоть один токен с `hotkey`, потому что такая общая клавиша сработает дважды.

`rules()` превращает строки спецификаций в `Vec<Rule>`. Выбор между `action` и `double_action` делает слой приложения: `prepare_actions` готовит оба при старте ([main.rs:1963-1977](file://crates/app/src/main.rs#L1963-L1977)), `Actions::for_kind` берёт нужный по виду срабатывания ([main.rs:1358-1370](file://crates/app/src/main.rs#L1358-L1370)).

**Источники раздела**
- [config.rs:41-124](file://crates/core/src/config.rs#L41-L124)
- [config.rs:155-296](file://crates/core/src/config.rs#L155-L296)
- [config.rs:356-509](file://crates/core/src/config.rs#L356-L509)

### `Rule`, `RuleKind`, `Fire`, `Outcome`

`RuleKind` различает обычный хоткей, двойной хоткей и синтетическое правило `CapsLayout`, которое `Config::rules()` добавляет, когда стоит флажок Caps, а `as_str()` возвращает тег в стиле JSON, который используется для правки конфигурации. `Rule` собирает вместе свой вид, собранный `Spec`, `press_count` (1 или 2), окно двойного нажатия и признак поглощения. `Fire` — неизменяемая запись, которая передаётся вызывающему коду и сериализуется в переменные окружения: `kind`, `spec`, `keys` (физические клавиши, замкнувшие сочетание; у одиночного правила к моменту срабатывания все они уже отпущены) и `at_ms`. `Outcome` — результат одного события: список объектов `Fire`, флаг `consume` и вердикт `caps` по отпусканию Caps Lock.

**Источники раздела**
- [engine.rs:8-106](file://crates/core/src/engine.rs#L8-L106)

### `KeyEvent`, `Control`, `EventHandler`, `BackendError`, `InputBackend`

`input.rs` объявляет платформенный контракт. `KeyEvent` описывает сырое состояние клавиши: `key`, `down`, `injected` и монотонное `at_ms`. `Control` — ответ с тремя значениями: `Pass` (пропустить), `Consume` (поглотить), `Stop` (разобрать поток слушателя). `EventHandler` — это обратный вызов `Arc<Mutex<dyn FnMut(KeyEvent) -> Control + Send>>`; он отдаёт платформенному слою владение стеком вызовов и при этом допускает нескольких подписчиков. `BackendError` перечисляет сбои listen / unknown-key / inject / clipboard / unsupported. Общепроцессный хелпер `now_ms()` читает зафиксированный в `OnceLock` базовый `Instant`, поэтому отметки времени отсчитаны от старта процесса.

**Источники раздела**
- [input.rs:10-59](file://crates/core/src/input.rs#L10-L59)

## Обзор архитектуры

Во время выполнения связаны четыре слоя: точка входа хоста, реализация `InputBackend`, машина состояний `Engine` и исполнитель `action`. Конфигурация участвует в построении правил вне цикла, чтобы горячий путь только обходил `Vec<Rule>`.

```mermaid
sequenceDiagram
    participant Host as "Хостный слой (приложение app)"
    participant Backend as "InputBackend"
    participant Engine as "Engine"
    participant Action as "action"
    participant Stub as "stub / потребитель QEX_*"

    Host->>Backend: subscribe EventHandler
    Backend->>Engine: on_key(KeyEvent)
    Engine->>Engine: stale-gap reset / enabled check
    Engine->>Engine: held tracking & armed slots
    Engine->>Engine: spec.completes(...) for double rules
    Engine->>Engine: single rules fire once nothing is held
    Engine-->>Backend: Outcome { fires, consume, caps }
    alt outcome.consume
        Backend->>Backend: swallow key event
    else fires present
        Backend->>Action: resolve(Action) then run()
        Action->>Action: describe(Fire) builds QEX_* vars
        Action->>Stub: spawn process with env
        Stub-->>Host: pid written to stdout
    end
```

**Источники диаграммы**
- [engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)
- [action.rs:28-104](file://crates/core/src/action.rs#L28-L104)
- [input.rs:21-52](file://crates/core/src/input.rs#L21-L52)

## Подробный разбор компонентов

### `hotkey` — клавиши, спецификации и разбор

`hotkey.rs` задаёт независимый от платформы словарь клавиш. `KeyId` покрывает шесть семейств: модификаторы `Ctrl`, `Shift`, `Alt`, `Win`; `Char(char)` для одиночных буквенных и цифровых клавиш; `Digit(u8)` для верхнего числового ряда; `Function(u8)` для F1–F24; `Numpad(u8)` для Num0–Num9; и `Named(NamedKey)` для специальных клавиш вроде `Space`, `Enter`, `Tab`, `Escape`, `Backspace`, `Delete`, `Insert`, `Home`, `End`, `PageUp`, `PageDown`, клавиш со стрелками, минус и «равно», скобок, обратного слеша, точки с запятой, кавычки, запятой, точки, слеша, грависа, `CapsLock`, `PrintScreen`, `Menu` и `NumpadEnter`.

`Side` разделяет левый и правый варианты модификаторов: `Left`, `Right`, `Any`. `PhysicalKey` связывает `KeyId` со стороной и даёт `display()`, строящий канонические формы вроде `LCtrl` и `RShift`. `Token` — разобранная половина токена спецификации; `matches(key)` применяет фильтр по стороне.

`SpecError` бывает `Empty`, `TooLong(usize)` (не больше `MAX_TOKENS = 4`), `Unknown { name }`, `SideOnNonModifier(String)` и `Duplicate(String)`. `Spec::parse` режет строку по `+`, обрезает каждую часть, следит за лимитом токенов, разбирает их через `parse_token` (он принимает префиксы `l`/`r` только у модификаторов и запрещает повторы) и хранит и токены, и исходную строку `raw`, чтобы круговой проход сохранял регистр. `completes(held, completing)` проверяет, что один токен совпадает с замыкающей клавишей, что сверх перечисленных в спецификации модификаторов ничего не нажато и что все оставшиеся токены всё ещё есть среди удерживаемых — то есть порядок не важен. `accepts(key)` — проверка на подмножество; ею обесценивают вооружённое двойное правило, когда посторонняя клавиша рвёт последовательность. `same_keys(a, b)` сравнивает два набора удерживаемых клавиш по составу. Имена разбирают `KeyId::parse` и `parse_named`, наружу их печатают `KeyId::name` и `NamedKey::name`; тест `every_displayed_name_parses_back` следит, что каждое напечатанное имя снова разбирается.

```mermaid
flowchart TD
    Start(["Spec::parse(raw)"]) --> Split["разбить по '+', обрезать пробелы, пропустить пустые"]
    Split --> Limit{"tokens.len >= MAX_TOKENS?"}
    Limit -->|Yes| ErrTooLong["Err SpecError::TooLong"]
    Limit -->|No| ParseTok["parse_token(part)"]
    ParseTok --> TokOK{"токен корректен?"}
    TokOK -->|No| ErrUnknown["Err SpecError::Unknown / SideOnNonModifier"]
    TokOK -->|Yes| Duplicate{"повтор ранее взятого токена?"}
    Duplicate -->|Yes| ErrDup["Err SpecError::Duplicate"]
    Duplicate -->|No| More{"есть ещё части?"}
    More -->|Yes| ParseTok
    More -->|No| Empty{"есть токены?"}
    Empty -->|No| ErrEmpty["Err SpecError::Empty"]
    Empty -->|Yes| Ok(["вернуть Spec { tokens, raw }"])
```

**Источники диаграммы**
- [hotkey.rs:249-333](file://crates/core/src/hotkey.rs#L249-L333)
- [hotkey.rs:505-531](file://crates/core/src/hotkey.rs#L505-L531)

**Источники раздела**
- [hotkey.rs:6-113](file://crates/core/src/hotkey.rs#L6-L113)
- [hotkey.rs:152-248](file://crates/core/src/hotkey.rs#L152-L248)
- [hotkey.rs:295-402](file://crates/core/src/hotkey.rs#L295-L402)

### `engine` — машина состояний сопоставления правил

`engine.rs` реализует основной цикл сопоставления. Его центральная константа — `STALE_GAP_MS = 3_000`: если два подряд идущих события разнесены сильнее, движок сбрасывает все удерживаемые, вооружённые и серийные состояния. Так моделируется ситуация вроде залипшего модификатора после окна UAC, сквозь которое хук не видит.

Состояние по каждому правилу живёт в параллельных слотах `armed: Vec<Option<Armed>>` и `episode: Vec<Episode>` и в списке `held: Vec<Held>`. Каждый `Armed` хранит отметку времени и набор нажатых клавиш первого нажатия из двойного тапа; каждая `Episode` следит за текущей серией клавиш одиночного правила (собралась ли группа, какие клавиши её собрали, появилась ли клавиша вне группы и держали ли Caps Lock); каждый `Held` отслеживает физически удерживаемую клавишу, то, решено ли уже было скрыть её нажатие, и является ли она клавишей-переключателем. Поле `caps_press` отдельно помнит открытое нажатие Caps Lock, которое движок спрятал сам.

`on_key(KeyEvent) -> Outcome` выполняет шаги в таком порядке:

1. Рано отбрасывает внедрённые события, если стоит `ignore_injected`.
2. Смотрит на разрыв с `last_event_ms`; превышение ⇒ `reset()`.
3. Обновляет `last_event_ms` и, если движок отключён (пауза из трея) или притуплён (открыто окно настройки), чистит состояние и возвращает `Outcome::default()`.
4. Обрабатывает отпускание: находит, было ли соответствующее нажатие скрыто, и убирает клавишу из `held`; разбирает открытое нажатие Caps в `caps` (короткий тап к тому же добавляет срабатывание `CapsLayout`); если клавиш не-переключателей не осталось, одиночные правила с целой и неиспорченной серией срабатывают, а все серии сбрасываются. Возвращает этот `consume` вместе с собранными срабатываниями.
5. Если Caps уже держат, его автоповтор коротко разбирается тем же способом чуть раньше; если обычная клавиша уже в `held`, она трактуется как автоповтор: существующий флаг `consume` сохраняется, но срабатываний не выдаётся.
6. Кладёт клавишу в `held` с `hidden = false` и `toggle = key == CAPS_KEY`.
7. Обновляет серию каждого одиночного правила: клавиша вне группы выставляет `foreign` (дисквалификация необратима до конца серии), а полностью собранная чистая группа выставляет `complete`. Одиночное правило никогда не срабатывает на нажатии.
8. Обесценивает любой вооружённый слот двойного правила, чьё правило не принимает эту постороннюю клавишу.
9. Собирает текущий набор нажатых и для каждого двойного правила, чей `Spec` завершается этой клавишей, пробует взять вооружённый слот: если он есть, прошло не больше `window_ms` и удерживаемые клавиши совпадают, происходит срабатывание; иначе записывается новый вооружённый слот и ничего не выдаётся.
10. Если двойное правило требует `consume`, переключает флаг `hidden` у подходящей клавиши в `held` и выставляет `Outcome.consume`; после чего `caps_press_at_down` прячет нажатие Caps, если оно было в руках единственным.

```mermaid
flowchart TD
    Enter(["on_key(event)"]) --> Injected{"ignore_injected && injected?"}
    Injected -->|Yes| RetDefault(["return Outcome::default()"])
    Injected -->|No| Stale{"elapsed > STALE_GAP_MS?"}
    Stale -->|Yes| Reset(["reset()"])
    Stale -->|No| Enabled{"enabled && !muted?"}
    Reset --> SetLast["last_event_ms = Some(at_ms)"]
    SetLast --> Enabled
    Enabled -->|No| Reset2["reset() + вернуть значение по умолчанию"]
    Enabled -->|Yes| Up{"event.down == false?"}
    Up -->|Yes| HoldHidden{"в held есть hidden для этой клавиши?"}
    HoldHidden --> ClearHold["убрать клавишу из held"]
    ClearHold --> CapsUp["caps_press_at_up ⇒ Outcome.caps"]
    CapsUp --> HandsEmpty{"осталась ли зажатой<br/>клавиша не-переключатель?"}
    HandsEmpty -->|Yes| RetUp(["return { consume: hidden, fires: [] }"])
    HandsEmpty -->|No| EpFire["для каждого одиночного правила:<br/>complete && !foreign ⇒ Fire<br/>серии сбрасываются"]
    EpFire --> RetUpF(["return { consume: hidden, fires }"])
    Up -->|No| Repeat{"уже в held?"}
    Repeat -->|Yes| RetRepeat(["return { consume: held.hidden, fires: [] }"])
    Repeat -->|No| PushHeld["добавить Held{key, hidden:false, toggle} в held"]
    PushHeld --> EpisodeUpdate["обновить серии одиночных правил:<br/>клавиша вне группы ⇒ foreign=true<br/>группа собрана ⇒ complete"]
    EpisodeUpdate --> Invalidate["обесценить вооружённые слоты, где !rule.spec.accepts(key)"]
    Invalidate --> LoopRules["для каждого двойного правила"]
    LoopRules --> Completes{"rule.spec.completes(pressed, key)?"}
    Completes -->|No| NextRule["следующее правило"]
    Completes -->|Yes| Slot{"вооружённый слот годен?<br/>в окне && те же клавиши?"}
    Slot -->|Yes| EmitDouble["выдать Fire"]
    Slot -->|No| Arm["armed[i] = Some(Armed)"]
    EmitDouble --> Consume{"rule.consume?"}
    Consume -->|Yes| Hide["пометить удерживаемую клавишу скрытой + выставить consume"]
    Consume -->|No| Done(["собрать срабатывания"])
    Hide --> Done
    Arm --> More{"ещё двойные правила?"}
    Done --> More
    NextRule --> More
    More -->|Yes| LoopRules
    More -->|No| CapsDown["caps_press_at_down<br/>спрятать одиночное нажатие Caps"]
    CapsDown --> End2(["Outcome"])
    RetUp --> End2
    RetUpF --> End2
```

**Источники диаграммы**
- [engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)
- [engine.rs:493-558](file://crates/core/src/engine.rs#L493-L558)

**Источники раздела**
- [engine.rs:8-53](file://crates/core/src/engine.rs#L8-L53)
- [engine.rs:108-197](file://crates/core/src/engine.rs#L108-L197)
- [engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)

### `recode` — таблицы символов по физическим клавишам

`recode.rs` кодирует пары английских и русских символов кортежами `(VK_code, en_no_shift, en_shift, ru_no_shift, ru_shift)` с ключом по кодам Windows Virtual-Key, а не по символам, — именно потому, что физическая раскладка неизменна, хотя активный язык меняется. Отображения задают три таблицы:

- `LETTERS` — `0x41..=0x5A`, позиции A–Z соответствуют кириллическим аналогам.
- `DIGITS` — `0x30..=0x39` для верхнего числового ряда (цифры в раскладках совпадают; различаются только значения с Shift).
- `OEM` — клавиши пунктуации, причём `VK_OEM_102` намеренно исключена, чтобы не было неоднозначности.

`rows()` склеивает их в один итератор. `is_cyrillic` распознает кириллицу Unicode плюс `Ё`/`ё`, которые стоят вне диапазона `А..я`. Функция `table()` лениво строит `HashMap<char,char>` через `OnceLock` при первом обращении и вносит оба направления пары только когда ровно один её член кириллический — именно это гарантирует однозначность обратного поиска. `recode(text)` прогоняет каждый символ через эту карту, оставляя цифры, пробелы, эмодзи и неоднозначную пунктуацию нетронутыми. `skipped()` перечисляет сознательные исключения: пары, где оба символа не кириллические, потому что один и тот же символ можно получить с двух разных клавиш.

```mermaid
flowchart TD
    Input(["recode(text)"]) --> BuildTable["построить таблицу один раз через OnceLock"]
    BuildTable --> RowLoop["для каждой строки (vk,en0,en1,ru0,ru1)"]
    RowLoop --> Pairs["выдать пары (en0,ru0), (en1,ru1)"]
    Pairs --> IsCyr{"ровно одна из en,ru кириллическая?"}
    IsCyr -->|No| SkipPair["пропустить пару"]
    IsCyr -->|Yes| Insert["map[en]=ru; map[ru]=en"]
    Insert --> CharMap["итоговый HashMap<char,char>"]
    CharMap --> MapText["text.chars().map(|c| map[c].unwrap_or(c))"]
    MapText --> Output(["String с заменёнными символами"])
    SkipPair --> CharMap
```

**Источники диаграммы**
- [recode.rs:106-144](file://crates/core/src/recode.rs#L106-L144)

**Источники раздела**
- [recode.rs:30-126](file://crates/core/src/recode.rs#L30-L126)
- [recode.rs:127-199](file://crates/core/src/recode.rs#L127-L199)

### `action` — разрешение и запуск действий

`action.rs` превращает настроенный `Action` в запущенный процесс. `resolve(action, config_dir, exe_dir)` проверяет, что `program` непустой, абсолютные пути трактует буквально, а иначе по очереди ищет в `[config_dir, exe_dir]`, сначала пробуя путь как есть, затем добавляя `.exe`. Итоговый `cwd` — всегда папка конфигурации. `describe(fire)` собирает из сработавшего `Fire` переменные окружения `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS` и `QEX_AT_MS`; `run()` запускает процесс с закрытыми `stdin`/`stdout`/`stderr` и на Windows ставит `CREATE_NO_WINDOW`, чтобы GUI-бинарники не наследовали консоль.

**Источники раздела**
- [action.rs:28-104](file://crates/core/src/action.rs#L28-L104)

### `journal` — журналирование с отметками времени

`journal.rs` даёт дополняемый лог с необязательным зеркалом в консоль. `stamp()` форматирует `%Y-%m-%d %H:%M:%S%.3f` на локальном времени chrono. `Journal::open(path, mirror)` открывает файл с `create` + `append` под защитой `Mutex<Option<File>>`, поэтому одновременные записи идут по очереди безопасно. `line(msg)` формирует строку с префиксом, пишет её и сбрасывает файловый дескриптор, если он открыт, и дублирует в stderr, когда включён `mirror`. `file_failed()` смотрит на защищённый дескриптор, не блокируясь на отсутствующем файле.

**Источники раздела**
- [journal.rs:38-143](file://crates/core/src/journal.rs#L38-L143)

### `config` — проверка и горячее обновление

Кроме загрузки, `config.rs` даёт `set_hotkey(path, kind, spec)`: читает JSON, правит ровно один ключ внутри объекта и пишет обратно в красивом виде — порядок и неизменённые поля сохраняются, это подтверждают тесты. `log_path(explicit)` возвращает расположение журнала, не трогая диск: читает `log_file` из существующего конфига либо берёт значение по умолчанию, а относительное имя разрешает относительно папки конфигурации.

**Источники раздела**
- [config.rs:194-355](file://crates/core/src/config.rs#L194-L355)

## Анализ зависимостей

`switch-core` зависит только от зависимостей workspace, объявленных в `Cargo.toml`: `serde`, `serde_json`, `thiserror` и `chrono`. Внешних крейтов сверх них нет.

Внутри проекта зависимости образуют строгий слоистый граф без циклов: `hotkey` — лист (только `std::fmt`); `config` зависит от `hotkey` и `engine`; `engine` — от `hotkey` и `input`; `action` — от `config` и `engine`; `journal` автономен. `clipboard` и `record` тоже публичные модули, но в корень креята они не переэкспортированы: `clipboard` задаёт контракты `Clipboard` и `Hotkeys`, которые реализует вызывающая сторона, и шаги перекодировки выделения поверх них; `record` превращает поток нажатий в записанную комбинацию.

```mermaid
graph LR
    hotkey["hotkey.rs<br/>(листовой)"] --> engine["engine.rs"]
    input["input.rs<br/>(контракт)"] --> engine
    hotkey --> config["config.rs"]
    engine --> config
    config --> action["action.rs"]
    engine --> action
    journal["journal.rs"] -.->|"необязательно"| host["хост-слой"]
    action --> host
```

**Источники диаграммы**
- [lib.rs:10-23](file://crates/core/src/lib.rs#L10-L23)
- [engine.rs:1-5](file://crates/core/src/engine.rs#L1-L5)
- [config.rs:1-10](file://crates/core/src/config.rs#L1-L10)
- [action.rs:1-8](file://crates/core/src/action.rs#L1-L8)

**Источники раздела**
- [Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [lib.rs:10-23](file://crates/core/src/lib.rs#L10-L23)

## Соображения по производительности

- `Engine::on_key` — это `O(r)` на событие, где `r` — число правил, плюс ограниченная работа со списком `held` (обычно совсем коротким). Проход одиночных правил сверяет собранную группу с `held`; `Spec::completes` обходит токены совпавшего двойного правила.
- `STALE_GAP_MS` ограничивает время, пока полуудерживаемый модификатор вообще влияет на результат, поэтому устаревшее состояние не копится бесконечно.
- `recode` строит свой `HashMap` один раз через `OnceLock`, так что каждый последующий вызов `recode` — чистый поиск по хешу на символ, накладные расходы пренебрежимы.
- `Journal` использует `Mutex<Option<File>>`, сериализует записи и сбрасывает буфер после каждой строки; `mirror` по умолчанию выключен, чтобы не платить за чередующийся вывод в консоль.
- Колбэки `InputBackend` несут `Arc<Mutex<_>>`, поэтому несколько слушателей платят одним локом на событие.

## Устранение неполадок

Частые сбои, которые видны по явным ошибкам:

| Симптом | Источник | Вероятная причина | Решение |
| --- | --- | --- | --- |
| `SpecError::Empty` | `hotkey` | Строка спецификации пуста или состоит только из пробелов | Укажите хотя бы одну корректную клавишу |
| `SpecError::TooLong(n)` | `hotkey` | Через `+` склеено больше `MAX_TOKENS = 4` клавиш | Сократите длину комбинации |
| `SpecError::Unknown { name }` | `hotkey` | Опечатка или неподдерживаемый токен в спецификации | Сверьтесь со словарём `KeyId::parse` и `parse_named`; принимаются только буквы, цифры, f1-f24, num0-num9 и именованные клавиши |
| `SpecError::SideOnNonModifier` | `hotkey` | Префикс `l`/`r` поставлен клавише, которая не модификатор | Уберите префикс стороны |
| `SpecError::Duplicate(name)` | `hotkey` | Одна клавиша перечислена дважды | Уберите повтор |
| Ошибка разбора конфигурации упоминает `word_hotkey` | `config` | `#[serde(deny_unknown_fields)]` отклоняет удалённые или устаревшие поля | Используйте только документированные ключи |
| Предупреждение проверки об общих клавишах | `config` | `double_hotkey` пересекается с `hotkey` | Дайте двойному правилу клавишу вне основной комбинации |
| `ActionError::EmptyProgram` | `action` | Поле `action.program` пусто | Укажите имя программы |
| `BackendError::Unsupported` | `input` | Платформенный слой не реализует операцию | Ожидаемое значение по умолчанию для нереализованных методов |
| Тишина после перезапуска | `engine` | `hotkey` и `double_hotkey` пусты | `validate` предупреждает; задайте хотя бы одно |

**Источники раздела**
- [hotkey.rs:249-294](file://crates/core/src/hotkey.rs#L249-L294)
- [config.rs:126-166](file://crates/core/src/config.rs#L126-L166)
- [config.rs:433-509](file://crates/core/src/config.rs#L433-L509)
- [action.rs:10-20](file://crates/core/src/action.rs#L10-L20)
- [input.rs:30-52](file://crates/core/src/input.rs#L30-L52)

## Заключение

`switch-core` упаковывает целое ядро «хоткей → перекодировка» QEX Switch в минимально зависимый, независимый от платформы Rust-крейт. Ответственности разделены чисто: `hotkey` владеет идентичностью клавиш и синтаксисом спецификации, `config` — хранимыми настройками и проверкой, `engine` — детерминированной машиной состояний `KeyEvent → Outcome`, `action` — межпроцессным запуском, `recode` — соответствием «физическая раскладка ↔ символ», а `input` задаёт минимальную границу трейта в сторону кода операционной системы. Константа `STALE_GAP_MS`, параллельные слоты `armed` и `episode`, флаг `hidden` у `Held` и отдельный вердикт `caps` вместе гарантируют корректную обработку двойных тапов, одиночных хоткеев на отпускании, автоповтора, внедрённых событий, пауз и залипших модификаторов — и всё это проверено обширным набором юнит-тестов на синтетических таймлайнах, а не на реальных устройствах.

## Приложения

### Справочник по JSON-конфигурации

Схему конфигурации задают `Config`/`Action` с `serde(default)` и `deny_unknown_fields`. Минимальный рабочий файл имеет такую форму; поля, которых нет в файле, получают значения по умолчанию.

```json
{
  "hotkey": "ctrl+shift",
  "double_hotkey": "shift",
  "double_press_window_ms": 350,
  "consume_hotkey": true,
  "ignore_injected": true,
  "log_file": "switch.log",
  "action": { "program": "stub.exe", "args": ["--log", "stub.log"], "env": {} },
  "double_action": { "program": "stub.exe", "args": ["--log", "stub.log"], "env": {} }
}
```

- `hotkey` поддерживает `Ctrl+Shift`, `lctrl+lshift+q` и подобные комбинации.
- `double_hotkey` отключается, когда передана пустая строка.
- `double_action` может быть `null`, тогда переиспользуется `action`.
- Неизвестные ключи отклоняются при загрузке, поэтому опечатки видны сразу.

**Источники раздела**
- [config.rs:41-124](file://crates/core/src/config.rs#L41-L124)

### Примеры синтаксиса `Spec`

| Выражение | Токены | Примечания |
| --- | --- | --- |
| `Ctrl+Shift` | Ctrl, Shift | Регистр не важен; `display()` нормализует |
| `lctrl+rshift` | левый Ctrl, правый Shift | Стороны сужают сопоставление |
| `win+f12` | Win, Function(12) | f1–f24 принимаются |
| `num5` | Numpad(5) | num0–num9 принимаются |
| `r` | Char('R') | Одиночная буква разбирается в заглавный символ |
| `left` | Named(Left) | Алиас именованной клавиши |
| `space` | Named(Space) | Также `spacebar` |
| `numenter` | Named(NumpadEnter) | Также `kpenter` |
| `backspace` | Named(Backspace) | Также `bs` |
| `printscreen` | Named(PrintScreen) | Также `prtsc`, `prntscrn` |

Некорректные выражения дают описательные варианты `SpecError` — например, `lq`, `lspace`, `ctrl+ctrl`, `a+b+c+d+e` и искажённые имена вроде `ctrl+shit`.

**Источники раздела**
- [hotkey.rs:64-113](file://crates/core/src/hotkey.rs#L64-L113)
- [hotkey.rs:114-149](file://crates/core/src/hotkey.rs#L114-L149)

### Подписка на `EventHandler`

Движок никогда не держит обратный вызов приложения напрямую. Вместо этого `InputBackend::listen(on_event)` получает подписку `Arc<Mutex<dyn FnMut(KeyEvent) -> Control + Send>>`. Внутри этого замыкания обычно:

1. Передают событие экземпляру `Engine`, собранному из `Config::rules()`, и читают обратно `Outcome`.
2. Возвращают `Control::Stop`, когда сессию пора закончить (например, по команде выхода).
3. Иначе пропускают или отбрасывают клавишу согласно `outcome.consume` и запускают действие, если `outcome.fires` непустой.

`Engine` строят вызовом `Engine::new(rules, ignore_injected)`; слушатель же зовёт `Engine::with_caps(rules, ignore_injected, Config::caps_switch())`, потому что `new` оставляет обработку Caps Lock выключенной. Итоговый `Outcome.fires` отдаёт объект `Fire`, который потребляют `action::describe` и `action::run`.

**Источники раздела**
- [input.rs:21-52](file://crates/core/src/input.rs#L21-L52)
- [engine.rs:199-226](file://crates/core/src/engine.rs#L199-L226)
- [action.rs:69-104](file://crates/core/src/action.rs#L69-L104)

### Связи между модулями

```mermaid
graph TB
    Config["Config<br/>config.rs"] --> Rules["Vec&lt;Rule&gt;<br/>config::rules()"]
    Rules --> Engine["Engine<br/>engine.rs"]
    Config --> Validate["validate()<br/>предупреждения"]
    Config --> Resolve["resolve()<br/>config.rs locate/load"]
    Engine --> Outcome["Outcome<br/>engine.rs"]
    Outcome --> Consumer["action::describe + action::run"]
    Outcome -.->|"флаг consume"| Listener["подписчик InputBackend"]
    Recode["recode<br/>recode.rs"] -.->|"замена символов"| Consumer
    Journal["Journal<br/>journal.rs"] -.->|"контрольный журнал"| Listener
```

**Источники диаграммы**
- [config.rs:173-425](file://crates/core/src/config.rs#L173-L425)
- [engine.rs:92-197](file://crates/core/src/engine.rs#L92-L197)
- [action.rs:69-104](file://crates/core/src/action.rs#L69-L104)

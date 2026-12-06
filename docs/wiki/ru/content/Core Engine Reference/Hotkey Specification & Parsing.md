# Спецификация хоткеев и её разбор

<cite>
**Файлы, на которые ссылается этот документ**
- [hotkey.rs](file://crates/core/src/hotkey.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [lib.rs](file://crates/core/src/lib.rs)
</cite>

## Содержание
1. [Введение](#введение)
2. [Структура проекта](#структура-проекта)
3. [Основные компоненты](#основные-компоненты)
4. [Обзор архитектуры](#обзор-архитектуры)
5. [Детальный разбор компонентов](#детальный-разбор-компонентов)
6. [Анализ зависимостей](#анализ-зависимостей)
7. [Соображения по производительности](#соображения-по-производительности)
8. [Руководство по устранению неполадок](#руководство-по-устранению-неполадок)
9. [Заключение](#заключение)

## Введение

Подсистема спецификации хоткеев задаёт платформенно-независимое описание комбинаций клавиш и даёт короткий человекочитаемый текстовый синтаксис, который использует конфигурация. Она разделяет три заботы:

- **Символьные клавиши** — `KeyId` представляет логическую клавишу: Ctrl, Shift, Alt, Win, вводимый символ, цифру, функциональную клавишу, клавишу Numpad или именованную физическую клавишу.
- **Физическая привязка** — `PhysicalKey` соединяет `KeyId` со `Side`, различая левую, правую или неуказанную сторону модификатора, чтобы обработка событий умела их разделять.
- **Синтаксис спецификации** — `Spec` разбирает строки вида `Ctrl+Shift+a` в упорядоченный список токенов, отвергает некорректный ввод через `SpecError` и предоставляет методы совпадения, по которым движок решает, когда правило срабатывает.

Этот слой намеренно свободен от деталей операционной системы. Слой Windows привязывает физические коды клавиатуры (Win32 `VK_*`) к значениям `PhysicalKey`, тогда как движок потребляет только абстрактные типы, экспортируемые этим модулем.

## Структура проекта

Подсистема целиком живёт в одном файле, который крейт core ре-экспортирует наружу:

| Путь | Ответственность |
|---|---|
| `crates/core/src/hotkey.rs` | Идентификаторы клавиш, физическая клавиша, сторона, токен, парсер спецификации и типы ошибок |
| `crates/core/src/lib.rs` | Публичный `pub use` типов `KeyId`, `PhysicalKey`, `Side`, `Spec` и `SpecError` |
| `crates/core/src/engine.rs` | Потребляет `Spec` при построении экземпляров `Rule` и при работе логики совпадения |

```mermaid
graph TB
    subgraph "Слой хоткеев"
        HOTKEY["hotkey.rs"]
    end
    subgraph "Крейт core"
        LIB["lib.rs<br/>публичные ре-экспорты"]
        ENGINE["engine.rs<br/>Rule / Engine"]
    end
    subgraph "Слой Windows"
        VK["vk.rs<br/>сопоставляет VK_* с PhysicalKey"]
    end
    VK --> HOTKEY
    HOTKEY --> LIB
    LIB --> ENGINE
```

**Источники диаграммы**
- [hotkey.rs:1-40](file://crates/core/src/hotkey.rs#L1-L40)
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [engine.rs:1-20](file://crates/core/src/engine.rs#L1-L20)

**Источники раздела**
- [hotkey.rs:1-40](file://crates/core/src/hotkey.rs#L1-L40)
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)

## Основные компоненты

Подсистема экспортирует пять публичных типов и одну вспомогательную константу:

| Тип | Назначение |
|---|---|
| `KeyId` | Логическая идентичность клавиши: модификаторы, символы, цифры, функциональные клавиши, клавиши Numpad и именованные клавиши |
| `NamedKey` | Конкретные имена, не являющиеся ни модификаторами, ни вводимыми символами: Space, Enter, Tab, Escape, Backspace, Delete, Insert, Home, End, PageUp, PageDown, стрелки, пунктуация, CapsLock, PrintScreen, Menu и NumpadEnter |
| `PhysicalKey` | Пара `KeyId` и `Side`; реализует `Ord`, чтобы события можно было сортировать детерминированно |
| `Side` | Уточнение расположения модификатора: Left, Right или Any |
| `Spec` | Разобранное представление строки комбинации из конфигурации, включая токены и исходный сырой текст |
| `SpecError` | Ошибки проверки для вызывающего кода: неизвестный токен, дубликат, превышение длины и некорректное использование префикса стороны |

`Token` — внутреннее промежуточное представление, возникающее при разборе; он хранит один `KeyId` вместе с его `Side`.

**Источники раздела**
- [hotkey.rs:1-12](file://crates/core/src/hotkey.rs#L1-L12)
- [hotkey.rs:14-43](file://crates/core/src/hotkey.rs#L14-L43)
- [hotkey.rs:45-53](file://crates/core/src/hotkey.rs#L45-L53)
- [hotkey.rs:55-77](file://crates/core/src/hotkey.rs#L55-L77)
- [hotkey.rs:223-240](file://crates/core/src/hotkey.rs#L223-L240)
- [hotkey.rs:242-266](file://crates/core/src/hotkey.rs#L242-L266)
- [hotkey.rs:268-294](file://crates/core/src/hotkey.rs#L268-L294)

## Обзор архитектуры

В рантайме конфигурация даёт последовательность значений `Spec`. Каждая `Spec` попадает в `Rule`, а `Engine::on_key` повторно проверяет, удовлетворяют ли входящие `KeyEvent` этим спецификациям. Следующая диаграмма показывает путь разбора и потребления между двумя модулями.

```mermaid
sequenceDiagram
    participant Config as "разбор конфигурации"
    participant Spec as "hotkey::Spec::parse"
    participant Token as "parse_token"
    participant KeyId as "KeyId::parse"
    participant Named as "NamedKey::name"
    participant Rule as "engine::Rule"
    participant Engine as "engine::Engine"

    Config->>Spec: parse("Ctrl+Shift+a")
    Spec->>Token: разделить по "+" и обработать каждую часть
    Token->>KeyId: разрешить модификатор, цифру, F-клавишу, numpad или именованную клавишу
    KeyId-->>Token: вариант KeyId
    Token-->>Spec: Token { id, side }
    Spec-->>Config: Result<Spec, SpecError>
    Config->>Rule: Rule { kind, spec, press_count, window_ms, consume }
    Rule->>Engine: rules() -> &[Rule]
    Engine->>Spec: completes(held, current_key)
    Engine->>Spec: accepts(key)
    Engine->>Spec: display()
    Engine-->>Config: Outcome { fires, consume }
```

**Источники диаграммы**
- [hotkey.rs:296-324](file://crates/core/src/hotkey.rs#L296-L324)
- [hotkey.rs:326-365](file://crates/core/src/hotkey.rs#L326-L365)
- [engine.rs:24-35](file://crates/core/src/engine.rs#L24-L35)
- [engine.rs:90-220](file://crates/core/src/engine.rs#L90-L220)

## Детальный разбор компонентов

### Варианты `KeyId`

`KeyId` — центральная абстракция. Для каждого варианта выведены `Debug`, `Clone`, `Copy`, `PartialEq`, `Eq`, `Hash`, `PartialOrd` и `Ord`, поэтому идентификаторы сравнимы и пригодны для хеш-коллекций.

| Вариант | Форма | Смысл | Примеры разбираемых токенов |
|---|---|---|---|
| `Ctrl` | unit | Модификатор Control | `ctrl`, `control` |
| `Shift` | unit | Модификатор Shift | `shift` |
| `Alt` | unit | Модификатор Alt/Option | `alt`, `option` |
| `Win` | unit | Модификатор Windows/Super/Meta/Cmd | `win`, `windows`, `super`, `meta`, `cmd` |
| `Char(char)` | одна заглавная ASCII-буква | Символ, получаемый вводом | `a` → `Char('A')` |
| `Digit(u8)` | `0–9` | Клавиша с цифрой | `5` → `Digit(5)` |
| `Function(u8)` | `1–24` | Диапазон функциональных клавиш | `f13` → `Function(13)` |
| `Numpad(u8)` | `0–9` | Диапазон цифр на Numpad | `num5` → `Numpad(5)` |
| `Named(NamedKey)` | именованное перечисление | Физическая клавиша без символьного смысла | `space`, `enter`, `pgup` |

#### Различие модификаторов: `is_modifier()`

`is_modifier()` возвращает true только для четырёх классических клавиатурных модификаторов:

| Клавиша | Возвращает |
|---|---|
| `KeyId::Ctrl` | `true` |
| `KeyId::Shift` | `true` |
| `KeyId::Alt` | `true` |
| `KeyId::Win` | `true` |
| `KeyId::Char(...)` | `false` |
| `KeyId::Digit(...)` | `false` |
| `KeyId::Function(...)` | `false` |
| `KeyId::Numpad(...)` | `false` |
| `KeyId::Named(...)` | `false` |

Это различие влияет на несколько поведений:

- `completes()` считает удерживаемые значения `KeyId`, у которых результат `is_modifier()` отличается от принимаемых спецификацией, лишним модификатором, из-за чего комбинация не срабатывает.
- Проверка префикса стороны отвергает `lctrl`, `lshift`, `lalt`, `lwin`, но допускает `lctrl+lalt+q`.
- Вывод `Display` нормализует имена через `name()`.

#### Отрисовка для вывода: `name()`

`name()` формирует каждый вариант для вывода пользователю:

| Входной вариант | Итоговая строка |
|---|---|
| `Ctrl` | `Ctrl` |
| `Shift` | `Shift` |
| `Alt` | `Alt` |
| `Win` | `Win` |
| `Char(c)` | Один символ в верхнем регистре |
| `Digit(n)` | Строка с десятичной цифрой |
| `Function(n)` | `F` и число |
| `Numpad(n)` | `Num` и число |
| `Named(n)` | Делегирует `NamedKey::name()` |

Например, `Char('a')` отображается как `A`, `Function(13)` — как `F13`, а `Numpad(5)` — как `Num5`.

#### Соответствие токена варианту: `parse()`

`KeyId::parse()` перед классификацией выполняет нормализацию без учёта регистра:

1. Обрезать пробелы и перевести весь токен в нижний регистр.
2. Вернуть `None` для пустого входа.
3. Если осталась ровно одна ASCII-буква, перевести её в верхний регистр и вернуть `Char`.
4. Если осталась ровно одна ASCII-цифра, вернуть `Digit`.
5. Если есть префикс `f` и остаток разбирается как `1..=24`, вернуть `Function`.
6. Если есть префикс `num` и остаток разбирается как `0..=9`, вернуть `Numpad`.
7. Иначе сопоставить литеральные алиасы:
   - `ctrl`, `control` → `Ctrl`
   - `shift` → `Shift`
   - `alt`, `option` → `Alt`
   - `win`, `windows`, `super`, `meta`, `cmd` → `Win`
   - иначе делегировать `parse_named()` для вариантов `NamedKey`.

Среди алиасов, задокументированных в сообщении об ошибке и в тестах, обе формы Control, семантика Option вместо Alt и несколько равнозначных имён Windows.

```mermaid
flowchart TD
    Start(["KeyId::parse(raw)"]) --> Lower["обрезать пробелы, нижний регистр"]
    Lower --> Empty{"пусто?"}
    Empty -->|Yes| None(["вернуть None"])
    Empty -->|No| OneChar{"ровно один символ?"}
    OneChar -->|Yes| Letter{"буква ASCII?"}
    Letter -->|Yes| Char(["вернуть KeyId::Char(uppercase)"])
    Letter -->|No| DigitCheck{"цифра ASCII?"}
    DigitCheck -->|Yes| D([вернуть KeyId::Digit])
    DigitCheck -->|No| Next
    OneChar -->|No| FunctionPrefix{"начинается с 'f'?"}
    FunctionPrefix -->|Yes| FunctionRange{"число в 1..=24?"}
    FunctionRange -->|Yes| F([вернуть KeyId::Function])
    FunctionRange -->|No| NumpadPrefix
    FunctionPrefix -->|No| NumpadPrefix{"начинается с 'num'?"}
    NumpadPrefix -->|Yes| NumpadRange{"число 0..=9?"}
    NumpadRange -->|Yes| NP([вернуть KeyId::Numpad])
    NumpadRange -->|No| LiteralMatch
    NumpadPrefix -->|No| LiteralMatch{"алиас модификатора?"}
    LiteralMatch -->|Yes| Mod(["вернуть Ctrl/Shift/Alt/Win"])
    LiteralMatch -->|No| NamedLookup["искать NamedKey"]
    NamedLookup --> NamedFound{"найдено?"}
    NamedFound -->|Yes| NamedOut([вернуть KeyId::Named])
    NamedFound -->|No| None
```

**Источники диаграммы**
- [hotkey.rs:84-124](file://crates/core/src/hotkey.rs#L84-L124)

**Источники раздела**
- [hotkey.rs:55-77](file://crates/core/src/hotkey.rs#L55-L77)
- [hotkey.rs:79-82](file://crates/core/src/hotkey.rs#L79-L82)
- [hotkey.rs:84-124](file://crates/core/src/hotkey.rs#L84-L124)

### Варианты `NamedKey` и известные имена

`NamedKey` перечисляет физические клавиши, которые напрямую не соответствуют буквам или цифрам. Его метод `name()` возвращает каноническую форму отображения.

| Вариант перечисления | Каноническое имя |
|---|---|
| `Space` | `Space` |
| `Enter` | `Enter` |
| `Tab` | `Tab` |
| `Escape` | `Esc` |
| `Backspace` | `Backspace` |
| `Delete` | `Del` |
| `Insert` | `Ins` |
| `Home` | `Home` |
| `End` | `End` |
| `PageUp` | `PgUp` |
| `PageDown` | `PgDn` |
| `Up` | `Up` |
| `Down` | `Down` |
| `Left` | `Left` |
| `Right` | `Right` |
| `Minus` | `-` |
| `Equals` | `=` |
| `LeftBracket` | `[` |
| `RightBracket` | `]` |
| `Backslash` | `\` |
| `Semicolon` | `;` |
| `Quote` | `'` |
| `Comma` | `,` |
| `Period` | `.` |
| `Slash` | `/` |
| `Grave` | `` ` `` |
| `CapsLock` | `CapsLock` |
| `PrintScreen` | `PrtSc` |
| `Menu` | `Apps` |
| `NumpadEnter` | `NumEnter` |

Входные алиасы разрешительнее канонических имён:

| Каноническое имя | Принимаемые формы ввода |
|---|---|
| `Space` | `space`, `spacebar` |
| `Enter` | `enter`, `return` |
| `Tab` | `tab` |
| `Escape` | `esc`, `escape` |
| `Backspace` | `backspace`, `bs` |
| `Delete` | `del`, `delete` |
| `Insert` | `ins`, `insert` |
| `Home` | `home` |
| `End` | `end` |
| `PageUp` | `pgup`, `pageup` |
| `PageDown` | `pgdn`, `pagedn`, `pagedown` |
| `Up` | `up` |
| `Down` | `down` |
| `Left` | `left` |
| `Right` | `right` |
| `Minus` | `minus`, `-` |
| `Equals` | `equals`, `=` |
| `LeftBracket` | `[`, `leftbracket`, `bracketleft` |
| `RightBracket` | `]`, `rightbracket`, `bracketright` |
| `Backslash` | `\`, `backslash` |
| `Semicolon` | `;`, `semicolon` |
| `Quote` | `'`, `quote`, `apostrophe` |
| `Comma` | `,`, `comma` |
| `Period` | `.`, `period`, `dot` |
| `Slash` | `/`, `slash` |
| `Grave` | `` ` ``, `grave`, `backtick` |
| `CapsLock` | `capslock`, `caps` |
| `PrintScreen` | `printscreen`, `prtsc`, `prntscrn` |
| `Menu` | `apps`, `menu` |
| `NumpadEnter` | `numenter`, `kpenter` |

`known_names()` публикует компактный сводный массив, а не каждый отдельный алиас. В него входят диапазоны букв (`a-z`), цифр (`0-9`), функциональных клавиш (`f1-f24`) и цифр Numpad (`num0-num9`), а затем перечисляются часто записываемые имена: `ctrl`, `shift`, `alt`, `win`, `space`, `enter`, `numenter`, `tab`, `esc`, `backspace`, `delete`, `insert`, `home`, `end`, `pgup`, `pgdn`, `up`, `down`, `left`, `right`, `minus`, `equals`, `[`, `]`, `\`, `;`, `'`, `,`, `.`, `/`, `` ` ``, `capslock`, `printscreen` и `apps`.

Заметим, что сводка известных имён немного отличается от полного набора алиасов. Например, `return`, `bs`, `spacebar`, `del`, `ins`, `pageup`, `pagedn`, `pagedown`, `leftbracket`, `bracketleft`, `rightbracket`, `bracketright`, `backslash`, `semicolon`, `quote`, `apostrophe`, `period`, `dot`, `slash`, `grave`, `backtick`, `caps`, `prtsc`, `prntscrn`, `menu`, `kpenter`, а также Windows-алиасы `windows`, `super`, `meta`, `cmd` поддерживаются при разборе, хотя по отдельности в сводном массиве не перечислены.

```mermaid
classDiagram
    class KeyId {
        +Ctrl
        +Shift
        +Alt
        +Win
        +Char(char)
        +Digit(u8)
        +Function(u8)
        +Numpad(u8)
        +Named(NamedKey)
        +is_modifier() bool
        +name() String
        +parse(raw) Option
        +known_names() ~static&str[]
    }
    class NamedKey {
        +Space
        +Enter
        +Tab
        +Escape
        +Backspace
        +Delete
        +Insert
        +Home
        +End
        +PageUp
        +PageDown
        +Up
        +Down
        +Left
        +Right
        +Minus
        +Equals
        +LeftBracket
        +RightBracket
        +Backslash
        +Semicolon
        +Quote
        +Comma
        +Period
        +Slash
        +Grave
        +CapsLock
        +PrintScreen
        +Menu
        +NumpadEnter
        +name() static str
    }
    class PhysicalKey {
        +id KeyId
        +side Side
        +new(id, side) PhysicalKey
        +display() String
    }
    class Side {
        +Left
        +Right
        +Any
        +is_exact() bool
    }
    class Spec {
        +tokens Vec~Token~
        +raw String
        +parse(raw) Result
        +completes(held, completing) bool
        +accepts(key) bool
        +same_keys(a, b) bool
        +display() String
    }
    class Token {
        +id KeyId
        +side Side
        +matches(key) bool
        +display() String
    }
    PhysicalKey --> KeyId : "содержит"
    PhysicalKey --> Side : "содержит"
    KeyId --> NamedKey : "оборачивает"
    Token --> KeyId : "ссылается"
    Token --> Side : "ссылается"
    Spec --> Token : "содержит много"
```

**Источники диаграммы**
- [hotkey.rs:55-77](file://crates/core/src/hotkey.rs#L55-L77)
- [hotkey.rs:201-219](file://crates/core/src/hotkey.rs#L201-L219)
- [hotkey.rs:223-240](file://crates/core/src/hotkey.rs#L223-L240)
- [hotkey.rs:242-266](file://crates/core/src/hotkey.rs#L242-L266)
- [hotkey.rs:268-294](file://crates/core/src/hotkey.rs#L268-L294)
- [hotkey.rs:296-324](file://crates/core/src/hotkey.rs#L296-L324)

**Источники раздела**
- [hotkey.rs:14-43](file://crates/core/src/hotkey.rs#L14-L43)
- [hotkey.rs:126-199](file://crates/core/src/hotkey.rs#L126-L199)
- [hotkey.rs:201-219](file://crates/core/src/hotkey.rs#L201-L219)
- [hotkey.rs:126-199](file://crates/core/src/hotkey.rs#L126-L199)

### `PhysicalKey` и упорядочивание

`PhysicalKey` оборачивает `KeyId` вместе со `Side`. Поскольку оба поля выводят `Ord`, сортировка сначала сравнивает идентификатор и только затем порядок сторон: `Left < Right < Any`. Итоговый `Ordering` поэтому трактует неуказанную сторону как большую по сравнению с любой явно выбранной, что даёт детерминированные результаты сравнения, когда события приходят с разных физических клавиш.

Такое упорядочивание поддерживает:

- Согласованный учёт истории нажатых клавиш внутри движка.
- Детерминированные сравнения равенства и содержания.
- Стабильный порядок событий, когда удерживается несколько клавиш.

`PhysicalKey::display()` добавляет нужный префикс стороны:

| `Side` | Префикс отображения |
|---|---|
| `Left` | `L` |
| `Right` | `R` |
| `Any` | отсутствует |

Поэтому `PhysicalKey::new(Ctrl, Left).display()` даёт `LCtrl`, а `PhysicalKey::new(Shift, Any).display()` даёт `Shift`.

```mermaid
stateDiagram-v2
    [*] --> Any
    Any --> Left : "явный префикс l"
    Any --> Right : "явный префикс r"
    Left --> Left : "точное совпадение"
    Right --> Right : "точное совпадение"
    Any --> Any : "клавиша без привязки к стороне"
    Left --> Done : "is_exact = true"
    Right --> Done : "is_exact = true"
    Any --> Done : "is_exact = false"
```

**Источники диаграммы**
- [hotkey.rs:1-12](file://crates/core/src/hotkey.rs#L1-L12)
- [hotkey.rs:223-240](file://crates/core/src/hotkey.rs#L223-L240)

**Источники раздела**
- [hotkey.rs:223-240](file://crates/core/src/hotkey.rs#L223-L240)
- [hotkey.rs:1-12](file://crates/core/src/hotkey.rs#L1-L12)

### `Side` и точность

`Side` различает физическое расположение модификатора. `is_exact()` возвращает `true` только для `Left` и `Right`. Это различие важно, потому что:

- Правило, записанное как `LCtrl+Shift`, должно совпасть с левым Control плюс любым Shift, но не обязательно наоборот, если обе стороны не указаны.
- Метод `Token::matches()` принимает любую сторону, когда `Side` токена равна `Any`, и сужается до точной физической стороны во всех остальных случаях.

Примеры, проверенные тестами:

| Правило | Удерживается | Текущая клавиша | Совпадение? |
|---|---|---|---|
| `LCtrl+Shift` | `Lctrl`, `Lshift` | `Lshift` | Да |
| `LCtrl+Shift` | `Lctrl`, `Rshift` | `Lshift` | Да |
| `LCtrl+Shift` | `Lctrl`, `Lshift` | `Q` | Нет |
| `Lctrl` | `Lctrl` | `Lctrl` | Да |
| `Lctrl` | `Rctrl` | `Rctrl` | Нет |
| `Ctrl` | `Lctrl` | `Lctrl` | Да |
| `Ctrl` | `Rctrl` | `Rctrl` | Да |

**Источники раздела**
- [hotkey.rs:1-12](file://crates/core/src/hotkey.rs#L1-L12)
- [hotkey.rs:242-266](file://crates/core/src/hotkey.rs#L242-L266)
- [hotkey.rs:505-550](file://crates/core/src/hotkey.rs#L505-L550)

### Синтаксис спецификации и `Spec::parse`

`Spec::parse(raw)` превращает строку комбинации в проверенные токены и хранит и разобранную структуру, и исходный текст.

#### Разделение и нормализация

1. Разделить вход по `+`.
2. Обрезать пробелы в каждом сегменте.
3. Отбросить пустые сегменты.
4. Соблюдать `MAX_TOKENS` перед добавлением каждого токена.

#### Разбор токена

Каждый сегмент проходит через `parse_token`:

1. Перевести весь сегмент в нижний регистр.
2. Заметить ведущий байт `l` или `r` и записать его как `Side::Left` или `Side::Right`.
3. Если префикс стороны замечен, оставшееся имя обязано быть длиннее одного символа и не должно быть буквально `left` или `right`.
4. Попробовать разрешить через `KeyId::parse(rest)`.
5. Отвергнуть префикс стороны, если разрешённая клавиша не модификатор, выдав `SideOnNonModifier`.
6. Принять комбинации сторон модификаторов вида `lctrl`, `rshift` и `lctrl+lalt+q`.
7. Иначе вернуться к разрешению всего сегмента в нижнем регистре без префикса стороны.
8. Выдать `Unknown`, если не разрешилось ничего.

#### Проверка дубликатов

После добавления токена парсер сравнивает его со всеми ранее добавленными. Равенство учитывает и `KeyId`, и `Side`, поэтому `ctrl+ctrl` отвергается как дубликат, а `lctrl+rctrl` корректен, потому что стороны различаются.

#### Семантика порядка и завершённости

Хотя токены остаются в заданном конфигурацией порядке, смысловая завершённость такого порядка не требует. `completes()` проверяет, что:

- Текущая нажатая клавиша совпадает с одним из токенов.
- Каждый другой токен тоже встречается среди удерживаемых клавиш после удаления завершающей.
- Среди удерживаемых нет лишнего модификатора, которого нет в правиле.

```mermaid
flowchart TD
    Start(["Spec::parse(raw)"]) --> Split["разделить по '+'"]
    Split --> Loop{"есть ещё сегменты?"}
    Loop -->|Yes| CheckLen{"уже >= MAX_TOKENS?"}
    CheckLen -->|Yes| TooLong(["Err SpecError::TooLong"])
    CheckLen -->|No| ParseToken["parse_token(segment)"]
    ParseToken --> TokenOk{"разбор успешен?"}
    TokenOk -->|No| MapError["преобразовать в Unknown или SideOnNonModifier"]
    TokenOk -->|Yes| Push["добавить токен"]
    Push --> DupCheck{"токен повторяет предыдущий?"}
    DupCheck -->|Yes| DupErr(["Err SpecError::Duplicate"])
    DupCheck -->|No| Loop
    Loop -->|No| EmptyCheck{"есть токены?"}
    EmptyCheck -->|Yes| Ok(["Ok Spec { tokens, raw }"])
    EmptyCheck -->|No| EmptyErr(["Err SpecError::Empty"])
```

**Источники диаграммы**
- [hotkey.rs:296-324](file://crates/core/src/hotkey.rs#L296-L324)
- [hotkey.rs:367-416](file://crates/core/src/hotkey.rs#L367-L416)

#### Конкретные примеры

| Строка спецификации | Разобранные токены | Замечания |
|---|---|---|
| `Ctrl+Shift+a` | `Ctrl`, `Shift`, `Char(A)` | Одиночная буква нормализуется в верхний регистр |
| `Alt+F7` | `Alt`, `Function(7)` | Диапазон функциональных клавиш ограничен `1..=24` |
| `Num1` | `Numpad(1)` | Принимаются только `num0` … `num9` |
| `Win+d` | `Win`, `Char(D)` | Принимаются несколько равнозначных имён Windows |
| `Space` | `Named(Space)` | Именованная клавиша без модификаторов |
| `lctrl+rshift` | `Ctrl(Left)`, `Shift(Right)` | Префиксы сторон разрешены только модификаторам |
| `lctrl+lalt+q` | `Ctrl(Left)`, `Alt(Left)`, `Char(Q)` | Трёхтокенная комбинация |
| `Win+F12` | `Win`, `Function(12)` | Подтверждено тестовыми проверками |

**Источники раздела**
- [hotkey.rs:296-324](file://crates/core/src/hotkey.rs#L296-L324)
- [hotkey.rs:367-416](file://crates/core/src/hotkey.rs#L367-L416)
- [hotkey.rs:451-460](file://crates/core/src/hotkey.rs#L451-L460)

### Как `Spec` попадает в движок

Код движка импортирует `Spec` и `PhysicalKey`, а затем строит объекты `Rule`, несущие разобранную спецификацию. Жизненный цикл такой:

1. Конфигурация даёт `Rule { kind, spec, press_count, window_ms, consume }`.
2. `Engine::new(rules, ignore_injected)` сохраняет список правил вместе с буферами состояния.
3. `on_key()` обрабатывает каждый `KeyEvent`:
   - Пропускает внедрённые события согласно конфигурации.
   - Сбрасывает взведённое и эпизодное состояние после `STALE_GAP_MS`.
   - Отпускание клавиши обрабатывает, помечая соответствующую удерживаемую клавишу потреблённой, когда это применимо; если после удаления из `held` зажатых не осталось, одиночные правила с целым неиспорченным эпизодом выдают `Fire`, эпизоды сбрасываются.
   - Игнорирует автоповторы нажатий сверх изначально зафиксированного удержания.
   - Разоружает слоты двойного хоткея, когда любая несовпавшая клавиша нарушает непрерывность; для одиночных правил та же клавиша портит серию флагом `foreign` до полного отпускания.
   - Для одиночного правила обновляет эпизод через `rule.spec.accepts(key)` и полноту собранной группы; на нажатии оно не срабатывает.
   - Для двойного правила проверяет `rule.spec.completes(&pressed, key)`.
   - При успехе двойного совпадения выдаёт `Fire` с `spec.display()`, списком удерживаемых `PhysicalKey` и отметкой времени (у одиночного правила клавиши к срабатыванию уже отпущены).
   - Ставит `consume`, если двойное правило просит скрыть внедрение; одиночное скрыть нажатия уже не может.

```mermaid
sequenceDiagram
    participant Event as "KeyEvent"
    participant Engine as "Engine::on_key"
    participant Spec as "Spec"
    participant Rule as "Rule"
    participant Fire as "Fire"

    Event->>Engine: KeyEvent { key, down, at_ms }
    Engine->>Engine: проверка устаревания и сброс
    alt отпускание клавиши
        Engine->>Engine: пометить consume удерживаемой клавиши
        Engine->>Engine: held пуст ⇒ одиночные правила<br/>с целым эпизодом выдают Fire
    else нажатие клавиши
        Engine->>Engine: обновить список удерживаемых
        Engine->>Spec: accepts(key)
        Engine->>Engine: обновить эпизод одиночного правила
        Engine->>Spec: completes(pressed, key) для двойных правил
        Spec-->>Engine: результат завершённости
        alt завершено (двойное правило)
            Engine->>Fire: собрать Fire { kind, spec, keys, at_ms }
            alt rule.consume
                Engine->>Engine: пометить клавишу скрытой
            end
        end
    end
    Engine-->>Event: Outcome { fires, consume }
```

**Источники диаграммы**
- [engine.rs:24-35](file://crates/core/src/engine.rs#L24-L35)
- [engine.rs:90-220](file://crates/core/src/engine.rs#L90-L220)
- [engine.rs:1-8](file://crates/core/src/engine.rs#L1-L8)

**Источники раздела**
- [engine.rs:1-8](file://crates/core/src/engine.rs#L1-L8)
- [engine.rs:24-35](file://crates/core/src/engine.rs#L24-L35)
- [engine.rs:90-220](file://crates/core/src/engine.rs#L90-L220)

## Анализ зависимостей

Направление зависимостей намеренно узкое:

- `hotkey.rs` зависит только от стандартных библиотечных средств форматирования.
- `lib.rs` ре-экспортирует публичную поверхность hotkey рядом с модулями engine, config, input, action, journal, recode и clipboard.
- `engine.rs` зависит на `hotkey::{PhysicalKey, Spec}` и `input::KeyEvent`.

Циклических зависимостей между этими тремя модулями нет. Платформенный слой Windows поставляет значения `PhysicalKey`, но от поведения разбора не зависит.

```mermaid
graph LR
    HOT["hotkey.rs"]
    LIB["lib.rs"]
    ENG["engine.rs"]
    WIN["слой Windows vk"]
    IO["input.rs"]

    HOT --> LIB
    HOT -.re-export.-> LIB
    LIB --> ENG
    ENG --> HOT
    ENG --> IO
    WIN --> HOT
```

**Источники диаграммы**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [engine.rs:1-8](file://crates/core/src/engine.rs#L1-L8)
- [hotkey.rs:1-4](file://crates/core/src/hotkey.rs#L1-L4)

**Источники раздела**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [engine.rs:1-8](file://crates/core/src/engine.rs#L1-L8)

## Соображения по производительности

Путь разбора маленький и линейный:

- `Spec::parse()` делает одно разделение, проверяет до `MAX_TOKENS = 4` токенов и сравнивает последний токен максимум с тремя предыдущими.
- `KeyId::parse()` завершается досрочно после просмотра одного-двух ведущих байтов и никогда не выделяет больших структур.
- `completes()` копирует вектор удерживаемых клавиш, удаляет один элемент, затем делает ограниченный обход токенов и удерживаемых клавиш. При четырёх токенах максимум стоимость константна относительно осмысленных размеров конфигурации.
- `accepts()` останавливается на первом совпавшем токене.
- `same_keys()` требует равной длины и проверки содержания, что эффективно для последовательностей из четырёх элементов, но может стать квадратичным на гипотетически больших наборах правил.
- `Spec::display()` собирает строку небольшим буфером и ставит знаки плюса только между токенами.

Возможные направления оптимизации:

- Не пересчитывать `raw.split('+').count()` при выдаче `TooLong`; переиспользовать итератор сегментов или кешировать счётчик.
- Заменить `rest.to_vec()` в `completes()` на удаление по индексу там, где это выгодно.
- Держать порядок токенов стабильным между перезагрузками, поскольку сравнения равенства учитывают порядок токенов.

[Источники не нужны: раздел даёт общие рекомендации, опирающиеся на наблюдаемые алгоритмические границы]

## Руководство по устранению неполадок

### Поверхность ошибок

| Симптом у пользователя | Вероятная причина | Какая ошибка получается |
|---|---|---|
| Пустая комбинация или только пробелы | Пустой вход | `SpecError::Empty` |
| Опечатка вроде `shit` вместо `shift` | Не распознанный токен | `SpecError::Unknown { name }` |
| Запись `lq` или `lspace` | Префикс стороны на не-модификаторе | `SpecError::SideOnNonModifier(name)` |
| Запись `ctrl+ctrl` | Дублирующийся модификатор | `SpecError::Duplicate(name)` |
| Пять и более токенов в комбинации | Превышен `MAX_TOKENS` | `SpecError::TooLong(count)` |
| Комбинация молча никогда не срабатывает | Лишний удерживаемый модификатор, неверная сторона или несовпадение токена | Исключение не бросается; отлаживать через `display()` и `completes()` |

### Частые ловушки

| Ловушка | Объяснение | Рекомендация |
|---|---|---|
| `Option` против `Alt` | Пользователи macOS ждут `option`, но логическое значение — `KeyId::Alt`. Парсер принимает `alt` или `option`, поэтому работает любое написание. | Для единообразия пишите `Alt` в комментариях и логах. |
| Варианты имени Windows | Пользователь может написать `win`, `windows`, `super`, `meta` или `cmd`. Все они дают один и тот же модификатор `Win`. | Используйте `Win` ради ясности и единообразных логов. |
| Цифры против `Char` | Одиночный цифровой токен становится `KeyId::Digit`, а не `KeyId::Char`. Одиночная буква становится `KeyId::Char`. | Используйте цифры для числового поведения и буквы для поведения вводимого символа. |
| Учёт регистра у именованных клавиш | Вход переводится в нижний регистр перед поиском, но вывод `Display` сохраняет канонический регистр. | Для сохраняемых конфигураций опирайтесь на вывод `Spec::display()`. |
| Префиксы стороны у обычных клавиш | Только `Ctrl`, `Shift`, `Alt` и `Win` принимают префиксы `l`/`r`. | Для не-модификаторов пишите явные имена без префиксов. |
| Выход за диапазон функциональных клавиш | `F0` и `F25` не разбираются. | Ограничьтесь `F1` … `F24`. |
| Выход за диапазон Numpad | Распознаются только `num0` … `num9`. | Не используйте `num10` и подобное. |
| Дублирующиеся токены | Сравнение учитывает и идентификатор клавиши, и сторону, поэтому `ctrl+ctrl` падает, а `lctrl+rctrl` проходит. | Если модификатор действительно повторяется, указывайте разные стороны. |
| Ожидания относительно порядка | `Ctrl+Shift+A` и `A+Ctrl+Shift` могут описывать один и тот же набор удерживаемых клавиш, хотя заданный порядок сохраняется для обратной сборки. | Для читаемости пишите модификаторы перед завершающей клавишей. |

### Диагностика по шагам

1. Сравните сырое значение из конфигурации с выводом `Spec::display()`.
2. Убедитесь в списке токенов через разбор `rules().iter()`.
3. Проверьте, что удерживаемые физические клавиши соответствуют ожидаемым `KeyId` и `Side`.
4. Разберитесь в условиях `Spec::completes()`: обязательные клавиши присутствуют, завершающая клавиша присутствует, лишних модификаторов нет.
5. Явно проверьте ограничения сторон, сконструировав несколько показательных значений `PhysicalKey`.
6. При перезагрузке конфигурации опирайтесь на гарантию обратной сборки: сохранённая форма `display()` должна разбираться обратно в равную `Spec`.

**Источники раздела**
- [hotkey.rs:268-294](file://crates/core/src/hotkey.rs#L268-L294)
- [hotkey.rs:326-365](file://crates/core/src/hotkey.rs#L326-L365)
- [hotkey.rs:367-416](file://crates/core/src/hotkey.rs#L367-L416)
- [hotkey.rs:461-488](file://crates/core/src/hotkey.rs#L461-L488)

## Заключение

Подсистема хоткеев чисто разделяет символьную идентичность клавиши, физическую привязку клавиши и текстовый синтаксис спецификации. `KeyId` покрывает модификаторы, символы, цифры, функциональные клавиши, клавиши Numpad и именованные клавиши. `PhysicalKey` добавляет точность «лево/право», сохраняя полное упорядочение. `Spec::parse` наводит порядок в небольшой безопасной грамматике с понятными ошибками, а `Spec` предоставляет примитивы совпадения, построенные вокруг наборов удерживаемых клавиш, а не вокруг строгого порядка нажатий. Движок потребляет `Spec` через `completes()` и `accepts()` и превращает удачные совпадения в записи `Fire`. Обратная сборка через `display()` сохраняет настроенные конфигурации, уменьшая риск миграции при перезапуске программ. Пользователю стоит предпочитать канонические имена модификаторов, соблюдать ограничение на префиксы сторон, держать комбинации в пределах четырёх токенов и проверять диапазоны функциональных клавиш и Numpad, чтобы избежать ошибок разбора.

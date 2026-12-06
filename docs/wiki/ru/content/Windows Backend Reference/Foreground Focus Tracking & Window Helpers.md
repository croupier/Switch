# Отслеживание фокуса и вспомогательные оконные функции

<cite>
**Файлы, на которые ссылается этот документ**   
- [focus.rs](file://crates/win/src/focus.rs)
- [window.rs](file://crates/win/src/window.rs)
- [vk.rs](file://crates/win/src/vk.rs)
- [clipboard.rs](file://crates/win/src/clipboard.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [hotkey.rs](file://crates/core/src/hotkey.rs)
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

Крейт `windows` предоставляет три маленьких узких модуля, которые связывают независимые от платформы понятия о клавишах (из `switch-core`) с низкоуровневыми вызовами Win32. Они намеренно крошечные, чтобы каждый можно было читать, тестировать и осмыслять по отдельности:

- **`focus.rs`** — определяет, какое окно сейчас владеет фокусом клавиатуры, и решает, является ли приложение в фокусе терминалом, который нужно целиком исключить из перекодирования.
- **`window.rs`** — создаёт крошечное окно только для сообщений, выступающее владельцем буфера обмена; это убирает гонку, при которой иначе получилось бы чтение пустого буфера.
- **`vk.rs`** — отображает коды виртуальных клавиш Windows (`u32`) в независимые от платформы значения `PhysicalKey` / `KeyId` в обе стороны: декодирует входящие нажатия и кодирует исходящие инъекции событий.

Вместе они образуют половину конвейера ввода, отвечающую за осведомлённость о фокусе: до шага 0 перевода системе нужно знать, какому процессу принадлежит окно в фокусе; до инъекции замен нужно знать, как превратить логическую клавишу в физический код Windows.

## Структура проекта

Все три модуля лежат в `crates/win/src/`, рядом с низкоуровневыми модулями хука, инъекции, буфера обмена, IPC и экземпляра. Крейт win реэкспортирует только `KeyboardHook`, `WindowsBackend` и `stop_listen`; вспомогательные модули используются внутри этих компонентов.

```mermaid
graph TB
    subgraph "switch-core"
        hotkey["hotkey.rs<br/>PhysicalKey, KeyId, NamedKey"]
    end

    subgraph "crates/win/src"
        lib["lib.rs<br/>exposes KeyboardHook"]
        focus["focus.rs<br/>current(), blocked_reason()"]
        vk["vk.rs<br/>decode(), encode()"]
        window["window.rs<br/>owner(), create()"]
        clipboard["clipboard.rs<br/>full snapshot, restores buffer"]
    end

    hotkey --> focus
    hotkey --> vk
    focus --> lib
    vk --> lib
    window --> lib
    clipboard --> lib
    window -.->|"cross-reference"| clipboard
```

**Источники диаграммы**
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [focus.rs:1-10](file://crates/win/src/focus.rs#L1-L10)
- [vk.rs:1-5](file://crates/win/src/vk.rs#L1-L5)
- [window.rs:1-10](file://crates/win/src/window.rs#L1-L10)

**Источники раздела**
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Основные компоненты

### Отслеживание фокуса

`Focus { pid, process, class }` — простой переносчик данных: id процесса окна фокуса, имя процесса в нижнем регистре (путь отброшен) и исходное имя класса окна Windows. Оно нужно, чтобы решение о блокировке принималось по двум строкам, без файлов и консольного ввода-вывода — комментарий прямо отмечает, что функция выполняется в потоке низкоуровневого хука.

Решение определяют две таблицы констант:

- `CONSOLE_CLASSES`: `"CASCADIA_HOSTING_WINDOW_CLASS"`, `"PseudoConsoleWindow"`, `"ConsoleWindowClass"`. Первые две относятся к Windows Terminal / псевдоконсоли; третья покрывает классический `conhost`, когда включён legacy-режим.
- `CONSOLE_PROCESSES`: длинный список терминальных исполняемых файлов — от `alacritty.exe` до `zsh.exe`, включая оболочки, их запускатели и сами терминалы. Оба списка сравниваются регистронезависимо по ASCII и по именам без пути.

`blocked_reason(&Focus) -> Option<String>` возвращает первое совпавшее описание, например `"класс окна ConsoleWindowClass"` или `"процесс powershell.exe"`. `None` означает обычное GUI-приложение.

`current() -> Option<Focus>` выполняет цепочку запросов Win32: `GetForegroundWindow`, затем `GetWindowThreadProcessId` (id потока здесь намеренно отбрасывается — он понадобится позже только для поиска фактического дочернего поля ввода), затем `class_name(hwnd)` и `process_name(pid)`. Возвращает `None`, когда экран заблокирован или пользователь сменил контекст, — это именно безопасное поведение: переводить в таком состоянии нечего.

`process_name` открывает цель с `PROCESS_QUERY_LIMITED_INFORMATION`, вызывает `QueryFullProcessImageNameW` в буфер на 1024 wchar, безусловно закрывает дескриптор (`let _ = CloseHandle(handle);`) и берёт последний компонент пути, разрезанного по `\` и `/`. Если `OpenProcess` не удался, функция откатывается к пустой строке, а не распространяет ошибку. Этот намеренный откат важен: когда процесс запрещает доступ, безопаснее сделать вид, что процесс неизвестен, чем прерывать весь проход перевода — мы просто не можем установить, что данное конкретное окно фокуса принадлежит терминалу, поэтому обычный поток продолжается.

### Окно-владелец для буфера обмена

`window.rs` поясняет, зачем вообще нужно окно-владелец: `OpenClipboard` принимает дескриптор окна, и после `EmptyClipboard` именно это окно считается владельцем данных. Передача `NULL` заставляет Windows «привязать буфер обмена к текущей задаче», и не остаётся окна, которое получило бы `WM_DESTROYCLIPBOARD` и `WM_RENDERALLFORMATS`. Тест зафиксировал практический эффект 2026-12-05: записи проходят, но следующее чтение в том же процессе даёт пустой перечень форматов — снимок буфера обмена кажется пустым, хотя содержимое было полным. С настоящим окном-владельцем гонка исчезает.

Окно-владелец создаётся на каждый поток через `thread_local! OWNER`, живёт до выхода потока и опирается на `WNDCLASSW`, регистрируемый один раз на процесс через `OnceLock`. Имя класса — `"QEX.Switch.ClipboardOwner"`, заголовок — `"QEX Switch clipboard owner"`: видно только в инспекторе окон, но для диагностики узнаваемо достаточно. Оконная процедура просто делегирует `DefWindowProcW`; сообщения не обрабатываются и насос сообщений не крутится, потому что логика фрагмента синхронна и отложенная отрисовка не нужна.

### Отображение виртуальных кодов

`vk.rs` объявляет виртуальные константы Win32 (`VK_LSHIFT`…`VK_APPS`, `VK_RETURN`) и таблицу `EXTENDED_VKS`, которая определяет расширенные клавиши для `SendInput`. Правые модификаторы плюс блок навигации требуют флага расширения, иначе приложение получит основной Enter вместо Enter с цифровой клавиатуры.

`is_extended(vk)` ищет по таблице. `decode(vk, extended) -> Option<PhysicalKey>` проходит match по диапазонам и константам: блок модификаторов (`VK_*`), буквенный диапазон `0x41..=0x5A`, диапазон цифр `0x30..=0x39`, функциональный диапазон `0x70..=0x87`, диапазон цифровой клавиатуры `0x60..=0x69`, и наконец `named_from_vk` для всего остального. `encode(key) -> Option<(u32, bool)>` строит обратное отображение через `vk_from_named`, включая разрешение стороны для модификаторов и нормализацию букв к верхнему ASCII-регистру.

**Источники раздела**
- [focus.rs:1-120](file://crates/win/src/focus.rs#L1-L120)
- [window.rs:1-115](file://crates/win/src/window.rs#L1-L115)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

## Обзор архитектуры

Три модуля соединяют независимую от платформы модель `PhysicalKey` из `hotkey.rs` с Win32 в противоположных направлениях: `decode` превращает сырые аппаратные сообщения в общую модель, а `encode` — общую модель обратно в скан-коды Win32 для `SendInput`. `focus` и `window` дают состояние окружающего окружения, которое запрашивает остальная часть конвейера.

```mermaid
sequenceDiagram
    participant HW as "Windows keyboard hook"
    participant VK as "vk::decode"
    participant F as "focus::current"
    participant W as "window::owner"
    participant CB as "clipboard"

    HW->>F: GetForegroundWindow / GetWindowThreadProcessId
    F-->>HW: Focus {pid, process, class}
    HW->>F: blocked_reason(Focus)
    F-->>HW: None | Some(desc)
    Note over F: Terminal? Skip translation entirely.
    HW->>VK: decode(vk, extended)
    VK-->>HW: PhysicalKey {KeyId, Side}
    HW->>W: owner() for clipboard ops
    W-->>HW: HWND_MESSAGE owner window
    HW->>CB: open + snapshot + restore
    CB-->>HW: backup replaced
```

**Источники диаграммы**
- [focus.rs:100-175](file://crates/win/src/focus.rs#L100-L175)
- [vk.rs:37-72](file://crates/win/src/vk.rs#L37-L72)
- [window.rs:60-115](file://crates/win/src/window.rs#L60-L115)

## Подробный анализ компонентов

### Анализ focus.rs

Шапка модуля прямо формулирует требование гейта: перевод выделенного текста работает через `Ctrl+C` / `Ctrl+V`, но в терминале `Ctrl+C` убивает процесс в фокусе и ничего не копирует. Поэтому, если фокус на терминальном окне, система должна вести себя так, будто её вовсе нет — не прятать клавиши и не запускать действие.

#### Модель данных

```mermaid
classDiagram
    class Focus {
        +u32 pid
        +String process
        +String class
    }

    class CONSOLE_CLASSES {
        <<constant>>
        "CASCADIA_HOSTING_WINDOW_CLASS"
        "PseudoConsoleWindow"
        "ConsoleWindowClass"
    }

    class CONSOLE_PROCESSES {
        <<constant>>
        "alacritty.exe" ... "zsh.exe"
    }

    class BlockedReason {
        +Option~String~ blocked_reason(focus)
        +Option~Focus~ current()
        +String class_name(hwnd)
        +String process_name(pid)
    }

    Focus <.. BlockedReason : input
    CONSOLE_CLASSES <.. BlockedReason : compare
    CONSOLE_PROCESSES <.. BlockedReason : compare
```

**Источники диаграммы**
- [focus.rs:27-95](file://crates/win/src/focus.rs#L27-L95)

#### Логика решения о блокировке

```mermaid
flowchart TD
    Start(["blocked_reason(Focus)"]) --> CheckClass{"Class in CONSOLE_CLASSES?"}
    CheckClass -->|Yes| ClassBlocked["Return Some(\"класс окна {...}\")"]
    CheckClass -->|No| CheckProc{"Process in CONSOLE_PROCESSES?"}
    CheckProc -->|Yes| ProcBlocked["Return Some(\"процесс {...}\")"]
    CheckProc -->|No| Allowed["Return None"]
    ClassBlocked --> End(["Decision made"])
    ProcBlocked --> End
    Allowed --> End
```

**Источники диаграммы**
- [focus.rs:97-112](file://crates/win/src/focus.rs#L97-L112)

#### Конвейер current()

`current()` возвращает `None`, когда экран заблокирован или пользователь сменил контекст, потому что `GetForegroundWindow()` в таких состояниях отдаёт некорректный дескриптор. Когда фокус всё же получен, имя класса доступно всегда (исторический предел Win32 в 256 элементов — максимум, который записывается), но имя процесса может оказаться пустым, если `OpenProcess` запрещён — это ровно путь «отказ в доступе», о котором говорилось выше.

```mermaid
flowchart TD
    Start(["current()"]) --> GetFg["GetForegroundWindow()"]
    GetFg --> Invalid{"hwnd invalid?"}
    Invalid -->|Yes| ReturnNone["return None"]
    Invalid -->|No| GetPid["GetWindowThreadProcessId(hwnd, pid)"]
    GetPid --> Build["Build Focus{pid, process_name(pid), class_name(hwnd)}"]
    Build --> ReturnFocus["return Some(Focus)"]
```

**Источники диаграммы**
- [focus.rs:114-136](file://crates/win/src/focus.rs#L114-L136)

#### Поведение process_name при отказах

`process_name` примечательна мягким отказом. `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)`, вернувший `Err`, сразу даёт пустую `String`. Отказ `QueryFullProcessImageNameW` — тоже пустая строка. Дескриптор закрывается безусловно через `let _ = CloseHandle(handle);`, потому что id процесса принадлежит чужому процессу, а полученный дескриптор — наш, и освобождать его нужно в любом случае. Нарезка пути делит и по `\`, и по `/`, берёт последний сегмент, при отсутствии разделителя оставляет строку целиком, а затем переводит результат в нижний регистр.

**Источники раздела**
- [focus.rs:1-246](file://crates/win/src/focus.rs#L1-L246)

### Анализ window.rs

Модуль описывает механизм окна-владельца прозой, а не комментариями в коде, поэтому этот раздел перекрёстно ссылается на специальный раздел буфера обмена в `clipboard.rs`: тот использует этот контракт владения, чтобы читать и восстанавливать полный снимок буфера обмена, не портя и не теряя форматы.

Ключевые проектные решения:

- **Владелец на поток**: `thread_local! OWNER` хранит попытку создания (`None` — не пытались, `Some(None)` — не вышло, значит повторим). Глобальное окно на процесс сломалось бы между потоками, потому что `OpenClipboard` требует, чтобы окно-владелец принадлежало вызывающему потоку — это проверено: при переносе между потоками получается `ERROR_INVALID_WINDOW_HANDLE (0x80070578)`.
- **Регистрация один раз на процесс**: `class_registered()` использует `OnceLock`, чтобы `RegisterClassW` выполнился только один раз; повторные вызовы дали бы 0 («имя уже занято»), и окна в последующих потоках перестали бы создаваться.
- **Окно только для сообщений**: `HWND_MESSAGE` создаёт окно, невидимое для всех списков окон, геометрия которого бессмысленна.
- **Без насоса сообщений**: `wnd_proc` только перенаправляет вызов в `DefWindowProcW`; своей обработки нет и цикл с сообщениями не крутится, так как содержимое передаётся синхронно.

```mermaid
sequenceDiagram
    participant Thread as "Clipboard thread"
    participant Owner as "window::owner"
    participant Reg as "window::class_registered"
    participant Win as "CreateWindowExW / RegisterClassW"

    Thread->>Owner: owner()
    Owner->>Reg: class_registered()?
    Reg->>Win: RegisterClassW(template)?
    Win-->>Reg: success or 0
    Reg-->>Owner: bool
    Owner->>Win: CreateWindowExW(HWND_MESSAGE)
    Win-->>Owner: HWND_MESSAGE or error
    Owner-->>Thread: Some(owner) or None
```

**Источники диаграммы**
- [window.rs:60-115](file://crates/win/src/window.rs#L60-L115)

**Источники раздела**
- [window.rs:1-115](file://crates/win/src/window.rs#L1-L115)
- [clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)

### Анализ vk.rs

#### Раскладка констант и таблиц

`vk.rs` экспортирует публичные константы (`VK_LSHIFT`, `VK_RSHIFT`, `VK_LCONTROL`, `VK_RCONTROL`, `VK_LMENU`, `VK_RMENU`, `VK_LWIN`, `VK_RWIN`, `VK_APPS`, `VK_RETURN`) плюс два приватных помощника и один внутренний помощник.

| Элемент | Тип | Назначение |
| --- | --- | --- |
| `VK_LSHIFT` | `u32 = 0xA0` | Левый Shift |
| `VK_RSHIFT` | `u32 = 0xA1` | Правый Shift |
| `VK_LCONTROL` | `u32 = 0xA2` | Левый Ctrl |
| `VK_RCONTROL` | `u32 = 0xA3` | Правый Ctrl |
| `VK_LMENU` | `u32 = 0xA4` | Левый Alt |
| `VK_RMENU` | `u32 = 0xA5` | Правый Alt |
| `VK_LWIN` | `u32 = 0x5B` | Левый Win |
| `VK_RWIN` | `u32 = 0x5C` | Правый Win |
| `VK_APPS` | `u32 = 0x5D` | Контекстное меню |
| `VK_RETURN` | `u32 = 0x0D` | Enter (основной) |
| `EXTENDED_VKS` | `&[u32]` | Правые модификаторы + блок навигации |
| `is_extended(vk)` | `fn` | Поиск по таблице |
| `decode(vk, extended)` | `fn` | `u32` → `PhysicalKey` |
| `encode(key)` | `fn` | `PhysicalKey` → `(u32, bool)` |

#### Поддерживаемые варианты KeyId, отображаемые этими функциями

| Вариант `KeyId` | Источник `decode` | Цель `encode` |
| --- | --- | --- |
| `Ctrl` | `VK_LCONTROL` / `VK_RCONTROL` | `VK_LCONTROL` / `VK_RCONTROL` |
| `Shift` | `VK_LSHIFT` / `VK_RSHIFT` | `VK_LSHIFT` / `VK_RSHIFT` |
| `Alt` | `VK_LMENU` / `VK_RMENU` | `VK_LMENU` / `VK_RMENU` |
| `Win` | `VK_LWIN` / `VK_RWIN` | `VK_LWIN` / `VK_RWIN` |
| `Named(NamedKey::Menu)` | `VK_APPS` | `VK_APPS` |
| `Named(NamedKey::NumpadEnter)` | `VK_RETURN` (ветка расширенных) | `VK_RETURN` (расширенный в отдельной ветке) |
| `Char(c)` | `0x41..=0x5A` буквы ASCII | буквы ASCII, в верхнем регистре |
| `Digit(d)` | `0x30..=0x39` | `0x30 + d` |
| `Function(n)` | `0x70..=0x87` → `n - 0x6F` | `0x6F + n`, проверка `1..=24` |
| `Numpad(n)` | `0x60..=0x69` | `0x60 + n`, проверка `n < 10` |
| `Named(other)` | `named_from_vk` | `vk_from_named` |

#### Асимметрия между encode и decode

Асимметрия задана намеренно: `encode` нормализует символы к верхнему ASCII-регистру перед отображением и отвергает всё, что не является ASCII-буквой, тогда как `decode` сохраняет сырое значение `char`, полученное из Unicode-позиции кода клавиши. Поэтому кириллические буквы, сидящие на тех же Unicode-позициях, *не* декодируются в `KeyId::Char`: они проваливаются в `named_from_vk` и теряются (`None`), то есть не-ASCII символы должны проходить через таблицы переотображения в других местах конвейера. Это задокументировано как известный пробел.

#### Известные пробелы

Декодирование буквенного диапазона опирается на Unicode-позиции US-раскладки, поэтому:

- Кириллические буквы не декодируются как `KeyId::Char` и должны разрешаться таблицами переотображения на других уровнях.
- Любой не-ASCII символ вне совпавших диапазонов уходит через `named_from_vk`, который для незамапленных кодов возвращает `None`, из-за чего и `decode` в итоге возвращает `None`.

```mermaid
flowchart TD
    Start(["decode(vk, extended)"]) --> Mods{"Modifier constant?"}
    Mods -->|Yes| ModOut["Mapped with Side::Left / Side::Right"]
    Mods -->|No| Range1{"0x41..=0x5A?"}
    Range1 -->|Yes| CharOut["KeyId::Char(char) Side::Any"]
    Range1 -->|No| Range2{"0x30..=0x39?"}
    Range2 -->|Yes| DigitOut["KeyId::Digit(vk-0x30)"]
    Range2 -->|No| Range3{"0x70..=0x87?"}
    Range3 -->|Yes| FunOut["KeyId::Function(vk-0x6F)"]
    Range3 -->|No| Range4{"0x60..=0x69?"}
    Range4 -->|Yes| NumOut["KeyId::Numpad(vk-0x60)"]
    Range4 -->|No| Named["named_from_vk(vk)"]
    Named --> Ok{"Found?"}
    Ok -->|Yes| NamedOut["KeyId::Named(...) Side::Any"]
    Ok -->|No| Fail["return None"]
```

**Источники диаграммы**
- [vk.rs:37-72](file://crates/win/src/vk.rs#L37-L72)
- [vk.rs:74-110](file://crates/win/src/vk.rs#L74-L110)

#### Обратное отображение encode()

`encode` повторяет ветки decode: для модификаторов разрешает сторону (`Side::Right` берёт правые константы, `Side::Left | Side::Any` — левые), поднимает значения `Char` в верхний регистр, ограничивает `Function` диапазоном `1..=24`, цифры и нумпад — штатными диапазонами, а `Named` отправляет через `vk_from_named`. Возвращаемый `bool` объединяет `is_extended(vk)` с явной проверкой `NamedKey::NumpadEnter`, поэтому Enter с цифровой клавиатуры считается расширенным, хотя его сырой код совпадает с основным Enter.

**Источники раздела**
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [hotkey.rs:1-220](file://crates/core/src/hotkey.rs#L1-L220)

## Анализ зависимостей

Три модуля тянут зависимости наружу предсказуемо: `focus` зависит от process/query API Win32 плюс тип `windows::core::PWSTR`; `window` — от API управления окнами Win32 плюс `std::iter::once` и `std::sync::OnceLock`; `vk` — только от типов `switch_core::hotkey`: `KeyId`, `NamedKey` и `PhysicalKey`.

```mermaid
graph LR
    hotkey["switch_core::hotkey<br/>KeyId, NamedKey, PhysicalKey"] --> vk
    windows_api["windows::Win32<br/>Threading / Messaging / Foundation"] --> focus
    windows_api --> window
    hotkey -.->|"used by"| focus
    hotkey -.->|"used by"| window
    vk -.->|"consumed by"| focus
```

**Источники диаграммы**
- [focus.rs:13-19](file://crates/win/src/focus.rs#L13-L19)
- [window.rs:12-19](file://crates/win/src/window.rs#L12-L19)
- [vk.rs:1-5](file://crates/win/src/vk.rs#L1-L5)

**Источники раздела**
- [focus.rs:13-19](file://crates/win/src/focus.rs#L13-L19)
- [window.rs:12-19](file://crates/win/src/window.rs#L12-L19)
- [vk.rs:1-5](file://crates/win/src/vk.rs#L1-L5)

## Соображения по производительности

- **Стоимость гейта на шаге 0** намеренно минимальна. `blocked_reason` делает два линейных прохода по маленьким статическим массивам (`CONSOLE_CLASSES` — 3 элемента, `CONSOLE_PROCESSES` — около 22) с быстрым ASCII-сравнением без учёта регистра. Ни файлового ввода-вывода, ни обращения к консоли внутри потока низкоуровневого хука нет.
- **`class_name`** выделяет на каждый вызов фиксированный стековый буфер на 256 элементов и копирует до объявленной длины с конвертацией UTF-16 с потерями. Имена классов короткие, поэтому операция ограничена и дёшева.
- **`process_name`** на каждый запрос открывает дескриптор процесса и безусловно закрывает его. `OpenProcess` довольно дорог, поэтому вызывающим стоит кэшировать результаты или не опрашивать часто. Право `PROCESS_QUERY_LIMITED_INFORMATION` — самый слабый доступный вариант дескриптора, что сводит накладные расходы на права к минимуму.
- **`decode`/`encode`** — чистые функции, матчи с множеством веток по маленьким постоянным таблицам: фактически O(1) без аллокаций.
- **`owner()`** регистрирует класс окна один раз через `OnceLock` и кэширует созданное окно на каждый поток через `RefCell<Option<Option<HWND>>>`, избегая лишних попыток создания.

[Источники не нужны: раздел даёт общие рекомендации]

## Руководство по устранению неполадок

### Терминал определён неверно (перевод всё равно идёт в терминале)

- Проверьте класс окна терминала в фокусе. Замеренные на этой машине классы (2026-12-05, консоль по умолчанию — Windows Terminal) — `CASCADIA_HOSTING_WINDOW_CLASS` и `PseudoConsoleWindow`; `ConsoleWindowClass` покрывает классический `conhost` при включённом legacy-режиме. Сверяйтесь с `.sandbox/gate/classes.txt`.
- Проверьте, есть ли имя исполняемого файла в `CONSOLE_PROCESSES`. Перед сравнением имена нормализуются к нижнему регистру и без пути, поэтому `pwsh.exe` совпадёт и с `PWSH.EXE`, и с путём вроде `C:\Program Files\PowerShell\7\pwsh.exe`.
- Помните, что проверка класса первична: вкладка браузера, запущенная в терминале, блокируется, потому что применяется верхнеуровневый класс терминала, а не класс самой вкладки.

### `current()` продолжает возвращать `None`

Это происходит намеренно, когда экран заблокирован или пользователь сменил контекст, поскольку `GetForegroundWindow()` возвращает некорректный дескриптор. Кроме того, `process_name` отдаёт пустую строку при отказе `OpenProcess` — что ожидаемо для защищённых/системных процессов. Тесты утверждают, что пустой фокус проходит без изменений.

### Пустые снимки при чтении буфера обмена с NULL-владельцем

Это ровно та гонка, которую чинит окно-владелец. Без явного окна-владельца `OpenClipboard(NULL)` привязывает буфер к текущей задаче, и следующее чтение перечисляет ноль форматов при полном содержимом. Использование `window::owner()` устраняет гонку. Окно, созданное в одном потоке и переданное в другой, тоже даёт `ERROR_INVALID_WINDOW_HANDLE (0x80070578)`, поэтому владелец на поток обязателен.

### Не-ASCII символы теряются при декодировании

Поскольку декодирование буквенного диапазона опирается на Unicode-позиции US-раскладки, кириллические буквы не декодируются в `KeyId::Char` и проваливаются в `named_from_vk`, возвращая `None`. Переотображайте такие символы на других уровнях конвейера, а не ждите, что их распознает `decode`.

### Различия раскладок ломают позиционирование модификаторов

`encode` и `decode` исходят из семантики западных модификаторов: левая/правая рука кодируется и декодируется буквально через левые/правые константы VK. На раскладках, где клавиши-модификаторы физически поменяны местами относительно US-раскладки, различие «лево/право» вводит в заблуждение пользователей, которые ждут физической, а не кодовой расстановки. Считайте на таких раскладках левый/правый модификатор меткой кодовой позиции, а не эргономической меткой.

### В стоп-списках дубликаты или разный регистр

Тест `stop_lists_are_lowercase_and_unique` утверждает, что каждый элемент `CONSOLE_PROCESSES` в нижнем регистре, оканчивается на `.exe`, дубликатов нет, а `CONSOLE_CLASSES` непустой. Если добавляете новые элементы, убедитесь, что эти свойства выполняются.

**Источники раздела**
- [focus.rs:138-246](file://crates/win/src/focus.rs#L138-L246)
- [window.rs:1-60](file://crates/win/src/window.rs#L1-L60)
- [vk.rs:37-110](file://crates/win/src/vk.rs#L37-L110)

## Заключение

Тройка `focus.rs`, `window.rs` и `vk.rs` открывает по маленькому хорошо очерченному срезу Win32 с ясными контрактами:

- `focus.rs` гейтит весь проход перевода на шаге 0, сверяя класс окна фокуса и имя процесса с маленькими протестированными таблицами, и намеренно мягко отказывает при запрете доступа к процессу, чтобы один упрямый процесс не сломал проход.
- `window.rs` решает конкретную гонку владения буфером обмена, давая на каждый поток окно только для сообщений, регистрируемое один раз на процесс.
- `vk.rs` реализует двунаправленное отображение между виртуальными клавишами Windows и независимыми от платформы значениями `PhysicalKey` — с задокументированной асимметрией (`encode` поднимает символы в верхний регистр, а `decode` сохраняет их) и известным ограничением: диапазоны символов не-US-раскладок должны обрабатываться таблицами переотображения в других местах.

Вместе они держат низкоуровневые детали платформы изолированно и тестируемо, тогда как остальная часть конвейера работает со стабильными общими типами из `switch-core`.

[Источники не нужны: раздел подводит итог без анализа конкретных файлов]

# Мост в консоль и подготовка стандартных потоков

<cite>
**Файлы, на которые ссылается этот документ**   
- [crates/win/src/console.rs](file://crates/win/src/console.rs)
- [crates/win/src/console_window.rs](file://crates/win/src/console_window.rs)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
- [crates/win/src/instance.rs](file://crates/win/src/instance.rs)
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [switch.bat](file://switch.bat)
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

Здесь разобран файл `crates/win/src/console.rs`. Он решает классическую проблему Windows: бинарник `switch.exe` собирается с `windows_subsystem = "windows"`, чтобы двойной клик не плодил окно консоли, но ровно по той же причине `stdout`/`stderr` становятся невалидны, и любой `println!` паникует. При этом `switch.bat` запускает `switch.exe` из интерактивного окна `cmd`, где запросы рекордера и диагностика обязаны быть видны.

Модуль даёт две публичные точки входа — [`prepare_stdio()`](#prepare_stdio--идемпотентная-подготовка-stdio) для подготовки потоков на старте процесса и [`flush_input()`](#flush_input--очистка-буфера-ввода-консоли) для очистки залежалогося буфера клавиатуры в конце интерактивной записи хоткея. Обе вызывает `main` прикладного крейта. Третья вспомогательная функция, [`open_device`](#open_devicename-write--открытие-conin-conout-nul), открывает объекты консоли/устройств по имени; четвёртая, [`redirected`](#redirectedwhich--определение-перенаправлений-инструментов-захвата), определяет, направлен ли стандартный хэндл на настоящую трубу, файл или удалённый целевой объект. Единственная статическая мемо-память, [`PREPARED`](#мемоизация-prepared--зачем-хранится-кортеж), фиксирует итог [`prepare_stdio()`](#prepare_stdio--идемпотентная-подготовка-stdio) для диагностики.

## Структура проекта

Файл — модуль уровня крейта, только под Windows, внутри `crates/win`; наружу он объявлен через `lib.rs` и потребляется прикладным крейтом. Роль ограничена подготовкой хэндлов консоли Win32; всё остальное (разбор аргументов, загрузка конфигурации, установка хука) живёт в других крейтах.

```mermaid
graph TB
    subgraph "Прикладной крейт"
        AppMain["crates/app/src/main.rs"]
    end
    subgraph "Крейт Windows"
        Lib["crates/win/src/lib.rs"]
        Console["crates/win/src/console.rs"]
        Instance["crates/win/src/instance.rs"]
        Clipboard["crates/win/src/clipboard.rs"]
        Hook["crates/win/src/hook.rs"]
    end
    subgraph "Среда исполнения"
        Cmd["cmd.exe / switch.bat"]
        Ctx["подсистема консоли Windows"]
        Conout["устройство CONOUT$"]
        Conin["устройство CONIN$"]
        Nul["устройство NUL"]
    end

    AppMain --> Lib
    AppMain -->|"prepare_stdio()"| Console
    AppMain -->|"flush_input()"| Console
    Console --> Ctx
    Console -->|"AttachConsole"| Ctx
    Console -->|"CreateFileW"| Conout
    Console -->|"CreateFileW"| Conin
    Console -->|"CreateFileW"| Nul
    Console -->|"FlushConsoleInputBuffer"| Ctx
    Lib --> Instance
    Lib --> Hook
    Lib --> Clipboard
    Cmd --> AppMain
```

**Источники диаграммы**
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)
- [crates/app/src/main.rs:335-352](file://crates/app/src/main.rs#L335-L352)
- [crates/win/src/console.rs:1-200](file://crates/win/src/console.rs#L1-L200)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

**Источники раздела**
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Основные компоненты

| Символ | Вид | Видимость | Назначение |
| --- | --- | --- | --- |
| `prepare_stdio()` | функция | `pub` | Осмотреть среду исполнения, при необходимости присоединиться к родительской консоли и заменить `stdin`/`stdout`/`stderr` на безопасные устройства, учитывая уже существующие перенаправления. Идемпотентна. |
| `flush_input()` | функция | `pub` | Стереть забуферённый ввод клавиатуры на текущем входном хэндле консоли. Используется после закрытия окна записи, чтобы блокирующее чтение `pause` в конце команды рекордера не вернулось немедленно. |
| `probe()` | функция | `pub` | Выдать одну диагностическую строку о том, что процесс реально видит в окне консоли и на каждом стандартном потоке. Используется флагом `--stdio-probe`. |
| `PREPARED` | `static` | только внутренняя область | Мемо `OnceLock<(bool, u8)>`: присоединились ли к родительской консоли и сколько хэндлов заменили. |

Кроме того, модуль определяет две внутренние вспомогательные функции:

| Символ | Вид | Видимость | Назначение |
| --- | --- | --- | --- |
| `open_device(name, write)` | функция | только `use` | Открыть именованный объект устройств Win32 (`CONIN$`, `CONOUT$`, `NUL`) через `CreateFileW`, превращая `INVALID_HANDLE_VALUE` в `None`. |
| `redirected(which)` | функция | только `use` | Определить, является ли данный стандартный хэндл настоящей трубой/файлом/удалённым устройством, а не хэндлом консоли, — чтобы не трогать инструменты захвата. |

**Источники раздела**
- [crates/win/src/console.rs:1-200](file://crates/win/src/console.rs#L1-L200)

## Обзор архитектуры

На верхнем уровне обе публичные функции проходят короткие деревья решений на чистых запросах Win32 — без аллокаций, без синхронизации потоков помимо `OnceLock` и без блокирующего I/O, кроме смежного с `Pause` состояния, которое `flush_input()` намеренно не трогает. Вызываются они за жизнь программы дважды: один раз в самом начале `main` (до всякого логирования, конфигурации и установки хука) и один раз на возврате из режима записи (после того, как интерактивный запрос рекордера завершён).

```mermaid
flowchart TD
    Start(["Запуск программы"]) --> Prep["prepare_stdio() вызвана"]
    Prep --> GetPrepared{"PREPARED уже заполнен?"}
    GetPrepared -->|Да| ReturnMemo["Вернуть закешированный (attached, replaced)"]
    GetPrepared -->|Нет| CheckConsole{"GetConsoleWindow() не null?"}
    CheckConsole -->|Да| AlreadyConsole["Уже консольный процесс<br/>(напр. cargo run)<br/>возврат (true, 0)"]
    CheckConsole -->|Нет| AttachParent["AttachConsole(ATTACH_PARENT_PROCESS)"]
    AttachParent --> Attached{"Присоединение удалось?"}
    Attached -->|Да| SetTrue["attached = true"]
    Attached -->|Нет| SetFalse["attached = false"]
    SetTrue --> LoopStdio["Цикл по STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE"]
    SetFalse --> LoopStdio
    LoopStdio --> IsRedirected{"redirected(which) ?"}
    IsRedirected -->|Да| Skip["Пропуск — трубы захвата не трогать"]
    IsRedirected -->|Нет| ChooseDevice{"which == STD_INPUT_HANDLE ?"}
    ChooseDevice -->|Да| TryConin["Попытка open_device('CONIN$', false)"]
    ChooseDevice -->|Нет| TryConout["Попытка open_device('CONOUT$', true)"]
    TryConin --> Replacement["replacement = устройство или NUL"]
    TryConout --> Replacement
    Replacement --> SetStdHandle{"SetStdHandle прошёл?"}
    SetStdHandle -->|Да| IncReplaced["replaced += 1"]
    SetStdHandle -->|Нет| KeepOld["Оставить хэндл как есть (тихий отказ)"]
    IncReplaced --> NextStream["Следующий поток"]
    KeepOld --> NextStream
    Skip --> NextStream
    NextStream --> Done["Сбросить last-error, сохранить PREPARED"]
    Done --> ReturnTuple["Вернуть (attached, replaced)"]
    ReturnTuple --> RecordCheck{"opts.record установлен?"}
    RecordCheck -->|Нет| RunListener["Запустить режим слушателя"]
    RecordCheck -->|Да| Record["Выполнить интерактивный record_and_save"]
    Record --> Flush["flush_input(): стереть забуферённые клавиши"]
    Flush --> Outcome["Вернуть итог рекордера пользователю"]
```

**Источники диаграммы**
- [crates/win/src/console.rs:1-200](file://crates/win/src/console.rs#L1-L200)
- [crates/app/src/main.rs:335-352](file://crates/app/src/main.rs#L335-L352)

## Подробный анализ компонентов

### `prepare_stdio()` — идемпотентная подготовка stdio

В исходниках `prepare_stdio()` задокументирована как идемпотентная и не обязанная избегать паник: худший исход — отсутствие вывода, а не падение слушателя. Отсюда игнорирование результата через `_` на `PREPARED.get_or_init(...)` и поведение при сбое `SetStdHandle`: счётчик просто не увеличивается, процесс не прерывается.

Тело идёт по строгому порядку:

1. **Захват слота мемо.** `PREPARED.get_or_init(|| unsafe { ... })` гарантирует, что замыкание исполнится не чаще одного раза на все потоки.
2. **Ранний выход для консольных процессов.** Если `GetConsoleWindow().0.is_null()` ложно, консоль у процесса уже есть (обычно `cargo run` из терминала), поэтому функция возвращает `(true, 0)` и ничего не трогает. Наличие консоли — это не то же самое, что наличие видимого окна: см. [Окно консоли и окно терминала](#окно-консоли-и-окно-терминала).
3. **Присоединение к родительской консоли.** `AttachConsole(ATTACH_PARENT_PROCESS)` срабатывает, только пока у процесса своей консоли нет; отказ значит, что присоединяться реально не к чему (двойной клик по GUI, планировщик задач). Результат записывается как `attached`.
4. **Обход трёх стандартных хэндлов.** Для `[STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]` цикл пропускает любой хэндл, который `redirected(which)` помечает как диск/трубу/удалённый целевой объект.
5. **Выбор заменяющего устройства.** Если `attached` истинно, вход получает `CONIN$` (только чтение), а вывод и ошибка — `CONOUT$` (чтение-запись); иначе попытка даёт `None`. При `None` остаётся открыть `NUL` (запись) — так `println!` никогда не встречает невалидный хэндл. Полученный хэндл уходит в `SetStdHandle`; только при успехе увеличивается `replaced`. Заметьте: `SetStdHandle` не закрывает старый хэндл — владение переходит к новому потоку, что для стандартных потоков и есть правильное поведение.
6. **Очистка остаточного состояния ошибки.** `SetLastError(WIN32_ERROR(0))` стирает коды ошибок, оставленные неудачными вызовами `AttachConsole` или `CreateFileW`, чтобы следующий посторонний вызов Win32 не истолковал их неверно.

Стоит подчеркнуть одну тонкость: выбор устройств намеренно ставит `CONOUT$` *первым*, а `NUL` *вторым* — так когда `attached` истинно побеждает настоящая консоль, и `NUL` служит подстраховкой на случай, если `CONOUT$` почему-то не открылся.

```mermaid
sequenceDiagram
    participant Caller as "main()"
    participant Prep as "prepare_stdio()"
    participant W32 as "Win32 API"
    participant Handle as "Стандартные хэндлы"

    Caller->>Prep: prepare_stdio()
    Prep->>W32: GetConsoleWindow()
    alt консоль уже есть
        W32-->>Prep: не null хэндл
        Prep-->>Caller: (true, 0)
    else консоли нет
        Prep->>W32: AttachConsole(ATTACH_PARENT_PROCESS)
        W32-->>Prep: Ok или Error
        prep->>Handle: читает STD_INPUT_HANDLE
        prep->>W32: GetStdHandle + GetFileType
        alt перенаправлено в трубу/файл
            W32-->>prep: FILE_TYPE_DISK / PIPE / REMOTE
            prep->>Handle: оставить исходный хэндл
        else настоящая консоль или невалидный
            prep->>W32: CreateFileW(CONIN$ / CONOUT$ / NUL)
            W32-->>prep: HANDLE или INVALID
            prep->>Handle: SetStdHandle(handle)
        end
        Prep->>W32: SetLastError(WIN32_ERROR(0))
        Prep-->>Caller: (attached, replaced)
    end
```

**Источники диаграммы**
- [crates/win/src/console.rs:1-200](file://crates/win/src/console.rs#L1-L200)
- [crates/app/src/main.rs:95-120](file://crates/app/src/main.rs#L95-L120)

**Источники раздела**
- [crates/win/src/console.rs:121-156](file://crates/win/src/console.rs#L121-L156)
- [crates/app/src/main.rs:95-120](file://crates/app/src/main.rs#L95-L120)

### `flush_input()` — очистка буфера ввода консоли

`flush_input()` решает конкретную проблему взаимодействия интерактивной записи хоткея с подсистемой консоли. Когда выполняется команда записи, поверх текущего приложения открывается окно консоли и забирает фокус. Пока это окно в фокусе, каждое физическое нажатие пользователя попадает **и** в низкоуровневый хук клавиатуры (который фиксирует комбинацию), **и** в stdin-буфер консоли, запустившей процесс. Когда рекордер завершается и окно закрывается, блокирующее чтение `pause` в конце команды рекордера мгновенно вычерпывает уже забуферённые клавиши — функция возвращается раньше, чем пользователь успевает увидеть итоговую строку (`применено` / `отменено, файл не изменён`).

Решение простое: непосредственно перед возвратом из ветки записи `flush_input()` выбрасывает нажатия, лежащие в буфере ввода консоли, чтобы `pause` честно ждал свежего нажатия пользователя.

Детали реализации:

1. **Получить входной хэндл.** Вызывается `GetStdHandle(STD_INPUT_HANDLE)`; если идентификатор некорректен, библиотека возвращает `Err`, и функция выходит досрочно без побочных эффектов.
2. **Отбраковать неконсольные хэндлы.** Невалидные и нулевые хэндлы отбраковываются, единственный принимаемый тип — `FILE_TYPE_CHAR`. Это важно, потому что при двойном клике по GUI входной хэндл может быть суррогатом `NUL`, ранее созданным `open_device("NUL", ...)`: `NUL`, открытый через `CreateFileW`, тоже отвечает `FILE_TYPE_CHAR`, но стирать там нечего, и попытка была бы пустой работой. На таких случаях страж молча возвращает управление.
3. **Вызвать `FlushConsoleInputBuffer`.** Вызов очищает очередь ожидающего ввода. Он обёрнут в `let _ =`, потому что операция best-effort: даже при сбое остальной конвейер рекордера не страдает.
4. **Сбросить последнюю ошибку.** `SetLastError(WIN32_ERROR(0))` убирает любой код Win32-ошибки, оставленный `FlushConsoleInputBuffer`, чтобы последующие вызовы Win32 в других модулях не приняли её за собственный сбой.

Функция импортируется как `switch_win::console::flush_input()` и защищена `#[cfg(windows)]`, потому что окружающая её ветка режима записи — специфичная для Windows. Она стоит прямо перед `return outcome;`, поэтому поток рекордера исполняет её всегда.

```mermaid
flowchart TD
    Enter(["flush_input() вызвана"]) --> GetHandle["GetStdHandle(STD_INPUT_HANDLE)"]
    GetHandle --> Got{"Хэндл валиден?"}
    Got -->|Err| ReturnQuietly(["возврат (бездействие)"])
    Got -->|Ok| Type["GetFileType(handle)"]
    Type --> Char{"Это FILE_TYPE_CHAR?"}
    Char -->|Нет| ReturnQuietly
    Char -->|Да| Flush["FlushConsoleInputBuffer(handle)"]
    Flush --> ClearErr["SetLastError(WIN32_ERROR(0))"]
    ClearErr --> Exit(["возврат"])
```

**Источники диаграммы**
- [crates/win/src/console.rs:179-199](file://crates/win/src/console.rs#L179-L199)
- [crates/app/src/main.rs:343-350](file://crates/app/src/main.rs#L343-L350)

**Источники раздела**
- [crates/win/src/console.rs:179-199](file://crates/win/src/console.rs#L179-L199)
- [crates/app/src/main.rs:343-350](file://crates/app/src/main.rs#L343-L350)

### `open_device(name, write)` — открытие `CONIN$`, `CONOUT$`, `NUL`

`open_device` — низкоуровневый мост между Rust и пространством устройств Win32. Принимает имя устройства в UTF-8 и флаг записи, возвращает `Option<HANDLE>`:

- Строит UTF-16 широкую строку (`Vec<u16>`) через `encode_utf16()` плюс завершающий `0` — совместимо с `PCWSTR`.
- Вычисляет флаги доступа: `GENERIC_READ \| GENERIC_WRITE`, когда `write` истинно, иначе только `GENERIC_READ`.
- Открывает с `OPEN_EXISTING`, `FILE_ATTRIBUTE_NORMAL` и `SHARE_READ_WRITE`.
- Превращает `INVALID_HANDLE_VALUE` в `None` через `.ok().filter(|handle| !handle.is_invalid())`.

Константа режима разделения заслуживает отдельного внимания. Консоль — ресурс разделяемый: `cmd`, вкладка PowerShell и несколько дочерних процессов могут одновременно держать ссылки на один буфер `CONOUT$`. Эксклюзивное открытие провалилось бы сразу, поэтому модуль определяет `SHARE_READ_WRITE` как `FILE_SHARE_READ | FILE_SHARE_WRITE`.

Поскольку `CONOUT$` и `NUL` открываются с одинаковыми параметрами, кроме имени устройства, возвращаемые `HANDLE` имеют тип `CHAR` (символьные буферы консоли) и по одному только типу неотличимы от унаследованного хэндла консоли. Именно поэтому [`prepare_stdio()`](#prepare_stdio--идемпотентная-подготовка-stdio) фиксирует в `PREPARED` значения `attached` и `replaced` — это единственные надёжные сигналы, по какой из двух дорог прошёл процесс.

```mermaid
classDiagram
    class ConsoleModule {
        +prepare_stdio() void
        +flush_input() void
        +probe() String
        -open_device(name, write) Option
        -redirected(which) bool
        -PREPARED OnceLock
    }
    class Win32Api {
        +CreateFileW(path, access, share, creation, attr, template) HANDLE
        +GetStdHandle(id) Result
        +GetFileType(handle) HANDLE_TYPE
        +AttachConsole(mode) BOOL
        +GetConsoleWindow() HWND
        +SetStdHandle(id, handle) BOOL
        +FlushConsoleInputBuffer(handle) BOOL
        +SetLastError(error) void
    }
    class Devices {
        <<enumeration>>
        +CONIN$
        +CONOUT$
        +NUL
    }
    ConsoleModule --> Win32Api : "вызывает"
    ConsoleModule --> Devices : "открывает"
```

**Источники диаграммы**
- [crates/win/src/console.rs:1-200](file://crates/win/src/console.rs#L1-L200)

**Источники раздела**
- [crates/win/src/console.rs:30-65](file://crates/win/src/console.rs#L30-L65)

### `redirected(which)` — определение перенаправлений инструментов захвата

`redirected(which)` отвечает на один вопрос: направлен ли текущий стандартный хэндл на настоящий файл, трубу или удалённый ресурс? Если да, трогать его нельзя — иначе текст перестанет захватываться.

Логика обнаружения:

1. Вызвать `GetStdHandle(which)`. На некорректном идентификаторе библиотека возвращает `Err`, что трактуется как `false` («хэндла нет»).
2. Отбраковать `is_invalid()` и нулевые хэндлы — нулевой хэндл допросить нельзя.
3. Вызвать `GetFileType(handle)` и сравнить с `FILE_TYPE_DISK | FILE_TYPE_PIPE | FILE_TYPE_REMOTE`. Только эти три значения означают настоящую цель, на которую рассчитывают инструменты захвата (`for /f` в батче, `-Redirect` в PowerShell, обвязка `cargo test`).
4. Все прочие значения — важнее всего `FILE_TYPE_CHAR` (символьный буфер консоли) — проходят как `false`, то есть «не перенаправлен, можно заменять».

Комментарий в исходниках объясняет логику предметно: хэндл консоли cmd — всего лишь ссылка на экранный буфер родительского процесса. У GUI-процесса этот буфер не подключён, поэтому запись в чужой хэндл консоли либо молча гибнет, либо паникует. Без подмены запуск `switch --print-config` из `cmd` возвращает код 0 при полностью пустом выводе — это зафиксировано измерением 2026-12-05. Поэтому страж оставляет перенаправления инструментов захвата нетронутыми, а голые хэндлы консоли заменяет.

```mermaid
flowchart TD
    Enter(["redirected(which)"]) --> Get["GetStdHandle(which)"]
    Get --> Got{"Есть хэндл?"}
    Got -->|Err(false)| False(["false"])
    Got -->|Ok| Invalid{"is_invalid() или null?"}
    Invalid -->|Да| False
    Invalid -->|Нет| Type["GetFileType(handle)"]
    Type --> Match{"TYPE_DISK или TYPE_PIPE или TYPE_REMOTE?"}
    Match -->|Да| True(["true"])
    Match -->|Нет| False
```

**Источники диаграммы**
- [crates/win/src/console.rs:67-92](file://crates/win/src/console.rs#L67-L92)

**Источники раздела**
- [crates/win/src/console.rs:67-92](file://crates/win/src/console.rs#L67-L92)

### `probe()` — диагностический отчёт для `--stdio-probe`

`probe()` возвращает однострочную диагностическую строку — её можно напечатать в консоль или записать в файл. Поля собираются в строго этом порядке:

- `console={true|false}` — вернул ли `GetConsoleWindow()` не null хэндл. Он описывает объект консоли, а не видимое человеку окно: под ConPTY это служебный невидимый хелпер.
- `attached={0|1}` — булева часть мемо `PREPARED`.
- `replaced={u8}` — сколько из трёх стандартных потоков удалось подменить.
- Записи по потокам `in={}`, `out={}`, `err={}` про живой `STD_*_HANDLE`:
  - `INVALID`, когда `is_invalid()` истинно,
  - `NULL`, когда сырой указатель хэндла нулевой,
  - `{address}/type={code}` для валидного хэндла,
  - `err({code})`, когда ошибку вернул сам `GetStdHandle`.

Функция намеренно перечитывает `PREPARED.get_or_init(|| (false, 0))`, чтобы получить согласованный снимок, даже если `prepare_stdio()` не вызывалась вовсе. Это безопасно: `OnceLock` инициализируется лениво, а запасной кортеж безвреден.

Флаг `--stdio-probe` обрабатывается в `main`: строка печатается в stdout и дополнительно пишется в `.sandbox/probe-last.txt` перед возвратом `ExitCode::SUCCESS`. Запись в файл происходит при любом способе запуска процесса, что удобно для диагностики headless- и запланированных запусков.

```mermaid
stateDiagram-v2
    [*] --> Uninitialized
    Uninitialized --> ConsoleProcess : "GetConsoleWindow не null"
    Uninitialized --> ParentAttached : "AttachConsole Ok"
    Uninitialized --> NoConsole : "AttachConsole не удалось"
    ConsoleProcess --> Ready : "возврат (true,0)"
    ParentAttached --> StreamsProcessed : "цикл по STD_IN/OUT/ERR"
    NoConsole --> StreamsProcessed
    StreamsProcessed --> Ready : "сохранить PREPARED"
    Ready --> Probed : "probe() читает PREPARED"
    Probed --> Ready : "строка отчёта"
```

**Источники диаграммы**
- [crates/win/src/console.rs:158-177](file://crates/win/src/console.rs#L158-L177)
- [crates/app/src/main.rs:95-115](file://crates/app/src/main.rs#L95-L115)

**Источники раздела**
- [crates/win/src/console.rs:158-177](file://crates/win/src/console.rs#L158-L177)

### Мемоизация `PREPARED` — зачем хранится кортеж

Модуль хранит `(bool, u8)` в `OnceLock`, а не полагается только на осмотр хэндлов. Причина — неразличимость типов:

| Сценарий | Результат `GetFileType` для хэндла вывода | Отличающий сигнал |
| --- | --- | --- |
| Унаследованный хэндл консоли | `FILE_TYPE_CHAR` | `attached = true` |
| Явно открыт `CONOUT$` | `FILE_TYPE_CHAR` | `attached = true` и `replaced > 0` |
| Открыт `NUL` | `FILE_TYPE_CHAR` | `replaced > 0` при `attached = false` |

Все три случая дают один и тот же тип хэндла `CHAR`, так что единственный способ понять, присоединился ли процесс к настоящей консоли или откатился на `NUL`, — записанные счётчики. Различение важно для диагностики и для вызывающих, которым интересно, сколько всего было перехвачено. Мемо к тому же естественно идемпотентно: двойной вызов `prepare_stdio()` считает один раз и переиспользует результат.

**Источники раздела**
- [crates/win/src/console.rs:121-128](file://crates/win/src/console.rs#L121-L128)
- [crates/win/src/console.rs:121-156](file://crates/win/src/console.rs#L121-L156)

### Побочный эффект: `SetLastError(WIN32_ERROR(0))`

Последняя инструкция инициализационного замыкания [`prepare_stdio()`](#prepare_stdio--идемпотентная-подготовка-stdio) — вызов `SetLastError(WIN32_ERROR(0))`. Он стирает любой код ошибки, который могли оставить `AttachConsole` или `CreateFileW`. Без этого последующий вызов Win32 в другом модуле — в первую очередь `instance.rs`, читающий `GetLastError()` сразу после `CreateMutexW`, — мог бы принять устаревшую ошибку за собственный сбой. Безусловно стирать здесь безопасно: вызывающий для этого вызова не запрашивал возвращаемое значение с признаком ошибки.

Та же дисциплина соблюдена внутри [`flush_input()`](#flush_input--очистка-буфера-ввода-консоли): после `FlushConsoleInputBuffer` любой код сбоя обнуляется, чтобы последующие вызовы в других модулях не видели устаревшее состояние.

**Источники раздела**
- [crates/win/src/console.rs:145-150](file://crates/win/src/console.rs#L145-L150)
- [crates/win/src/console.rs:193-199](file://crates/win/src/console.rs#L193-L199)
- [crates/win/src/instance.rs:46-70](file://crates/win/src/instance.rs#L46-L70)

### Окно консоли и окно терминала

`console.rs` отвечает на один вопрос: есть ли у процесса рабочие стандартные потоки. Ответ он получает из `GetConsoleWindow()` и `AttachConsole`, а для консоли, подключённой через ConPTY, эти вызовы описывают *объект консоли*, а не то окно, которое человек видит на экране. Замеры на машине разработки (2026-12-06, `.sandbox/restart-stand.log`) показывают: `GetConsoleWindow()` отдаёт служебное невидимое окно `PseudoConsoleWindow` процесса `cmd.exe`, а верхний уровень принадлежит хосту — `windowsterminal.exe` с классом `CASCADIA_HOSTING_WINDOW_CLASS` либо легаси `conhost.exe` с `ConsoleWindowClass`.

Ради этой разницы и появился соседний модуль. `spawn_record()` запускает рекордер с `CREATE_NEW_CONSOLE`, поэтому `console=true` выполняется задолго до того, как вывод кто-то увидит, а сам рекордер видимое окно назвать не может: у хоста по окну на каждую вкладку, и ни одно из них не находится по нашему pid. `crates/win/src/console_window.rs` связывает их изнутри: `set_title()` ставит в заголовок консоли маркер `#QEXSW<токен>#`, `top_window(token)` перечисляет верхние окна через `EnumWindows` и ищет этот маркер на совпадение «содержит» (Windows Terminal дописывает к заголовку имя профиля), и только если маркера нет, модуль откатывается к `GetAncestor(GetConsoleWindow(), GA_ROOT)`, а затем к самой псевдоконсоли.

`set_title()` показывает, насколько мало гарантируют консольные API. GUI-процесс, запущенный с `CREATE_NEW_CONSOLE`, отвечает `NULL` на `GetConsoleWindow()` и при этом получает «успех» от `SetConsoleTitleW`, поэтому функция сначала спрашивает `hwnd()` и возвращает `false`, когда писать в консоль некуда; сам код успеха означает лишь «функция отработала», и именно поэтому `top_window()` перечитывает заголовки у найденных окон. `describe(token)` печатает распознанное окно одной журнальной строкой — `hwnd=`, процесс-хост и его pid, класс окна, `visible=`, `iconic=`, `foreground=`, — либо `консоли нет (GetConsoleWindow = NULL)`, если `hwnd()` отдаёт `None`: это то же самое отсутствие консоли, которое `probe()` показывает как `console=false`.

**Источники раздела**
- [crates/win/src/console_window.rs:1-469](file://crates/win/src/console_window.rs#L1-L469)
- [crates/win/src/console.rs:90-155](file://crates/win/src/console.rs#L90-L155)
- [crates/app/src/tray.rs:221-357](file://crates/app/src/tray.rs#L221-L357)

## Анализ зависимостей

`console.rs` зависит только от официальных биндингов Windows SDK. Направление зависимостей строго вниз, в Win32; в остальном коде от него никто не зависит, кроме как через реэкспорты `lib.rs`.

```mermaid
graph LR
    Console["console.rs"]
    Win32Foundation["Win32::Foundation<br/>HANDLE, WIN32_ERROR"]
    FileSystem["Win32::Storage::FileSystem<br/>CreateFileW, GetFileType,<br/>OPEN_EXISTING, SHARE_*"]
    ConsoleApi["Win32::System::Console<br/>AttachConsole, GetStdHandle,<br/>GetConsoleWindow, SetStdHandle,<br/>FlushConsoleInputBuffer"]
    Core["windows::core::PCWSTR"]
    StdLib["std::sync::OnceLock", "str::encode_utf16"]

    Console --> Win32Foundation
    Console --> FileSystem
    Console --> ConsoleApi
    Console --> Core
    Console --> StdLib
```

**Источники диаграммы**
- [crates/win/src/console.rs:1-25](file://crates/win/src/console.rs#L1-L25)

Внешние потребители:

| Потребитель | Путь импорта | Использование |
| --- | --- | --- |
| `crates/app/src/main.rs` | `switch_win::console::prepare_stdio()` | Вызов самой первой инструкцией в `main`, под защитой `#[cfg(windows)]`. |
| `crates/app/src/main.rs` | `switch_win::console::probe()` | Условный вызов при обнаружении `--stdio-probe`. |
| `crates/app/src/main.rs` | `switch_win::console::flush_input()` | Вызов на пути возврата из режима записи, под защитой `#[cfg(windows)]`, прямо перед возвратом итога рекордера. |
| `crates/win/src/lib.rs` | `mod console;` | Объявляет модуль; реэкспорта сверх `pub mod console` нет. |

Заметьте: `main.rs` в начале единицы трансляции применяет `#![cfg_attr(windows, windows_subsystem = "windows")]`, помечая весь бинарник GUI-процессом. Именно поэтому [`prepare_stdio()`](#prepare_stdio--идемпотентная-подготовка-stdio) вообще оказалась нужна.

**Источники раздела**
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)
- [crates/app/src/main.rs:95-120](file://crates/app/src/main.rs#L95-L120)
- [crates/app/src/main.rs:343-350](file://crates/app/src/main.rs#L343-L350)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Соображения по производительности

- На практике [`prepare_stdio()`](#prepare_stdio--идемпотентная-подготовка-stdio) — это O(1): максимум три вызова `GetStdHandle`/`GetFileType` плюс до трёх `CreateFileW` и трёх `SetStdHandle`, всё синхронно и очень быстро. Благодаря `OnceLock` выполняется ровно один раз.
- [`flush_input()`](#flush_input--очистка-буфера-ввода-консоли) выполняет не больше одного `GetStdHandle`, одного `GetFileType` и одного `FlushConsoleInputBuffer`, а затем обнуляет последнюю ошибку. Она полностью пропускается, когда входной хэндл невалиден или не является консолью, поэтому типичный путь двойного клика по GUI — считанные целочисленные сравнения.
- Кучных аллокаций нет, кроме временных векторов UTF-16 на каждую попытку открытия устройства в `open_device`, а они освобождаются сразу.
- `probe()` один раз на вызов собирает форматированную `String`; этот путь исполняется только по явному `--stdio-probe`, так что стоимость ничтожна.
- Поскольку `SetStdHandle` проходит атомарно, а вся инициализация сериализована `OnceLock`, нет гоночных окон, когда один поток видит стандартные потоки подготовленными лишь наполовину.

## Руководство по устранению неполадок

### Симптом: `println!` паникует в GUI-режиме

**Причина.** Бинарник собран с `windows_subsystem = "windows"`, поэтому процесс стартует без консоли. Стандартные хэндлы из-за этого невалидны, и макрос `println!` паникует при сбое записи.

**Диагностика.** Запустите `switch.exe --stdio-probe` (или добавьте флаг в командную строку) и посмотрите на выведенную строку `stdio:`. Если `console=false`, `attached=0`, `replaced=0` — консоль для присоединения не найдена, и резервное открытие `NUL` тоже провалилось.

**Решение.** Убедитесь, что `prepare_stdio()` вызвана до первого логирования. В этом проекте это первая инструкция `main` под защитой `#[cfg(windows)]`. Проверьте также, что профиль сборки нацелен на платформу `windows`, чтобы `windows_subsystem = "windows"` применялся.

**Источники раздела**
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)
- [crates/app/src/main.rs:95-105](file://crates/app/src/main.rs#L95-L105)

### Симптом: вывод пропадает при запуске `--print-config` из `cmd`

**Причина.** При запуске из `switch.bat` потомок наследует хэндл консоли `cmd`. Если `prepare_stdio()` не вызвана (или вызвана слишком поздно), потомок пишет в унаследованный хэндл, но GUI-процесс к нему так и не присоединяется — вывод исчезает, хотя программа всё равно выходит с кодом 0.

**Диагностика.** Сравните вывод зонда `stdio:` при `cargo run` и при запуске из `cmd`. Из `cmd` должны быть видны `attached=1` и положительный `replaced`, а в записях `out=` и `err=` поле `type=` должно соответствовать присоединённому хэндлу консоли, а не `INVALID`.

**Решение.** Убедитесь, что `prepare_stdio()` отрабатывает в `main` самым первым — до разбора аргументов и до любого `println!`. Ветки `--print-config` и `--print-log` в `main` исполняются *после* `prepare_stdio()`, так что они под защитой. Проверьте, что `switch.bat` не оборачивает исполняемый файл так, что тот изолируется от своей консоли (текущий скрипт использует прямой вызов `%EXE%` — это правильно).

**Источники раздела**
- [crates/app/src/main.rs:95-120](file://crates/app/src/main.rs#L95-L120)
- [crates/win/src/console.rs:67-92](file://crates/win/src/console.rs#L67-L92)

### Симптом: тесты ломаются, потому что stdio заменён на `NUL`

**Причина.** `prepare_stdio()` пытается заменить стандартные хэндлы. Если труба, унаследованная от тестовой обвязки, заменится на `NUL`, тесты перестанут печатать вывод, а последующие проверки могут выглядеть зависшими или проходящими впустую.

**Диагностика.** Запустите падающий тест с добавленным `--stdio-probe`. Должно быть видно, что `out=` и `err=` указывают на трубу (определяется по `FILE_TYPE_PIPE`), и `redirected()` возвращает `true`, блокируя замену.

**Решение.** Дизайн модуля от этого уже защищён: `redirected()` видит трубы и не трогает их. Отдельный юнит-тест `prepare_stdio_leaves_test_harness_pipes_alone` проверяет ровно этот контракт — вызывает `prepare_stdio()` дважды, берёт `STD_OUTPUT_HANDLE`, удостоверяется, что хэндл по-прежнему валиден, и требует, чтобы он *не* был подменён на спец-устройство. Если тесты всё же ломаются, проверьте, что это утверждение проходит и что `prepare_stdio()` не вызывается откуда-то ещё в тестовой фикстуре без должной изоляции.

**Источники раздела**
- [crates/win/src/console.rs:201-210](file://crates/win/src/console.rs#L201-L210)

### Симптом: `instance.rs` сообщает о ложном сбое после `prepare_stdio()`

**Причина.** Устаревшие коды ошибок Win32 от неудачных `AttachConsole` или `CreateFileW` внутри инициализационного замыкания.

**Решение.** Модуль теперь в конце инициализации вызывает `SetLastError(WIN32_ERROR(0))` именно чтобы это исключить. Если внутрь замыкания добавляют новый вызов Win32, пусть он будет до обнуления `SetLastError` — либо обнулите снова после. `instance.rs` читает `GetLastError()` сразу после `CreateMutexW`, поэтому ждёт чистого состояния.

**Источники раздела**
- [crates/win/src/console.rs:145-150](file://crates/win/src/console.rs#L145-L150)
- [crates/win/src/instance.rs:46-70](file://crates/win/src/instance.rs#L46-L70)

### Симптом: рекордер завершился раньше, чем пользователь увидел строку `применено` / `отменено`

**Причина.** Интерактивная запись открывает окно консоли поверх работающего процесса и забирает фокус. Каждое нажатие при активном окне уходит **и** в низкоуровневый хук, **и** в stdin-буфер консоли. После возврата рекордера блокирующий `pause` в конце командной строки мгновенно вычерпывает забуферённые клавиши, поэтому итоговая строка появляется и исчезает, не дав себя прочитать.

**Диагностика.** Проследите последовательность записи: окно подтверждения мелькает, окно закрывается, терминал возвращается — а сообщение `применено` или `отменено, файл не изменённый` так и не показывается. Та же команда, запущенная мимо `switch.bat` (например, `cargo run -- --record hotkey`), даёт тот же симптом, потому что буфер ввода у неё от той же консоли.

**Решение.** Исправление — [`flush_input()`](#flush_input--очистка-буфера-ввода-консоли), вставленная прямо перед возвратом из ветки записи в `main`. Она берёт входной хэндл через `GetStdHandle(STD_INPUT_HANDLE)`, отбраковывает невалидные/нулевые хэндлы и всё, что не `FILE_TYPE_CHAR` (в первую очередь суррогат `NUL`, создаваемый при отсутствии настоящей консоли), и вызывает `FlushConsoleInputBuffer`. С очищенным буфером `pause` честно дожидается следующего нажатия пользователя, и строка результата остаётся видимой достаточно долго, чтобы её прочесть. Если и это не помогает, проверьте, что путь обработчика вообще достижим (он под `#[cfg(windows)]`) и что тип входного хэндла действительно `FILE_TYPE_CHAR` — неконсольный хэндл по замыслу даёт ранний возврат, что допустимо: в этом случае сообщения уже были напечатаны.

**Источники раздела**
- [crates/win/src/console.rs:179-199](file://crates/win/src/console.rs#L179-L199)
- [crates/app/src/main.rs:343-350](file://crates/app/src/main.rs#L343-L350)

## Заключение

`crates/win/src/console.rs` — маленький, узко заточенный модуль. Он разруливает по-настоящему каверзное взаимодействие нескольких отдельных задач:

1. Атрибут `windows_subsystem = "windows"` на `switch.exe`, который при двойном клике убирает консоль целиком.
2. Ожидание `switch.bat` и пользователей, что запросы и диагностика остаются видны в окне `cmd`, откуда программу запустили.
3. Внешние инструменты захвата (`for /f` в батче, `-Redirect` в PowerShell, `cargo test`), которые ждут незаменённые хэндлы труб/файлов и ломаются, если подсунуть им консольные устройства.
4. То, что интерактивная запись перетягивает фокус и роняет нажатия в stdin-буфер консоли — из-за чего итоговая строка подтверждения исчезает, не дав себя прочитать.

Всё это закрывается четырьмя явными механизмами: быстрый ранний выход для уже консольных процессов, попытка `ATTACH_PARENT_PROCESS`, цикл замены по потокам с учётом перенаправлений, мемо `(attached, replaced)`, которое несёт смысловой контекст дальше того, что способен показать осмотр типа хэндла, — плюс необязательный вызов очистки буфера, нейтрализующий утечку нажатий после записи. Побочный эффект — сброс кода последней ошибки Win32 — это осознанная граница интеграции, не дающая `instance.rs` принять устаревшие сбои за свои. Диагностическая поверхность `--stdio-probe` вместе с юнит-тестом на сохранность труб обвязки даёт наблюдаемость в эксплуатации, не меняя поведение в проде.

Мейнтейнерам, расширяющим модуль, рекомендуется хранить инвариант порядка — сначала консольное устройство, потом `NUL`, вывод `redirected()` всегда приоритетнее, — и любое новое смысловое следствие записывать в кортеж `PREPARED`, если оно влияет на нижестоящую диагностику. Новые шаги зачистки Win32 должны следовать уже принятому порядку: после них обнулять `SetLastError`, чтобы несвязанные модули продолжали видеть чистое состояние ошибки.

[Источники не нужны: раздел подводит итог без разбора конкретных файлов]

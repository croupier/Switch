# Реестр форматов и их классификация

<cite>
**Файлы, на которые ссылается этот документ**   
- [clipboard.rs](file://crates/win/src/clipboard.rs)
- [clipboard.rs (тесты)](file://crates/win/src/clipboard.rs)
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
10. [Приложения](#приложения)

## Введение

Модуль `crates/win/src/clipboard.rs` хранит реестр форматов буфера обмена Win32, который использует Windows-бэкенд QEX Switch. Главный вопрос здесь — не просто перечислить форматы, а определить **что именно лежит в буфере**, чтобы движок мог безопасно подменить текст в окне целевого редактора, а затем вернуть *исходный буфер целиком и точно таким же*.

Это решение и определяет весь модуль: когда движок выполняет инъекцию перекодированного текста в окно другого приложения, буфер обязан вернуться в ровно ту же форму, в какой он был до переключения. Частичная копия молча стёрла бы данные пользователя — например, картинку или список файлов, скопированные ранее. Поэтому модуль настаивает на копировании байтов **всех** форматов, а не только текстовых. Браузеры приносят и `CF_UNICODETEXT`, и более богатые варианты вроде `HTML Format` / `Rich Text Format`; Explorer приносит `CF_HDROP` вместе со списком файлов. Исторически встреча любого нетекстового формата заставляла конвейер полностью выходить, и перекодирование ломалось именно в тех редакторах, где оно нужнее всего.

Поэтому файл объявляет статичный жёстко заданный снимок известных форматов буфера обмена Win32 и реестр по имени — для форматов, чей числовой id выдаётся динамически в рантайме. Поверх этого снимка построены четыре предиката-классификатора (`is_text_format`, `is_content_format`, `is_object_handle`, `is_line_copy_marker`) и один помощник агрегации вида (`buffer_kind`). Здесь же лежат небольшие справочные таблицы открытия устройств (`CONOUT$`, `CONIN$`, `NUL`), используемые в других местах файла, и обширные тесты, покрывающие каждый случай.

## Структура проекта

В слое реестра и классификации форматов участвует единственный исходный файл, всё остальное живёт внутри него. Файл смешивает в один модуль константы, классификаторы, агрегацию вида и тесты.

```mermaid
graph TB
    subgraph "crates/win/src/clipboard.rs"
        CONSTS["Константы<br/>CF_TEXT .. CF_NULL + DSP-*"]
        TABLES["Таблицы имён<br/>CONTENT_NAMES / OBJECT_HANDLE_NAMES<br/>IMAGE_NAMES / FILE_NAMES / LINE_COPY_MARKERS"]
        CLASSIFIERS["Классификаторы<br/>is_text_format()<br/>is_content_format(id, name)<br/>is_object_handle(id, name)<br/>is_line_copy_marker(name)"]
        KINDER["buffer_kind(listed)<br/>→ BufferKind"]
        USES["Потребители<br/>WinClipboard::restore() / peek()<br/>проверки фильтров по всему файлу"]
        TESTS["Тесты<br/>проверки is_* + случаи buffer_kind"]
    end
    CONSTS --> CLASSIFIERS
    CONSTS --> KINDER
    TABLES --> CLASSIFIERS
    TABLES --> KINDER
    CLASSIFIERS --> USES
    KINDER --> USES
    CLASSIFIERS --> TESTS
    KINDER --> TESTS
```

**Источники диаграммы**
- [clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)

**Источники раздела**
- [clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)

## Основные компоненты

Здесь перечислены все жёстко заданные константы файла, их десятичные значения и их роль, а затем объяснены семейства классификации, построенные на них.

### Жёстко заданные константы форматов

| Константа | Десятичное значение | Роль в снимке буфера обмена |
|---|---:|---|
| `CF_TEXT` | 1 | Устаревший ANSI/8-битный текст. Считается текстовым, поэтому никогда не уходит на путь универсального содержимого. |
| `CF_BITMAP` | 2 | Стандартный дескриптор растра. Отнесён и к содержимому, и к дескрипторам объектов (`GlobalLock` к нему неприменим). |
| `CF_OEMTEXT` | 7 | Текст в наборе символов OEM. Считается текстовым наравне с `CF_TEXT`. |
| `CF_UNICODETEXT` | 13 | Текст UTF-16LE для GUI — основной формат чтения и записи почти для любого графического приложения. |
| `CF_METAFILEPICT` | 3 | Формат содержимого «картинка-метафайл». |
| `CF_DIB` | 8 | Независящие от устройства биты растра. |
| `CF_ENHMETAFILE` | 14 | Дескриптор улучшенного метафайла. Категория дескрипторов объектов, потому что это не перемещаемый блок глобальной памяти. |
| `CF_HDROP` | 15 | Список файлов для перетаскивания, который Explorer создаёт при копировании файлов. |
| `CF_DIBV5` | 17 | Современный DIB: вместе с данными пикселей несёт `BITMAPV5HEADER`. |
| `CF_TIFF` | 19 | Содержимое изображения TIFF. |
| `CF_LOCALE` | 16 | Спутник текста, описывающий кодировку/локаль; явно **не** считается отдельным содержимым. |
| `CF_NULL` | 0 | Признак пустой записи, встречающейся в формально заполненном, но пустом буфере. В вид буфера не засчитывается. |
| `CF_DSPBITMAP` | `0x82` = 130 | Вариант растра палитры дисплея в потоках буфера с отложенной отрисовкой у некоторых приложений. |
| `CF_DSPMETAFILEPICT` | `0x83` = 131 | Вариант картинки-метафайла палитры дисплея. |
| `CF_DSPENHMETAFILE` | `0x8E` = 142 | Вариант улучшенного метафайла палитры дисплея. |

Расхождение с SDK (аудит 2026-12-08, пункт 1.2, критично): в коде `CF_TIFF = 19`, а в `WinUser.h` (SDK 10.0.22621.0) `CF_TIFF = 6`. Настоящий TIFF с id 6 не попадает ни в `is_content_format`, ни в `buffer_kind`: буфер с TIFF считается «пусто», конвейер не блокируется на потере содержимого и затирает картинку пользователя. Таблицы этой страницы описывают константы так, как они записаны в коде; исправление константы и дешёвый юнит-тест по таблице стандартных id 1…18 из `WinUser.h` — очередь 2 роадмепа аудита ([docs/audit-2026-12-08.md](file://docs/audit-2026-12-08.md)).

**Источники раздела**
- [clipboard.rs:28-66](file://crates/win/src/clipboard.rs#L28-L66)

### Имена содержимого, дескрипторы объектов, имена изображений и имена файлов

Помимо числовых id, часть форматов различима только по зарегистрированному Unicode-имени. Модуль регистрирует их как константы-срезы.

| Константа | Значения | Назначение |
|---|---|---|
| `CONTENT_NAMES` | `"HTML Format"`, `"Rich Text Format"`, `"XML Spreadsheet"` | Динамически регистрируемые текстовые/разметочные форматы содержимого, которые нельзя опознать одним только id. |
| `OBJECT_HANDLE_NAMES` | `"DataObject"`, `"Ole Private Data"` | Дескрипторы, на которых `GlobalLock` ломает процесс (повреждение кучи зафиксировано 2026-12-05: `SetClipboardData(id, 7)` вернул `STATUS_HEAP_CORRUPTION`). |
| `IMAGE_NAMES` | `"PNG"` | Динамически регистрируемый растровый формат; браузеры и мессенджеры часто отдают PNG без стандартного id. |
| `FILE_NAMES` | `"FileGroupDescriptor"`, `"FileGroupDescriptorW"`, `"FileName"`, `"FileNameW"` | Дескрипторы списков файлов, которые Explorer и другие приложения кладут рядом с `CF_HDROP` или вместо него. |
| `LINE_COPY_MARKERS` | `"MSDEVLineSelect"`, `"VisualStudioEditorOperationsLineCutCopyClipboardTag"` | Односторонние служебные теги редакторов: строка скопирована **без** явного выделения. |

**Источники раздела**
- [clipboard.rs:90-131](file://crates/win/src/clipboard.rs#L90-L131)

### Функции-классификаторы

#### `is_text_format(id)`

Возвращает `true` для id, которые движок считает текстовыми или чисто описательными: `CF_TEXT`, `CF_OEMTEXT`, `CF_UNICODETEXT`, `CF_LOCALE` и `CF_NULL`. Они сознательно исключены из прохода копирования байтов: либо это текст в одной из устаревших кодировок, либо описание текста, а не самостоятельная полезная нагрузка. Записи локали система добавляет вместе с текстом, и трогать их вручную нельзя.

#### `is_content_format(id, name)`

Возвращает `true` для форматов с настоящей полезной нагрузкой — их потеря необратима и заметна, поэтому при их наличии движок останавливает конвейер буфера обмена. Ветка по id покрывает классическое семейство растров/метафайлов/TIFF, `CF_HDROP` и варианты палитры дисплея; ветка по имени дополнительно сверяется с таблицей `CONTENT_NAMES`. Записи `CONTENT_NAMES` приложения регистрируют динамически в рантайме, фиксированного числового id у них нет, поэтому здесь и нужно сопоставление по имени.

`CF_LOCALE` и `CF_NULL` этому предикату **не** удовлетворяют — в тестах модуля они прямо проверены как негативные случаи.

#### `is_object_handle(id, name)`

Возвращает `true` для дескрипторов, которые являются объектами Windows или указателями OLE, а не блоками `HGLOBAL`, — применять к ним `GlobalLock`/`GlobalSize` нельзя. Ветка по id ловит `CF_BITMAP` и `CF_ENHMETAFILE`; ветка по имени — `"DataObject"` и `"Ole Private Data"`. `GlobalLock` на таких дескрипторах портит кучу процесса; замеры 2026-12-05 получили `STATUS_HEAP_CORRUPTION` при попытке записать их обратно через `SetClipboardData`.

Аудит 2026-12-08 (пункт 1.3, критично): `CF_PALETTE` (9 по `WinUser.h`) — тоже дескриптор объекта (`HPALETTE`, не `HGLOBAL`), но в `is_object_handle` не входит. `copy_block` зовёт для него `GlobalLock`/`GlobalSize` — тот же класс отказа, что замерен 2026-12-05 на `CF_BITMAP`: `0xc0000374`, смерть процесса без паники.

#### `is_line_copy_marker(name)`

Возвращает `true` для двух тегов редакторов из Visual Studio, перечисленных в `LINE_COPY_MARKERS`. Это чисто наблюдательные флаги: чтение через `GetClipboardData` возвращает `null` с кодом ошибки 6 (`ERROR_INVALID_HANDLE`), хотя форматы видны в перечислении, а попытка записать их обратно роняет процесс из-за повреждения кучи. Значит, восстанавливать их нельзя — только наблюдать.

### Агрегация вида: `buffer_kind()`

`buffer_kind(listed: &[(u32, String)]) -> BufferKind` вычисляет итоговый тип буфера **до** того, как тот тронет хоть один байт. Он копит три независимых однобитных флага по всему списку форматов:

| Бит накопления | Десятичное значение | Ставится, когда id равен |
|---|---:|---|
| `TEXT` | 1 | `CF_TEXT`, `CF_OEMTEXT`, `CF_UNICODETEXT` |
| `IMAGE` | 2 | `CF_BITMAP`, `CF_METAFILEPICT`, `CF_DIB`, `CF_DIBV5`, `CF_ENHMETAFILE`, `CF_TIFF`, `CF_DSPBITMAP`, `CF_DSPMETAFILEPICT`, `CF_DSPENHMETAFILE`, либо любое имя из `IMAGE_NAMES` |
| `FILES` | 4 | `CF_HDROP`, либо любое имя из `FILE_NAMES` |

Получившийся набор битов расшифровывается так:

| Накопленные биты | Итоговый `BufferKind` |
|---|---|
| `0` | `BufferKind::Empty` |
| `1` | `BufferKind::Text` |
| `2` | `BufferKind::Image` |
| `4` | `BufferKind::Files` |
| любое другое (два и более из 1/2/4) | `BufferKind::Mixed` |

Локаль (`CF_LOCALE`) и `CF_NULL` биты накопления не меняют, поэтому и итоговый вид не меняют. Это сознательно: они сопровождают текст, но собственного смыслового типа не несут.

```mermaid
flowchart TD
    Start(["buffer_kind(listed)"]) --> Init["kinds = 0 (биты TEXT=1, IMAGE=2, FILES=4)"]
    Init --> Loop{"Есть ещё записи формата?"}
    Loop -->|No| Decode["Разобрать битовую маску 'kinds' → BufferKind"]
    Decode --> Result(["Вернуть BufferKind"])
    Loop -->|Yes| Pick{"Текущая пара (id, name)"}
    Pick --> CheckText{"id ∈ {CF_TEXT, CF_OEMTEXT,<br/>CF_UNICODETEXT}?"}
    CheckText -->|Yes| MarkText["kinds |= TEXT"]
    CheckText -->|No| MaybeImage
    MarkText --> MaybeImage{"id ∈ {bitmap/metafile/dib/*DIBV5/*ENHMETAPIC/*TIFF/*DSP...}<br/>или name ∈ IMAGE_NAMES?"}
    MaybeImage -->|Yes| MarkImage["kinds |= IMAGE"]
    MaybeImage -->|No| MaybeFiles
    MarkImage --> MaybeFiles{"id == CF_HDROP или name ∈ FILE_NAMES?"}
    MaybeFiles -->|Yes| MarkFiles["kinds |= FILES"]
    MaybeFiles -->|No| More
    MarkFiles --> More["Следующая запись"]
    More --> Loop
```

**Источники диаграммы**
- [clipboard.rs:134-171](file://crates/win/src/clipboard.rs#L134-L171)

**Источники раздела**
- [clipboard.rs (is_text_format):69-73](file://crates/win/src/clipboard.rs#L69-L73)
- [clipboard.rs (CONTENT_NAMES):90-131](file://crates/win/src/clipboard.rs#L90-L131)
- [clipboard.rs:134-171](file://crates/win/src/clipboard.rs#L134-L171)

### Справочные константы открытия устройств

Короткие строковые константы «устройство-подобных» открытий живут не в этом модуле, а в `crates/win/src/console.rs`: `CONOUT$` (консоль стандартного вывода), `CONIN$` (консоль стандартного ввода) и `NUL` (приёмник пустого устройства). Это обычное для Windows именование псевдо-устройств, открываемых через файловые дескрипторы, и к таксономии форматов буфера отношения они не имеют.

**Источники раздела**
- [console.rs (open_device):34-65](file://crates/win/src/console.rs#L34-L65)

## Обзор архитектуры

Реестр форматов лежит ниже `WinClipboard::peek()` / `WinClipboard::restore()`. Поток такой: перечислить форматы → классифицировать каждый через `is_text_format`, `is_content_format`, `is_object_handle`, `is_line_copy_marker` → агрегировать через `buffer_kind` → прочитать и сохранить байты поддерживаемых форматов, пропустив дескрипторы объектов и маркеры.

```mermaid
sequenceDiagram
    participant Caller as "движок Switch"
    participant WC as "WinClipboard"
    participant Enum as "EnumClipboardFormats"
    participant Name as "GetClipboardFormatNameW"
    participant Peek as "вспомогательные функции peek/чтения"
    participant Restore as "restore()"
    participant Sys as "буфер обмена Win32"

    Caller->>WC: peek()
    WC->>Sys: OpenClipboard(owner)
    WC->>Enum: EnumClipboardFormats()
    loop по одному разу на id
      Enum-->>WC: следующий id
      WC->>Name: GetClipboardFormatNameW(id)
      Name-->>WC: имя
      WC->>Peek: is_content_format(id, name)?
      Peek-->>WC: да/нет (содержимое?)
      WC->>Peek: is_object_handle(id, name)?
      Peek-->>WC: да/нет (небезопасный lock)
      WC->>Peek: is_line_copy_marker(name)?
      Peek-->>WC: флаг маркера
    end
    WC->>WC: buffer_kind(&listed)
    WC->>Sys: CloseClipboard()
    WC-->>Caller: резервная копия + BufferKind + флаг маркера строк

    Caller->>Restore: restore()
    Restore->>Sys: OpenClipboard(owner)
    Restore->>Restore: buffer_kind(&listed) снова
    Restore->>Sys: SetClipboardData(...) для каждого сохранённого формата
    Restore->>Sys: CloseClipboard()
```

**Источники диаграммы**
- [clipboard.rs (peek):566-593](file://crates/win/src/clipboard.rs#L566-L593)

## Подробный анализ компонентов

### Текстовые форматы против настоящего содержимого

Именно это разделение решает, может ли конвейер идти дальше. Текстовые форматы при проходе копирования байтов можно игнорировать: нужную кодировку движок вставит сам. Форматы содержимого при потере дают необратимые искажения, поэтому на них шаг буфера обмена прекращается.

| Предикат | Правило решения | Примеры, дающие `true` | Негативные примеры |
|---|---|---|---|
| `is_text_format` | id совпадает с одним из пяти текстовых/служебных id | `CF_TEXT` (1), `CF_OEMTEXT` (7), `CF_UNICODETEXT` (13), `CF_LOCALE` (16), `CF_NULL` (0) | `CF_HDROP` (15), `CF_BITMAP` (2), динамический `"HTML Format"` (49726) |
| `is_content_format` | id из семейств bitmap/metafile/hdrop/dsp **или** имя в `CONTENT_NAMES` | `CF_BITMAP`, `CF_DIB`, `CF_ENHMETAFILE`, `CF_HDROP`, `CF_DIBV5`, `CF_TIFF`, `"HTML Format"` | `CF_LOCALE`, `CF_NULL`, `"MSDEVLineSelect"` |
| `is_object_handle` | id — это `CF_BITMAP`/`CF_ENHMETAFILE` **или** имя в `OBJECT_HANDLE_NAMES` | `CF_BITMAP` (2), `CF_ENHMETAFILE` (14), `"DataObject"`, `"Ole Private Data"` | `CF_UNICODETEXT`, `CF_DIB`, `CF_HDROP`, `"MSDEVLineSelect"` |
| `is_line_copy_marker` | name совпадает с одним из двух тегов Visual Studio | `"MSDEVLineSelect"`, `"VisualStudioEditorOperationsLineCutCopyClipboardTag"` | `"HTML Format"`, `"CF_LOCALE"`, `"QEX Switch Probe"` |

**Источники раздела**
- [clipboard.rs:69-73](file://crates/win/src/clipboard.rs#L69-L73)
- [clipboard.rs:90-115](file://crates/win/src/clipboard.rs#L90-L115)
- [clipboard.rs:193-199](file://crates/win/src/clipboard.rs#L193-L199)

### Почему `CONTENT_NAMES` нельзя сопоставить по id

`HTML Format`, `Rich Text Format` и `XML Spreadsheet` приложения регистрируют в рантайме под динамически назначенным числовым идентификатором. Стабильного значения из `WinUser.h` для них нет, поэтому проверка только по id промахнётся мимо реального содержимого. Единственный надёжный способ их опознать — сопоставление расшифрованного Unicode-имени, которое возвращает `GetClipboardFormatNameW`; поэтому `is_content_format` принимает оба параметра и коротко замыкается по таблице имён.

**Источники раздела**
- [clipboard.rs:90-101](file://crates/win/src/clipboard.rs#L90-L101)

### `OBJECT_HANDLE_NAMES` и наблюдение о повреждении кучи

`OBJECT_HANDLE_NAMES` группирует дескрипторы, которые **не** являются блоками `HGLOBAL`: ссылки COM `IDataObject` и приватные OLE-данные. `GlobalLock`, применённый к дескриптору растра или `HENHMETAFILE`, портит кучу процесса. Замеры 2026-12-05: снимок экрана родом из `.NET` (типы `DataObject`, `System.Drawing.Bitmap`, `CF_BITMAP`, `Ole Private Data`) дал `Application Error` с исключением `0xc0000374` (`STATUS_HEAP_CORRUPTION`) в `ntdll.dll` ровно на шаге снимка буфера. Дополнительно попытка записать такие дескрипторы обратно тотчас падает на `SetClipboardData(id, 7)` с `STATUS_HEAP_CORRUPTION`. Классификатор и существует, чтобы полностью их пропускать, а не ронять конвейер переключения.

**Источники раздела**
- [clipboard.rs (OBJECT_HANDLE_NAMES):103-115](file://crates/win/src/clipboard.rs#L103-L115)

### `LINE_COPY_MARKERS`: семантика копирования строки в Notepad++

Notepad++ показывает тонкое поведение, зафиксированное в наблюдениях:

| Сценарий | Текст в буфере | Теги на месте? |
|---|---|---|
| Ctrl+C без выделения | `мама123fff\r\n` (12 символов) | Оба тега на месте |
| Ctrl+C с выделением Home+Shift+End | `мама123fff` (10 символов) | Отсутствуют |
| Shift+Down выделяет строку целиком (с переводом строки) | `мама123fff\r\n` (12 символов) | Отсутствуют |

Присутствие тега коррелирует с *отсутствием выделения*, а не с «строка скопирована». Поскольку `GetClipboardData` по таким id с тегами возвращает `null` с `ERROR_INVALID_HANDLE` (код ошибки 6), а их возврат вызывает `STATUS_HEAP_CORREPTION`, теги используются **только как наблюдение**: если они есть, выделения не было, и пытаться вставить замену не стоит. Из `is_content_format` они исключены именно для того, чтобы никогда не попадали в путь восстановления.

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Tagged : "перечисление нашло тег MSDEVLineSelect"
    Idle --> Untagged : "тег не найден"
    Tagged --> ObserveOnly : "GetClipboardData(id) == null + ERROR_INVALID_HANDLE"
    Untagged --> ObserveOnly
    ObserveOnly --> NoInsertion : "маркер означает отсутствие выделения → пропустить замену"
    ObserveOnly --> NormalRestore : "обычный путь содержимого"
    NoInsertion --> Idle
    NormalRestore --> Idle
```

**Источники диаграммы**
- [clipboard.rs (LINE_COPY_MARKERS):173-199](file://crates/win/src/clipboard.rs#L173-L199)

**Источники раздела**
- [clipboard.rs (LINE_COPY_MARKERS):173-199](file://crates/win/src/clipboard.rs#L173-L199)

### Конкретные примеры кода на типовых входах

Примеры ниже описывают типовые вызовы и ожидаемые результаты; они напрямую соответствуют тест-кейсам в том же файле.

| Помощник | Типовой вход | Ожидаемый результат |
|---|---|---|
| `is_text_format(CF_UNICODETEXT)` | `(13, "CF_UNICODETEXT")` | `true` |
| `is_text_format(CF_TEXT)` | `(1, "CF_TEXT")` | `true` |
| `is_text_format(CF_LOCALE)` | `(16, "CF_LOCALE")` | `true` |
| `is_text_format(CF_NULL)` | `(0, "CF_NULL")` | `true` |
| `is_text_format(CF_HDROP)` | `(15, "CF_HDROP")` | `false` |
| `is_content_format(CF_HDROP, _)` | `(15, "CF_HDROP")` | `true` |
| `is_content_format(49_726, "HTML Format")` | динамический id HTML | `true` |
| `is_content_format(CF_LOCALE, _)` | `(16, "CF_LOCALE")` | `false` |
| `is_content_format(CF_NULL, _)` | `(0, "CF_NULL")` | `false` |
| `is_content_format(49_728, "MSDEVLineSelect")` | id маркера редактора | `false` |
| `is_content_format(49_730, "QEX Switch Probe")` | id тестового зонда | `false` |
| `is_object_handle(CF_BITMAP, _)` | `(2, "CF_BITMAP")` | `true` |
| `is_object_handle(49_700, "DataObject")` | динамическая ссылка OLE | `true` |
| `is_object_handle(CF_ENHMETAFILE, _)` | `(14, "CF_ENHMETAFILE")` | `true` |
| `is_object_handle(CF_UNICODETEXT, _)` | `(13, "CF_UNICODETEXT")` | `false` |
| `is_line_copy_marker("MSDEVLineSelect")` | тег редактора | `true` |
| `is_line_copy_marker("QEX Switch Probe")` | тестовый тег | `false` |

Для `buffer_kind` в тестах проверяются типовые списки:

| Входной список | Накопленные биты | `BufferKind` |
|---|---:|---|
| `[(CF_DIB, _), (CF_BITMAP, _), (CF_DIBV5, _)]` | `IMAGE = 2` | `BufferKind::Image` |
| Только текстовые id | `TEXT = 1` | `BufferKind::Text` |
| Только id списков файлов | `FILES = 4` | `BufferKind::Files` |
| Пустой список | `0` | `BufferKind::Empty` |
| Смесь текста и изображения | `1 \| 2 = 3` | `BufferKind::Mixed` |

**Источники раздела**
- [clipboard.rs:866-915](file://crates/win/src/clipboard.rs#L866-L915)
- [clipboard.rs:939-955](file://crates/win/src/clipboard.rs#L939-L955)
- [clipboard.rs:1002-1010](file://crates/win/src/clipboard.rs#L1002-L1010)

### Полная таблица группировки форматов

| Категория | Id | Имя | Сработавший классификатор |
|---|---:|---|---|
| Текст | 1 | `CF_TEXT` | `is_text_format` ✓ |
| Текст | 7 | `CF_OEMTEXT` | `is_text_format` ✓ |
| Текст | 13 | `CF_UNICODETEXT` | `is_text_format` ✓ |
| Служебный | 16 | `CF_LOCALE` | `is_text_format` ✓ (спутник) |
| Служебный | 0 | `CF_NULL` | `is_text_format` ✓ (страж пустоты) |
| Содержимое / изображение | 2 | `CF_BITMAP` | `is_content_format` ✓, `is_object_handle` ✓ |
| Содержимое / изображение | 3 | `CF_METAFILEPICT` | `is_content_format` ✓, `is_object_handle` ✗ |
| Содержимое / изображение | 8 | `CF_DIB` | `is_content_format` ✓ |
| Содержимое / изображение | 14 | `CF_ENHMETAFILE` | `is_content_format` ✓, `is_object_handle` ✓ |
| Содержимое / изображение | 17 | `CF_DIBV5` | `is_content_format` ✓ |
| Содержимое / изображение | 19 | `CF_TIFF` | `is_content_format` ✓ |
| Содержимое / изображение (динамический) | разный | `PNG` | `is_content_format` ✓ через `IMAGE_NAMES` |
| Содержимое / файлы | 15 | `CF_HDROP` | `is_content_format` ✓, `is_object_handle` ✗ |
| Содержимое / файлы (динамический) | разный | `FileGroupDescriptor` / `FileGroupDescriptorW` / `FileName` / `FileNameW` | `is_content_format` ✓ через `FILE_NAMES` |
| Содержимое (разметка, динамический) | разный | `HTML Format` / `Rich Text Format` / `XML Spreadsheet` | `is_content_format` ✓ через `CONTENT_NAMES` |
| Служебный / маркер | разный | `MSDEVLineSelect` / `VisualStudioEditorOperationsLineCutCopyClipboardTag` | `is_line_copy_marker` ✓ |
| Дескриптор объекта (динамический) | разный | `DataObject` / `Ole Private Data` | `is_object_handle` ✓ |

**Источники раздела**
- [clipboard.rs:28-131](file://crates/win/src/clipboard.rs#L28-L131)
- [clipboard.rs:69-115](file://crates/win/src/clipboard.rs#L69-L115)
- [clipboard.rs:134-199](file://crates/win/src/clipboard.rs#L134-L199)

## Анализ зависимостей

Реестр зависит только от Win32-FFI-поверхности, которую даёт крейт `windows`. Он импортирует `Handle` и `HGlobal` из `Win32::Foundation`, COM-типы из `Win32::System::Com`, операции с буфером обмена из `Win32::System::DataExchange`, операции с памятью из `Win32::System::Memory` и OLE-интероп из `Win32::System::Ole`. Внутри потребляет типы `switch_core`: `Backup`, `BufferKind`, `Clipboard` и `Peek`, плюс `BackendError` из `switch_core::input`.

```mermaid
graph LR
    WIN_CLIP["crates/win/src/clipboard.rs"]
    WIN_CORE["switch_core::clipboard<br/>(Backup, BufferKind, Clipboard, Peek)"]
    WIN_INPUT["switch_core::input<br/>(BackendError)"]
    WIN32_FFI["windows::Win32 FFI<br/>DataExchange / Memory / Ole / Foundation / Com"]

    WIN_CLIP --> WIN_CORE
    WIN_CLIP --> WIN_INPUT
    WIN_CLIP --> WIN32_FFI
```

**Источники диаграммы**
- [clipboard.rs:1-27](file://crates/win/src/clipboard.rs#L1-L27)

**Источники раздела**
- [clipboard.rs:1-27](file://crates/win/src/clipboard.rs#L1-L27)

## Соображения по производительности

Классификация намеренно дешёвая: `is_text_format`, `is_content_format`, `is_object_handle` и `is_line_copy_marker` — это `matches!` по маленьким встроенным наборам плюс при необходимости поиск `contains(&name)` по срезу. `buffer_kind` делает ровно один проход по перечисленному списку форматов с накоплением через побитовое ИЛИ, то есть O(n) от числа форматов буфера, и ничтожно мало на фоне реальной работы `GlobalLock`/копирования, которая идёт позже. Самый заметный расход — декодирование имён через `GetClipboardFormatNameW` для каждого id, а окружающий код и так делает его ради перечисления. Сам реестр сверху ни лишнего сканирования, ни аллокаций не добавляет.

## Руководство по устранению неполадок

### `STATUS_HEAP_CORRUPTION` из `SetClipboardData` на дескрипторах, принадлежащих редактору

**Симптом:** процесс падает сразу после переключения, часто с диалогом `Application Error` и исключением `0xc0000374`, корень которого в `ntdll.dll`.

**Причина:** в буфере есть формат, чей дескриптор не является блоком глобальной памяти — обычно `"DataObject"`, `"Ole Private Data"`, `CF_BITMAP` или `CF_ENHMETAFILE`. Запись такого дескриптора обратно через `SetClipboardData` портит кучу. Наблюдения 2026-12-05 связывают это со снимками экрана, которые кладут приложения .NET через `System.Drawing.Bitmap` вместе с `CF_BITMAP`. Аудит 2026-12-08 (пункт 1.3) добавил к списку опасных дескрипторов `CF_PALETTE` (9): он не покрыт `is_object_handle`, поэтому до исправления остаётся возможным путём к тому же отказу.

**Решение:** проследить, чтобы `is_object_handle(id, name)` проверялся **до** любой попытки восстановить формат, и чтобы соответствующая запись была исключена из прохода `SetClipboardData`. Также убедиться, что `is_content_format` отвергает `CF_LOCALE` и `CF_NULL`, а маркеры копирования строк игнорируются полностью и до восстановления не доходят.

**Чек-лист диагностики:**
1. Убедиться, что проблемная пара id/имя покрыта `is_object_handle`.
2. Проверить, что фильтр восстановления исключает записи `is_object_handle`.
3. Убедиться, что маркеры копирования строк отсекает `is_line_copy_marker` и что они не отнесены к содержимому.
4. Перезапустить с зондами из файла (`clip/probe.rs`, живые логи редактора), чтобы поймать точный id, вызвавший падение.

Приоритетный тест аудита (§6, пункт 3): таблица стандартных форматов — `is_content_format`/`is_object_handle`/`buffer_kind` по id 1…18 из `WinUser.h`. Дешёвый юнит ловит любую будущую опечатку в константе, в том числе `CF_TIFF = 19` вместо 6.

**Источники раздела**
- [clipboard.rs:103-115](file://crates/win/src/clipboard.rs#L103-L115)
- [clipboard.rs:173-199](file://crates/win/src/clipboard.rs#L173-L199)

### Чтение `MSDEVLineSelect` / `VisualStudioEditorOperationsLineCutCopyClipboardTag` возвращает `ERROR_INVALID_HANDLE`

**Симптом:** `GetClipboardData(id)` возвращает `NULL`, последнее значение ошибки — 6 (`ERROR_INVALID_HANDLE`), хотя формат по-прежнему виден в `EnumClipboardFormats`.

**Причина:** это служебные теги редактора, а не форматы с полезной нагрузкой. Они сообщают «строку скопировали без выделения» и не имеют доступной памяти за собой. Читать или писать их — фатально; правильно относиться к одному их присутствию как к наблюдательному флагу и пропускать при восстановлении.

**Источники раздела**
- [clipboard.rs (MSDEVLineSelect):173-199](file://crates/win/src/clipboard.rs#L173-L199)

## Заключение

Реестр форматов в `crates/win/src/clipboard.rs` — это компактный жёстко заданный снимок известных буферных идиом Win32 и лёгкая таблица расширений по имени. Четыре предиката проводят ясную границу между безопасными к игнорированию текстовыми/служебными форматами, настоящей полезной нагрузкой, небезопасными дескрипторами объектов и односторонними служебными маркерами редакторов. `buffer_kind` затем сжимает эту систематику в трёхбитный накопитель (`TEXT=1`, `IMAGE=2`, `FILES=4`) и даёт `Empty`, `Text`, `Image`, `Files` или `Mixed`, сознательно игнорируя локаль и пустые стражи. Вместе эти решения позволяют движку делать снимки буфера целиком и восстанавливать его точно — даже когда браузер приносит разметку, Explorer — сброс файлов, редактор — теги выделения, а COM владеет дескрипторами, которые иначе испортили бы кучу процесса.

## Приложения

### Приложение A: краткое обоснование решений в шапке модуля

- Полный снимок обязателен: движок подменяет выделенный текст в окне запущенного приложения и обязан вернуть буфер ровно таким, каким тот был.
- Копировать нужно байты каждого формата, а не только текст: браузеры кладут `HTML Format` и `Rich Text Format` рядом с `CF_UNICODETEXT`; Explorer кладёт `CF_HDROP` со списком файлов.
- Вызовы Win32 требуют `unsafe`-блоков вокруг сырых указателей и блоков памяти, и правила владения надо соблюдать: `SetClipboardData` передаёт владение блоками системе, `GetClipboardData` возвращает блоки, принадлежащие системе, — их можно только читать, а форматам с отложенной отрисовкой нужен круг через OLE `IDataObject::GetData`.

**Источники раздела**
- [clipboard.rs:1-27](file://crates/win/src/clipboard.rs#L1-L27)

### Приложение B: указатель поверхности API

| Символ | Вид | Форма сигнатуры | Где определён |
|---|---|---|---|
| `CF_TEXT` | `const u32` | `1` | ~строка 46 |
| `CF_BITMAP` | `const u32` | `2` | ~строка 47 |
| `CF_OEMTEXT` | `const u32` | `7` | ~строка 48 |
| `CF_UNICODETEXT` | `const u32` | `13` | ~строка 50 |
| `CF_HDROP` | `const u32` | `15` | ~строка 52 |
| `CF_METAFILEPICT` | `const u32` | `3` | ~строка 54 |
| `CF_DIB` | `const u32` | `8` | ~строка 55 |
| `CF_ENHMETAFILE` | `const u32` | `14` | ~строка 56 |
| `CF_DIBV5` | `const u32` | `17` | ~строка 57 |
| `CF_TIFF` | `const u32` | `19` | ~строка 59 |
| `CF_DSPBITMAP` | `const u32` | `0x82` | ~строка 60 |
| `CF_DSPMETAFILEPICT` | `const u32` | `0x83` | ~строка 61 |
| `CF_DSPENHMETAFILE` | `const u32` | `0x8E` | ~строка 62 |
| `CF_LOCALE` | `const u32` | `16` | ~строка 64 |
| `CF_NULL` | `const u32` | `0` | ~строка 66 |
| `is_text_format` | `fn` | `(id: u32) -> bool` | ~строка 69 |
| `CONTENT_NAMES` | `&[&str]` | `["HTML Format", "Rich Text Format", "XML Spreadsheet"]` | ~строка 90 |
| `is_content_format` | `fn` | `(id: u32, name: &str) -> bool` | ~строка 92 |
| `OBJECT_HANDLE_NAMES` | `&[&str]` | `["DataObject", "Ole Private Data"]` | ~строка 111 |
| `is_object_handle` | `fn` | `(id: u32, name: &str) -> bool` | ~строка 113 |
| `IMAGE_NAMES` | `&[&str]` | `["PNG"]` | ~строка 119 |
| `FILE_NAMES` | `&[&str]` | четыре имени списков файлов | ~строка 122 |
| `buffer_kind` | `fn` | `(listed: &[(u32, String)]) -> BufferKind` | ~строка 134 |
| `LINE_COPY_MARKERS` | `&[&str]` | два тега Visual Studio | ~строка 193 |
| `is_line_copy_marker` | `fn` | `(name: &str) -> bool` | ~строка 198 |

**Источники раздела**
- [clipboard.rs:28-199](file://crates/win/src/clipboard.rs#L28-L199)

# Конвейер снимка, сканирования и отложенной OLE-отрисовки

<cite>
**Файлы, на которые ссылается этот документ**   
- [clipboard.rs](file://crates/win/src/clipboard.rs)
- [clipboard.rs](file://crates/core/src/clipboard.rs)
- [Cargo.toml](file://crates/win/Cargo.toml)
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

## Введение
Этот документ объясняет конвейер сканирования буфера обмена и снятия снимка, реализованный для Windows: как `WinClipboard` открывает буфер, перечисляет форматы, относит их к `BufferKind`, читает содержимое блоков, отступает к форматам с отложенной OLE-отрисовкой и возвращает безопасный с точки зрения владения `Backup`. Параллельно разбирается публичная модель из `switch-core`: `Peek`, `Backup` и `BufferKind`, включая контракт на уровне полей, на который опирается движок (`lost` и `lost_content`, `is_safe_to_replace()`). Цель — чтобы каждое место вызова, каждое правило владения и каждая точка решения были прослеживаемы до строк кода; схемы и таблица решений рассчитаны на читателей, которые не глубоко знакомы с Win32.

## Структура проекта
Подсистема буфера обмена Windows живёт в одном крейте (`switch-win`) и зависит от крейда ядра.

```mermaid
graph TB
    subgraph "switch-core"
        CoreClip["crates/core/src/clipboard.rs<br/>Peek / Backup / BufferKind / Clipboard trait"]
    end

    subgraph "switch-win"
        WinClip["crates/win/src/clipboard.rs<br/>WinClipboard impl"]
        Cargo["crates/win/Cargo.toml"]
    end

    Cargo --> CoreClip
    WinClip --> CoreClip
```

**Источники диаграммы**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)

**Источники раздела**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)
- [clipboard.rs:1-80](file://crates/core/src/clipboard.rs#L1-L80)

## Основные компоненты
Ядро объявляет три публичных типа и два трейта.

| Тип | Модуль | Поля | Назначение |
| --- | --- | --- | --- |
| `BufferKind` | core | перечисление | `Empty`, `Text`, `Image`, `Files`, `Mixed`. Считается по списку форматов **до** любого чтения байтов; решает, что захватывать и как потом восстанавливать. |
| `Peek` | core | `text: Option<String>`<br/>`extra: Vec<String>`<br/>`whole_line: bool`<br/>`kind: BufferKind` | Лёгкий взгляд на буфер без побочных эффектов: читаемый текст, имена нетекстовых форматов и флаг пометки «вся строка», который нужен движку. |
| `Backup` | core | `captured: Vec<String>`<br/>`lost: Vec<String>`<br/>`lost_content: Vec<String>`<br/>`kind: BufferKind` | Полная запись снимка. `captured` — id, чьи байты прочитаны. `lost` — форматы, чтение которых отвергнуто либо вернуло null. `lost_content` — то подмножество `lost`, которое безвозвратно испортит данные пользователя (изображения, файлы, rich text, HTML). |
| `Backup::is_safe_to_replace()` | core | `self.lost_content.is_empty()` | Истина, когда не потеряно ничего *существенного*; конвейер может идти дальше, потому что потери сводятся к служебным пометкам (например, маркерам строки в редакторе), которые всё равно не восстанавливаются. |

Ключевые контракты, на которых строятся решения движка:
- `Peek::extra` содержит только имена нетекстовых форматов; `Peek::kind` повторяет `Backup::kind` — так просмотр перед операцией и снимок после неё согласованы.
- `Peek::whole_line` сообщает движку, что Ctrl+C без выделения скопировал целую строку — путь вставки для неё обязан быть подавлен.
- `Backup::lost_content` — единственный критерий полного отказа трогать буфер (итог `NotRestorable`), а одно лишь `Backup::lost` конвейер не останавливает.
- `Backup::kind` — ровно тот тип, что вычислен по списку форматов до любого доступа к байтам, поэтому `restore` работает с той же классификацией, что и `snapshot`.

**Источники раздела**
- [clipboard.rs:1-186](file://crates/core/src/clipboard.rs#L1-L186)
- [clipboard.rs:187-293](file://crates/core/src/clipboard.rs#L187-L293)
- [clipboard.rs:294-566](file://crates/core/src/clipboard.rs#L294-L566)

## Обзор архитектуры
Конвейер — последовательность чётко определённых фаз. У каждой есть точка входа, свои инварианты и условие выхода.

```mermaid
flowchart TD
    A["snapshots()<br/>сброс состояния снимка"] --> B["list_formats()<br/>open → EnumClipboardFormats → format_name → close"]
    B --> C["buffer_kind(listed)<br/>классификация ДО доступа к байтам"]
    C --> D["read_blocks(&listed)<br/>по форматам: copy_format → GlobalLock→slice→copy→GlobalUnlock"]
    D --> E{"байты?"}
    E -->|"Some"| F["backup.push((id, bytes))<br/>captured.push(name)"]
    E -->|"None"| G{"is_object_handle(id,name)?"}
    G -->|"Да"| H["lost → служебный дескриптор<br/>через OLE не перезапросить"]
    G -->|"Нет"| I["pending → обход через OLE"]
    I --> J["ensure_com + render_pending<br/>OleGetClipboard → IDataObject::GetData<br/>FORMATETC/DVASPECT_CONTENT/TYMED_HGLOBAL"]
    J --> K{"rendered[id]?"}
    K -->|"Да"| F
    K -->|"Нет"| H
    F --> L["CF_LOCALE | CF_NULL пропущены<br/>добавлены системой, SetClipboardData может отвергнуть"]
    H --> M["снисхождение к изображениям:<br/>при типе Image/Mixed потеря CF_BITMAP не смертельна"]
    M --> N["Сборка Backup{captured, lost, lost_content, kind}"]
```

**Источники диаграммы**
- [clipboard.rs:620-770](file://crates/win/src/clipboard.rs#L620-L770)
- [clipboard.rs:560-620](file://crates/win/src/clipboard.rs#L560-L620)
- [clipboard.rs:430-560](file://crates/win/src/clipboard.rs#L430-L560)

**Источники раздела**
- [clipboard.rs:560-770](file://crates/win/src/clipboard.rs#L560-L770)

## Подробный анализ компонентов

### Жизненный цикл open/close с повторами и паузами
`open()` забирает буфер обмена, назначив окном-владельцем окно процесса. Он делает `tries.max(1)` попыток, при неудаче повторяя после паузы `pause`. Когда все попытки исчерпаны, формируется описательное сообщение `BackendError::Clipboard` с числом попыток и длительностью паузы между ними. `close()` при ошибке не делает ничего: буфер либо уже закрыт, либо мы его вообще не открывали.

Места вызова:
- `open()` внутри `peek()` — для `format_ids()` и `read_text()`.
- `open()` / `close()` обрамляют `list_formats()`.
- `open()` / `close()` обрамляют каждую итерацию `read_blocks(&listed)`.

**Источники раздела**
- [clipboard.rs:220-260](file://crates/win/src/clipboard.rs#L220-L260)
- [clipboard.rs:470-560](file://crates/win/src/clipboard.rs#L470-L560)

### Перечисление в `format_ids()`
`format_ids()` вызывает `EnumClipboardFormats(0)`, чтобы начать цепочку, и продолжает вызывать `EnumClipboardFormats(prev_id)`, пока результат не станет 0, накапливая каждый id. Обращение с `0` начинает перечисление; тот же `0` его и завершает, поэтому обрабатывать отдельный страж-маркер не нужно.

```mermaid
sequenceDiagram
    participant W as "WinClipboard::list_formats"
    participant OS as "EnumClipboardFormats"
    W->>OS: EnumClipboardFormats(0)
    OS-->>W: first id or 0
    loop id != 0
        W->>OS: EnumClipboardFormats(id)
        OS-->>W: next id or 0
    end
```

**Источники диаграммы**
- [clipboard.rs:262-275](file://crates/win/src/clipboard.rs#L262-L275)
- [clipboard.rs:560-620](file://crates/win/src/clipboard.rs#L560-L620)

### `format_name(id)` и таблица запасных имён для встроенных id
`format_name(id)` сначала пробует `GetClipboardFormatNameW` в стековый буфер из 256 элементов `u16`. Если вызов возвращает положительную длину, срез UTF-16 конвертируется в `String` с потерями (lossy). Иначе id сверяется с зашитой таблицей известных стандартных id (Unicode text, text, OEM text, locale, null, HDROP, bitmap, metafile pict, DIB, enh metafile, DIBV5, TIFF); всё остальное получает общий ярлык `"формат #{id}"`.

Запасной вариант существует потому, что зарегистрированные форматы получают динамические id, которым ОС имени не выдаёт, а встроенные id опознаются по номеру.

**Источники раздела**
- [clipboard.rs:277-320](file://crates/win/src/clipboard.rs#L277-L320)

### Чтение одного блока: `copy_block`
`copy_block(block: HGLOBAL)` — атомарная единица безопасного чтения памяти:

1. Если указатель нулевой, вернуть `None`.
2. `GlobalLock`, чтобы закрепить перемещаемый глобальный блок.
3. Если блокировка вернула null, вызвать для блока `GlobalUnlock` и вернуть `None`.
4. `GlobalSize`, чтобы узнать длину.
5. Собрать срез `&[u8]` по заблокированной памяти и сразу `.to_vec()` — данные копируются из принадлежащей системе памяти в принадлежащий Rust `Vec<u8>`.
6. `GlobalUnlock` для блока.

Зачем собственный `Vec<u8>` и никаких изменений: блокировка даёт лишь временный доступ на чтение; копирование гарантирует, что данные переживут снятие блокировки, а запись в заблокированную область испортила бы системный учёт перемещаемых глобальных блоков. `copy_block` никогда не меняет блок и никогда его не освобождает.

**Источники раздела**
- [clipboard.rs:316-333](file://crates/win/src/clipboard.rs#L316-L333)

### Разбор по форматам: `copy_format(id, name)`
`copy_format` сразу выходит на объектных дескрипторах (растры, метакартинки, `DataObject`, `Ole Private Data`), где `GlobalLock` бессмысленен и разрушителен. Затем вызывается `GetClipboardData(id)`; нулевой результат передаётся наверх как `None`, что означает «отложенная отрисовка либо отсутствие формата». С корректным дескриптором управление переходит к `copy_block`.

**Источники раздела**
- [clipboard.rs:335-347](file://crates/win/src/clipboard.rs#L335-L347)
- [clipboard.rs:420-460](file://crates/win/src/clipboard.rs#L420-L460)

### Вспомогательные функции для текста: `utf16_text` и `read_text`
`read_text()` запрашивает `CF_UNICODETEXT` и, если байты пришли, передаёт их в `utf16_text`: тот трактует их как единицы UTF-16 little-endian (длина = число байтов / 2), срезает хвостовые NUL и возвращает `None` для пустой строки.

**Источники раздела**
- [clipboard.rs:380-398](file://crates/win/src/clipboard.rs#L380-L398)

### Двухфазность внутри `snapshot()`
Фаза 1 — перечислить и классифицировать, ещё до любого доступа к байтам:
- `list_formats()` вызывает `format_ids()` и `format_name` в рамках одной сессии open/close.
- `buffer_kind(&listed)` проходит по парам `(id, name)` и вычисляет `BufferKind` из битовых флагов (TEXT, IMAGE, FILES); неоднозначные сочетания разрешаются в `Empty` / `Text` / `Image` / `Files` / `Mixed`.

Фаза 2 — собрать блоки:
- `read_blocks(&listed)` повторяет open→перечислить и прочитать→close, делая одну дополнительную попытку, если список вернулся пустым.
- Для каждой тройки `(id, name, Option<Vec<u8>>)`:
  - `CF_LOCALE` и `CF_NULL` пропускаются (система добавляет их рядом с текстом, а `SetClipboardData` может их отвергнуть).
  - `Some(bytes)` → положить `(id, bytes)` в `backup` и добавить `name` в `captured`.
  - `None` и `is_object_handle(id, name)` → помечать как `lost` (через OLE с `TYMED_HGLOBAL` их не перезапросить).
  - Иначе `None` → относить в `pending` для обхода через OLE.

Обход через OLE для отложенных форматов:
- `render_pending(ids)` проходит по отложенным id. Объект буфера получается через `OleGetClipboard()` (COM инициализируется по требованию).
- Для каждого id собирается `FORMATETC { cfFormat, ptd: null, dwAspect: DVASPECT_CONTENT, lindex: -1, tymed: TYMED_HGLOBAL }` — требуется *только* HGLOBAL, что сознательно обходит распаковку пикселей растров и метакартинок.
- Вызов `IDataObject::GetData`; при успехе байты извлекаются через `take_medium(medium)`: он забирает значение из объединения (`std::ptr::read` по `STGMEDIUM`) и безусловно вызывает затем `ReleaseStgMedium` — иначе не освободятся ни полезная нагрузка, ни `pUnkForRelease`.
- Возвращается `HashMap<u32, Vec<u8>>` с ключом id; отсутствующие ключи остаются в `lost`.

Правила владения, вытекающие из этой конструкции:
- **Блоки, переданные в `SetClipboardData`, переходят системе.** После успешного `SetClipboardData` вызывающий не вправе освобождать блок — двойное освобождение портит кучу. Поэтому `put_bytes` на каждый id выделяет собственный блок, копирует в него байты, снимает блокировку и одним выражением передаёт владение.
- **Блоки из `GetClipboardData` принадлежат системе.** Мы только читаем их через `GlobalLock` → срез → `GlobalUnlock`, копируя наружу, чтобы не держать блокировку открытой внутри нашего кода.
- **`render_pending` требует *закрытого* буфера.** Комментарий в `snapshot()` говорит, что между перечислением и OLE-запросом буфер закрывается, чтобы владелец мог сам вызвать собственный `OpenClipboard` для отрисовки; `CoInitializeEx(COINIT_APARTMENTTHREADED)` вызывается лениво, а повторяющиеся вызовы считаются нормой.

```mermaid
sequenceDiagram
    participant Snap as "snapshot()"
    participant Open as "open()/close()"
    participant Enum as "EnumClipboardFormats"
    participant Read as "copy_format()/copy_block()"
    participant OLE as "render_pending()"
    participant COM as "CoInitializeEx/OleGetClipboard"
    participant Owner as "IDataObject::GetData"
    participant Free as "ReleaseStgMedium"

    Snap->>Open: open()
    Open->>Enum: EnumClipboardFormats(0..until 0)
    Enum-->>Open: id list
    Open->>Read: per-id GetClipboardData+GlobalLock
    Read-->>Open: Option<Vec<u8>>
    Open->>Open: close()
    Snap->>OLE: ensure_com()
    Snap->>COM: CoInitializeEx(COINIT_APARTMENTTHREADED)
    Snap->>OLE: OleGetClipboard()
    OLE->>Owner: GetData(FORMATETC cfFormat/dwAspect=TYMED_HGLOBAL)
    Owner-->>OLE: STGMEDIUM
    OLE->>Free: ReleaseStgMedium (after take_medium)
    Free-->>OLE: done
    OLE-->>Snap: HashMap<id, bytes>
```

**Источники диаграммы**
- [clipboard.rs:502-560](file://crates/win/src/clipboard.rs#L502-L560)
- [clipboard.rs:560-620](file://crates/win/src/clipboard.rs#L560-L620)

### Частный случай: снисхождение к `CF_BITMAP`
`CF_BITMAP` — это дескриптор `HBITMAP`, а не блок памяти, поэтому он относится к объектным дескрипторам и попадает в `lost`, когда вызван `GetClipboardData`. При этом реальные пиксели доступны как блоки памяти `CF_DIB`/`CF_DIBV5`. Если ранее вычисленный `kind` — `Image` или `Mixed`, отсутствие дескриптора растра не смертельно: пиксели у движка уже есть в форме DIB, так что избыточную обёртку можно безвредно отбросить. Приведённое в коде измерение: снимок экрана даёт `id=2 + id=8 ≈ 1.5 MB` плюс `id=17`, а Notepad++ вставляет изображение через `CF_DIB`.

Снисхождение применяется при фильтрации `lost_content`: записи, где `id == CF_BITMAP`, а тип — `Image`/`Mixed`, из `lost_content` исключаются, поэтому `is_safe_to_replace()` по-прежнему возвращает true.

**Источники раздела**
- [clipboard.rs:620-770](file://crates/win/src/clipboard.rs#L620-L770)
- [clipboard.rs:100-140](file://crates/win/src/clipboard.rs#L100-L140)

### Схема владения блоками памяти

```mermaid
flowchart LR
    Sys["системная глобальная память"] -- GetClipboardData --> Lock["GlobalLock"]
    Lock --> Slice["срез &[u8]"]
    Slice --> Copy["копия в собственный Vec<u8>"]
    Copy --> Unlock["GlobalUnlock"]
    Unlock --> Owned["Rust Vec<u8> — свой, изменяемый"]
    Owned --> Put["GlobalAlloc + put_bytes"]
    Put --> Set["SetClipboardData"]
    Set --> Sys
    note["После SetClipboardData блок принадлежит системе<br/>освобождать его повторно нельзя."]
```

**Источники диаграммы**
- [clipboard.rs:316-333](file://crates/win/src/clipboard.rs#L316-L333)
- [clipboard.rs:395-445](file://crates/win/src/clipboard.rs#L395-L445)

### Таблица решений по разбору форматов во время снимка

| Условие | Ветка | Результат |
| --- | --- | --- |
| Известный встроенный id, который обрабатывают `is_text_format` / `is_content_format` | Прямая обработка через `copy_format` | Байты → `captured`, если не null; иначе одна из веток ниже |
| Имя формата ∈ `CONTENT_NAMES` (`HTML Format`, `Rich Text Format`, `XML Spreadsheet`) | Считать контентным | Попадает в `lost_content`, если формат реально потерян |
| Имя формата ∈ `OBJECT_HANDLE_NAMES` (`DataObject`, `Ole Private Data`) | Объектный дескриптор — OLE пропускаем | Немедленная запись в `lost` |
| Имени нет в множествах контентных/объектных, а байты null | Путь отложенной отрисовки | Попадает в `pending` для OLE-запроса |
| `render_pending` не сработал или вернул null для id | Устаревший либо отложенный буфер | Запись в `lost` (и, возможно, в `lost_content`) |
| Парность `CloseClipboard` | У каждого `open()` обязан быть парный `close()` | Обеспечено в `list_formats()` и в каждой итерации `read_blocks()` |

**Источники раздела**
- [clipboard.rs:100-180](file://crates/win/src/clipboard.rs#L100-L180)
- [clipboard.rs:620-770](file://crates/win/src/clipboard.rs#L620-L770)

### Точки интеграции с движком: `recode_selection` сверяется с `Backup`
Конвейер `recode_selection` в ядре выполняет эти шаги, когда платформенный слой предоставил `Peek` и `Backup`:

1. Снят `snapshot()`; если `backup.is_safe_to_replace()` ложен, вернуть `Outcome::NotRestorable(backup.lost_content)`, не трогая ни ввод, ни буфер обмена.
2. Попытка копирования и цикл ожидания изменения буфера; пометка «вся строка» подавляет вставку.
3. Перекодировка, при неудаче — однократный откат к `select_word`.
4. Запись текста, вставка, повторное выделение вставленного диапазона, пауза `settle`, затем `restore()`.
5. Отказ застрахован: если наш `Ctrl+C` уже успел положить текст в буфер, `recode_pass` возвращает снимок до выхода по ошибке ([clipboard.rs:437-444](file://crates/core/src/clipboard.rs#L437-L444)), а обёртка `recode_selection` вызывает `restore()` на любом `Err` и дописывает в текст «буфер остался с нашей копией, снимок не вернулся: …», когда возврат тоже не удался ([clipboard.rs:312-343](file://crates/core/src/clipboard.rs#L312-L343)).

Значит, `Backup::lost_content` — самое важное для корректности поле: непустое значение оборонительно останавливает весь путь конвертации.

**Источники раздела**
- [clipboard.rs:294-566](file://crates/core/src/clipboard.rs#L294-L566)

## Анализ зависимостей

```mermaid
graph LR
    Core["core::clipboard<br/>Peek, Backup, BufferKind, Clipboard trait"]
    Win["win::clipboard<br/>WinClipboard, BufferKind, helpers"]
    OS["Win32 API<br/>OpenClipboard / EnumClipboardFormats<br/>GetClipboardFormatNameW<br/>GetClipboardData / SetClipboardData<br/>GlobalLock / GlobalSize / GlobalUnlock<br/>CoInitializeEx / OleGetClipboard<br/>IDataObject::GetData / ReleaseStgMedium"]
    Error["core::input::BackendError"]

    Win --> Core
    Win --> OS
    Win --> Error
```

**Источники диаграммы**
- [clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

Итог по связности:
- `WinClipboard` зависит от `switch_core::clipboard::{Backup, BufferKind, Peek, Clipboard}` и `switch_core::input::BackendError` — это единственные рёбра между крейтами.
- Все импорты Win32 изолированы внутри `crates/win`, ядро остаётся без GUI.
- Перечисление `BackendError` — единственный канал передачи ошибок буфера обмена наверх, включая сообщения об исчерпании попыток.

**Источники раздела**
- [clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Вопросы производительности
- **Бюджет повторов:** `tries: 20` при `pause: 15ms` ограничивает ожидание примерно 300 мс — это быстрее, чем дважды набрать хоткей.
- **Повторное чтение пустого списка:** и `list_formats`, и `read_blocks` делают ровно один дополнительный проход, если список вернулся пустым, под защитой условия `attempt >= 1`. Без него пустой снимок при восстановлении затёр бы реальный буфер пользователя.
- **Одна сессия `OpenClipboard` для перечисления и для чтения:** `list_formats` открывает и закрывает буфер один раз; `read_blocks` делает это на каждой итерации, но при пустом списке повторяет только раз — перечисление и чтение блоков намеренно разделены, чтобы `buffer_kind` всегда считался до любого доступа к байтам.
- **Стратегия выделения памяти:** `put_bytes` выделяет по одному перемещаемому глобальному блоку на id и пишет через `copy_nonoverlapping`, обходясь без временных аллокаций во время `SetClipboardData`.
- **Инициализация COM:** `CoInitializeEx` на простаивающем потоке дёшев и выполняется один раз; комментарий отмечает, что поток слушателя живёт до выхода процесса, поэтому `CoUninitialize` намеренно не вызывается.

[Источники не нужны: этот раздел даёт общие рекомендации]

## Руководство по устранению неполадок

| Симптом | Вероятная причина | Где смотреть | Подсказка по решению |
| --- | --- | --- | --- |
| `STATUS_HEAP_CORRUPTION` (0xc0000374) в `ntdll.dll` во время снимка | Запись через `SetClipboardData` дескриптора, принадлежащего редактору (например, тега пометки строки) | документация `is_content_format`, `put_bytes`, `snapshot` | Пометки строки в редакторе живут в дескрипторе, а не в блоке глобальной памяти; `SetClipboardData` по такому id обрушивает процесс. Пытаться восстановить их не нужно. |
| Нулевые указатели у форматов с отложенной отрисовкой | Владелец не предоставил HGLOBAL для запрошенного id | `render_pending` → `IDataObject::GetData` / `take_medium` | Отсутствующий ключ остаётся в `lost`. Через OLE здесь восстановимы только форматы, поддерживающие `TYMED_HGLOBAL`. |
| Взаимная блокировка или зависание после `open()` | После открытия отсутствует `close()` | `list_formats`, `read_blocks` — каждое тело обёрнуто в `open`/`close` | Каждый `open()` обязан иметь парный `close()`; `close` — помощник, который при незакрытом буфере не делает ничего, и им пользуются оба пути перечисления. |
| `BackendError::Clipboard("буфер занят...")` — попытки исчерпаны | Конкурирующий процесс держал буфер дольше, чем `tries × pause` | цикл повторов в `open()` | По умолчанию 20 попыток × 15 мс. Увеличивать `tries`/`pause` в конструкторе стоит лишь при необходимости; дефолт уже быстрее повторного набора хоткея. |
| `CO_E_NOTINITIALIZED` на пути OLE | COM не инициализирован в этом потоке | `ensure_com` | Вызывается лениво из `snapshot()`; повторяющиеся вызовы принимаются и игнорируются. |
| Дескриптор растра отсутствует, но изображение сохранено | Ожидаемо — дескриптор битама избыточен поверх `CF_DIB`/`CF_DIBV5` | фильтр снисхождения к `CF_BITMAP` в `snapshot()` при `kind` типа `Image`/`Mixed` | См. измерение: снимок экрана — `id=2 + id=8 ≈ 1.5 MB` плюс `id=17`, Notepad++ вставляет через `CF_DIB`. |
| `CF_LOCALE` / `CF_NULL` молча пропускаются | Система добавляет их рядом с текстом, а `SetClipboardData` может их отвергнуть | ветка пропуска в `snapshot()` | Ожидаемо: самостоятельного содержимого в них нет, они отсутствуют и в `captured`, и в `lost`. |

**Источники раздела**
- [clipboard.rs:220-260](file://crates/win/src/clipboard.rs#L220-L260)
- [clipboard.rs:502-560](file://crates/win/src/clipboard.rs#L502-L560)
- [clipboard.rs:620-770](file://crates/win/src/clipboard.rs#L620-L770)

## Заключение
Реализация `WinClipboard` превращает хрупкий асинхронный Win32-API буфера обмена в детерминированный двухфазный снимок: сначала перечисление и классификация, затем чтение блоков, а для форматов с отложенной отрисовкой — обход через OLE. Границы владения явны: пути `get` блокируют память и копируют из неё, пути `set` выделяют блок и передают владение, а `render_pending` детерминированно забирает и освобождает `STGMEDIUM`. Разделение `lost` и `lost_content` в модели `Backup` вместе с `is_safe_to_replace()` даёт движку точный контроль: не трогать буфер, когда существенное содержимое (изображения, файлы, rich text, HTML) невосстановимо, и спокойно переносить служебные потери вроде пометок о копировании строки в редакторе или избыточного дескриптора `CF_BITMAP` в буфере с изображением. Повторы, паузы и защита от пустого списка делают конвейер устойчивым к процессам-конкурентам, которые ненадолго захватывают буфер обмена.

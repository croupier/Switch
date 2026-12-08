# Format Registry & Classification

<cite>
**Referenced Files in This Document**
- [clipboard.rs](file://crates/win/src/clipboard.rs)
- [clipboard.rs (tests)](file://crates/win/src/clipboard.rs)
</cite>

## Table of Contents

1. [Introduction](#introduction)
2. [Project Structure](#project-structure)
3. [Core Components](#core-components)
4. [Architecture Overview](#architecture-overview)
5. [Detailed Component Analysis](#detailed-component-analysis)
6. [Dependency Analysis](#dependency-analysis)
7. [Performance Considerations](#performance-considerations)
8. [Troubleshooting Guide](#troubleshooting-guide)
9. [Conclusion](#conclusion)
10. [Appendices](#appendices)

## Introduction

The module `crates/win/src/clipboard.rs` owns the Win32 clipboard format registry used by the Windows backend of QEX Switch. Its central concern is not merely enumerating formats — it is deciding **what the buffer actually contains** so that the engine can safely substitute text into a target editor window and then restore the *entire original buffer exactly* afterwards.

That design choice drives the whole module: when the engine injects repointered/coded text into another application's window, the clipboard must be put back in the same shape it had before the switch. A partial copy would silently erase user data — for example, an image or file list someone had copied earlier. Consequently, the module insists on copying bytes of **all** formats, not only text. Browsers ship both `CF_UNICODETEXT` and richer variants such as `HTML Format` / `Rich Text Format`; Explorer ships `CF_HDROP` together with a file list. Historically, encountering any non-text format caused the pipeline to bail out entirely, breaking encoding precisely in the editors where it was needed most.

The file therefore declares a static, hard-coded snapshot of known Win32 clipboard formats plus a name-based registry for formats whose numeric id is allocated dynamically at runtime. On top of that snapshot it builds four classifier predicates (`is_text_format`, `is_content_format`, `is_object_handle`, `is_line_copy_marker`) and one kind-aggregation helper (`buffer_kind`). It also holds small device-open reference tables (`CONOUT$`, `CONIN$`, `NUL`) used elsewhere in the file, plus comprehensive tests covering every case.

## Project Structure

Only one source file participates in the format registry and classification layer; everything else lives inside it. The file mixes constants, classifiers, kind aggregation, and tests into a single module.

```mermaid
graph TB
    subgraph "crates/win/src/clipboard.rs"
        CONSTS["Constants<br/>CF_TEXT .. CF_NULL + DSP-*"]
        TABLES["Name tables<br/>CONTENT_NAMES / OBJECT_HANDLE_NAMES<br/>IMAGE_NAMES / FILE_NAMES / LINE_COPY_MARKERS"]
        CLASSIFIERS["Classifiers<br/>is_text_format()<br/>is_content_format(id, name)<br/>is_object_handle(id, name)<br/>is_line_copy_marker(name)"]
        KINDER["buffer_kind(listed)<br/>→ BufferKind"]
        USES["Consumers<br/>WinClipboard::restore() / peek()<br/>filter calls throughout the file"]
        TESTS["Tests<br/>is_* assertions + buffer_kind cases"]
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

**Diagram sources**
- [clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)

**Section sources**
- [clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)

## Core Components

This section enumerates every hard-coded constant declared in the file, its decimal value, and its role, then explains the classification families built upon them.

### Hard-coded Format Constants

| Constant | Decimal Value | Role in the Clipboard Snapshot |
|---|---:|---|
| `CF_TEXT` | 1 | Legacy ANSI/8-bit text. Recognized as textual so it is never routed to the generic-content path. |
| `CF_BITMAP` | 2 | Standard bitmap handle. Classified as content and as an object handle (`GlobalLock` does not apply). |
| `CF_OEMTEXT` | 7 | OEM character-set text. Treated as textual alongside `CF_TEXT`. |
| `CF_UNICODETEXT` | 13 | UTF-16LE GUI text — the primary read/write format for almost every graphical application. |
| `CF_METAFILEPICT` | 3 | Metafile picture content format. |
| `CF_DIB` | 8 | Device-independent bitmap bits. |
| `CF_ENHMETAFILE` | 14 | Enhanced metafile handle. Object-handle category because it is not a movable global memory block. |
| `CF_HDROP` | 15 | File-drop list produced by Explorer when files are copied. |
| `CF_DIBV5` | 17 | Modern DIB carrying a `BITMAPV5HEADER` alongside the pixel data. |
| `CF_TIFF` | 19 | TIFF image content. |
| `CF_LOCALE` | 16 | Text sidecar describing the text encoding/locale; explicitly **not** treated as separate content. |
| `CF_NULL` | 0 | Signals an empty entry encountered in formal-but-empty buffers. Not counted toward the buffer kind. |
| `CF_DSPBITMAP` | `0x82` = 130 | Display-palette bitmap variant used by some applications' delayed-rendering clipboard streams. |
| `CF_DSPMETAFILEPICT` | `0x83` = 131 | Display-palette metafile picture variant. |
| `CF_DSPENHMETAFILE` | `0x8E` = 142 | Display-palette enhanced metafile variant. |

Discrepancy with the SDK (2026-12-08 audit, item 1.2, critical): the code has `CF_TIFF = 19`, while `WinUser.h` (SDK 10.0.22621.0) defines `CF_TIFF = 6`. A real TIFF with id 6 reaches neither `is_content_format` nor `buffer_kind`: a clipboard holding TIFF counts as “empty”, the pipeline does not block on content loss and overwrites the user's picture. The tables on this page describe the constants as written in the code; fixing the constant and a cheap unit test against the standard ids 1…18 from `WinUser.h` are queue 2 of the audit roadmap ([docs/audit-2026-12-08.md](file://docs/audit-2026-12-08.md)).

**Section sources**
- [clipboard.rs:28-66](file://crates/win/src/clipboard.rs#L28-L66)

### Content Names, Object Handles, Image Names, and File Names

Beyond numeric ids, several formats are only distinguishable by their registered Unicode name. The module registers these as slice constants.

| Constant | Values | Purpose |
|---|---|---|
| `CONTENT_NAMES` | `"HTML Format"`, `"Rich Text Format"`, `"XML Spreadsheet"` | Dynamically registered text/markup/content formats that cannot be matched by id alone. |
| `OBJECT_HANDLE_NAMES` | `"DataObject"`, `"Ole Private Data"` | Handles that break on `GlobalLock` (heap corruption observed 2026-12-05 at `SetClipboardData(id, 7)` returning `STATUS_HEAP_CORRUPTION`). |
| `IMAGE_NAMES` | `"PNG"` | Dynamically registered raster format; browsers and messengers commonly expose PNG without a standard id. |
| `FILE_NAMES` | `"FileGroupDescriptor"`, `"FileGroupDescriptorW"`, `"FileName"`, `"FileNameW"` | File-list descriptors placed by Explorer and other apps alongside or instead of `CF_HDROP`. |
| `LINE_COPY_MARKERS` | `"MSDEVLineSelect"`, `"VisualStudioEditorOperationsLineCutCopyClipboardTag"` | One-way editor service tags indicating a line copy performed **without** an explicit selection. |

**Section sources**
- [clipboard.rs:90-131](file://crates/win/src/clipboard.rs#L90-L131)

### Classifier Functions

#### `is_text_format(id)`

Returns `true` for identifiers the engine considers textual or purely descriptive: `CF_TEXT`, `CF_OEMTEXT`, `CF_UNICODETEXT`, `CF_LOCALE`, and `CF_NULL`. These are deliberately excluded from the byte-copy pass because they either represent text (in one legacy encoding) or describe the text rather than holding independent payload. Locale entries are appended by the system alongside text and must never be touched by hand.

#### `is_content_format(id, name)`

Returns `true` for genuine payload formats — those whose loss is irreversible and noticeable, so the engine halts the clipboard pipeline if they are present. The id path covers the classic bitmap/metafile/TIFF family, `CF_HDROP`, and the display-palette variants; the name path additionally matches the `CONTENT_NAMES` table. Because the `CONTENT_NAMES` entries are registered dynamically by applications at runtime, there is no fixed numeric id that identifies them, which is why name matching is required here.

Note that `CF_LOCALE` and `CF_NULL` do **not** satisfy this predicate — they are explicitly tested as negative cases in the module tests.

#### `is_object_handle(id, name)`

Returns `true` for handles that are Windows objects or OLE pointers rather than `HGLOBAL` blocks, so `GlobalLock`/`GlobalSize` must not be applied. The id path catches `CF_BITMAP` and `CF_ENHMETAFILE`; the name path catches `"DataObject"` and `"Ole Private Data"`. Applying `GlobalLock` to these corrupts the process heap; measurements taken 2026-12-05 recorded `STATUS_HEAP_CORRUPTION` when attempting to write them back via `SetClipboardData`.

The 2026-12-08 audit (item 1.3, critical): `CF_PALETTE` (9 per `WinUser.h`) is also an object handle (`HPALETTE`, not an `HGLOBAL`), but it is not in `is_object_handle`. `copy_block` calls `GlobalLock`/`GlobalSize` for it — the same failure class measured on 2026-12-05 for `CF_BITMAP`: `0xc0000374`, process death without a panic.

#### `is_line_copy_marker(name)`

Returns `true` for the two Visual Studio-derived editor tags listed in `LINE_COPY_MARKERS`. These are pure observation flags: reading them through `GetClipboardData` returns `null` with error code 6 (`ERROR_INVALID_HANDLE`) even though the formats appear in the enumeration, and writing them back crashes with heap corruption. They must therefore never be restored — only observed.

### Kind Aggregation: `buffer_kind()`

`buffer_kind(listed: &[(u32, String)]) -> BufferKind` computes the effective buffer type **before** touching any bytes. It accumulates three independent one-bit flags across the entire format list:

| Accumulation Bit | Decimal Value | Set When Id Is |
|---|---:|---|
| `TEXT` | 1 | `CF_TEXT`, `CF_OEMTEXT`, `CF_UNICODETEXT` |
| `IMAGE` | 2 | `CF_BITMAP`, `CF_METAFILEPICT`, `CF_DIB`, `CF_DIBV5`, `CF_ENHMETAFILE`, `CF_TIFF`, `CF_DSPBITMAP`, `CF_DSPMETAFILEPICT`, `CF_DSPENHMETAFILE`, or any name in `IMAGE_NAMES` |
| `FILES` | 4 | `CF_HDROP`, or any name in `FILE_NAMES` |

The resulting bit pattern decodes as follows:

| Accumulated Bits | Decoded `BufferKind` |
|---|---|
| `0` | `BufferKind::Empty` |
| `1` | `BufferKind::Text` |
| `2` | `BufferKind::Image` |
| `4` | `BufferKind::Files` |
| anything else (combining two or more of 1/2/4) | `BufferKind::Mixed` |

Locale (`CF_LOCALE`) and `CF_NULL` do not alter the accumulated bits and therefore never change the resulting kind. This is intentional: they accompany text but carry no semantic type of their own.

```mermaid
flowchart TD
    Start(["buffer_kind(listed)"]) --> Init["kinds = 0 (bits TEXT=1, IMAGE=2, FILES=4)"]
    Init --> Loop{"More format entries?"}
    Loop -->|No| Decode["Decode 'kinds' bitmask → BufferKind"]
    Decode --> Result(["Return BufferKind"])
    Loop -->|Yes| Pick{"Current (id, name)"}
    Pick --> CheckText{"id ∈ {CF_TEXT, CF_OEMTEXT,<br/>CF_UNICODETEXT}?"}
    CheckText -->|Yes| MarkText["kinds |= TEXT"]
    CheckText -->|No| MaybeImage
    MarkText --> MaybeImage{"id ∈ {bitmap/metafile/dib/*DIBV5/*ENHMETAPIC/*TIFF/*DSP...}<br/>or name ∈ IMAGE_NAMES?"}
    MaybeImage -->|Yes| MarkImage["kinds |= IMAGE"]
    MaybeImage -->|No| MaybeFiles
    MarkImage --> MaybeFiles{"id == CF_HDROP or name ∈ FILE_NAMES?"}
    MaybeFiles -->|Yes| MarkFiles["kinds |= FILES"]
    MaybeFiles -->|No| More
    MarkFiles --> More["Next entry"]
    More --> Loop
```

**Diagram sources**
- [clipboard.rs:134-171](file://crates/win/src/clipboard.rs#L134-L171)

**Section sources**
- [clipboard.rs (is_text_format):69-73](file://crates/win/src/clipboard.rs#L69-L73)
- [clipboard.rs (CONTENT_NAMES):90-131](file://crates/win/src/clipboard.rs#L90-L131)
- [clipboard.rs:134-171](file://crates/win/src/clipboard.rs#L134-L171)

### Device-Open References

The device-style opens referenced here are not in this module: the short names `CONOUT (the standard-output console), `CONIN (the standard-input console), and `NUL` (the null device sink) live in `crates/win/src/console.rs`. They follow the Windows naming convention for pseudo-devices opened through file handles and are unrelated to the clipboard-format taxonomy.

**Section sources**
- [console.rs (open_device):34-65](file://crates/win/src/console.rs#L34-L65)

## Architecture Overview

The format registry sits beneath `WinClipboard::peek()` / `WinClipboard::restore()`. The flow is: enumerate formats → classify each via `is_text_format`, `is_content_format`, `is_object_handle`, `is_line_copy_marker` → aggregate with `buffer_kind` → read and preserve bytes for supported formats while skipping object handles and markers.

```mermaid
sequenceDiagram
    participant Caller as "Switch engine"
    participant WC as "WinClipboard"
    participant Enum as "EnumClipboardFormats"
    participant Name as "GetClipboardFormatNameW"
    participant Peek as "Peek/read helpers"
    participant Restore as "restore()"
    participant Sys as "Win32 clipboard"

    Caller->>WC: peek()
    WC->>Sys: OpenClipboard(owner)
    WC->>Enum: EnumClipboardFormats()
    loop once per id
      Enum-->>WC: next id
      WC->>Name: GetClipboardFormatNameW(id)
      Name-->>WC: name
      WC->>Peek: is_content_format(id, name)?
      Peek-->>WC: yes/no (content?)
      WC->>Peek: is_object_handle(id, name)?
      Peek-->>WC: yes/no (unsafe lock)
      WC->>Peek: is_line_copy_marker(name)?
      Peek-->>WC: marker flag
    end
    WC->>WC: buffer_kind(&listed)
    WC->>Sys: CloseClipboard()
    WC-->>Caller: backup + BufferKind + line-marker flag

    Caller->>Restore: restore()
    Restore->>Sys: OpenClipboard(owner)
    Restore->>Restore: buffer_kind(&listed) again
    Restore->>Sys: SetClipboardData(...) for each preserved format
    Restore->>Sys: CloseClipboard()
```

**Diagram sources**
- [clipboard.rs (peek):566-593](file://crates/win/src/clipboard.rs#L566-L593)

## Detailed Component Analysis

### Text Formats vs Genuine Content

The distinction is what decides whether the pipeline may continue. Text formats are safe to ignore during the byte-copy pass because the engine will re-inject the chosen encoding itself. Genuine content formats are lossy if dropped, so encountering them terminates the clipboard step.

| Predicate | Decision Rule | Examples Returning `true` | Negative Cases |
|---|---|---|---|
| `is_text_format` | id matches one of five textual/sidecar ids | `CF_TEXT` (1), `CF_OEMTEXT` (7), `CF_UNICODETEXT` (13), `CF_LOCALE` (16), `CF_NULL` (0) | `CF_HDROP` (15), `CF_BITMAP` (2), dynamic `"HTML Format"` (49726) |
| `is_content_format` | id in bitmap/metafile/hdrop/dsp families **or** name in `CONTENT_NAMES` | `CF_BITMAP`, `CF_DIB`, `CF_ENHMETAFILE`, `CF_HDROP`, `CF_DIBV5`, `CF_TIFF`, `"HTML Format"` | `CF_LOCALE`, `CF_NULL`, `"MSDEVLineSelect"` |
| `is_object_handle` | id is `CF_BITMAP`/`CF_ENHMETAFILE` **or** name in `OBJECT_HANDLE_NAMES` | `CF_BITMAP` (2), `CF_ENHMETAFILE` (14), `"DataObject"`, `"Ole Private Data"` | `CF_UNICODETEXT`, `CF_DIB`, `CF_HDROP`, `"MSDEVLineSelect"` |
| `is_line_copy_marker` | name equals one of two Visual Studio tags | `"MSDEVLineSelect"`, `"VisualStudioEditorOperationsLineCutCopyClipboardTag"` | `"HTML Format"`, `"CF_LOCALE"`, `"QEX Switch Probe"` |

**Section sources**
- [clipboard.rs:69-73](file://crates/win/src/clipboard.rs#L69-L73)
- [clipboard.rs:90-115](file://crates/win/src/clipboard.rs#L90-L115)
- [clipboard.rs:193-199](file://crates/win/src/clipboard.rs#L193-L199)

### Why `CONTENT_NAMES` Cannot Be Matched by Id

`HTML Format`, `Rich Text Format`, and `XML Spreadsheet` are registered by applications at runtime using a dynamically assigned numeric identifier. There is no stable `WinUser.h` value for them, so an id-only check would miss real content. Matching the decoded Unicode name returned by `GetClipboardFormatNameW` is the only reliable way to recognize them, which is why `is_content_format` takes both parameters and short-circuits on the name table.

**Section sources**
- [clipboard.rs:90-101](file://crates/win/src/clipboard.rs#L90-L101)

### `OBJECT_HANDLE_NAMES` and the Heap-Corruption Observation

`OBJECT_HANDLE_NAMES` groups handles that are **not** `HGLOBAL` blocks: COM `IDataObject` references and OLE private-data blobs. Applying `GlobalLock` to a bitmap handle or `HENHMETAFILE` corrupts the process heap. Measurements recorded 2026-12-05 show a `.NET`-originated screenshot (types `DataObject`, `System.Drawing.Bitmap`, `CF_BITMAP`, `Ole Private Data`) producing an `Application Error` with exception `0xc0000374` (`STATUS_HEAP_CORRUPTION`) in `ntdll.dll` precisely at the buffer-snapshot step. Additionally, trying to write such handles back fails immediately at `SetClipboardData(id, 7)` with `STATUS_HEAP_CORRUPTION`. The classifier therefore exists to skip these entirely rather than crash the switch pipeline.

**Section sources**
- [clipboard.rs (OBJECT_HANDLE_NAMES):103-115](file://crates/win/src/clipboard.rs#L103-L115)

### `LINE_COPY_MARKERS`: Notepad++ Line Copy Semantics

Notepad++ exhibits a subtle behavior captured in observations:

| Scenario | Clipboard Text | Tags Present? |
|---|---|---|
| Ctrl+C with no selection | `мама123fff\r\n` (12 chars) | Both tags present |
| Ctrl+C with Home+Shift+End selection | `мама123fff` (10 chars) | Absent |
| Shift+Down selecting an entire line (with newline) | `мама123fff\r\n` (12 chars) | Absent |

The tag presence correlates with *absence of selection*, not with "line was copied". Because `GetClipboardData` returns `null` with `ERROR_INVALID_HANDLE` (error code 6) for these tagged ids, and restoring them causes `STATUS_HEAP_CORREPTION`, the tags are consumed **only as an observation**: if they are present we know no selection existed and should not attempt replacement insertion. They are excluded from `is_content_format` precisely so they never enter the restoration path.

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Tagged : "Enumerate finds MSDEVLineSelect tag"
    Idle --> Untagged : "No tag found"
    Tagged --> ObserveOnly : "GetClipboardData(id) == null + ERROR_INVALID_HANDLE"
    Untagged --> ObserveOnly
    ObserveOnly --> NoInsertion : "Marker means no selection → skip replacement"
    ObserveOnly --> NormalRestore : "Normal content path"
    NoInsertion --> Idle
    NormalRestore --> Idle
```

**Diagram sources**
- [clipboard.rs (LINE_COPY_MARKERS):173-199](file://crates/win/src/clipboard.rs#L173-L199)

**Section sources**
- [clipboard.rs (LINE_COPY_MARKERS):173-199](file://crates/win/src/clipboard.rs#L173-L199)

### Concrete Code Examples Against Representative Inputs

The following examples describe representative invocations and their expected outcomes; they correspond directly to the test cases embedded in the same file.

| Helper | Representative Input | Expected Result |
|---|---|---|
| `is_text_format(CF_UNICODETEXT)` | `(13, "CF_UNICODETEXT")` | `true` |
| `is_text_format(CF_TEXT)` | `(1, "CF_TEXT")` | `true` |
| `is_text_format(CF_LOCALE)` | `(16, "CF_LOCALE")` | `true` |
| `is_text_format(CF_NULL)` | `(0, "CF_NULL")` | `true` |
| `is_text_format(CF_HDROP)` | `(15, "CF_HDROP")` | `false` |
| `is_content_format(CF_HDROP, _)` | `(15, "CF_HDROP")` | `true` |
| `is_content_format(49_726, "HTML Format")` | Dynamic HTML id | `true` |
| `is_content_format(CF_LOCALE, _)` | `(16, "CF_LOCALE")` | `false` |
| `is_content_format(CF_NULL, _)` | `(0, "CF_NULL")` | `false` |
| `is_content_format(49_728, "MSDEVLineSelect")` | Editor marker id | `false` |
| `is_content_format(49_730, "QEX Switch Probe")` | Test probe id | `false` |
| `is_object_handle(CF_BITMAP, _)` | `(2, "CF_BITMAP")` | `true` |
| `is_object_handle(49_700, "DataObject")` | Dynamic OLE ref | `true` |
| `is_object_handle(CF_ENHMETAFILE, _)` | `(14, "CF_ENHMETAFILE")` | `true` |
| `is_object_handle(CF_UNICODETEXT, _)` | `(13, "CF_UNICODETEXT")` | `false` |
| `is_line_copy_marker("MSDEVLineSelect")` | Editor tag | `true` |
| `is_line_copy_marker("QEX Switch Probe")` | Test tag | `false` |

For `buffer_kind`, representative lists are validated in the tests:

| Input List | Accumulated Bits | `BufferKind` |
|---|---:|---|
| `[(CF_DIB, _), (CF_BITMAP, _), (CF_DIBV5, _)]` | `IMAGE = 2` | `BufferKind::Image` |
| Purely text ids | `TEXT = 1` | `BufferKind::Text` |
| Purely drop ids | `FILES = 4` | `BufferKind::Files` |
| Empty list | `0` | `BufferKind::Empty` |
| Mix of text + image | `1 \| 2 = 3` | `BufferKind::Mixed` |

**Section sources**
- [clipboard.rs:866-915](file://crates/win/src/clipboard.rs#L866-L915)
- [clipboard.rs:939-955](file://crates/win/src/clipboard.rs#L939-L955)
- [clipboard.rs:1002-1010](file://crates/win/src/clipboard.rs#L1002-L1010)

### Complete Format Grouping Table

| Category | Id | Name | Classifier Hit |
|---|---:|---|---|
| Text | 1 | `CF_TEXT` | `is_text_format` ✓ |
| Text | 7 | `CF_OEMTEXT` | `is_text_format` ✓ |
| Text | 13 | `CF_UNICODETEXT` | `is_text_format` ✓ |
| Service | 16 | `CF_LOCALE` | `is_text_format` ✓ (sidecar) |
| Service | 0 | `CF_NULL` | `is_text_format` ✓ (empty sentinel) |
| Content / Image | 2 | `CF_BITMAP` | `is_content_format` ✓, `is_object_handle` ✓ |
| Content / Image | 3 | `CF_METAFILEPICT` | `is_content_format` ✓, `is_object_handle` ✗ |
| Content / Image | 8 | `CF_DIB` | `is_content_format` ✓ |
| Content / Image | 14 | `CF_ENHMETAFILE` | `is_content_format` ✓, `is_object_handle` ✓ |
| Content / Image | 17 | `CF_DIBV5` | `is_content_format` ✓ |
| Content / Image | 19 | `CF_TIFF` | `is_content_format` ✓ |
| Content / Image (dynamic) | varies | `PNG` | `is_content_format` ✓ via `IMAGE_NAMES` |
| Content / Files | 15 | `CF_HDROP` | `is_content_format` ✓, `is_object_handle` ✗ |
| Content / Files (dynamic) | varies | `FileGroupDescriptor` / `FileGroupDescriptorW` / `FileName` / `FileNameW` | `is_content_format` ✓ via `FILE_NAMES` |
| Content (markup, dynamic) | varies | `HTML Format` / `Rich Text Format` / `XML Spreadsheet` | `is_content_format` ✓ via `CONTENT_NAMES` |
| Service / Marker | varies | `MSDEVLineSelect` / `VisualStudioEditorOperationsLineCutCopyClipboardTag` | `is_line_copy_marker` ✓ |
| Object handle (dynamic) | varies | `DataObject` / `Ole Private Data` | `is_object_handle` ✓ |

**Section sources**
- [clipboard.rs:28-131](file://crates/win/src/clipboard.rs#L28-L131)
- [clipboard.rs:69-115](file://crates/win/src/clipboard.rs#L69-L115)
- [clipboard.rs:134-199](file://crates/win/src/clipboard.rs#L134-L199)

## Dependency Analysis

The registry depends only on the Win32 FFI surface exposed through the `windows` crate. It imports `Handle` and `HGlobal` from `Win32::Foundation`, COM types from `Win32::System::Com`, clipboard operations from `Win32::System::DataExchange`, memory operations from `Win32::System::Memory`, and OLE interop from `Win32::System::Ole`. Internally it consumes the `switch_core` types `Backup`, `BufferKind`, `Clipboard`, and `Peek`, plus `BackendError` from `switch_core::input`.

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

**Diagram sources**
- [clipboard.rs:1-27](file://crates/win/src/clipboard.rs#L1-L27)

**Section sources**
- [clipboard.rs:1-27](file://crates/win/src/clipboard.rs#L1-L27)

## Performance Considerations

Classification is intentionally cheap: `is_text_format`, `is_content_format`, `is_object_handle`, and `is_line_copy_marker` are all `matches!` against small inline sets plus an optional `contains(&name)` slice lookup. `buffer_kind` performs exactly one scan over the enumerated format list with bitwise OR accumulation, making it O(n) in the number of clipboard formats and negligible compared to the actual `GlobalLock`/copy work done later. The most significant cost is the name decoding via `GetClipboardFormatNameW` for every id, which the surrounding code already performs for enumeration purposes. The registry itself adds no extra scanning or allocation beyond these lookups.

## Troubleshooting Guide

### `STATUS_HEAP_CORRUPTION` from `SetClipboardData` on Editor-Owned Handles

**Symptom:** the process aborts immediately after switching, often with an `Application Error` dialog and an `0xc0000374` exception rooted in `ntdll.dll`.

**Cause:** the clipboard contains a format whose handle is not a global-memory block — typically `"DataObject"`, `"Ole Private Data"`, `CF_BITMAP`, or `CF_ENHMETAFILE`. Writing such a handle back through `SetClipboardData` corrupts the heap. Observations from 2026-12-05 attribute this to screenshots placed by .NET applications via `System.Drawing.Bitmap` combined with `CF_BITMAP`. The 2026-12-08 audit (item 1.3) added `CF_PALETTE` (9) to the list of dangerous handles: it is not covered by `is_object_handle`, so until fixed it remains a possible route to the same failure.

**Resolution:** ensure `is_object_handle(id, name)` is checked **before** any attempt to restore a format, and that the corresponding entry is skipped from the `SetClipboardData` pass. Also confirm that `is_content_format` rejects `CF_LOCALE` and `CF_NULL`, and that line-copy markers are ignored entirely so they never reach restoration.

**Diagnosis checklist:**
1. Confirm the offending id/name pair is covered by `is_object_handle`.
2. Verify the restoration filter excludes `is_object_handle` entries.
3. Ensure line-copy markers are filtered by `is_line_copy_marker` and are not classified as content.
4. Re-run with the in-file probes (`clip/probe.rs`, editor live logs) to capture the exact id that triggered the failure.

The audit's priority test (§6, item 3): the standard-format table — `is_content_format`/`is_object_handle`/`buffer_kind` for ids 1…18 from `WinUser.h`. A cheap unit catches any future typo in a constant, including `CF_TIFF = 19` instead of 6.

**Section sources**
- [clipboard.rs:103-115](file://crates/win/src/clipboard.rs#L103-L115)
- [clipboard.rs:173-199](file://crates/win/src/clipboard.rs#L173-L199)

### Reading `MSDEVLineSelect` / `VisualStudioEditorOperationsLineCutCopyClipboardTag` Returns `ERROR_INVALID_HANDLE`

**Symptom:** `GetClipboardData(id)` returns `NULL` and the last-error value is 6 (`ERROR_INVALID_HANDLE`), yet the format still appears in `EnumClipboardFormats`.

**Cause:** these are editor service tags, not payload-bearing formats. They signal "a line was copied without a selection" and are not backed by accessible memory. Attempting to read or write them is fatal; the correct approach is to treat their mere presence as an observation flag and skip them during restore.

**Section sources**
- [clipboard.rs (MSDEVLineSelect):173-199](file://crates/win/src/clipboard.rs#L173-L199)

## Conclusion

The format registry in `crates/win/src/clipboard.rs` is a compact, hard-coded snapshot of known Win32 clipboard idioms paired with a lightweight name-based extension table. Its four predicates carve out a clear boundary between safe-to-ignore text/service formats, genuine payload content, unsafe object handles, and one-way editor service markers. `buffer_kind` then compresses that taxonomy into a three-bit accumulator (`TEXT=1`, `IMAGE=2`, `FILES=4`) yielding `Empty`, `Text`, `Image`, `Files`, or `Mixed`, while deliberately ignoring locale and null sentinels. Together these decisions let the engine perform full-buffer snapshots and exact restores even in the presence of browser markup, Explorer file drops, editor selection tags, and COM-owned handles that would otherwise corrupt the process heap.

## Appendices

### Appendix A: Module Header Design Rationale Summary

- A full snapshot is mandatory because the engine replaces selected text into the running app's window and must restore the buffer exactly.
- Every format's bytes must be copied, not only text: browsers attach `HTML Format` and `Rich Text Format` alongside `CF_UNICODETEXT`; Explorer attaches `CF_HDROP` with a file list.
- Calling into Win32 requires `unsafe` blocks around raw pointer and memory-block handling, and ownership rules must be respected: `SetClipboardData` transfers ownership of blocks to the system, `GetClipboardData` returns system-owned blocks that must only be read, and delayed-rendering formats require a round-trip through OLE `IDataObject::GetData`.

**Section sources**
- [clipboard.rs:1-27](file://crates/win/src/clipboard.rs#L1-L27)

### Appendix B: API Surface Index

| Symbol | Kind | Signature Shape | Defined At |
|---|---|---|---|
| `CF_TEXT` | `const u32` | `1` | ~line 46 |
| `CF_BITMAP` | `const u32` | `2` | ~line 47 |
| `CF_OEMTEXT` | `const u32` | `7` | ~line 48 |
| `CF_UNICODETEXT` | `const u32` | `13` | ~line 50 |
| `CF_HDROP` | `const u32` | `15` | ~line 52 |
| `CF_METAFILEPICT` | `const u32` | `3` | ~line 54 |
| `CF_DIB` | `const u32` | `8` | ~line 55 |
| `CF_ENHMETAFILE` | `const u32` | `14` | ~line 56 |
| `CF_DIBV5` | `const u32` | `17` | ~line 57 |
| `CF_TIFF` | `const u32` | `19` | ~line 59 |
| `CF_DSPBITMAP` | `const u32` | `0x82` | ~line 60 |
| `CF_DSPMETAFILEPICT` | `const u32` | `0x83` | ~line 61 |
| `CF_DSPENHMETAFILE` | `const u32` | `0x8E` | ~line 62 |
| `CF_LOCALE` | `const u32` | `16` | ~line 64 |
| `CF_NULL` | `const u32` | `0` | ~line 66 |
| `is_text_format` | `fn` | `(id: u32) -> bool` | ~line 69 |
| `CONTENT_NAMES` | `&[&str]` | `["HTML Format", "Rich Text Format", "XML Spreadsheet"]` | ~line 90 |
| `is_content_format` | `fn` | `(id: u32, name: &str) -> bool` | ~line 92 |
| `OBJECT_HANDLE_NAMES` | `&[&str]` | `["DataObject", "Ole Private Data"]` | ~line 111 |
| `is_object_handle` | `fn` | `(id: u32, name: &str) -> bool` | ~line 113 |
| `IMAGE_NAMES` | `&[&str]` | `["PNG"]` | ~line 119 |
| `FILE_NAMES` | `&[&str]` | four file-list names | ~line 122 |
| `buffer_kind` | `fn` | `(listed: &[(u32, String)]) -> BufferKind` | ~line 134 |
| `LINE_COPY_MARKERS` | `&[&str]` | two Visual Studio tags | ~line 193 |
| `is_line_copy_marker` | `fn` | `(name: &str) -> bool` | ~line 198 |

**Section sources**
- [clipboard.rs:28-199](file://crates/win/src/clipboard.rs#L28-L199)

# Clipboard Interop & Full Snapshot Pipeline

<cite>
**Referenced Files in This Document**
- [clipboard.rs](file://crates/win/src/clipboard.rs)
- [window.rs](file://crates/win/src/window.rs)
- [lib.rs (win)](file://crates/win/src/lib.rs)
- [console.rs](file://crates/win/src/console.rs)
- [Cargo.toml](file://Cargo.toml)
- [main.rs (app)](file://crates/app/src/main.rs)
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

## Introduction

The Windows crate provides the Win32 surface that the core engine relies on to read and restore the clipboard around text recoding. The two modules at the center of this document are:

- `crates/win/src/clipboard.rs` — a full snapshot pipeline that enumerates every format declared by the running application, reads its bytes, classifies it into `Empty`, `Text`, `Image`, `Files`, or `Mixed`, captures OLE-delay-rendered formats through COM, and later restores every copied block verbatim. It exists because the engine inserts recomposed text into another app's window and must return the buffer to exactly what was there. A text-only snapshot fails as soon as the program expects images or file drops to come back.
- `crates/win/src/window.rs` — the message-only owner window that makes `OpenClipboard` succeed with an ownership target, so `WM_DESTROYCLIPBOARD` and `WM_RENDERALLFORMATS` still have a destination after the caller closes the clipboard.

This document explains the design rationale, the hard-coded Win32 format constants, the classification helpers, the line-copy markers observed in Notepad++, the device-name opens used elsewhere in the crate, and the full open → enumerate → classify → lock → read → delay-render → close sequence with the associated failure modes.

[No sources needed since this section describes purpose without analyzing specific code blocks]

## Project Structure

At the workspace level, the Windows clipboard implementation lives under `crates/win`, which is exposed as `switch_win` from the platform library entry point.

```mermaid
graph TB
    subgraph "Switch Workspace"
        Core["crates/core<br/>engine, action, clipboard, record"]
        Win["crates/win<br/>clipboard + window + hook"]
        App["crates/app<br/>main + tray"]
        Console["crates/win/console.rs<br/>CONOUT$/CONIN$/NUL"]
    end

    App --> Win
    Win --> Core
    Win --> Console
    Win -->|"uses HWND"| Win
```

**Diagram sources**
- [lib.rs (win):1-54](file://crates/win/src/lib.rs#L1-L54)
- [console.rs (open_device):34-65](file://crates/win/src/console.rs#L34-L65)
- [Cargo.toml:35-37](file://Cargo.toml#L35-L37)

`console.rs` is relevant here because it is the only other place in the Windows crate that opens special device names such as `CONOUT$`, `CONIN$`, and `NUL` using Win32 `CreateFileW` semantics. Those device-name opens are unrelated to the clipboard snapshot, but they share the same low-level handle ownership philosophy.

**Section sources**
- [lib.rs (win):1-54](file://crates/win/src/lib.rs#L1-L54)
- [console.rs (open_device):34-65](file://crates/win/src/console.rs#L34-L65)
- [Cargo.toml:35-37](file://Cargo.toml#L35-L37)

## Core Components

### `WinClipboard` structure and lifetime

The main type is `WinClipboard`, carrying retry counts for an often-contentious global buffer, the captured snapshot as raw `(format_id, bytes)` pairs, the `BufferKind` decided before any data was read, and a flag distinguishing an empty snapshot from one that has not been taken yet.

| Field | Purpose |
|---|---|
| `tries` | How many times to retry `OpenClipboard`; default 20 rounds give about 300 ms total while staying faster than a second hotkey press. |
| `pause` | Sleep between open retries; 15 ms. |
| `wait_rounds` | Polling iterations in `wait_change`. |
| `backup` | Captured snapshots stored as owned byte copies. |
| `backup_kind` | Buffer type computed from the format list before reading payload bytes. |
| `snapshot_taken` | Prevents `restore` from touching the real buffer when no snapshot existed. |

The struct embeds these values rather than passing them through every call because a bare `dyn Clipboard` cannot own a Win32-owned handle.

**Section sources**
- [clipboard.rs:224-249](file://crates/win/src/clipboard.rs#L224-L249)

### `open()` and `close()`

`open` asks `crate::window::owner()` for the current thread's message-only window and then retries `OpenClipboard` up to `tries.max(1)` times, recording the last error when every attempt fails. Closing ignores errors because either the clipboard was already closed or this process never held it.

Because `OpenClipboard` can be held briefly by Explorer, browsers, or the Clipboard history service, both sides poll instead of failing immediately.

**Section sources**
- [clipboard.rs:271-293](file://crates/win/src/clipboard.rs#L271-L293)

### `list_formats` and `format_ids`

`list_formats` opens the clipboard, enumerates every format ID starting from zero, resolves each ID to a human-readable name through `GetClipboardFormatNameW`, and falls back to a textual constant name or `"формат #{id}"` for unrecognized IDs. It repeats once if the first enumeration returns nothing, because `CloseClipboard` followed immediately by a new `OpenClipboard` can report an empty set even when formats are present.

**Section sources**
- [clipboard.rs:577-595](file://crates/win/src/clipboard.rs#L577-L595)
- [clipboard.rs (format_ids):272-283](file://crates/win/src/clipboard.rs#L272-L283)

### `read_blocks` and `copy_format`

After the list is known, `read_blocks` reopens the clipboard once per attempt and maps each listed format through `copy_format`. A `None` in the returned triple means either delay rendering did not supply data or the handle is an object reference rather than movable memory. After the loop, `close` releases ownership.

**Section sources**
- [clipboard.rs:555-573](file://crates/win/src/clipboard.rs#L555-L573)
- [clipboard.rs (copy_format):338-347](file://crates/win/src/clipboard.rs#L338-L347)

### `peek`

`peek` opens the clipboard exactly once per call, reads `CF_UNICODETEXT` through `read_text`, builds the full format list, computes `buffer_kind`, collects non-text format names for diagnostics and whole-line detection, and closes again. It is intentionally lightweight compared to `snapshot` because it does not grab arbitrary global memory or ask OLE to render anything.

**Section sources**
- [clipboard.rs:599-626](file://crates/win/src/clipboard.rs#L599-L626)

## Architecture Overview

The snapshot pipeline is best understood as an ordered state machine rather than a single function. Every round goes through the same five phases, with `ensure_com` and `render_pending` inserted only for delayed formats.

```mermaid
sequenceDiagram
    participant Caller as "Engine / test"
    participant CB as "WinClipboard"
    participant Win32 as "Win32 Clipboard API"
    participant Owner as "Message-only owner window"
    participant COM as "COM / OleGetClipboard"

    Caller->>CB: "snapshot()"
    CB->>Owner: "owner() (thread-local)"
    CB->>Win32: "OpenClipboard(hwnd)"
    Note over CB,Win32: "Retries on ERROR_ACCESS_DENIED"
    CB->>Win32: "EnumClipboardFormats(0..)"
    Win32-->>CB: "vector of (id, name)"
    CB->>CB: "buffer_kind(listed)"
    loop every listed format
        CB->>Win32: "GetClipboardData(id)"
        alt handle is movable memory
            Win32-->>CB: "HGLOBAL block"
            CB->>Win32: "GlobalLock / GlobalSize / copy / GlobalUnlock"
            CB-->>Caller: "bytes"
        else null pointer or object handle
            Win32-->>CB: "null"
            CB->>COM: "OleGetClipboard"
            COM-->>CB: "IDataObject"
            CB->>COM: "GetData(FORMATETC cfFormat, TYMED_HGLOBAL)"
            COM-->>CB: "STGMEDIUM or error"
            CB->>COM: "ReleaseStgMedium(medium)"
            CB-->>Caller: "bytes or lost"
        end
    end
    CB->>Win32: "CloseClipboard()"
    CB-->>Caller: "Backup {captured, lost, lost_content, kind}"
```

**Diagram sources**
- [clipboard.rs (snapshot):598-674](file://crates/win/src/clipboard.rs#L598-L674)
- [clipboard.rs (read_blocks):522-540](file://crates/win/src/clipboard.rs#L522-L540)
- [clipboard.rs (render_pending):457-483](file://crates/win/src/clipboard.rs#L457-L483)

## Detailed Component Analysis

### Win32 format constants and their roles

The module declares every standard clipboard format ID directly instead of importing them, so the classifier does not depend on the external binding version drifting.

| Constant | Value | Category | Why the bucket exists |
|---|---:|---|---|
| `CF_TEXT` | 1 | Text | Legacy 8-bit ANSI text. Recognized as text so it is not treated as exotic content. |
| `CF_BITMAP` | 2 | Content | GDI bitmap handle. Listed as content, but never copied through `GlobalLock` because locking it corrupts the heap. |
| `CF_OEMTEXT` | 7 | Text | OEM/MS-DOS character-set text. Treated like plain text for snapshot purposes. |
| `CF_UNICODETEXT` | 13 | Text | Nearly universal UTF-16LE GUI text. Read/written by name, with trailing `\0` stripped. |
| `CF_METAFILEPICT` | 3 | Content | Old vector/metafile pictogram handle. Classified as content despite being a handle. |
| `CF_DIB` | 8 | Content | Device-independent bitmap bytes. The preferred image backup path; restoring this lets Windows reconstruct the `CF_BITMAP` handle. |
| `CF_HDROP` | 15 | Content | File-drop list produced by Explorer. Preserved verbatim because dropping files matters more than recoding the accompanying text. |
| `CF_ENHMETAFILE` | 14 | Content | Enhanced metafile handle. Same `GlobalLock` prohibition as bitmaps. |
| `CF_DIBV5` | 17 | Content | DIB with `BITMAPV5HEADER`. Often accompanies `CF_DIB` and `CF_BITMAP` from screenshots. |
| `CF_TIFF` | 19 | Content | TIFF raster image content. Unusual but classified explicitly so it is not dropped as unknown. |
| `CF_DSPBITMAP` | 0x82 | Content | Display-specific bitmap variant sent by some applications instead of the canonical format. |
| `CF_DSPMETAFILEPICT` | 0x83 | Content | Display-specific metafile pictogram variant. |
| `CF_DSPENHMETAFILE` | 0x8E | Content | Display-specific enhanced metafile variant. |
| `CF_LOCALE` | 16 | Service sidecar | Locale metadata placed alongside text. It accompanies text but is skipped on restore because `SetClipboardData` may reject it. |
| `CF_NULL` | 0 | Service marker | Sentinel appearing in lists when the buffer is formally empty. Never written back. |
| `CF_DSP*` variants | `0x82`, `0x83`, `0x8E` | Content | Application-supplied display-specific image variants. Recognized so image-type detection stays correct even without a standard ID. |

The distinction is deliberate: `is_text_format` answers the practical question *"can this format carry text we can use,"* whereas `is_content_format` answers the safety question *"if we lose this format during snapshotting, should the whole recoding pipeline abort?"* Service sidecars such as locale and null are neither text nor content.

**Section sources**
- [clipboard.rs:44-66](file://crates/win/src/clipboard.rs#L44-L66)

### `is_text_format`

Returns true for `CF_TEXT`, `CF_OEMTEXT`, `CF_UNICODETEXT`, `CF_LOCALE`, and `CF_NULL`. The important detail is locale inclusion: locale is not meaningful text, but it always travels with a text buffer, so it is grouped with text-capable formats rather than pushed into the leftover-diagnostic list.

The companion reader targets only `CF_UNICODETEXT`. That is the format most applications actually look at first, so `peek.text` usually succeeds even when older legacy text is also present.

**Section sources**
- [clipboard.rs:69-74](file://crates/win/src/clipboard.rs#L69-L74)
- [clipboard.rs (read_text):392-398](file://crates/win/src/clipboard.rs#L392-L398)

### `CONTENT_NAMES` and `is_content_format`

A number of dynamic clipboard formats are registered by name rather than by fixed ID. `HTML Format`, `Rich Text Format`, and `XML Spreadsheet` are those well-known ones. Their IDs are allocated at runtime by the registering application, so equality against a constant cannot distinguish them. Matching by resolved name is therefore required.

`is_content_format` groups three categories:

1. **Text formats** — `CF_TEXT`, `CF_OEMTEXT`, `CF_UNICODETEXT`.
2. **Fixed binary/content formats** — `CF_BITMAP`, `CF_METAFILEPICT`, `CF_DIB`, `CF_DIBV5`, `CF_ENHMETAFILE`, `CF_TIFF`, `CF_HDROP`, and the `CF_DSP*` variants.
3. **Dynamically registered content** — any format whose resolved name appears in `CONTENT_NAMES`.

Content matters enough that losing it is treated as fatal: the engine refuses to overwrite a user's buffer if something observable would not come back. This is why the full snapshot copies every format, not just text.

**Section sources**
- [clipboard.rs:90-102](file://crates/win/src/clipboard.rs#L90-L102)

### `is_object_handle` and `OBJECT_HANDLE_NAMES`

Some formats declare themselves in the list but do not put their data inside a moveable global-memory block. `CF_BITMAP` and `CF_ENHMETAFILE` return GDI object handles; `DataObject` and `Ole Private Data` return OLE object references. Calling `GlobalLock` on them is not merely useless — empirical probes crashed the process with `STATUS_HEAP_CORRUPTION` (`0xc0000374`) in `ntdll.dll`, sometimes surfaced as a .NET `Application Error`.

The guard skips any of these IDs and names. Formats classified as object handles are routed straight into the lost list because they cannot be converted to `TYMED_HGLOBAL`, which is the only medium type `render_pending` understands.

**Section sources**
- [clipboard.rs:111-115](file://crates/win/src/clipboard.rs#L111-L115)
- [clipboard.rs (is_object_handle):623-631](file://crates/win/src/clipboard.rs#L623-L631)

### `IMAGE_NAMES` and `FILE_NAMES`

These name-only buckets widen the two shape detectors:

- `IMAGE_NAMES = ["PNG"]` covers raster images that modern browsers and messengers register without a stable `CF_*` numeric identifier.
- `FILE_NAMES = ["FileGroupDescriptor", "FileGroupDescriptorW", "FileName", "FileNameW"]` catches Explorer-style file metadata that sometimes appears separately from `CF_HDROP`.

Both are folded into `buffer_kind` so the pipeline detects mixed or purely-image buffers correctly even when the numeric ID is missing.

**Section sources**
- [clipboard.rs:119-127](file://crates/win/src/clipboard.rs#L119-L127)

### `buffer_kind()`

`buffer_kind` scans the format list exactly once and sets three independent bits:

| Bit | Set when the list contains |
|---|---|
| `TEXT` | `CF_TEXT`, `CF_OEMTEXT`, or `CF_UNICODETEXT`. |
| `IMAGE` | Any fixed image format ID plus `PNG`. |
| `FILES` | `CF_HDROP` or any `FileGroupDescriptor*` / `FileName*` name. |

The resulting combination is mapped to `BufferKind::Empty` (no bits), `Text`, `Image`, `Files`, or `Mixed` otherwise. This value is calculated before touching arbitrary global memory, and it governs everything downstream: which formats are worth capturing, whether a bitmap loss is acceptable, and how `restore` decides what to write back.

```mermaid
flowchart TD
    Start(["buffer_kind(listed)"]) --> Init["kinds = 0b000"]
    Init --> Loop{"Next (id, name)"}
    Loop -->|More| IsText{"id is text?"}
    IsText -->|Yes| SetText["kinds |= TEXT"]
    IsText -->|No| IsImage{"id is image or name is PNG?"}
    IsText -->|No| SetText
    SetText --> IsImage
    IsImage -->|Yes| SetImage["kinds |= IMAGE"]
    IsImage -->|No| IsFiles{"id == CF_HDROP or name in FILE_NAMES?"}
    SetImage --> IsFiles
    IsFiles -->|Yes| SetFiles["kinds |= FILES"]
    IsFiles -->|No| MoreCheck["Continue"]
    SetFiles --> MoreCheck
    MoreCheck --> Loop
    Loop -->|Done| Decide{"kinds"}
    Decide -->|0| Empty["BufferKind::Empty"]
    Decide -->|TEXT| Text["BufferKind::Text"]
    Decide -->|IMAGE| Image["BufferKind::Image"]
    Decide -->|FILES| Files["BufferKind::Files"]
    Decide -->|Multiple| Mixed["BufferKind::Mixed"]
```

**Diagram sources**
- [clipboard.rs:134-171](file://crates/win/src/clipboard.rs#L134-L171)

**Section sources**
- [clipboard.rs:134-171](file://crates/win/src/clipboard.rs#L134-L171)

### `LINE_COPY_MARKERS` and `is_line_copy_marker`

Notepad++ and similar editors insert two registry names when the user presses Ctrl+C with no selection:

| Marker name | Observed behavior |
|---|---|
| `MSDEVLineSelect` | Present on a no-selection copy of a full line. |
| `VisualStudioEditorOperationsLineCutCopyClipboardTag` | Identical timing and lifecycle, separate registration from Microsoft editor tooling. |

Their intent is a hint to paste logic: paste the copied line as a new line rather than replacing the caret position. They are *not* application payload. Empirical logs show the following invariant:

- No-selection copy produces the full line including its carriage-return newline, and both tags are present.
- Explicitly selecting Home → Shift → End removes the tags entirely.
- Selecting Shift → Down so that the whole line including newline is selected deliberately also removes the tags.

Therefore the presence of either marker is a proxy for "the user did not select anything," not a proxy for "this is a whole line." The actual bytes are inspected for the newline to decide insertion behavior.

Reading the marker payload back fails with `ERROR_INVALID_HANDLE`. Writing either format back into the clipboard via `SetClipboardData` crashes the process with `STATUS_HEAP_CORRUPTION`. Consequently:

- They are excluded from content by `is_content_format`.
- They are ignored when reconstructing the buffer.
- They are consumed solely as a unidirectional signal in `peek`: found → no explicit selection → suppress normal text replacement at insertion time.

**Section sources**
- [clipboard.rs (LINE_COPY_MARKERS):188-200](file://crates/win/src/clipboard.rs#L188-L200)

### Device opens: `CONOUT$`, `CONIN$`, and `NUL`

The console module implements `open_device(name, write)` for exactly three names:

| Name | Kind | Behavior |
|---|---|---|
| `CONOUT$` | Output stream | Points to the screen buffer of the console attached to this process. Exclusive opening can fail when several processes share a terminal, so fallbacks exist. |
| `CONIN$` | Input stream | Attached console input stream. |
| `NUL` | Black hole | Accepts all writes and yields EOF on reads; used as a guarantee that `println!` never panics when no console exists. |

Each name is opened with `CreateFileW` as an ordinary file handle, then checked for invalidity and null handles before becoming the substituted stdout, stdin, or stderr. The helper supports `WriteFile`-style writes through a shared descriptor. When no parent console can be attached and none can be created, every stream falls back to `NUL` so that a double-clicked GUI launch cannot crash on a null standard handle.

These device opens share no code with the clipboard pipeline; they appear here because they follow the same principle of treating special OS resource names as ordinary file-like descriptors and validating that the resulting handle is usable before handing it upward.

**Section sources**
- [console.rs (open_device):34-65](file://crates/win/src/console.rs#L34-L65)
- [console.rs (prepare_stdio):101-142](file://crates/win/src/console.rs#L101-L142)

### `window.rs`: the `QEX.Switch.ClipboardOwner` class and why it is mandatory

#### Class identity

Two string constants describe the class:

| Constant | Value | Visibility |
|---|---|---|
| `CLASS_NAME` | `QEX.Switch.ClipboardOwner` | Window inspector; must be unique across the process. |
| `WINDOW_TITLE` | `QEX Switch clipboard owner` | Message-only window title; also visible to inspectors. |

#### Message-only ownership

`OpenClipboard` requires a window handle. Passing `NULL` binds the clipboard to the current task instead of a real owner window, which removes the destination for system messages such as `WM_DESTROYCLIPBOARD` and `WM_RENDERALLFORMATS`. Practical symptoms observed during testing were a successful write followed by the next read reporting an empty format list — effectively a snapshot of empty contents despite real data being present.

A message-only window satisfies the ownership requirement without participating in the desktop's event queue. Its procedure delegates entirely to `DefWindowProcW`, which is correct because the application never needs to dispatch custom messages; the system owns the lifecycle, and releasing the window releases any outstanding clipboard data tied to it.

```mermaid
stateDiagram-v2
    [*] --> Unused
    Unused --> Created : "owner() called"
    Unused --> FailureLogged : "class registration failed"
    Created --> Active : "HWND ok"
    FailureLogged --> Unused : "cached None"
    Active --> Released : "thread exits"
    Released --> [*]
```

**Diagram sources**
- [window.rs (CLASS_NAME):29-34](file://crates/win/src/window.rs#L29-L34)
- [window.rs (owner):54-68](file://crates/win/src/window.rs#L54-L68)

#### Per-thread locality

The owner window belongs to the calling thread, not to the process. Passing a handle owned by another thread raises `ERROR_INVALID_WINDOW_HANDLE (0x80070578)`, and `OpenClipboard` refuses to open the clipboard at all. For that reason, `owner()` uses a `thread_local!` slot typed as `Option<Option<HWND>>`:

- `None` means creation has not yet been attempted.
- `Some(None)` means creation failed previously and should not be retried.
- `Some(Some(hwnd))` is the live window.

That avoids repeated failed `RegisterClassW`/`CreateWindowExW` calls on platforms where ownership validation fails early.

#### Process-global class registration

Unlike the window handle itself, the window class is registered once per process behind a `OnceLock<bool>`. Re-registering an existing class name with `RegisterClassW` returns zero rather than replacing it, so a second thread attempting creation would receive a false "already registered" result and then fail to create a window. The guard stores the outcome so subsequent threads observe the same truth.

The class template is constructed manually with the module instance from `GetModuleHandleW`, the `wnd_proc` callback, and the registered class name. All pointer lifetimes remain valid only for the duration of the enclosing `unsafe` block because the string slice and handle are stack-allocated.

```mermaid
flowchart TD
    Start(["owner()"]) --> ThreadSlot{"RefCell slot"}
    ThreadSlot --> IsNone{"slot.is_none()?"}
    IsNone -->|No| ReturnCached["Return cached value"]
    IsNone -->|Yes| TryCreate["create()"]
    TryCreate --> Registered{"class_registered()?"}
    Registered -->|No| StoreNone["Store Some(None)"]
    StoreNone --> FailReturn["Return None"]
    Registered -->|Yes| CreateWindow["CreateWindowExW(HWND_MESSAGE)"]
    CreateWindow --> HWndOk{"HWND valid?"}
    HWndOk -->|No| StoreNone
    HWndOk -->|Yes| StoreHwnd["Store Some(Some(hwnd))"]
    StoreHwnd --> ReturnHwnd["Return HWND"]
    ReturnCached --> End(["Exit"])
    FailReturn --> End
    ReturnHwnd --> End
```

**Diagram sources**
- [window.rs (owner):54-118](file://crates/win/src/window.rs#L54-L118)

**Section sources**
- [window.rs (owner):48-118](file://crates/win/src/window.rs#L48-L118)

### Delay-rendered formats, COM initialization, and why the clipboard must stay closed

Many applications declare a format but postpone copying its bytes until a consumer actually requests it. This is the classic delayed-render pattern, and it breaks naïve `GetClipboardData` callers with a null pointer.

The resolution follows a strict order:

1. `ensure_com()` runs `CoInitializeEx` with `COINIT_APARTMENTTHREADED`. Subsequent calls return already-initialized, which is acceptable because the listener thread is long-lived and `CoUninitialize` is intentionally not called.
2. If any enumerated format produced `None`, `render_pending` is invoked with the pending IDs.
3. `OleGetClipboard` acquires the current clipboard's `IDataObject` **without an open clipboard**.
4. One `GetData` call is made per pending ID, requesting only `TYMED_HGLOBAL`. Raster and metafile objects do not automatically decompose into plain bytes, so limiting the requested medium avoids unnecessary conversions.
5. Whatever `STGMEDIUM` came back is handed to `take_medium`, which copies the `hGlobal` block if present and then calls `ReleaseStgMedium` exactly once. The `ManuallyDrop`-style reinterpretation prevents the owning field from being released twice.

The crucial constraint is that the *caller's* request to the owner happens while the clipboard remains closed. If our process holds the clipboard open, the owner's paint routine cannot acquire it for its own delayed render, producing a deadlock or an empty response.

```mermaid
sequenceDiagram
    participant Snap as "snapshot"
    participant CB as "WinClipboard"
    participant CLP as "Win32 clipboard"
    participant OLE as "IDataObject"
    participant Owner as "Clipboard owner"

    Snap->>CB: "process pending IDs"
    CB->>CB: "ensure_com()"
    CB->>OLE: "OleGetClipboard()"
    OLE-->>CB: "IDataObject handle"
    loop each pending format
        CB->>OLE: "GetData(cfFormat, DVASPECT_CONTENT, TYMED_HGLOBAL)"
        OLE->>Owner: "delay render callback"
        Owner->>CLP: "OpenClipboard(owner) for its own render"
        CLP-->>Owner: "clipboard available"
        Owner-->>OLE: "formatted HGLOBAL"
        OLE-->>CB: "STGMEDIUM"
        CB->>OLE: "ReleaseStgMedium(medium)"
    end
    CB-->>Snap: "resolved bytes or lost"
```

**Diagram sources**
- [clipboard.rs (ensure_com):506-511](file://crates/win/src/clipboard.rs#L506-L511)
- [clipboard.rs (render_pending):457-498](file://crates/win/src/clipboard.rs#L457-L498)

**Section sources**
- [clipboard.rs (pending):633-651](file://crates/win/src/clipboard.rs#L633-L651)

### `snapshot` decision flow

The method zeroes previous state, records that a snapshot occurred, lists formats once, computes the pre-read kind, and then reads every format block. Format handling diverges along four branches:

1. `CF_LOCALE` and `CF_NULL` are skipped outright — the system attaches locale metadata automatically, and writing it back is likely rejected.
2. Bytes present → appended to `backup` and to `captured`.
3. Object-handle-backed formats → immediately lost, because OLE cannot produce `TYMED_HGLOBAL` for them.
4. Null-pointer formats → queued for delay rendering through COM.

After resolving pending formats, bitmap losses are conditionally accepted when the buffer was detected as image or mixed, since `CF_DIB` or `CF_DIBV5` carries the identical pixel data and Windows will rebuild the bitmap handle from it. Final failures are filtered to the intersection of "lost" and `is_content_format`, excluding the accepted bitmap case, and reported as `lost_content`.

```mermaid
flowchart TD
    Start(["snapshot"]) --> Reset["Clear backup and kind"]
    Reset --> List["list_formats()"]
    List --> Kind["buffer_kind(listed)"]
    Kind --> Read["read_blocks(listed)"]
    Read --> Next{"Next (id, name, bytes)"}
    Next --> Locale{"LOCALE or NULL?"}
    Locale -->|Yes| Skip["Skip and continue"]
    Locale -->|No| HasBytes{"bytes present?"}
    HasBytes -->|Yes| Capture["Append to backup and captured"]
    HasBytes -->|No| IsObj{"object handle?"}
    IsObj -->|Yes| Lost["Push to lost"]
    IsObj -->|No| Pending["Push to pending"]
    Capture --> Next
    Lost --> Next
    Pending --> Next
    Next -->|Done| Render{"pending non-empty?"}
    Render -->|Yes| COM["ensure_com + render_pending"]
    Render -->|No| Filter["Filter lost to content minus accepted bitmap"]
    COM --> Merge["Add resolved bytes or mark lost"]
    Merge --> Filter
    Filter --> Return(["Backup {captured, lost, lost_content, kind}"])
```

**Diagram sources**
- [clipboard.rs:631-707](file://crates/win/src/clipboard.rs#L631-L707)

**Section sources**
- [clipboard.rs:631-707](file://crates/win/src/clipboard.rs#L631-L707)

### `set_text`, `put_bytes`, and restoration integrity

`set_text` acquires the clipboard, empties it in a single `and_then` chain, writes `CF_UNICODETEXT` UTF-16LE with a terminating null, and closes. Errors are translated into `BackendError::Clipboard` because the trait cannot express Win32 errors natively.

`put_bytes` allocates a moveable global block with `GMEM_MOVEABLE`, locks it, performs a `copy_nonoverlapping` of the captured slice, unlocks it, and transfers ownership to `SetClipboardData`. After this call the system owns the block; freeing it would cause a double free.

`restore` is the safest part of the contract. When `snapshot_taken` is false it returns immediately, so programs that never took a snapshot silently leave the buffer untouched. Otherwise it opens the clipboard once, clears it, rewrites every recorded pair, and then verifies two things in the *same open session*:

1. Each recorded ID survived enumeration after the write.
2. Reading the ID back yields a byte slice equal to the captured copy.

If either check fails, `restore` reports the format name and failure mode so callers can refuse further editing. Restoring exactly the original bytes matters because encoding, truncation, or replacement of an unexpected extra format would otherwise look indistinguishable from success.

**Section sources**
- [clipboard.rs:713-724](file://crates/win/src/clipboard.rs#L713-L724)
- [clipboard.rs (put_bytes):364-378](file://crates/win/src/clipboard.rs#L364-L378)
- [clipboard.rs (restore):704-749](file://crates/win/src/clipboard.rs#L704-L749)

## Dependency Analysis

The Windows clipboard layer depends on three distinct Windows subsystems.

```mermaid
graph LR
    CB["clipboard.rs"] --> WINAPI["Win32 SystemDataExchange<br/>Open / Close / Empty<br/>EnumClipboardFormats<br/>Get/SetClipboardData"]
    CB --> MEM["Win32 Memory<br/>GlobalAlloc / Lock / Unlock / Size"]
    CB --> OLE["Win32 Ole<br/>OleGetClipboard / ReleaseStgMedium"]
    CB --> COM["Win32 Com<br/>CoInitializeEx<br/>FORMATETC / STGMEDIUM"]
    CB --> OWNER["window.rs<br/>QEX.Switch.ClipboardOwner"]
    OWNER --> WND["Win32 UI AndMessaging<br/>CreateWindowExW<br/>RegisterClassW<br/>WNDPROC"]
    CB --> CORE["switch_core::clipboard<br/>Clipboard trait<br/>Backup / Peek / BufferKind"]
    CB --> INPUTERR["switch_core::input<br/>BackendError"]
```

**Diagram sources**
- [clipboard.rs:24-43](file://crates/win/src/clipboard.rs#L24-L43)
- [clipboard.rs (render_pending):457-498](file://crates/win/src/clipboard.rs#L457-L498)
- [window.rs (CLASS_NAME):29-30](file://crates/win/src/window.rs#L29-L30)

The dependencies are mostly outward-facing FFI boundaries. Internal coupling is narrow: `clipboard.rs` imports only `crate::window::owner` from its sibling module, while `window.rs` has no reverse import. This keeps clipboard behavior reproducible in tests that construct alternative owners, and allows the message-window lifecycle to be discussed independently of snapshot fidelity.

**Section sources**
- [lib.rs (win):1-15](file://crates/win/src/lib.rs#L1-L15)

## Performance Considerations

Several choices constrain performance versus correctness differently depending on workload.

| Choice | Trade-off | Reason |
|---|---|---|
| Retry up to 20 × 15 ms before failure | Up to ~300 ms latency in worst case | The clipboard is a global resource held briefly by Explorer, browsers, and the Clipboard history. Retrying wins over silent corruption much more often than adding latency costs. |
| `list_formats` retries once | Extra enumeration on rare contention | An immediate reopen after close can report empty; accepting an empty list would snapshot nothing and clear the real buffer. |
| Format list built before any `GlobalLock` | Small upfront scan cost | Classification must know *what* is worth copying before walking global memory, so listing precedes scanning. |
| Only `TYMED_HGLOBAL` requested from OLE | Skips richer OLE media types | Requesting formats beyond a moveable handle avoids conversions the snapshot cannot store. |
| Exact-byte verification during `restore` | Adds one `GetClipboardData` per captured ID | Detects cases where `SetClipboardData` succeeded but Windows normalized or rejected the payload. |
| `CoInitializeEx` per thread | One apartment initialization | Avoids the `CO_E_NOTINITIALIZED` branch and guarantees OLE delay render can execute. |
| Per-thread message-only window | One small desktop-less window per user | Prevents `ERROR_INVALID_WINDOW_HANDLE` and matches `OpenClipboard`'s threading model. |

For large screenshots, the dominant cost is copying the DIB/DIBV5 payload, not enumerating IDs. Image payloads are already represented by moveable blocks, so `GlobalLock`/`GlobalSize`/slice-to-vector remains linear in the pixel array size. Bitmap and enhanced-metafile handles are deliberately skipped precisely because they offer no readable byte representation without risking heap corruption.

[No sources needed since this section summarizes decisions already cited above]

## Troubleshooting Guide

### `STATUS_HEAP_CORRUPTION` from `SetClipboardData` on editor-owned handles

Symptoms: the process terminates with `0xc0000374` in `ntdll.dll`, occasionally surfacing as a .NET `Application Error` dialog during the snapshot phase.

Cause: one of the formats registered by a code editor declares itself in the format list but supplies a native object handle or an opaque pointer rather than moveable global memory. Applying `GlobalLock` to a bitmap or enhanced metafile handle violates the allocation contract, and attempting to push the same kind of handle back into the clipboard with `SetClipboardData` can trigger the same corruption.

Mitigation in this pipeline:

- `is_object_handle` identifies the known numeric IDs plus `DataObject` and `Ole Private Data` by resolved name.
- Such formats bypass `GetClipboardData` entirely.
- They fall into `lost` and, except for the accepted `CF_BITMAP` alias when the buffer was detected as image/mixed, become part of `lost_content`.
- `restore` never writes object handles because `backup` only ever received safe byte slices.

The recommended operational response is to treat any reporter-visible loss as a signal that an editor plugin injected an unsupported native clipboard entry, and to verify that the application still functions through its own rich-text and image formats rather than relying on a proprietary editor-only format.

**Section sources**
- [clipboard.rs:106-115](file://crates/win/src/clipboard.rs#L106-L115)
- [clipboard.rs (is_object_handle):623-631](file://crates/win/src/clipboard.rs#L623-L631)

### Stale or delay-rendered buffers returning null pointers

Symptoms: the format list is non-empty, but `GetClipboardData(id)` returns null for some entries; naive code treats null as "this format is empty" and omits it from the restored buffer, so pastes fall back to a degraded text-only view.

Cause: the owning application has not yet delivered the payload. This is intentional: Windows defers memory allocation until a consumer requests the data.

Pipeline handling:

1. A null result is represented as `None` in the `(id, name, bytes)` tuple.
2. Non-object-handle formats are queued into `pending`.
3. `render_pending` acquires `IDataObject` and calls `GetData` for each pending ID.
4. Successfully resolved bytes are added to `backup`; unresolved IDs go to `lost`.
5. `take_medium` always calls `ReleaseStgMedium`, preventing a leak even when extraction fails.

If delay rendering itself fails, the format is indistinguishable from a genuinely missing payload. The caller receives it in `lost`, and `lost_content` determines whether the engine decides not to replace the user's buffer at all.

**Section sources**
- [clipboard.rs (render_pending):457-498](file://crates/win/src/clipboard.rs#L457-L498)
- [clipboard.rs (pending):620-660](file://crates/win/src/clipboard.rs#L620-L660)

### Deadlock from unpaired `CloseClipboard`

Symptom: an application holding the clipboard appears permanently blocked, especially inside OLE render callbacks.

Cause: every `OpenClipboard` must be paired with `CloseClipboard` on the same thread. In particular, `render_pending` must run while the clipboard is closed so that the owner can open it internally without blocking on the holder.

Current safeguards:

- `read_blocks` closes after every enumeration pass.
- `list_formats` closes after enumeration.
- `render_pending` is guarded by an earlier close and only executes when `pending` is non-empty.
- `restore` and `set_text` explicitly pair open/close, and errors from `CloseClipboard` are discarded because closing an already-closed handle is benign in practice.
- `Ensure_com` never calls `CoUninitialize`, avoiding shutdown ordering hazards on long-lived listener threads.

A remaining hazard is any internal path that could unwrap an error, return early, and skip the `close` call. Because `CloseClipboard` errors are intentionally suppressed, a missed pair is silent at the call site but manifests later as clipboard-owner or render timeouts.

**Section sources**
- [clipboard.rs (open):247-263](file://crates/win/src/clipboard.rs#L247-L263)
- [clipboard.rs (close):265-269](file://crates/win/src/clipboard.rs#L265-L269)
- [clipboard.rs (read_blocks):522-540](file://crates/win/src/clipboard.rs#L522-L540)
- [clipboard.rs (list_formats):544-562](file://crates/win/src/clipboard.rs#L544-L562)
- [clipboard.rs (restore):704-749](file://crates/win/src/clipboard.rs#L704-L749)

### `ERROR_INVALID_WINDOW_HANDLE (0x80070578)`

Symptom: `OpenClipboard` fails repeatedly even though the clipboard is apparently idle.

Cause: the handle passed to `OpenClipboard` belongs to a different thread. Windows rejects cross-thread windows for clipboard ownership.

Resolution implemented in this crate: `owner()` caches a per-thread `HWND` behind `thread_local! RefCell<Option<Option<HWND>>>`. The double `Option` distinguishes "never tried" from "tried and failed," so subsequent attempts do not perform redundant class registration. Class registration itself is process-global behind `OnceLock`, so one successful registration serves all threads without re-registering the name.

**Section sources**
- [window.rs (owner):48-68](file://crates/win/src/window.rs#L48-L68)

### Whole-line copy detected but cursor placement behaves oddly

Symptom: a copy performed without selecting anything pastes as a new paragraph even though the visual content looks correct.

Cause: this is expected, not broken. Presence of `MSDEVLineSelect` or `VisualStudioEditorOperationsLineCutCopyClipboardTag` indicates no selection, which the pipeline interprets as "insert as a new line." If the editor's own marker data is unavailable, `is_line_copy_marker` simply returns false and the behavior falls back to replacing whatever selection is present.

Diagnostic guidance: compare `peek.extra` for lines copied with and without a manual selection, and confirm the trailing newline in `peek.text` differs appropriately. Marker presence alone does not prove a full-line copy — the presence/absence contrast against an identical-length selection is what validates the signal.

**Section sources**
- [clipboard.rs (LINE_COPY_MARKERS):188-200](file://crates/win/src/clipboard.rs#L188-L200)
- [clipboard.rs (peek):566-593](file://crates/win/src/clipboard.rs#L566-L593)

### Empty snapshot from a supposedly populated clipboard

Symptom: `snapshot` returns an empty captured set while the host application continues to behave normally.

Likely causes in increasing order of suspicion:

1. `OpenClipboard` failed all retries and an underlying `BackendError` was surfaced outside this method's normal path.
2. `list_formats` received an empty enumeration twice and returned it, because a prior `CloseClipboard` left the system in a temporarily inconsistent state.
3. All enumerated formats are either `CF_LOCALE`/`CF_NULL` or object-handle-backed, leaving `backup` empty.
4. All formats are delay-rendered and OLE failed for every ID, moving them into `lost`.

Recovery: inspect `Backup.lost_content` first. If it is empty, the empty result is genuinely benign and `restore` becomes a no-op because `snapshot_taken` is false. If `lost_content` is non-empty, the failure is intentional protection against irreversible data loss.

**Section sources**
- [clipboard.rs (list_formats):544-562](file://crates/win/src/clipboard.rs#L544-L562)
- [clipboard.rs (snapshot):598-674](file://crates/win/src/clipboard.rs#L598-L674)

## Conclusion

The Windows clipboard snapshot is shaped by a narrow safety constraint: anything replaced in another application's window must be restored byte-for-byte, or the operation must be aborted before the user loses visible data. That single rule drives nearly every design choice in the two modules analyzed here.

Hard-coded Win32 format constants let the classifier reason about text, content, and service sidecars without binding drift. The four classification helpers isolate the questions that matter at each stage:

- `is_text_format` decides what can carry usable text.
- `is_content_format` decides what loss is fatal.
- `is_object_handle` decides what must be avoided before `GlobalLock` touches it.
- `buffer_kind` decides what the whole snapshot is about before any memory is scanned.

The `LINE_COPY_MARKERS` observation is a useful example of protocol-by-observation engineering. Because the marker payloads cannot be safely read or written back, the pipeline consumes them only as a directional cue and never passes them into the restoration graph.

The message-only owner window resolves the `NULL`-owner race by giving `WM_DESTROYCLIPBOARD` and `WM_RENDERALLFORMATS` somewhere to go, while the `thread_local!` cache plus `OnceLock`-protected class registration respects `OpenClipboard`'s per-thread ownership rules. Delay-rendered formats require a second pipeline branch that initializes COM, asks OLE for `IDataObject`, restricts requests to `TYMED_HGLOBAL`, and releases every medium exactly once — all while keeping the clipboard closed so the owner can open it for rendering.

On failure, the common paths are predictable: editor-owned object handles produce `STATUS_HEAP_CORRUPTION` unless guarded; delay-rendered formats degrade gracefully into `lost`; and a missed `CloseClipboard` remains invisible to direct callers, surfacing instead as a subsequent clipboard or OLE timeout. Verifying each recorded ID both in enumeration and in a readback round gives the strongest available guarantee that a restored buffer is materially identical to what was originally present.

[No sources needed since this section summarizes findings already cited]

# Snapshot, Scanning & OLE Delay-Render Pipeline

<cite>
**Referenced Files in This Document**
- [clipboard.rs](file://crates/win/src/clipboard.rs)
- [clipboard.rs](file://crates/core/src/clipboard.rs)
- [Cargo.toml](file://crates/win/Cargo.toml)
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
This document explains the clipboard scanning and snapshot pipeline implemented for Windows: how `WinClipboard` opens the clipboard, enumerates formats, classifies them into a `BufferKind`, reads block contents, falls back to OLE delay-rendered formats, and returns an ownership-safe `Backup`. It cross-references the public model declared in `switch-core`: `Peek`, `Backup` and `BufferKind`, including the field-level contract that the engine relies on (`lost` vs `lost_content`, `is_safe_to_replace()`). The goal is to make every call site, ownership rule, and decision point traceable to source lines, with diagrams and a decision table for readers who are not deeply familiar with Win32.

## Project Structure
The Windows clipboard subsystem lives in one crate (`switch-win`) and depends on the core crate.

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

**Diagram sources**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)

**Section sources**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)
- [clipboard.rs:1-80](file://crates/core/src/clipboard.rs#L1-L80)

## Core Components
The core declares three public types plus two traits.

| Type | Module | Fields | Purpose |
| --- | --- | --- | --- |
| `BufferKind` | core | enum | `Empty`, `Text`, `Image`, `Files`, `Mixed`. Computed from the format list **before** reading any bytes; decides what to capture and how to restore. |
| `Peek` | core | `text: Option<String>`<br/>`extra: Vec<String>`<br/>`whole_line: bool`<br/>`kind: BufferKind` | Lightweight, side-effect-free view of the buffer: readable text plus non-text format names and a line-copy marker flag used by the engine. |
| `Backup` | core | `captured: Vec<String>`<br/>`lost: Vec<String>`<br/>`lost_content: Vec<String>`<br/>`kind: BufferKind` | Full snapshot record. `captured` — ids whose bytes were read. `lost` — formats readable was rejected or returned null. `lost_content` — subset of `lost` that would irreversibly degrade the user's payload (images, files, rich text, HTML). |
| `Backup::is_safe_to_replace()` | core | `self.lost_content.is_empty()` | True when nothing *essential* was lost; allows the pipeline to proceed because loss is limited to service marks (e.g. editor line markers) that cannot be restored anyway. |

Key contracts that drive engine decisions:
- `Peek::extra` contains only non-text format names; `Peek::kind` mirrors `Backup::kind` for consistency between the pre-operation peek and the post-snapshot backup.
- `Peek::whole_line` tells the engine that Ctrl+C without a selection produced a full line — the insertion path must be suppressed for it.
- `Backup::lost_content` is the sole gate for refusing to touch the clipboard at all (`NotRestorable` outcome), while `Backup::lost` alone still permits the pipeline.
- `Backup::kind` is the exact kind computed from the format list prior to any byte access, so `restore` uses the same classification as `snapshot`.

**Section sources**
- [clipboard.rs:1-186](file://crates/core/src/clipboard.rs#L1-L186)
- [clipboard.rs:187-293](file://crates/core/src/clipboard.rs#L187-L293)
- [clipboard.rs:294-566](file://crates/core/src/clipboard.rs#L294-L566)

## Architecture Overview
The pipeline is a sequence of well-defined phases. Each phase has a clear entry point, invariants, and an exit condition.

```mermaid
flowchart TD
    A["snapshots()<br/>clear backup state"] --> B["list_formats()<br/>open → EnumClipboardFormats → format_name → close"]
    B --> C["buffer_kind(listed)<br/>classifies BEFORE any byte access"]
    C --> D["read_blocks(&listed)<br/>per-format copy_format → GlobalLock→slice→copy→GlobalUnlock"]
    D --> E{"bytes?"}
    E -->|"Some"| F["backup.push((id, bytes))<br/>captured.push(name)"]
    E -->|"None"| G{"is_object_handle(id,name)?"}
    G -->|"Yes"| H["lost → service handle<br/>cannot be re-fetched via OLE"]
    G -->|"No"| I["pending → OLE round trip"]
    I --> J["ensure_com + render_pending<br/>OleGetClipboard → IDataObject::GetData<br/>FORMATETC/DVASPECT_CONTENT/TYMED_HGLOBAL"]
    J --> K{"rendered[id]?"}
    K -->|"Yes"| F
    K -->|"No"| H
    F --> L["CF_LOCALE | CF_NULL skipped<br/>system-added, SetClipboardData may reject"]
    H --> M["image forgiveness:<br/>if kind is Image/Mixed, CF_BITMAP is not fatal"]
    M --> N["Build Backup{captured, lost, lost_content, kind}"]
```

**Diagram sources**
- [clipboard.rs:620-770](file://crates/win/src/clipboard.rs#L620-L770)
- [clipboard.rs:560-620](file://crates/win/src/clipboard.rs#L560-L620)
- [clipboard.rs:430-560](file://crates/win/src/clipboard.rs#L430-L560)

**Section sources**
- [clipboard.rs:560-770](file://crates/win/src/clipboard.rs#L560-L770)

## Detailed Component Analysis

### The open/close lifecycle with retries and backoff
`open()` obtains the clipboard with the process window owner. It loops `tries.max(1)` times, retrying on failure with a `pause` sleep between attempts. When all attempts fail, it produces a descriptive `BackendError::Clipboard` message containing the attempt count and per-attempt pause duration. `close()` is a no-op on error since either the clipboard was already closed or never opened by us.

Call sites:
- `open()` inside `peek()` for `format_ids()` and `read_text()`.
- `open()` / `close()` wrapped around `list_formats()`.
- `open()` / `close()` wrapped around every iteration of `read_blocks(&listed)`.

**Section sources**
- [clipboard.rs:220-260](file://crates/win/src/clipboard.rs#L220-L260)
- [clipboard.rs:470-560](file://crates/win/src/clipboard.rs#L470-L560)

### `format_ids()` enumeration
`format_ids()` calls `EnumClipboardFormats(0)` to start the chain and keeps calling `EnumClipboardFormats(prev_id)` until the return value is 0, accumulating each id. Calling `0` starts enumeration; `0` itself also terminates it, so no special sentinel handling is required.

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

**Diagram sources**
- [clipboard.rs:262-275](file://crates/win/src/clipboard.rs#L262-L275)
- [clipboard.rs:560-620](file://crates/win/src/clipboard.rs#L560-L620)

### `format_name(id)` with the built-in id fallback map
`format_name(id)` first tries `GetClipboardFormatNameW` against a 256-element `u16` stack buffer. If that returns a positive length, the UTF-16 slice is converted lossily to `String`. Otherwise the id is matched against a hard-coded table of known standard ids (Unicode text, text, OEM text, locale, null, HDROP, bitmap, metafile pict, DIB, enh metafile, DIBV5, TIFF); anything else falls through to a generic `"формат #{id}"` label.

This fallback exists because registered formats get dynamic ids that the OS does not name, while built-in ids are identified by number.

**Section sources**
- [clipboard.rs:277-320](file://crates/win/src/clipboard.rs#L277-L320)

### Reading a single block: `copy_block`
`copy_block(block: HGLOBAL)` is the atomic unit of safe memory read:

1. If the raw pointer is null, return `None`.
2. `GlobalLock` to pin the movable global.
3. On null lock, `GlobalUnlock` the block and return `None`.
4. `GlobalSize` to obtain the length.
5. Construct a `&[u8]` slice over the locked memory and immediately `.to_vec()` it — this copies out of system-owned memory into a Rust-owned `Vec<u8>`.
6. `GlobalUnlock` the block.

Why the owned `Vec<u8>` and zero mutation: the lock only grants transient read access; copying guarantees the data survives unlocking, and writing to the locked region would corrupt the system's movable-global accounting. `copy_block` never mutates the block and never frees it.

**Section sources**
- [clipboard.rs:316-333](file://crates/win/src/clipboard.rs#L316-L333)

### Per-format dispatch: `copy_format(id, name)`
`copy_format` short-circuits on object handles (bitmaps, metafiles, `DataObject`, `Ole Private Data`) where `GlobalLock` is meaningless and destructive. It then calls `GetClipboardData(id)`; a null result is propagated as `None`, which signals "delay-rendered or absent". For a valid handle, it forwards to `copy_block`.

**Section sources**
- [clipboard.rs:335-347](file://crates/win/src/clipboard.rs#L335-L347)
- [clipboard.rs:420-460](file://crates/win/src/clipboard.rs#L420-L460)

### Text-specific helpers: `utf16_text` and `read_text`
`read_text()` requests `CF_UNICODETEXT` and, if bytes arrived, passes them to `utf16_text`, which interprets them as UTF-16 little-endian units (length = byte count / 2), trims trailing NULs, and returns `None` for empty strings.

**Section sources**
- [clipboard.rs:380-398](file://crates/win/src/clipboard.rs#L380-L398)

### Two-phase split inside `snapshot()`
Phase 1 — enumerate and classify, before any byte access:
- `list_formats()` calls `format_ids()` + `format_name` under one open/close session.
- `buffer_kind(&listed)` runs over the `(id, name)` pairs and computes `BufferKind` from bit flags (TEXT, IMAGE, FILES); ties break into `Empty` / `Text` / `Image` / `Files` / `Mixed`.

Phase 2 — accumulate blocks:
- `read_blocks(&listed)` repeats open→enumerate-and-read→close, retrying once if the list came back empty.
- For each `(id, name, Option<Vec<u8>>)` triple:
  - Skip `CF_LOCALE` and `CF_NULL` (system adds them alongside text; `SetClipboardData` may refuse them).
  - `Some(bytes)` → push `(id, bytes)` into `backup` and append `name` to `captured`.
  - `None` and `is_object_handle(id, name)` → mark as `lost` (these cannot be re-fetched via OLE `TYMED_HGLOBAL`).
  - `None` otherwise → collect into `pending` for OLE round trip.

Pending-path OLE round trip:
- `render_pending(ids)` iterates the pending ids. It acquires the clipboard object with `OleGetClipboard()` (COM-initialized on demand).
- For each id it constructs `FORMATETC { cfFormat, ptd: null, dwAspect: DVASPECT_CONTENT, lindex: -1, tymed: TYMED_HGLOBAL }` — demanding *only* HGLOBAL, deliberately bypassing pixel unpacking of bitmaps/metafiles.
- Calls `IDataObject::GetData`; on success, extracts bytes via `take_medium(medium)`, which moves out of the union (`std::ptr::read` over the `STGMEDIUM`) and unconditionally calls `ReleaseStgMedium` afterwards — essential to release both the payload and `pUnkForRelease`.
- Returns `HashMap<u32, Vec<u8>>` keyed by id; missing keys stay in `lost`.

Ownership rules that follow from the design:
- **Blocks handed to `SetClipboardData` become system-owned.** After a successful `SetClipboardData`, the caller must not free the block — double-free corrupts the heap. This is why `put_bytes` allocates its own block per id, copies bytes in, unlocks, and hands ownership off in one statement.
- **Blocks from `GetClipboardData` are owned by the system.** We only read them via `GlobalLock` → slice → `GlobalUnlock`, copying outward so we never hold the lock across our code.
- **`render_pending` requires the clipboard to be *closed*.** The doc comment in `snapshot()` states the clipboard is closed between enumeration and the OLE request so the owner can call its own `OpenClipboard` for rendering; `CoInitializeEx(COINIT_APARTMENTTHREADED)` is called lazily, and repeated calls are accepted as normal.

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

**Diagram sources**
- [clipboard.rs:502-560](file://crates/win/src/clipboard.rs#L502-L560)
- [clipboard.rs:560-620](file://crates/win/src/clipboard.rs#L560-L620)

### Special-case forgiveness for `CF_BITMAP`
`CF_BITMAP` is an `HBITMAP` handle rather than a memory block, so it is classified as an object handle and appears in `lost` when `GetClipboardData` is called. However, the actual pixel data is available as `CF_DIB`/`CF_DIBV5` memory blocks. If the previously computed `kind` is `Image` or `Mixed`, the absence of the bitmap handle is not fatal: the engine already holds the pixels in DIB form, so dropping the redundant wrapper is harmless. The in-code measurement cited is a screenshot payload `id=2 + id=8 ≈ 1.5 MB` plus `id=17`, and Notepad++ inserts the image via `CF_DIB`.

Forgiveness is applied when filtering `lost_content`: entries where `id == CF_BITMAP` and the kind is `Image`/`Mixed` are dropped from `lost_content`, so `is_safe_to_replace()` still returns true.

**Section sources**
- [clipboard.rs:620-770](file://crates/win/src/clipboard.rs#L620-L770)
- [clipboard.rs:100-140](file://crates/win/src/clipboard.rs#L100-L140)

### Ownership flow diagram for memory blocks

```mermaid
flowchart LR
    Sys["System Global Memory"] -- GetClipboardData --> Lock["GlobalLock"]
    Lock --> Slice["&[u8] slice"]
    Slice --> Copy["copy to owned Vec<u8>"]
    Copy --> Unlock["GlobalUnlock"]
    Unlock --> Owned["Rust Vec<u8> - owned, mutable"]
    Owned --> Put["GlobalAlloc + put_bytes"]
    Put --> Set["SetClipboardData"]
    Set --> Sys
    note["After SetClipboardData the block belongs to the system<br/>Do NOT free it again."]
```

**Diagram sources**
- [clipboard.rs:316-333](file://crates/win/src/clipboard.rs#L316-L333)
- [clipboard.rs:395-445](file://crates/win/src/clipboard.rs#L395-L445)

### Decision table for format resolution during snapshot

| Condition | Branch | Result |
| --- | --- | --- |
| Known builtin id handled by `is_text_format` / `is_content_format` | Handled directly via `copy_format` | Bytes → `captured` if non-null; otherwise route below |
| Format name ∈ `CONTENT_NAMES` (`HTML Format`, `Rich Text Format`, `XML Spreadsheet`) | Treat as content | Listed in `lost_content` if actually lost |
| Format name ∈ `OBJECT_HANDLE_NAMES` (`DataObject`, `Ole Private Data`) | Object handle — skip OLE | Immediate entry in `lost` |
| Name not in content/handle sets and bytes are null | Delay-rendered path | Added to `pending` for OLE fetch |
| `render_pending` fails or returns null for the id | Stale/delay-rendered buffer | Entry in `lost` (and potentially `lost_content`) |
| `CloseClipboard` pairing | Every `open()` must have a matching `close()` | Ensured by `list_formats()` and per-iteration `read_blocks()` |

**Section sources**
- [clipboard.rs:100-180](file://crates/win/src/clipboard.rs#L100-L180)
- [clipboard.rs:620-770](file://crates/win/src/clipboard.rs#L620-L770)

### Engine integration points: `recode_selection` gates on `Backup`
The core's `recode_selection` pipeline performs these steps after the platform layer supplies `Peek` and `Backup`:

1. `snapshot()` is taken; if `backup.is_safe_to_replace()` is false, return `Outcome::NotRestorable(backup.lost_content)` without touching input or clipboard.
2. Attempt copy / wait-change loop; a whole-line marker suppresses insertion.
3. Recode, optionally fall back to `select_word` once.
4. Write text, paste, re-select the inserted span, sleep for `settle`, then `restore()`.
5. The failure path is insured: if our own `Ctrl+C` already put text into the clipboard, `recode_pass` restores the snapshot before it returns an error ([clipboard.rs:437-444](file://crates/core/src/clipboard.rs#L437-L444)), and the `recode_selection` wrapper calls `restore()` on any `Err`, appending «буфер остался с нашей копией, снимок не вернулся: …» when that restore failed too ([clipboard.rs:312-343](file://crates/core/src/clipboard.rs#L312-L343)).

This means `Backup::lost_content` is the single most important field for correctness: non-empty it halts the entire conversion path defensively.

**Section sources**
- [clipboard.rs:294-566](file://crates/core/src/clipboard.rs#L294-L566)

## Dependency Analysis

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

**Diagram sources**
- [clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

Coupling summary:
- `WinClipboard` depends on `switch_core::clipboard::{Backup, BufferKind, Peek, Clipboard}` and `switch_core::input::BackendError` — these are the only cross-crate edges.
- All Win32 imports are isolated inside `crates/win`, keeping the core GUI-free.
- The `enum` `BackendError` is the sole channel for clipboard errors upward, including retry exhaustion messages.

**Section sources**
- [clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Performance Considerations
- **Retry budget:** `tries: 20` with `pause: 15ms` caps waiting at roughly 300 ms, which is faster than retyping a hotkey twice.
- **Empty-list re-read guard:** `list_formats` and `read_blocks` each allow exactly one additional pass when the list comes back empty, guarded by `attempt >= 1`. Without it, an empty snapshot could overwrite the user's real buffer on restore.
- **Single `OpenClipboard` session for enumeration vs read:** `list_formats` opens/closes once; `read_blocks` opens/closes per iteration but retries only once on empty — the enumeration and block reads are intentionally separated so that `buffer_kind` is always computed before any byte access.
- **Allocation strategy:** `put_bytes` allocates one movable global per id and writes via `copy_nonoverlapping`, avoiding temporary allocations during `SetClipboardData`.
- **COM initialization:** `CoInitializeEx` is cheap on the idle thread and invoked once; the doc comment notes the listener thread lives until process exit, so `CoUninitialize` is intentionally omitted.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

| Symptom | Likely cause | Where to look | Resolution hint |
| --- | --- | --- | --- |
| `STATUS_HEAP_CORRUPTION` (0xc0000374) on `ntdll.dll` during snapshot | Writing an editor-owned handle (e.g. line marker tag) through `SetClipboardData` | `is_content_format` docs, `put_bytes`, `snapshot` | Editor line markers live in the handle, not in a global-memory block; `SetClipboardData` on such ids aborts the process. Do not attempt to restore them. |
| Null pointers on delay-rendered formats | Owner did not deliver HGLOBAL for the requested id | `render_pending` → `IDataObject::GetData` / `take_medium` | Missing key stays in `lost`. Only formats that support `TYMED_HGLOBAL` are recoverable via OLE here. |
| Deadlock or hang after `open()` | Missing `close()` after opening | `list_formats`, `read_blocks` — each wraps the body in `open`/`close` | Always pair `open()` with a matching `close()`; `close` is a no-op-if-missed helper used by both enumeration paths. |
| `BackendError::Clipboard("буфер занят...")` retry exhaustion | Competing process held the clipboard longer than `tries × pause` | `open()` retry loop | Default is 20 attempts × 15 ms. Increase `tries`/`pause` in construction only if needed; the default already beats retyping a hotkey. |
| `CO_E_NOTINITIALIZED` from OLE path | COM not initialized on this thread | `ensure_com` | Called lazily from `snapshot()`; repeated calls are accepted and ignored. |
| Bitmap handle absent but image preserved | Expected — bitmap handle is redundant over `CF_DIB`/`CF_DIBV5` | `snapshot()` forgiveness filter for `CF_BITMAP` when `kind` is `Image`/`Mixed` | See the measurement: screenshot payload `id=2 + id=8 ≈ 1.5 MB` plus `id=17`, Notepad++ inserts via `CF_DIB`. |
| `CF_LOCALE` / `CF_NULL` silently skipped | System adds these beside text; `SetClipboardData` may refuse them | `snapshot()` skip branch | Expected; they carry no independent content and are omitted from both `captured` and `lost`. |

**Section sources**
- [clipboard.rs:220-260](file://crates/win/src/clipboard.rs#L220-L260)
- [clipboard.rs:502-560](file://crates/win/src/clipboard.rs#L502-L560)
- [clipboard.rs:620-770](file://crates/win/src/clipboard.rs#L620-L770)

## Conclusion
The `WinClipboard` implementation turns the fragile, asynchronous Win32 clipboard API into a deterministic two-phase snapshot: enumerate-and-classify first, then read blocks, falling back to an OLE round trip for delay-rendered formats. Ownership boundaries are explicit — `get` paths lock and copy out, `set` paths allocate and transfer ownership, and `render_pending` takes and releases `STGMEDIUM` deterministically. The `Backup` model's split between `lost` and `lost_content`, together with `is_safe_to_replace()`, gives the engine precise control: refuse to touch the buffer whenever essential content (images, files, rich text, HTML) cannot be recovered, while tolerating service-only losses such as editor line-copy markers or the redundant `CF_BITMAP` handle for image buffers. Retry, backoff, and the empty-list re-read guard make the pipeline resilient against competing processes that briefly hold the clipboard.

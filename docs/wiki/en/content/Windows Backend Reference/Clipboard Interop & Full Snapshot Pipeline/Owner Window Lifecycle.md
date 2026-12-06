# Owner Window Lifecycle

<cite>
**Referenced Files in This Document**
- [window.rs](file://crates/win/src/window.rs)
- [clipboard.rs](file://crates/win/src/clipboard.rs)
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

This document explains the message-only owner window subsystem behind clipboard ownership in `crates/win/src/window.rs`. The subsystem exists because the Win32 clipboard does not accept an invisible or shared owner: any caller of `OpenClipboard(hwnd)` must supply a real window handle, and that window becomes the recipient of clipboard messages such as `WM_DESTROYCLIPBOARD` and `WM_RENDERALLFORMATS`.

The central problem is simple. After a successful `EmptyClipboard`, Windows records which owner owns the clipboard data that was discarded. If the caller passes `NULL` instead of a real window handle, Windows binds the clipboard to the current process but assigns no owner. The practical consequence observed on 2026-12-05 is a silent failure mode: the write succeeds, but the next read by the same process enumerates zero formats and reports an effectively empty clipboard, even though content is still present. A real owner window removes this race completely.

The implementation creates one owner window per thread that touches the clipboard. It never shares a single window handle across threads, because a handle created in another thread produces `ERROR_INVALID_WINDOW_HANDLE (0x80070578)` and prevents `OpenClipboard` from succeeding. The class itself is registered once per process through `OnceLock<bool>` so that every thread can reuse it without re-registration failure.

The owner window is deliberately minimal:

| Concern | Implementation decision | Rationale |
|---|---|---|
| Class name | `QEX.Switch.ClipboardOwner` | Unambiguous only in a window inspector; avoids collisions with unrelated applications. |
| Window title | `QEX Switch clipboard owner` | Visible in inspection tools; otherwise purely diagnostic. |
| Parent handle | `HWND_MESSAGE` | Makes the window invisible to standard window listings and gives meaningless geometry. |
| Window procedure | Delegates directly to `DefWindowProcW` | Clipboard rendering happens synchronously; no custom dispatch is required. |
| Message loop | None | Without pumping, the queue would grow unbounded until process exit. |
| Storage | Thread-local `RefCell<Option<Option<HWND>>>` | Separates "not yet tried" from "tried and failed", preventing repeated creation attempts. |
| Class registration | One-time per process | Re-registering the same class name returns zero and would break the second thread. |
| Error exposure | `owner()` returns `Option<HWND>` | Callers must tolerate `None`; the clipboard layer forwards it, but the resulting error reads like a generic "clipboard busy" message rather than "no owner". |

The remainder of this document documents each component, the state transitions inside the cached slot, the relationship between per-thread ownership and process-wide class registration, observable side effects in external tools, and the documented failure paths and diagnostics.

**Section sources**
- [window.rs:1-28](file://crates/win/src/window.rs#L1-L28)
- [window.rs:28-44](file://crates/win/src/window.rs#L28-L44)
- [window.rs:44-70](file://crates/win/src/window.rs#L44-L70)
- [window.rs:70-115](file://crates/win/src/window.rs#L70-L115)
- [clipboard.rs:235-265](file://crates/win/src/clipboard.rs#L235-L265)

## Project Structure

The owner window lives inside the Windows integration crate `switch-win`, which depends on `switch-core`, `thiserror`, and the generated `windows` bindings. Its responsibility is narrow: expose `owner()`, lazily create the message-only owner when first needed, and cache either the resulting handle or the fact that creation failed.

```mermaid
graph TB
    subgraph "Windows Integration Crate switch-win"
        WindowModule["window.rs<br/>Owner window lifecycle"]
        ClipboardModule["clipboard.rs<br/>Clipboard snapshot and ownership wiring"]
        OtherModules["focus.rs<br/>hook.rs<br/>inject.rs<br/>instance.rs<br/>vk.rs<br/>lib.rs"]
    end

    subgraph "Shared Layer"
        CoreCrate["switch-core<br/>Clipboard and BufferKind APIs"]
    end

    subgraph "Win32 Runtime"
        RegisterClassW["RegisterClassW<br/>Process-wide class template"]
        CreateWindowExW["CreateWindowExW<br/>Message-only owner HWND"]
        DefWindowProcW["DefWindowProcW<br/>Default message handler"]
        GetModuleHandleW["GetModuleHandleW<br/>Current HINSTANCE"]
        OpenClipboard["OpenClipboard(owner)<br/>Clipboard access gate"]
    end

    ClipboardModule --> WindowModule
    WindowModule --> RegisterClassW
    WindowModule --> CreateWindowExW
    WindowModule --> DefWindowProcW
    WindowModule --> GetModuleHandleW
    ClipboardModule --> OpenClipboard
    WindowModule -.uses for ownership evidence .-> OpenClipboard
```

**Diagram sources**
- [window.rs:28-115](file://crates/win/src/window.rs#L28-L115)
- [clipboard.rs:235-265](file://crates/win/src/clipboard.rs#L235-L265)

The module has no exported types beyond `owner()` and `class_registered()`. Both are accessed through `crate::window`, which keeps the rest of `switch-win` isolated from the `WNDCLASSW`, `HINSTANCE`, `PCWSTR`, and related Win32 details.

**Section sources**
- [window.rs:1-28](file://crates/win/src/window.rs#L1-L28)
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Core Components

### Owner window constants

Two identifiers describe the hidden window. Neither should appear in user-facing text: they exist primarily so an operator can recognize the window through inspection tooling if necessary.

| Constant | Value | Scope | Purpose |
|---|---|---|---|
| `CLASS_NAME` | `QEX.Switch.ClipboardOwner` | Process-wide class identity | Unique string passed to `RegisterClassW`. |
| `WINDOW_TITLE` | `QEX Switch clipboard owner` | Per-instance caption | Visible only in window inspectors or debuggers. |
| `owner()` return value | `Option<HWND>` | Per-thread owner | `Some(h)` is valid until the calling thread exits; `None` means Windows rejected creation. |

A small helper converts UTF-8 strings into null-terminated UTF-16 buffers, which both the class template and the window creation call require. The trailing `0` is appended explicitly before the pointer is handed to Win32.

### `wnd_proc`

The window procedure takes four parameters and immediately forwards them to `DefWindowProcW`. It performs no classification of `msg`, no custom handling of clipboard-related messages, and no application-level logic.

This design follows directly from how clipboard ownership works here. The project does not implement delayed format rendering: `SetClipboardData` copies owned byte blocks, and retrieval runs synchronously while the clipboard is held open. Because Windows calls back into the owner only for built-in messages such as destruction or render requests, and none of those require application-specific handling, deferring everything preserves correctness at minimal cost.

The tradeoff is explicit. A message window whose queue is pumped accumulates entries indefinitely, because there is no consumer running for this window. By construction, no pump runs, so the window exists only as clipboard ownership metadata rather than as an active UI element.

### `owner()`

`owner()` returns the owner window belonging to the currently executing thread, or `None`. Internally it declares a static `OWNER` slot bound to the current thread through `thread_local!`. The slot contains three logical states:

| Slot value | Meaning | Action |
|---|---|---|
| `None` | Creation has not yet been attempted on this thread | Attempt creation exactly once. |
| `Some(None)` | Creation was attempted and failed | Return `None` without retrying. |
| `Some(Some(h))` | Creation succeeded and the handle was cached | Return the cached handle. |

This is a lazy-initialized memoizer rather than a bare option. Without caching, two problems arise:

1. Every new thread or repeated invocation could repeatedly attempt registration and window creation.
2. A genuine transient failure would be retried on every clipboard operation, converting an infrequent setup error into repeated work.

Because the underlying `RegisterClassW` call is guarded by `OnceLock<bool>`, registration cannot corrupt subsequent attempts; what the slot protects against is repeated expensive creation work plus unnecessary repeated failure logging.

```mermaid
flowchart TD
    Start(["owner() called on current thread"]) --> ReadSlot["Read thread-local RefCell slot"]
    ReadSlot --> IsTried{"Slot already initialized?"}
    IsTried -->|Yes| UseValue["Use existing Some(result)"]
    IsTried -->|No| Create["Call create()"]
    Create --> HasClass{"Class registered?"}
    HasClass -->|No| SetFailure["Slot = Some(None)"]
    HasClass -->|Yes| TryHandle["Call GetModuleHandleW then CreateWindowExW"]
    TryHandle --> HandleOk{"HWND non-null?"}
    HandleOk -->|No| SetFailure
    HandleOk -->|Yes| SetHandle["Slot = Some(Some(hwnd))"]
    SetHandle --> ReturnHandle["Return cached HWND"]
    SetFailure --> ReturnNone["Return None"]
    UseValue --> Result{"Cached value is handle or None?"}
    Result -->|Handle| ReturnHandle
    Result -->|None| ReturnNone
```

**Diagram sources**
- [window.rs:44-70](file://crates/win/src/window.rs#L44-L70)
- [window.rs:70-101](file://crates/win/src/window.rs#L70-L101)

### `create()`

`create()` is private to the module. It performs the actual ownership acquisition in strict order:

1. Check `class_registered()`. If the class is unavailable, return `None` immediately.
2. Convert the class name and window title into UTF-16 buffers.
3. Obtain the current process module instance with `GetModuleHandleW(None)`. On failure, return `None`.
4. Construct the message-only window using `HWND_MESSAGE` as the parent and the obtained `HINSTANCE` as the owning instance.
5. Convert the returned `Result<HWND>` into `Option<HWND>`.

The chosen parent `HWND_MESSAGE` is significant. A message-only window is not associated with normal desktop windows, has no Z-order visibility, and its position and size are not meaningful. That is exactly why the implementation accepts it and relies on the class name alone for later identification in debugging sessions.

```mermaid
flowchart TD
    Entry(["create()"]) --> Registration["class_registered()"]
    Registration -->|false| Fail["Return None"]
    Registration -->|true| EncodeName["Encode CLASS_NAME to UTF-16"]
    EncodeName --> EncodeTitle["Encode WINDOW_TITLE to UTF-16"]
    EncodeTitle --> Instance["GetModuleHandleW(None)"]
    Instance --> InstanceOk{"Non-null HINSTANCE?"}
    InstanceOk -->|false| Fail
    InstanceOk -->|true| Create["CreateWindowExW<br/>HWND_MESSAGE parent<br/>Zero window style"]
    Create --> Ok{"HWND non-null?"}
    Ok -->|true| Handle["Return Some(handle)"]
    Ok -->|false| Fail
```

**Diagram sources**
- [window.rs:70-101](file://crates/win/src/window.rs#L70-L101)

### `class_registered()`

Class registration is intentionally idempotent and process-global. The function stores a `static REGISTERED: OnceLock<bool>` and initializes it exactly once. During initialization it:

1. Encodes `CLASS_NAME`.
2. Calls `GetModuleHandleW(None)`. If it fails, the initializer returns `false` without registering.
3. Builds a `WNDCLASSW` whose `lpfnWndProc` is `wnd_proc`, whose `hInstance` is the current process module, and whose remaining fields use default values.
4. Calls `RegisterClassW` and returns whether the result is nonzero.

Re-registering the same class name returns zero. That zero is indistinguishable from "registration succeeded" unless callers branch on the success value, which this implementation does. The guard therefore protects two scenarios simultaneously:

- **Second thread:** attempting registration a second time on the same process would fail without `OnceLock`.
- **Repeated caller:** repeated `owner()` invocations do not perform redundant Win32 registration.

It does not guarantee that the class is usable: the recorded boolean also reflects failures such as an invalid instance handle. In those cases, `create()` receives `false` and propagates `None`.

**Section sources**
- [window.rs:101-115](file://crates/win/src/window.rs#L101-L115)

## Architecture Overview

The subsystem separates two Windows abstractions:

| Abstraction | Lifetime | Location | Visibility |
|---|---|---|---|
| Window class | One per process | Registered through `OnceLock` | Global to the process |
| Owner window | One per thread | Stored in thread-local slot | Invisible to ordinary window enumeration |
| Clipboard owner | Current owner per thread | Determined by the handle returned from `owner()` | Only matters while `OpenClipboard` is held |

```mermaid
graph TB
    CallerThread["Calling Thread A"]
    CallerThreadB["Calling Thread B"]

    subgraph "Per-Thread State"
        SlotA["Thread A slot<br/>Initial: None"]
        SlotB["Thread B slot<br/>Initial: None"]
    end

    subgraph "Process-Wide Registry"
        Lock["OnceLock&lt;bool&gt;<br/>REGISTERED"]
        WndClass["WNDCLASSW<br/>QEX.Switch.ClipboardOwner<br/>DefWindowProcW callback"]
    end

    subgraph "Windows Objects"
        WinA["HWND_A<br/>Thread A owner"]
        WinB["HWND_B<br/>Thread B owner"]
        ClipboardA["Clipboard owned by Thread A"]
        ClipboardB["Clipboard owned by Thread B"]
    end

    CallerThread --> SlotA
    CallerThreadB --> SlotB
    SlotA -->|"first use"| Lock
    SlotB -->|"first use"| Lock
    Lock -->|"initialize once"| WndClass
    SlotA -->|"create()"| WinA
    SlotB -->|"create()"| WinB
    WinA --> ClipboardA
    WinB --> ClipboardB
```

**Diagram sources**
- [window.rs:44-115](file://crates/win/src/window.rs#L44-L115)
- [clipboard.rs:235-265](file://crates/win/src/clipboard.rs#L235-L265)

The important property for consumers is that the handle returned by `owner()` remains valid only for its own thread and only for the lifetime of that thread. It must never be stored in process-global storage, sent across channels, or reused after the producing thread exits.

## Detailed Component Analysis

### Owner ownership model versus process sharing

The most consequential design decision is per-thread ownership. The comment in `window.rs` records the empirical cause: passing an `HWND` created in thread A to `OpenClipboard` on thread B results in `ERROR_INVALID_WINDOW_HANDLE (0x80070578)`. Rather than catching that value everywhere, the implementation makes it impossible to obtain an inter-thread owner handle in the first place.

Ownership is therefore expressed as:

- **Process scope:** exactly one class registration guard.
- **Thread scope:** one lazy-created `HWND`, memoized in `RefCell`.
- **Clipboard scope:** the current holder of `OpenClipboard`, which must pass the matching thread's owner handle.

The clipboard layer respects this contract by fetching the owner from `window::owner()` for each opening attempt. Note that it retries opening the clipboard due to competing access, but it does not recreate the owner handle on those retries. The owner handle is stable across repeated clipboard opens on the same thread.

```mermaid
sequenceDiagram
    participant ThreadA as "Thread A"
    participant Owner as "window::owner()"
    participant Registry as "class_registered()"
    participant System as "Windows API"
    participant Clipboard as "WinClipboard::open()"

    ThreadA->>Owner: request owner
    Owner->>Registry: register or verify class
    Registry->>System: GetModuleHandleW(None)
    System-->>Registry: HINSTANCE
    Registry->>System: RegisterClassW(QEX.Switch.ClipboardOwner)
    System-->>Registry: nonzero on success
    Registry-->>Owner: true
    Owner->>System: CreateWindowExW(HWND_MESSAGE)
    System-->>Owner: HWND or null
    Owner-->>Clipboard: Option<HWND>
    Clipboard->>System: OpenClipboard(owner)
    System-->>Clipboard: Ok or error
    Clipboard-->>ThreadA: success or BackendError
```

**Diagram sources**
- [window.rs:44-115](file://crates/win/src/window.rs#L44-L115)
- [clipboard.rs:235-265](file://crates/win/src/clipboard.rs#L235-L265)

### Clipboard integration and error surface

`WinClipboard::open()` calls `crate::window::owner()` once per retry loop iteration and supplies the resulting `Option<HWND>` directly to `OpenClipboard`. Passing `None` is supported; the Win32 binding treats the null handle consistently with the documented behavior discussed below.

If every retry fails, the function returns `BackendError::Clipboard` carrying a message about the buffer being busy together with the number of attempts and pause duration. Crucially, that message is produced by the *clipboard* layer, not by the *owner* layer. When `owner()` is `None`, the failure reason reported to the caller does not identify missing ownership — it merges with the clipboard-opening error. This is intentional defensive behavior: the owner is best-effort, and the caller should treat the outcome as a normal clipboard access error rather than a structural panic trigger.

```mermaid
flowchart TD
    OpenStart(["open()"]) --> FetchOwner["owner()"]
    FetchOwner --> OwnerResult{"owner() value"}
    OwnerResult -->|"Some(hwnd)"| OpenWithOwner["OpenClipboard(hwnd)"]
    OwnerResult -->|"None"| OpenWithNull["OpenClipboard(NULL)"]
    OpenWithOwner --> OpenSuccess{"Succeeded?"}
    OpenWithNull --> OpenSuccess
    OpenSuccess -->|Yes| Done(["Return Ok"])
    OpenSuccess -->|No| Record["Record last WinError"]
    Record --> RetryCount{"Retries exhausted?"}
    RetryCount -->|No| Sleep["sleep(pause)"]
    Sleep --> FetchOwner
    RetryCount -->|Yes| Report["Return BackendError::Clipboard<br/>clipboard busy diagnostic"]
```

**Diagram sources**
- [clipboard.rs:235-265](file://crates/win/src/clipboard.rs#L235-L265)
- [window.rs:44-70](file://crates/win/src/window.rs#L44-L70)

### State transition table

The following table summarizes the lifecycle exposed by `owner()` and `create()`.

| Step | Initial state | Call site | Returned value | Next behavior |
|---|---|---|---|---|
| 1 | No thread-local access | First `owner()` on a thread | Not evaluated yet | Defers to step 2. |
| 2 | `None` | `owner()` | `create()` evaluated | Proceeds through registration and creation. |
| 3 | `create()` checks `class_registered()` | `create()` | `false` | Caches `Some(None)` and returns `None`. |
| 4 | `create()` obtains `HINSTANCE` | `create()` | `None` | Fails fast before window creation; cached failure remains. |
| 5 | `create()` calls `CreateWindowExW` | `create()` | Nonzero `HWND` | Caches `Some(Some(h))` and returns the handle. |
| 6 | `create()` calls `CreateWindowExW` | `create()` | Null handle | Caches `Some(None)` and returns `None`. |
| 7 | Any cached state | Subsequent `owner()` calls | Cached handle or `None` | Avoids duplicate creation or registration work. |
| 8 | `Some(None)` cached | Later `owner()` call | `None` | Failure is visible, but `create()` is never invoked again. |

The cache key is implicitly the combination of process and thread. Different threads have independent slots and therefore independently reachable states.

### Failure path reference

| Failure location | Observable condition | Return value | Caller-visible effect |
|---|---|---|---|
| `class_registered()` returns false | `RegisterClassW` returned zero, or `GetModuleHandleW` returned null | `create()` → `None` | `owner()` returns `None`. |
| `GetModuleHandleW(None)` fails | Module handle unavailable | `create()` → `None` | `owner()` returns `None`. |
| `CreateWindowExW` returns null | Invalid class, invalid instance, or message-window system error | `create()` → `None` | `owner()` returns `None`. |
| First `owner()` returns `None` | Any preceding step above | `Option<HWND>` is `None` | Passed to `OpenClipboard`; eventual `BackendError::Clipboard` with "clipboard busy" wording. |
| Repeated `owner()` after failure | Cached `Some(None)` | Always `None` | Same final error as above; creation work is skipped. |

The documented limitation is therefore precise: callers tolerate `None`, but the absence of an owner does not produce its own distinct error kind. Instead, it contributes to the clipboard-open path terminating in a general busy-or-failed-access error.

**Section sources**
- [window.rs:28-44](file://crates/win/src/window.rs#L28-L44)
- [window.rs:44-70](file://crates/win/src/window.rs#L44-L70)
- [window.rs:70-115](file://crates/win/src/window.rs#L70-L115)
- [clipboard.rs:235-265](file://crates/win/src/clipboard.rs#L235-L265)

## Dependency Analysis

`window.rs` depends only on low-level Win32 constructs through the generated `windows` crate. It does not depend on clipboard scanning logic, input capture, hooks, or injection. This keeps ownership correct independent of how often the clipboard is read or written.

```mermaid
graph LR
    WindowFile["window.rs"]
    ClipboardFile["clipboard.rs"]
    CargoFile["crates/win/Cargo.toml"]

    WindowsFoundation["windows::Win32::Foundation<br/>HINSTANCE, HWND, WPARAM, LPARAM, LRESULT"]
    LibraryLoader["windows::Win32::System::LibraryLoader<br/>GetModuleHandleW"]
    Messaging["windows::Win32::UI::WindowsAndMessaging<br/>CreateWindowExW<br/>DefWindowProcW<br/>RegisterClassW<br/>WNDCLASSW<br/>HWND_MESSAGE"]
    CorePtr["windows::core::PCWSTR"]

    CargoFile --> WindowFile
    WindowFile --> WindowsFoundation
    WindowFile --> LibraryLoader
    WindowFile --> Messaging
    WindowFile --> CorePtr
    ClipboardFile --> WindowFile
```

**Diagram sources**
- [window.rs:15-24](file://crates/win/src/window.rs#L15-L24)
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [clipboard.rs:235-265](file://crates/win/src/clipboard.rs#L235-L265)

There is no circular dependency. `clipboard.rs` imports the owner getter, and `window.rs` does not import anything except `windows` and `std`. Consequently, replacing clipboard scanning code will not invalidate owner ownership semantics.

**Section sources**
- [window.rs:1-24](file://crates/win/src/window.rs#L1-L24)
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Performance Considerations

The owner window introduces negligible overhead relative to clipboard operations:

| Operation | Expected cost | Notes |
|---|---|---|
| Class registration check | One time per process | `OnceLock` guarantees a single `GetModuleHandleW` + `RegisterClassW` attempt. |
| First `owner()` call | Two extra syscalls plus one message-only window allocation | Happens at most once per thread. |
| Subsequent `owner()` calls | Reference-counted thread-local access plus one optional branch | Returns the cached handle or cached failure without touching Win32. |
| Window existence | Persistent until thread exit | The message queue grows only if the queue is pumped; no pump runs. |
| Message delivery | Default system processing | All clipboard messages go through `DefWindowProcW` with no per-message Rust work. |
| Cross-thread handle sharing | Forbidden | Avoids both `ERROR_INVALID_WINDOW_HANDLE (0x80070578)` and undefined owner semantics. |

Two constraints follow directly from the design:

1. **Do not add a message pump for this window.** Doing so turns harmless deferred messages into growing allocations.
2. **Do not share the returned `HWND` across threads.** Ownership belongs to the creating thread and is validated by the OS for each `OpenClipboard` call.

If future work adds delayed rendering, the synchronous assumption would change. Until then, keeping the window procedure minimal preserves the measured 2026-12-05 stability advantage: writes succeed and subsequent reads enumerate the original formats.

## Troubleshooting Guide

### Confirm the window exists

Because the owner is message-only and uses `HWND_MESSAGE` as its parent, ordinary explorer-style window lists typically show nothing useful. To confirm the window:

1. Inspect a process-owned window tree with a debugger or window enumeration utility.
2. Look for the exact class name `QEX.Switch.ClipboardOwner`.
3. Optionally inspect the caption `QEX Switch clipboard owner`.
4. Treat positional or size properties as diagnostic only; geometry for this window type carries no meaning.

### Detect the stale-process-vs-null-owner failure mode

On 2026-12-05 measurements, the distinguishing symptom was a write that reported success followed by a read enumerating no formats from the same process. The likely mechanism was a clipboard session bound to a stale process context rather than a live owner. Relevant checks are:

| Symptom | Likely source | Recommended check |
|---|---|---|
| Format enumeration empty immediately after a successful write | Owner not established or bound to wrong process | Verify `owner()` returns `Some(hwnd)` before opening the clipboard. |
| `OpenClipboard` returns a null/invalid handle | `HWND` from another thread | Stop sharing handles; create one owner per thread. |
| `ERROR_INVALID_WINDOW_HANDLE (0x80070578)` | Inter-thread owner handle | Eliminate cross-thread handoff entirely. |
| `class_registered()` returns false | `RegisterClassW` or `GetModuleHandleW` failed | Confirm `HINSTANCE` is non-null and the process is not a restricted stub. |
| Final error mentions only "clipboard busy" | `None` forwarded by `WinClipboard::open` | Investigate whether `owner()` cached a null owner rather than reporting a unique error. |

### Map log lines to subsystem behavior

The clipboard module records diagnostics under its own naming convention. When tracing owner issues:

| Concern | Where to look | What it indicates |
|---|---|---|
| Format listing and mismatched formats | Clipboard snapshot and format classification logs | Confirms the pre-write content survived, narrowing focus to owner or session state. |
| HTML and other non-text formats present | Clipboard documentation comments and scan paths | Explains why enumeration must include more than text formats. |
| Heap corruption during snapshot | Probes and log files mentioned in clipboard comments | Points to object-handle and editor-tagged formats, not owner ownership. |
| "Clipboard busy" errors | `WinClipboard::open` error construction | Does not distinguish null-owner from ordinary contention. |
| Stale process context | Measurement notes referenced by clipboard comments | Correlates null-owner writes with subsequent empty-format enumeration. |

Because `window.rs` intentionally does not log internally, the clearest confirmation remains external: a living `QEX.Switch.ClipboardOwner` window tied to the thread holding the clipboard.

### Diagnose specific failure branches

| Branch | How to detect | Resolution |
|---|---|---|
| `class_registered()` fails | `create()` short-circuits before `CreateWindowExW` | Confirm the process image is loadable and `HINSTANCE` is valid. |
| `GetModuleHandleW` fails | `create()` returns `None` without creating a window | Indicates an unexpected execution environment; validate the crate entry point. |
| `CreateWindowExW` fails | `owner()` caches `Some(None)` | Check registry validity and process privilege level. |
| `owner()` returns `None` throughout | `OpenClipboard(NULL)` used repeatedly | Treat as standard clipboard access failure; do not retry window creation. |

**Section sources**
- [window.rs:1-28](file://crates/win/src/window.rs#L1-L28)
- [window.rs:70-115](file://crates/win/src/window.rs#L70-L115)
- [clipboard.rs:235-265](file://crates/win/src/clipboard.rs#L235-L265)

## Conclusion

The message-only owner window in `window.rs` is a narrowly focused reliability mechanism. Its job is to give the Win32 clipboard a real window owner so that destructive operations and render notifications have a defined destination and so that post-write enumeration does not fall into the stale-process, null-owner trap documented on 2026-12-05.

The design is safe precisely because it is restrictive:

- A window is per thread, not global.
- A window class is per process, registered once.
- A window procedure performs no custom dispatch.
- No message loop pumps the owner window’s queue.
- Lazy initialization with `RefCell<Option<Option<HWND>>>` avoids repeated creation and captures permanent failure.
- Errors from ownership collapse into the clipboard layer’s “clipboard busy” failure rather than introducing a separate unreachable failure channel.

The remaining improvement opportunity is diagnostic resolution at the boundary where `None` reaches `OpenClipboard`. The owner subsystem correctly signals inability to obtain a handle, but the clipboard layer converts that into a conventional access error. If operators need clearer diagnosis in production logs, the natural place to differentiate “no owner” from “clipboard locked by another process” is in `WinClipboard::open`, after retrieving the owner and before looping over `OpenClipboard` attempts.

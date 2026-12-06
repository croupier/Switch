# Windows Backend Reference

<cite>
**Referenced Files in This Document**
- [Cargo.toml](file://Cargo.toml)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/core/Cargo.toml](file://crates/core/Cargo.toml)
- [crates/core/src/lib.rs](file://crates/core/src/lib.rs)
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/win/src/hook.rs](file://crates/win/src/hook.rs)
- [crates/win/src/inject.rs](file://crates/win/src/inject.rs)
- [crates/win/src/clipboard.rs](file://crates/win/src/clipboard.rs)
- [crates/win/src/console.rs](file://crates/win/src/console.rs)
- [crates/win/src/instance.rs](file://crates/win/src/instance.rs)
- [crates/win/src/ipc.rs](file://crates/win/src/ipc.rs)
- [crates/win/src/focus.rs](file://crates/win/src/focus.rs)
- [crates/win/src/window.rs](file://crates/win/src/window.rs)
- [crates/win/src/vk.rs](file://crates/win/src/vk.rs)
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

The `switch-win` crate is the Windows backend that implements the platform-independent `InputBackend` trait from `switch-core`. Its purpose is to translate the abstract input model (physical keys, key events, hotkey rules, clipboard snapshotting) into real Win32 calls, while keeping every OS-specific detail behind a clean Rust interface so the core engine never knows it runs on Windows.

The module tree is deliberately flat: each file owns one subsystem and exposes only what the rest of the crate needs. The re-export layer lives in `lib.rs`, which assembles `KeyboardHook` and exposes `WindowsBackend`, plus the process-wide `stop_listen()` shutdown helper.

This document explains how each subsystem is isolated behind the trait boundary, how threads and message loops cooperate, and how the large `windows` crate feature subset declared in the workspace `Cargo.toml` maps to actual call sites.

## Project Structure

The Windows backend consists of nine focused modules plus a small re-export entry point:

```mermaid
graph TB
    subgraph "switch-core"
        CoreLib["src/lib.rs<br/>re-exports InputBackend, KeyEvent,<br/>PhysicalKey, Control"]
        CoreInput["src/input.rs<br/>trait InputBackend"]
        CoreHotkey["src/hotkey.rs<br/>PhysicalKey, Side, NamedKey"]
    end

    subgraph "switch-win"
        Lib["src/lib.rs<br/>WindowsBackend, stop_listen"]
        Hook["src/hook.rs<br/>WH_KEYBOARD_LL pump + quit"]
        Inject["src/inject.rs<br/>SendInput synthetic keys"]
        Clipboard["src/clipboard.rs<br/>OpenClipboard/Snapshot/OleGetClipboard"]
        Console["src/console.rs<br/>CONOUT$/CONIN$/NUL stdio"]
        Instance["src/instance.rs<br/>CreateMutexW single instance"]
        Ipc["src/ipc.rs<br/>PostThreadMessageW signal window"]
        Focus["src/focus.rs<br/>foreground window context"]
        Window["src/window.rs<br/>owner HWND for clipboard"]
        Vk["src/vk.rs<br/>Virtual-Key mapping"]
    end

    Lib --> CoreInput
    Lib --> Hook
    Lib --> Inject
    Lib --> VK
    Hook --> VK
    Inject --> VK
    Clipboard --> CoreInput
    Ipc --> Hook
    Window --> Clipboard
    Focus --> Clipboard
    Console --> AppMain["app main<br/>(windows_subsystem windows)"]
```

**Diagram sources**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/win/src/clipboard.rs:1-1047](file://crates/win/src/clipboard.rs#L1-L1047)
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)
- [crates/win/src/instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)
- [crates/win/src/focus.rs:1-246](file://crates/win/src/focus.rs#L1-L246)
- [crates/win/src/window.rs:1-115](file://crates/win/src/window.rs#L1-L115)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

**Section sources**
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)

## Core Components

The backend's public surface is intentionally tiny. `WindowsBackend` holds a single `KeyboardHook`, forwards `listen` and `inject`, and `stop_listen()` shuts down the hook thread from any other thread.

| Symbol | Module | Purpose |
| --- | --- | --- |
| `WindowsBackend` | `lib.rs` | Structural impl of `InputBackend`; owns `KeyboardHook` |
| `KeyboardHook` | `hook.rs` | Low-level `WH_KEYBOARD_LL` hook with its own message-pump thread |
| `quit()` | `hook.rs` | Thread-safe shutdown via `PostThreadMessageW(WM_QUIT)` |
| `send_keys` | `inject.rs` | Emits synthetic keystrokes through `SendInput` |
| `wait_for_release` / `force_release` | `inject.rs` | Drives physical key release before synthetic Ctrl+C |
| `acquire(name)` / `Guard` | `instance.rs` | Namespaced mutex preventing second listener |
| `spawn` / `shutdown` / `post` | `ipc.rs` | Signal receiver window and cross-process routing |
| `current` / `blocked_reason` | `focus.rs` | Foreground window context used by the gate step |
| `owner` | `window.rs` | Per-thread owner HWND required by `OpenClipboard` |
| `decode` / `encode` | `vk.rs` | Round-trip mapping between `PhysicalKey` and Virtual-Key codes |

**Section sources**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Architecture Overview

The Windows backend is composed of several cooperating message pumps. Understanding them is essential because several failure modes stem from thread lifetime and queue ordering.

```mermaid
sequenceDiagram
    participant App as "App main"
    participant Backend as "WindowsBackend"
    participant Hook as "KeyboardHook"
    participant Win as "Win32 Hook Subsystem"
    participant Pump as "pump_messages thread"
    participant Handler as "EventHandler closure"

    App->>Backend: listen(on_event)
    Backend->>Hook: listen(on_event)
    Hook->>Pump: spawn pump_messages()
    Pump->>Win: SetWindowsHookExW(WH_KEYBOARD_LL, ...)
    Win-->>Pump: WH_KEYBOARD_LL callbacks
    Pump->>Hook: hook_proc(code, wparam, lparam)
    Hook->>Handler: dispatch(KeyEvent)
    Handler-->>Hook: Control::Pass / Consume / Stop
    Hook-->>Pump: LRESULT(1) if consumed
    Note over Pump: Loop until WM_QUIT or Stop
    App->>Hook: quit()
    Hook->>Pump: PostThreadMessageW(WM_QUIT)
    Pump->>Win: UnhookWindowsHookEx
```

**Diagram sources**
- [crates/win/src/lib.rs:25-51](file://crates/win/src/lib.rs#L25-L51)
- [crates/win/src/hook.rs:44-121](file://crates/win/src/hook.rs#L44-L121)

A second, independent pump lives in `ipc.rs` and routes `Reload`/`Takeover` signals from another process through a message-only window class. A third window object lives in `window.rs` and is created per thread solely to satisfy `OpenClipboard`'s ownership requirement.

```mermaid
flowchart TD
    Start(["App start"]) --> PrepareStdio["console::prepare_stdio()"]
    PrepareStdio --> AcquireInstance{"instance::acquire<br/>CreateMutexW"}
    AcquireInstance -->|Already exists| Abort["Exit: listener already running"]
    AcquireInstance -->|Acquired| SpawnIpc["ipc::spawn(on_signal)"]
    SpawnIpc --> RunBackend["WindowsBackend.listen(on_event)"]
    RunBackend --> PumpLoop["pump_messages loop"]
    PumpLoop --> GetMessage["GetMessageW"]
    GetMessage -->|MSG| Dispatch["TranslateMessage + DispatchMessageW"]
    GetMessage -->|<= 0| ExitHook["Unhook + exit"]
    Dispatch --> HookProc["hook_proc -> dispatch"]
    HookProc --> RuleMatch{"Control?"}
    RuleMatch -->|Pass| CallNext["CallNextHookEx"]
    RuleMatch -->|Consume| Hide["Return LRESULT(1)"]
    RuleMatch -->|Stop| Quit["PostQuitMessage"]
```

**Diagram sources**
- [crates/win/src/console.rs:108-187](file://crates/win/src/console.rs#L108-L187)
- [crates/win/src/instance.rs:60-84](file://crates/win/src/instance.rs#L60-L84)
- [crates/win/src/ipc.rs:99-198](file://crates/win/src/ipc.rs#L99-L198)
- [crates/win/src/hook.rs:64-121](file://crates/win/src/hook.rs#L64-L121)

## Detailed Component Analysis

### KeyboardHook — the message pump

`KeyboardHook` is the heart of the backend. It does not itself run the hook; instead `listen` installs it inside an internal `pump_messages` function that owns the thread. This design follows two constraints described in the source comments:

1. The hook procedure must be a free function, so the handler closure is stored in the static `HANDLER` mutex rather than being passed directly.
2. `PostQuitMessage` only works on the thread that called it, so the hook thread's ID is stashed in the static `HOOK_THREAD` atomic so `quit()` can ask it to exit.

| Aspect | Detail |
| --- | --- |
| Global state | `HANDLER: Mutex<Option<EventHandler>>`, `HOOK_THREAD: AtomicU32` |
| Install | `SetWindowsHookExW(WH_KEYBOARD_LL, hook_proc, module_handle, 0)` |
| Pump | `GetMessageW` loop, `TranslateMessage`, `DispatchMessageW`, `UnhookWindowsHookEx` on exit |
| Shutdown | `quit()` posts `WM_QUIT` to `HOOK_THREAD` |
| Event decode | `vk::decode(vkCode, LLKHF_EXTENDED)` produces `KeyEvent` |
| Consumption | `LRESULT(1)` hides the key from the target app |

```mermaid
flowchart TD
    Entry(["set_win_hook_proc"]) --> HC_ACTION{"code == HC_ACTION?"}
    HC_ACTION -->|No| Next["CallNextHookEx(None, ...)"]
    HC_ACTION -->|Yes| Decode["vk::decode(vkCode, extended)"]
    Decode --> NoneKey{"Key resolved?"}
    NoneKey -->|No| Next
    NoneKey -->|Yes| BuildEvent["Build KeyEvent{down, injected, at_ms}"]
    BuildEvent --> Dispatch["dispatch(event)"]
    Dispatch --> Result{"Control?"}
    Result -->|Pass| PassThrough["return LRESULT(0)"]
    Result -->|Consume| Hide["return LRESULT(1)"]
    Result -->|Stop| QuitMsg["PostQuitMessage(0) + return LRESULT(1)"]
```

**Diagram sources**
- [crates/win/src/hook.rs:64-121](file://crates/win/src/hook.rs#L64-L121)

**Section sources**
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)

### inject.rs — synthetic input emission

`send_keys` builds an array of `INPUT { type: INPUT_KEYBOARD }` structures, resolves each `PhysicalKey` through `vk::encode`, maps the virtual code to a scan code with `MapVirtualKeyW(MAPVK_VK_TO_VSC)`, sets `KEYEVENTF_EXTENDEDKEY` when needed and `KEYEVENTF_KEYUP` for release sequences, then calls `SendInput` once. If the count of accepted inputs differs from the number requested, it returns `BackendError::Inject`.

Two higher-level helpers guard against the classic modifier-stuck problem that appears when the hook fires while the user still holds Ctrl:

- `wait_for_release(keys, timeout)` polls `GetAsyncKeyState` on the exact keys that triggered the hotkey and returns the ones still held after the deadline.
- `force_release(keys)` synthesises key-up messages for those remaining keys so the next synthetic Ctrl+C is not read as Ctrl+Shift+C.

**Section sources**
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)

### clipboard.rs — full buffer snapshot

The clipboard module is the largest component. Its central challenge is that a snapshot must restore *every* format a previous copy placed in the buffer, including delayed-render formats that report existence but hold no bytes under their own `GetClipboardData`. The handling strategy:

- Classify each enumerated format as text (`CF_TEXT`, `CF_OEMTEXT`, `CF_UNICODETEXT`, `CF_LOCALE`, `CF_NULL`), content (`CF_BITMAP`, `CF_DIB`, `CF_DIBV5`, `CF_ENHMETAFILE`, `CF_TIFF`, `CF_HDROP`, image DSP variants, plus known names like `HTML Format`, `Rich Text Format`, `XML Spreadsheet`), object handle (`CF_BITMAP`, `CF_ENHMETAFILE`, `DataObject`, `Ole Private Data`), line-copy marker (`MSDEVLineSelect`, `VisualStudioEditorOperationsLineCutCopyClipboardTag`), or image/file name-based formats.
- Derive a `BufferKind` (`Empty`, `Text`, `Image`, `Files`, `Mixed`) before reading bytes; this decides how to rebuild the buffer.
- Read raw bytes with `GlobalAlloc`/`GlobalLock`/`GlobalSize`/`GlobalUnlock`, treating OLE-owned handles specially.
- For delayed-render formats whose `GetClipboardData` returns a null pointer, fall back to `OleGetClipboard` → `IDataObject::GetData`, closing the clipboard around the call so the owner can render into it.

Critical safety notes documented in the module:

| Risk | Mitigation |
| --- | --- |
| `SetClipboardData` transfers ownership of the block to the system — do not free it | Blocks are owned by the clipboard until the application releases them |
| `GetClipboardData` returns a locked system block — do not modify or unlock beyond usage | Lock, slice, use, unlock pattern |
| Delayed-render formats return null pointers | Fallback through `OleGetClipboard` |
| Registered editor formats embed data in hand, not memory — `GlobalLock` corrupts heap | Classified and skipped via `is_content_format` |
| Object-handle formats crash on `GlobalLock` | Classified as object handles and bypassed |

**Section sources**
- [crates/win/src/clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)

### console.rs — GUI-mode stdio

When the binary is compiled with `#![cfg_attr(windows, windows_subsystem = "windows")]`, the process has no console at all, and `println!` panics on the first write. The `prepare_stdio` helper solves this by running exactly once and returning whether it attached to the parent console and how many handles it replaced.

Its logic branches on three conditions observed in practice:

1. **Parent console attached** (`AttachConsole(ATTACH_PARENT_PROCESS)` succeeds) — rebind stdin/stdout/stderr to `CONIN$` and `CONOUT$` of the parent.
2. **No console at all** (double-click launch) — redirect all three streams to `NUL` so logging never panics.
3. **Streams already redirected** (pipe, `cargo test` capture) — leave them untouched, otherwise captured output breaks.

It uses `GetConsoleWindow` to detect an existing console early, `GetStdHandle` plus `GetFileType` to detect pipes/disk targets, and opens devices through `CreateFileW` with `OPEN_EXISTING`. A global `PREPARED: OnceLock<(bool, u8)>` guarantees idempotency. A `probe()` diagnostic prints the resulting handle types for debugging.

```mermaid
flowchart TD
    Start(["prepare_stdio"]) --> HasConsole{"GetConsoleWindow != NULL?"}
    HasConsole -->|Yes| Done(["Already a console process"])
    HasConsole -->|No| Attach["AttachConsole(PARENT)"]
    Attach --> LoopStd["Iterate STD_INPUT_HANDLE / OUTPUT / ERROR"]
    LoopStd --> Redirected{"Handle redirected?"}
    Redirected -->|Yes| Skip["Leave handle as-is"]
    Redirected -->|No| Decide{"Attached to parent?"}
    Decide -->|Yes| OpenDevice["open_device(CONIN$ or CONOUT$)"]
    Decide -->|No| UseNul["open_device(NUL)"]
    OpenDevice --> SetStd["SetStdHandle (or keep original on failure)"]
    UseNul --> SetStd
    SetStd --> More{"More handles?"}
    More -->|Yes| LoopStd
    More -->|No| ClearErr["SetLastError(0)"]
    ClearErr --> Done
```

**Diagram sources**
- [crates/win/src/console.rs:108-187](file://crates/win/src/console.rs#L108-L187)

**Section sources**
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)

### instance.rs — single-instance enforcement

Because a low-level hook is installed per process and hooks fire in reverse installation order, two concurrent `switch.exe` instances would collide: the later one consumes keys the earlier one would have seen, producing the silent "program doesn't work" symptom. The fix is to refuse the second listener entirely using a named mutex.

| Aspect | Detail |
| --- | --- |
| Mutex name | `Local\QEX.Switch.listener` (session-scoped prefix) |
| Creation | `CreateMutexW(None, true, name)` — `true` means immediate ownership |
| Collision detection | `GetLastError() == ERROR_ALREADY_EXISTS` |
| Ownership | `Guard` struct wrapping `HANDLE`; `Drop` calls `CloseHandle` |
| Error path | Returns `String` — CLI prints reason and stops listening |

**Section sources**
- [crates/win/src/instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)

### ipc.rs — signal routing via a message window

The IPC subsystem lets a new process command the running listener to reload its config or terminate gracefully. Instead of a global event, it registers a unique window class `QEX.Switch.listener` and finds it by name from the sender. Messages use IDs from `RegisterWindowMessageW("QEX.Switch.reload")` and `"QEX.Switch.takeover"` so the same numeric IDs are returned in every process without coordination.

```mermaid
sequenceDiagram
    participant Sender as "New switch.exe"
    participant IPC as "ipc::post"
    participant Win as "FindWindowExW / PostMessageW"
    participant Receiver as "ipc::run()"
    participant Handler as "on_signal closure"

    Sender->>IPC: post(Signal::Reload)
    IPC->>Win: FindWindowExW(class="QEX.Switch.listener")
    Win-->>IPC: HWND
    IPC->>Win: PostMessageW(reload_msg_id, lParam=pid)
    Win->>Receiver: queued message
    Receiver->>Handler: handle(Signal::Reload, pid)
    Handler-->>Receiver: done
    Note over Receiver: Loop continues waiting for next message
```

Key details:

- `spawn(on_signal)` creates a dedicated `"switch-ipc"` thread, registers the window class (tolerating `ERROR_CLASS_ALREADY_EXISTS`), creates a `HWND_MESSAGE` window, and stores both its `THREAD_ID` and the message `IDS` in static mutexes.
- `shutdown()` posts `WM_QUIT` to the worker thread and joins it, ensuring the dead process's window is destroyed before a new instance claims the class name.
- `wnd_proc` matches incoming message IDs against the registered ones and forwards to the handler with `lParam` cast to the sender PID (clamped to non-zero via `.max(0)`). Unknown messages are forwarded to `DefWindowProcW` so `WM_DESTROY` still drains the loop.

**Section sources**
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)

### focus.rs — foreground window context

The focus gate answers the question "should we even try to recode here?" Two lines suffice: the foreground window's process name and class name. If either matches a terminal heuristic, the action is blocked and the reason is returned for logging.

Heuristics are split into two lists:

- `CONSOLE_CLASSES` — top-level terminal window classes (`CASCADIA_HOSTING_WINDOW_CLASS`, `PseudoConsoleWindow`, `ConsoleWindowClass`).
- `CONSOLE_PROCESSES` — long list of terminal binaries from `alacritty.exe` to `zsh.exe`, compared case-insensitively without path.

`current()` resolves the foreground HWND, extracts PID via `GetWindowThreadProcessId`, and resolves both the class name (up to 256 chars) and process image name (via `QueryFullProcessImageNameW` with `PROCESS_QUERY_LIMITED_INFORMATION`). Access errors are treated as "normal GUI" rather than blocking, because silently skipping the hotkey is safer than attempting recoding in a hostile context.

**Section sources**
- [crates/win/src/focus.rs:1-246](file://crates/win/src/focus.rs#L1-L246)

### window.rs — clipboard owner HWND

`OpenClipboard` requires an owner window; passing `NULL` attaches the clipboard to the current task, which loses the service-window reference and causes subsequent reads of the same buffer to enumerate zero formats. The fix is a dedicated hidden window registered once per process and created once per thread.

| Aspect | Detail |
| --- | --- |
| Window class | `QEX.Switch.ClipboardOwner` |
| Title | `QEX Switch clipboard owner` |
| Visibility | `HWND_MESSAGE` — invisible, no Alt-Tab entry |
| Lifecycle | Created once per thread via `thread_local! OWNER`, reused |
| Registration | Process-wide `OnceLock<bool>` flag |
| Proc | Delegates everything to `DefWindowProcW`; no custom pumping |

The comment explains the per-thread requirement precisely: `OpenClipboard` refuses a window belonging to another thread with `ERROR_INVALID_WINDOW_HANDLE (0x80070578)`.

**Section sources**
- [crates/win/src/window.rs:1-115](file://crates/win/src/window.rs#L1-L115)

### vk.rs — Virtual-Key constant mapping

This module is the shared translation layer between the platform-independent `PhysicalKey` model and Win32 virtual-key codes. It declares the constants for left/right modifiers and special keys, maintains an `EXTENDED_VKS` table used to set `KEYEVENTF_EXTENDEDKEY` for synthetic input, and provides symmetric `decode` (hook path) and `encode` (injection path).

Notable mapping decisions:

- Left/right distinction comes from the VK code itself (`VK_LCONTROL` vs `VK_RCONTROL`), not from modifier-state polling.
- Numeric ranges cover ASCII letters (`0x41..=0x5A`), digits (`0x30..=0x39`), function keys (`0x70..=0x87`), numpad (`0x60..=0x69`), and a `named_from_vk` fallback for the remainder.
- `encode` mirrors this: alphabetic characters are uppercased, digits and functions are mapped by range, and named keys go through `vk_from_named`.
- Numpad Enter is flagged extended so it reaches the keypad Enter rather than the regular Enter.

```mermaid
classDiagram
    class PhysicalKey {
        +KeyId id
        +Side side
    }
    class KeyId {
        <<enum>>
        Ctrl
        Shift
        Alt
        Win
        Char
        Digit
        Function
        Numpad
        Named
    }
    class Side {
        <<enum>>
        Left
        Right
        Any
    }
    class VkModule {
        +u32 VK_LSHIFT
        +u32 VK_RSHIFT
        +u32 VK_LCONTROL
        +u32 VK_RCONTROL
        +u32 VK_RETURN
        -u32[] EXTENDED_VKS
        +decode(vk, extended) Option~PhysicalKey~
        +encode(key) Option~(u32, bool)~
        +is_extended(vk) bool
    }
    PhysicalKey --> KeyId : "has"
    PhysicalKey --> Side : "has"
    VkModule --> PhysicalKey : "decodes to"
    VkModule --> PhysicalKey : "encodes from"
```

**Diagram sources**
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

**Section sources**
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

## Dependency Analysis

The `switch-win` crate depends only on `switch-core`, `thiserror`, and the `windows` crate. The `windows` dependency is pulled in through the workspace `[workspace.dependencies]` section where the feature subset is explicitly declared alongside rationale comments.

| Feature group | Features enabled | Used by |
| --- | --- | --- |
| Foundation + Threading | `Win32_Foundation`, `Win32_System_Threading` | All components |
| Input | `Win32_UI_Input_KeyboardAndMouse` | `inject.rs` |
| Messaging | `Win32_UI_WindowsAndMessaging` | `hook.rs`, `ipc.rs`, `window.rs` |
| Library loader | `Win32_System_LibraryLoader` | `hook.rs`, `ipc.rs`, `window.rs` |
| Security attributes | `Win32_Security` | `instance.rs` (`CreateMutexW` signature) |
| Clipboard data exchange | `Win32_System_DataExchange` | `clipboard.rs` |
| Global memory | `Win32_System_Memory` | `clipboard.rs` |
| OLE + COM | `Win32_System_Ole`, `Win32_System_Com`, `Win32_System_Com_StructuredStorage`, `Win32_Graphics_Gdi` | `clipboard.rs` |
| Console | `Win32_System_Console` | `console.rs` |
| File system | `Win32_Storage_FileSystem` | `console.rs` |

```mermaid
graph LR
    Core["switch-core<br/>InputBackend, KeyEvent,<br/>PhysicalKey, Control"]
    Hook["hook.rs"]
    Inject["inject.rs"]
    Clipboard["clipboard.rs"]
    Console["console.rs"]
    Instance["instance.rs"]
    Ipc["ipc.rs"]
    Focus["focus.rs"]
    Window["window.rs"]
    Vk["vk.rs"]
    Lib["lib.rs"]

    Lib --> Hook
    Lib --> Inject
    Lib --> Vk
    Hook --> Vk
    Inject --> Vk
    Clipboard --> Core
    Console --> Core
    Instance --> Core
    Ipc --> Hook
    Window --> Clipboard
    Focus --> Core
```

**Diagram sources**
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)

**Section sources**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Performance Considerations

- **Hook dispatch is lock-guarded only briefly.** `dispatch` acquires the static `HANDLER` mutex, clones the closure, drops the guard, then acquires the inner `Mutex<Option<EventHandler>>`. This avoids holding the static mutex during rule matching, which keeps the hook thread responsive.
- **`GetAsyncKeyState` polling interval.** `wait_for_release` sleeps 10 ms between polls, which is a deliberate trade-off: frequent enough to unstick modifiers promptly, not so frequent as to busy-spin.
- **`SendInput` is batched.** All keys in a sequence are packed into a single `INPUT` array and sent in one call; the return count is checked so partial sends are reported rather than silently dropped.
- **Class registration is cached.** Both `window.rs::class_registered` and `ipc.rs` rely on `RegisterClassW` idempotence, avoiding repeated registration costs.
- **Clipboard classification happens before byte reads.** `buffer_kind` walks the format list once and decides reconstruction strategy up front, preventing unnecessary allocations when the buffer is empty or purely text.
- **Feature subset minimisation.** The workspace `Cargo.toml` enumerates only the `Win32_*` feature gates actually used, reducing compile time and binary size versus enabling the entire `windows` crate.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

### Hooks fail to install under restricted permissions

`SetWindowsHookExW` can return an error when the process lacks the necessary privilege level. In `pump_messages` this is mapped to `BackendError::Listen(e.to_string())`. Because the install happens on the calling thread (not the pump thread), the `BackendError` propagates straight out of `listen`. Diagnosis tip: check the logged error string and verify the caller has UIPI elevation relative to the receiving applications.

### Clipboard format mismatches cause empty snapshots

If the clipboard contains a registered editor format such as `MSDEVLineSelect` or `VisualStudioEditorOperationsLineCutCopyClipboardTag`, calling `GlobalLock` on it corrupts the heap and can abort the process with `STATUS_HEAP_CORRUPTION`. The module guards against this by classifying such entries as content markers and skipping them. If a newly introduced editor format crashes the snapshot, add its name to the appropriate classify list (`CONTENT_NAMES`, `OBJECT_HANDLE_NAMES`, or `IMAGE_NAMES`) and mark it as content so the snapshot still reports a non-empty result.

### Stuck message pumps

Both `pump_messages` (hook) and `run` (IPC) loop on `GetMessageW` until it returns `<= 0`. If neither receives `WM_QUIT`, the thread stays alive forever:

- The hook thread is stopped by `quit()`, which posts `WM_QUIT` to `HOOK_THREAD`. If `HOOK_THREAD` still reads `0`, the hook was never fully installed, and nothing posts. Guard against stale hooks by checking the install result before storing the thread ID.
- The IPC thread is stopped by `shutdown()`, which posts `WM_QUIT` to `THREAD_ID` and joins the worker. `WM_DESTROY` also posts `WM_QUIT`, so destroying the window is a secondary drain path.
- Verify the window class name match: `FindWindowExW` in `post` returns an error if no window of class `QEX.Switch.listener` exists, which happens when the listener started from a different user session.

### Stdio panics in GUI mode

If `println!` panics after `prepare_stdio`, the most likely cause is that `SetStdHandle` failed on one of the handles and the original invalid handle was preserved. The module tolerates this deliberately (returns `Ok(())` on failure), but the resulting log output will be lost. Use `console::probe()` with `--stdio-probe` to inspect the actual handles; a type mismatch between inherited `CHAR` handles and the newly opened `CONOUT$` handles indicates `AttachConsole` did not attach.

### Duplicate listener silently conflicts

If two copies of the program run, the second wins the hook but steals the key event, leaving the first appearing broken. `instance::acquire` detects this via `CreateMutexW` + `ERROR_ALREADY_EXISTS` and returns an error containing "уже запущен". Make sure the caller treats any error from `acquire` as fatal for the listener, and that the `Guard` is never dropped early (which would release the name prematurely).

### Synthesised keys misbehave (stuck modifiers)

Even after a hotkey fires, the user may still physically hold Ctrl/Shift: the double rule decides on a press, so its keys are still in hand, while a single rule fires only once nothing is held, making the wait there mere insurance. A plain synthetic Ctrl+C is then read by the target as Ctrl+Shift+C. Use `wait_for_release` followed by `force_release` before issuing synthetic input, as the injection module documents. Without this, the following synthetic key-up arrives late, and the app sees a genuine (non-injected) release that simply removes the key from its held-set.

**Section sources**
- [crates/win/src/hook.rs:64-121](file://crates/win/src/hook.rs#L64-L121)
- [crates/win/src/clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)
- [crates/win/src/console.rs:108-187](file://crates/win/src/console.rs#L108-L187)
- [crates/win/src/instance.rs:60-84](file://crates/win/src/instance.rs#L60-L84)
- [crates/win/src/inject.rs:70-108](file://crates/win/src/inject.rs#L70-L108)

## Conclusion

The `switch-win` backend cleanly isolates all Win32 interaction behind the `InputBackend` trait implemented in `crates/win/src/lib.rs`. Each subsystem owns exactly one concern:

- `hook.rs` installs the low-level keyboard hook and owns the message-pump thread plus a thread-safe `quit()` shutdown path.
- `inject.rs` emits synthetic keystrokes via `SendInput` and coordinates physical-release recovery.
- `clipboard.rs` captures and reconstructs the complete clipboard across text, image, file, and delayed-render formats.
- `console.rs` makes GUI-mode processes still able to print logs by wiring `CONOUT$`/`CONIN$`/`NUL`.
- `instance.rs` enforces a single listener through a session-scoped named mutex.
- `ipc.rs` routes reload and takeover commands from another process through a message-only window.
- `focus.rs` identifies terminal context so the recoding gate stays quiet there.
- `window.rs` supplies per-thread owner HWNDs required by the clipboard.
- `vk.rs` provides the round-trip `PhysicalKey` ↔ Virtual-Key mapping used by both hook and injection.

The workspace `Cargo.toml` declares a precise `windows` feature subset, each entry annotated with the call site it enables, keeping the build footprint small.

[No sources needed since this section summarizes without analyzing specific files]

## Appendices

### Module responsibility summary

| Module | Trait boundary exposure | Primary external calls |
| --- | --- | --- |
| `hook.rs` | `KeyboardHook` implements `InputBackend` | `SetWindowsHookExW`, `GetMessageW`, `PostQuitMessage`, `CallNextHookEx` |
| `inject.rs` | `send_keys` | `SendInput`, `MapVirtualKeyW`, `GetAsyncKeyState` |
| `clipboard.rs` | Full buffer snapshot logic | `OpenClipboard`, `EnumClipboardFormats`, `GetClipboardData`, `SetClipboardData`, `OleGetClipboard` |
| `console.rs` | `prepare_stdio`, `probe` | `AttachConsole`, `GetStdHandle`, `GetFileType`, `CreateFileW`, `SetStdHandle` |
| `instance.rs` | `acquire`, `Guard` | `CreateMutexW`, `CloseHandle`, `GetLastError` |
| `ipc.rs` | `spawn`, `shutdown`, `post` | `RegisterWindowMessageW`, `CreateWindowExW`, `FindWindowExW`, `PostMessageW`, `PostThreadMessageW` |
| `focus.rs` | `current`, `blocked_reason` | `GetForegroundWindow`, `GetWindowThreadProcessId`, `GetClassNameW`, `OpenProcess`, `QueryFullProcessImageNameW` |
| `window.rs` | `owner` | `RegisterClassW`, `CreateWindowExW` |
| `vk.rs` | `decode`, `encode`, `is_extended` | none (pure conversion) |

**Section sources**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

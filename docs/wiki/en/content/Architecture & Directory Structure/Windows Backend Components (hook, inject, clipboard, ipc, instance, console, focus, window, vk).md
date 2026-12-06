# Windows Backend Components (hook, inject, clipboard, ipc, instance, console, focus, window, vk)

<cite>
**Referenced Files in This Document**   
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/win/src/hook.rs](file://crates/win/src/hook.rs)
- [crates/win/src/inject.rs](file://crates/win/src/inject.rs)
- [crates/win/src/clipboard.rs](file://crates/win/src/clipboard.rs)
- [crates/win/src/ipc.rs](file://crates/win/src/ipc.rs)
- [crates/win/src/instance.rs](file://crates/win/src/instance.rs)
- [crates/win/src/console.rs](file://crates/win/src/console.rs)
- [crates/win/src/console_window.rs](file://crates/win/src/console_window.rs)
- [crates/win/src/focus.rs](file://crates/win/src/focus.rs)
- [crates/win/src/window.rs](file://crates/win/src/window.rs)
- [crates/win/src/vk.rs](file://crates/win/src/vk.rs)
- [crates/core/src/input.rs](file://crates/core/src/input.rs)
- [crates/core/src/hotkey.rs](file://crates/core/src/hotkey.rs)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
</cite>

## Table of Contents
1. Introduction
2. Project Structure
3. Core Components
4. Architecture Overview
5. Detailed Component Analysis
6. Dependency Analysis
7. Performance Considerations
8. Troubleshooting Guide
9. Conclusion

## Introduction

The `switch-win` crate implements the Windows side of the keyboard-input backend used by Switch. It turns raw Win32 low-level keyboard events into `KeyEvent`s for `switch-core`, injects synthetic keystrokes when needed, captures and restores the clipboard, enforces a single listener process, exposes cross-process reload/takeover signaling, bridges GUI-process standard streams back into a usable console, and — since the hotkey recorder lives in a console it does not own — locates and raises the terminal window that displays that console.

Its public contract lives in `lib.rs`: a single `WindowsBackend` struct implementing `switch_core::input::InputBackend`, plus a global `stop_listen()` helper that forcibly stops whichever `listen()` loop is running. That interface is what `crates/app/src/main.rs` calls, and it is also where `KeyboardHook.listen(...)` is wired into the engine. Module order in `lib.rs` is alphabetical: `clipboard`, `console`, `console_window`, `focus`, `hook`, `inject`, `instance`, `ipc`, `vk`, `window`.

This document examines each module under `crates/win/src/`, describing responsibility, entry points, synchronization strategy, and failure modes in detail, then shows how they compose together.

## Project Structure

The crate declares ten modules and one dependency line beyond `windows`, `thiserror`, and `switch-core`. The `windows` crate supplies every FFI binding; there are no direct Syscalls, only typed wrappers.

```mermaid
graph TB
    subgraph "App layer"
        app_main["app/src/main.rs<br/>run(), wire handler, listen()"]
    end

    subgraph "switch-win crate"
        win_lib["win/src/lib.rs<br/>WindowsBackend, stop_listen()"]
        hook_mod["win/src/hook.rs<br/>KeyboardHook, pump_messages()"]
        inject_mod["win/src/inject.rs<br/>send_keys(), force_release()"]
        clipboard_mod["win/src/clipboard.rs<br/>Clipboard snapshot/write"]
        ipc_mod["win/src/ipc.rs<br/>spawn(), post(), shutdown()"]
        instance_mod["win/src/instance.rs<br/>acquire(), Guard"]
        console_mod["win/src/console.rs<br/>prepare_stdio(), probe()"]
        console_window_mod["win/src/console_window.rs<br/>set_title(), top_window(), raise()"]
        focus_mod["win/src/focus.rs<br/>Focus, blocked_reason()"]
        window_mod["win/src/window.rs<br/>owner(), message-only HWND"]
        vk_mod["win/src/vk.rs<br/>decode(), encode()"]
    end

    app_main --> win_lib
    win_lib --> hook_mod
    win_lib --> inject_mod
    hook_mod --> vk_mod
    inject_mod --> vk_mod
    clipboard_mod --> window_mod
    app_main --> ipc_mod
    app_main --> instance_mod
    app_main --> console_mod
    app_main --> console_window_mod
    app_main --> focus_mod
```

**Diagram sources**  
- [crates/win/src/lib.rs:1-53](file://crates/win/src/lib.rs#L1-L53)
- [crates/app/src/main.rs:360-642](file://crates/app/src/main.rs#L360-L642)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

**Section sources**  
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Core Components

| Module | Responsibility | Entry Points | Sync Strategy | Failure Modes |
|---|---|---|---|---|
| `hook` | Install `WH_KEYBOARD_LL`, dispatch to rule engine, optionally consume/stop | `KeyboardHook::new`, `listen(on_event)`, `quit()` | `Mutex<Option<EventHandler>>` static; `AtomicU32 HOOK_THREAD`; per-event lock + drop before callback | `SetWindowsHookExW` fails → `BackendError::Listen`; poison error falls through to `Pass`; unmapped `vkCode` silently ignored via `CallNextHookEx` |
| `inject` | Synthesize key sequences using `SendInput` | `send_keys(keys, down)`, `wait_for_release`, `force_release` | None; relies on OS input queue | Unknown `PhysicalKey` returns `UnknownKey`; partial `SendInput` count returns `Inject`; unhandled held keys left to caller |
| `clipboard` | Full snapshot/restore of Win32 clipboard formats including deferred rendering | Module structs `Clipboard`, `Peek`, `Backup`; reads/writes via `OpenClipboard` | Per-open/close pair; OLE `STGMEDIUM` released with `ReleaseStgMedium` | `GlobalLock` on object handles corrupts heap; unknown named format causes `SetClipboardData` heap corruption; `OleGetClipboard` without open clipboard blocks renderer |
| `ipc` | One-way Reload/Takeover signal to an already-listening process | `spawn(handler)`, `Signal::post`, `shutdown()` | Static handlers/IDs guarded by `Mutex`; worker join in `shutdown` | `FindWindowExW` misses class → string error; `PostMessageW` fails → propagated string error; missing target thread ID in `shutdown` becomes no-op |
| `instance` | Enforce exactly one listener session-wide | `LISTENER`, `acquire(name)` returning `Guard` | Kernel mutex named `Local\QEX.Switch.listener` | `CreateMutexW` failure → formatted string error; `ERROR_ALREADY_EXISTS` → “already started” error; caller must keep `Guard` alive until exit |
| `console` | Make `stdout`/`stderr`/`stdin` usable inside a `windows_subsystem = "windows"` binary | `prepare_stdio()`, `probe()` | Process-wide `OnceLock<(bool, u8)>` result; never panics | `AttachConsole` fails → silently falls back to `NUL`; redirected handles kept untouched so test harnesses still work |
| `console_window` | Show the human the terminal window that displays our console (the recorder window) | `hwnd()`, `title_for(token)`, `own_token()`, `set_title(token)`, `top_window(token)`, `info(window)`, `describe(token)`, `raise(token)`, `raise_after_spawn(token)` | None; `EnumWindows` callback state lives on the caller's stack, waits use `thread::sleep` | No console → `hwnd()` is `None` and `describe()` says "консоли нет"; marker never appears → search falls back to `GetConsoleWindow()`; foreground refused → `FlashWindowEx` blinks instead, and `raise()` returns a protocol string rather than an error |
| `focus` | Identify foreground window and decide whether recode is blocked | `Focus`, `current()`, `blocked_reason(&Focus)` | None (pure function over small struct) | Invalid foreground window returns `None`; denied process handle returns empty name/class — both treated as “not a terminal”, which is intentionally conservative |
| `window` | Message-only owner HWND required by `SetClipboardData` | `owner()` | Thread-local `RefCell<Option<Option<HWND>>>`; class registered once process-wide via `OnceLock` | Class registration failure returns `None`; wrong-thread ownership causes `ERROR_INVALID_WINDOW_HANDLE (0x80070578)` if reused across threads |
| `vk` | Map between platform-independent `PhysicalKey` and `VK_*` codes and extended flags | `decode(vk, extended)`, `encode(key)`, `is_extended` | None; pure constants + lookups | Unmapped virtual code returns `None` (skipped event); non-alphabetic char/digit out of range returns `None` |

**Section sources**  
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/win/src/clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)
- [crates/win/src/instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)
- [crates/win/src/console_window.rs:1-469](file://crates/win/src/console_window.rs#L1-L469)
- [crates/win/src/focus.rs:1-200](file://crates/win/src/focus.rs#L1-L200)
- [crates/win/src/window.rs:1-115](file://crates/win/src/window.rs#L1-L115)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

## Architecture Overview

At startup `main` prepares stdio, loads config and journal, acquires the single-instance mutex, parses rules, creates actions, optionally runs self-test injection, constructs the handler closure, spawns the tray, starts IPC receive, builds the engine, spawns the worker thread, and finally hands the closure to `backend.listen(...)`. That call blocks on `pump_messages()`, which installs the hook and owns the `GetMessageW` loop. `Control::Stop` posted from the hook thread terminates the loop cleanly.

```mermaid
sequenceDiagram
    participant App as "main run()"
    participant Instance as "instance::acquire"
    participant IPC as "ipc::spawn"
    participant Engine as "Engine"
    participant Hook as "KeyboardHook.listen"
    participant Pump as "pump_messages"
    participant Proc as "hook_proc"
    participant Focus as "focus::current"

    App->>Instance: acquire(LISTENER)
    Instance-->>App: Guard
    App->>IPC: spawn(|signal,pid| ...)
    IPC-->>App: worker thread started
    App->>Engine: new(rules, ignore_injected)
    App->>Hook: listen(handler closure)
    Hook->>Pump: SetWindowsHookExW(WH_KEYBOARD_LL)
    Pump->>Pump: GetMessageW() loop
    Note over Pump: blocking, owns thread until WM_QUIT
    Proc->>Proc: decode(vk, flags) -> KeyEvent
    Proc->>Hook: dispatch(event)
    Hook->>Engine: on_key(KeyEvent)
    Engine->>Focus: current() / blocked_reason()
    Focus-->>Engine: None or reason
    Engine-->>Hook: Control Pass|Consume|Stop
    alt Consume
        Hook-->>Proc: LRESULT(1), hide event
    else Stop
        Proc->>Pump: PostQuitMessage(0)
        Pump exits UnhookWindowsHookEx
    else Pass
        Proc->>Proc: CallNextHookEx()
    end
```

**Diagram sources**  
- [crates/app/src/main.rs:360-642](file://crates/app/src/main.rs#L360-L642)
- [crates/win/src/hook.rs:40-121](file://crates/win/src/hook.rs#L40-L121)
- [crates/win/src/focus.rs:88-115](file://crates/win/src/focus.rs#L88-L115)

### End-to-End Keyboard Flow

```mermaid
flowchart TD
    A["Kernel posts LL keyboard event"] --> B{"code == HC_ACTION?"}
    B -->|No| C["CallNextHookEx(code,wparam,lparam)"]
    B -->|Yes| D["Read KBDLLHOOKSTRUCT"]
    D --> E["vk::decode(vkCode, LLKHF_EXTENDED)"]
    E -->|None| C
    E -->|Some| F["Build KeyEvent{down=!LLKHF_UP,<br/>injected=LLKHF_INJECTED, at_ms}"]
    F --> G["HANDLER.lock() -> clone -> drop"]
    G --> H{"handler Ok?"}
    H -->|No| C
    H -->|Yes| I["on_event.invoke(Event)"]
    I --> J{"Control"}
    J -->|Pass| C
    J -->|Consume| K["return LRESULT(1)"]
    J -->|Stop| L["PostQuitMessage(0)<br/>return LRESULT(1)"]
    K --> M["System discards event for apps"]
    L --> N["pump_messages breaks GetMessageW loop<br/>UnhookWindowsHookEx()"]
```

**Diagram sources**  
- [crates/win/src/hook.rs:74-121](file://crates/win/src/hook.rs#L74-L121)
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

## Detailed Component Analysis

### `hook.rs` — Low-Level Keyboard Hook

`KeyboardHook` is purposefully unit-sized and stateless; all real state is module-static. The design choice exists because the hook procedure must be a free function, and a free function cannot carry `self` directly — moving the closure into `HANDLER` solves that while keeping the hot path cheap: `dispatch` clones the `Arc` under the mutex and releases the lock before invoking it.

Entry points:

- `KeyboardHook::new()` — trivial constructor.
- `listen(on_event)` — installs the handler into `HANDLER`, calls `pump_messages()`, and clears `HANDLER` afterward regardless of success.
- `quit()` — posts `WM_QUIT` to `HOOK_THREAD` from any thread.

Synchronization strategy:

- `static HANDLER: Mutex<Option<EventHandler>>` serializes assignment during `listen()` with concurrent hook callbacks, but the expensive matching happens outside the lock. If the mutex is poisoned by a panying handler, `dispatch` returns `Pass` rather than deadlocking applications.
- `static HOOK_THREAD: AtomicU32` records the thread owning the message loop. `SeqCst` ordering is conservative but harmless here since it is written once at start and read during teardown.
- The hook callback itself holds no Rust locks across application code boundaries.

Hook registration and pump loop:

- `SetWindowsHookExW(WH_KEYBOARD_LL, ...)` uses the *module* handle returned by `GetModuleHandleW(None)` as `hmod`. Passing `NULL` restricts installation to the current desktop/session’s hooks table and is required for the hook to fire reliably from a GUI subsystem binary.
- `GetMessageW(&mut msg, None, 0, 0)` is the classic message pump. `got <= 0` means `WM_QUIT` arrived or enumeration failed, so the loop breaks, `UnhookWindowsHookEx` is called, and `HOOK_THREAD` is cleared to zero.
- `TranslateMessage` is called unconditionally for every message; its effect is mostly idempotent for keyboard messages but keeps the pump idiomatic.

Termination channels:

- **`Control::Stop`**: `hook_proc` posts `WM_QUIT` to itself with `PostQuitMessage(0)`. Only the owning thread may do this, which is why the thread ID was captured during registration rather than looked up per-event.
- **`quit()`**: from another thread, sends `WM_QUIT` through `PostThreadMessageW`. If `HOOK_THREAD` is still zero — meaning either nothing has been installed yet, or the loop already exited — the call is silently skipped. This deliberately avoids crashing CLI invocations that call `stop_listen()` as part of normal shutdown after a short-lived `--selftest`.
- Poisoned mutexes in `quit()`’s callers are not caught; they surface as panics. Because `quit` only reads an atomic, poisoning can only reach it through the `listen()` body after `pump_messages()` returned with an error, and even then the stored ID might still be valid, so it tries once.

Common pitfalls and their mitigations:

1. **Long work inside `dispatch`** — mitigated by cloning the handler reference and dropping the guard before calling. A panic there leaves no Rust lock held, but applications will have just received `Control::Stop` semantics or not depending on timing; logs capture outcomes instead.
2. **Forgetting `UnhookWindowsHookEx`** — the function is placed in the post-loop block so it runs even after `GetMessageW` returns a negative value. However, early returns inside the `unsafe` region would skip it; there are none today.
3. **Cross-thread `PostQuitMessage`** — avoided by capturing `GetCurrentThreadId()` before the loop and routing other-thread requests through `PostThreadMessageW`.
4. **`WH_KEYBOARD_LL` chain ordering** — installing later suppresses earlier installers. `instance.rs` exists precisely so there is only ever one switch installer per session.

**Section sources**  
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/lib.rs:40-51](file://crates/win/src/lib.rs#L40-L51)

### `inject.rs` — Synthetic Input via `SendInput`

This module turns `PhysicalKey`s into real-system keystrokes so that self-tests can trigger their own hotkeys and so that the recoding pipeline can emit `Ctrl+C`/`Ctrl+V`.

Responsibilities:

- `send_keys(keys, down)` maps each `PhysicalKey` through `vk::encode`, converts the resulting `VK_*` to a scan code via `MapVirtualKeyW(VT_MAP_KEY)`, sets `KEYEVENTF_EXTENDEDKEY` and/or `KEYEVENTF_KEYUP`, batches them into `INPUT` structures, and calls `SendInput`.
- `wait_for_release(keys, timeout)` polls `GetAsyncKeyState` every ten milliseconds until all target keys report “not held” or the deadline arrives, returning any still-held keys.
- `held_keys(keys)` filters keys whose `0x8000` high bit is set in `GetAsyncKeyState`.
- `force_release(keys)` issues synthetic `KEYEVENTF_KEYUP` for those held keys and returns their display names for journaling.

Synchronization strategy: none. These functions are short, side-effecting operations intended for the dedicated worker thread launched by `main`. They do not touch Rust locks or the hook thread.

Failure modes:

- `vk::encode` returning `None` yields `BackendError::UnknownKey(key.display())`.
- `SendInput` accepting fewer inputs than submitted returns `BackendError::Inject(...)` naming the count mismatch.
- `wait_for_release` does not release stuck modifier keys; the caller receives them explicitly and must pass them to `force_release`. The documentation notes this contract clearly.

Why synthetic events must be distinguishable:

A key pressed by `SendInput` arrives in `hook_proc` with `LLKHF_INJECTED` set, producing `KeyEvent { injected: true }`. The rule engine applies `ignore_injected` based on config (`false` for `--selftest`, otherwise the configured value) so that injected keystrokes are not fed twice into rules and actions. Without this guard the loop would recurse: sending `Ctrl+C` fires the action, which sends more keystrokes, which fires again.

```mermaid
flowchart LR
    A["PhysicalKey[] + down"] --> B["vk::encode"]
    B -->|None| E["BackendError::UnknownKey"]
    B -->|OK| C["MapVirtualKeyW(vk, MAPVK_VK_TO_VSC)"]
    C --> D["Build INPUT KEYBDINPUT<br/>wVk + wScan + dwFlags"]
    D --> F["SendInput()"]
    F --> G{"sent == inputs.len()?"}
    G -->|No| H["BackendError::Inject"]
    G -->|Yes| I["Ok(())"]
```

**Diagram sources**  
- [crates/win/src/inject.rs:20-49](file://crates/win/src/inject.rs#L20-L49)
- [crates/win/src/vk.rs:118-157](file://crates/win/src/vk.rs#L118-L157)

**Section sources**  
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)

### `clipboard.rs` — Full Format Snapshot, Restore, and Deferred Rendering

Clipboard handling is the richest module. Its documented purpose is to make recoding *work*, not merely to copy text, because modern applications publish several related formats simultaneously.

Scope highlights:

- Constants define standard formats: `CF_TEXT`, `CF_OEMTEXT`, `CF_UNICODETEXT`, `CF_HDROP`, `CF_LOCALE`, `CF_NULL`, plus bitmap/metafile/image families and DSP variants.
- `is_text_format` recognizes plain text and locale markers, ensuring locale is treated as metadata rather than separate content.
- `CONTENT_NAMES` lists known content-bearing *names* (`"HTML Format"`, `"Rich Text Format"`, `"XML Spreadsheet"`) because some registered-but-content formats have dynamic IDs resolvable only by name.
- `is_content_format` classifies readable content: text, bitmaps, metafiles, `CF_HDROP`, and image-related names. It deliberately excludes editor-specific markers such as `MSDEVLineSelect` and `VisualStudioEditorOperationsLineCutCopyClipboardTag`.
- `OBJECT_HANDLE_NAMES` lists `"DataObject"` and `"Ole Private Data"`, whose backing objects are Windows handles rather than `HGLOBAL` blocks. Applying `GlobalLock` to them caused heap corruption observed in `.sandbox/wer.txt` and `.sandbox/npp/live7.log`.
- `buffer_kind` reduces the enumerated format list into `BufferKind::Empty`/`Text`/`Image`/`Files`/`Mixed` using three bits. This classification runs *before* reading any bytes and controls how data is written back.
- `is_line_copy_marker` detects Notepad++-style indicators that signal “copy whole line without selection”. Their presence means no actual text selection occurred, so the pipeline skips insertion logic. The comment documents that reading these formats actually fails with `ERROR_INVALID_HANDLE (6)`, and writing them back crashes the process — so they are ignored as content entirely.

Reading path:

1. Open clipboard with the message-owner window returned by `window::owner()`.
2. Enumerate all formats with `EnumClipboardFormats`.
3. For each, read `GetClipboardFormatNameW`, classify it, and either:
   - Copy bytes directly from `HGLOBAL` via `GlobalLock` + slice, for safe content formats.
   - Fetch delayed-render data through `OleGetClipboard` → `IDataObject::GetData` for formats whose `GetClipboardData` returned a null pointer.
   - Skip object-handle formats without attempting `GlobalLock`.

Writing path:

- Allocate moveable memory with `GlobalAlloc(GMEM_MOVEABLE, size)`.
- Lock, write bytes, unlock, hand the `HANDLE` to `SetClipboardData`. After that call ownership transfers to the system; double-freeing is fatal and is documented in the module header.
- Close clipboard with `CloseClipboard`.

Deferred rendering caveat:

Many applications register a format but do not populate it until the next `GetClipboardData`. In that case `GetClipboardData` returns `NULL`, and `OleGetClipboard` must be used. The crucial constraint is that the clipboard must remain *open* during OLE retrieval, because the owner needs the same `OpenClipboard` cookie to render. Closing the clipboard too early makes OLE fail or return stale data.

```mermaid
stateDiagram-v2
    [*] --> Open : "owner() + OpenClipboard(hwnd)"
    Open --> Enumerate : "EnumClipboardFormats()"
    Enumerate --> Classify : "for each format"
    Classify --> ReadGDI : "content + movable HGLOBAL"
    Classify --> DelayedOLE : "GetClipboardData == NULL"
    Classify --> SkipObject : "object handle format"
    Classify --> SkipMarker : "editor marker format"
    ReadGDI --> StoreBytes : "GlobalLock -> memcpy -> GlobalUnlock"
    DelayedOLE --> ReadOLE : "OleGetClipboard + GetData"
    ReadOLE --> StoreBytes
    StoreBytes --> WriteBack : "SetClipboardData(id, HANDLE)"
    WriteBack --> Close : "CloseClipboard()"
    Close --> [*]
```

**Diagram sources**  
- [crates/win/src/clipboard.rs:200-260](file://crates/win/src/clipboard.rs#L200-L260)
- [crates/win/src/window.rs:76-115](file://crates/win/src/window.rs#L76-L115)

**Section sources**  
- [crates/win/src/clipboard.rs:1-200](file://crates/win/src/clipboard.rs#L1-L200)

### `ipc.rs` — Cross-Process Reload and Takeover Signaling

This module provides one-directional signaling from a fresh command-line invocation into an already-running listener. Two signals exist: `Reload` (the user updated a setting elsewhere, like `--set-hotkey`) and `Takeover` (a newer listener should replace an older one).

Design decisions documented in the file header:

- An *event* would be globally scoped within the logon session, so any switch process would answer — useless.
- A *message-only window* with class `QEX.Switch.listener` is addressable by name, and `lParam` carries the sender PID so the log knows who asked.
- Using `RegisterWindowMessageW` instead of manual `WM_APP + n` values guarantees all processes agree on the same numeric identifier from the registered string, and prevents unrelated windows from accidentally replying.

Public API:

- `spawn(handler)` — stores `Arc<Handler>` in `HANDLER`, starts `run` as thread `"switch-ipc"`, stores the `JoinHandle` in `WORKER` and the thread ID in `THREAD_ID`. If spawn fails, cleanup removes the static references.
- `Signal::message_id(self)` — encodes `"QEX.Switch.reload"` or `"QEX.Switch.takeover"` as UTF-16 and calls `RegisterWindowMessageW`. Safe because the ASCII-literal strings are valid UTF-16 and terminate with zero.
- `Signal::post(signal)` — looks up the message-only window through `FindWindowExW(None, None, CLASS, None)`, reads the found window's owner pid with `GetWindowThreadProcessId`, and posts `PostMessageW(message_id, WPARAM(0), LPARAM(sender_pid))`. On success it returns the listener's pid — the very number the CLI and the journal print. Returns `Err(String)` if the window is not found (no listener running, or running under a different user account) or on OS failure.
- `shutdown()` — sends `WM_QUIT` to the recorded thread ID, joins the worker, and clears `HANDLER`.

Message pump and dispatch:

- `run()` registers the class (tolerating `ERROR_CLASS_ALREADY_EXISTS`), creates an `HWND_MESSAGE` window, then loops on `GetMessageW` until it receives `WM_QUIT`.
- `WM_DESTROY` in `wnd_proc` posts `WM_QUIT` to itself so the owning thread can exit its pump cleanly.
- Unknown messages are forwarded to `DefWindowProcW` to preserve the quit behavior inherited from the default proc.
- Known reload/takeover messages invoke the handler with `(signal, lparam as u32)`; the handler receives `u32::max(0)` of the sender pid, protecting against malformed `lParam` from arbitrary third-party programs registering the same message name.

Shutdown ordering issue:

Because `post` resolves the window name dynamically, an exiting process would appear to still hold the class until `WM_DESTROY` fires and the window disappears. Keeping `WORKER` alive (and therefore the `WndClass` resident) ensures the old listener stays discoverable just long enough for final cleanup. This is why `shutdown()` joins rather than forgets.

Common pitfall — `PostThreadMessageW` with no target thread:

The analogous mechanism in `hook.rs` reads `HOOK_THREAD`, compares to zero, and skips the call if nothing is listening. `ipc::shutdown()` performs the same check with `THREAD_ID.take()` and drops the option if absent. Both guard against calling `PostThreadMessageW` against an unowned or exited thread, which would fail. `PostMessageW` in `post` targets a window found by name, so missing listeners fail visibly rather than silently doing nothing — important because the caller reports “listener not found” to the user.

```mermaid
sequenceDiagram
    participant A as "New switch.exe<br/>--signal reload"
    participant B as "ipc::post"
    participant C as "Running listener<br/>ipc::run"
    participant D as "ipc::shutdown"
    participant E as "Another process<br/>--signal takeover"

    A->>B: Signal::post(Reload)
    B->>B: FindWindowExW("QEX.Switch.listener")
    B->>B: GetWindowThreadProcessId → listener pid
    B->>C: PostMessageW(id, 0, pid_of_A)
    B-->>A: Ok(listener_pid)
    C->>D: handler(Signal::Reload, pid_of_A)
    D->>D: RESTART.store(true), stop_listen()
    A-->>E: exit, parent restarts child
    E->>B: Signal::post(Takeover)
    note over B,E: Same name, different instance
```

**Diagram sources**  
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)
- [crates/win/src/hook.rs:56-72](file://crates/win/src/hook.rs#L56-L72)

**Section sources**  
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)
- [crates/app/src/main.rs:642-830](file://crates/app/src/main.rs#L642-L830)

### `instance.rs` — Named-Mutex Single-Instance Enforcement

The header explains the conflict precisely: `WH_KEYBOARD_LL` hooks are per-process, and Windows invokes them in reverse installation order. A second switch that consumes keystrokes hides them from the first, making the first appear broken while it is genuinely receiving events. Rather than try to arbitrate, the program refuses to start a second listener.

Implementation:

- `LISTENER = "Local\\QEX.Switch.listener"` is exported. The `Local\` prefix scopes it to the current logon session, allowing a different interactive user on the same machine to run their own instance.
- `struct Guard(HANDLE)` closes the handle in `Drop`. Without explicit `CloseHandle`, the kernel mutex would survive until process termination, breaking tests that assert re-acquisition after drop.
- `acquire(name)` allocates UTF-16, passes `true` as `bInitialOwner` so `CreateMutexW` grants ownership immediately, and checks `GetLastError() == ERROR_ALREADY_EXISTS`. On collision it closes the temporary handle and returns an error string explaining that the second instance would steal keys from the first.
- Tests cover refusal on duplicate names, independence of distinct names, and restoration of availability after drop.

Collision behavior visible to users:

- First instance prints “слушатель единственный (мьютекс занят)” in logs.
- Second instance returns an error and `main` prints “второй экземпляр не запускаем: {reason}” and exits without touching the keyboard.

Common pitfall: holding `Guard` in a `let _` variable is deliberate — it is *not* unused. Removing it would release the mutex before `run()` returns, opening the race window the comment warns about.

**Section sources**  
- [crates/win/src/instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)
- [crates/app/src/main.rs:360-380](file://crates/app/src/main.rs#L360-L380)

### `console.rs` — Stdio Wiring for a `windows_subsystem = "windows"` Binary

The attribute in `crates/app/src/main.rs` produces a GUI subsystem binary. Such a process inherits no console, so `println!` would panic on its first write — except when launched from `switch.bat`, where the parent’s console matters, and except when output is piped into `cargo test` or PowerShell, where replacing handles would break test output capture.

`prepare_stdio` resolves all three cases:

1. If `GetConsoleWindow()` already returns a non-null window, the process is truly console-backed (typical for `cargo run` inside a terminal) and no changes are made.
2. Otherwise attempt `AttachConsole(ATTACH_PARENT_PROCESS)`. Success means `cmd`/PowerShell launched us, and `CONIN$`/`CONOUT$` are available.
3. For each of `STD_INPUT_HANDLE`, `STD_OUTPUT_HANDLE`, `STD_ERROR_HANDLE`, first check `redirected(which)` — which inspects `GetStdHandle` plus `GetFileType` for `FILE_TYPE_DISK`, `FILE_TYPE_PIPE`, or `FILE_TYPE_REMOTE`. Redirected handles are preserved verbatim so test harnesses continue working.
4. For non-redirected handles, prefer the console device created by `AttachConsole`, falling back to `NUL` if attachment failed. Both are opened through `CreateFileW` using the special `\.\` namespace with names `CONIN$`, `CONOUT$`, and `NUL`.
5. Set the replaced handles through `SetStdHandle` and count replacements for diagnostics. Finally call `SetLastError(WIN32_ERROR(0))` to clear any leftover error codes, since downstream code such as `instance::acquire` reads `GetLastError()` without clearing it first.

`probe()` mirrors the prepared state as a diagnostic string consumed by `--stdio-probe`, which `main` invokes before argument parsing in a very narrow testing branch.

Why `CONIN$` is read-only while `CONOUT$` is read-write:

The constant `SHARE_READ_WRITE` combines `FILE_SHARE_READ | FILE_SHARE_WRITE`, which is necessary because multiple commands share a console concurrently. Opening `CONOUT$` exclusively would deadlock other consumers.

Common pitfall — mutating inherited pipes:

The comment explicitly states that preserving disk/pipe handles is intentional. Breaking that invariant collapses `cargo test` output and PowerShell `-Redirect` pipelines. The implementation guards it correctly.

**Section sources**  
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)
- [crates/win/src/console_window.rs:1-469](file://crates/win/src/console_window.rs#L1-L469)
- [crates/app/src/main.rs:65-100](file://crates/app/src/main.rs#L65-L100)

### `console_window.rs` — The Terminal Window That Shows Our Console

`console.rs` makes the streams work; this module makes the *window* visible. The two are easy to conflate and must not be: under ConPTY `GetConsoleWindow()` returns the invisible `PseudoConsoleWindow` service window belonging to `cmd.exe`, while what the user sees is a top-level window of the terminal host (`windowsterminal.exe`, class `CASCADIA_HOSTING_WINDOW_CLASS`, or `conhost.exe` with `ConsoleWindowClass` on the legacy path). Our process is not the owner of that window, cannot enumerate it by pid, and cannot rely on being granted the foreground.

The window is therefore tagged from the inside. `title_for(token)` builds `QEX Switch · запись хоткея · #QEXSW<token>#`, and the closing `#` is load-bearing: without it, a search for token `1` would match the window of token `12`. `set_title(token)` pushes that string through `SetConsoleTitleW` — and returns `false` when `hwnd()` reports no console at all, because `SetConsoleTitleW` can answer "success" to a GUI process that has no window to show.

`top_window(token)` enumerates top-level windows with `EnumWindows` and matches by *contains* (the host appends the profile name to titles), stopping at the first hit; `wait_for_marker()` repeats that enumeration `SEARCH_ATTEMPTS = 12` times every `SEARCH_STEP_MS = 25` ms because the host applies titles asynchronously. Only if the marker is absent does the module fall back to `GetAncestor(GetConsoleWindow(), GA_ROOT)` and finally to the pseudo-console handle itself.

`info(window)` collects what the log needs in one pass — `Info { hwnd, host_pid, host, class, title, visible, iconic, foreground }`, where `host` is resolved through `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `QueryFullProcessImageNameW` and lowercased. `Info::line()` renders it as a single line, `describe(token)` uses it for "what is on screen right now", and `raise(token)` returns the whole attempt protocol joined with ` → `.

`raise()` is a best-effort escalation, not a transaction: `ShowWindow(SW_RESTORE)` when `IsIconic()`, then `BringWindowToTop` + `SetForegroundWindow`, then `SwitchToThisWindow` (the shell's task-switching path, which the foreground-lock rules do not gate), and finally `FlashWindowEx(FLASHW_ALL, 3)` when the window still is not in front. After each step `on_top()` compares `GetForegroundWindow()` with the target both directly and via `GetAncestor(…, GA_ROOT)`, because the focus may sit on a child element of the terminal. Return codes are deliberately ignored: Windows refusing the foreground is normal, so treating refusal as failure would discard the only meaningful signal, which is the observed state. `raise_after_spawn(token)` wraps the same call with a longer, 30 × 100 ms wait for the marker and is documented as "call from a separate thread only" — the tray's message pump must keep answering clicks.

Four unit tests cover the pure half of the module (marker inside the title, non-collision of markers between runs, ordinary titles such as `QEX Switch` or bare `#QEXSW` not matching, `own_token()` equal to the pid); the Win32 side is exercised through the journal protocol lines instead.

**Section sources**
- [crates/win/src/console_window.rs:1-469](file://crates/win/src/console_window.rs#L1-L469)
- [crates/app/src/main.rs:950-1050](file://crates/app/src/main.rs#L950-L1050)
- [crates/app/src/tray.rs:238-357](file://crates/app/src/tray.rs#L238-L357)

### `focus.rs` — Foreground Window Tracking and Console Gate

This module answers one question: *is the focused window a terminal, and therefore should we treat a hotkey match as invisible?*

Struct:

- `Focus { pid, process, class }` is constructed by `current()`. If `GetForegroundWindow()` returns invalid, `current()` returns `None`, signalling “no meaningful foreground”; the caller treats this as ordinary GUI, which is correct because there is nothing to recode anyway.

`process_name(pid)` opens the process with `PROCESS_QUERY_LIMITED_INFORMATION`, calls `QueryFullProcessImageNameW` with `PROCESS_NAME_FORMAT(0)` (Win32 path form), closes the handle unconditionally, extracts the last path component by splitting on both `\` and `/`, and lowercases it. Returning an empty string on denied access or query failure is intentional: the gate then allows the match through rather than incorrectly blocking an application simply because Switch lacks permission to inspect it.

`class_name(hwnd)` uses a fixed 256-element `u16` buffer (matching the Win32 historical limit for class names) and decodes through `String::from_utf16_lossy`. Empty result means unreadable class.

`blocked_reason(focus)` matches the class against `CONSOLE_CLASSES` first, then the lowercase process name against `CONSOLE_PROCESSES`. The two lists together cover `CASCADIA_HOSTING_WINDOW_CLASS` and `PseudoConsoleWindow` (Windows Terminal family), legacy `ConsoleWindowClass`, plus twenty-one well-known shells and emulators (`powershell.exe`, `pwsh.exe`, `conhost.exe`, `openconsole.exe`, `wt.exe`, `terminal.exe`, `alacritty.exe`, `wezterm.exe`, `fish.exe`, `zsh.exe`, etc.).

Gate placement:

In `main`’s handler closure, the engine produces `fires`. Each fire is followed by `current().and_then(blocked_reason)`. When the result is `Some(reason)`, a `Task::Skipped(reason)` task is queued to the worker and `Control::Pass` is returned — no action runs and no keystrokes are hidden. This is critical because a terminal interprets `Ctrl+C` as *kill*; hiding it would make terminals unresponsive.

```mermaid
flowchart TD
    A["hotkey matched"] --> B["focus::current()"]
    B -->|None| D["treat as ordinary GUI"]
    B -->|Some focus| C["blocked_reason(&focus)"]
    C -->|Some class| E["Skip: return Control::Pass"]
    C -->|Some process| E
    C -->|None| D
    D --> F["Deliver fire via Task::Deliver"]
    E --> G["Log 'gate: proppusk srashtivaniya'"]
```

**Diagram sources**  
- [crates/win/src/focus.rs:1-200](file://crates/win/src/focus.rs#L1-L200)
- [crates/app/src/main.rs:510-600](file://crates/app/src/main.rs#L510-L600)

**Section sources**  
- [crates/win/src/focus.rs:1-200](file://crates/win/src/focus.rs#L1-L200)

### `window.rs` — Message-Only Clipboard Owner Window

Win32 requires an `HWND` for `OpenClipboard`, and once `EmptyClipboard` is called that window becomes the owner of the newly owned clipboard data. Passing `NULL` binds data to the current *task*, removing the owner; subsequent readers from the same process observe an empty format list despite full content being present. Tests dated 2026-12-05 confirmed this exact failure mode.

The window:

- Registered class `QEX.Switch.ClipboardOwner` with title `QEX Switch clipboard owner`, both visible only to window inspectors.
- `wnd_proc` forwards everything to `DefWindowProcW`; no custom messages are handled.
- Created with `CreateWindowExW` and parent `HWND_MESSAGE`, making it a message-only window invisible in Alt+Tab and window inspectors.
- `class_registered()` memoizes registration status in a process-wide `OnceLock<bool>` so that a second thread registering the same class does not fail.
- `owner()` uses `thread_local!` storage containing `Option<Option<HWND>>`: `None` means “not tried yet”, `Some(None)` means “tried and failed, do not retry”, `Some(Some(hwnd))` means successful. This avoids repeated failed attempts on every clipboard operation.

Thread affinity:

The documentation notes that `OpenClipboard` requires the window belong to the calling thread. Creating the window in one thread and passing the handle to another produced `ERROR_INVALID_WINDOW_HANDLE (0x80070578)` on the machine used for testing. Hence `OWNER` is thread-local.

Lifecycle:

The window lives for the remainder of its owning thread. Combined with the process lifetime of the registered class, this means all clipboard data inserted by this thread is guaranteed to be reclaimed when the thread ends — exactly the behavior documented in the module header.

Common pitfall: creating a global `HWND` and sharing it across threads. The correct pattern is what this module implements: one message-only owner per thread, shared registration.

**Section sources**  
- [crates/win/src/window.rs:1-115](file://crates/win/src/window.rs#L1-L115)
- [crates/win/src/clipboard.rs:380-410](file://crates/win/src/clipboard.rs#L380-L410)

### `vk.rs` — Virtual-Key Constant Mapping

`vk` is the translation layer between `switch_core::hotkey::PhysicalKey` and Win32’s `VK_*` space, including the extended-key flag distinction that separates right modifiers and numpad navigation.

Exports:

- VK aliases: `VK_LSHIFT`, `VK_RSHIFT`, `VK_LCONTROL`, `VK_RCONTROL`, `VK_LMENU`, `VK_RMENU`, `VK_LWIN`, `VK_RWIN`, `VK_APPS`, `VK_RETURN`.
- `EXTENDED_VKS`: right modifiers plus Home, End, PageUp, PageDown, Delete, Insert, Numpad Divide. `is_extended(vk)` checks membership.
- `decode(vk, extended)`: reconstructs `PhysicalKey`. Special cases include `VK_APPS` → `Named(Menu)`, numpad Enter detected purely by `extended` (because `VK_RETURN` with extended flag comes from the numpad enter key, not the regular Enter), alphabetic character ranges `0x41..=0x5A`, digit ranges `0x30..=0x39`, function ranges `0x70..=0x87` (offset by `0x6F`), numpad ranges `0x60..=0x69`, and a fallback to `named_from_vk` for named keys.
- `encode(key)`: inverse mapping. Left/right ambiguity is resolved by taking the left variant when `Side::Any` is requested for Ctrl/Shift/Alt/Win. Chars are upper-cased and rejected unless ASCII alpha. Digits are mapped to `0x30 + d`, functions to `0x6F + f` only when inside `1..=24`, numpad to `0x60 + n` only when `< 10`, and named through `vk_from_named`. Extended flag is computed from `is_extended(vk)` plus the explicit exception for `NamedKey::NumpadEnter`.
- `vk_from_named(n)`: maps every supported `NamedKey` variant to its `VK_*`. Notably `NamedKey::Enter` and `NamedKey::NumpadEnter` both map to `VK_RETURN`; differentiation happens only through the caller checking `extended`.

Return semantics:

Both directions return `Option`. Missing mappings cause the event to be dropped rather than substituted with garbage. For decoding, that means unmapped OEM keys are silently passed through; for encoding, `send_keys` converts it into `BackendError::UnknownKey`. This asymmetry is deliberate: input failures should rarely break the UI, whereas synthesizing a key we do not understand is always a configuration bug.

```mermaid
flowchart TD
    A["PhysicalKey{id, side}"] --> B{"id == Char?"}
    B -->|Yes| C["to_ascii_uppercase()<br/>reject if not alpha"]
    B -->|No| D{"id == Digit/Function/Numpad/Named?"}
    D -->|Range OK| E["0x30+d / 0x6F+f / 0x60+n"]
    D -->|Named| F["vk_from_named(n)"]
    D -->|Mod| G{"side == Right?"}
    G -->|Yes| H["R* variant"]
    G -->|Left/Any| I["L* variant"]
    C --> J["vk + is_extended?"]
    E --> J
    F --> J
    I --> J
    H --> J
    J --> K{"is_extended or NumpadEnter"}
    K --> L["Option((vk, bool))"]
```

**Diagram sources**  
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

**Section sources**  
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

## Dependency Analysis

```mermaid
graph LR
    core_input["core::input<br/>InputBackend, Control, KeyEvent"] --> win_lib["win/lib.rs"]
    core_hotkey["core::hotkey<br/>PhysicalKey, Side, KeyId, NamedKey"] --> vk_mod
    core_clipboard["core::clipboard<br/>Clipboard, Backup"] --> clipboard_mod
    win_lib --> hook_mod
    win_lib --> inject_mod
    hook_mod --> vk_mod
    inject_mod --> vk_mod
    clipboard_mod --> window_mod
    app_main["app/main.rs"] --> win_lib
    app_main --> ipc_mod
    app_main --> instance_mod
    app_main --> console_mod
    app_main --> console_window_mod["win/console_window.rs<br/>set_title(), top_window(), raise()"]
    app_main --> focus_mod
```

**Diagram sources**  
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/win/src/hook.rs:1-18](file://crates/win/src/hook.rs#L1-L18)
- [crates/win/src/inject.rs:1-18](file://crates/win/src/inject.rs#L1-L18)
- [crates/win/src/clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)
- [crates/app/src/main.rs:360-642](file://crates/app/src/main.rs#L360-L642)

Coupling summary:

- `hook.rs` depends on `vk`, `core::input`, and the Windows `Win32` namespaces for hooking, threading, and message-handling APIs. It exposes `KeyboardHook` and `quit`.
- `inject.rs` depends only on `vk` and `core::input`; it is intentionally standalone so it could conceptually drive anything from the dedicated worker thread.
- `clipboard.rs` depends on `core::clipboard` plus many Win32 subsystems (`Foundation`, `System::Com`, `System::DataExchange`, `System::Memory`, `System::Ole`) and `window::owner`.
- `ipc.rs` depends on Win32 window, thread, library loader, and messaging APIs. It is independent of the hook; `main` wires them together.
- `instance.rs` depends only on `Foundation`, `Threading`, and `core::PCWSTR`.
- `console.rs` depends on `Foundation`, `Storage::FileSystem`, and `System::Console`.
- `console_window.rs` depends on `System::Console` (`GetConsoleWindow`, `SetConsoleTitleW`), `Threading` (`OpenProcess`, `QueryFullProcessImageNameW`) and `UI::WindowsAndMessaging` (`EnumWindows`, `ShowWindow`, `SetForegroundWindow`, `SwitchToThisWindow`, `FlashWindowEx`). It is not reached from `WindowsBackend`; its callers are the recorder (`--set-hotkey`) and the tray thread in `crates/app`, and it keeps its own `process_name()` copy rather than reusing `focus::current()`, which always looks at the foreground window instead of a specific one.
- `focus.rs` depends on `Foundation`, `Threading`, and `UI::WindowsAndMessaging`.
- `window.rs` depends on `Foundation`, `LibraryLoader`, and `UI::WindowsAndMessaging`.
- `vk.rs` depends only on `core::hotkey`.

There are no circular dependencies among `win` modules themselves. `hook` and `ipc` both use the same `PostThreadMessageW`-then-`GetMessageW` pattern independently.

## Performance Considerations

The hot path is deliberately tiny:

- `hook_proc` does only struct pointer casting and four bit-flag reads before constructing a `KeyEvent`. No allocation occurs inside the hook callback; the `Vec` for `KeyEvent` fields is stack-like and moved immediately into the cloned `Arc` reference.
- `dispatch` performs exactly one `Mutex::lock` and one clone, dropping the guard before entering `Arc`/`Mutex`-wrapped application code. Rule evaluation and journal writes therefore never hold the static hook lock.
- `vk::decode` is pure branching on ranges and constants; no heap access.
- `send_keys` allocates once on the input `Vec` sized to the key count, so synthetic keypresses incur one bounded allocation per trigger — acceptable for a hotkey path invoked far less frequently than raw keystrokes.
- `clipboard` formatting avoids iterating deeply until classification confirms there is something worth restoring. Reading byte payloads only happens for safe content formats; the most dangerous categories are short-circuited.
- `handle` queries in `focus::process_name` are cheap but avoid closing the handle lazily; it is closed inside `query`'s scope.

Optimization opportunities visible in the code:

- `is_extended` performs a linear scan of `EXTENDED_VKS` on every synthetic key write. Replacing it with a lookup table keyed by `VK_*` would eliminate per-key iteration, though the vector remains human-editable and the cost is negligible relative to `SendInput`.
- `held_keys` calls `GetAsyncKeyState` once per requested key per poll; for long timeouts this dominates the wait loop. Poll frequency is already capped at ten milliseconds, so further tuning trades responsiveness against CPU.
- `CLASS` and `WINDOW_TITLE` are allocated into UTF-16 vectors on every `owner()` and `ipc::spawn` call. Memoization would reduce allocations, but these are cold paths.
- `OleGetClipboard` acquisition happens per-format during delayed rendering scans; caching the returned `IDatatableObject` would help for buffers with many deferred formats.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

| Symptom | Likely Cause | Where to Look |
|---|---|---|
| Keys appear twice or disappear after a hotkey fires | Injected keystroke matched the same rule again | Verify `ignore_injected` flow in `main`; confirm the config value applied to the engine construction |
| Hotkey works from CLI but not when starting via double-click | `prepare_stdio` did not attach to a console, or `NUL` fallback replaced expected handles | Enable `--stdio-probe` and compare printed handle types |
| `create-mutex-w: ERROR_ALREADY_EXISTS` style error on second run | Correct: second instance refused | Check `instance::acquire` error string in logs |
| Config changes not applied | Listener window not found or not responding | Inspect `ipc::post` error mentioning class not found vs `PostMessageW`; confirm `FindWindowExW` can find `QEX.Switch.listener` |
| Clipboard restore loses HTML or images | Format classified as object-handle or named-marker | Check `is_object_handle`, `is_content_format`, and `CONTENT_NAMES` lists |
| Process crashes with `STATUS_HEAP_CORREPTION` during clip snapshot | Attempted `GlobalLock` on a bitmap/metafile handle | Ensure only `SAFE_CONTENT_FORMAT` variants reach `GlobalLock` |
| Synthetic `Ctrl+C` triggers context menu instead of copy | Holding modifier still reported by `GetAsyncKeyState` | Confirm `wait_for_release` finished before copy; check `force_release` return for remaining keys |
| `send_keys` reports fewer inputs accepted than sent | Partial `SendInput` success | Examine `BackendError::Inject` details |
| Hook never responds | `SetWindowsHookExW` failed or module handle invalid | Log `BackendError::Listen`; verify `GetModuleHandleW(None)` succeeds in GUI subsystem |
| `listen()` hangs forever | Message pump waiting with no `WM_QUIT` source | Confirm `quit()` is called via `stop_listen()` when leaving `record` or spy modes, or that `Control::Stop` flows from engine |
| The recorder console opens but stays behind other windows, or only flashes | The terminal host withheld the foreground, or `GetConsoleWindow()` points at the invisible `PseudoConsoleWindow` | Read the `record: токен окна ... окно:` journal line from `console_window::describe()` — it names the host process, window class, `visible`/`iconic`/`foreground`; a missing `#QEXSW<token>#` marker means the title never reached the host |

Specific failure-handling patterns to respect:

- Do not hold `GlobalLock` across a yield or sleep. Any `clipboard` method that reads GDI-owned data must lock, copy into local storage, and unlock before doing anything else. The documented rule in the module header reflects exactly this requirement.
- Always pair `OpenClipboard` with `CloseClipboard`. Forgetting it blocks every subsequent clipboard access, including `OleGetClipboard` renders owned by the same process.
- Preserve shutdown ordering: `ipc::shutdown()` destroys the window and joins the worker; `tray::quit()` releases tray resources; `restart_self` in `main` calls these *before* spawning the child. Doing it in reverse lets the child bind the disappearing window’s class and send its message to a dead process.
- `PostThreadMessageW` requires a valid `THREAD_ID` belonging to a live message pump. `hook::quit` skips it when `HOOK_THREAD` is zero; `ipc::shutdown` skips it when `THREAD_ID` is `None`. Neither panics.
- `PostMessageW` in `ipc::post` returns `Err` when the window class is not found. Treat this as “the listener is not the target” and tell the user to start the listener or log in under the same account.

**Section sources**  
- [crates/win/src/clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)
- [crates/win/src/ipc.rs:190-251](file://crates/win/src/ipc.rs#L190-L251)
- [crates/win/src/hook.rs:40-90](file://crates/win/src/hook.rs#L40-L90)
- [crates/app/src/main.rs:680-760](file://crates/app/src/main.rs#L680-L760)

## Conclusion

The `switch-win` crate divides Windows platform concerns into ten focused modules, each exposing a minimal public surface and failing loudly or defensively according to the surrounding context. The hook thread owns the message pump and is terminated either internally by `Control::Stop` or externally by `quit()` through `PostThreadMessageW`. `inject.rs` translates `PhysicalKey` to `SendInput` payloads with proper extended-key flags and distinguishes synthetic input via the `injected` flag. `clipboard.rs` performs a careful full-format snapshot, avoiding unsafe GDI handle access on objects and honoring deferred rendering through `OleGetClipboard` while the clipboard remains open. `ipc.rs` solves configuration updates without file watching by establishing a per-session message-only window and posting registered-window messages. `instance.rs` enforces a single listener through `Local\QEX.Switch.listener`. `console.rs` makes `println!` safe under `windows_subsystem = "windows"` by attaching to the parent console or falling back to `NUL`, while leaving redirected handles alone. `console_window.rs` makes that console visible: it stamps a `#QEXSW<token>#` marker into the console title, finds the top-level window of the terminal host that actually owns the pixels, and escalates through `ShowWindow`/`BringWindowToTop`/`SetForegroundWindow`/`SwitchToThisWindow`/`FlashWindowEx`, treating every return code as advisory because the foreground lock makes legitimate refusals normal. `focus.rs` gates recode on terminal detection using class and process lists, and `vk.rs` provides round-trip mapping between `PhysicalKey` and `VK_*` including the extended-key distinction. The principal dangers — holding `GlobalLock` across yields, neglecting `CloseClipboard`, destroying windows before joining receivers, and calling `PostThreadMessageW` against an absent target thread — are all handled by explicit guards and documented in the respective modules.

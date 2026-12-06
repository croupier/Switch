# Single-Instance Guard & Cross-Process IPC Signaling

<cite>
**Referenced Files in This Document**
- [instance.rs](file://crates/win/src/instance.rs)
- [ipc.rs](file://crates/win/src/ipc.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [Cargo.toml](file://crates/win/Cargo.toml)
- [main.rs](file://crates/app/src/main.rs)
</cite>

## Table of Contents
1. [Introduction](#introduction)
2. [Project Structure](#project-structure)
3. [Core Components](#core-components)
4. [Architecture Overview](#architecture-overview)
5. [Detailed Component Analysis](#detailed-component-analysis)
   1. [Single-Instance Guard (instance.rs)](#single-instance-guard-instancerust)
   2. [Cross-Process IPC Signaling (ipc.rs)](#cross-process-ipc-signaling-ipcrust)
6. [Dependency Analysis](#dependency-analysis)
7. [Performance Considerations](#performance-considerations)
8. [Troubleshooting Guide](#troubleshooting-guide)
9. [Conclusion](#conclusion)

## Introduction

This document describes two cooperating Windows-specific modules that solve a single operational problem:

- `crates/win/src/instance.rs` ensures there is exactly **one** process holding the low-level keyboard hook — the "listener". It does so by claiming a named mutex as soon as the listener starts. If another copy of the program already claims it, the new copy refuses to start and returns an error instead of shadowing the first one's key presses.
- `crates/win/src/ipc.rs` lets a *second* launch talk to the running listener without ever touching its handle table. A message-only window registered under the class name `QEX.Switch.listener` receives cross-process messages that mean "reload config" or "takeover".

Together they keep the behavior the user observes stable: if you edit the config file, the running switch re-reads it; if you launch a new copy for another reason, the old copy exits cleanly and hands the hook over. Neither path requires the user to hunt for a system tray icon.

The design decisions are all deliberate trade-offs against naive alternatives, and this document explains why each alternative was rejected and what the chosen solution buys.

## Project Structure

The relevant files live in the `switch-win` crate, which implements the Windows branch of the shared `InputBackend` trait. The crate exposes the `instance` and `ipc` modules through its root `lib.rs`, and the application crate (`crates/app`) calls into them from its CLI entry point.

```mermaid
graph TB
    subgraph "Application Crate"
        AppMain["crates/app/src/main.rs<br/>parse_args, send_signal, run"]
    end

    subgraph "Win Crate (switch-win)"
        WinLib["crates/win/src/lib.rs<br/>re-export modules"]
        Instance["crates/win/src/instance.rs<br/>Guard + acquire(name)"]
        Ipc["crates/win/src/ipc.rs<br/>Signal enum, spawn/shutdown/post"]
        Hook["crates/win/src/hook.rs<br/>KeyboardHook (uses instance.Guard)"]
    end

    subgraph "OS Kernel"
        Mutex["Windows Named Mutex<br/>Local\\QEX.Switch.listener"]
        MsgClass["Window Class QEX.Switch.listener"]
        MsgQueue["Message Queue per Thread"]
    end

    AppMain --> WinLib
    AppMain --> Ipc
    Hook --> Instance
    WinLib --> Instance
    WinLib --> Ipc
    Instance --> Mutex
    Ipc --> MsgClass
    Ipc --> MsgQueue
    Hook --> Hook
```

**Diagram sources**
- [lib.rs:1-10](file://crates/win/src/lib.rs#L1-L10)
- [instance.rs:1-30](file://crates/win/src/instance.rs#L1-L30)
- [ipc.rs:1-35](file://crates/win/src/ipc.rs#L1-L35)
- [main.rs:278-318](file://crates/app/src/main.rs#L278-L318)

The `switch-win` crate declares three dependencies: `switch-core`, `thiserror`, and the `windows` bindings that expose `CreateMutexW`, `RegisterWindowMessageW`, `CreateWindowExW`, `FindWindowExW`, `PostThreadMessageW`, and related messaging APIs. `instance.rs` uses the threading foundation subset; `ipc.rs` uses the Windows-and-messaging subset plus `GetModuleHandleW` from the library loader.

**Section sources**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Core Components

Two public surfaces are consumed beyond the crate:

| Name | Defined In | Purpose | Consumed By |
| --- | --- | --- | --- |
| `LISTENER` constant | `instance.rs` | Process-wide mutex name `Local\QEX.Switch.listener` | `instance.rs` itself; conceptually used wherever the listener name must be echoed back |
| `Guard(HANDLE)` | `instance.rs` | RAII guard whose `Drop` calls `CloseHandle`, freeing the mutex immediately | `instance::acquire` return value; `hook` module holds one while listening |
| `acquire(name)` | `instance.rs` | Claims a named mutex; returns `Err(String)` when it fails | `hook` module at startup |
| `Signal { Reload, Takeover }` | `ipc.rs` | Message type with a `name()` string and an id computed via `RegisterWindowMessageW` | `main.rs` `send_signal`; `ipc.rs` message dispatch |
| `spawn(on_signal)` | `ipc.rs` | Creates the handler closure, registers the message ids, starts the message-loop thread | `main.rs` `run` |
| `shutdown()` | `ipc.rs` | Posts `WM_QUIT` to the worker thread id, joins the thread, clears the handler | `main.rs` before restart |
| `post(signal)` | `ipc.rs` | Finds the listener window by class, posts the signal with the sender pid in `lParam` and returns the recipient pid | `main.rs` `send_signal`, `notify_reload` |

**Section sources**
- [instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)
- [ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)

## Architecture Overview

The overall lifecycle spans two processes, which is the heart of the architecture.

```mermaid
sequenceDiagram
    participant User as "User / Script"
    participant Old as "Old Listener Process"
    participant New as "New Listener Process"
    participant OS as "Windows Kernel"
    
    User->>Old: switch.exe --config edited
    Note over Old: Guard(acquire(LISTENER)) holds mutex
    Note over Old: ipc::spawn(run) has message window registered
    
    User->>New: switch.exe --signal reload
    New->>New: Signal::Reload.name() -> "QEX.Switch.reload"
    New->>New: RegisterWindowMessageW("QEX.Switch.reload")
    New->>OS: FindWindowExW(class "QEX.Switch.listener")
    OS-->>New: HWND (window in Old's process)
    New->>OS: PostMessageW(hwnd, reload_id, wParam=0, lParam=new_pid)
    Note over New: Exits immediately after posting
    OS->>Old: Deliver message to Old's message queue
    
    Old->>Old: wnd_proc sees reload id, calls HANDLER(Reload, new_pid)
    Old->>Old: RESTART = true; stop_listen(); exit(run drops Guard)
    OS->>OS: CloseHandle(mutex) — name freed
    
    User->>Old: Child process started with same args
    Old->>OS: CreateMutexW(None, true, PCWSTR("Local\\..."))
    OS-->>Old: Handle (no ERROR_ALREADY_EXISTS)
    Note over Old: New listener now owns the name
```

**Diagram sources**
- [ipc.rs:201-251](file://crates/win/src/ipc.rs#L201-L251)
- [instance.rs:31-84](file://crates/win/src/instance.rs#L31-L84)
- [main.rs:278-318](file://crates/app/src/main.rs#L278-L318)

The critical invariant is ordering: the `Guard` is dropped *after* `shutdown()` runs, and `shutdown()` blocks until the message loop thread exits. Only then can a freshly launched second process claim the name without colliding with the dying window still findable by `FindWindowExW`.

## Detailed Component Analysis

### Single-Instance Guard (instance.rs)

#### Design Problem

The low-level keyboard hook is installed per process. Multiple hooks on the same keyboard event fire in reverse order of installation, so a later process intercepts the key and consumes it — the earlier process stops seeing it. To a user that looks like "the program stopped working", even though it really did listen. The correct fix is to never start the second listener at all.

#### Module-Level Contract

The module comment states the contract explicitly: every process installs its own hook, the latest wins, and therefore the second listener is simply refused at startup rather than competing.

```mermaid
flowchart TD
    Start(["acquire(name)"]) --> Encode["Encode name to UTF-16<br/>+ trailing null"]
    Encode --> Create["CreateMutexW(None, true, PCWSTR)"]
    Create --> CErr{"Create failed?"}
    CErr -->|Yes| MapErr["Err(CreateMutexW: code)"]
    CErr -->|No| CheckExists{"GetLastError ==<br/>ERROR_ALREADY_EXISTS?"}
    CheckExists -->|Yes| Close["CloseHandle(handle)<br/>Err(already running string)"]
    CheckExists -->|No| Ok(["Ok(Guard(handle))"])
    MapErr --> End(["Return"])
    Close --> End
    Ok --> End
```

**Diagram sources**
- [instance.rs:31-84](file://crates/win/src/instance.rs#L31-L84)

#### `LISTENER` Constant

`pub const LISTENER: &str = "Local\\QEX.Switch.listener"` documents the prefix meaning directly in its doc comment: `Local\` scope means visible only in the current interactive session. Consequently a second user on the same machine may run their own instance independently. This is why the tests use names starting with `Local\` too — they exercise the real Windows naming semantics, not some in-memory simulation.

Note that the Rust literal needs double backslashes; the stored string contains a single `\`.

#### `Guard(HANDLE)` and Its Drop

`Guard` wraps a raw `HANDLE`. Its `Drop` implementation calls `CloseHandle` inside an `unsafe` block, guarded by a `debug_assert!` asserting the close succeeded and that the mutex belonged to this process. The doc comment explains the semantic necessity: if `CloseHandle` were not called here, the name would be released only when the process terminated, which breaks any test that asserts "released — acquired again" within a single process lifetime. Tests run inside the same process, so explicit deallocation is mandatory for correctness.

#### `acquire(name)` Semantics

`acquire` performs the full handshake:

1. Encode the caller-provided `&str` to a `Vec<u16>` via `encode_utf16()` and append a zero terminator.
2. Call `CreateMutexW(None, true, PCWSTR(wide.as_ptr()))`. The security attributes pointer is `None` (default ACL), and `true` means *immediately own* the mutex — we do not want to queue behind a held mutex, because ownership is the entire point.
3. Map the `Result`'s failure into an error string prefixed with `CreateMutexW:`.
4. If `GetLastError()` equals `ERROR_ALREADY_EXISTS`, call `CloseHandle(handle)` to release the handle we just obtained, and return an error string describing that the listener is already running.
5. Otherwise wrap the handle in `Ok(Guard(handle))`.

The doc comment on `acquire` documents the important failure semantics: **both** "already held" and genuine Win32 errors are surfaced identically as `Err(String)`, because the caller has no behavioral reason to distinguish them — either way it must print the cause and refuse to listen to the keyboard. The `String` form is the right level of abstraction for a CLI-facing API: it carries the human-readable diagnostic upward without leaking Windows types.

#### Bundled Unit Tests

Three tests live in a `#[cfg(test)] mod tests`:

| Test | What It Verifies | Assertion Detail |
| --- | --- | --- |
| `second_acquire_with_same_name_is_refused` | Same-name refusal | Acquires once successfully, acquires twice expecting `Err`, and asserts the error string contains `уже запущен` ("already running") |
| `other_names_do_not_conflict` | Distinct-name non-conflict | Two different `Local\QEX.Switch.test.*` names both acquire without error |
| `dropping_the_guard_frees_the_name` | Drop-induced release | Acquires, drops, then re-acquires the same name — the second `acquire` must succeed |

The third test is precisely what makes the explicit `CloseHandle` in `Drop` indispensable: without it, the re-acquire would fail because the named object lingers until process teardown.

**Section sources**
- [instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)

### Cross-Process IPC Signaling (ipc.rs)

#### Design Rationale

The module top comment lays out three competing designs and rejects two of them:

- **File watching via `ReadDirectoryChangesW`**: would catch editor writes, but editors write the file multiple times and need debouncing; more importantly, a manual save from an editor cannot be distinguished from an intentional save done through our UI. Both would produce indistinguishable signals.
- **Named events** (`SetEvent` / `WaitForSingleObject`): globally scoped per session, so *any* listener hears it — not the one you meant to address. Events also cannot carry data in a simple cross-process manner.
- **Message-only window**: targeted exactly, because the class `QEX.Switch.listener` exists in only one process (the one that won the mutex). The `lParam` carries the sender pid, which makes the log tell you who requested the reload.

Messages are identified via `RegisterWindowMessageW` rather than a hand-picked `WM_APP+n`, because the system returns one canonical id per registered string across all processes — the sender needs no knowledge of the receiver, and foreign windows silently ignore a message whose id they never registered.

#### `Signal` Enum

`pub enum Signal { Reload, Takeover }` derives `Clone`, `Copy`, `PartialEq`, `Eq` because it is passed across closures and stored in the static `IDS` tuple.

- `Reload` — configuration was rewritten by the same utility; the listener must re-read and rebuild its rule set.
- `Takeover` — a newer copy is launching and the old one must exit normally so it releases the listener name.

`name(self)` returns `'static str` (`"QEX.Switch.reload"` / `"QEX.Switch.takeover"`), documented as carrying a `QEX.` prefix to avoid collisions with unrelated registered messages. `message_id(self)` encodes that name to UTF-16 with a null terminator and calls `RegisterWindowMessageW`; the result is cached internally since the function is idempotent with a given string, so repeated calls (from both sender and receiver) return the same id.

#### Static State

Four statics coordinate the single message-loop thread:

| Static | Type | Meaning |
| --- | --- | --- |
| `HANDLER` | `Mutex<Option<Handler>>` where `type Handler = Arc<dyn Fn(Signal, u32) + Send + Sync + 'static>` | The user-supplied callback, storing the sender pid as the second argument |
| `IDS` | `Mutex<Option<(u32, u32)>>` | `(reload_message_id, takeover_message_id)` — resolved once, consulted on every message so `RegisterWindowMessageW` is not called per-message |
| `WORKER` | `Mutex<Option<JoinHandle<()>>>` | Join handle of the message-loop thread; kept purely so `shutdown` can wait for the window to be destroyed |
| `THREAD_ID` | `Mutex<Option<u32>>` | Id of the message-loop thread itself, needed because `PostThreadMessageW` requires a thread id and `PostQuitMessage` only works from self |

The comments explain why the thread id is necessary: `PostQuitMessage` works only "from inside itself", but `shutdown` is asked to exit the loop from another thread.

#### `spawn(on_signal)`

`spawn` accepts a closure and:

1. Wraps it in `Arc::new` and stores it under `HANDLER` (panicking on lock poison, consistent with the rest of the crate's style).
2. Starts a thread via `thread::Builder::new().name("switch-ipc".into()).spawn(run)`.
3. Locks `WORKER` and on success stores the join handle.
4. On spawn failure, resets `WORKER` to `None` and clears `HANDLER` to `None` — it does **not** panic. The comment notes the consequence: the person will only get manual config reload, because the caller has already logged the reason elsewhere and nothing richer is available here.

The comment also warns that `spawn` should be called once per process: only one window with that class should exist, otherwise the sender would route to whichever window happens to come up first.

#### `shutdown()`

`shutdown` is the cleanest part of the module and has carefully ordered semantics:

1. Takes `THREAD_ID` out of the mutex. If present, calls `PostThreadMessageW(id, WM_QUIT, 0, 0)` to pump the quit message into the worker's own queue. The `unsafe` block is annotated as safe because `PostThreadMessageW` merely queues a message to our thread's queue.
2. Takes the `WORKER` join handle and calls `.join()`, blocking. The comment is emphatic: waiting rather than forgetting, because the window is destroyed *inside that thread* after the message loop drains. If this join were omitted, the next process could call `FindWindowExW` and discover the dead instance's window, routing the signal to a zombie.
3. Clears `HANDLER` to `None`.

The ordering (post `WM_QUIT`, then join, then clear) guarantees the window actually destroys itself before anything else finds it.

#### `run()` — The Message Loop

`run` executes entirely on the `switch-ipc` thread and follows a strict sequence:

1. Resolve both message ids via `Signal::Reload.message_id()` and `Signal::Takeover.message_id()` and store the pair under `IDS`.
2. Store `unsafe { GetCurrentThreadId() }` under `THREAD_ID` — *before* anything can try to post to it.
3. Look up the module handle with `GetModuleHandleW(None)`. If this fails, return early without registering anything.
4. Build a `WNDCLASSW` struct with `lpfnWndProc` pointing at `wnd_proc`, `hInstance` from the module handle, and `lpszClassName` from the encoded class name.
5. Call `RegisterClassW(&class)`. A return value of `0` combined with `GetLastError() == ERROR_CLASS_ALREADY_EXISTS` means the class was already registered by an earlier `spawn` in this same process — which is expected during repeated starts. In that case the function continues, because the window still needs to be created. Any other error causes an early return.
6. Create the hidden message-only window via `CreateWindowExW(..., Some(HWND_MESSAGE), ...)`. The `HWND_MESSAGE` flag creates a window with no parent, invisible, no taskbar entry, no alt-tab — alive only to pass messages.
7. Enter the `while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0` loop, translating and dispatching each message, returning only when `GetMessageW` returns `<= 0` (which includes `WM_QUIT`).
8. Clear `THREAD_ID` to `None` and call `DestroyWindow(hwnd)`.

Pointers captured by the inner lambda (module handle, class name, hwnd) live long enough because the window persists for the whole process lifetime and is owned by the message loop.

#### `wnd_proc` — Message Handling

`wnd_proc` is an `extern "system"` free function, which is required because the winapi binding requires a free-function pointer for `WNDCLASSW::lpfnWndProc`. Its body performs four checks:

1. Look up `IDS` and, if the received `msg` matches either the reload or takeover id, resolve the corresponding `Signal`, clone the `HANDLER` closure, and invoke `handler(signal, lparam.0.max(0) as u32)`. The `max(0)` clamps the pid, because the comment explains that a pid of `0` means the signal came from something other than our CLI — anyone can register the same message name, and a pid of zero is visible in the log as such.
2. If the message is `WM_DESTROY`, post `WM_QUIT` to self via `PostQuitMessage(0)` and return. This is the drain mechanism: destroying the window asks the thread to terminate its own loop.
3. Otherwise delegate to `DefWindowProcW`. The comment is important: deferring is required so the window receives `WM_QUIT`; if a custom default were returned for unknown messages the loop would never see the quit and the thread would hang forever.

There is also a subtle self-post detail documented in the comment around the message loop: the thread posts `WM_QUIT` to itself from the `WM_DESTROY` handler, and `shutdown()` posts it from another thread via `PostThreadMessageW`. Both feed the same queue, and the loop drains everything until `WM_QUIT` arrives.

#### The Sender Side — `post(signal)`

`post` is the CLI-facing entry point:

1. Encode `CLASS` to UTF-16 with a null terminator.
2. Call `FindWindowExW(None, None, PCWSTR(class_wide), PCWSTR::null())` — search from the root, looking for a child window whose class matches. If none is found, return `Err` with a string explaining that the listener is either not running or running under a different account.
3. Read `std::process::id()` as the sender pid, cast to `usize` then `isize`.
4. Call `GetWindowThreadProcessId` on the found window to read its owner's pid — that is the listener whose id the CLI and the journal later print.
5. Call `PostMessageW(Some(hwnd), signal.message_id(), WPARAM(0), LPARAM(from))`, map any Win32 error into an error string, and return the recipient pid on success.

The whole body lives in one `unsafe` block (the `FindWindowExW` and `PostMessageW` calls), with safety annotations noting that the UTF-16 buffers stay valid for the duration of the call and that the functions merely queue a message to another process's thread queue.

```mermaid
sequenceDiagram
    participant Sender as "Sender Process<br/>switch --signal reload"
    participant Receiver as "Receiver Window<br/>QEX.Switch.listener"
    participant MsgLoop as "run() Message Loop"
    participant Handler as "HANDLER Closure"

    Sender->>Sender: Signal::Reload.message_id()
    Sender->>Receiver: FindWindowExW(class "QEX.Switch.listener")
    Receiver-->>Sender: HWND in Receiver's process
    Sender->>Receiver: PostMessageW(hwnd, reload_id, wParam=0, lParam=sender_pid)
    Sender->>Sender: Exit(0)
    MsgLoop->>MsgLoop: TranslateMessage + DispatchMessage
    MsgLoop->>MsgLoop: DispatchMessage resolves to wnd_proc
    MsgLoop->>Handler: handler(Reload, sender_pid)
    Handler->>Handler: Set RESTART=true; stop_listen()
    MsgLoop->>MsgLoop: WM_DESTROY -> PostQuitMessage(0)
    MsgLoop->>MsgLoop: GetMessageW returns <= 0
    MsgLoop->>MsgLoop: Clear THREAD_ID, DestroyWindow
```

**Diagram sources**
- [ipc.rs:201-251](file://crates/win/src/ipc.rs#L201-L251)

#### Class Name Change Requirement

The `CLASS` constant is `const CLASS: &str = "QEX.Switch.listener"`, and the comment beside it states plainly: it is the *only* thing by which another process finds us, so changing it can only happen together with rebuilding all assemblies. This constraint matters because `FindWindowExW` compares the class name as a whole string, and a mismatch between a compiled sender and a running receiver produces the "listener not found" error rather than a crash.

**Section sources**
- [ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)
- [main.rs:278-318](file://crates/app/src/main.rs#L278-L318)

## Dependency Analysis

The coupling between the two modules is narrow but essential.

```mermaid
graph LR
    Instance["instance.rs"] --> WinFound[Foundation:<br/>CloseHandle, HANDLE,<br/>ERROR_ALREADY_EXISTS, GetLastError]
    Instance --> WinThreading[Threading:<br/>CreateMutexW]
    Instance --> WinCore[core:<br/>PCWSTR]
    Ipc["ipc.rs"] --> Found[Foundation:<br/>ERROR_CLASS_ALREADY_EXISTS,<br/>HWND, LPARAM, LRESULT, WPARAM]
    Ipc --> LibraryLoader[System.LibraryLoader:<br/>GetModuleHandleW]
    Ipc --> ThreadingSys[Threading:<br/>GetCurrentThreadId]
    Ipc --> UIMsg[UI.WindowsAndMessaging:<br/>CreateWindowExW, DefWindowProcW,<br/>DestroyWindow, DispatchMessageW,<br/>FindWindowExW, GetMessageW,<br/>PostMessageW, PostQuitMessage,<br/>PostThreadMessageW, RegisterClassW,<br/>RegisterWindowMessageW, TranslateMessage,<br/>WM_DESTROY, WM_QUIT, WNDCLASSW, HWND_MESSAGE, MSG]
    Ipc --> WinCore
    Main["app main.rs"] --> Ipc
    Hook["win hook module"] --> Instance
```

**Diagram sources**
- [instance.rs:9-12](file://crates/win/src/instance.rs#L9-L12)
- [ipc.rs:36-47](file://crates/win/src/ipc.rs#L36-L47)
- [main.rs:1-30](file://crates/app/src/main.rs#L1-L30)

Key observations:

- There is **no direct import** between `instance.rs` and `ipc.rs`. They communicate through the OS primitive (the named mutex and the message-only window class) rather than a shared handle. This avoids a cyclic dependency and keeps the two concerns isolated.
- `ipc.rs` imports `std::sync::Arc`, `std::sync::Mutex`, and `std::thread::{self, JoinHandle}` — the standard-library machinery backing its static state.
- `instance.rs` imports no `std::sync` at all; it is pure Win32 plus a `std::iter` adapter for the null terminator.
- `main.rs` depends on `ipc::Signal`, `ipc::spawn`, `ipc::shutdown`, `ipc::post`, and `instance` indirectly through `hook` (which holds the `Guard`).

**Section sources**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [lib.rs:1-10](file://crates/win/src/lib.rs#L1-L10)

## Performance Considerations

- **`RegisterWindowMessageW` is called once per process, not per message.** `Signal::message_id()` builds the UTF-16 vector and invokes the syscall on every invocation of the method, but the result is stored in the `IDS` static, which `run` populates exactly once at startup and `wnd_proc` consults on each message without calling the function again. This moves the syscall out of the hot message-dispatch path.
- **`GetModuleHandleW(None)` is called once** in `run`, with an early return on failure. A failed module-handle lookup means registration cannot proceed, so there is no wasted window creation.
- **Message pumping is single-threaded.** All hook callbacks and journal writes are funneled away from the message-loop thread; the loop itself only translates and dispatches. Because `TranslateMessage` and `DispatchMessageW` are called for every queued message, the thread cannot block on a slow handler — but the handler is written to be fast (just set an atomic flag and log), keeping the queue draining promptly.
- **`shutdown().join()` is deliberately blocking.** Waiting for the message loop to destroy the window is the cost of correctness; it shortens the race window between the last message being dispatched and the next process finding a stale window. The join is unavoidable for the invariant described in the `shutdown` doc comment.
- **UTF-16 allocation happens on the hot path in `ipc::post`.** `post` allocates a `Vec<u16>` for the class name and again for the message name on every signal. Given that signals are user-triggered actions (reload/takeover), this is negligible compared to the `PostMessageW` and `FindWindowExW` syscalls themselves.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

The following table maps symptoms to likely causes and resolutions.

| Symptom | Likely Cause | Where to Look |
| --- | --- | --- |
| "слушатель уже запущен: второй экземпляр спрятал бы клавиши от первого" | `acquire` hit `ERROR_ALREADY_EXISTS` — a previous copy still holds the mutex | `instance.rs` `acquire` error-return path |
| "слушатель не найден по классу ..." | `FindWindowExW` returned `NULL`; the listener is not running or is running under a different account | `ipc.rs` `post` `Err` construction |
| `RegisterClassW` reports `ERROR_CLASS_ALREADY_EXISTS` | Expected on repeated `spawn` in the same process | `ipc.rs` `run` — the condition is tolerated and execution continues |
| Messages go to the wrong process | More than one window with the same class exists, so `FindWindowExW` picked whichever appeared first | `ipc.rs` `post` — callers should ensure exactly one `spawn` per process |
| `PostThreadMessageW` to a destroyed thread id | `THREAD_ID` held a stale id because `shutdown()` was skipped or raced | `ipc.rs` `shutdown` and `run` — verify `THREAD_ID` is cleared |
| Signal sent to a dying instance's window | `shutdown()` was called but the join did not complete, leaving the window findable | `ipc.rs` `shutdown` — the join must return before the next instance searches |
| Deadlocked message loop | Custom `Default` handling swallowed a message other than `WM_DESTROY` | `ipc.rs` `wnd_proc` — fallthrough to `DefWindowProcW` is required |
| Reload does nothing despite no error | The listener handles `Reload` by setting `RESTART` and exiting; if `restart_self` fails, no new copy starts | `main.rs` `notify_reload` and the restart block after `run` |

### Common Failure Modes in Detail

**`RegisterClassW` collisions.** When `register_class` returns `0`, `run` inspects `GetLastError()`. Only a *genuine* error aborts; `ERROR_CLASS_ALREADY_EXISTS` is treated as "already registered by a prior `spawn` in this process" and the code falls through to create the window anyway. This is what allows repeated starts to work without a crash, and it is why the class name change must be coordinated across all assemblies — a stale binary that expects a different class name will fail `FindWindowExW` rather than creating a conflicting window.

**Message windows found by the wrong process.** The contract that a single `spawn` creates exactly one window per process is not enforced by any runtime check — it is a convention in the `spawn` doc comment. If a process somehow runs `spawn` twice, `FindWindowExW` in the sender will match whichever window comes up first. Ensure `spawn` is invoked exactly once in `run`.

**`PostThreadMessageW` to a destroyed thread id.** `THREAD_ID` is populated at the very beginning of `run` and cleared at the very end. `shutdown` takes the id out of its mutex before posting, so the only danger is a race where the thread id is observed by a caller before `shutdown` took it, or a leftover value from a crashed process. Keeping it optional and checked under the mutex limits exposure.

**`FindWindowExW` finding a dying instance's window.** This is exactly why `shutdown` posts `WM_QUIT`, then joins, then clears the handler. The `run` loop clears `THREAD_ID` *after* the loop exits and then calls `DestroyWindow`. Once the window is destroyed, subsequent `FindWindowExW` calls cannot match it. Without the join, a newly launched process could observe the window still existing and route its signal to the dead process.

**Error propagation to the CLI.** Every error path in `ipc.rs` returns `Result<u32, String>` (for `post`, where success carries the recipient pid) or `Result<String, String>` (for `send_signal`), so the CLI can print a single human-readable line. The comment on `post` states the rationale: the error text goes to the user, who needs to know why nothing was applied. `shutdown` returns `()` because its failures are best reported by the caller's subsequent observation that the window is gone.

**Section sources**
- [instance.rs:31-84](file://crates/win/src/instance.rs#L31-L84)
- [ipc.rs:130-251](file://crates/win/src/ipc.rs#L130-L251)
- [main.rs:278-318](file://crates/app/src/main.rs#L278-L318)

## Conclusion

`instance.rs` and `ipc.rs` form a minimal, robust pair of primitives for single-instance enforcement and one-way signaling on Windows:

- `instance.rs` reduces the multi-hook conflict to a single `CreateMutexW` call plus a `CloseHandle` in `Drop`, with `ERROR_ALREADY_EXISTS` collapsed into the same error shape as any other Win32 failure — the right abstraction for a CLI that only needs to say "cannot listen".
- `ipc.rs` chooses a message-only window over named events or file watching for precisely the reasons the module comment lists: exact targeting, data-carrying capability (pid in `lParam`), and no ambiguity between intentional and accidental saves. Its state is managed through four well-named statics, `spawn` refuses to leave partial state on thread-spawn failure, and `shutdown` sequences `PostThreadMessageW` → `join` → clear so the window genuinely disappears before the next process probes.
- The class name `QEX.Switch.listener` and the message names `QEX.Switch.reload` / `QEX.Switch.takeover` are the inter-process protocol surface; the comment on `CLASS` correctly marks a name change as a coordinated rebuild of every assembly.

The resulting behavior is what users expect: editing the config applies without opening a tray icon, and a second launch yields the first back instead of hiding its keys.

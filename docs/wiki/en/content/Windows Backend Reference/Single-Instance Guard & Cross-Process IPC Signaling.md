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
   1. [Single-Instance Guard (`instance.rs`)](#single-instance-guard-instancerust)
   2. [Cross-Process IPC Signaling (`ipc.rs`)](#cross-process-ipc-signaling-ipcrust)
      1. [Design Rationale](#design-rationale)
      2. [`Signal` Enum and Message Ids](#signal-enum-and-message-ids)
      3. [Static State and the Receiver State Machine](#static-state-and-the-receiver-state-machine)
      4. [`spawn(on_signal, journal)`](#spawn-on_signal-journal)
      5. [`shutdown()`](#shutdown)
      6. [`run()` — The Message Loop](#run--the-message-loop)
      7. [`wnd_proc` — Message Handling](#wnd_proc--message-handling)
      8. [`owner()` and `post(signal)`](#owner-and-postsignal)
   3. [The Takeover Flow from `main.rs`](#the-takeover-flow-from-mainrs)
6. [Dependency Analysis](#dependency-analysis)
7. [Performance Considerations](#performance-considerations)
8. [Troubleshooting Guide](#troubleshooting-guide)
9. [Conclusion](#conclusion)

## Introduction

This document describes two cooperating Windows-specific modules that solve a single operational problem:

- `crates/win/src/instance.rs` ensures there is exactly **one** process holding the low-level keyboard hook — the "listener". It does so by claiming a named mutex as soon as the listener starts. If another copy of the program already claims it, the new copy refuses to start and returns an error instead of shadowing the first one's key presses.
- `crates/win/src/ipc.rs` lets a *second* launch talk to the running listener without ever touching its handle table. A hidden message-only window registered under the class name `QEX.Switch.listener` receives cross-process messages that mean "reload config", "take over the listener", "pause recoding" or "resume recoding", and every successful signal returns the listener's pid for logging and diagnostics.

Together they keep the behavior the user observes stable: if you edit the config file, the running switch re-reads it; if you launch a new copy for another reason, the old copy exits cleanly and hands the hook over; when the Tauri settings window is open while typing hotkeys, recoding is temporarily muted so synthetic keystrokes do not land back into the recording window. Neither path requires the user to hunt for a system tray icon.

The design decisions are all deliberate trade-offs against naive alternatives, and this document explains why each alternative was rejected and what the chosen solution buys.

## Project Structure

The relevant files live in the `switch-win` crate, which implements the Windows branch of the shared `InputBackend` trait. The crate exposes the `instance` and `ipc` modules through its root `lib.rs`, and the application crate (`crates/app`) calls into them from its CLI entry point and from its restart / take-over logic.

```mermaid
graph TB
    subgraph "Application Crate"
        AppMain["crates/app/src/main.rs<br/>parse_args, send_signal,<br/>acquire_listener, notify_reload"]
        Tray["crates/app/src/tray.rs"]
    end

    subgraph "Win Crate (switch-win)"
        WinLib["crates/win/src/lib.rs<br/>re-export modules"]
        Instance["crates/win/src/instance.rs<br/>Guard + acquire(name)"]
        Ipc["crates/win/src/ipc.rs<br/>Signal enum, spawn/shutdown/post"]
        Hook["crates/win/src/hook.rs<br/>KeyboardHook (uses instance.Guard)"]
        Window["crates/win/src/window.rs"]
        Process["crates/win/src/process.rs<br/>terminate(pid)"]
    end

    subgraph "OS Kernel"
        Mutex["Windows Named Mutex<br/>Local\\QEX.Switch.listener"]
        MsgClass["Window Class QEX.Switch.listener"]
        MsgQueue["Message Queue per Thread"]
    end

    AppMain --> WinLib
    AppMain --> Ipc
    AppMain --> Instance
    Tray --> Ipc
    Hook --> Instance
    WinLib --> Instance
    WinLib --> Ipc
    Instance --> Mutex
    Ipc --> MsgClass
    Ipc --> MsgQueue
    Ipc --> Hook
```

**Diagram sources**
- [lib.rs:1-10](file://crates/win/src/lib.rs#L1-L10)
- [instance.rs:1-30](file://crates/win/src/instance.rs#L1-L30)
- [ipc.rs:1-35](file://crates/win/src/ipc.rs#L1-L35)
- [main.rs:364-435](file://crates/app/src/main.rs#L364-L435)

The `switch-win` crate declares three dependencies: `switch-core`, `thiserror`, and the `windows` bindings that expose `CreateMutexW`, `RegisterWindowMessageW`, `CreateWindowExW`, `FindWindowExW`, `PostThreadMessageW`, and related messaging APIs. `instance.rs` uses the threading foundation subset; `ipc.rs` uses the Windows-and-messaging subset plus `GetModuleHandleW` from the library loader.

**Section sources**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Core Components

Two public surfaces are consumed beyond the crate:

| Name | Defined In | Purpose | Consumed By |
| --- | --- | --- | --- |
| `LISTENER` constant | `instance.rs` | Process-wide mutex name `Local\QEX.Switch.listener` | `instance.rs`; `main.rs` `acquire_listener` |
| `SETTINGS` constant | `instance.rs` | Per-window mutex `Local\QEX.Switch.settings` guarding the recording dialog | UI/window module |
| `Guard(HANDLE)` | `instance.rs` | RAII guard whose `Drop` calls `CloseHandle`, freeing the mutex immediately | `instance::acquire` return value; `hook` module holds one while listening |
| `acquire(name)` | `instance.rs` | Claims a named mutex; returns `Err(String)` when it fails | `hook` module at startup, `acquire_listener` |
| `Signal { Reload, Takeover, Pause, Resume }` | `ipc.rs` | Message type with a `name()` string and ids resolved via `RegisterWindowMessageW` | `main.rs` `send_signal`, `notify_reload`; IPC message dispatch |
| `spawn(on_signal, journal)` | `ipc.rs` | Creates the handler closure, registers the message ids, starts the message-loop thread | `main.rs` `run` |
| `shutdown()` | `ipc.rs` | Posts `WM_QUIT` to the worker thread id, joins the thread, clears the handler | `main.rs` before restart / exit |
| `post(signal)` | `ipc.rs` | Finds the listener window by class, posts the signal, returns the receiver's pid | `main.rs` `acquire_listener`, `send_signal` |
| `owner()` | `ipc.rs` | Resolves the pid owning the listener window via `FindWindowExW` + `GetWindowThreadProcessId` | `main.rs` `acquire_listener` fallback check |

**Section sources**
- [instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)
- [ipc.rs:1-375](file://crates/win/src/ipc.rs#L1-L375)
- [main.rs:364-490](file://crates/app/src/main.rs#L364-L490)

## Architecture Overview

The overall lifecycle spans two processes, which is the heart of the architecture. There are four distinct message families, but only `Reload` and `Takeover` participate in the primary takeover flow shown below.

```mermaid
sequenceDiagram
    participant Old as "Old Listener Process"
    participant New as "New Listener Process"
    participant OS as "Windows Kernel"
    
    Note over Old: Guard(acquire(LISTENER)) holds mutex<br/>ipc::spawn(run) created message window
    
    User->>New: switch.exe --signal reload / pause / resume
    New->>New: Signal::message_id() -> RegisterWindowMessageW(name)
    New->>OS: FindWindowExW(class "QEX.Switch.listener")
    OS-->>New: HWND (window in Old's process)
    New->>OS: GetWindowThreadProcessId(hwnd) -> listener_pid
    New->>OS: PostMessageW(hwnd, reload/pause/resume_id,<br/>wParam=0, lParam=sender_pid)
    Note over New: Exit(0); Ok(listener_pid)
    OS->>Old: Deliver message to Old's message queue
    Old->>Old: wnd_proc sees id -> HANDLER(signal, sender_pid)
    
    User->>New: switch.exe (fresh launch wants LISTENER)
    New->>OS: CreateMutexW("Local\\QEX.Switch.listener", true)
    OS-->>New: Handle (ERROR_ALREADY_EXISTS)
    New->>OS: PostMessageW(hwnd, takeover_id, wParam=0,<br/>lParam=sender_pid)
    Note over New: Poll acquire() up to 2000 ms
    alt Old handles Takeover normally
        Old->>Old: Shutdown RESTART=true; stop_listen(); exit()
        OS->>OS: CloseHandle(mutex) — name freed
        New->>OS: CreateMutexW succeeds; owns listener
    else Old ignores timeout
        New->>OS: owner() != Some(pid)? no → terminate(pid)
        OS->>OS: TerminateProcess(pid); name freed
        New->>OS: CreateMutexW succeeds; owns listener
    end
```

**Diagram sources**
- [ipc.rs:1-200](file://crates/win/src/ipc.rs#L1-L200)
- [ipc.rs:201-375](file://crates/win/src/ipc.rs#L201-L375)
- [main.rs:364-435](file://crates/app/src/main.rs#L364-L435)
- [main.rs:541-570](file://crates/app/src/main.rs#L541-L570)

The critical invariant is ordering: the `Guard` is dropped *after* `shutdown()` runs, and `shutdown()` blocks until the message loop thread exits. Only then can a freshly launched second process claim the name without colliding with the dying window still findable by `FindWindowExW`.

## Detailed Component Analysis

### Single-Instance Guard (`instance.rs`)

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

#### `LISTENER` and `SETTINGS` Constants

`pub const LISTENER: &str = "Local\\QEX.Switch.listener"` documents the prefix meaning directly in its doc comment: `Local\` scope means visible only in the current interactive session. Consequently a second user on the same machine may run their own instance independently. This is why the tests use names starting with `Local\` too — they exercise the real Windows naming semantics, not some in-memory simulation.

A sibling constant, `SETTINGS`, guards the per-window recording dialog: `"Local\\QEX.Switch.settings"`. Unlike the listener mutex it belongs to a specific dialog rather than the process — the system tray keeps a child in memory while the listener has been restarted by a `Reload` signal, and the slot would forget about it otherwise. Without this guard, a second click would open another dialog indistinguishable from the first, and both recorders would read the same keystrokes.

Note that Rust string literals need double backslashes; the stored strings contain single `\` characters.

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

### Cross-Process IPC Signaling (`ipc.rs`)

#### Design Rationale

The module top comment lays out the purpose and rejects competing designs:

- **File watching via `ReadDirectoryChangesW`**: would catch editor writes, but editors write the file multiple times and need debouncing; more importantly, a manual save from an editor cannot be distinguished from an intentional save done through our UI. Both would produce indistinguishable signals.
- **Named events** (`SetEvent` / `WaitForSingleObject`): globally scoped per session, so *any* listener hears it — not the one you meant to address. Events also cannot carry data in a simple cross-process manner.
- **Message-only window**: targeted exactly, because the class `QEX.Switch.listener` exists in only one process (the one that won the mutex). The `lParam` carries the sender pid, which makes the log tell you who requested the reload.

Messages are identified via `RegisterWindowMessageW` rather than a hand-picked `WM_APP+n`, because the system returns one canonical id per registered string across all processes — the sender needs no knowledge of the receiver, and foreign windows silently ignore a message whose id they never registered.

#### `Signal` Enum and Message Ids

`pub enum Signal { Reload, Takeover, Pause, Resume }` derives `Debug`, `Clone`, `Copy`, `PartialEq`, `Eq` because it is passed across closures and stored in the static `IDS` table.

| Variant | Meaning | `name()` string |
| --- | --- | --- |
| `Reload` | Configuration was rewritten by the same utility — re-read and rebuild rules | `QEX.Switch.reload` |
| `Takeover` | A newer copy is launching and the old one must exit normally so it releases the listener name | `QEX.Switch.takeover` |
| `Pause` | Settings window opened — mute recoding while the recording window is alive | `QEX.Switch.pause` |
| `Resume` | Settings window closed — restore recoding | `QEX.Switch.resume` |

The `Pause` / `Resume` pair is wired by the Tauri settings window: while the window is open, anything that would inject keystrokes into the active foreground window (Ctrl+C, Ctrl+V, arrow keys) would land back into the recording dialog itself, corrupting the hotkey being recorded. The window posts `Pause` on open/focus and `Resume` on close/unfocus, and the listener tracks the requesting window's pid so the watchdog can detect whether that window has died unexpectedly.

`ALL` is a const array listing the four variants in registration order, and `IDS` stores exactly four `(u32, Signal)` tuples — one per variant. This is documented as essential: the tuple index must match the variant order, otherwise "Pause arrives as Takeover" becomes possible.

`name(self)` returns `'static str` carrying a `QEX.` prefix to avoid collisions with unrelated registered messages. `message_id(self)` encodes that name to UTF-16 with a null terminator and calls `RegisterWindowMessageW`; the result is cached internally since the function is idempotent with a given string, so repeated calls (from both sender and receiver) return the same id.

#### Static State and the Receiver State Machine

Four statics coordinate the single message-loop thread, plus a fifth that bundles the receiver's observable state:

| Static | Type | Meaning |
| --- | --- | --- |
| `HANDLER` | `Mutex<Option<Handler>>` where `type Handler = Arc<dyn Fn(Signal, u32) + Send + Sync + 'static>` | The user-supplied callback, storing the sender pid as the second argument |
| `IDS` | `Mutex<Option<[(u32, Signal); ALL.len()]>>` | Four `(reload_message_id, Signal)` pairs — resolved once at startup, consulted on every message so `RegisterWindowMessageW` is not called per-message |
| `WORKER` | `Mutex<Option<JoinHandle<()>>>` | Join handle of the message-loop thread; kept purely so `shutdown` can wait for the window to be destroyed |
| `THREAD_ID` | `Mutex<Option<u32>>` | Id of the message-loop thread itself, needed because `PostThreadMessageW` requires a thread id and `PostQuitMessage` only works from self |
| `RECEIVER` | `Mutex<Receiver>` | Combined `thread_id: Option<u32>` and `quit: bool` under a **single lock**, deliberately so the choice between "post to id" and "set quit flag" excludes each other |

The `RECEIVER` struct is the core addition to the previous design. The comments explain the hazard: `PostQuitMessage` works only "from inside itself", but `shutdown` is asked to exit the loop from another thread. Between `CreateWindowExW` and the first `GetMessageW` the thread has no queue yet, so posting to it would fall into nothingness, and `join()` would then wait for a thread that never entered the loop — causing a hang during restart. Holding `thread_id` and `quit` under one lock guarantees the following mutual exclusion:

- If the thread has already published its id, `shutdown` takes the id and posts `WM_QUIT`; the loop will drain the queue and exit.
- If the thread has not yet published an id, `shutdown` sets `quit = true`; when `run` later checks the flag after creating the window, it destroys the window early, clears `IDS`, and returns — avoiding the deadlock.

Because both fields are covered by the same mutex, there is no window in which a shutdown races with `run` and observes an id that is about to be cleared while leaving the quit flag unset.

#### `spawn(on_signal, journal)`

`spawn` accepts a closure and a journal handle, and:

1. Wraps the closure in `Arc::new` and stores it under `HANDLER` (panicking on lock poison, consistent with the rest of the crate's style).
2. Starts a thread via `thread::Builder::new().name("switch-ipc".into()).spawn(move || run(&journal))`.
3. Locks `WORKER` and on success stores the join handle.
4. On spawn failure, resets `WORKER` to `None` and clears `HANDLER` to `None` — it does **not** panic. The comment notes the consequence: the person will only get manual config reload, because the caller has already logged the reason elsewhere and nothing richer is available here.

The comment also warns that `spawn` should be called once per process: only one window with that class should exist, otherwise the sender would route to whichever window happens to come up first.

#### `shutdown()`

`shutdown` is the cleanest part of the module and has carefully ordered semantics backed by the `RECEIVER` state machine:

1. Lock `RECEIVER` and take `thread_id` out. If present, store it locally and clear the field in place; if absent, set `quit = true` and store nothing.
2. If an id was observed, call `PostThreadMessageW(id, WM_QUIT, 0, 0)` to pump the quit message into the worker's own queue. The `unsafe` block is annotated as safe because `PostThreadMessageW` merely queues a message to our thread's queue.
3. Take the `WORKER` join handle and `.join()`, blocking. The comment is emphatic: waiting rather than forgetting, because the window is destroyed *inside that thread* after the message loop drains. If this join were omitted, the next process could call `FindWindowExW` and discover the dead instance's window, routing the signal to a zombie.
4. Clear `HANDLER` to `None`.

The ordering (post `WM_QUIT`, then join, then clear) guarantees the window actually destroys itself before anything else finds it. When `run` observes `quit == true` after `CreateWindowExW`, it destroys the window itself, clears `IDS`, and returns early — avoiding the situation described above where `join` waits forever for a thread that never posted `WM_QUIT` to a queue that does not yet exist.

#### `run()` — The Message Loop

`run` executes entirely on the `switch-ipc` thread and follows a strict sequence:

1. Resolve both message ids via `Signal::Reload.message_id()` and `Signal::Takeover.message_id()` (and the same for `Pause` / `Resume`) and store the four tuples under `IDS`.
2. Look up the module handle with `GetModuleHandleW(None)`. If this fails, call `clear_ids()` and return — nothing useful could have been registered.
3. Build a `WNDCLASSW` struct with `lpfnWndProc` pointing at `wnd_proc`, `hInstance` from the module handle, and `lpszClassName` from the encoded class name.
4. Call `RegisterClassW(&class)`. A return value of `0` combined with `GetLastError() == ERROR_CLASS_ALREADY_EXISTS` means the class was already registered by an earlier `spawn` in this same process — which is expected during repeated starts. In that case the function continues, because the window still needs to be created. Any other error causes `clear_ids()` and an early return.
5. Create the hidden message-only window via `CreateWindowExW(..., HWND_MESSAGE, ...)`. The `HWND_MESSAGE` flag creates a window with no parent, invisible, no taskbar entry, no alt-tab — alive only to pass messages.
6. **Publish the thread id last.** Under `RECEIVER`, clear the `quit` flag (it is checked in step 7) and set `thread_id` to `unsafe { GetCurrentThreadId() }`. Publishing only after the window exists means any `PostThreadMessageW` sent between `CreateWindowExW` and this point would target a nonexistent queue; instead the window exists and the `quit` flag acts as a rendezvous.
7. Enter the `loop { GetMessageW(...) }` pump, translating and dispatching each message. `WM_DESTROY` inside `wnd_proc` posts `WM_QUIT`, and `shutdown` posted `WM_QUIT` via `PostThreadMessageW`; both feed the same queue, so the loop drains everything until `WM_QUIT` arrives.
8. Clear `RECEIVER.thread_id` to `None` and call `DestroyWindow(hwnd)`.

Pointers captured by the inner lambda (module handle, class name, hwnd) live long enough because the window persists for the whole process lifetime and is owned by the message loop.

If `GetMessageW` returns a negative value (indicating an unrecoverable condition), the loop captures `GetLastError()` immediately, logs it through the journal noting that `Reload`, `Pause` and `Resume` will no longer reach this listener and that only a fresh instance applies the config, and exits without attempting to restart itself — restarting from a corrupted message queue would only create a conflicting second window.

#### `wnd_proc` — Message Handling

`wnd_proc` is an `extern "system"` free function, which is required because the winapi binding requires a free-function pointer for `WNDCLASSW::lpfnWndProc`. Its body performs the following checks:

1. Look up `IDS` and, if the received `msg` matches any known id, resolve the corresponding `Signal`, clone the `HANDLER` closure, and invoke `handler(signal, lparam.0.max(0) as u32)`. The `max(0)` clamps the pid, because the comment explains that a pid of `0` means the signal came from something other than our CLI — anyone can register the same message name, and a pid of zero is visible in the log as such. For `Pause` specifically, the pid is the settings window itself, which the listener later uses to verify the window is still alive.
2. If the message is `WM_DESTROY`, post `WM_QUIT` to self via `PostQuitMessage(0)` and return `LRESULT(0)`. This is the drain mechanism: destroying the window asks the thread to terminate its own loop.
3. Otherwise delegate to `DefWindowProcW`. The comment is important: deferring is required so the window receives `WM_QUIT`; if a custom default were returned for unknown messages the loop would never see the quit and the thread would hang forever.

There is also a subtle self-post detail: the thread posts `WM_QUIT` to itself from the `WM_DESTROY` handler, and `shutdown()` posts it from another thread via `PostThreadMessageW`. Both feed the same queue, and the loop drains everything until `WM_QUIT` arrives.

#### `owner()` and `post(signal)`

`owner()` resolves the pid owning the listener window today. It encodes `CLASS` to UTF-16, calls `FindWindowExW(None, None, PCWSTR(class), null())`, and fills `pid` via `GetWindowThreadProcessId`. It returns `Some(pid)` only when the pid is nonzero — a missing window or a dead process both yield `None`. `post` depends on this for its pre-check.

`post(signal)` is the CLI-facing entry point and returns `Result<u32, String>` where the success payload is the **listener's** pid, not the CLI's own pid, so the caller can report which process was actually addressed. Step-by-step call sequence:

| Step | Code Path | Result |
| --- | --- | --- |
| 1 | `owner()` | Encodes class name, `FindWindowExW` by class, `GetWindowThreadProcessId` → `listener_pid` |
| 2a | `None` | `Err("слушатель не найден по классу ... значит он не запущен")` |
| 2b | `Some(pid)` | Continue to step 3 |
| 3 | Re-encode class to `Vec<u16>` | UTF-16 buffer lives until the call ends |
| 4 | `FindWindowExW` again | Window may have vanished between `owner()` and post — returning `Err("слушатель умер, пока мы ему писали (pid ...)")` |
| 5 | `let from = std::process::id()` | Captures the *sender's* pid |
| 6 | `PostMessageW(Some(hwnd), signal.message_id(), 0, LPARAM(from))` | Queues the signal onto the receiver thread's queue |
| 7a | `PostMessageW` error | `Err("PostMessageW: {e}")` |
| 7b | Success | `Ok(listener_pid)` — the **receiver's** pid for logging and diagnostics |

The dual `FindWindowExW` call (once in `owner()` for the pid hint, once inside `post` right before posting) models the race explicitly: the listener window can die between the two, and the second lookup turns that window into a concrete error text rather than crashing on a null window. This distinction is deliberately emphasized in the `post` doc comment: success yields the listener's pid because the caller displays exactly that number, not the sender's. The two roles are separate processes, and confusing them costs minutes when debugging which listener received a reload request.

Measurements and caveats from the 2026-12-08 audit ([docs/audit-2026-12-08.md](file://docs/audit-2026-12-08.md)). The layer reviews' claim that “`FindWindowExW(None, None, …)` does not find a message-only window, so `--signal reload`, `Pause` and `Takeover` do not work” (labelled critical) was **refuted** by a live measurement: at 21:33:19 the signal arrived — the journal shows «ipc: пришёл сигнал Reload от pid 26712», and listener 28112 restarted as 35856; on this Windows the search with a `NULL` parent does find the window. A separate defect (item 2.11): the `RegisterWindowMessageW` result is unchecked (`ipc.rs:88-96`, `:370`) — on failure id = 0 = `WM_NULL`, `PostMessageW` succeeds, the CLI prints “applied”, and the listener received nothing. The audit confirmed the “one `spawn` per process” contract as documented (`ipc.rs:137-138`) rather than a defect; the IPC integration test (raise a receiver in a thread, send `Reload` from another thread, wait for the journal line) is the first priority of audit §6 and also insures the refuted item.

```mermaid
sequenceDiagram
    participant Sender as "Sender Process<br/>switch --signal reload"
    participant Owner as "owner(): FIND + PID"
    participant Receiver as "Receiver Window<br/>QEX.Switch.listener"
    participant MsgLoop as "run() Message Loop"
    participant Handler as "HANDLER Closure"

    Sender->>Owner: owner()
    Owner->>Receiver: FindWindowExW(class "QEX.Switch.listener")
    Receiver-->>Owner: HWND
    Owner->>Receiver: GetWindowThreadProcessId(hwnd) -> listener_pid
    Owner-->>Sender: Some(listener_pid)
    Sender->>Sender: post(signal)
    Sender->>Receiver: FindWindowExW (second, pre-post)
    Sender->>Receiver: PostMessageW(hwnd, reload_id, wParam=0, lParam=sender_pid)
    Sender->>Sender: return Ok(listener_pid); Exit(0)
    MsgLoop->>MsgLoop: TranslateMessage + DispatchMessage
    MsgLoop->>MsgLoop: DispatchMessage resolves to wnd_proc
    MsgLoop->>Handler: handler(Reload, sender_pid)
    Handler->>Handler: Set RESTART=true; stop_listen()
    MsgLoop->>MsgLoop: WM_DESTROY -> PostQuitMessage(0)
    MsgLoop->>MsgLoop: GetMessageW returns <= 0
    MsgLoop->>MsgLoop: Clear THREAD_ID, DestroyWindow
```

**Diagram sources**
- [ipc.rs:300-375](file://crates/win/src/ipc.rs#L300-L375)
- [main.rs:364-435](file://crates/app/src/main.rs#L364-L435)

#### How the Caller Uses the Pid

Both consumers in `main.rs` treat the returned pid as a display/debugging value:

- `send_signal` chains `.map(|listener| format!("сигнал {name} отправлен слушателю (pid {listener})"))`, so the CLI prints exactly the pid reported by `get_window_thread_process_id`.
- `notify_reload` logs `"config: reload отправлен слушателю (pid {listener}) — он выйдет и поднимется заново"` and returns the human-friendly summary line. When the post fails, it falls back to `"на лету не применилось: {err}"`.

When `shutdown` finally runs, `notify_reload` reports `"config: выключил приемник, слушаю сам (pid {self_pid})"` to make the handover explicit.

**Section sources**
- [ipc.rs:1-375](file://crates/win/src/ipc.rs#L1-L375)
- [main.rs:541-588](file://crates/app/src/main.rs#L541-L588)

#### Class Name Change Requirement

The `CLASS` constant is `const CLASS: &str = "QEX.Switch.listener"`, and the comment beside it states plainly: it is the *only* thing by which another process finds us, so changing it can only happen together with rebuilding all assemblies. This constraint matters because `FindWindowExW` compares the class name as a whole string, and a mismatch between a compiled sender and a running receiver produces the "listener not found" error rather than a crash.

**Section sources**
- [ipc.rs:1-375](file://crates/win/src/ipc.rs#L1-L375)
- [main.rs:541-588](file://crates/app/src/main.rs#L541-L588)

### The Takeover Flow from `main.rs`

Taking the listener is the most involved consumer of these primitives. `acquire_listener` in `main.rs` encodes the policy:

1. Try `instance::acquire(LISTENER)` directly. If the mutex is already held, log the reason and proceed to the politeness phase.
2. Log `takeover: <reason> — вытесняю работающий экземпляр` and post `Signal::Takeover` through `ipc::post`. If the listener is not reachable, return an error explaining there is nobody to evict.
3. Log the listener pid and enter a polite poll loop: sleep 50 ms, retry `acquire(LISTENER)` up to 40 times (two seconds total). The comment documents why 50 ms × 40 — the hook thread needs time to receive the `WM_QUIT`, write the shutdown journal line, and release the handle.
4. If the poll succeeds, log `takeover: pid <pid> вышел штатно, слушаю я` and return the guard.
5. Before force-terminating, call `ipc::owner()` and compare the result to the pid we posted to. If a *different* process won the mutex in a race, abort with an error explaining that we will not terminate the winner — terminating the winner would destroy the actual listener right after taking it.
6. Log `takeover: pid <pid> не вышел за N мс — снимаю принудительно` and call `process::terminate(pid)`.
7. After termination, poll `acquire(LISTENER)` up to 20 more times with 50 ms steps (the extra second allows the system to release the mutex).
8. If the name still is not free, return the final `Err("мьютекс слушателя так и не освободился (pid {pid})")`.

The `--signal takeover` path in `send_signal` is simpler: it maps the name to `Signal::Takeover`, posts it, and prints `сигнал takeover отправлен слушателю (pid <listener>)`. It intentionally does **not** call `ipc::shutdown` — that is reserved for the listener process exiting, not for the sender.

The `Reload` handler in the listener body branches on the signal:

| `Signal` | Receiver action |
| --- | --- |
| `Reload` | Set `RESTART = true`; the caller stops the listener and, after `ipc::shutdown`, relaunches itself so the new config is loaded from scratch |
| `Takeover` | Set `RESTART = true`; the caller shuts down the receiver thread and relaunches itself |
| `Pause` | Call `set_muted(engine, journal, true, sender_pid)` — mutates the engine's mute state, records the requesting pid in `MUTED_PID`, and (if needed) spawns the watchdog |
| `Resume` | Call `set_muted(engine, journal, false, sender_pid)` — unmutes and zeroes `MUTED_PID` |

`set_muted` is careful about pid identity: when already muted but receiving `Pause` again, it replaces the stored pid with the new one rather than returning early, because the old settings window could have crashed and left a stale pid that the watchdog would eventually treat as dead, waking recoding beneath an active recording window. `spawn_watchdog` monitors `MUTED_PID` and calls `OpenProcess` once per second; when the process disappears, it unmutes.

```mermaid
stateDiagram-v2
    [*] : idle
    idle : spawn(journal)
    spawn : register class + create HWND_MESSAGE\npublish RECEIVER.thread_id
    : idle -> receiving
    receiving : GetMessageW > 0
    receiving : WM_QUIT from PostThreadMessageW\nor WM_DESTROY self-post
    receiving -> finished : GetMessageW returns <= 0
    finished : clear RECEIVER.thread_id\nDestroyWindow
    finished : journal.log(reload/pause/resume gone)\nexit(thread)
    shutdown : take RECEIVER.thread_id\npost WM_QUIT\njoin(worker)
```

**Diagram sources**
- [ipc.rs:130-258](file://crates/win/src/ipc.rs#L130-L258)
- [ipc.rs:300-375](file://crates/win/src/ipc.rs#L300-L375)
- [main.rs:364-435](file://crates/app/src/main.rs#L364-L435)

## Dependency Analysis

The coupling between the two modules is narrow but essential, and the integration points with `main.rs` extend well beyond signaling.

```mermaid
graph LR
    Instance["instance.rs"] --> WinFound[Foundation:<br/>CloseHandle, HANDLE,<br/>ERROR_ALREADY_EXISTS, GetLastError]
    Instance --> WinThreading[Threading:<br/>CreateMutexW]
    Instance --> WinCore[core:<br/>PCWSTR]
    Ipc["ipc.rs"] --> Found[Foundation:<br/>ERROR_CLASS_ALREADY_EXISTS,<br/>HWND, LPARAM, LRESULT, WPARAM]
    Ipc --> LibraryLoader[System.LibraryLoader:<br/>GetModuleHandleW]
    Ipc --> ThreadingSys[Threading:<br/>GetCurrentThreadId]
    Ipc --> UIMsg[UI.WindowsAndMessaging:<br/>CreateWindowExW, DefWindowProcW,<br/>DestroyWindow, DispatchMessageW,<br/>FindWindowExW, GetMessageW,<br/>GetWindowThreadProcessId,<br/>PostMessageW, PostQuitMessage,<br/>PostThreadMessageW, RegisterClassW,<br/>RegisterWindowMessageW, TranslateMessage,<br/>WM_DESTROY, WM_QUIT, WNDCLASSW, HWND_MESSAGE, MSG]
    Ipc --> WinCore
    Main["app main.rs"] --> Ipc
    Main --> Instance
    Main --> Proc["win process.rs<br/>terminate(pid)"]
    Hook["win hook module"] --> Instance
    Tray["app tray.rs"] --> Ipc
```

**Diagram sources**
- [instance.rs:9-12](file://crates/win/src/instance.rs#L9-L12)
- [ipc.rs:36-47](file://crates/win/src/ipc.rs#L36-L47)
- [main.rs:1-30](file://crates/app/src/main.rs#L1-L30)

Key observations:

- There is **no direct import** between `instance.rs` and `ipc.rs`. They communicate through the OS primitive (the named mutex and the message-only window class) rather than a shared handle. This avoids a cyclic dependency and keeps the two concerns isolated.
- `ipc.rs` imports `std::sync::Arc`, `std::sync::Mutex`, and `std::thread::{self, JoinHandle}` — the standard-library machinery backing its static state.
- `instance.rs` imports no `std::sync` at all; it is pure Win32 plus a `std::iter` adapter for the null terminator.
- `main.rs` depends on `ipc::Signal`, `ipc::spawn`, `ipc::shutdown`, `ipc::post`, `ipc::owner`, and `instance` directly (for `LISTENER` and `Guard`) as well as indirectly through `hook` (which holds the `Guard`).
- `acquire_listener` additionally reaches `switch_win::process::terminate` as the forced fallback, so the takeover path is the only place in the crate where `TerminateProcess` may be called from this side of the boundary.

**Section sources**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [lib.rs:1-10](file://crates/win/src/lib.rs#L1-L10)

## Performance Considerations

- **`RegisterWindowMessageW` is called once per process, not per message.** `Signal::message_id()` builds the UTF-16 vector and invokes the syscall on every invocation of the method, but the result is stored in the `IDS` static, which `run` populates exactly once at startup and `wnd_proc` consults on each message without calling the function again.
- **`GetModuleHandleW(None)` is called once** in `run`, with an early return on failure. A failed module-handle lookup means registration cannot proceed, so there is no wasted window creation.
- **Message pumping is single-threaded.** All hook callbacks and journal writes are funneled away from the message-loop thread; the loop itself only translates and dispatches. Because `TranslateMessage` and `DispatchMessageW` are called for every queued message, the thread cannot block on a slow handler — but the handler is written to be fast (just set an atomic flag and log), keeping the queue draining promptly.
- **`shutdown().join()` is deliberately blocking.** Waiting for the message loop to destroy the window is the cost of correctness; it shortens the race window between the last message being dispatched and the next process finding a stale window. The join is unavoidable for the invariant described in the `shutdown` doc comment.
- **UTF-16 allocation happens on the hot path in `ipc::post`.** `post` allocates a `Vec<u16>` for the class name and again for the message name on every signal. Given that signals are user-triggered actions (reload/takeover/pause/resume), this is negligible compared to the `PostMessageW` and `FindWindowExF` syscalls themselves.
- **The watchdog polls once per second.** `spawn_watchdog` calls `OpenProcess` with a one-second interval, which is cheap enough to run in the background without noticeable load.
- **`acquire_listener` sleeps in bounded increments.** Each step is 50 ms, limited to 40 polite tries followed by 20 force tries, capping the full takeover attempt at roughly three seconds. This is a conscious upper bound rather than busy-wait spin.

## Troubleshooting Guide

The following table maps symptoms to likely causes and resolutions.

| Symptom | Likely Cause | Where to Look |
| --- | --- | --- |
| "слушатель уже запущен: второй спрятал бы клавиши от первого" | `acquire` hit `ERROR_ALREADY_EXISTS` — a previous copy still holds the mutex | `instance.rs` `acquire` error-return path |
| "слушатель не найден по классу ..." | `FindWindowExW` returned `NULL`; the listener is not running or is running under a different account | `ipc.rs` `post` initial `owner()` error |
| `RegisterClassW` reports `ERROR_CLASS_ALREADY_EXISTS` | Expected on repeated `spawn` in the same process | `ipc.rs` `run` — the condition is tolerated and execution continues |
| Messages go to the wrong process | More than one window with the same class exists, so `FindWindowExF` picked whichever appeared first | `ipc.rs` `post` — callers should ensure exactly one `spawn` per process |
| `PostThreadMessageW` to a destroyed thread id | `RECEIVER.thread_id` changed between observation and usage, or `shutdown` raced with `run` | `ipc.rs` `shutdown` and `run` — the single-lock `Receiver` structure prevents this split |
| Signal sent to a dying instance's window | `shutdown` was called but the join did not complete, leaving the window findable | `ipc.rs` `shutdown` — the join must return before the next instance searches |
| Deadlocked message loop | Custom default handling swallowed a message other than `WM_DESTROY` | `ipc.rs` `wnd_proc` — fallthrough to `DefWindowProcW` is required |
| Takeover leaves a stale icon | Polite exit timed out and `owner()` matched the pid, so `TerminateProcess` ran and killed the listener | `main.rs` `acquire_listener` — the leftover tray icon remains until cursor hovers |
| Recoding wakes up while the recording window is still open | `Pause`/`Resume` pid mismatch, so the watchdog believed the settings window had died | `main.rs` `set_muted` and `spawn_watchdog` |
| Reload does nothing despite no error | The listener handled `Reload` by setting `RESTART` and exiting; if `restart_self` fails, no new copy starts | `main.rs` `notify_reload` and the restart block after `run` |
| The CLI prints “signal … sent” but the listener journal has no «ipc: пришёл сигнал …» line | A `RegisterWindowMessageW` failure is unchecked: id = 0 = `WM_NULL`, `PostMessageW` succeeds (2026-12-08 audit, item 2.11) | `message_id()` and `post` in `ipc.rs`; the priority IPC integration test (audit §6) |

### Common Failure Modes in Detail

**`RegisterClassW` collisions.** When `register_class` returns `0`, `run` inspects `GetLastError()`. Only a *genuine* error aborts; `ERROR_CLASS_ALREADY_EXISTS` is treated as "already registered by a prior `spawn` in this process" and the code falls through to create the window anyway. This is what allows repeated starts to work without a crash, and it is why the class name change must be coordinated across all assemblies — a stale binary that expects a different class name will fail `FindWindowExW` rather than creating a conflicting window.

**Message windows found by the wrong process.** The contract that a single `spawn` creates exactly one window per process is not enforced by any runtime check — it is a convention in the `spawn` doc comment. If a process somehow runs `spawn` twice, `FindWindowExW` in the sender will match whichever window comes up first. Ensure `spawn` is invoked exactly once in `run`.

**`PostThreadMessageW` to a destroyed thread id.** `RECEIVER.thread_id` is populated only after the message window exists, and cleared unconditionally after the message loop exits. `shutdown` takes the id out of the mutex before posting, so the only remaining danger is a caller observing the thread id before `shutdown` took it, or a leftover value from a crashed process. The struct's single-lock design keeps the publish/unpublish sequences mutually exclusive.

**`FindWindowExW` finding a dying instance's window.** This is exactly why `shutdown` posts `WM_QUIT`, then joins, then clears the handler. The `run` loop clears `RECEIVER.thread_id` *after* the loop exits and then calls `DestroyWindow`. Once the window is destroyed, subsequent `FindWindowExW` calls cannot match it. Without the join, a newly launched process could observe the window still existing and route its signal to the dead process.

**`post` returning the wrong pid.** A frequent source of confusion is assuming `Ok(pid)` is the pid of the sending process. `ipc::post` returns the **listener's** pid, obtained through `GetWindowThreadProcessId` immediately before posting. This is deliberate: the CLI prints that pid so users can identify which running instance handled the reload. If the logged pid looks unexpected, confirm that the matching `FindWindowExF` class search matched the intended instance — class-name collisions across copies of the program can make the "found" window belong to an older survivor.

**`post` failing mid-flight.** Even when `owner()` succeeds, the window can vanish between that lookup and the second `FindWindowExW` immediately before `PostMessageW`. In that case `post` returns `Err("слушатель умер, пока мы ему писали (pid {listener_pid})")` rather than crashing on a null window — useful when diagnosing a race between `Shutdown` and a concurrent `Reload`/`Pause`.

**Error propagation to the CLI.** Every error path in `ipc.rs` returns `Result<String, _>` shapes, so the CLI can print a single human-readable line. `post` returns `Result<u32, String>` with the success payload being the listener pid; `shutdown` returns `()` because its failures are best reported by the caller's subsequent observation that the window is gone. The comment on `post` states the rationale: the error text goes to the user, who needs to know why nothing was applied.

**Shutdown vs. spawn race in the receiver.** If `shutdown` runs while `run` is still constructing the window, the `quit` flag prevents the thread from entering the loop forever: `run` checks `state.quit` after `CreateWindowExW`, destroys the window, clears `IDS`, and returns. Meanwhile `shutdown.join()` completes because the thread has exited. The single-lock `RECEIVER` makes this sequence deterministic.

**Section sources**
- [instance.rs:31-84](file://crates/win/src/instance.rs#L31-L84)
- [ipc.rs:130-375](file://crates/win/src/ipc.rs#L130-L375)
- [main.rs:364-490](file://crates/app/src/main.rs#L364-L490)
- [main.rs:541-588](file://crates/app/src/main.rs#L541-L588)

## Conclusion

`instance.rs` and `ipc.rs` form a minimal, robust pair of primitives for single-instance enforcement and one-way signaling on Windows:

- `instance.rs` reduces the multi-hook conflict to a single `CreateMutexW` call plus a `CloseHandle` in `Drop`, with `ERROR_ALREADY_EXISTS` collapsed into the same error shape as any other Win32 failure — the right abstraction for a CLI that only needs to say "cannot listen".
- `ipc.rs` chooses a message-only window over named events or file watching for precisely the reasons the module comment lists: exact targeting, data-carrying capability (pid in `lParam`), and no ambiguity between intentional and accidental saves. Its state is managed through five carefully scoped statics, including the single-lock `RECEIVER` struct that pairs `thread_id` with a `quit` flag so `shutdown` never races `run` into a permanent `join` wait.
- `spawn` refuses to leave partial state on thread-spawn failure, resetting both `WORKER` and `HANDLER`. `shutdown` sequences `PostThreadMessageW` → `join` → clear so the window genuinely disappears before the next process probes, and `run` publishes the thread id last so no `PostThreadMessageW` reaches a queue that does not exist yet.
- `ipc::post` now returns `Result<u32, String>` where success carries the **listener's** pid obtained via `GetWindowThreadProcessId`, so callers surface the exact address they reached rather than their own pid — a distinction the doc comment calls out because mixing the two costs lost time when diagnosing which listener handled a reload. The duplicate `FindWindowExF` (in `owner()` and again inside `post`) makes the race between the two windows explicit rather than a silent crash.
- The expanded `Signal` enum now covers `Reload`, `Takeover`, `Pause` and `Resume`, all registered through the same `RegisterWindowMessageW` mechanism and mapped through the fixed-order `ALL`/`IDS` table. `Pause`/`Resume` are used by the Tauri settings window to mute recoding while hotkey recording is happening.
- The takeover path in `main.rs` layers policy on top of these primitives: polite `Signal::Takeover` + polling, an `owner()` check that refuses to kill a different process's listener (protecting the actual winner in a race), and `process::terminate` as the bounded fallback.
- The class name `QEX.Switch.listener` and the four message names `QEX.Switch.reload`, `QEX.Switch.takeover`, `QEX.Switch.pause`, `QEX.Switch.resume` are the inter-process protocol surface; the comment on `CLASS` correctly marks a name change as a coordinated rebuild of every assembly.

The resulting behavior is what users expect: editing the config applies without opening a tray icon, a second launch yields the first back instead of hiding its keys, and the settings window can record hotkeys without its own synthetic keystrokes breaking the recording.

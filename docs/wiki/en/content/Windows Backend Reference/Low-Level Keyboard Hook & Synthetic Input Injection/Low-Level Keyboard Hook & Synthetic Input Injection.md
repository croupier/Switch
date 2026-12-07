# Low-Level Keyboard Hook & Synthetic Input Injection

<cite>
**Referenced Files in This Document**   
- [hook.rs](file://crates/win/src/hook.rs)
- [inject.rs](file://crates/win/src/inject.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [vk.rs](file://crates/win/src/vk.rs)
- [Cargo.toml](file://crates/win/Cargo.toml)
- [input.rs](file://crates/core/src/input.rs)
- [record.rs](file://crates/core/src/record.rs)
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
This document explains the Windows subsystem behind two cooperating pieces:
- A global low-level keyboard hook that observes every keystroke across applications.
- A synthetic input helper that presses and releases keys so hotkey actions can be executed without a physical user touching the same key combination.

The design intentionally separates concerns: `hook.rs` translates Windows messages into process-wide events, while `inject.rs` synthesizes keystrokes through Windows APIs and manages timing between real user input and synthetic injection.

## Project Structure
At package level, this documentation focuses on three cooperating source files and their cross-cutting interfaces:

- `crates/win/src/hook.rs` — installs a `WH_KEYBOARD_LL` hook, runs its own message loop thread, and dispatches decoded key events to the registered handler.
- `crates/win/src/inject.rs` — synthesizes keystrokes via `SendInput`, waits for real modifiers to release, and forces release when needed.
- `crates/win/src/vk.rs` — maps platform-independent `PhysicalKey` values to Windows virtual-key codes and back.
- `crates/core/src/input.rs` — defines the platform-agnostic event shape, control decision, error type, and backend trait.
- `crates/win/src/lib.rs` — wires `KeyboardHook` into `WindowsBackend` and exposes `stop_listen`.
- `crates/core/src/record.rs` — shows how the recording workflow stops the listening thread by sending a `WM_QUIT` message from another thread.

```mermaid
graph TB
    App["Application Recorder"]
    Backend["WindowsBackend"]
    Hook["KeyboardHook<br/>Message Loop Thread"]
    WinAPI["Windows API<br/>WH_KEYBOARD_LL / SendInput"]
    VK["VK Mapper"]
    Core["Core Types<br/>KeyEvent, Control, BackendError"]

    App -->|"stop_listen"| Backend
    App -->|"listen(handler)"| Backend
    Backend -->|"delegates"| Hook
    Hook -->|"SetWindowsHookExW, GetMessageW"| WinAPI
    Hook -->|"Decode event"| VK
    Hook -->|"Dispatch KeyEvent"| Core
    Backend -->|"inject()"| Inject["Synthetic Input"]
    Inject -->|"SendInput, MapVirtualKeyW"| WinAPI
    Inject --> "Decode PhysicalKey"
    Inject --> Core
```

**Diagram sources**
- [hook.rs:1-206](file://crates/win/src/hook.rs#L1-L206)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [record.rs:97-148](file://crates/core/src/record.rs#L97-L148)

**Section sources**
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [hook.rs:1-206](file://crates/win/src/hook.rs#L1-L206)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Core Components
- **Low-level keyboard backend**: `KeyboardHook` is created by callers and implements `InputBackend::listen`, which stores the handler in static state, installs the hook, and blocks on a Windows message pump.
- **Static hook ownership**: `HANDLER` holds exactly one event handler per process through `Mutex<Option<EventHandler>>`. The comment in the source states that the hook callback must be a free function; putting the handler in static storage also limits the process to a single hook instance.
- **Thread lifecycle ownership**: `HOOK_THREAD` stores the owning thread id using `AtomicU32`. This lets `quit()` target the exact message-loop thread with `PostThreadMessageW(WM_QUIT)` even when the caller lives elsewhere.
- **Event pipeline**: `dispatch` acquires `HANDLER`, returns `Control::Pass` if the lock is poisoned or no handler is stored, releases the guard before running any rule engine, then calls the handler under its own inner mutex.
- **Callback implementation**: `hook_proc` is an `extern "system"` function invoked at `HC_ACTION`. It casts `lparam` to `KBDLLHOOKSTRUCT`, decodes the key through `vk::decode`, creates `KeyEvent`, branches on `Control::{Pass, Consume, Stop}`, and otherwise forwards the event through `CallNextHookEx`.
- **Synthetic input**: `send_keys` converts `PhysicalKey` values to `VK` and scan codes, builds `KEYBD_INPUT`, and validates `SendInput`’s returned count, returning `BackendError::Inject` on mismatch.
- **Modifier cleanup**: `wait_for_release` polls `GetAsyncKeyState` until the requested keys are released or a deadline expires. `held_keys` filters only those whose high bit is set. `force_release` synthesizes key-up for still-held modifier keys so subsequent synthetic `Ctrl+C` is not interpreted as `Ctrl+Shift+C`.

**Section sources**
- [hook.rs:1-206](file://crates/win/src/hook.rs#L1-L206)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

## Architecture Overview
The system composes four layers:

1. **Caller layer** such as the recording utility invokes `WindowsBackend::listen` or `inject`.
2. **Backend wiring layer** passes work to `KeyboardHook` and `inject::send_keys`.
3. **Platform layer** owns Windows hooks, messages, and `SendInput`.
4. **Core layer** supplies event types, control decisions, and errors.

```mermaid
sequenceDiagram
    participant Caller as "Caller Thread"
    participant Backend as "WindowsBackend"
    participant Hook as "KeyboardHook"
    participant HookThread as "Hook Message Loop Thread"
    participant Win as "Windows OS"
    participant Injector as "inject.rs"

    Caller->>Backend: "listen(handler)"
    Backend->>Hook: "listen(handler)"
    Hook->>Win: "SetWindowsHookExW(WH_KEYBOARD_LL)"
    Win-->>Hook: "hook handle"
    Hook->>HookThread: "Store current thread id"
    HookThread->>Win: "GetMessageW loop"
    Win-->>HookThread: "Keyboard message"
    HookThread->>Hook: "hook_proc(HC_ACTION, ...)"
    HookThread->>Hook: "dispatch(KeyEvent)"
    Hook-->>HookThread: "Control"
    HookThread->>Win: "Pass / Consume / Stop"
    Caller->>Backend: "inject(keys, down)"
    Backend->>Injector: "send_keys"
    Injector->>Win: "SendInput"
    Win-->>Injector: "number of inputs accepted"
```

**Diagram sources**
- [hook.rs:1-206](file://crates/win/src/hook.rs#L1-L206)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)

## Detailed Component Analysis

### Why WH_KEYBOARD_LL Was Chosen Over RegisterHotKey
The module header comment explains the rationale directly. Compared with `RegisterHotKey`, `WH_KEYBOARD_LL`:
- Distinguishes left and right modifier keys instead of treating them indistinguishably.
- Supports behaviors beyond fixed hotkeys, including detection related to double-tap style workflows.
- Delivers events outside a specific window procedure because the hook operates globally rather than being attached to a single window’s message queue.

A simpler hotkey registration cannot express enough about physical key identity, side discrimination, or arbitrary application-wide observation.

**Section sources**
- [hook.rs:1-4](file://crates/win/src/hook.rs#L1-L4)

### KeyboardHook State Model
`KeyboardHook` is a unit struct; all persistent state lives in two module-level statics:

- `HANDLER` is a `Mutex<Option<EventHandler>>`. It exists because the native hook callback cannot capture closures. Making it a single static also means one hook owner per process.
- `HOOK_THREAD` is an `AtomicU32` initialized to `0`. It records the id of the thread executing the `GetMessageW` loop so `quit()` can deliver `WM_QUIT` from any other thread.

```mermaid
classDiagram
    class KeyboardHook {
        +new() KeyboardHook
        +listen(on_event) Result
    }
    class HandlerStorage {
        -handler : Mutex~Option~EventHandler~~
        -threadId : AtomicU32
        +get_handler() Option~EventHandler~
        +set_thread_id(id) void
        +quit_message() void
    }
    KeyboardHook --> HandlerStorage : "uses static storage"
```

**Diagram sources**
- [hook.rs:23-55](file://crates/win/src/hook.rs#L23-L55)

### Listening Lifecycle and Global Installation
`listen` performs four steps:

1. Acquire `HANDLER` and replace its contents with the new `EventHandler`. If the previous lock was poisoned, the `expect` inside `listen` panics rather than continuing silently.
2. Call `pump_messages()`. On failure or success, it clears the stored handler back to `None` unless poisoning prevents acquisition.
3. Install `WH_KEYBOARD_LL` with thread id `0`. A null thread id requests a global hook rather than one tied to a calling thread.
4. Store the current thread id, remember the install moment in `PUMP_FROM`, and block on `GetMessageW`, translating and dispatching each message. A return of `0` (a `WM_QUIT` sitting in the queue) ends the loop normally; a negative return is recorded as a real failure (`PUMP_EXIT = 2`, Win32 code in `PUMP_ERR`) and turns into `BackendError::Listen`. Both paths unhook and reset the stored thread id to zero.

```mermaid
flowchart TD
    StartListen["listen(handler)"]
    StoreHandler["Acquire HANDLER and store handler"]
    PumpStart["pump_messages()"]
    GetModule["GetModuleHandleW"]
    InstallHook["SetWindowsHookExW(WH_KEYBOARD_LL,<br/>hook_proc,module,threadId=0)"]
    StoreThreadId["Store current thread id in HOOK_THREAD"]
    GetMessage["GetMessageW(&msg)"]
    ShouldExit{"return <= 0?"}
    Translate["TranslateMessage(&msg)"]
    Dispatch["DispatchMessageW(&msg)"]
    Unhook["UnhookWindowsHookEx(hook)"]
    ResetThreadId["Store 0 in HOOK_THREAD"]
    End["Return result to listen"]

    StartListen --> StoreHandler
    StoreHandler --> PumpStart
    PumpStart --> GetModule
    GetModule --> InstallHook
    InstallHook --> StoreThreadId
    StoreThreadId --> GetMessage
    GetMessage --> ShouldExit
    ShouldExit -->|No| Translate
    Translate --> Dispatch
    Dispatch --> GetMessage
    ShouldExit -->|Yes| Unhook
    Unhook --> ResetThreadId
    ResetThreadId --> End
```

**Diagram sources**
- [hook.rs:57-164](file://crates/win/src/hook.rs#L57-L164)

**Section sources**
- [hook.rs:25-164](file://crates/win/src/hook.rs#L25-L164)

### dispatch and Lock Strategy
`dispatch(event)` implements a deliberate locking strategy:

- Attempt to acquire `HANDLER`. If the mutex is poisoned, return `Control::Pass` immediately.
- If the stored handler is `None`, also return `Control::Pass`.
- Drop the outer guard before acquiring the handler’s inner `Mutex`.
- Call the inner handler; if that lock cannot be acquired, fall back to `Control::Pass`.

This keeps the expensive rule engine out of `handle`-holding critical sections. While the rule engine executes, only the handler’s own mutex may block other callers; the native hook does not retain the static `HANDLER` lock during rule evaluation.

```mermaid
flowchart TD
    Entry["dispatch(event)"]
    Acquire["Acquire HANDLER mutex"]
    Poisoned{"Lock poisoned?"}
    NoneStored{"Handler absent?"}
    ReleaseOuter["Release outer guard"]
    Inner["Acquire inner handler mutex"]
    CallHandler["Call on_event(event)"]
    InnerFailed{"Inner lock failed?"}
    Pass["Return Control::Pass"]
    ReturnResult["Return handler result"]

    Entry --> Acquire
    Acquire --> Poisoned
    Poisoned -->|Yes| Pass
    Poisoned -->|No| NoneStored
    NoneStored -->|Yes| Pass
    NoneStored -->|No| ReleaseOuter
    ReleaseOuter --> Inner
    Inner --> CallHandler
    CallHandler --> ReturnResult
    Inner --> InnerFailed
    InnerFailed -->|Yes| Pass
```

**Diagram sources**
- [hook.rs:166-180](file://crates/win/src/hook.rs#L166-L180)

**Section sources**
- [hook.rs:166-180](file://crates/win/src/hook.rs#L166-L180)
- [input.rs:19-27](file://crates/core/src/input.rs#L19-L27)

### hook_proc Callback Details
`hook_proc(code, wparam, lparam)` is marked `unsafe extern "system"` because the C-like Windows ABI requires a C-compatible function pointer. Its behavior at `HC_ACTION`:

1. Cast `lparam` to a `KBDLLHOOKSTRUCT` reference.
2. Decode the raw virtual code into `PhysicalKey` using `vk::decode`.
3. Build a `KeyEvent`:
   - `down` is true when `LLKHF_UP` is NOT set.
   - `injected` reflects whether `LLKHF_INJECTED` was present.
   - `at_ms` comes from the core clock wrapper `now_ms()`.
4. Branch on the `Control` value returned by `dispatch`:
   - `Pass` falls through.
   - `Consume` returns `LRESULT(1)`, hiding the event from later targets.
   - `Stop` additionally posts `WM_QUIT` to terminate the hook thread and also returns `LRESULT(1)`.
5. Otherwise, forward the event to the next hook with `CallNextHookEx(None, ...)`.

```mermaid
flowchart TD
    Entry["hook_proc(code, wparam, lparam)"]
    CheckAction{"code == HC_ACTION?"}
    ReadStruct["Read KBDLLHOOKSTRUCT"]
    Decode["vk::decode(vkCode, extended)"]
    DecodeNone{"Decoded?"}
    Build["Build KeyEvent"]
    Dispatch["dispatch(event)"]
    Decision{"Control"}
    Pass["Fall through"]
    Consume["Return LRESULT(1)<br/>event hidden"]
    Stop["PostQuitMessage(0)<br/>Return LRESULT(1)"]
    Forward["CallNextHookEx(None, ...)"]

    Entry --> CheckAction
    CheckAction -->|Yes| ReadStruct
    CheckAction -->|No| Forward
    ReadStruct --> Decode
    Decode --> DecodeNone
    DecodeNone -->|No| Forward
    DecodeNone -->|Yes| Build
    Build --> Dispatch
    Dispatch --> Decision
    Decision -->|Pass| Forward
    Decision -->|Consume| Consume
    Decision -->|Stop| Stop
```

**Diagram sources**
- [hook.rs:182-206](file://crates/win/src/hook.rs#L182-L206)
- [vk.rs:42-64](file://crates/win/src/vk.rs#L42-L64)
- [input.rs:8-27](file://crates/core/src/input.rs#L8-L27)

**Section sources**
- [hook.rs:182-206](file://crates/win/src/hook.rs#L182-L206)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

### quit and Message-Pump Termination
`quit()` reads `HOOK_THREAD` and, when nonzero, posts `WM_QUIT` to that thread through `PostThreadMessageW`. Inside the loop, `GetMessageW` eventually returns `0`, causing the loop to exit, `UnhookWindowsHookEx` to run, and the thread id to reset to zero. The call is safe when nothing is hooked because the stored id will be `0`.

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Running : "listen starts"
    Running --> QuitSent : "quit() posts WM_QUIT"
    Running --> Idle : "GetMessageW returns <= 0,<br/>unhook, reset thread id"
    QuitSent --> Running : "WM_QUIT delivered to hook thread"
    Idle --> Stopped : "HOOK_THREAD is 0,<br/>no-op"
    Running --> Stopped : "Unhook completes,<br/>thread dies"
```

**Diagram sources**
- [hook.rs:27-76](file://crates/win/src/hook.rs#L27-L76)
- [lib.rs:47-54](file://crates/win/src/lib.rs#L47-L54)

**Section sources**
- [hook.rs:27-76](file://crates/win/src/hook.rs#L27-L76)
- [record.rs:97-148](file://crates/core/src/record.rs#L97-L148)

### send_keys and SendInput Validation
`send_keys(keys, down)`:

- Converts each `PhysicalKey` to a `(vk_code, extended)` pair through `vk::encode`. Unknown keys yield `BackendError::UnknownKey`.
- Obtains a scan code via `MapVirtualKeyW(vk, MAPVK_VK_TO_VSC)`.
- Sets `KEYEVENTF_EXTENDEDKEY` when appropriate and `KEYEVENTF_KEYUP` when releasing.
- Pushes an `INPUT` entry with `INPUT_KEYBOARD` and the constructed `KEYBDINPUT`.
- Calls `SendInput` with the size of one `INPUT`.
- Compares the returned accepted count against the number built. Mismatch returns `BackendError::Inject` carrying the actual and expected counts.

Validation matters because a partial `SendInput` would leave some keys pressed while others are released, creating inconsistent modifier state for the next action.

**Section sources**
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)
- [vk.rs:101-136](file://crates/win/src/vk.rs#L101-L136)

### wait_for_release, held_keys, and force_release
These three functions coordinate timing between real user behavior and injected actions:

- `wait_for_release(keys, timeout)`:
  - Computes a deadline from `Instant::now() + timeout`.
  - Repeatedly queries `held_keys(keys)`.
  - Returns immediately when all requested keys have been released or when the deadline has passed.
  - Sleeps ten milliseconds between polls.
  - Returns the subset of keys still held after timeout.

- `held_keys(keys)`:
  - Encodes each requested key through `vk::encode`.
  - Reads `GetAsyncKeyState` and inspects the high bit `0x8000`.
  - Returns only keys whose high bit is set.
  - Consumed keystrokes do not appear here because they were hidden by `Control::Consume`; this matches the goal of releasing only what could affect future synthetic input.

- `force_release(keys)`:
  - Calls `held_keys` and returns early when none remain.
  - Synthesizes `KEYEVENTF_KEYUP` through `send_keys(&held, false)`.
  - Returns the display names of actually released keys for journal reporting.

```mermaid
flowchart TD
    Start["wait_for_release(keys, timeout)"]
    Deadline["deadline = now() + timeout"]
    LoopStart["Compute deadline and poll held_keys"]
    Poll["held_keys(keys)"]
    Encode["Encode requested keys"]
    Async["GetAsyncKeyState(key)"]
    HighBit{"High bit set?"}
    EmptyOrTimeout{"Empty or deadline reached?"}
    Sleep["sleep(10 ms)"]
    ReturnHeld["Return remaining held keys"]

    Start --> Deadline
    Deadline --> LoopStart
    LoopStart --> Poll
    Poll --> Encode
    Encode --> Async
    Async --> HighBit
    HighBit -->|Yes| Keep["Keep key"]
    HighBit -->|No| Drop["Drop key"]
    Keep --> EmptyOrTimeout
    Drop --> EmptyOrTimeout
    EmptyOrTimeout -->|No| Sleep
    Sleep --> LoopStart
    EmptyOrTimeout -->|Yes| ReturnHeld
```

**Diagram sources**
- [inject.rs:61-108](file://crates/win/src/inject.rs#L61-L108)
- [vk.rs:101-136](file://crates/win/src/vk.rs#L101-L136)

**Section sources**
- [inject.rs:61-108](file://crates/win/src/inject.rs#L61-L108)

### Integration Through WindowsBackend
`WindowsBackend` wraps `KeyboardHook` for `listen` and delegates `inject` to `inject::send_keys`. It also exposes `stop_listen`, which simply calls `hook::quit`. That design allows the recorder to trigger `WM_QUIT` without holding a `WindowsBackend` instance, relying on the static `HOOK_THREAD` value.

```mermaid
sequenceDiagram
    participant Record as "Recorder"
    participant Backend as "WindowsBackend"
    participant Hook as "KeyboardHook"
    participant Inject as "inject"
    participant Win as "Windows API"

    Record->>Backend: "listen(handler)"
    Backend->>Hook: "listen(handler)"
    Record->>Backend: "inject(keys, true)"
    Backend->>Inject: "send_keys(keys, true)"
    Inject->>Win: "SendInput"
    Win-->>Inject: "accepted count"
    Record->>Backend: "stop_listen()"
    Backend->>Hook: "quit()"
```

**Diagram sources**
- [lib.rs:21-45](file://crates/win/src/lib.rs#L21-L45)
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)
- [hook.rs:49-66](file://crates/win/src/hook.rs#L49-L66)

**Section sources**
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Dependency Analysis
This subsystem depends on three major surfaces:

- **Core types**: `KeyEvent`, `Control`, `BackendError`, `InputBackend`, `EventHandler`, and `now_ms`.
- **Platform mapping**: `vk.rs` defines virtual-key constants and bidirectional conversion logic.
- **Win crate dependencies**: `switch-core`, `thiserror`, and `windows`.

```mermaid
graph LR
    Core["switch-core<br/>input.rs"]
    Hook["hook.rs"]
    Inject["inject.rs"]
    VK["vk.rs"]
    Lib["win/src/lib.rs"]
    WinPkg["win/Cargo.toml"]

    Core --> Hook
    Core --> Inject
    Core --> Lib
    VK --> Hook
    VK --> Inject
    WinPkg --> Lib
    Lib --> Hook
    Lib --> Inject
```

**Diagram sources**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [hook.rs:1-206](file://crates/win/src/hook.rs#L1-L206)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)

**Section sources**
- [Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

## Performance Considerations
- **Hook cost vs rule cost**: The static `HANDLER` mutex is deliberately released before the user-provided handler runs. This prevents a slow pattern engine from blocking subsequent Windows hook deliveries.
- **Message pump overhead**: Every keyboard message goes through `GetMessageW → TranslateMessage → DispatchMessageW`. For pure observation, keep handlers fast. Only heavy analysis should move off the main processing path.
- **Busy-wait polling**: `wait_for_release` sleeps ten milliseconds per iteration. Increasing polling granularity lowers CPU usage but increases latency; ten milliseconds balances responsiveness and overhead well for modifier synchronization.
- **Global hook scope**: A null-thread `SetWindowsHookExW` global hook is efficient but applies across processes. Avoid storing large per-event allocations in the fast path.
- **Injected input validation**: Checking `SendInput` return length guards against partially applied modifier state more than it affects normal throughput, because failures short-circuit before additional injections occur.

[No sources needed since this section provides general guidance based on the analyzed behavior]

## Troubleshooting Guide

### Hook Appears Installed but Produces No Keystrokes
Symptoms include `listen` succeeding while rules never fire, especially when the hook seems to exist.

Likely causes:
- Permission-restricted context where `SetWindowsHookExW` silently fails.
- A non-zero message-loop result caused by malformed messages or invalid `DispatchMessageW` routing.
- The hook was installed but the current thread id was never updated because installation failed earlier.

Recommended checks:
- Verify `BackendError::Listen` is propagated rather than ignored.
- Confirm that `pump_messages` continues looping only on `GetMessageW` results greater than zero.
- Confirm the process that owns `HOOK_THREAD` is the same as the one receiving messages.

**Section sources**
- [hook.rs:116-164](file://crates/win/src/hook.rs#L116-L164)

### ignore_injected Does Not Prevent Self-Fire Loops When Injection Path Is Misused
Even though `KeyEvent::injected` is populated from `LLKHF_INJECTED`, ignoring injected keystrokes does not prevent misconfigured loops when the injector sends keys through a different path or when callers treat synthetic events incorrectly.

Mitigations:
- Validate that `vk::encode` can map every supplied `PhysicalKey` before synthesis.
- Always use `force_release` to clear modifier state before requesting synthetic `Ctrl+C`.
- Treat `SendInput` mismatches as fatal and abort further injection for that attempt.
- Avoid sending the same modifiers used by active hotkeys through the injector while those modifiers remain physically pressed.

**Section sources**
- [hook.rs:182-206](file://crates/win/src/hook.rs#L182-L206)
- [inject.rs:17-108](file://crates/win/src/inject.rs#L17-L108)
- [input.rs:8-41](file://crates/core/src/input.rs#L8-L41)

### Stuck Message Pump When Quit Never Reaches the Hook Thread
If `listen` appears to block forever, the most common cause is a missing `WM_QUIT`. Because `GetMessageW` only wakes the thread for posted messages or window messages, a recording workflow without an explicit stop will hang permanently.

Checks:
- Ensure `stop_listen` is called whenever the recorder finishes, times out, or cancels.
- Confirm `HOOK_THREAD` is nonzero before posting `WM_QUIT`.
- Inspect whether `Stop` was ever returned by the handler; `Stop` posts `WM_QUIT` internally and also hides the event.
- Verify `UnhookWindowsHookEx` always runs before resetting `HOOK_THREAD` to zero, so repeated quits do not assume a nonexistent thread.

**Section sources**
- [hook.rs:27-76](file://crates/win/src/hook.rs#L27-L76)
- [record.rs:97-148](file://crates/core/src/record.rs#L97-L148)
- [lib.rs:47-54](file://crates/win/src/lib.rs#L47-L54)

## Conclusion
The hook subsystem uses a globally installed low-level keyboard hook because ordinary hotkey registration cannot distinguish left and right modifiers, cannot express advanced tap-based behaviors, and delivers events only inside a window procedure. A dedicated message-loop thread owns the hook, stores its thread id atomically, and terminates cleanly when `WM_QUIT` arrives.

The handler avoids holding a static lock during expensive rule evaluation, while the inject subsystem carefully encodes virtual keys and scan codes, validates `SendInput`, and reconciles real modifier state before synthetic injection. Together these choices produce a predictable, observable, and controllable bridge between real keystrokes and automated application actions.

[No sources needed since this section summarizes without analyzing additional files]

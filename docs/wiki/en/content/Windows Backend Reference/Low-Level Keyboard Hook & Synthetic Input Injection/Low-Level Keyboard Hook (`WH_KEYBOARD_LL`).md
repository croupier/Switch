# Low-Level Keyboard Hook (`WH_KEYBOARD_LL`)

<cite>
**Referenced Files in This Document**
- [hook.rs](file://crates/win/src/hook.rs)
- [input.rs](file://crates/core/src/input.rs)
- [vk.rs](file://crates/win/src/vk.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [journal.rs](file://crates/core/src/journal.rs)
- [inject.rs](file://crates/win/src/inject.rs)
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

This document explains the low-level keyboard hook subsystem that powers keystroke interception on Windows. It focuses on a single module, `crates/win/src/hook.rs`, and the supporting types it depends on. The goal is to make the design decisions visible: why a global low-level hook was chosen over the classic `RegisterHotKey` API, how process-wide ownership is enforced through static state, how the message-loop thread is coordinated across threads, and how the critical section is sized so that the hot path never blocks on the rule engine.

The reader does not need prior Windows expertise. Where OS-specific concepts appear (hooks, message loops, thread messages), they are explained inline as they matter to the Rust implementation.

## Project Structure

The subsystem lives in the `win` crate, which provides the Windows implementation of the platform-agnostic `InputBackend` trait defined in `switch_core`. The relevant files form a small graph:

- `crates/win/src/hook.rs` — the `KeyboardHook` backend and its statics (`HANDLER`, `HOOK_THREAD`), the `listen`, `quit`, `pump_messages`, `dispatch`, and `hook_proc` entry points.
- `crates/core/src/input.rs` — the `KeyEvent`, `Control`, `EventHandler`, `BackendError`, `InputBackend` trait, and the monotonic-clock helper `now_ms()`.
- `crates/win/src/vk.rs` — conversion between physical key names (left/right-aware) and Windows virtual-key codes.
- `crates/win/src/lib.rs` — re-exports `KeyboardHook` and wraps it in `WindowsBackend`, plus the `stop_listen()` convenience that forwards to `hook::quit()`.
- `crates/core/src/engine.rs` — the expensive rule-matching engine invoked by the handler; this is what the hook deliberately keeps out of the critical section.
- `crates/core/src/journal.rs` — event logging used to record errors such as `BackendError::Listen`.
- `crates/win/src/inject.rs` — synthetic-input path via `SendInput`; consumed keystrokes intentionally do not reach this path.

```mermaid
graph TB
    subgraph "Win Crate"
        WIN_LIB["win/src/lib.rs<br/>WindowsBackend"]
        HOOK["win/src/hook.rs<br/>KeyboardHook, HANDLER, HOOK_THREAD"]
        VK["win/src/vk.rs<br/>decode / encode"]
        INJECT["win/src/inject.rs<br/>SendInput"]
    end

    subgraph "Core Crate"
        INPUT["core/src/input.rs<br/>KeyEvent, Control, EventHandler,<br/>BackendError, InputBackend"]
        ENGINE["core/src/engine.rs<br/>Engine, Rule, Outcome"]
        JOURNAL["core/src/journal.rs<br/>Journal"]
    end

    WIN_LIB --> HOOK
    WIN_LIB --> INJECT
    HOOK --> INPUT
    HOOK --> VK
    INPUT --> ENGINE
    JOURNAL --> HOOK
    INJECT --> VK
```

**Diagram sources**
- [hook.rs:1-162](file://crates/win/src/hook.rs#L1-L162)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [engine.rs:8-197](file://crates/core/src/engine.rs#L8-L197)
- [journal.rs:38-124](file://crates/core/src/journal.rs#L38-L124)
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)

**Section sources**
- [hook.rs:1-162](file://crates/win/src/hook.rs#L1-L162)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)

## Core Components

### `KeyboardHook` — a zero-sized handle

`KeyboardHook` is declared with `#[derive(Default)]` and contains no fields. Its only responsibility is to implement `InputBackend::listen`. Being a unit-type handle makes it trivially constructible and cloneable without owning any native resources; the real work — the global hook and the message loop — happens behind the two process-wide statics.

### Ownership statics

Two statics control the lifecycle of the hook:

| Static | Type | Purpose | Ownership Semantics |
|---|---|---|---|
| `HANDLER` | `Mutex<Option<EventHandler>>` | Holds exactly one user-provided event callback | Enforces at most one active handler (and therefore one hook) per process; initialization is `None` |
| `HOOK_THREAD` | `AtomicU32` | Thread id of the message-loop thread | Read/write from any thread via atomic operations; `0` means "no active hook" |

Because `HANDLER` is a `Mutex<Option<...>>`, the first `listen()` call overwrites whatever was there before — including a dangling value left by a prior termination. This guarantees the singleton property.

### `KeyEvent`, `Control`, `EventHandler`, `BackendError`

These live in `switch_core` and are shared between the platform layers and the rule engine:

- `KeyEvent { key, down, injected, at_ms }` — raw keystroke metadata. `injected` flags events that came from synthetic input (`SendInput`).
- `Control { Pass, Consume, Stop }` — the three outcomes a handler can return.
- `EventHandler = Arc<Mutex<dyn FnMut(KeyEvent) -> Control + Send>>` — an owned, cross-thread callable closure returning `Control`.
- `BackendError` — the error type for `InputBackend`; `Listen(String)` carries a Win32 error string when subscription fails.

`now_ms()` returns monotonic milliseconds since process start, derived from a lazily-initialized `Instant`.

**Section sources**
- [hook.rs:141-162](file://crates/win/src/hook.rs#L141-L162)
- [input.rs:8-59](file://crates/core/src/input.rs#L8-L59)

## Architecture Overview

The subsystem consists of four cooperating pieces: the OS installs a low-level keyboard hook on top of every application's message queue, the hook procedure decodes the payload into a `KeyEvent`, `dispatch` routes it to the user-supplied handler (the `Engine`), and the handler replies with a `Control` that decides whether the key is hidden, forwarded, or used to shut the hook thread down.

```mermaid
sequenceDiagram
    participant OS as "Windows Message Queue"
    participant Hook as "hook_proc (C ABI)"
    participant Dispatch as "dispatch (static mutex)"
    participant Engine as "Engine::on_key (rule match)"
    participant Pump as "pump_messages (GetMessageW loop)"

    OS->>Hook: WH_KEYBOARD_LL notification
    Hook->>Hook: vk::decode(vkCode, LLKHF_EXTENDED)
    alt decode returns None
        Hook->>OS: CallNextHookEx
    else decode returns KeyEvent
        Hook->>Dispatch: dispatch(event)
        Dispatch->>Engine: on_event(event)
        Engine-->>Dispatch: Control
        opt Control == Consume
            Dispatch-->>Hook: LRESULT(1)
            Hook->>OS: CallNextHookEx suppressed
        opt Control == Stop
            Dispatch-->>Hook: LRESULT(1)
            Hook->>OS: PostQuitMessage(0)
            Hook->>OS: CallNextHookEx suppressed
        end
        opt Control == Pass
            Hook->>OS: CallNextHookEx
        end
    end
    Pump->>OS: GetMessageW
    OS-->>Pump: MSG or 0 (WM_QUIT)
    opt got <= 0
        Pump->>OS: UnhookWindowsHookEx
        Pump-->>Pump: HOOK_THREAD = 0
    end
```

**Diagram sources**
- [hook.rs:73-162](file://crates/win/src/hook.rs#L73-L162)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)

## Detailed Component Analysis

### `WH_KEYBOARD_LL` rationale

The module comment documents the core reason the low-level hook was chosen. `RegisterHotKey` cannot distinguish left versus right modifiers, cannot express double-tap behavior, and delivers events only inside a window procedure. In contrast, `WH_KEYBOARD_LL` fires synchronously in the calling process's message loop, giving full visibility into left/right modifier keys (which arrive as different virtual-key codes) and enabling both double-tap detection and global consumption of keystrokes.

**Section sources**
- [hook.rs:1-15](file://crates/win/src/hook.rs#L1-L15)

### The `KeyboardHook` struct and `InputBackend::listen`

`KeyboardHook` implements `InputBackend::listen` in four steps:

1. Take the `HANDLER` lock and write `Some(on_event)` — this atomically replaces any previous handler, guaranteeing a single hook per process.
2. Call `pump_messages()` on the current thread. This call blocks until the hook is terminated.
3. After return, acquire the `HANDLER` lock again and set it back to `None`.
4. Return the underlying `Result` from `pump_messages`.

Note the ordering nuance: if `pump_messages` panics, step 3 never runs and `HANDLER` stays `Some(...)`. On every non-panic path — whether `pump_messages` returns `Ok` or `Err` — the cleanup runs, because it sits in `listen()` after the call. A poisoned `HANDLER` mutex is the only case that leaves the stale handler in place, which is why the reset is written as `if let Ok(mut guard)`.

**Section sources**
- [hook.rs:43-61](file://crates/win/src/hook.rs#L43-L61)

### Listening priority: `raise_priority()`

The listener thread (`tap`) spends most of its lifetime blocked in `GetMessageW` and consumes no CPU — the 2026-12-08 stand measured 0 s of CPU over 8.5 h of uptime. Under a hard RAM shortage that costs the hook: the memory balancer trims the process working set, code pages drop back to the paging file, and the first keystroke turns into a series of hard faults. A `WH_KEYBOARD_LL` callback has to return within `LowLevelHooksTimeout`; if it does not, Windows **removes the hook silently**. From the outside this looks like "the program stopped reacting to keys": the tray icon is alive, while keys reach neither the single hotkey, nor the double tap, nor the Caps Lock layout switch, because all of them sit on one hook.

The countermeasure is `switch_win::hook::raise_priority()` ([hook.rs:89-143](file://crates/win/src/hook.rs#L89-L143)), called by the `tap` thread right before `backend.listen()` ([main.rs:1141-1155](file://crates/app/src/main.rs#L1141-L1155)). It performs three Win32 calls plus one registry read, and reports each result as its own journal line prefixed with `приоритет:`:

1. `SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS)` — the process runs at the High priority class.
2. `SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST)` — the hook thread runs at Highest. The placement matters: the call affects the thread that makes it, so it lives inside the listener thread rather than in `main`.
3. `SetProcessWorkingSetSizeEx(WS_MIN = 12 MiB, WS_MAX = 192 MiB, QUOTA_LIMITS_HARDWS_MIN_ENABLE)` — the system may not shrink the working set below 12 MiB.
4. Reading `HKCU\Control Panel\Desktop\LowLevelHooksTimeout` (`hooks_timeout_note()`: `REG_DWORD` first, then `REG_SZ`) — the journal records the effective callback time limit; when the value is absent, the line says the system default of 300 ms applies.

The working-set floor is one-directional: `QUOTA_LIMITS_HARDWS_MIN_ENABLE` stops the system from trimming the set on its own under memory pressure, but an explicit trim command still works. The 2026-12-08 measurement (stand `app\switch.exe`, md5 `f22a8f999ec2be2801248010fd0bbf98`, pid 20128) checks this directly: four `приоритет:` lines with "error 0", process at the High class, working set 13.18 MiB against a pinned 12 MiB floor, 9 threads, and `LowLevelHooksTimeout = 3000 ms` present in HKCU; after `EmptyWorkingSet` the set fell from 13.13 MiB to 1.91 MiB and the listener survived. The hook on the prioritized thread does receive events — a selftest in a fresh console produced `gate: пропуск срабатывания — класс окна CASCADIA_HOSTING_WINDOW_CLASS · pid 25012 · процесс windowsterminal.exe`.

The price of the trade-off is 12 MiB that will not be handed back to other processes under memory pressure.

**Section sources**
- [hook.rs (raise_priority):89-143](file://crates/win/src/hook.rs#L89-L143)
- [hook.rs (hooks_timeout_note):145-188](file://crates/win/src/hook.rs#L145-L188)
- [main.rs (tap thread):1141-1155](file://crates/app/src/main.rs#L1141-L1155)

### Static ownership semantics

**`HANDLER` — exactly one handler.** The `Mutex<Option<EventHandler>>` ensures mutual exclusion and identity. Because the field is wrapped in `Option`, `None` is the initial state and also the terminal state. Any attempt to read while locked must handle poison; the pump path uses `expect`, while `dispatch` explicitly falls through to `Pass` when locking fails, preventing a panic from killing the hook.

**`HOOK_THREAD` — target of `quit()`.** The message-loop thread is identified by storing `GetCurrentThreadId()` immediately after installing the hook. `quit()` performs a load with `SeqCst` ordering and, if non-zero, posts `WM_QUIT` to that thread id using `PostThreadMessageW`. This indirection is mandatory: `PostQuitMessage` (or posting `WM_QUIT` directly) must be issued from within the receiving thread's own context, but callers frequently invoke `quit()` from the main thread, console thread, or any other context. Using `PostThreadMessageW` sidesteps the restriction entirely.

`quit()` is documented as safe to call even without an active hook — when `id == 0` it simply no-ops. This lets call sites (such as `stop_listen()` in `win/lib.rs`, used by console recording that needs to wake up a sleeping pump) be written without extra coordination.

**Section sources**
- [hook.rs:21-71](file://crates/win/src/hook.rs#L21-L71)
- [lib.rs:47-54](file://crates/win/src/lib.rs#L47-L54)

### `pump_messages()` — step-by-step walkthrough

`pump_messages()` is an `unsafe fn` that owns the hook installation and the entire message loop:

1. **Module handle.** `GetModuleHandleW(None)` retrieves the handle of the current executable/module. This is required because `SetWindowsHookExW` expects a module handle when the hook callback lives in a different DLL — here the callback is a C-ABI function pointer exported by the same process image. Failure propagates as `BackendError::Listen(e.to_string())`.
2. **Install the hook.** `SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), Some(module.into()), 0)` registers the low-level keyboard hook globally (thread-id `0`). Failure again becomes `BackendError::Listen`.
3. **Record the thread.** `HOOK_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst)` pins the running thread id so `quit()` can target it later, and `PUMP_FROM` remembers the install moment. If `SetWindowsHookExW` refused, the function returns before this line, so `HOOK_THREAD` keeps the `0` written by the previous clean run and `quit()` stays a no-op.
4. **Message loop.** Loop on `GetMessageW(&mut msg, None, 0, 0)`. A result of `0` is the delivered `WM_QUIT`: the loop breaks with `PUMP_EXIT = 1`. A negative result is a genuine failure: it breaks with `PUMP_EXIT = 2` and stores the Win32 code in `PUMP_ERR`.
5. **Translate and dispatch.** Each iteration calls `TranslateMessage` (to generate `WM_CHAR` from key-down/up pairs) and then `DispatchMessageW` for the thread's own window messages. `hook_proc` is not called from here: the system invokes it for every keystroke while the hook stands, independently of this loop.
6. **Cleanup.** On exit, `PUMP_TO` records the leaving moment, `UnhookWindowsHookEx(hook)` removes the hook, and `HOOK_THREAD.store(0, Ordering::SeqCst)` resets the sentinel so a fresh `listen()` can be started cleanly. Only `PUMP_EXIT = 2` turns the return into `BackendError::Listen`; otherwise `pump_messages` yields `Ok(())`.

The failure propagation chain is important: any Win32 call that fails before the loop short-circuits to `BackendError::Listen`, carrying the human-readable error string produced by `e.to_string()`. Those strings flow upward to the caller and are typically recorded by the journal layer.

```mermaid
flowchart TD
    Start(["pump_messages entry"]) --> Mod["GetModuleHandleW(None)<br/>error -> BackendError::Listen"]
    Mod --> Install{"SetWindowsHookExW succeeded?"}
    Install -->|No| Err["Return BackendError::Listen"]
    Install -->|Yes| Store["HOOK_THREAD = GetCurrentThreadId()"]
    Store --> Loop["GetMessageW loop"]
    Loop --> Got{"got <= 0 ?"}
    Got -->|No| Translate["TranslateMessage + DispatchMessageW"]
    Translate --> Loop
    Got -->|Yes| Cleanup["UnhookWindowsHookEx + HOOK_THREAD = 0"]
    Cleanup --> Ok(["Ok(())"])
    Err --> End(["Exit"])
    Ok --> End
```

**Diagram sources**
- [hook.rs:73-121](file://crates/win/src/hook.rs#L73-L121)

**Section sources**
- [hook.rs:73-121](file://crates/win/src/hook.rs#L73-L121)

### `dispatch()` — avoiding deadlocks by bounding the critical section

`dispatch` is deliberately structured around a three-tier lock acquisition:

1. **Outer lock — `HANDLER.lock()`.** If the mutex is poisoned, return `Control::Pass` instead of panicking. This keeps the hook resilient to unexpected aborts elsewhere.
2. **Guard clone to release immediately.** Clone the inner `Arc<Mutex<dyn FnMut(...)>>` out of the `MutexGuard`, then drop the guard. From this point onward the outer `HANDLER` lock is held only for a couple of references — far shorter than the life of the handler closure.
3. **Inner lock — `handler.lock()`.** Only now does it acquire the closure's own `Mutex`, map to get a mutable guard, and invoke `on_event(event)`.

The consequence is that the expensive rule engine (inside `Engine::on_key`, which walks `Rule` arrays, checks armed states, computes timestamps against `STALE_GAP_MS`, and may push/pop `held` entries) executes *without* holding the static `HANDLER` mutex. Since the rule engine runs on the hook thread during message dispatch, holding `HANDLER` longer would serialize every subsequent keystroke and risk deadlock if a user handler ever tried to read the hook state itself. By cloning the `Arc` early and dropping the `MutexGuard`, the hot path shrinks to a constant-time lookup plus an unconditional function call.

If the inner `handler.lock()` itself is poisoned, `.unwrap_or(Control::Pass)` falls through to pass-through behavior rather than crashing the hook.

```mermaid
flowchart TD
    Entry(["dispatch(event)"]) --> Lock["HANDLER.lock()"]
    Lock --> Poison{"Lock ok?"}
    Poison -->|No| Pass["return Control::Pass"]
    Poison -->|Yes| Clone["guard.clone()"]
    Clone --> HasHandler{"Some(handler)?"}
    HasHandler -->|No| DropG["drop(guard)"]
    HasHandler -->|Yes| DropG
    DropG --> Inner["handler.lock()"]
    Inner --> InnerOk{"Lock ok?"}
    InnerOk -->|No| Pass2["return Control::Pass"]
    InnerOk -->|Yes| Call["on_event(event)"]
    Call --> Result["Return Control from handler"]
```

**Diagram sources**
- [hook.rs:123-137](file://crates/win/src/hook.rs#L123-L137)

**Section sources**
- [hook.rs:123-137](file://crates/win/src/hook.rs#L123-L137)
- [engine.rs (on_key):268-466](file://crates/core/src/engine.rs#L268-L466)

### `hook_proc` — the C-ABI entrypoint

`hook_proc` is declared `unsafe extern "system" fn` so Windows' C ABI matches expectations. It receives `code`, `wparam`, and `lparam`.

- At `HC_ACTION = 0`, the payload is a `KBDLLHOOKSTRUCT` pointed at by `lparam.0`. It is reborrowed as `&*(lparam.0 as *const KBDLLHOOKSTRUCT)`.
- The virtual-code translation goes through `vk::decode(vkCode, LLKHF_EXTENDED)`. The extended flag distinguishes numpad Enter from regular Enter, and the `VK_*` constants (`VK_LSHIFT`, `VK_RSHIFT`, `VK_LCONTROL`, `VK_RCONTROL`, `VK_LMENU`, `VK_RMENU`, `VK_LWIN`, `VK_RWIN`) supply left/right side information that `RegisterHotKey` cannot provide.
- A `KeyEvent` is assembled with `key`, `down: !LLKHF_UP`, `injected: LLKHF_INJECTED`, and `at_ms: now_ms()`. Note that `down` is the logical negation of the `LLKHF_UP` flag — press sets `down = true`, release sets `down = false`.
- If `vk::decode` returns `None`, the procedure falls through to `CallNextHookEx`.

Branch logic on `dispatch(event)` output:

| Return value | Behavior |
|---|---|
| `Control::Pass` | Do nothing additional; fall through to `CallNextHookEx` at the end |
| `Control::Consume` | Return `LRESULT(1)` immediately, hiding the event from downstream handlers |
| `Control::Stop` | `PostQuitMessage(0)`, then return `LRESULT(1)` — this exits the `pump_messages` loop and triggers unhooking |

Returning `LRESULT(1)` is the standard Win32 convention for "I handled this". Returning `CallNextHookEx` passes the event along.

```mermaid
flowchart TD
    Entry(["hook_proc(code, w, l)"]) --> CodeCheck{"code == HC_ACTION ?"}
    CodeCheck -->|No| Next["CallNextHookEx(None, code, w, l)"]
    CodeCheck -->|Yes| Decode["vk::decode(vkCode, LLKHF_EXTENDED)"]
    Decode --> Decoded{"Some(key)?"}
    Decoded -->|No| Next
    Decoded -->|Yes| Build["Build KeyEvent { key, down=!LLKHF_UP,<br/>injected=LLKHF_INJECTED, at_ms=now_ms() }"]
    Build --> Dispatch["dispatch(event)"]
    Dispatch --> Match{"Control"}
    Match -->|Pass| Next
    Match -->|Consume| Ret1["return LRESULT(1)"]
    Match -->|Stop| Quit["PostQuitMessage(0)"]
    Quit --> Ret1
    Next --> End(["callback returns"])
```

**Diagram sources**
- [hook.rs:139-162](file://crates/win/src/hook.rs#L139-L162)
- [vk.rs (decode):42-64](file://crates/win/src/vk.rs#L42-L64)

### State transition diagram — install → loop → dispatch → consume/stop → cleanup

```mermaid
stateDiagram-v2
    [*] --> Idle : "process start"
    Idle --> Installing : "listen() => SetWindowsHookExW"
    Installing --> Looping : "HOOK_THREAD stored"
    Installing --> Failed : "BackendError::Listen"
    Failed --> Idle
    Looping --> Dispatch : "GetMessageW returns WM_KEYDOWN"
    Dispatch --> Looping : "Control::Pass"
    Dispatch --> Looping : "Control::Consume"
    Dispatch --> Cleaning : "Control::Stop"
    Cleaning --> Idle : "UnhookWindowsHookEx + HOOK_THREAD = 0"
    Looping --> Cleaning : "WM_QUIT reached"
    note right of Looping
        WM_QUIT arrives either via
        quit() -> PostThreadMessageW
        or dispatch -> Control::Stop -> PostQuitMessage
    end note
```

### Timeline — hook thread versus main thread interaction

```mermaid
timeline
    title Hook Thread vs Main Thread Timeline
    section listen() (caller thread)
        t1 : HANDLER = Some(on_event)
        t2 : pump_messages() called<br/>blocks on GetMessageW
    section hook thread
        t3 : GetModuleHandleW + SetWindowsHookExW
        t4 : HOOK_THREAD = GetCurrentThreadId()
        t5 : GetMessageW blocks
    section consumer presses key
        t6 : OS delivers to hook thread
        t7 : hook_proc decodes KeyEvent
        t8 : dispatch -> Engine::on_key
    section stop_listen() (any thread)
        t9 : HOOK_THREAD.load() != 0
        t10 : PostThreadMessageW(WM_QUIT)
    section hook thread resumes
        t11 : GetMessageW returns 0
        t12 : UnhookWindowsHookEx
        t13 : HOOK_THREAD = 0
        t14 : pump_messages returns, listen() cleans HANDLER
```

**Diagram sources**
- [hook.rs:43-162](file://crates/win/src/hook.rs#L43-L162)
- [lib.rs:37-54](file://crates/win/src/lib.rs#L37-L54)

## Dependency Analysis

The hook module imports a compact set of dependencies, which keeps coupling low.

```mermaid
graph LR
    H["hook.rs"] --> I["input.rs<br/>BackendError, Control,<br/>EventHandler, KeyEvent, now_ms"]
    H --> V["vk.rs<br/>decode"]
    H --> WAM["Win32 UI/MsgBox:<br/>WH_KEYBOARD_LL, SetWindowsHookExW,<br/>GetMessageW, DispatchMessageW,<br/>UnhookWindowsHookEx,<br/>CallNextHookEx, PostQuitMessage,<br/>PostThreadMessageW, KBDLLHOOKSTRUCT,<br/>WM_QUIT, LLKHF_*, MSG"]
    H --> FFI["Win32 Foundation:<br/>LPARAM, LRESULT, WPARAM"]
    H --> GL["Win32 LibraryLoader:<br/>GetModuleHandleW"]
    H --> GT["Win32 Threading:<br/>GetCurrentThreadId"]

    E["engine.rs"] --> I
    E --> HK["hotkey.rs<br/>PhysicalKey, Spec, KeyId"]
    I --> HK
    V --> HK
```

**Diagram sources**
- [hook.rs:6-19](file://crates/win/src/hook.rs#L6-L19)
- [input.rs:9-59](file://crates/core/src/input.rs#L9-L59)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [engine.rs:1-6](file://crates/core/src/engine.rs#L1-L6)

### Coupling and cohesion observations

- **Low coupling outward**: `hook.rs` depends only on `crate::vk` and the `switch_core` input types. It has no knowledge of `Engine` directly; the dependency flows indirectly through the `EventHandler` closure type.
- **High cohesion inward**: All hook-state mutation centers on the two statics, and all message-pump control flow lives inside `pump_messages`.
- **Indirect coupling via `Engine`**: The rule engine is referenced only through the generic `FnMut` trait object. This is what allows the hot path to stay size-constant and avoids compile-time cycles between `win` and `core` beyond the shared trait boundary.

**Section sources**
- [hook.rs:6-19](file://crates/win/src/hook.rs#L6-L19)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)

## Performance Considerations

Several properties of the design have direct performance implications:

- **Critical section is bounded to constant time.** The only lock held while the handler executes is the inner `handler` mutex, acquired *after* the outer `HANDLER` lock has been dropped. With `now_ms()` relying on a `OnceLock<Instant>` (initialization once, subsequent reads are cheap), the whole dispatch path is effectively O(1).
- **Hook callbacks stay minimal.** `hook_proc` performs only a pointer cast, a bounds-checked enum match against fixed `VK_*` ranges, an `Option::map` to build a `KeyEvent`, and a function call. No heap allocations occur on the hot path beyond the `KeyEvent` value itself.
- **Monotonic timestamp source.** `now_ms()` uses `Instant::elapsed().as_millis()`, which is immune to clock adjustments and consistent with the `STALE_GAP_MS` staleness check in `Engine`. This keeps double-tap windows accurate regardless of wall-clock changes.
- **Extension table lookup.** `vk::is_extended` uses a small hardcoded slice (`EXTENDED_VKS`), which is fast enough for per-keystroke use.
- **`Decode` range matching.** `vk::decode` relies on range expressions (`0x41..=0x5A`, `0x30..=0x39`, etc.) rather than linear scans, keeping decoding cheap.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

### Hook installs silently failing under restricted permissions

`SetWindowsHookExW` can fail when the process lacks sufficient integrity level or when a UAC prompt blocks inter-process injection. In these cases the error surfaces as `BackendError::Listen(error_string)`. Because `listen()` stores `HANDLER = Some(...)` *before* calling `pump_messages()`, a failed install still reaches the post-return cleanup: the `HANDLER = None` reset sits after the call and runs on both the `Ok` and the `Err` path. A poisoned mutex is the only case that skips it, which is why the reset is written as `if let Ok(mut guard)`.

What you will observe: no keystrokes at all, and `listen()` returning `Err(BackendError::Listen(_))`. The caller writes the error into the journal through `Journal::line`, so the record carries the `BackendError::Listen` text together with a human-readable Win32 message, which usually indicates elevation or sandbox restrictions.

**Section sources**
- [hook.rs:52-88](file://crates/win/src/hook.rs#L52-L88)
- [input.rs:29-41](file://crates/core/src/input.rs#L29-L41)
- [journal.rs:109-124](file://crates/core/src/journal.rs#L109-L124)

### Meaning of `BackendError::Listen` errors in the journal

`BackendError::Listen(String)` is the sole channel by which Win32 failures leave the `unsafe` boundary of `pump_messages`. The string comes from `e.to_string()` on the underlying `windows-rs` error value. Typical contents name the Win32 API that failed (for example `SetWindowsHookExW`). Consumers should surface this verbatim in logs or status UI, because it is the only diagnostic available for hook-install problems.

**Section sources**
- [hook.rs:73-85](file://crates/win/src/hook.rs#L73-L85)
- [input.rs (BackendError):29-41](file://crates/core/src/input.rs#L29-L41)

### Stuck message pumps when `WM_QUIT` never reaches the hook thread

The most common symptom is `listen()` hanging forever. The root cause is that `getmessagew` blocks until a message arrives for the hooked thread's queue. Two distinct pathways deliver `WM_QUIT`:

1. `quit()` (called from any thread) → `PostThreadMessageW(HOOK_THREAD, WM_QUIT, …)` — used by `stop_listen()` in `win/lib.rs`, primarily for console recording scenarios where new events will not resume the sleep.
2. `hook_proc` on `Control::Stop` → `PostQuitMessage(0)` — used by the engine path to terminate normally.

If neither fires, the pump remains stuck. Debugging checks:

- Confirm `HOOK_THREAD` is non-zero at the time of the requested quit. If it is `0`, `quit()` silently no-ops.
- Confirm `PostThreadMessageW` succeeded; inspect the error from the `let _ = ...` wrapper (it currently discards it).
- Verify that some code path can actually produce `Control::Stop` — if rules only ever return `Pass`/`Consume`, termination is impossible except via `quit()`.

```mermaid
flowchart TD
    Blocked(["pump_messages blocked on GetMessageW"]) --> WhoCalled{"Who wants to stop?"}
    WhoCalled -->|"Any thread"<br/>stop_listen"| QT["quit(): HOOK_THREAD.load()<br/>post WM_QUIT"]
    WhoCalled -->|"Inside hook thread"<br/>Control::Stop"| PQ["hook_proc: PostQuitMessage(0)"]
    QT --> Got{"WM_QUIT received?"}
    PQ --> Got
    Got -->|No| Investigate["Investigate: HOOK_THREAD == 0?<br/>PostThreadMessageW ignored?"]
    Got -->|Yes| Resume["GetMessageW returns <= 0"]
    Resume --> Unhook["UnhookWindowsHookEx + HOOK_THREAD = 0"]
    Unhook --> Done(["listen() returns Ok(())"])
```

**Diagram sources**
- [hook.rs:63-71](file://crates/win/src/hook.rs#L63-L71)
- [lib.rs (stop_listen):47-54](file://crates/win/src/lib.rs#L47-L54)

### Consumed keystrokes in synthetic-input paths

When a rule responds with `Control::Consume`, the hook returns `LRESULT(1)` without calling `CallNextHookEx`. This hides the event from the system's message pipeline. Synthetic input (`SendInput` in `inject.rs`) is injected below the hook and still reaches `hook_proc`, marked through `LLKHF_INJECTED`; what the hook hid never shows up in the asynchronous key state. Therefore, a keystroke that the hook consumes will not propagate to applications, but the synthetic path will still deliver keystrokes of its choosing. The documentation in `inject.rs` explicitly notes that consumed keystrokes are invisible to `GetAsyncKeyState`-style queries, which is correct behavior: the framework only needs to release the exact keys that physically reached the system, not ones it hid.

This separation is also why `Engine::on_key` ignores injected events when `ignore_injected` is set — otherwise a synthetic Ctrl+C could be mistaken for a user shortcut sequence.

**Section sources**
- [hook.rs:139-162](file://crates/win/src/hook.rs#L139-L162)
- [inject.rs:72-87](file://crates/win/src/inject.rs#L72-L87)
- [engine.rs:278-284](file://crates/core/src/engine.rs#L278-L284)

## Conclusion

The low-level keyboard hook subsystem is built around a small number of deliberate constraints. Choosing `WH_KEYBOARD_LL` over `RegisterHotKey` buys left/right modifier discrimination and global event delivery at the cost of a process-global callback and a dedicated message-loop thread. That cost is paid cleanly by two statics: `HANDLER` enforcing a single active handler per process, and `HOOK_THREAD` allowing graceful, cross-thread shutdown. The three-tier lock strategy in `dispatch` is the central performance insight — it shrinks the critical section to constant time so the expensive `Engine::on_key` rule match never serializes the hot path or risks deadlock. Finally, the `Control` enum gives a uniform contract to the OS, the rule engine, and the caller, and the `Listen` error channel provides the only diagnostics for hook-install failures, making troubleshooting tractable even without deeper Win32 access.

[No sources needed since this section summarizes without analyzing specific files]

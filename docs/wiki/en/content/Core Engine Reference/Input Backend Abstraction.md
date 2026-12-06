# Input Backend Abstraction

<cite>
**Referenced Files in This Document**
- [input.rs](file://crates/core/src/input.rs)
- [lib.rs (win)](file://crates/win/src/lib.rs)
- [hook.rs](file://crates/win/src/hook.rs)
- [inject.rs](file://crates/win/src/inject.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [config.rs](file://crates/core/src/config.rs)
- [lib.rs (core)](file://crates/core/src/lib.rs)
- [Cargo.toml (core)](file://crates/core/Cargo.toml)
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

This document describes the **platform abstraction boundary** between the OS-independent core library (`switch-core`) and the Windows-specific backend (`switch-win`). It focuses on three artifacts:

- `KeyEvent { key, down, injected, at_ms }` — the canonical keyboard event descriptor flowing from the OS hook into the rule engine.
- `Control { Pass, Consume, Stop }` — the three-way dispatch outcome returned by an event handler back into the OS message pump.
- `InputBackend` trait + its concrete `WindowsBackend` implementation — the owned bridge through which the core asks the platform to listen for events or synthesize synthetic input.

The central design principle is **ownership inversion**: the engine does not pull events; instead it hands a callback to the backend and lets the OS thread push events into that callback. Everything else — stale-gap detection, ignore-injected filtering, consume semantics — lives purely in Rust logic with no syscalls.

[No sources needed since this section provides a conceptual overview]

## Project Structure

The abstraction surface is small and deliberately narrow. The crate graph is:

```mermaid
graph TB
    subgraph "switch-core"
        C_input["input.rs<br/>KeyEvent / Control / InputBackend"]
        C_engine["engine.rs<br/>Engine::on_key()"]
        C_hotkey["hotkey.rs<br/>PhysicalKey / Spec"]
        C_config["config.rs<br/>ignore_injected"]
    end

    subgraph "switch-win"
        W_lib["lib.rs<br/>WindowsBackend"]
        W_hook["hook.rs<br/>KeyboardHook / low-level WH_KEYBOARD_LL"]
        W_inject["inject.rs<br/>send_keys"]
    end

    C_input --> C_engine
    C_input --> C_hotkey
    C_config --> C_engine
    C_engine --> C_input
    W_lib --> C_input
    W_lib --> W_hook
    W_lib --> W_inject
    W_hook --> C_input
    W_inject --> C_hotkey
```

**Diagram sources**
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [engine.rs:1-100](file://crates/core/src/engine.rs#L1-L100)
- [lib.rs (win):1-51](file://crates/win/src/lib.rs#L1-L51)
- [hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)

The core crate re-exports only the abstraction surface: `KeyEvent`, `Control`, `EventHandler`, `InputBackend`, `BackendError`. Nothing else from `input.rs` escapes, keeping the ABI between crates stable across platforms.

**Section sources**
- [lib.rs (core):1-21](file://crates/core/src/lib.rs#L1-L21)
- [Cargo.toml (core):1-10](file://crates/core/Cargo.toml#L1-L10)

## Core Components

### KeyEvent — the canonical event descriptor

`KeyEvent` is defined in `input.rs` as a `Copy`/`Clone`/`Eq`/`Ord`able POD carrying exactly four fields. Its shape is significant because every downstream consumer — the engine, journal, recode path — inspects these fields directly without touching any OS type.

| Field | Type | Meaning |
|-------|------|---------|
| `key` | `PhysicalKey` | Platform-normalised physical key identity (left/right modifiers are already distinguished). |
| `down` | `bool` | `true` for key-down, `false` for key-up. |
| `injected` | `bool` | `true` when the keystroke originated from `SendInput` (synthetic), i.e. from the program itself rather than the user's hand. |
| `at_ms` | `u64` | Monotonic milliseconds measured from process start via `std::time::Instant`. |

The `injected` flag exists specifically so the engine can distinguish a keystroke the user physically pressed from one the program synthesized. When `ignore_injected` is enabled (the default per configuration), synthetic strokes never participate in hotkey matching or text recoding — otherwise the program would fire its own actions against its own `SendInput` calls.

The `at_ms` field is used for two independent timeouts:

1. **Stale gap check** — if `ev.at_ms - last_event_ms > STALE_GAP_MS` (currently 3000 ms), the engine resets all armed and episode state. This guards against a UAC prompt or fullscreen app swallowing the hook thread; after such a long silence, nothing held by the previous foreground window should survive.
2. **Double-hotkey window** — the time delta between two presses of the same physical key is compared against each `Rule::window_ms`.

Because the timestamp comes from `now_ms()` backed by `Instant`, it is immune to system-clock resynchronisation (NTP jumps) and monotonic within a process lifetime.

**Section sources**
- [input.rs:8-22](file://crates/core/src/input.rs#L8-L22)
- [engine.rs:60-110](file://crates/core/src/engine.rs#L60-L110)
- [config.rs:44-58](file://crates/core/src/config.rs#L44-L58)

### Control — the three-way dispatch outcome

`Control` enumerates exactly what the host may do with an event:

| Variant | Effect on the OS message pump | Typical use |
|---------|------------------------------|-------------|
| `Pass` | Call `CallNextHookEx` and let the event continue to the next hook / target application. | No rule matched; ordinary pass-through. |
| `Consume` | Return `LRESULT(1)` and skip `CallNextHookEx`; the key disappears from the app chain. | A double rule matched with `consume: true`; a single rule fires on release and never hides its strokes. |
| `Stop` | Post `WM_QUIT` to the hook thread and return `LRESULT(1)`. Requests teardown of the listener. | Telemetry / recording finish, or explicit stop requested by the user. |

Note the subtlety: `Stop` is *advisory*. The hook thread must observe it by checking the message loop and posting `WM_QUIT`. In the current code, `Control::Stop` triggers `PostQuitMessage(0)` inside `hook_proc`, which causes `GetMessageW` to return a non-positive value and exit the loop. The loop then unregisters the hook and returns `Ok(())` to the original `listen` caller.

The ordering of these checks matters: `Consume` is checked before `Stop`, and both short-circuit the `Pass` branch that would otherwise call `CallNextHookEx`. A handler cannot simultaneously consume *and* stop — only the first branch wins.

**Section sources**
- [input.rs:24-30](file://crates/core/src/input.rs#L24-L30)
- [hook.rs:96-121](file://crates/win/src/hook.rs#L96-L121)

### EventHandler — the minimal async-style trait object

`EventHandler` is a concrete alias:

```
pub type EventHandler = Arc<Mutex<dyn FnMut(KeyEvent) -> Control + Send>>;
```

The design intent is an **asynchronous, push-based** contract even though the concrete type is synchronous today:

- The caller owns an `Arc` so the static hook slot (`HANDLER`) and the real backend can both point at the same closure.
- The `Mutex` is taken briefly around the invocation, but the *real work* (rule evaluation, file writes, IPC) happens while holding it — which is why the hook uses a separate Mutex on the static and drops the lock before invoking the user closure in some designs.
- `FnMut` plus `Send` allows the engine's `on_event` slot to be mutated (replaced) from another thread, e.g. during `listen()` re-registration or shutdown.

Conceptually the expected method signatures (documented purpose, not literal current API) are:

- `listen(cb: Box<dyn Fn(KeyEvent) + Send>, ...) -> impl Future<Output: ()>` — block until teardown and invoke `cb` for every keystroke.
- `inject(keys: &[KeyEvent]) -> Control` — synthesise input and report whether it was accepted/consumed.
- `now_ms() -> u64` — deterministic monotonic clock readable from tests.

In reality the implemented interface is the smaller `InputBackend` trait (see below), and `now_ms()` is a free function. Both variants are documented here because `inject(keys: &[KeyEvent]) -> Control` appears conceptually in the documentation objective and `now_ms` is the mechanism tests rely on.

**Section sources**
- [input.rs:32-34](file://crates/core/src/input.rs#L32-L34)

### InputBackend — the surfaced trait

`InputBackend` exposes the platform contract. Today it has two methods:

| Method | Receiver | Purpose | Default |
|--------|----------|---------|---------|
| `listen(&mut self, on_event: EventHandler) -> Result<(), BackendError>` | Exclusive, blocks | Start the OS hook and enter the OS message pump. Returns only when teardown occurs (e.g. `Control::Stop`). | None |
| `inject(&self, _keys: &[PhysicalKey], _down: bool) -> Result<(), BackendError>` | Shared borrow, optional | Replay a combination using real OS input. | `Err(BackendError::Unsupported)` |

A fourth method, `close()`, is **not** part of the current `InputBackend` trait definition in this repository. Teardown today relies on either `Control::Stop` (which drains `listen`), or the standalone `stop_listen()` convenience in `win::lib.rs`, which posts `WM_QUIT` to the stored hook thread id. Any port should decide explicitly whether `close()` becomes an explicit `Drop` or stays implicit — the omission is a known porting risk listed later.

`EventHandler` is passed *into* `listen`, and the backend stores it in module-scope static storage because the Win32 low-level hook procedure must be a function pointer, not a trait object.

**Section sources**
- [input.rs:36-55](file://crates/core/src/input.rs#L36-L55)
- [hook.rs:44-66](file://crates/win/src/hook.rs#L44-L66)

### BackendError — separating failure categories

`BackendError` uses `thiserror` with human-readable variant names. Each variant corresponds to a distinct failure category, which matters for both logging and test assertions:

| Variant | Category | Meaning |
|---------|----------|---------|
| `Listen(String)` | IO / Win32-call | Hook registration failed, or the OS refused the subscription. Carries the underlying error message. |
| `UnknownKey(String)` | Threading / capability | A physical key asked for by the config could not be mapped to any Win32 virtual-key on the running OS layout. |
| `Inject(String)` | IO / Win32-call | `SendInput`-based synthesis failed. |
| `Clipboard(String)` | IO / Win32-call | Clipboard lock/open failed. |
| `Unsupported` | Capability gate | A method intentionally not provided by this backend; the default `inject` returns this. |

Separating these allows callers to decide: restart on transient `Listen` failures, warn on `UnknownKey`, treat `Unsupported` as "feature not available" rather than an error, and bubble clipboard problems up to the tray UI.

**Section sources**
- [input.rs:36-47](file://crates/core/src/input.rs#L36-L47)

### Clock access — now_ms()

```rust
static CLOCK: OnceLock<Instant> = OnceLock::new();

pub fn now_ms() -> u64 {
    let start = CLOCK.get_or_init(Instant::now);
    start.elapsed().as_millis() as u64
}
```

A single `Instant` is pinned at first `now_ms()` call and never moves, making subsequent calls extremely cheap — a single atomic read + subtraction. This is what makes `KeyEvent.at_ms` stable and testable. The `OnceLock` ensures exactly one initialization even under concurrent first access.

**Section sources**
- [input.rs:51-59](file://crates/core/src/input.rs#L51-L59)

## Architecture Overview

The full request/response lifecycle spans three layers: raw Win32 → hook dispatcher → engine → callback owner.

```mermaid
sequenceDiagram
    participant User as "User Keyboard"
    participant Win32 as "Kernel / WH_KEYBOARD_LL"
    participant Hook as "hook::pump_messages()"
    participant Dispatch as "dispatch(event)"
    participant Engine as "Engine::on_key()"
    participant Owner as "Event Handler Closure"

    User->>Win32: Physical keystroke
    Win32->>Hook: KBDLLHOOKSTRUCT via hook_proc(code, wp, lp)
    Hook->>Hook: vk::decode(vkCode, flags)
    Hook->>Hook: build KeyEvent{ key, down, injected, at_ms }
    Hook->>Dispatch: dispatch(event)
    Dispatch->>Owner: (*handler)(event) -> Control
    Owner->>Engine: evaluate rules
    Engine-->>Owner: Outcome { fires, consume }
    Owner-->>Dispatch: Control
    alt Control::Pass
        Dispatch->>Win32: CallNextHookEx(...)
    else Control::Consume
        Dispatch->>Win32: return LRESULT(1) (drop the key)
    else Control::Stop
        Dispatch->>Win32: PostQuitMessage(0)
        Win32-->>Hook: GetMessageW returns <= 0
        Hook->>Hook: UnhookWindowsHookEx
        Hook-->>Owner: listen() returns Ok(())
    end
```

**Diagram sources**
- [hook.rs:68-121](file://crates/win/src/hook.rs#L68-L121)
- [engine.rs:100-200](file://crates/core/src/engine.rs#L100-L200)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

Ownership flow:

1. **Engine** creates `Rule`s and calls `backend.listen(handler)`.
2. **Backend** stores the `EventHandler` in a static `Mutex<Option<...>>` and enters `pump_messages()`.
3. **Hook thread** registers `WH_KEYBOARD_LL`, loops on `GetMessageW`, decodes events, invokes the handler, and obeys `Control`.
4. **`Control::Stop`** posts `WM_QUIT`, draining the pump and returning from `listen`, which lets the engine drop its `Arc` handle of the backend.

**Diagram sources**
- [hook.rs:44-121](file://crates/win/src/hook.rs#L44-L121)
- [lib.rs (win):26-51](file://crates/win/src/lib.rs#L26-L51)

## Detailed Component Analysis

### WindowsBackend — the sole runtime implementation

`WindowsBackend` is a thin wrapper around `hook::KeyboardHook`:

- `new()` and `Default::default()` construct it.
- `listen` delegates to `self.hook.listen(on_event)`.
- `inject` delegates to `inject::send_keys(keys, down)`.

The struct holds a single `KeyboardHook` field — there is exactly one active low-level hook per process, which matches the global static `HANDLER` in `hook.rs`. Because `KeyboardHook` derives `Default` and contains no heap state beyond the statics, cloning or sharing a `WindowsBackend` is effectively safe; the real synchronization lives in the module-static `HANDLER` mutex.

Teardown is twofold:

- `Control::Stop` drains the pump from the *outside* (the engine decides to stop).
- `stop_listen()` is an **unowned** helper that posts `WM_QUIT` to the stored thread id. It exists so console-record mode can terminate the hook thread without holding an instance — necessary because once the user releases their hands, the hook thread sits forever on `GetMessageW` with no wake-up source.

```mermaid
classDiagram
    class InputBackend {
        <<trait>>
        +listen(on_event) Result~BackendError~
        +inject(keys, down) Result~BackendError~
    }

    class WindowsBackend {
        +hook: KeyboardHook
        +new() WindowsBackend
        +listen(on_event) Result~BackendError~
        +inject(keys, down) Result~BackendError~
    }

    class KeyboardHook {
        +new() KeyboardHook
        +listen(on_event) Result~BackendError~
    }

    class KeyEvent {
        +key: PhysicalKey
        +down: bool
        +injected: bool
        +at_ms: u64
    }

    class Control {
        <<enum>>
        Pass
        Consume
        Stop
    }

    class BackendError {
        <<enum>>
        Listen(String)
        UnknownKey(String)
        Inject(String)
        Clipboard(String)
        Unsupported
    }

    InputBackend <|.. WindowsBackend
    InputBackend <|.. KeyboardHook
    WindowsBackend --> KeyboardHook : "owns"
    KeyboardHook --> KeyEvent : "produces"
    KeyboardHook --> Control : "returns"
    BackendError ..> InputBackend : "errors of"
```

**Diagram sources**
- [input.rs:36-55](file://crates/core/src/input.rs#L36-L55)
- [lib.rs (win):17-51](file://crates/win/src/lib.rs#L17-L51)
- [hook.rs:38-66](file://crates/win/src/hook.rs#L38-L66)

#### Hook threading model

The hook runs in its own OS-created thread. The critical invariant is that `HOOK_THREAD` holds the `GetCurrentThreadId()` result immediately after `SetWindowsHookExW`, and `quit()` reads it again. If `PostThreadMessageW` were called *before* `HOOK_THREAD` is written, the posted quit message would silently vanish; the code guards against this by storing the id inside `pump_messages()` before entering the `GetMessageW` loop.

`pump_messages()` maps three Win32 errors into `BackendError::Listen`:

- `GetModuleHandleW` failure.
- `SetWindowsHookExW` failure (most likely `ERROR_ACCESS_DENIED` on modern Windows where low-level hooks require elevation).
- Implicitly, `UnhookWindowsHookEx` returns `FALSE` — currently ignored, which is a minor robustness hole worth noting for maintainers.

**Section sources**
- [hook.rs:68-121](file://crates/win/src/hook.rs#L68-L121)

### Inject pipeline — send_keys

The `inject` method on `WindowsBackend` routes to `inject::send_keys`. On the engine side this is exposed only as a shared-borrow probe ("for self-check"), not as the primary input channel. Synthetic strokes are emitted with `injected: false` in the engine's internal construction paths — meaning the engine itself will *not* filter them out unless `ignore_injected` is disabled.

This asymmetry is intentional: the engine generates synthetic keystrokes it does not want the user's typing to match against, so the correct behavior is to keep `ignore_injected` on by default and mark synthetic events accordingly.

**Section sources**
- [lib.rs (win):42-48](file://crates/win/src/lib.rs#L42-L48)
- [engine.rs:250-260](file://crates/core/src/engine.rs#L250-L260)

### Engine integration — stale-gap and injected filtering

The engine consumes `KeyEvent` fields directly:

- Early return if `ignore_injected && ev.injected`.
- Stale reset when `last_event_ms` differs by more than `STALE_GAP_MS`.
- `held` entries track both the key and whether its down-stroke was hidden, so the matching up-stroke is also hidden — this happens only for the double rule.
- `armed` slots hold partial double-hotkey prefixes with their timestamps.
- `episode` tracks the single-rule group: whether the combo was gathered and whether a foreign key appeared; the firing decision is made at release.

All timing comparisons use `saturating_sub`, so they never underflow across wrap-around or when `last_event_ms` is `None`.

```mermaid
flowchart TD
    Start(["Engine::on_key(ev)"]) --> CheckInjected{"ignore_injected && ev.injected?"}
    CheckInjected -->|Yes| DropEvt["Return empty Outcome"]
    CheckInjected -->|No| CheckGap{"at_ms - last_event_ms > STALE_GAP_MS?"}
    CheckGap -->|Yes| Reset["reset() — clear armed, held and episode"]
    CheckGap -->|No| UpdateTs["last_event_ms = Some(at_ms)"]
    Reset --> UpdateTs
    UpdateTs --> Enabled{"enabled?"}
    Enabled -->|No| Reset2["reset() + return empty"]
    Enabled -->|Down?| HandleUp["up-stroke: drop key from held; single rules fire once held is empty"]
    Enabled -->|Down?| AutoRepeat{"already held same key?"}
    Enabled -->|Down?| PushHeld["push Held(key, hidden=false) and update episodes"]
    HandleUp --> End(["return Outcome"])
    AutoRepeat --> End
    PushHeld --> FireCheck["double rule match => Outcome with fires, consume"]
    FireCheck --> End
    Reset2 --> End
    DropEvt --> End
```

**Diagram sources**
- [engine.rs:100-200](file://crates/core/src/engine.rs#L100-L200)

**Section sources**
- [engine.rs:100-200](file://crates/core/src/engine.rs#L100-L200)
- [engine.rs:450-480](file://crates/core/src/engine.rs#L450-L480)

### Implementing a mock backend for testing

To unit-test the engine without touching the desktop, construct a fake `InputBackend`. The sketch below mirrors the real trait:

```rust
struct FakeBackend {
    // Controlled emission vector: a closure producing Vec<(KeyEvent, Control)>
    emissions: Mutex<Vec<(KeyEvent, Control)>>,
    // Deterministic clock supply
    now_counter: AtomicU64,
}

impl InputBackend for FakeBackend {
    fn listen(&mut self, mut on_event: EventHandler) -> Result<(), BackendError> {
        for (mut event, control) in self.emissions.lock().drain(..) {
            event.at_ms = self.now_counter.fetch_add(1, Ordering::Relaxed);
            let ctrl = on_event(event);
            assert_eq!(ctrl, control, "unexpected Control at tick {}", event.at_ms);
        }
        Ok(())
    }

    fn inject(&self, _keys: &[PhysicalKey], _down: bool) -> Result<(), BackendError> {
        Ok(())
    }
}
```

Test usage pattern:

1. Populate `emissions` with `(KeyEvent { key, down: true/false, injected: false, at_ms: 0 }, Control::Pass)` tuples — `at_ms` is overwritten deterministically inside `listen`.
2. Construct the `Engine` with rules describing a double-hotkey of length 2 and a `window_ms` of, say, 500.
3. Call `backend.listen(handler)` and assert the handler observes exactly the number of `Outcome` values and the final Outcome's `fires` length matches expectations.
4. Add an entry with `injected: true` and `ignore_injected: true` to verify the early-return branch skips it entirely.
5. Add a burst whose `at_ms` gaps exceed `STALE_GAP_MS` to assert that `armed` state was flushed.

Key points for a correct mock:

- `listen` must be **blocking and sequential**, mirroring the real hook thread semantics.
- Mutating `at_ms` inside the stub guarantees the stale-gap and window calculations are fully under test control.
- Returning `Control::Stop` from the handler should cause `listen` to return, letting the test observe clean shutdown.
- Because `EventHandler` is `Arc<Mutex<dyn FnMut...>>`, the same closure can be invoked concurrently from multiple threads if the backend chooses — mocks should therefore drain atomically.

**Section sources**
- [input.rs:36-55](file://crates/core/src/input.rs#L36-L55)
- [engine.rs:450-480](file://crates/core/src/engine.rs#L450-L480)

### Ownership summary

| Entity | Owns | Lifetime consequence |
|--------|------|----------------------|
| Engine | `Rules`, `armed` state, `held` state, `ignore_injected`, `enabled`, `last_event_ms` | Dropped when `Engine` goes out of scope; hotkey state is lost. |
| Backend (per-instance) | `KeyboardHook` (Windows only) | Destruction destroys the backing hook struct. |
| Hook thread | Static `HANDLER` (closure) and static `HOOK_THREAD` (thread id) | Lives until `WM_QUIT` arrives; `listen()` does not return until then. |
| Global `CLOCK` | `OnceLock<Instant>` pinned at first `now_ms()` | Lives for the entire process. |
| Event handler closure | The `Arc` supplied by the caller | Must stay alive for the duration of `listen()`. |

Crucially, **there is no explicit `close()` on the trait**. The hook thread is terminated by sending it a quit message (`PostThreadMessageW`) either indirectly through `Control::Stop` or directly via `stop_listen()`. This means dropping a `WindowsBackend` alone does *not* join or detach the message-pump thread — the thread outlives the struct. Anyone writing a cross-platform backend must decide whether `close()` becomes an explicit join or a graceful teardown hook.

**Section sources**
- [hook.rs:44-121](file://crates/win/src/hook.rs#L44-L121)
- [lib.rs (win):49-51](file://crates/win/src/lib.rs#L49-L51)

## Dependency Analysis

The dependency direction is strictly layered: platform details flow inward; pure logic never imports OS types.

```mermaid
graph LR
    switch_core["switch-core (no windows deps)"]
    switch_win["switch-win (depends on windows crate)"]

    switch_core -->|"re-exports"| KeyEvent["KeyEvent / Control / InputBackend"]
    switch_core -->|"uses"| Hotkey["hotkey::PhysicalKey"]
    switch_core -->|"uses"| Engine["engine::Engine"]
    switch_win -->|"implements"| InputBackend
    switch_win -->|"uses"| KeyEvent
    switch_win -->|"uses"| Control
    switch_win -->|"uses"| BackendError
    switch_win -->|"delegates to"| Inject["inject::send_keys"]
    switch_win -->|"delegates to"| Hook["hook::KeyboardHook"]
```

`switch-core`'s `Cargo.toml` lists only serialization, JSON parsing, thiserror, and chrono — no `windows`, no Win32 bindings, no FFI. That is the guarantee that keeps the core testable offline.

`switch-win` depends on the `windows` crate for `WH_KEYBOARD_LL`, `SetWindowsHookExW`, `PostThreadMessageW`, and related structures.

**Diagram sources**
- [Cargo.toml (core):1-10](file://crates/core/Cargo.toml#L1-L10)
- [lib.rs (core):1-21](file://crates/core/src/lib.rs#L1-L21)

**Section sources**
- [Cargo.toml (core):1-10](file://crates/core/Cargo.toml#L1-L10)
- [lib.rs (core):1-21](file://crates/core/src/lib.rs#L1-L21)

## Performance Considerations

- **Per-event overhead in the hook:** the hot path acquires `HANDLER` twice — once to clone the handler, once to invoke it. This is deliberate: the acquisition is kept shorter than the expensive rule-evaluation work. Note that in the current `dispatch` the guard is dropped before `handler.lock()`, so the rule engine does *not* block other events from being queued.
- **Clock access is near-zero cost:** `now_ms()` touches `Instant::elapsed` only once per process due to `OnceLock`; every subsequent call is a couple of u64 operations on already-computed millisecond counts.
- **Stale-gap reset is linear in `rules.len()`** plus linear in `armed` slots, which is bounded by the number of configured hotkeys — acceptable given that it runs at most once per multi-second silence.
- **`Control::Stop` requires cooperative yielding.** The hook loop continues draining messages after `PostQuitMessage(0)`; if an application processes its own queue aggressively, the transition from "processing" to "exiting" can take arbitrarily long. Ports should not assume `Control::Stop` halts the pump instantaneously.
- **`inject` is a best-effort probe.** Its default implementation returns `Unsupported`, and the real implementation wraps `SendInput`. Failures here should not crash the engine; they are logged and ignored, since the primary input channel remains the hook.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

### Symptom: `listen()` never returns

The hook thread is blocked on `GetMessageW`. This is expected when no event ever arrives — for example, when the target application has focus and the hook context is valid, or conversely when elevation is required and the hook is silently non-functional. The fix is usually one of:

- Run elevated so `SetWindowsHookExW(WH_KEYBOARD_LL, ...)` succeeds. Verify `listen` returns `Err(BackendError::Listen(...))` rather than succeeding silently.
- Drive the backend from tests using the mock pattern so you can assert `listen` returns without a real foreground window.
- Use `stop_listen()` from a separate thread when you know no further events will arrive — the comment in `win::lib.rs` explains this is required precisely because "when the user releases their hands, new events won't arrive and the thread will never wake up."

### Symptom: Synthesized keystrokes match their own rules

This indicates `ignore_injected` is `false` while synthetic input is being generated. The default configuration sets `ignore_injected: true`, so check whether the config file overrides it (the schema documents the key as `"ignore_injected"`).

### Symptom: Double-hotkeys fail after switching away to UAC/fullscreen

The stale-gap heuristic (`STALE_GAP_MS = 3000`) is resetting `armed` state because `last_event_ms` fell behind. This is **correct** behaviour — the old foreground window no longer owns the hook context, so preserving partial states would produce phantom activations. The remedy is not to raise the constant, but to accept that a long UI switch is a context break.

### Symptom: `Control::Stop` seems to leave the hook installed

`PostQuitMessage` is posted and the message loop eventually exits, calling `UnhookWindowsHookEx`. If the hook appears still installed, the most likely cause is that `quit()` was called before `HOOK_THREAD` was populated — but the current code guards with `if id != 0`, so a premature call simply becomes a no-op rather than a crash. Retest that `listen` was actually entered and `pump_messages` reached the store line.

**Section sources**
- [hook.rs:68-121](file://crates/win/src/hook.rs#L68-L121)
- [lib.rs (win):49-51](file://crates/win/src/lib.rs#L49-L51)
- [config.rs:44-58](file://crates/core/src/config.rs#L44-L58)

## Conclusion

The input abstraction boundary consists of four tightly scoped pieces:

1. `KeyEvent` — a four-field POD that fully normalises a keystroke before it reaches any rule logic, with `injected` and `at_ms` doing the heavy lifting of distinguishing synthetic input and supplying monotonic time.
2. `Control { Pass, Consume, Stop }` — a complete three-way contract over the message pump, where `Stop` is advisory and drains the pump cooperatively.
3. `InputBackend` — the owned trait the engine consumes, with `listen` blocking, `inject` optional/default-failing, and `now_ms` exposing the pinned clock.
4. `BackendError` — an explicitly categorised error enum separating IO, threading, and win32-call failures so each can be handled according to its semantics.

The only production backend today is `WindowsBackend` / `KeyboardHook`, gated implicitly by virtue of existing solely in the `switch-win` crate. The main porting hazards are well-constrained: preserve the `injected` flag distinction, anchor timestamps to a monotonic clock (`Instant`), respect the cooperative nature of `Control::Stop`, and decide deliberately whether `close()` becomes an explicit join operation (it is absent from the current trait, which is a genuine porting risk rather than accidental omission). The mock-backend sketch above gives a safe template for replacing the Windows implementation with a deterministic tester without touching the rule engine or the hardware.

[No sources needed since this section summarizes without analyzing specific files]

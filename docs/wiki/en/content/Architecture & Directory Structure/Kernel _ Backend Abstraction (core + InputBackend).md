# Kernel / Backend Abstraction (core + InputBackend)

<cite>
**Referenced Files in This Document**
- [lib.rs](file://crates/core/src/lib.rs)
- [input.rs](file://crates/core/src/input.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [action.rs](file://crates/core/src/action.rs)
- [config.rs](file://crates/core/src/config.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [hook.rs](file://crates/win/src/hook.rs)
- [main.rs](file://crates/app/src/main.rs)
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

The crate design deliberately keeps the keyboard switching kernel platform-independent and forces all operating-system interaction behind `InputBackend`. The core module exports only abstract events, rule state, fire information, action resolution, clipboard contracts, and configuration shapes; it never imports Windows APIs.

`WindowsBackend` in the Win crate is the only Windows-backed `InputBackend`: it wraps a static low-level hook thread and forwards `listen` and `inject` to OS-specific code. `main.rs` constructs that backend, builds rules from configuration, installs the `Engine` handler, and then delegates remaining work — clipboard recoding, synthetic key generation, and child-process launching — to stable interfaces defined in the core.

This document explains:

- Why trait-based input abstraction separates logic from platforms.
- Which types are re-exported from `crates/core/src/lib.rs`.
- The exact contracts of `InputBackend::listen` and `inject`, including error handling and thread-safety expectations.
- How Windows routing turns a `WH_KEYBOARD_LL` callback into `Engine::on_key`.
- The full end-to-end pipeline from physical press to `QEX_*` environment variables and clipboard recoding.
- Cross-cutting policies: the 3-second stale gap, armed double-tap tracking, held-key consumption, and injection-loop prevention.
- What a new non-Windows backend must implement, with a skeleton contract and test checklist.

## Project Structure

```mermaid
graph TB
    Core["crates/core<br/>Kernel"]
    Win["crates/win<br/>Windows platform layer"]
    App["crates/app<br/>(switch.exe)<br/>CLI + tray + worker"]
    Config["Config file<br/>config.json"]

    App --> Config
    App --> Win
    App --> Core
    Win --> Core

    subgraph CoreModules
        LibReexport["Public surface<br/>lib.rs"]
        Engine["State machine<br/>engine.rs"]
        Action["Action launcher<br/>action.rs"]
        ClipboardContract["Clipboard + hotkeys traits"]
        Recoder["Recode pipeline"]
        SpecTypes["PhysicalKey, Side, Spec<br/>hotkey.rs"]
        InputAbstraction["InputBackend<br/>input.rs"]
    end

    Core --> LibReexport
    Core --> Engine
    Core --> Action
    Core --> ClipboardContract
    Core --> Recoder
    Core --> SpecTypes
    Core --> InputAbstraction
```

The root comment in `lib.rs` states the contract directly: the kernel contains engine-state matching plus pure action execution, while the platform stays out. `lib.rs` declares its modules, then re-exports `Engine`, `Fire`, `Outcome`, `Rule`, `RuleKind`, `Config`, `PhysicalKey`-adjacent hotkey types, and the input abstraction group: `KeyEvent`, `Control { Pass, Consume, Stop }`, `EventHandler`, and `BackendError`.

**Section sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)

## Core Components

### Public Surface Re-exported by the Kernel

| Symbol | Source | Responsibility |
|---|---|---|
| `Engine` | `engine.rs` | Maintains armed slots, per-rule episodes, held keys, enabled and muted flags, and timestamp ordering; returns `Outcome` per event. |
| `Rule` | `engine.rs` | One matchable combination: kind, spec, press count, window, consume flag. |
| `RuleKind` | `engine.rs` | `Hotkey` or `DoubleHotkey`. |
| `Fire` | `engine.rs` | Immutable description of one matched rule, emitted without references to internal state. |
| `Outcome` | `engine.rs` | Fan-out container: zero or more `Fire`s plus whether this event should be hidden. |
| `Config` | `config.rs` | Configuration structure holding both hotkey specs, window timing, consume behavior, injected-input policy, log path, and default actions. |
| `KeyId`, `PhysicalKey`, `Side`, `Spec`, `SpecError` | `hotkey.rs` | Hotkey grammar, physical key identity including left/right distinction, and spec validation/display. |
| `KeyEvent` | `input.rs` | Raw key identification, press/release direction, synthetic flag, and monotonic start time. |
| `Control` | `input.rs` | Handler response: `Pass`, `Consume`, or `Stop`. |
| `EventHandler` | `input.rs` | Shared, lockable closure returning `Control`. |
| `InputBackend` | `input.rs` | Platform trait for listening and injecting. |
| `BackendError` | `input.rs` | Listen, unknown-key, inject, clipboard, and unsupported-platform errors. |
| `now_ms` | `input.rs` | Process-monotonic millisecond clock shared through `OnceLock`. |

The public surface does not expose internal engine fields such as `armed`, `held`, or `ignore_injected`; they are reachable only through `new`, `on_key`, `rules`, `is_enabled`, and `set_enabled`.

**Section sources**
- [lib.rs:9-21](file://crates/core/src/lib.rs#L9-L21)
- [input.rs:9-59](file://crates/core/src/input.rs#L9-L59)
- [engine.rs:8-106](file://crates/core/src/engine.rs#L8-L106)
- [config.rs:14-68](file://crates/core/src/config.rs#L14-L68)

### The `InputBackend` Trait Contract

```mermaid
classDiagram
    class KeyEvent {
        +PhysicalKey key
        +bool down
        +bool injected
        +u64 at_ms
    }

    class Control {
        <<enumeration>>
        Pass
        Consume
        Stop
    }

    class EventHandler {
        <<Arc+Mutex closure>>
        "FnMut(KeyEvent) -> Control<br/>Must be Send"
    }

    class BackendError {
        <<enumeration>>
        Listen(String)
        UnknownKey(String)
        Inject(String)
        Clipboard(String)
        Unsupported
    }

    class InputBackend {
        <<trait>>
        +listen(on_event) Result~() , BackendError~
        +inject(keys, down) Result~() , BackendError~
    }

    class WindowsBackend {
        -KeyboardHook hook
        +new() Self
    }

    class KeyboardHook {
        +listen(on_event) Result~() , BackendError~
    }

    EventHandler --> KeyEvent : "produces"
    EventHandler --> Control : "returns"
    InputBackend --> BackendError : "uses"
    InputBackend --> EventHandler : "calls"
    InputBackend --> KeyEvent : "wraps"
    InputBackend <|-- WindowsBackend : "implements"
    WindowsBackend --> KeyboardHook : "owns"
    KeyboardHook --> InputBackend : "also implements"
```

**Diagram sources**
- [input.rs:9-59](file://crates/core/src/input.rs#L9-L59)
- [lib.rs:22-51](file://crates/win/src/lib.rs#L22-L51)
- [hook.rs:28-46](file://crates/win/src/hook.rs#L28-L46)

#### `listen(&mut self, on_event)`

| Aspect | Contract |
|---|---|
| Ownership | Receives `&mut self`; the backend may keep the instance for the listener lifetime. |
| Blocking behavior | Must block the calling thread until `Control::Stop` is returned from the handler or an unrecoverable backend failure occurs. |
| Lifecycle | Every successful subscription ends with an explicit unregistration, either after `Stop` or when an error occurs. |
| Error contract | Returns `Err(BackendError::Listen(...))` if registration fails; inner message is intended for diagnostics. |
| Thread safety | `self` is moved into the listener loop, but `EventHandler` carries `Send`. The Windows implementation stores the handler in a static mutex and dispatches it synchronously within its own message-pump thread. |
| Handler lifecycle | The handler owns `Engine`, so it mutates engine state inside each dispatched call. The hook wrapper acquires the static handler lock briefly, clones it, then drops the static lock before calling into the per-handler `Arc<Mutex<...>>`. |
| Cancellation | Callers stop the loop indirectly by returning `Control::Stop` from the last invoked `EventHandler`. A separate `stop_listen()` helper posts `WM_QUIT` into the hook thread even without a live `InputBackend` instance. |

`InputBackend::listen` has no default implementation, forcing every backend to supply it.

#### `inject(&self, keys: &[PhysicalKey], down: bool)`

| Aspect | Contract |
|---|---|
| Ownership | Borrowed immutable reference; designed for repeated use during recode and word-selection sequences. |
| Default | Returns `Err(BackendError::Unsupported)` unless overridden. |
| Windows behavior | Forwards to `inject::send_keys`, which uses `SendInput`. It can therefore fail with `BackendError::Inject(...)` when the system cannot post the event. |
| Error propagation | Recode calls propagate it back through `BackendError`, which `main.rs` logs rather than panicking. |
| Thread expectations | Synthesized input must not re-enter the same hook handler as meaningful keystrokes unless `ignore_injected` permits it; otherwise it would create a recursive match-and-fire cycle. |

Because the default returns `Unsupported`, a new backend can safely provide only `listen` during initial integration.

#### Thread-safety summary

`EventHandler = Arc<Mutex<dyn FnMut(KeyEvent) -> Control + Send>>` guarantees:

1. Multiple threads can share the handler.
2. Only one thread can mutate handler state at a time.
3. Handlers may run on the event-dispatch thread.
4. Long-running work in the handler blocks subsequent events; Windows terminates the hook if a callback takes too long.

`InputBackend` itself extends `Send`, allowing ownership to cross thread boundaries when necessary.

**Section sources**
- [input.rs:33-56](file://crates/core/src/input.rs#L33-L56)
- [lib.rs:22-51](file://crates/win/src/lib.rs#L22-L51)
- [hook.rs:46-73](file://crates/win/src/hook.rs#L46-L73)

## Architecture Overview

```mermaid
sequenceDiagram
    participant User as "User / OS"
    participant Hook as "WH_KEYBOARD_LL"
    participant HookThread as "Message pump thread"
    participant Dispatcher as "dispatch → EventHandler"
    participant Engine as "Engine::on_key"
    participant MainHandler as "main.rs handler"
    participant Outcome as "Output side effects"
    participant OS as "Applications / Clipboard"

    User->>Hook: Physical keypress
    Hook->>HookThread: TranslateMessage + DispatchMessage
    HookThread->>Hook: hook_proc(code == HC_ACTION)
    Hook->>Dispatcher: Wrap KBDLLHOOKSTRUCT into KeyEvent
    Dispatcher->>Engine: Handle on owned copy of handler closure
    Engine-->>MainHandler: Control
    alt Control::Consume
        MainHandler-->>HookThread: LRESULT(1)
        HookThread-->>OS: Suppress native delivery
    else Control::Pass
        HookThread->>OS: CallNextHookEx
    else Control::Stop
        HookThread-->>Hook: PostQuitMessage + return suppressed result
        HookThread-->>OS: Unregister hook
    end
```

**Diagram sources**
- [hook.rs:97-121](file://crates/win/src/hook.rs#L97-L121)
- [hook.rs:86-95](file://crates/win/src/hook.rs#L86-L95)
- [input.rs:20-31](file://crates/core/src/input.rs#L20-L31)

On Windows, `KeyboardHook` holds no runtime state other than the static handler slot. Its `listen` implementation updates that slot, starts the message loop, and clears the handler before returning. The hook callback decodes the virtual-code and extended-flag information into `PhysicalKey`, sets `down` from `LLKHF_UP`, copies `LLKHF_INJECTED` into `KeyEvent.injected`, and timestamps it with `now_ms`.

```mermaid
flowchart TD
    Start([Engine::on_key]) --> CheckInjected{"ignore_injected<br/>and injected?"}
    CheckInjected -->|Yes| ReturnEmpty["Return default Outcome"]
    CheckInjected -->|No| Stale{"Gap between<br/>previous event<br/>exceeds STALE_GAP_MS?"}
    Stale -->|Yes| Reset["Clear held, armed and episode state"]
    Stale -->|No| UpdateTime["Save last_event_ms"]
    Reset --> UpdatedTime["Update last_event_ms"]
    UpdatedTime --> Enabled{"Enabled?"}
    Enabled -->|No| ClearAndReturn["Reset and return default Outcome"]
    Enabled -->|Yes| IsRelease{"ev.down == false?"}
    IsRelease -->|Yes| ReleaseLogic["Erase matching held entry<br/>consume only if previously hidden;<br/>once hands are empty (toggles excluded),<br/>single rules with an intact episode emit Fire"]
    IsRelease -->|No| IsAutoRepeat{"Same key already held?"}
    IsAutoRepeat -->|Yes| PropagateConsume["Propagate existing hidden flag"]
    IsAutoRepeat -->|No| PushHeld["Push Held{key:false}"]
    PushHeld --> EpisodeUp["Update the single-rule episode:<br/>a key outside the group sets foreign,<br/>the full group sets complete"]
    EpisodeUp --> ArmClear["Discard armed slot<br/>if rule rejects extra key"]
    ArmClear --> TryRules{"Any double rule completes?"}
    TryRules -->|Double window ok| Fire["Add Fire"]
    TryRules -->|Double needs first tap| Arm["Record Armed at_ms + pressed"]
    TryRules -->|No match| Finish["Keep armed slots"]
    Fire --> SetHidden{"rule.consume?"}
    SetHidden -->|Yes| MarkHidden["Mark consumed<br/>and hold flag true"]
    SetHidden -->|No| Finish
    MarkHidden --> Finish
    ReleaseLogic --> End([Outcome])
    PropagateConsume --> End
    Finish --> End
    ReturnEmpty --> End
    ClearAndReturn --> End
```

**Diagram sources**
- [engine.rs:108-150](file://crates/core/src/engine.rs#L108-L150)
- [engine.rs:268-466](file://crates/core/src/engine.rs#L268-L466)

The state machine enforces four main constraints before producing `Fire`:

1. Synthetic events can be rejected entirely through `ignore_injected`.
2. Events separated by more than `STALE_GAP_MS = 3_000` clear any partially held, armed or episode state.
3. An unexpected key between the two halves of a double-tap clears only the affected armed slot.
4. A single-key rule waits until the hands are empty: the episode only fires on the release that leaves `held` with no non-toggle key, and a key outside the group disqualifies the whole episode until everything is released.

**Section sources**
- [engine.rs:8-106](file://crates/core/src/engine.rs#L8-L106)
- [engine.rs:92-216](file://crates/core/src/engine.rs#L92-L216)
- [hook.rs:97-121](file://crates/win/src/hook.rs#L97-L121)

## Detailed Component Analysis

### Windows Backing of `InputBackend`

`WindowsBackend` is intentionally minimal. It constructs a default `KeyboardHook` and delegates both operations:

- `listen` → `KeyboardHook::listen`.
- `inject` → `inject::send_keys(keys, down)`.

It also exposes `stop_listen()`, a process-wide function that posts `WM_QUIT` into the hook's message-pump thread. That function exists because a `KeyboardHook` cannot reliably wake a blocked `listen` from another thread; instead, it relies on the statically recorded thread ID.

```mermaid
sequenceDiagram
    participant Main as "main.run"
    participant WinBackend as "WindowsBackend"
    participant Hook as "KeyboardHook"
    participant StaticSlot as "HANDLER static"
    participant Pump as "pump_messages thread"
    participant Callback as "hook_proc"
    participant Inject as "inject::send_keys"

    Main->>WinBackend: new()
    WinBackend-->>Main: WindowsBackend
    Main->>WinBackend: listen(handler)
    WinBackend->>Hook: listen(handler)
    Hook->>StaticSlot: Store EventHandler
    Hook->>Pump: SetWindowsHookExW + GetMessage loop
    Pump->>Callback: WH_KEYBOARD_LL messages
    Callback->>StaticSlot: dispatch → get EventHandler
    StaticSlot-->>Callback: cloned handler
    Callback->>Pump: Return Pass / Consume / Stop
    Main->>WinBackend: inject(keys, down)
    WinBackend->>Inject: send_keys
    Inject-->>WinBackend: Ok or BackendError
```

**Diagram sources**
- [lib.rs:22-51](file://crates/win/src/lib.rs#L22-L51)
- [hook.rs:46-73](file://crates/win/src/hook.rs#L46-L73)
- [hook.rs:74-96](file://crates/win/src/hook.rs#L74-L96)
- [hook.rs:97-121](file://crates/win/src/hook.rs#L97-L121)

The hook callback returns `LRESULT(1)` for suppressed events so applications do not receive them. When the handler returns `Control::Stop`, the hook posts its own quit message and still suppresses the current event.

`KeyboardHook` satisfies `InputBackend`, making it usable where only a listening endpoint is needed — for example, recording a hotkey without forwarding injections.

**Section sources**
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)

### How `main.rs` Obtains and Drives the Engine

`main.rs` loads configuration, opens the journal, resolves actions, and then runs a background task loop while calling `backend.listen(handler)`. The actual wiring is important:

1. Build `ActionConfig` from `Config.hotkey`, `double_hotkey`, `consume_hotkey`, and optional `double_action`.
2. Resolve absolute vs relative program paths using the config directory, executable directory, and system search behavior.
3. Create `Engine::new(rules, ignore_injected)`.
4. Register the `EventHandler` closure as `move |event| -> Control`.
5. Inside that closure, call `engine.on_key(event)` and convert `consume` to `Control::Consume`, otherwise `Pass`.
6. Spawn a named worker thread (`worker`) that receives `Task::Deliver(Fire)` and performs I/O-heavy work outside the hook dispatcher; every task body it runs goes through `guarded`.
7. Block on `backend.listen(...)`, join the worker, and map the resulting `BackendError` to user-facing text. If the worker died, `run()` returns `рабочий поток умер: перекодировка больше невозможна`, and the process exits together with the tray icon.

`deliver` is executed in the named worker thread so journaling, clipboard access, child spawning, and synthetic key delays do not starve the hook callback. No bare `println!` calls are left on the worker paths: the console only sees the journal mirror, and one panicking task no longer stops the thread ([main.rs:1072-1121](file://crates/app/src/main.rs#L1072-L1121), [main.rs:1195-1206](file://crates/app/src/main.rs#L1195-L1206), [main.rs:930-981](file://crates/app/src/main.rs#L930-L981)).

**Section sources**
- [main.rs:560-676](file://crates/app/src/main.rs#L560-L676)

### Full Event Pipeline: Press to Environment Variables

```mermaid
sequenceDiagram
    participant OS as "Windows keyboard subsystem"
    participant Hook as "hook_proc"
    participant VK as "vk::decode"
    participant Handler as "main.rs EventHandler"
    participant Engine as "Engine::on_key"
    participant Deliver as "worker deliver"
    participant Recode as "recode_selection"
    participant Action as "action::run"
    participant Child as "stub.exe"

    OS->>Hook: KBDLLHOOKSTRUCT
    Hook->>VK: Decode vkCode + extended flag
    VK-->>Hook: PhysicalKey or none
    Hook->>Handler: Dispatch KeyEvent
    Handler->>Engine: on_key(KeyEvent)
    Engine-->>Handler: Outcome
    Handler->>HookThread: Return Control
    alt Outcome.fires has entries
        Handler->>Deliver: Task::Deliver(Fire)
        Deliver->>Deliver: wait_hotkey_release
        Deliver->>Recode: Ctrl+C snapshot → recode → Ctrl+V → restore
        Deliver->>Action: resolve + spawn
        Action->>Child: env(QEX_RULE, QEX_SPEC, QEX_KEYS, QEX_AT_MS)
        Action-->>Deliver: pid status line
    else Empty
        Handler-->>HookThread: No action
    end
```

**Diagram sources**
- [hook.rs:97-121](file://crates/win/src/hook.rs#L97-L121)
- [engine.rs:92-216](file://crates/core/src/engine.rs#L92-L216)
- [main.rs:560-790](file://crates/app/src/main.rs#L560-L790)
- [action.rs:15-99](file://crates/core/src/action.rs#L15-L99)

`Action::describe` converts a `Fire` into the `QEX_*` environment variable map:

| Variable | Value |
|---|---|
| `QEX_RULE` | `hotkey` or `double_hotkey` |
| `QEX_SPEC` | Human-readable spec such as `ctrl+shift` |
| `QEX_KEYS` | Plus-separated display names from `PhysicalKey::display` |
| `QEX_AT_MS` | Monotonic start-time value associated with the match |

`Action::resolve` handles three path strategies: absolute path, path relative to the configuration directory, and relative to the executable directory. Relative binaries additionally try their original extension plus `.exe`. The resolved working directory is the configuration directory, and `spawn` attaches configured `env` alongside the `QEX_*` variables. On Windows, child processes launch with the hidden-console creation flag so triggering a hotkey does not unexpectedly open terminal windows.

Clipboard recoding runs before the external action. It waits for physical modifier release, captures the clipboard backup, attempts selection-fallback via the right-Ctrl shortcut if no selection was found, recodes according to the configured mapping, pastes, restores the original buffer type, and finally launches the configured stub action.

**Section sources**
- [action.rs:15-99](file://crates/core/src/action.rs#L15-L99)
- [main.rs:677-839](file://crates/app/src/main.rs#L677-L839)

### Stale-Gap Expiry Policy (`STALE_GAP_MS = 3_000`)

`STALE_GAP_MS` protects against UI scenarios where the hook cannot observe all inputs, such as UAC elevation dialogs or fullscreen security prompts. The relevant logic is:

1. Before updating internal state, compare `ev.at_ms` to `last_event_ms`.
2. If the difference exceeds 3 seconds, call `reset()`, which clears `held`, fills `armed` with `None`, returns every `episode` to its default and forgets the open Caps press.
3. Then store the current timestamp regardless of enabled/disabled state.
4. If disabled or muted, reset again immediately and return an empty outcome.

Test evidence shows that a physically held control key is cleared when the next observed event arrives after the threshold, so a later correct combo requires a fresh physical press after resume rather than resurrecting the earlier one.

**Section sources**
- [engine.rs:105-110](file://crates/core/src/engine.rs#L105-L110)
- [engine.rs:268-285](file://crates/core/src/engine.rs#L268-L285)
- [engine.rs:531-542](file://crates/core/src/engine.rs#L531-L542)

### Armed-Slot Tracking in `Armed`

`Engine::armed` is a slot vector indexed by rule position, not keyed by spec. Each entry stores:

- `at_ms`: the timestamp of the first qualifying press.
- `keys`: the currently active key stack when that press occurred.

A second press qualifies only when:

- The current timestamp minus `at_ms` does not exceed `Rule::window_ms`.
- Both press snapshots contain the same physical keys, including left/right distinctions.
- No unrelated key arrived in between; otherwise the slot is explicitly set back to `None`.

The first tap of a double-hotkey never fires and is never marked consumed, because the final intent is unknown at that moment.

**Section sources**
- [engine.rs:14-21](file://crates/core/src/engine.rs#L14-L21)
- [engine.rs:57-61](file://crates/core/src/engine.rs#L57-L61)
- [engine.rs:143-190](file://crates/core/src/engine.rs#L143-L190)
- [engine.rs:165-216](file://crates/core/src/engine.rs#L165-L216)

### Held-Key Consumption

Held keys are tracked separately from rules. `Engine::held` remembers each press together with whether its output was requested to be hidden. Three behaviors depend on this:

1. **Initial press.** Only a completed double rule (and the Caps tap policy) can request hiding, so the matching `Held.hidden` bit becomes true there. A single-key rule hides nothing: its decision is taken on release, after the presses already reached the applications — the `single_rule_hides_nothing` test pins this as a contract rather than an accident.
2. **Auto-repeat.** A subsequent press of the same held key reports no `Fire` but preserves the previous `consume` decision.
3. **Release.** A release matches a held key; if hidden, `Outcome.consume` is true so the application does not see an unmatched key-up. Once removed from `held`, further releases are transparent.

Two tests verify that releasing a hidden modifier does not silently leave an inconsistent modifier state, and that a second physical completion after release is treated as a new eligible closure.

**Section sources**
- [engine.rs:42-51](file://crates/core/src/engine.rs#L42-L51)
- [engine.rs:142-150](file://crates/core/src/engine.rs#L142-L150)
- [engine.rs:288-300](file://crates/core/src/engine.rs#L288-L300)
- [engine.rs:447-464](file://crates/core/src/engine.rs#L447-L464)
- [engine.rs:762-778](file://crates/core/src/engine.rs#L762-L778)

### How `ignore_injected` Breaks Synthetic Loops

Synthetic input generated by recode is marked `injected = true`. If the engine treated it like real hardware input, the following unsafe cycle could appear:

1. Real hotkey matches → engine fires.
2. `main.rs` invokes recode.
3. Recode synthesizes `Ctrl+C` and `Ctrl+V`.
4. Hook observes synthesized `Ctrl+C`.
5. If that combination also matches a rule, another fire begins.
6. Clipboard operations and child processes repeat indefinitely.

The fix is two layers:

- `Engine::on_key` returns immediately with an empty outcome when `ignore_injected` is enabled and `ev.injected` is set.
- The engine’s default construction uses `true`, so ordinary users are protected even before application code adds safeguards.

Tests confirm that an injected press does not complete a `ctrl+shift` combination, while an engine created with `ignore_injected = false` accepts it.

**Section sources**
- [engine.rs:92-106](file://crates/core/src/engine.rs#L92-L106)
- [engine.rs:447-466](file://crates/core/src/engine.rs#L447-L466)
- [config.rs:49-68](file://crates/core/src/config.rs#L49-L68)

## Dependency Analysis

```mermaid
graph LR
    App["crates/app/main.rs"]
    WinLib["crates/win/lib.rs"]
    WinHook["crates/win/hook.rs"]
    CoreLib["crates/core/lib.rs"]
    CoreInput["crates/core/input.rs"]
    CoreEngine["crates/core/engine.rs"]
    CoreAction["crates/core/action.rs"]
    CoreConfig["crates/core/config.rs"]

    App --> CoreLib
    App --> WinLib
    WinLib --> CoreInput
    WinLib --> WinHook
    WinHook --> CoreInput
    CoreLib --> CoreEngine
    CoreLib --> CoreAction
    CoreLib --> CoreConfig
    CoreEngine --> CoreInput
    CoreEngine --> CoreConfig
    CoreEngine --> CoreInput
    CoreAction --> CoreConfig
    CoreAction --> CoreEngine
```

**Diagram sources**
- [lib.rs:9-21](file://crates/core/src/lib.rs#L9-L21)
- [input.rs:9-15](file://crates/core/src/input.rs#L9-L15)
- [engine.rs:1-10](file://crates/core/src/engine.rs#L1-L10)
- [action.rs:1-8](file://crates/core/src/action.rs#L1-L8)
- [config.rs:1-8](file://crates/core/src/config.rs#L1-L8)
- [lib.rs:1-10](file://crates/win/src/lib.rs#L1-L10)
- [hook.rs:1-11](file://crates/win/src/hook.rs#L1-L11)

Important structural points:

- The kernel depends downward on hotkeys, clipboard contracts, journals, and recode, but never on platform crates.
- `WindowsBackend` depends on `switch_core::input` and `switch_core::hotkey`, but not on `switch_core::engine`. Routing lives in the application layer.
- `Engine` depends on `KeyEvent` and `PhysicalKey`/`Spec`; nothing in `Engine` knows about `SendInput`, hooks, or clipboard APIs.
- `Action::run` depends only on `Action`, `Fire`, and standard-process APIs.
- Circular dependencies do not exist between these four top-layer components.

**Section sources**
- [lib.rs:9-21](file://crates/core/src/lib.rs#L9-L21)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [hook.rs:1-27](file://crates/win/src/hook.rs#L1-L27)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Performance Considerations

The implementation makes several deliberate performance choices around hook-thread latency:

| Concern | Current behavior | Rationale |
|---|---|---|
| Rule matching | Iterates over registered rules once per pressed key. | Keeps matching fast and deterministic; suitable for typical user-configured lists. |
| `EventHandler` locking | The static handler mutex is released before invoking the closure, and the closure itself holds its own `Arc<Mutex<...>>`. | Prevents the hook callback from blocking other queued callbacks longer than necessary. |
| State mutation | Engine mutations happen only inside the caller-owned handler lock. | Eliminates contention beyond one critical section per event. |
| Action execution | External process spawning and clipboard recoding run on a separate worker thread driven by `mpsc`. | Keeps hook-return decisions free of disk, IPC, and blocking IO. |
| Journal logging | Logs occur in `deliver`, not in `on_key`. | Reduces synchronous file writes from the lowest hook level. |
| Injection delays | `hold_ms` and `settle_ms` parameters limit how long synthetic presses remain asserted. | Avoids leaving modifiers stuck for an arbitrarily long time. |
| Forced release | Physical modifier release is retried up to 1.5 seconds, then forcefully released with synthetic key-ups. | Ensures later synthetic injections behave predictably instead of compounding modifier state. |
| Stale-gap reset | After a large time gap, engine clears held and armed state eagerly. | Prevents ghost combinations from firing after unobserved app-switch or elevation scenarios. |

Potential optimization targets for very large rule sets include indexing rules by primary key and filtering armed slots by partial-spec membership, while keeping constant-time per-event dispatch intact.

**Section sources**
- [engine.rs:111-190](file://crates/core/src/engine.rs#L111-L190)
- [hook.rs:86-95](file://crates/win/src/hook.rs#L86-L95)
- [main.rs:581-676](file://crates/app/src/main.rs#L581-L676)
- [main.rs:677-755](file://crates/app/src/main.rs#L677-L755)

## Troubleshooting Guide

| Symptom | Likely cause | Where to look |
|---|---|---|
| Rules never fire under automation | Synthetic input arriving with `injected = true` while `ignore_injected` remains enabled. | `ignore_injected` defaults and engine early-return. |
| Double-tap never triggers after typing anything else | Another key cleared the armed slot for that rule. | `Rule::accepts` branch clearing `armed[i]`. |
| Hotkey appears to work after a UAC dialog but ignores previous modifiers | More than `STALE_GAP_MS` elapsed, causing `reset`. | Stale-gap comparison and `reset`. |
| Modifier remains sticky after automation fails | Timeout reached while waiting for release and synthetic key-up failed. | `wait_for_release` and `force_release` branches. |
| Clipboard reads old contents | Selection settlement period shorter than application read time. | `settle_ms` passed into `recode_selection`. |
| Hotkey triggers recursively | Missing or incorrect `ignore_injected` setting combined with injected-recycling behavior. | Engine injection check and clipboard recode path. |
| Action child process spawns a visible console | Non-Windows build or missing creation flag. | `CommandExt::creation_flags`. |
| `listen` returns immediately without receiving events | Hook registration failed with `BackendError::Listen`. | `SetWindowsHookExW` error mapping. |

The journal records listen start, fired rules, recode results, recode errors, and action outcomes, making it possible to trace which stage stopped processing.

**Section sources**
- [engine.rs:92-118](file://crates/core/src/engine.rs#L92-L118)
- [engine.rs:143-163](file://crates/core/src/engine.rs#L143-L163)
- [main.rs:581-790](file://crates/app/src/main.rs#L581-L790)

## Conclusion

The central design decision is that kernel matching logic belongs in a closed trait boundary. `InputBackend` separates event collection and injection from `Engine` state transitions, rule evaluation, and action launching. As a result:

- `Engine` can be tested deterministically using `KeyEvent` and `PhysicalKey` alone.
- `Action::run` consumes only `Fire`, keeping the child-launch layer isolated.
- Windows integration is confined to `WindowsBackend`, `KeyboardHook`, `vk::decode`, and `inject::send_keys`.
- A future macOS or Linux implementation must provide `KeyEvent` producers and `Control` semantics without touching `Engine` internals.
- Synthetic-input loops are prevented structurally by marking injected events and gating them behind an `ignore_injected` policy.

Future maintainers should preserve the rule: no platform import above the kernel, no direct hook API inside `Engine`, and every synthetic keystroke flow observable through the same `InputBackend` interface.

[No sources needed since this section summarizes without analyzing specific files]

## Appendices

### New `InputBackend` Implementer Checklist

1. **Provide a blocking subscriber**
   - Supply `listen(&mut self, on_event)` that registers an OS-native hook or stream.
   - Invoke `on_event` for every `KeyEvent`.
   - Treat `Control::Consume` as “do not forward this event to the application.”
   - Treat `Control::Stop` as “terminate the event loop and unhook.”
   - Map OS errors to `BackendError::Listen`, `BackendError::Inject`, or `BackendError::Clipboard` with human-readable context.

2. **Satisfy thread-safety expectations**
   - The handler closure must be `Send`.
   - Long-running work must not block the hook thread.
   - If you cannot stop `listen` from another thread, provide your own cancellation mechanism analogous to `stop_listen`, or accept that callers must drive `Control::Stop`.

3. **Implement injection responsibly**
   - Override `inject` whenever synthetic input is supported.
   - Mark newly posted events with `injected = true` so the engine can skip them.
   - Return `BackendError::Inject` on failure instead of ignoring it.
   - Do not let injection enter the same event-stream source without distinguishing artificial input.

4. **Preserve monotonic timestamps**
   - Use a process-start-relative clock similar to `now_ms`, not wall-clock time.
   - Preserve press-release ordering.

5. **Verify event contracts**
   - `KeyEvent.key` identifies only physical keys; virtual translation belongs in the backend.
   - `KeyEvent.down` correctly reflects release after a press.
   - `KeyEvent.injected` is false for genuine hardware and true for simulated input.

6. **Validate lifecycle behavior**
   - `listen` succeeds and fails deterministically under identical conditions.
   - Unhooking occurs after `Stop`, success, or error.
   - Subsequent `listen` replaces prior handlers or fails explicitly.

### Minimal Skeleton Example

A new backend should look structurally like this:

```rust
struct MyBackend { /* platform subscriber handle */ }

impl InputBackend for MyBackend {
    fn listen(&mut self, on_event: EventHandler) -> Result<(), BackendError> {
        // Attach callback
        // Run blocking loop
        // Call on_event(key_event)
        // If on_event returns Control::Stop, break
        // Unhook
        // Clean up state
        Ok(())
    }

    fn inject(&self, keys: &[PhysicalKey], down: bool) -> Result<(), BackendError> {
        Err(BackendError::Unsupported)
    }
}
```

The `inject` default is already sufficient for a bootstrap backend that does not yet need to reproduce keystrokes.

### Contract Test Checklist

| Category | Required test case |
|---|---|
| Lifecycle | Successful `listen` receives one event and stops cleanly. |
| Lifecycle | Registration error returns `BackendError::Listen`. |
| Control | `Control::Pass` lets the application receive the key. |
| Control | `Control::Consume` prevents downstream delivery. |
| Control | `Control::Stop` ends the subscription loop. |
| Threading | Handler can be called concurrently from multiple threads and still mutate owned state. |
| Injection default | `inject` returns `BackendError::Unsupported`. |
| Injection override | Implemented injection posts real OS input and propagates errors. |
| Timestamps | Monotonic milliseconds increase across events. |
| Key identity | Left and right modifiers retain independent identities. |
| Engine compatibility | Engine accepts a minimal `KeyEvent` sequence and produces expected `Outcome`. |
| Loop safety | Injected events are distinguishable from real events through `KeyEvent.injected`. |
| Cleanup | Resources are released after `Stop`, error, or normal return. |

**Section sources**
- [input.rs:33-56](file://crates/core/src/input.rs#L33-L56)
- [lib.rs:22-51](file://crates/win/src/lib.rs#L22-L51)
- [engine.rs:8-106](file://crates/core/src/engine.rs#L8-L106)

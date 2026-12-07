# Project Overview

<cite>
**Referenced Files in This Document**
- [Cargo.toml](file://Cargo.toml)
- [switch.bat](file://switch.bat)
- [crates/core/Cargo.toml](file://crates/core/Cargo.toml)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/app/Cargo.toml](file://crates/app/Cargo.toml)
- [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml)
- [crates/core/src/lib.rs](file://crates/core/src/lib.rs)
- [crates/core/src/engine.rs](file://crates/core/src/engine.rs)
- [crates/core/src/config.rs](file://crates/core/src/config.rs)
- [crates/core/src/hotkey.rs](file://crates/core/src/hotkey.rs)
- [crates/core/src/input.rs](file://crates/core/src/input.rs)
- [crates/core/src/action.rs](file://crates/core/src/action.rs)
- [crates/core/src/journal.rs](file://crates/core/src/journal.rs)
- [crates/core/src/recode.rs](file://crates/core/src/recode.rs)
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/win/src/hook.rs](file://crates/win/src/hook.rs)
- [crates/win/src/vk.rs](file://crates/win/src/vk.rs)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
- [crates/stub/src/main.rs](file://crates/stub/src/main.rs)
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

QEX Switch is a Windows desktop utility that intercepts global keyboard input and remaps typed text by physical key code instead of by current language layout. It is inspired by Punto Switcher, but takes a different path: rather than detecting or assuming an active layout, it maps characters based on the physical location of the pressed key and swaps Russian and English characters bidirectionally. The behavior is defined by configuration rather than hard-coded layout assumptions.

The main audience includes Windows power users who type across Russian and English layouts, developers who need similar interception and remapping inside their own applications, and integrators who want layout-independent switching behavior that can be driven from JSON configuration and custom actions. Compared to existing solutions, QEX Switch aims for configuration-driven rules, explicit rule matching through `Spec`, hotkeys expressed as physical combinations, and arbitrary process activation whose context arrives through environment variables instead of argument parsing.

At its highest level, a user keypress becomes a platform event, then a `KeyEvent`, then rule evaluation through `Engine`, then one or more `Fire` records, which drive outcomes such as text recoding, action spawning, journal logging, tray state updates, or hidden input injection. The project keeps platform-specific logic in `crates/win` while the core decision logic lives in `crates/core` without direct OS dependencies.

This section provides a conceptual model before the module-level analysis. Readers with limited technical background should treat `Engine` as the brain, `Rule`/`RuleKind` as named behaviors, `Spec` as human-readable combination syntax, `KeyEvent` as a single raw keystroke, and `InputBackend` as the operating system boundary.

[No sources needed since this section summarizes purpose and mental model without analyzing specific implementation files]

## Project Structure

The workspace contains four crates:

| Crate | Role | Platform Scope | Notable Public Surface |
|---|---|---:|---|
| `switch-core` | Platform-independent engine, configuration, key specification, hotkey matching, text recoding, logging, and action description | None | `Config`, `Engine`, `Rule`, `RuleKind`, `Fire`, `KeyId`, `PhysicalKey`, `Spec`, `InputBackend`, `KeyEvent`, `Control` |
| `switch-win` | Low-level Windows input hook, virtual-key mapping, clipboard access, focus/window helpers, instance guard, IPC, and input injection | Windows | `WindowsBackend`, `KeyboardHook`, `stop_listen`, and internal modules |
| `switch-app` | Application binary that loads configuration, starts the backend, installs the handler, shows the tray menu, handles CLI signals, and relays results | Mostly Windows | CLI parser, recording mode, tray toggle, restart-on-config-change behavior |
| `switch-stub` | Small demonstrator program used as default action | Cross-platform, Windows popup | Reads `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and `QEX_AT_MS` environment variables |

```mermaid
graph TB
    subgraph "Workspace Root"
        Workspace["Cargo workspace"]
        Bat["switch.bat launcher"]
    end

    subgraph "Platform-Independent Layer"
        Core["switch-core<br/>config + engine + hotkey + recode + journal"]
    end

    subgraph "Windows Layer"
        Win["switch-win<br/>hook + vk + clipboard + inject + ipc + instance"]
    end

    subgraph "Binaries"
        App["switch-app<br/>switch.exe"]
        Stub["switch-stub<br/>stub.exe"]
    end

    Workspace --> Core
    Workspace --> Win
    Workspace --> App
    Workspace --> Stub

    Win --> Core
    App --> Core
    App --> Win
    App --> Stub

    Bat --> App
    Core --> Stub
```

**Diagram sources**
- [Cargo.toml:1-8](file://Cargo.toml#L1-L8)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)
- [switch.bat:1-118](file://switch.bat#L1-L118)

`crates/core` deliberately avoids Windows dependencies. Its package depends only on `serde`, `serde_json`, `thiserror`, and `chrono`. In contrast, `crates/win` directly depends on `switch-core` and the `windows` crate, while `crates/app` pulls in `switch-win` under a Windows target configuration and `crates/stub` pulls in `windows` only when targeting Windows. The core design contract is `InputBackend`; everything below that layer may vary by platform, and everything above can call back into the kernel through `Engine` and `Config`.

**Section sources**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)

## Core Components

### Purpose and Goals

The utility exists to keep Russian and English text consistent when typing physically rather than logically. Its goals include:

- Layout-invariant remapping based on physical Virtual-Key codes instead of assumed active layout detection.
- Rule-based hotkeys where behavior is selected by `Spec` strings such as modifiers plus keys.
- Environment-bridged actions where child processes receive `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and `QEX_AT_MS` without needing to parse application arguments.
- A small executable surface exposing listening, recording, self-testing, signal sending, and configuration diagnostics.
- A Windows-only backend so `switch-core` can remain testable without OS hooks.

### Terminology Model

| Term | Meaning | Where Defined or Used |
|---|---|---|
| `KeyEvent` | Raw keystroke containing physical key, direction, injection flag, and monotonic timestamp | `core::input` |
| `InputBackend` | Trait hiding OS-specific listening and injection | `core::input` |
| `Kernel` style `Engine` | Stores `Rule` objects and matches incoming events against them | `core::engine` |
| `Rule` | Named combination plus timing, consume flag, and press count | `core::engine` |
| `RuleKind` | `Hotkey` or `DoubleHotkey` | `core::engine` |
| `Spec` | Human-readable combination string parsed into `PhysicalKey` tokens | `core::hotkey` |
| `PhysicalKey` | Platform-independent key identifier plus optional left/right side | `core::hotkey` |
| `Fire` | Record describing matched rule, display spec, pressed keys, and timestamp | `core::engine` |
| `Action` | Configured external program, arguments, and environment map | `core::config` |
| `Journal` | Append-only timestamped logger used by app and stub | `core::journal` |
| `recode` | Bidirectional character substitution table keyed by Virtual-Key positions | `core::recode` |

The entry point for cross-crate names is `core::lib.rs`, which re-exports the important types used by the Windows backend and application layer. That file also documents the intent: configuration drives behavior, `hotkey` describes combination syntax, `input` hides OS calls, `engine` maps events to rules, `action` launches programs, `recode` changes typed text, and `config` reads settings.

**Section sources**
- [crates/core/src/lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [crates/core/src/engine.rs:1-90](file://crates/core/src/engine.rs#L1-L90)
- [crates/core/src/config.rs:1-120](file://crates/core/src/config.rs#L1-L120)
- [crates/core/src/hotkey.rs:1-70](file://crates/core/src/hotkey.rs#L1-L70)
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

## Architecture Overview

The runtime follows a clear event-to-outcome path. A keypress is delivered through the Windows low-level keyboard hook into `KeyboardHook`. That produces a `KeyEvent`, which is passed through the application-supplied `EventHandler`. Inside the handler, the `Engine` evaluates every rule using the currently held key sequence. When a rule completes, the app decides whether to recode the clipboard selection or last word, log the event, update tray state, launch an action, or inject synthesized input.

```mermaid
sequenceDiagram
    participant User as "User Keyboard"
    participant Hook as "WH_KEYBOARD_LL / KeyboardHook"
    participant Backend as "WindowsBackend"
    participant Engine as "Engine"
    participant Outcome as "Action / Journal / Clipboard / Tray"

    User->>Hook: Physical key down/up
    Hook->>Backend: decode VK → KeyEvent
    Backend->>Engine: on_key(KeyEvent)
    Engine-->>Backend: Outcome with fires and consume
    Backend-->>Outcome: Control::Pass, Consume, or Stop

    Outcome->>Outcome: Spawn configured process with QEX_* environment
    Outcome->>Outcome: Recode selection or last word
    Outcome->>Outcome: Append timestamped Journal line
    Outcome->>Outcome: Update tray toggle state
```

**Diagram sources**
- [crates/win/src/hook.rs:85-121](file://crates/win/src/hook.rs#L85-L121)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/core/src/input.rs:20-59](file://crates/core/src/input.rs#L20-L59)
- [crates/core/src/engine.rs:70-200](file://crates/core/src/engine.rs#L70-L200)
- [crates/core/src/action.rs:70-99](file://crates/core/src/action.rs#L70-L99)
- [crates/core/src/journal.rs:1-54](file://crates/core/src/journal.rs#L1-L54)

The configuration layer sits between the command-line interface and runtime behavior. The application locates `config.json`, optionally creates defaults, loads `hotkey`, `double_hotkey`, double-press window, consume flags, injected-input handling, logging path, primary action, and optional double action. Relative program paths are resolved relative to the configuration directory and executable directory before being passed to the action runner.

**Section sources**
- [crates/app/src/main.rs:1-138](file://crates/app/src/main.rs#L1-L138)
- [crates/core/src/config.rs:1-180](file://crates/core/src/config.rs#L1-L180)

## Detailed Component Analysis

### Core Kernel: Configuration, Keys, Engine, and Text

`switch-core` is the platform-neutral foundation. It defines how a rule is written, how a combination is parsed, how keys are remembered across presses, how repeated presses become double-tap matches, and how text is swapped without depending on the active input language.

#### Data Model

```mermaid
classDiagram
    class Config {
        +string hotkey
        +string double_hotkey
        +u64 double_press_window_ms
        +bool consume_hotkey
        +bool ignore_injected
        +string log_file
        +Action action
        +Option~Action~ double_action
    }

    class Action {
        +string program
        +Vec~String~ args
        +BTreeMap~string,string~ env
    }

    class Spec {
        +accepts(key) bool
        +completes(keys, key) bool
        +display() string
        +same_keys(a, b) bool
    }

    class PhysicalKey {
        +KeyId id
        +Side side
        +display() string
    }

    class Rule {
        +RuleKind kind
        +Spec spec
        +u8 press_count
        +u64 window_ms
        +bool consume
    }

    class RuleKind {
        Hotkey
        DoubleHotkey
        +as_str() string
    }

    class Fire {
        +RuleKind kind
        +string spec
        +Vec~PhysicalKey~ keys
        +u64 at_ms
    }

    class KeyEvent {
        +PhysicalKey key
        +bool down
        +bool injected
        +u64 at_ms
    }

    class InputBackend {
        <<trait>>
        +listen(on_event) Result
        +inject(keys, down) Result
    }

    class Engine {
        -Vec~Rule~ rules
        -bool enabled
        +new(rules, ignore_injected)
        +on_key(event) Outcome
        +set_enabled(on)
        +rules() &Rule[]
        +is_enabled() bool
    }

    Config --> Action : "contains"
    Config --> RuleKind : "selects"
    Rule --> RuleKind : "has"
    Rule --> Spec : "matches"
    Spec --> PhysicalKey : "builds"
    Engine --> Rule : "stores"
    Engine --> KeyEvent : "consumes"
    Engine --> Fire : "produces"
```

**Diagram sources**
- [crates/core/src/config.rs:1-120](file://crates/core/src/config.rs#L1-L120)
- [crates/core/src/engine.rs:1-120](file://crates/core/src/engine.rs#L1-L120)
- [crates/core/src/hotkey.rs:1-100](file://crates/core/src/hotkey.rs#L1-L100)
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

#### Event Flow Through the Engine

```mermaid
flowchart TD
    Start(["Engine::on_key"]) --> InjectedCheck{"ignore_injected and event.injected?"}
    InjectedCheck -->|Yes| ReturnEmpty["Return empty Outcome"]
    InjectedCheck -->|No| StaleCheck{"Gap larger than STALE_GAP_MS?"}
    StaleCheck -->|Yes| ResetState["Reset armed and held state"]
    StaleCheck -->|No| EnabledCheck{"enabled?"}
    EnabledCheck -->|No| CleanAndReturn["Reset and return empty Outcome"]
    EnabledCheck -->|Yes| DownCheck{"event.down?"}
    DownCheck -->|No| HandleUp["Clear held key and return consume if hidden"]
    DownCheck -->|Yes| AutoRepeat{"Already holding same key?"}
    AutoRepeat -->|Yes| ReturnConsume["Return previous consume value"]
    AutoRepeat -->|No| PushHeld["Push held key"]
    PushHeld --> InvalidateRules["Invalidate double rules not accepting stray key"]
    InvalidateRules --> MatchRules["Evaluate completed and armed rules"]
    MatchRules --> Complete{"Rule completes now?"}
    Complete -->|No| ArmDouble["Arm double state for next window"]
    ArmDouble --> End(["Return partial Outcome"])
    Complete -->|Yes| DecideConsumed{"rule.consume?"}
    DecideConsumed --> SetHidden["Mark held key hidden"]
    SetHidden --> AddFire["Add Fire record"]
    AddFire --> End
```

**Diagram sources**
- [crates/core/src/engine.rs:70-210](file://crates/core/src/engine.rs#L70-L210)
- [crates/core/src/hotkey.rs:80-160](file://crates/core/src/hotkey.rs#L80-L160)

#### Text Remapping by Physical Code

Text remapping does not assume which layout is active. Instead it treats rows like `0x41..=0x5A` as physical letter positions and looks up both Shift-unshifted and Shift-shifted pairs for English and Russian variants. Ambiguous punctuation pairs are excluded from automatic substitution and reported through `skipped`. The public API surface includes row iteration, case-preserving mapping, replacement, and an explicitly documented skipped list.

Behavior is best understood through the tests visible in the implementation: Latin letters typed on Russian key positions swap to Cyrillic, Cyrillic swaps back, mixed-case text preserves case, punctuation with unambiguous letter mappings swaps correctly, digits and spaces stay unchanged unless they participate in allowed letter positions, and ambiguous symbols remain untouched.

**Section sources**
- [crates/core/src/recode.rs:1-243](file://crates/core/src/recode.rs#L1-L243)

### Windows Backend

The Windows crate exposes `WindowsBackend` as the `InputBackend` implementation. Internally, it uses `KeyboardHook` for `WH_KEYBOARD_LL` listening and `inject::send_keys` for synthetic input testing.

The hook registers a low-level keyboard hook, stores the message-loop thread ID, pumps `GetMessageW`, translates messages, and forwards decoded events to the static handler. When the handler returns `Control::Consume`, the hook returns `LRESULT(1)` to hide the event from other handlers. When it returns `Control::Stop`, the hook posts `WM_QUIT` and unwinds its message loop.

Virtual-key decoding distinguishes left and right modifiers, maps alphanumeric ranges to `KeyId::Char` and `KeyId::Digit`, maps function keys and numpad keys, and resolves named keys such as Enter, Space, Escape, Backspace, Delete, navigation keys, punctuation, Caps Lock, Print Screen, and Menu. Encoding reverses the mapping and marks extended keys required for proper `SendInput` behavior, including right modifiers and navigation block keys.

```mermaid
sequenceDiagram
    participant System as "Windows Message Loop"
    participant Hook as "hook_proc"
    participant Decode as "vk::decode"
    participant Dispatch as "dispatch"
    participant Handler as "Application EventHandler"
    participant Backend as "WindowsBackend"

    System->>Hook: WH_KEYBOARD_LL callback
    Hook->>Decode: Convert vkCode and flags
    Decode-->>Hook: Option<PhysicalKey>
    alt key recognized
        Hook->>Dispatch: KeyEvent
        Dispatch->>Handler: on_event(KeyEvent)
        Handler-->>Dispatch: Control
        alt Control::Consume
            Hook->>System: LRESULT(1)
        else Control::Stop
            Hook->>System: PostQuitMessage
        else Control::Pass
            Hook->>System: CallNextHookEx
        end
    else key unrecognized
        Hook->>System: CallNextHookEx
    end
```

**Diagram sources**
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

**Section sources**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

### Application Binary

The application binary integrates configuration, journaling, hotkey recording, tray controls, self-testing, signal dispatch, and listener lifecycle. It prints usage on bad arguments, supports `--print-config`, `--print-log`, `--init`, `--signal reload|takeover`, spy mode, recording modes, self-test commands, and regular listening.

Important operational characteristics include:

- GUI subsystem attribute disables the console when launched directly.
- Standard streams are prepared before first output, enabling scripts to capture configuration and log locations reliably.
- Silent signals allow restarting another instance with fresh configuration without interrupting the UI manually.
- Restart on config reload happens by setting a global atomic and exiting so the parent can launch a new copy.
- Journal errors fail loudly through stderr because silent logging would hide startup problems.
- The default configuration creates stub actions, consumes hotkeys by default, ignores injected input by default, and keeps configuration alongside the executable rather than in the user profile.

**Section sources**
- [crates/app/src/main.rs:1-218](file://crates/app/src/main.rs#L1-L218)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [switch.bat:1-118](file://switch.bat#L1-L118)

### Stub Action

The stub action demonstrates environment-bridged behavior. It accepts `--log`, `--popup`, `--note`, and `--help`, writes a timestamped line to a chosen file if requested, always prints the same structured line to stdout, and on Windows optionally shows a topmost message box. It does not need application-specific argument parsing; the caller supplies `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and `QEX_AT_MS`.

This makes the stub useful for verifying that hotkeys reach a real process, inspect which rule fired, confirm key ordering, and compare timestamps across events.

**Section sources**
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)
- [crates/core/src/action.rs:70-99](file://crates/core/src/action.rs#L70-L99)

## Dependency Analysis

Dependencies form a two-layer tree. `switch-core` depends only on serialization, error mapping, and time utilities. `switch-win` depends on `switch-core` and the Windows SDK facade. `switch-app` depends on both, pulling `switch-win` under the Windows configuration. `switch-stub` depends on `switch-core` globally and on Windows bindings conditionally.

```mermaid
graph TB
    Core["switch-core<br/>no OS dependency"] --> Serde["serde + serde_json"]
    Core --> ThisError["thiserror"]
    Core --> Chrono["chrono"]

    Win["switch-win"] --> Core
    Win --> WindowsSdk["windows crate"]
    Win --> ThisError

    App["switch-app"] --> Core
    App --> ThisError
    App --> Serde
    App --> Chrono
    App --> Win
    App --> Tray["tray-icon"]

    Stub["switch-stub"] --> Core
    Stub --> WindowsSdk
```

**Diagram sources**
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)

There is no circular dependency between `switch-core` and `switch-win`: the Windows crate imports types from the core crate, while the core crate knows nothing about Windows types except through generic traits such as `InputBackend` and `KeyEvent`. The most likely coupling points to watch are extensions to `KeyEvent`, `PhysicalKey`, and `InputBackend`; adding a field there changes the contract used by all platform layers.

The workspace root centralizes versions and Windows feature flags. Those flags intentionally include keyboard and mouse input, messaging, threading, clipboard exchange, memory allocation, COM, structured storage, GDI, console attachment, and file system functions. This is necessary because the backend uses `WH_KEYBOARD_LL`, clipboard snapshot operations, `CreateMutexW`, `CreateFileW` for console redirection, and OLE clipboard access.

**Section sources**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)

## Performance Considerations

Several structural choices affect responsiveness:

- The hook’s match against rules runs outside the critical static mutex. The hook locks the handler slot, clones the handler closure, drops the lock immediately, and then calls the application-level `EventHandler` separately. This keeps CPU-bound rule matching out of the lowest-latency callback.
- `Engine` resets armed double-tap state after `STALE_GAP_MS` without input, avoiding stale UAC-screen or window-switch conditions.
- Injection is suppressed by default for already-synthesized events when `ignore_injected` is set, reducing recursive triggering caused by the application’s own `SendInput`.
- Recoding builds a lookup map once through `OnceLock`, so repeated substitutions avoid rebuilding the hash map.
- Journal writes use append-opened files with flush after each line. Under heavy logging this is safe but synchronous; large logs can grow noticeably.
- Hotkey parsing runs during configuration load, not per keystroke, keeping per-event work focused on boolean checks and small vector comparisons.

Optimization opportunities should preserve correctness guarantees first: do not remove the stale gap reset without considering UAC and session-switch behavior, and do not cache parsed rules across reloads when the configuration may change externally.

[No sources needed since this section discusses general performance behavior without quoting exact lines]

## Troubleshooting Guide

Common situations and how the project explains them internally:

| Symptom | Likely Cause | Project-Side Evidence |
|---|---|---|
| No hotkey is recorded until manually stopped | Recording mode waits for new events; it cannot wake itself when no hardware input arrives | `WindowsBackend::stop_listen` posts `WM_QUIT` to the hook thread from the recording thread |
| Same key fires twice because two listeners run | Earlier `switch.exe` was killed by the launcher, but multiple started instances can still overlap temporarily | `switch.bat` uses `taskkill` before starting listener mode |
| Logs are missing despite successful start | File creation failed early or logging path could not be opened | `Journal::open` stores an `Option<File>` and `file_failed()` reports absence |
| Text not changing for punctuation | Some punctuation pairs map to identical symbols in both directions and are explicitly skipped | `recode::skipped()` documents ambiguous symbol pairs |
| Synthetic input triggers rules repeatedly | Generated events bypass normal input flow unless injection is ignored | `Engine::on_key` checks `injected` and `ignore_injected` |
| Reload appears to take effect only after restart | Configuration is applied by a fresh process because state has five configurable locations | Global `RESTART` atomic causes exit and parent restart |
| Double-tap never fires | Stray key invalidated armed state, or second press exceeded `window_ms` | Engine invalidates armed rules on unrelated keys and compares arrival timestamps |
| Action does not spawn | Program path unresolved or process creation failed | `resolve` searches config and executable directories, then falls back to PATH; `run` returns detailed error |

The launcher script is a practical diagnostic surface. It prints the detected executable, asks the running binary for configuration and log paths, opens Notepad++ for editable inspection, kills any previous listener before starting a new one, and offers manual options including spy mode, recording, self-test, and quit.

**Section sources**
- [switch.bat:1-118](file://switch.bat#L1-L118)
- [crates/win/src/lib.rs:33-51](file://crates/win/src/lib.rs#L33-L51)
- [crates/core/src/journal.rs:17-54](file://crates/core/src/journal.rs#L17-L54)
- [crates/core/src/recode.rs:160-243](file://crates/core/src/recode.rs#L160-L243)
- [crates/core/src/engine.rs:90-140](file://crates/core/src/engine.rs#L90-L140)
- [crates/core/src/action.rs:20-60](file://crates/core/src/action.rs#L20-L60)

## Conclusion

QEX Switch is a small, layered Windows utility with a deliberately clean separation between behavior and platform. The core provides layout-independent matching, configuration loading, textual remapping by physical key codes, logging, and environment-bridged action description. The Windows backend owns `WH_KEYBOARD_LL`, virtual-key conversion, clipboard interaction, injection, instance and IPC details, and console setup. The application ties those together through CLI commands, tray toggling, configuration reload, and self-testing. The stub remains a minimal integration proof that actions can receive meaningful context without parsing complex argument contracts.

For beginners, the working mental model is simple: a keypress becomes a `KeyEvent`, the `Engine` decides whether it belongs to a `Rule`, and the resulting `Fire` can cause text recoding, external process activation, logging, or hidden input. For advanced users, the extension points are the `InputBackend` trait, rule specifications, environment variables, and the configuration schema. The clearest remaining maintenance attention is preserving the invariant that `switch-core` stays free of Windows dependencies while extending `KeyEvent`, `PhysicalKey`, and `InputBackend` carefully.

[No sources needed since this section summarizes findings without analyzing specific implementation lines]

## Appendices

### Capability Matrix

| Capability | Status | Implementation Focus |
|---|---:|---|
| Global keyboard interception | Implemented | `WH_KEYBOARD_LL` hook and `KeyboardHook::listen` |
| Single-shot hotkey matching | Implemented | `RuleKind::Hotkey` and single `press_count` |
| Double-tap hotkey matching | Implemented | `RuleKind::DoubleHotkey` with `window_ms` and armed state |
| Text remapping by VK tables | Implemented | `recode` using letter, digit, and OEM rows |
| Ambiguous-punctuation skip list | Implemented | `skipped()` returns documented pairs |
| Journal logging | Implemented | `Journal` with timestamped append and optional console mirror |
| Tray toggle/takeover/quit | Implemented | `tray.rs`: left click pauses recoding, right-click menu with two hotkey items, three check items (layout by Caps, layout on recode, smart replacement) and "Выход"; quitting posts `WM_QUIT` to the tray thread |
| Single-instance guard | Implemented | `instance.rs` mutex `Local\QEX.Switch.listener`; `acquire_listener()` waits for the owner, then terminates it (measured: 51 ms polite, 2 015 ms forced) |
| IPC signaling | Implemented | `ipc.rs` message-only window `QEX.Switch.listener` and `RegisterWindowMessageW` signals `Reload`/`Takeover`/`Pause`/`Resume`, sender pid in `lParam`, `ipc::owner()` resolves the current holder |
| Arbitrary action spawning | Implemented | `Action`, `ResolvedAction`, `describe`, and `run` |
| Configuration via JSON | Implemented | `Config`, `locate`, `load`, relative path resolution |
| Layout-invariant behavior | Implemented | Virtual-Key tables do not check active layout |
| Smart replacement of mixed text | Implemented | `smart_replace` (default on) plus tray checkbox; it changes the no-selection case only — `recode_smart` repairs Latin runs next to Cyrillic and `recode_selection` expands word by word (right `RCtrl+RShift+Left`, up to `MAX_EXPAND` = 10); trailing newlines and spaces are pasted back byte for byte. A selection made by hand is recoded as a whole |

### High-Level Event Path Diagram

```mermaid
flowchart LR
    Press["User KeyPress"] --> Hook["WH_KEYBOARD_LL Hook"]
    Hook --> Decode["VK → PhysicalKey"]
    Decode --> KeyEvent["KeyEvent"]
    KeyEvent --> Engine["Engine"]
    Engine --> Match["Rule Matching"]
    Match --> Fire["Fire"]
    Fire --> Recode["Recode Selection / Last Word"]
    Fire --> Action["Spawn Process"]
    Fire --> Log["Journal Append"]
    Fire --> Tray["Tray State"]
    Engine --> Inject["Optional Inject"]
```

[No sources needed since this diagram summarizes the high-level flow for orientation without quoting implementation lines]

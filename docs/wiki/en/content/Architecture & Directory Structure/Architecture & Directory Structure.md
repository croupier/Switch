# Architecture & Directory Structure

<cite>
**Referenced Files in This Document**
- [Cargo.toml](file://Cargo.toml)
- [crates/core/Cargo.toml](file://crates/core/Cargo.toml)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/app/Cargo.toml](file://crates/app/Cargo.toml)
- [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml)
- [switch.bat](file://switch.bat)
- [crates/core/src/lib.rs](file://crates/core/src/lib.rs)
- [crates/core/src/engine.rs](file://crates/core/src/engine.rs)
- [crates/core/src/input.rs](file://crates/core/src/input.rs)
- [crates/core/src/hotkey.rs](file://crates/core/src/hotkey.rs)
- [crates/core/src/action.rs](file://crates/core/src/action.rs)
- [crates/core/src/config.rs](file://crates/core/src/config.rs)
- [crates/core/src/recode.rs](file://crates/core/src/recode.rs)
- [crates/core/src/journal.rs](file://crates/core/src/journal.rs)
- [crates/core/src/clipboard.rs](file://crates/core/src/clipboard.rs)
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/win/src/hook.rs](file://crates/win/src/hook.rs)
- [crates/win/src/inject.rs](file://crates/win/src/inject.rs)
- [crates/win/src/vk.rs](file://crates/win/src/vk.rs)
- [crates/win/src/clipboard.rs](file://crates/win/src/clipboard.rs)
- [crates/win/src/instance.rs](file://crates/win/src/instance.rs)
- [crates/win/src/focus.rs](file://crates/win/src/focus.rs)
- [crates/win/src/window.rs](file://crates/win/src/window.rs)
- [crates/win/src/ipc.rs](file://crates/win/src/ipc.rs)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
- [crates/core/src/record.rs](file://crates/core/src/record.rs)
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
This document describes the architecture and directory structure of the QEX Switch workspace, a keyboard layout recoding utility that intercepts key combinations and either rewrites clipboard text or spawns an external helper process. The workspace declares five crates with a deliberate platform split: `switch-core` holds the platform-independent engine; `switch-win` implements OS-specific hardware integration on Windows; `switch-app` builds the user-facing `switch.exe` binary; `switch-stub` provides `stub.exe`, a verification program that reads the `QEX_*` environment variables set by the app on action firing; `switch-ui` builds the Tauri settings window `switch-ui.exe`. Only the first four are `default-members`, so a plain `cargo build` never compiles the Tauri crate.

The design centers on one abstraction — `InputBackend` — as the sole hardware integration point, so that Win32 calls stay isolated behind a trait. Future non-Windows backends would be feasible by implementing the same trait without touching core logic.

**Section sources**
- [crates/core/src/lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [main.rs:1-40](file://crates/app/src/main.rs#L1-L40)
- [crates/stub/src/main.rs:1-37](file://crates/stub/src/main.rs#L1-L37)

## Project Structure
The repository root declares a Cargo workspace with five crate members, four of which are listed as `default-members` (the Tauri window `switch-ui` is built on demand). The workspace package metadata (`version`, `edition`) and shared dependency versions live in the root manifest; each crate only lists what it actually uses.

```mermaid
graph TB
    subgraph "Workspace Root"
        Root["Cargo.toml"]
        Bat["switch.bat"]
    end

    subgraph "Platform-Independent Engine"
        Core["switch-core<br/>engine / config / hotkey / recode / journal / action"]
    end

    subgraph "Windows Backend"
        Win["switch-win<br/>hook / inject / vk / clipboard / focus / instance / ipc / window"]
    end

    subgraph "User Application"
        App["switch-app (switch.exe)<br/>CLI / recorder / tray"]
        Ui["switch-ui (switch-ui.exe)<br/>Tauri settings window"]
    end

    subgraph "Verification Stub"
        Stub["switch-stub (stub.exe)<br/>reads QEX_* env vars"]
    end

    Root --> Core
    Root --> Win
    Root --> App
    Root --> Stub

    Win --> Core
    App --> Core
    App --> Win
    App -->|"spawns"| Stub
    Ui --> Core
    Ui --> Win
    Stub --> Core
```

**Diagram sources**
- [Cargo.toml:5-44](file://Cargo.toml#L5-L44)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)

Key observations about the layout:
- `switch-core` has no dependency on `windows`, keeping it testable and portable.
- `switch-win` depends on both `switch-core` and the `windows` crate.
- `switch-app` depends on `switch-core` and conditionally on `switch-win` via `[target.'cfg(windows)'.dependencies]`.
- `switch-stub` depends on `switch-core` (the journal timestamp) and, under `cfg(windows)`, on `windows` for `MessageBoxW`.
- `switch-ui` depends on `switch-core`, `serde` and `tauri`, plus `switch-win` under `cfg(windows)`, and is excluded from `default-members`.

**Section sources**
- [Cargo.toml:5-44](file://Cargo.toml#L5-L44)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)

## Core Components
`switch-core` exposes the public surface of the engine through `lib.rs`, which re-exports `Config`, `Engine`, `Fire`, `Outcome`, `Rule`, `RuleKind`, `Spec`, `PhysicalKey`, `Side`, `KeyId`, `SpecError`, and the input backend types (`InputBackend`, `BackendError`, `Control`, `EventHandler`, `KeyEvent`). Each module has a single responsibility:

- `hotkey` — keys, modifiers, and parsing of combination specs from config.
- `input` — the platform abstraction (`KeyEvent`, `Control`, `InputBackend`) plus monotonic clock access.
- `engine` — rule matching over the key event stream, including double-tap state and stale-gap handling.
- `action` — resolving an executable path and launching it with `QEX_*` environment variables.
- `config` — locating, parsing, writing, and defaulting `config.json`.
- `recode` — character-level mapping tables keyed by physical key codes.
- `journal` — append-only timestamped log file plus optional console mirror.
- `clipboard` — protocol between app and backend for backup/snapshot/peek/wait, plus `recode_selection` orchestration.

**Section sources**
- [crates/core/src/lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [crates/core/src/engine.rs:8-137](file://crates/core/src/engine.rs#L8-L137)
- [crates/core/src/action.rs:1-104](file://crates/core/src/action.rs#L1-L104)
- [crates/core/src/config.rs:171-315](file://crates/core/src/config.rs#L171-L315)
- [crates/core/src/recode.rs:26-90](file://crates/core/src/recode.rs#L26-L90)
- [crates/core/src/journal.rs:1-54](file://crates/core/src/journal.rs#L1-L54)
- [clipboard.rs:21-151](file://crates/core/src/clipboard.rs#L21-L151)

## Architecture Overview
At runtime, the app starts a Windows message-loop thread that installs a low-level keyboard hook. Incoming keystrokes are translated into `KeyEvent`s and fed to the engine, which produces an `Outcome{fires, consume, caps}`. Consumed events prevent the keystroke from reaching applications; fired outcomes launch actions or trigger clipboard recoding. A single combination is decided when the whole chord is released, so it hides nothing retroactively; `consume` belongs to the double rule and the Caps tap.

```mermaid
graph TB
    subgraph "Kernel (switch-core)"
        Engine["Engine::on_key()"]
        Rules["rules + armed[] + held[]"]
        Outcome["Outcome{fires, consume, caps}"]
        Recode["recode()"]
        Action["action::resolve + run()"]
        Journal["Journal"]
        Clipboard["Clipboard protocol"]
    end

    subgraph "OS (switch-win)"
        Hook["WH_KEYBOARD_LL hook thread"]
        VK["vk::decode/encode"]
        Inject["SendInput"]
        ClipboardWin["Win32 clipboard COM"]
        Instance["Named mutex (single instance)"]
        IPC["PostMessageW reload/takeover/pause/resume"]
        Focus["Focus gate (console block list)"]
    end

    Hook --> VK
    VK --> Engine
    Hook --> Inject
    Hook --> Focus
    Engine --> Outcome
    Outcome --> Journal
    Outcome --> Action
    Outcome --> Clipboard
    Clipboard --> ClipboardWin
    App["switch.exe main"] --> Hook
    App --> Engine
    App --> Instance
    App --> IPC
```

**Diagram sources**
- [crates/win/src/hook.rs:73-162](file://crates/win/src/hook.rs#L73-L162)
- [crates/core/src/engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)
- [crates/core/src/action.rs:1-104](file://crates/core/src/action.rs#L1-L104)
- [crates/core/src/recode.rs:91-197](file://crates/core/src/recode.rs#L91-L197)
- [crates/core/src/journal.rs:1-54](file://crates/core/src/journal.rs#L1-L54)
- [crates/win/src/instance.rs:14-71](file://crates/win/src/instance.rs#L14-L71)
- [crates/win/src/ipc.rs:45-105](file://crates/win/src/ipc.rs#L45-L105)
- [crates/win/src/focus.rs:22-95](file://crates/win/src/focus.rs#L22-L95)

## Detailed Component Analysis

### InputBackend Abstraction
`InputBackend` is the only hardware integration point in the codebase. It defines two methods: `listen` (blocks the calling thread and invokes `on_event` per keyboard event, where `Control::Stop` tears down the subscription) and `inject` (optional self-test injection returning `Unsupported` by default). `KeyEvent` carries `key`, `down`, `injected`, and a monotonic `at_ms`.

Why this matters: because all Win32 calls (`SetWindowsHookExW`, `GetAsyncKeyState`, `SendInput`, clipboard COM handles) live behind the trait, a future port to another OS would require only a new implementation — the engine, rules, recode tables, and action launcher remain untouched.

```mermaid
classDiagram
    class InputBackend {
        <<trait>>
        +listen(on_event) Result~<(), BackendError~
        +inject(keys, down) Result~<(), BackendError~
    }

    class KeyEvent {
        +PhysicalKey key
        +bool down
        +bool injected
        +u64 at_ms
    }

    class Control {
        Pass
        Consume
        Stop
    }

    class WindowsBackend {
        +KeyboardHook hook
        +listen()
        +inject()
    }

    class KeyboardHook {
        +listen()
    }

    class EventHandler {
        <<dyn FnMut(KeyEvent) -> Control>>
    }

    InputBackend <|.. WindowsBackend
    WindowsBackend --> KeyboardHook
    KeyboardHook --> EventHandler
    EventHandler --> KeyEvent
    KeyEvent --> PhysicalKey
```

**Diagram sources**
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [crates/win/src/lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [crates/win/src/hook.rs:44-63](file://crates/win/src/hook.rs#L44-L63)

**Section sources**
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [crates/win/src/lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)

### Engine Rule Matching
`Engine` owns `rules`, `armed`, `episode`, `held`, `ignore_injected`, `last_event_ms`, the two independent toggles `enabled` and `muted`, and the Caps fields `caps_hold_ms` and `caps_press`. Every `on_key` call performs: injection filtering, stale-gap reset (3 s threshold), the enabled/muted gate, release handling, auto-repeat suppression, armed-state pruning when a foreign key joins the series, and rule completion evaluation. A single rule fires on the release of the whole combination and hides nothing; double-hotkeys use `Armed` timestamps and `window_ms`, and only they — together with the Caps tap — set `consume` and mark the held key `hidden` so its release is swallowed as well.

```mermaid
flowchart TD
    Start(["on_key(ev)"]) --> CheckInjected{"ev.injected && ignore_injected?"}
    CheckInjected -->|Yes| ReturnEmpty["return Outcome::default()"]
    CheckInjected -->|No| Stale{"ev.at_ms - last > STALE_GAP_MS?"}
    Stale -->|Yes| Reset["reset()"]
    Stale -->|No| LastMs["last_event_ms = ev.at_ms"]
    Reset --> Enabled{"enabled?"}
    LastMs --> Enabled
    Enabled -->|No| ReturnEmpty2["reset(), return Outcome::default()"]
    Enabled -->|Yes| IsRelease{"!ev.down?"}
    IsRelease -->|Yes| ReleaseHandled["consuming hidden releases?"]
    IsRelease -->|No| AutoRepeat{"key already held?"}
    AutoRepeat -->|Yes| ReturnConsume["return outcome.consume only"]
    AutoRepeat -->|No| PushHeld["held.push(key)"]
    PushHeld --> PruneArmed["prune armed rules on other keys"]
    PruneArmed --> EvaluateRules["evaluate each rule.spec.completes"]
    EvaluateRules --> Decide{"press_count == 1 or valid double?"}
    Decide -->|Yes| MarkConsume{"rule.consume?"}
    Decide -->|No| NextRule["next rule"]
    MarkConsume --> SetHidden["set held.hidden = true"]
    SetHidden --> Emit["out.fires.push(Fire)"]
    Emit --> NextRule
    NextRule --> Done(["return Outcome"])
    ReleaseHandled --> Done
```

**Diagram sources**
- [crates/core/src/engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)

**Section sources**
- [crates/core/src/engine.rs:165-482](file://crates/core/src/engine.rs#L165-L482)

### Hotkey Spec Parsing
`hotkey` defines `Side`, `NamedKey`, `KeyId`, and `PhysicalKey` plus `Spec` and `SpecError`. Key names are normalized (case-insensitive), supporting aliases such as `win/windows/super/meta/cmd`, `ctrl/control`, `alt/option`, `backspace/bs`, `num`-prefixed numpad entries, `f1..f24`, and named keys like `space`, `enter`, `tab`, `escape`, and punctuation. The whole lexicon lives in `KeyId::parse` and `parse_named`; there is no separate name list, and the test `every_displayed_name_parses_back` keeps every displayed name re-parsable.

**Section sources**
- [crates/core/src/hotkey.rs:6-150](file://crates/core/src/hotkey.rs#L6-L150)
- [crates/core/src/hotkey.rs:249-421](file://crates/core/src/hotkey.rs#L249-L421)

### Clipboard Recode Tables
`recode` maps physical key codes (`Virtual-Key` values) to paired Latin/Cyrillic characters in static arrays: `LETTERS` (0x41..=0x5A), `DIGITS` (0x30..=0x39), and `OEM` punctuation. The lookup table is built lazily once via `OnceLock` and supports bidirectional substitution, excluding ambiguous pairs reported by `skipped()`. Tests anchor both directions and documented ambiguities.

Known limitation: rows are positional `(vk, en0, en1, ru0, ru1)` tuples rather than structures — concise but dependent on position semantics encoded in comments.

**Section sources**
- [crates/core/src/recode.rs:26-197](file://crates/core/src/recode.rs#L26-L197)

### Action Resolution and Launching
`action::resolve` accepts absolute paths or relative ones resolved against the config directory then the executable directory, falling back to `PATH`, appending `.exe` when the exact name is missing. `describe` serializes the fire context into `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, `QEX_AT_MS`. `run` spawns the child with those env vars, passing current dir, extra config-provided env, and nullifying stdio; on Windows it passes `CREATE_NO_WINDOW` so child windows are invisible.

**Section sources**
- [crates/core/src/action.rs:1-104](file://crates/core/src/action.rs#L1-L104)

### Configuration Loading
`config` loads `config.json` following the order: explicit path → beside the binary → `./config.json`, creating a defaulted file when absent. `LoadedConfig` wraps path, parent directory, parsed config, a `created` flag, and warnings. Defaults hardwire `hotkey = "ctrl+shift"`, `double_hotkey = "shift"`, `double_press_window_ms = 350`, `consume_hotkey = true`, `ignore_injected = true`, and a default `stub.exe --log stub.log` action.

**Section sources**
- [crates/core/src/config.rs:41-125](file://crates/core/src/config.rs#L41-L125)
- [crates/core/src/config.rs:155-297](file://crates/core/src/config.rs#L155-L297)

### Journaling
`Journal` opens the configured log path in append mode (creating it), prepends a `stamp()` in local `%Y-%m-%d %H:%M:%S%.3f` format followed by two spaces, writes under one `Mutex<Sink>` whose `file` field is an `Option<File>`, and mirrors lines to stderr. Past `log_max_bytes` (1 MiB by default) the file is rotated to `<name>.1`, and whatever was in that backup is lost — a ring of one rollover, not an archive; `log_max_bytes = 0` removes the ceiling, and an empty `log_file` means console-only from the start. A log file that cannot be opened is not fatal: the journal keeps working and reports `file_failed()`. The trail is timestamped but bounded.

**Section sources**
- [crates/core/src/journal.rs:21-142](file://crates/core/src/journal.rs#L21-L142)

### Windows Backend: Hook Thread and Message Pump
`hook.rs` implements `InputBackend` using `WH_KEYBOARD_LL`. A free function `hook_proc` translates `KBDLLHOOKSTRUCT` fields into `KeyEvent` (with `LLKHF_INJECTED` mapped to `event.injected`), dispatches through a static `HANDLER` guarded by a `Mutex`, and returns `CallNextHookEx` on pass. `pump_messages` registers the hook, stores the owning thread ID in `HOOK_THREAD`, and runs a `GetMessageW` loop that exits on `WM_QUIT`; `quit()` posts `WM_QUIT` across threads.

Because the handler lives in a static, the hook and pump are effectively single-instance per process, and the cross-thread wake-up avoids deadlocks when recording needs to terminate early.

**Section sources**
- [crates/win/src/hook.rs:73-162](file://crates/win/src/hook.rs#L73-L162)

### Windows Backend: Injection, Virtual Keys, Focus, and Window Owner
- `inject.rs` drives `SendInput` using `vk::encode`, waiting for physical key release via `GetAsyncKeyState` before running synthetic `Ctrl+C`, and offering `force_release` to clear lingering modifiers.
- `vk.rs` decodes incoming virtual keys into `PhysicalKey` (including left/right modifier side resolution) and encodes them back for injection, distinguishing extended keys (right modifiers and navigation block).
- `focus.rs` maintains stop-lists of console classes (`CASCADIA_HOSTING_WINDOW_CLASS`, `PseudoConsoleWindow`, `ConsoleWindowClass`) and terminal processes; `blocked_reason` gates recoding away from terminals where `Ctrl+C` would terminate the process.
- `window.rs` creates a message-only window registered once per process to serve as the ownership handle for clipboard operations, avoiding empty snapshot races.
- `instance.rs` enforces a single listener through the named mutex `Local\QEX.Switch.listener`; a second launch does not simply refuse — `acquire_listener` in `main.rs` sends `ipc::Signal::Takeover`, waits up to two seconds for the mutex and only then calls `process::terminate`, so the freshly built binary wins.

**Section sources**
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [crates/win/src/focus.rs:22-149](file://crates/win/src/focus.rs#L22-L149)
- [crates/win/src/window.rs:29-101](file://crates/win/src/window.rs#L29-L101)
- [crates/win/src/instance.rs:14-71](file://crates/win/src/instance.rs#L14-L71)

### Windows Backend: Clipboard Full Snapshot
`clipboard.rs` implements the full-snapshot contract required by the pipeline: enumerate all formats, classify each as text/image/files/mixed, read text content, copy byte-for-byte everything except unsupported object-handles, and restore later. It documents why certain formats (`MSDEVLineSelect`, Visual Studio line-copy tags, `DataObject`, `Ole Private Data`) must be skipped to avoid heap corruption, and why image/file copies are intentionally preserved while their data may be lost.

**Section sources**
- [crates/win/src/clipboard.rs:46-198](file://crates/win/src/clipboard.rs#L46-L198)

### IPC: PostMessageW Signals — Reload, Takeover, Pause, Resume
`ipc.rs` implements the one-way signals `Reload`, `Takeover`, `Pause` and `Resume` between distinct `switch.exe` copies. Messages are identified by `RegisterWindowMessageW` strings `QEX.Switch.reload`, `QEX.Switch.takeover`, `QEX.Switch.pause` and `QEX.Switch.resume`; the receiver registers class `QEX.Switch.listener`, finds it via `FindWindowExW`, and delivers the signal with `PostMessageW`, putting the sender's PID into `lParam`. The receiver's worker thread runs a `GetMessageW` loop; `shutdown()` posts `WM_QUIT` via `PostThreadMessageW` to terminate it. This design is chosen deliberately over `ReadDirectoryChangesW` to debounce editor saves and distinguish intentional reloads from accidental edits.

**Section sources**
- [crates/win/src/ipc.rs:49-193](file://crates/win/src/ipc.rs#L49-L193)
- [crates/win/src/ipc.rs:333-377](file://crates/win/src/ipc.rs#L333-L377)

### User Application: CLI, Recorder, and Tray
`main.rs` implements argument parsing for `--config`, `--send`, `--selftest`, `--set-hotkey`, `--set-double-hotkey`, `--spy`, `--spy-keys`, `--signal reload|takeover`, `--count`, `--gap-ms`, `--hold-ms`, `--linger-ms`, `--settle-ms`, `--init`, `--print-config`, `--print-log`, and `--stdio-probe`. On Windows it prepares stdio for GUI subsystems, opens a `Journal`, builds `Options`, then enters `run`. A static `RESTART` atomic triggers a self-restart after `--signal reload` so the newly written config takes effect. `crates/core/src/record.rs` — no longer the app crate — implements the interactive combination recorder: a dedicated listener thread sends `KeyEvent`s over an `mpsc` channel, the recorder waits with `recv_timeout`, tracks `held` keys to suppress repeats, treats Backspace as undo and Escape as cancel, and calls `stop_listen()` to unblock the listener when done.

A known limitation worth noting: `main.rs` is monolithic, bundling CLI parsing, option wiring, and pipeline orchestration in one large file rather than splitting further modules.

**Section sources**
- [main.rs:147-285](file://crates/app/src/main.rs#L147-L285)
- [main.rs:1863-1910](file://crates/app/src/main.rs#L1863-L1910)
- [crates/core/src/record.rs:97-274](file://crates/core/src/record.rs#L97-L274)

### Verification Stub
`stub.exe` parses `--log`, `--popup`, `--note`, and `--help`, prints a combined line containing `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS` and any note text (`QEX_AT_MS` is passed to the child but never printed), appends it to the requested log file, and on Windows optionally shows a `MessageBoxW`. It is the smallest possible consumer of the action contract and proves that rule matching reached the launch path.

**Section sources**
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)

## Dependency Analysis
The crate dependency graph is a strict acyclic chain: `core` depends on nothing platform-specific; `win` depends on `core`; `app` depends on both; `stub` depends on `core`; `ui` depends on `core` and, on Windows, on `win` — it is the only crate pulling Tauri, which is exactly why it sits outside `default-members`.

```mermaid
graph LR
    Core["switch-core<br/>(no OS deps)"] 
    Win["switch-win"] 
    App["switch-app (switch.exe)"] 
    Stub["switch-stub (stub.exe)"]
    Ui["switch-ui (switch-ui.exe)"] 
    WinCore["windows crate"]

    App --> Core
    App --> Win
    Win --> Core
    Stub --> Core
    Ui --> Core
    Ui --> Win
    Win --> WinCore
```

**Diagram sources**
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)
- [Cargo.toml:5-44](file://Cargo.toml#L5-L44)
- [crates/ui/Cargo.toml:1-28](file://crates/ui/Cargo.toml#L1-L28)

Cross-crate contracts enforced by traits:
- `InputBackend` — the only OS boundary; win provides `WindowsBackend`.
- `Hotkeys` and `Clipboard` — abstractions the app depends on; `switch-win::clipboard` implements `Clipboard`.
- `Peek`, `Backup`, `BufferKind`, `Outcome` (the app imports it as `RecodeOutcome`) — the clipboard protocol surfaced by `core::clipboard`.

**Section sources**
- [clipboard.rs:50-151](file://crates/core/src/clipboard.rs#L50-L151)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

## Performance Considerations
- The recode lookup table is built once per process through `OnceLock` and is a `HashMap<char,char>` lookup in `O(1)` average time, applied per character in `O(n)` for the whole text.
- `Engine::on_key` iterates all rules on every press, so match cost is `O(rules × pressed_keys)`; for typical rule counts this is negligible, but rule explosion would scale linearly.
- `STALE_GAP_MS` prevents long-lived double-tap state from surviving interruptions such as the UAC screen.
- `wait_for_release` polls every 10 ms with an `Instant` deadline, bounding CPU use even when a modifier remains physically held.
- `Journal::line` acquires a `Mutex` per write; logging frequency is driven by action fires and thus remains bounded.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide
Common symptoms and their origins in the code:

- **Second `switch.exe` takes over**: `instance::acquire` reports `ERROR_ALREADY_EXISTS`, then `acquire_listener` sends `Takeover`, waits in 50 ms steps for up to two seconds and only then calls `process::terminate` — intentional, so a rebuilt binary replaces the stale tray icon instead of two listeners fighting over the same hotkey. See `crates/win/src/instance.rs`.
- **Hotkeys not triggering**: check `STALE_GAP_MS` expiry resets caused by gaps larger than 3 s (e.g., UAC); verify `ignore_injected` matches your workload; inspect `Journal::open` errors from `config::log_path`. See `crates/core/src/engine.rs`.
- **Clipboard recoding aborted**: if the snapshot reports lost content (image, file, or object-handle formats), `Outcome::NotRestorable` is returned and the original buffer cannot be perfectly restored. See `crates/win/src/clipboard.rs`.
- **Terminal interference**: `focus::blocked_reason` blocks console classes/processes; if recoding is not happening in a terminal, review `CONSOLE_CLASSES` and `CONSOLE_PROCESSES`. See `crates/win/src/focus.rs`.
- **Reload not applying**: ensure `--signal reload` reaches the running listener; verify the message class `QEX.Switch.listener` exists and `PostMessageW` can reach its window. See `crates/win/src/ipc.rs`.
- **Stub not receiving `QEX_*`**: confirm `action::describe` populated env vars and that `action::resolve` did not fail on an empty or unresolved program. See `crates/core/src/action.rs`.

**Section sources**
- [crates/win/src/instance.rs:45-73](file://crates/win/src/instance.rs#L45-L73)
- [crates/core/src/engine.rs:278-296](file://crates/core/src/engine.rs#L278-L296)
- [crates/win/src/clipboard.rs:134-198](file://crates/win/src/clipboard.rs#L134-L198)
- [crates/win/src/focus.rs:34-88](file://crates/win/src/focus.rs#L34-L88)
- [crates/win/src/ipc.rs:333-377](file://crates/win/src/ipc.rs#L333-L377)
- [crates/core/src/action.rs:1-104](file://crates/core/src/action.rs#L1-L104)

## Conclusion
QEX Switch separates platform-neutral behavior from OS plumbing with a clean kernel/backend split. `switch-core` owns rules, recode tables, config, journaling, and action launching; `switch-win` encapsulates every Win32 call behind the `InputBackend` trait and related protocols. This arrangement keeps the engine testable with synthetic `KeyEvent`s and makes a non-Windows backend a matter of implementing a trait rather than editing engine logic. Single-instance enforcement with takeover, `PostMessageW`-based IPC, append-only journaling with rotation, and `#[cfg(windows)]` gating around Win32 features provide operational robustness. Known limitations — positional tuple rows in recode tables and the monolithic `main.rs` — are engineering trade-offs acknowledged here rather than presented as final design decisions.

[No sources needed since this section summarizes without analyzing specific files]

## Appendices

### Cross-Cutting Concerns Summary
- **Single-instance enforcement**: named mutex `Local\QEX.Switch.listener` prevents two listeners from shadowing each other; the newcomer displaces the old one instead of exiting itself.
- **IPC**: `PostMessageW` delivers `Reload`/`Takeover`/`Pause`/`Resume` across process boundaries using `QEX.*` registered messages; `PostThreadMessageW` is used only to wake the message loops with `WM_QUIT`.
- **Journal**: `Journal::open` creates/appends a timestamped file, mirrors it to stderr and rotates it to `<name>.1` past `log_max_bytes`.
- **`#[cfg(windows)]` gating**: used consistently throughout `win`, plus conditional compilation for tray, console, and window subsystem flags in `app` and `stub`.

**Section sources**
- [crates/win/src/instance.rs:16-71](file://crates/win/src/instance.rs#L16-L71)
- [crates/win/src/ipc.rs:49-105](file://crates/win/src/ipc.rs#L49-L105)
- [crates/core/src/journal.rs:49-124](file://crates/core/src/journal.rs#L49-L124)
- [main.rs:1-48](file://crates/app/src/main.rs#L1-L48)

### Data Flow Sequence: Keypress Through to Clipboard Recode
```mermaid
sequenceDiagram
    participant User as "User"
    participant Hook as "WH_KEYBOARD_LL (hook thread)"
    participant VK as "vk::decode"
    participant Eng as "Engine::on_key()"
    participant Out as "Outcome{fires, consume, caps}"
    participant Act as "action::resolve + run()"
    participant Clip as "Clipboard.snapshot/peek"
    participant Re as "recode()"

    User->>Hook: physical keypress
    Hook->>VK: decode(vkCode, extended)
    VK-->>Hook: PhysicalKey
    Hook->>Eng: KeyEvent(key, down, injected, at_ms)
    Eng->>Eng: stale gap / enable / held checks
    Eng->>Out: evaluate rules
    Out-->>Eng: Outcome{fires, consume}
    alt consume
        Eng->>Hook: return LRESULT(1) to hide
    else fires
        Eng->>Act: resolve program, describe(fire)
        Act->>Act: spawn with QEX_* env
        Note over Act,Clip: action branch
        Eng->>Clip: recode_selection flow
        Clip->>Clip: snapshot + peek
        Clip->>Re: recode(text)
        Re-->>Clip: text with swapped chars
        Clip->>Clip: restore snapshot
        Clip-->>Eng: Outcome::Done
    end
```

**Diagram sources**
- [crates/win/src/hook.rs:141-162](file://crates/win/src/hook.rs#L141-L162)
- [crates/win/src/vk.rs:42-137](file://crates/win/src/vk.rs#L42-L137)
- [crates/core/src/engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)
- [crates/core/src/action.rs:1-104](file://crates/core/src/action.rs#L1-L104)
- [crates/core/src/recode.rs:106-186](file://crates/core/src/recode.rs#L106-L186)

# Operations, Debugging & Known Limitations

<cite>
**Referenced Files in This Document**
- [main.rs](file://crates/app/src/main.rs)
- [switch.bat](file://switch.bat)
- [engine.rs](file://crates/core/src/engine.rs)
- [journal.rs](file://crates/core/src/journal.rs)
- [input.rs](file://crates/core/src/input.rs)
- [recode.rs](file://crates/core/src/recode.rs)
- [config.rs](file://crates/core/src/config.rs)
- [lib.rs](file://crates/core/src/lib.rs)
- [Cargo.toml](file://Cargo.toml)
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
9. [2026-12-08 Audit](#2026-12-08-audit)
10. [Conclusion](#conclusion)

## Introduction

This chapter is an operations-oriented guide for running, diagnosing, and maintaining QEX Switch — a Windows keyboard hook and text recoder that mimics Punto Switcher behavior. It focuses on:

- Using the built-in diagnostics flags (`--spy-keys`, `--spy-ms`, `--selftest`) to observe raw input and verify behavior.
- Reading and interpreting the append-only timestamped journal (`switch.log`) for post-mortem analysis.
- Correlating log timestamps with timing-related configuration (`STALE_GAP_MS`, `--gap-ms`, `--hold-ms`, `--linger-ms`, `--settle-ms`).
- Troubleshooting frequent failure modes (blocked hooks, stale listeners, duplicate triggers, clipboard corruption, ignored/injected events).
- Understanding unit testability of pure components (`Engine`, `recode::skipped()` coverage).
- Compiling and prioritizing known limitations and suggesting mitigation strategies.

The goal is to help operators, maintainers, and contributors reason about problems without needing to trace through every crate first.

## Project Structure

QEX Switch is organized as a Cargo workspace with five crates:

| Crate | Role | Key Responsibility |
| --- | --- | --- |
| `switch-app` (`crates/app`) | Binary entry point | Argument parsing, lifecycle, signal handling, `--spy-keys`, `--selftest`, tray integration |
| `switch-core` (`crates/core`) | Platform-independent engine | Rules engine, hotkey specification, text recoding table, clipboard protocol, config, journal, input abstraction |
| `switch-win` (`crates/win`) | Windows platform layer | Clipboard access, focus/window helpers, low-level hook installation, virtual key codes, instance management |
| `stub` (`crates/stub`) | Test harness | Placeholder action used by default config and self-test |
| `switch-ui` (`crates/ui`) | Settings window | Tauri binary `switch-ui`; records the combination through the same `switch_core::record` and tells the listener to reload after saving |

```mermaid
graph TB
    subgraph "Workspace"
        App["app (binary)<br/>main.rs"]
        Core["core (library)<br/>engine, recode, config,<br/>journal, input"]
        Win["win (platform)<br/>hook, clipboard, inject"]
        Stub["stub<br/>mock action"]
        Ui["ui (Tauri)<br/>switch-ui"]
    end
    App --> Core
    App --> Win
    Stub --> Core
    Win --> Core
    Ui --> Core
    Ui --> Win
```

**Diagram sources**
- [lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [Cargo.toml:1-16](file://Cargo.toml#L1-L16)

The binary resolves its config and log paths from `--print-config` and `--print-log`, which lets `switch.bat` drive the user-facing menu without hardcoding file locations.

**Section sources**
- [main.rs:175-186](file://crates/app/src/main.rs#L175-L186)
- [switch.bat:29-39](file://switch.bat#L29-L39)
- [Cargo.toml:1-16](file://Cargo.toml#L1-L16)

## Core Components

The operations-relevant core surface lives mostly in `switch-core`, exposed through `lib.rs`. The most important pieces for diagnostics are:

- `Engine`: maps a stream of `KeyEvent` objects into `Fire` notifications, `consume` decisions, and the `caps` verdict of a Caps Lock release. Time flows in via `KeyEvent.at_ms`, which means testing does not require real hardware or OS event loops.
- `Journal`: opens an append-only file and writes lines prefixed with a local timestamp; optionally mirrors lines to stderr.
- `Config`: reads `config.json`, locates it in application-relative directories, and provides defaults (`hotkey`, `double_hotkey`, `consume_hotkey`, `ignore_injected`, `log_file`).
- `recode`: the keyboard-to-text substitution table and the `skipped()` function that enumerates ambiguous symbol pairs that must never be swapped.
- `InputBackend` / `KeyEvent`: the single cross-platform interface for listening, injecting keystrokes, and reporting monotonic millisecond timestamps.

Key public types surfaced by `lib.rs` include `Engine`, `Rule`, `RuleKind`, `Spec`, `PhysicalKey`, `KeyEvent`, `Control`, and `BackendError`.

**Section sources**
- [lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [engine.rs:8-106](file://crates/core/src/engine.rs#L8-L106)
- [journal.rs:38-124](file://crates/core/src/journal.rs#L38-L124)
- [input.rs:8-41](file://crates/core/src/input.rs#L8-L41)

## Architecture Overview

At runtime, `main` parses arguments, loads config, opens the journal, and either enters spy/selftest mode or runs the full listener. The engine consumes `KeyEvent`s produced by the platform backend and decides whether a rule fires and whether the event should be hidden from applications.

```mermaid
sequenceDiagram
    participant User as "Operator"
    participant Main as "app main"
    participant Config as "config.load"
    participant Journal as "Journal.open"
    participant Backend as "InputBackend (switch-win)"
    participant Engine as "Engine.on_key"
    participant Action as "Action executor"

    User->>Main: run with args / --spy-keys / --selftest
    Main->>Config: load(config path)
    Config-->>Main: LoadedConfig
    Main->>Journal: open(log path, mirror=false)
    Journal-->>Main: Journal handle
    Main->>Backend: listen(on_event)
    Backend-->>Main: KeyEvent stream
    Main->>Engine: on_key(KeyEvent)
    Engine-->>Main: Outcome(fires, consume, caps)
    alt fires present
        Main->>Action: execute resolved action
        Action-->>Main: Result
    end
```

**Diagram sources**
- [main.rs:147-254](file://crates/app/src/main.rs#L147-L254)
- [engine.rs:92-106](file://crates/core/src/engine.rs#L92-L106)
- [journal.rs:54-95](file://crates/core/src/journal.rs#L54-L95)

## Detailed Component Analysis

### Spy Keys Mode and Timing Flags

`--spy-keys` launches a no-op listener whose only job is to report what actually reaches applications, without hiding anything. It is the primary tool for confirming whether low-level hooks intercept or let events pass. `--spy-ms <N>` restricts the observation window to N milliseconds; passing 0 runs indefinitely until interrupted. If `--spy-ms` is provided without `--spy-keys`, argument parsing rejects it explicitly.

Default timing values come from `Options::default()`:

| Flag | Default | Meaning |
| --- | --- | --- |
| `--gap-ms` | 120 | Gap between modifier/state transitions |
| `--hold-ms` | 40 | Hold duration semantics |
| `--linger-ms` | 700 | Linger tolerance window |
| `--settle-ms` | 150 | Wait between Ctrl+V and returning the buffer snapshot |

The distinction matters for operations because `--settle-ms` controls how long the code waits after `Ctrl+V` before capturing the clipboard — applications read the clipboard asynchronously, so capturing too early returns stale content.

**Section sources**
- [main.rs:89-120](file://crates/app/src/main.rs#L89-L120)
- [main.rs:1631-1697](file://crates/app/src/main.rs#L1631-L1697)
- [main.rs:122-146](file://crates/app/src/main.rs#L122-L146)
- [main.rs:1959-1982](file://crates/app/src/main.rs#L1959-L1982)

### Self-Test Verification

`--selftest` sends a combination back into the system and immediately verifies whether the listener heard it. It is useful for confirming that hook installation succeeded and that injected events reach the listener. An empty `--selftest ""` means «use the hotkey rule from the config», a non-empty argument is parsed as a spec, and `--count` defaults to 1 while `switch.bat` offers 2 as the fallback answer. The `--selftest "rctrl" --count 2` line in `usage()` is an example, not a default.

An important operational detail: when running `--selftest`, `ignore_injected` is forcibly disabled, otherwise the listener would ignore its own `SendInput`-generated events and the test would appear broken.

A critical caveat from the 2026-12-08 audit (item 1.4): `--selftest` goes through `acquire_listener`, so with a live listener it sends `Takeover` and displaces it, and the injector thread ends with `std::process::exit(0)` — after the self-test no listener is left at all, and hotkeys silently stop working. Until the defect is fixed (roadmap queue 3: the mode must refuse to run while the mutex is held, or run without `Takeover`), run `--selftest` only instead of a listener, and start the listener again after the check.

**Section sources**
- [main.rs:716-740](file://crates/app/src/main.rs#L716-L740)
- [main.rs:1884-1885](file://crates/app/src/main.rs#L1884-L1885)
- [switch.bat:110-118](file://switch.bat#L110-L118)

### Journal Format and Post-Mortem Inspection

The journal is opened in append mode and rolls over instead of growing forever: once a line pushes the file past `log_max_bytes` (default `DEFAULT_MAX_BYTES` = 1 MiB), the file moves to `<name>.1` and the journal continues from zero, so at most two files stay on disk; `log_max_bytes = 0` removes the cap, and an empty `log_file` turns the file off entirely. Each line begins with a local timestamp formatted as `%Y-%m-%d %H:%M:%S%.3f`, followed by two spaces and the message body. The path comes from the `log_file` field of `config.json` (default `switch.log`), and relative log paths are resolved against the config directory.

To obtain the log location without starting the listener, use `--print-log`. To obtain the config location without starting the listener, use `--print-config`. Both print exactly one line suitable for shell consumption, which is why `switch.bat` calls them unquoted and captures stdout.

Expected log lines include spy observations (`spy: ...`), total event counts observed within the timed window, reload/takeover signals, and initialization notes. Because the file rolls over, everything older than one rollover is gone — the ring is two files, not an archive, so copy `switch.log.1` aside before a long debugging session.

**Section sources**
- [journal.rs:109-137](file://crates/core/src/journal.rs#L109-L137)
- [config.rs:210-227](file://crates/core/src/config.rs#L210-L227)
- [main.rs:231-254](file://crates/app/src/main.rs#L231-L254)
- [main.rs:1641-1697](file://crates/app/src/main.rs#L1641-L1697)
- [switch.bat:29-39](file://switch.bat#L29-L39)

### Stale Gap and Timing Correlation

`STALE_GAP_MS = 3_000` is a deliberate constant: if the elapsed time since the last processed event exceeds 3 seconds, the engine assumes its internal state is stale — typically because a UAC prompt or another protected dialog blocked the hook, so subsequent events are not trustworthy. In that case `on_key` calls `reset()`, which drops the armed rules, the held keys, every single-shot episode and any open Caps press before continuing.

For operations, this means:

- If you see sudden silent gaps in behavior after switching away to a sensitive screen, expect the engine to reset its state automatically rather than leak old state forward.
- `--gap-ms`, `--hold-ms`, `--linger-ms`, and `--settle-ms` operate at different layers than `STALE_GAP_MS`. They shape how long modifiers are tolerated and how long the clipboard capture waits; they do not override the 3-second staleness gate, which guards against a fundamentally broken input session.
- When diagnosing timing failures, always compare log timestamps (local clock, millisecond precision) with the expected inter-event windows your scenario produces. If consecutive events in your scenario exceed 3 seconds apart, the engine will intentionally discard accumulated state.

```mermaid
flowchart TD
    Start(["on_key(event)"]) --> CheckInjected{"ignore_injected<br/>and injected?"}
    CheckInjected -->|Yes| ReturnEmpty["Return empty Outcome"]
    CheckInjected -->|No| CheckStale{"Last event gap<br/>> STALE_GAP_MS?"}
    CheckStale -->|Yes| Reset["Reset armed + held + episodes"]
    CheckStale -->|No| KeepState["Keep current state"]
    Reset --> SetLast["Set last_event_ms = event.at_ms"]
    KeepState --> SetLast
    SetLast --> Enabled{"enabled && !muted?"}
    Enabled -->|No| ClearAndReturn["reset() + empty Outcome"]
    Enabled -->|Up event| HandleUp["Handle release<br/>consume if hidden;<br/>single rules fire once<br/>no non-toggle key is held"]
    Enabled -->|Down event| PushHeld["Push held key"]
    PushHeld --> EvaluateRules["Update single-rule episodes<br/>Evaluate double rules"]
    EvaluateRules --> DecideConsume{"rule.consume?<br/>(double rule only)"}
    DecideConsume -->|Yes| MarkHidden["Mark held key hidden"]
    DecideConsume -->|No| FireOnly["Push fire only"]
    MarkHidden --> FireOnly
    FireOnly --> Finish(["Return Outcome"])
```

**Diagram sources**
- [engine.rs:268-466](file://crates/core/src/engine.rs#L268-L466)

**Section sources**
- [engine.rs:105-108](file://crates/core/src/engine.rs#L105-L108)
- [journal.rs:1-20](file://crates/core/src/journal.rs#L1-L20)

### Clipboard Swaps During Recode

Recode selection works by backing up the selected text, translating characters according to the fixed physical-key table, and restoring it. Two hazards matter for operators:

1. `CF_UNICODETEXT` swaps must be atomic with respect to readers. Applications may begin reading the clipboard after `Ctrl+V` but before the swap completes, producing corrupted output. That is precisely why `--settle-ms` exists: the code deliberately pauses before returning the snapshot so applications that race can observe consistent content.
2. Ambiguous punctuation pairs cannot be safely swapped. The `skipped()` function enumerates them and documents them as intentional no-ops rather than lost keys.

One more quirk comes from the application side rather than from the pipeline: `Ctrl+C` in a Chromium chat field returns each contenteditable line with a trailing U+200B zero-width space. Since `865c024` the recode pipeline counts it as a word boundary, so an expansion no longer stops on an invisible character and the tail is pasted back byte for byte ([clipboard.rs:207-242](file://crates/core/src/clipboard.rs#L207-L242)).

If you observe corrupted clipboard content during heavy use, reduce contention first, then inspect the clipboard-related error variants reported by `BackendError::Clipboard`. Since commit `d9ef66f` any recode failure after our own `Ctrl+C` tries to restore the snapshot on its own, and when that restore fails it appends «буфер остался с нашей копией, снимок не вернулся: …» to the error ([clipboard.rs:312-343](file://crates/core/src/clipboard.rs#L312-L343)).

**Section sources**
- [recode.rs:26-96](file://crates/core/src/recode.rs#L26-L96)
- [recode.rs:184-197](file://crates/core/src/recode.rs#L184-L197)
- [input.rs:29-41](file://crates/core/src/input.rs#L29-L41)

### Unit Testability of Pure Components

Two components are specifically designed to be deterministic and free of OS dependencies:

- `Engine`: receives `KeyEvent` structs populated with monotonic timestamps. Because there is no live hook or thread involved, tests can construct arbitrary sequences — including double presses that arrive late enough to trigger `STALE_GAP_MS` — and assert on the resulting `Outcome.fires`, `consume` flag and `caps` verdict. The struct also exposes `rules()`, `is_enabled()`, `set_enabled()`, `is_muted()`, `set_muted()`, and `on_key()`, giving complete control over activation state and rule exposure.
- `recode::skipped()`: returns the explicit list of `(vk, en_char, ru_char)` triples that are deliberately excluded from swapping. It has dedicated tests asserting that each ambiguous pair remains unchanged under `recode()`. Together, these two cover the highest-risk surfaces: accidental triggering and accidental loss of punctuation keys.

There is no virtual-input backend: the trait's default `InputBackend::inject` answers `BackendError::Unsupported`, and only the Windows listener overrides it with real `SendInput`. That is why `--selftest` exercises the live injection path and depends on hook availability and on `ignore_injected` being disabled for the test instance.

Coverage as of 2026-12-08 (audit, §6): 202 `#[test]` — core 156, win 35, app 11, ui 0, stub 0; 3 of them `#[ignore]`. Zero tests in `win/{hook,ipc,inject,window,vk}.rs`, `ui/src/main.rs` and the whole `ui/web`; there is not a single integration-test directory `crates/*/tests`, and CI (`.github/workflows/pages.yml`) builds neither `switch-ui` nor the MSI. The priority tests, each catching a specific audit defect, are listed in [docs/audit-2026-12-08.md](file://docs/audit-2026-12-08.md).

```mermaid
classDiagram
    class Engine {
        -Vec~Rule~ rules
        -Vec~Option~armed~ armed
        -Vec~Episode~ episode
        -Vec~Held~ held
        -bool ignore_injected
        -Option~u64~ last_event_ms
        -bool enabled
        -bool muted
        -Option~u64~ caps_hold_ms
        -Option~CapsPressState~ caps_press
        +new(rules, ignore_injected) Engine
        +rules() &[Rule]
        +is_enabled() bool
        +set_enabled(on) void
        +on_key(ev) Outcome
    }
    class Rule {
        +RuleKind kind
        +Spec spec
        +u8 press_count
        +u64 window_ms
        +bool consume
    }
    class Outcome {
        +Vec~Fire~ fires
        +bool consume
        +Option~CapsPress~ caps
    }
    class Fire {
        +RuleKind kind
        +String spec
        +Vec~PhysicalKey~ keys
        +u64 at_ms
    }
    class KeyEvent {
        +PhysicalKey key
        +bool down
        +bool injected
        +u64 at_ms
    }
    Engine --> Rule : "matches against"
    Engine --> Outcome : "returns"
    Engine --> KeyEvent : "consumes"
    Outcome --> Fire : "contains"
```

**Diagram sources**
- [engine.rs:42-190](file://crates/core/src/engine.rs#L42-L190)
- [input.rs:8-25](file://crates/core/src/input.rs#L8-L25)

**Section sources**
- [engine.rs:42-248](file://crates/core/src/engine.rs#L42-L248)
- [recode.rs:278-313](file://crates/core/src/recode.rs#L278-L313)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

## Dependency Analysis

The binary depends on `switch-core` and `switch-win`; `switch-core` depends on `serde`, `serde_json`, `thiserror` and `chrono`, while `crates/ui` adds `tauri`. The `windows` crate is pinned once, in the workspace manifest, to version `0.62` with a large feature set (keyboard and messaging, clipboard and OLE, memory, COM, GDI, console, filesystem, shell, registry), and `switch-win` inherits it through `windows.workspace = true`.

```mermaid
graph LR
    App["switch-app"] --> Core["switch-core"]
    App --> Win["switch-win"]
    Win --> Core
    Core --> Serde["serde_json"]
    Core --> Chrono["chrono"]
    Core --> ThisError["thiserror"]
    Win --> Windows["windows 0.62"]
```

**Diagram sources**
- [Cargo.toml:36-44](file://Cargo.toml#L36-L44)
- [Cargo.toml:46-78](file://Cargo.toml#L46-L78)

**Section sources**
- [Cargo.toml:36-78](file://Cargo.toml#L36-L78)

## Performance Considerations

Several design choices directly affect operation stability:

- Journal I/O is serialized by `Mutex<Sink>` (whose `file` field is an `Option<File>`), with an explicit flush on every line and the rollover performed under the same lock. This keeps logs durable but introduces synchronous filesystem writes on the event path. For very high keyboard traffic, expect occasional micro-pauses around flush.
- `stale_gap` resets are cheap vector resizes and retain passes over small `held` lists; the dominant cost is per-event evaluation of all rules against pressed-key sets.
- The recoding table is built once per process using `OnceLock<HashMap>`, so lookup cost is O(1) per character after lazy initialization.
- `--spy-ms` limits wall-clock observation time; without it, the observer runs until interrupted, keeping a growing in-memory event counter. Use `--spy-ms` when profiling short bursts rather than leaving observers attached overnight.
- The `windows` crate enables a broad feature set, increasing compiled size and compile time. This is intentional but visible to operators building locally.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

### Hook Installation Blocked by Security Restrictions

Low-level hooks cannot be installed inside protected dialogs such as UAC prompts. When this happens, the hook is effectively dead while those screens are visible. The engine detects this indirectly through `STALE_GAP_MS`: if the gap between events grows beyond 3 seconds, accumulated armed, held and episode state is discarded.

Diagnostic steps:

1. Run `--selftest "rctrl" --count 2` to confirm the listener hears synthetic input. If it reports nothing, the hook was likely never installed or was torn down.
2. Enable verbose observation temporarily: run `--spy-keys` in a separate window and type the same combination. If spy sees keys while the listener does not, the hook is filtering events before the application surface.
3. Inspect the journal for initialization warnings and reload messages. An unopenable journal file is not fatal: `Journal::with_max` keeps `None` instead of a handle, `file_failed()` reports the situation, and the app warns that the journal lives only in the console — so a missing `switch.log` normally means an empty `log_file` or an unwritable path, not a listener that never started.

Caveat from the 2026-12-08 audit: step 1 displaces a live listener (item 1.4, see [Self-Test Verification](#self-test-verification)) — start the listener again after `--selftest`.

**Section sources**
- [engine.rs:272-278](file://crates/core/src/engine.rs#L272-L278)
- [journal.rs:54-81](file://crates/core/src/journal.rs#L54-L81)
- [main.rs:233-254](file://crates/app/src/main.rs#L233-L254)

### A New Instance Displaces the Running One

A second `switch.exe` cannot share the hook: the listener name `Local\QEX.Switch.listener` is an inter-process mutex, and `acquire_listener()` treats a held name as "someone is already listening" and displaces them. It sends the `Takeover` signal through the message-only window of the same name, then polls the mutex every 50 ms for up to 2 s (40 attempts) while the old instance journals "ipc: вытеснение — выхожу" and exits on its own. If the owner is still there after the polite window, and the window still belongs to that same pid (`ipc::owner()` is re-checked so we never kill an unrelated process that grabbed the name meanwhile), `process::terminate(pid)` ends it, and the poll runs for another second.

`switch.bat` additionally runs `taskkill /IM switch.exe /F` before launching, so through the menu the displacement path is rarely needed; it exists for a double click on the exe, for a second terminal, and for the settings window restarting the listener.

The cost of the forced path is a ghost tray icon: `TerminateProcess` does not run `Shell_NotifyIconW(NIM_DELETE)`, so Windows keeps the old icon until the notification area is repainted.

Diagnostic steps:

1. Confirm only one listener is active: `Get-Process switch` (or the journal line `takeover: pid {pid} вышел штатно, слушаю я` / `takeover: pid {pid} снят, имя свободно`).
2. To hand the name over without launching anything, use `switch.exe --signal takeover` — the running instance removes its tray icon and exits.
3. After replacement, re-run `--selftest` to verify the fresh instance owns the hook.

**Section sources**
- [switch.bat:97-108](file://switch.bat#L97-L108)

### Duplicate Triggers from Two Listeners

Duplicate triggers mean two running instances, which since the takeover signal should only happen if an older build (without `acquire_listener`) is started next to a new one, or if two different mutex names are in play. Each instance installs its own hook and each receives every keystroke, so two listeners mean two executions of the same action. `switch.bat` avoids this by `taskkill`-ing previous instances before launching, and a current build displaces the owner of the listener name on its own.

Operational recommendation: always launch through `switch.bat` unless you manage the process lifecycle yourself, and always verify a single PID is alive after relaunch.

**Section sources**
- [switch.bat:97-108](file://switch.bat#L97-L108)

### Clipboard Corruption During CF_UNICODETEXT Swaps

Corruption usually means a reader beat the writer. Mitigation steps:

1. Raise `--settle-ms` for the listener run to give applications more time to establish a reader context before the swap finishes; it is a command-line flag with a 150 ms default, not a field of `config.json`.
2. Avoid invoking heavy actions that perform their own clipboard reads concurrently with the recode path.
3. Watch for `BackendError::Clipboard` on the recode path — the pipeline turns it into a `recode error: ...` journal line plus a console message, so the failure is logged instead of crashing the listener.
4. Verify no other recoder (including Punto itself) is simultaneously reading the same clipboard region.

**Section sources**
- [input.rs:29-41](file://crates/core/src/input.rs#L29-L41)
- [main.rs:109-115](file://crates/app/src/main.rs#L109-L115)

### `ignore_injected` Preventing Intended Triggers

When `ignore_injected` is enabled — the default — any keystroke synthesized by `SendInput` is dropped by the engine before rule evaluation. This protects against infinite recursion where the recode action re-sends keys it just consumed. However, it also means `--selftest` would silently see nothing if left enabled, which is why the code forcibly disables it for self-test invocations and warns accordingly.

Diagnosis:

- If `--selftest` reports no reception, verify `ignore_injected` in `config.json` and note that the CLI overrides it only for the self-test instance.
- If genuine actions are not firing after `Ctrl+V`, consider whether your workflow depends on synthetic keystrokes arriving at the same listener.

**Section sources**
- [main.rs:716-726](file://crates/app/src/main.rs#L716-L726)
- [engine.rs:269-271](file://crates/core/src/engine.rs#L269-L271)
- [config.rs:51-58](file://crates/core/src/config.rs#L51-L58)

### `consume_hotkey` Hiding Both Down and Up Events (Double Rule Only)

When a double rule matches on a press and `rule.consume` is true, the engine marks the corresponding held key as hidden and sets `consume` on the `Outcome`. That flag propagates upward so both the original press and its matching release are suppressed. The documentation notes that hiding the release without hiding the press would leave applications believing a modifier is still depressed, producing inconsistent state.

A single-shot rule never hides presses at all: its decision arrives on release, when the keys have already reached applications and cannot be retroactively hidden. The listener and the journal honestly print `consume=нет (решение на отпускании)` for it.

Operational consequence: enabling `consume_hotkey` makes the double rule's keystrokes transparent to target applications, including Punto. A single hotkey's keystrokes always reach applications, which is also handy for debugging interception behavior.

**Section sources**
- [engine.rs:445-466](file://crates/core/src/engine.rs#L445-L466)
- [config.rs:51-58](file://crates/core/src/config.rs#L51-L58)
- [main.rs:677-697](file://crates/app/src/main.rs#L677-L697)

### Keys go silent: look for `приоритет:` lines in the journal

If every input path stops at once — the single hotkey, the double tap and the Caps Lock layout switch — while the tray icon stays alive, the likely cause is not a failed install but a removed hook: under a RAM shortage the process working set was trimmed, code pages moved to the paging file, the `WH_KEYBOARD_LL` callback missed `LowLevelHooksTimeout`, and Windows dropped the hook without a word.

Start with the four lines prefixed with `приоритет:` that the listener thread writes just before `backend.listen()`: `класс процесса High`, `приоритет нити хука Highest`, `рабочий набор закреплён от 12 МБ до 192 МБ`, and `лимит колбэка хука: HKCU\Control Panel\Desktop\LowLevelHooksTimeout = … мс` (when the registry value is absent, the last line states that the system default of 300 ms applies). A failure of any of the three `raise_priority()` calls is itself the explanation for the silence, and the fourth line shows the limit that is actually in force. The 2026-12-08 stand measurement (`app\switch.exe`, md5 `f22a8f999ec2be2801248010fd0bbf98`, pid 20128) shows all four with "error 0": High process class, 13.18 MiB working set against a pinned 12 MiB floor, 9 threads, and `LowLevelHooksTimeout = 3000 ms` in HKCU. The pinned floor blocks background trimming by the system, not an explicit order — after `EmptyWorkingSet` the set dropped to 1.91 MiB and the listener survived. Then confirm the live hook with `--selftest` and check that exactly one listener instance is running.

**Section sources**
- [hook.rs (raise_priority):89-143](file://crates/win/src/hook.rs#L89-L143)
- [main.rs (tap thread):1141-1155](file://crates/app/src/main.rs#L1141-L1155)

## 2026-12-08 Audit

The full text is [docs/audit-2026-12-08.md](file://docs/audit-2026-12-08.md) (branch `feat/installer-update-and-first-run`). The audit continues the 2026-12-06 review and covers four layers — `app`, `win`, `core`, `ui` together with the installer: 4 critical defects, 24 important ones, trivia, platform-code leaks into the core, auto-test gaps, optimizations and a 12-queue roadmap. Every major finding was cross-checked against the code or live measurements; one critical finding of the layer reviews was refuted (see below).

### Critical defects

| № | Location | Defect | Consequence |
|---|---|---|---|
| 1.1 | installer, `StartApp` action (working build of the installer cycle) | exe CustomAction with `Return="ignore"` is type 82, a synchronous wait for the direct child; `switch.exe` lives forever | `/i` and `/qn` never return a code, other MSIs get 1618; killing msiexec = rollback with a listener already alive [measured; closed by `fcc28fd`/`41d745a`: `StartApp` calls the short-lived `--start-listener` launcher, `StopListener` removes the listener before `InstallValidate`] |
| 1.2 | `win/clipboard.rs:59` | `CF_TIFF = 19` instead of 6 (`WinUser.h`, SDK 10.0.22621.0) | format 6 reaches neither `is_content_format` nor `buffer_kind`: a TIFF in the clipboard counts as “empty”, the pipeline does not block on content loss and overwrites the user's picture [SDK measurement] |
| 1.3 | `win/clipboard.rs:113-115` | `CF_PALETTE` (9) is not in `is_object_handle` | `HPALETTE` is an object, not an `HGLOBAL`; `copy_block` calls `GlobalLock`/`GlobalSize`: the same failure class measured on 2026-12-05 for `CF_BITMAP` — `0xc0000374`, process death without a panic |
| 1.4 | `app/main.rs:816`, `:500`, `:2075` | `--selftest` goes through `acquire_listener`, sends `Takeover`, and the injector thread ends with `std::process::exit(0)` | diagnostics silently kill the working product and leave nobody behind: hotkeys stop working without a single line shown to the user |

### Important: 24 items by layer

- **Core (2.1–2.6):** on a failed `rename` in `rotate()` the descriptor is already closed and no new one is opened — the journal silently dies until restart; `set_field` writes `config.json` directly, without temp+rename or locking, so a parallel read-modify-write from the tray and the window loses an update; `set_flag` accepts any field name and can write a config the program will no longer read; two word-boundary definitions (`is_whitespace()` vs `is_boundary()`) — inside `recode_smart` a ZWSP glues words together; a lost key-up keeps the key in `held` until the `STALE_GAP_MS` idle; the Caps branch does not check that the key is actually in `held`, so a short tap after a lost release is treated as auto-repeat.
- **Windows layer (2.7–2.14):** a failed snapshot leaves “taken, empty”, and the next `restore()` wipes the user's clipboard and reports success; an empty enumeration on the second attempt is accepted as truth; the value “0” (the switch turned off in the Windows panel) maps to `None`, and the program injects the fallback Alt+Shift; a partial `SendInput` acceptance does not release the already-accepted key-downs; the `RegisterWindowMessageW` result is unchecked (on failure id = 0 = `WM_NULL`); `quit()` reads `HOOK_THREAD` without a guard flag; a genuine `RegisterClassW` failure is indistinguishable from “no class”; a panic inside a callback unwinds through `extern "system"` — an abort at the nounwind boundary.
- **Application and settings window (2.15–2.20):** `restart_self` does not carry the tray checkbox state — what the user turned off comes back on after a Reload restart; `usage()` does not describe `--help`, `--config`, `--restarts`, `--pause` although the parser accepts them; a second `switch-ui` instance raises the open window and exits before `read_args()` — `--record` is lost; a `Resume` failure is rolled back and not retried, so recoding stays dead while the window is open; on a core failure the page pops the last code instead of the offending one; the “armed”/`save()` races and `state = null` break the page without a message.
- **Installer (2.21–2.24):** `config.json` was removed on a full uninstall; rebuilding the same version multiplied ARP registrations; uninstalling the MSI copy cleared the portable copy's autostart; the manifest comments contradicted the measurements and themselves. **All four items are closed** by commit `41d745a` (`Permanent`, `AllowSameVersionUpgrades`, `off-mine`, comments aligned with the measurements). Details and the cycle measurements are in the “2026-12-08 Audit” section of the “Windows Installer (WiX + MSI)” page.

### Auto-tests: the gaps

202 `#[test]`: core 156, win 35, app 11, ui 0, stub 0; 3 `#[ignore]`. Zero tests in `win/{hook,ipc,inject,window,vk}.rs`, `ui/src/main.rs` and the whole `ui/web`; no integration directories `crates/*/tests`; CI (`.github/workflows/pages.yml`) builds neither `switch-ui` nor the MSI. Priorities (§6 of the audit): IPC integration in `switch-app`; `hook::quit()` before the id is published; the standard-format table for ids 1…18 from `WinUser.h`; `restore()` after a failed `snapshot()`; `rotate()` with a busy file; config atomicity; word-boundary consistency; stray key-up and lost Caps in the engine; `switch-ui` units; cross-checking `MAX_KEYS` (JS) against `MAX_TOKENS` (core); MSI smoke in CI; a page smoke test via Playwright/WebDriver.

### Platform leaks into the core

For the ports (Linux/macOS), audit §5 lists: the recode table is bound to Windows VK codes and the Windows RU layout; the `program: "stub.exe"` default; `with_extension("exe")` without a `cfg`; `#[cfg(windows)]` + `CREATE_NO_WINDOW` inside the core; `spawn` without `wait`/reaper (zombies on Unix); the “Windows flips the toggle on press” semantics, `LowLevelHooksTimeout` and the `GetKeyState` delay; the names `CF_UNICODETEXT`/`CF_DIB`/`MSDEVLineSelect` in docs and the mock. This does not break port compilation, but it encodes behavior that will be wrong on X11/Quartz.

### Hot-path optimizations

The first four rows of §7 sit on the path of every trigger: two full copies of the snapshot (`clone` instead of `mem::take`, ~2× traffic); `format_name()` is called 2–3 times per format; `wait_change` raises `OpenClipboard` + enumeration + names 16 times although only `CF_UNICODETEXT` is needed (hundreds of system calls and ≈320 ms); a `sleep` both after the last attempt and on first-attempt success. The hook callback limit on the measurement machine is 3 000 ms: there is headroom, but the latency is felt by the user.

### Refuted

The layer reviews' claim that “`FindWindowExW(None, None, …)` does not find a message-only window, so `--signal reload`, `Pause` and `Takeover` do not work” (labelled critical) was refuted by a live measurement: at 21:33:19 the signal arrived — the journal shows «ipc: пришёл сигнал Reload от pid 26712», and listener 28112 restarted as 35856. On this Windows the search with a `NULL` parent does find the window. Also withdrawn: “the `quit` flag in `ipc.rs` is never reset” (the “one `spawn` per process” contract is documented; the spot gets a test), “`tab_of` silently writes the wrong field for an unknown `kind`” (the page sends only two constants), and “`--autostart off` removes a foreign `Stale` path” as a CLI defect (a deliberate decision with a comment; the defect is only the call from the MSI).

### Roadmap: 12 queues

The order is by risk to the user, not by development convenience; each step = a separate branch from `master` (the installer already has its own), acceptance criteria are given in §9 of the audit.

| Queue | Work |
|---|---|
| 1 | ~~Installer cycle~~ — done (`fcc28fd`, `41d745a`): the cycle is green on all invariants (one ARP entry, config survives uninstall); the uninstall pause is time-bounded, its cause is unfound and it no longer reproduces after 23:08 — the trace and binary signing remain in store for a repeat |
| 2 | Clipboard: constants and snapshot (1.2, 1.3, 2.7, 2.8) |
| 3 | `--selftest` must not touch a live listener (1.4) |
| 4 | Journal and config: write survivability (2.1–2.3) |
| 5 | Word-boundary consistency + engine (2.4–2.6) |
| 6 | Windows layer: false success and sticking (2.9–2.14) |
| 7 | Settings window: races and the second instance (2.15–2.20) |
| 8 | ~~Checkboxes in the settings window~~ — done (`8e7badc`): `caps_switches_layout`, `recode_switches_layout`, `smart_replace`, autostart; commands `set_flag`/`set_autostart`, field whitelist, Reload after `set_flag` |
| 9 | Hot-path optimizations (§7, first four rows) |
| 10 | Tests and CI (§6): `switch-ui` and the MSI built in CI, IPC integration and MSI smoke green |
| 11 | Documentation and wiki: test counts agree everywhere |
| 12 | Port: move platform code out of the core (§5), cross-check with `docs/plan-linux.md` |

Deliberately deferred (not in the roadmap): a hook liveness watchdog, UIA selection confirmation, the manifest and the MSI autostart checkbox from the old release plan, macOS stages 6.2–6.4.

### Installer cycle: done, measurements and the uninstall pause

Queue 1 is closed by commits `fcc28fd` and `41d745a`, queue 8 by commit `8e7badc` (branch `feat/installer-update-and-first-run`). Listener lifecycle in the installer: `--start-listener` is a short-lived launcher that spawns a detached grandchild and exits in ~50 ms (`Return="ignore"` waits for the direct child, so the action calls the launcher, not the listener itself); `--stop-listener` posts Takeover, waits 2 s politely for the exit, then terminates forcibly, and returns only once the process is gone. `StopListener` sits before `InstallValidate`, `StartApp` after `InstallFinalize`. The config component is `NeverOverwrite` + `Permanent` — it survives repair, major upgrade and full uninstall; `AllowSameVersionUpgrades="yes"` stops a rebuilt same-version MSI from multiplying ARP registrations; uninstall clears autostart with the `off-mine` key — a foreign Run path is left alone.

The `.sandbox/msi-cycle.ps1` cycle (run after reboot, 22:29–22:30, packages 0.3.900/0.3.901) is green on every invariant:

| Step | Time | Invariants |
|---|---|---|
| fresh install 0.3.900 | 1 081 ms | listener alive, one ARP entry (HKLM), config created |
| reinstall with the same file (repair) | 410 ms | one entry, config md5 `3F97831D…` untouched |
| major upgrade 0.3.900 → 0.3.901 | 852 ms | one entry, listener alive, config intact |
| uninstall after `--autostart on` | 16 334 ms (note) | ARP 0, own Run cleared, config survived the uninstall |
| reinstall + a foreign path in Run | 806 ms | the foreign Run was replaced by the portable copy |
| uninstall with the foreign Run | 16 777 ms (note) | the foreign Run survived, ARP 0 |

The 15–58 s uninstall pause inside `InstallValidate` was investigated (audit §8). Refuted by measurements: the live listener (removed before `InstallValidate`, the pause remains), Restart Manager (`Disable` gives 20 101 / 20 819 / 17 302 ms — no better), the unresponsive Nahimic window (removing it did not remove the pause), network drives (≤ 572 ms), the handle scan and CPU (+0 ms for msiexec/MsMpEng/SearchIndexer/SearchProtocolHost during the pause), the network (not a single TCP connection). The candidate “a binary hash new to the machine”, offered at 22:40–22:43 (three stub.exe hashes gave 15 533 / 15 208 / 15 448 ms against 625 / 652 / 655 ms on known bytes), was withdrawn by the overnight run 23:12–23:16: packages 0.3.905, 0.3.906 (identical bytes, a new `ProductCode`) and 0.3.907, all with fresh switch.exe and stub.exe hashes, uninstalled in 685 / 803 / 1 318 ms. A cold installer service is refuted too: `Stop-Service msiserver` plus an uninstall gave 696 ms against 690 ms with the service already running (`Start-Service msiserver` alone takes 276 ms), and a busy environment (live listener + an open `switch-ui.exe` window) did not reproduce the pause either. Since 23:08 the pause no longer reproduces, while install, reinstall and upgrade always stay ≤ 1.1 s. The owner of the wait was not caught (the ETL of the slow run was lost to a race between two workers sharing an ETW session name), so what remains is the system file check hypothesis and the mitigation candidate — Authenticode signing of the binaries. The tracing infrastructure is ready (`.sandbox/msi-trace5.ps1`, provider selectors), but capturing requires UAC. The cycle ceiling was raised to 90 s, a pause >10 s is written as a note, the invariants are mandatory.

Details — the “2026-12-08 Audit” section of the “Windows Installer (WiX + MSI)” page and [docs/audit-2026-12-08.md §8](file://docs/audit-2026-12-08.md).

**Section sources**
- [audit-2026-12-08.md](file://docs/audit-2026-12-08.md)

## Conclusion

QEX Switch’s operations surface is intentionally compact: `--spy-keys` shows what reaches applications, `--spy-ms` bounds the observation window, `--selftest` verifies that injection and listening cooperate, and `switch.log` provides a chronological record of everything worth knowing afterward. Timing constants like `STALE_GAP_MS` exist specifically to prevent stale states from leaking past protected dialogs, and the `--gap-ms` / `--hold-ms` / `--linger-ms` / `--settle-ms` family shapes the timing envelopes around modifier handling and clipboard capture.

Known limitations fall into four categories worth remembering during future work:

1. **Compiled size**: the extensive `windows` crate feature set inflates artifacts.
2. **Tuple-driven tables**: positional `Row` tuples keep literal definitions terse but make edits brittle.
3. **Central conductor complexity**: `main.rs` orchestrates argument parsing, lifecycle, signals, and mode dispatch, making it the single riskiest file to extend.
4. **Concurrency invariants**: `ignore_injected` and `consume_hotkey` interact non-trivially; changing either changes whether releases are mirrored and whether the loop can recurse.
5. **Pinned pre-release dependency**: the `windows` crate is pinned to `0.62`, which carries upgrade and compatibility risk.

Recommended next steps are incremental and safe: add a virtual-input `InputBackend` implementation to replace the OS-dependent injection path for deterministic testing; migrate `Row` entries from positional tuples to named structures to eliminate silent index misalignments; extract mode dispatch and argument routing out of `main.rs` into narrow handlers; and stabilize the `windows` crate pin only after a coordinated audit of clipboard and COM features.

[No sources needed since this section summarizes without analyzing specific files]

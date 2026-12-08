# Action Launcher & Environment Bridge

<cite>
**Referenced Files in This Document**
- [action.rs](file://crates/core/src/action.rs)
- [lib.rs](file://crates/core/src/lib.rs)
- [config.rs](file://crates/core/src/config.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [main.rs](file://crates/stub/src/main.rs)
- [app main.rs](file://crates/app/src/main.rs)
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
9. [Conclusion](#conclusion)
10. [Appendices](#appendices)

## Introduction

This document describes the action execution layer defined in `crates/core/src/action.rs`. The module is intentionally minimal and platform-agnostic: it does not inspect windows, read hotkeys, or manage clipboard content. Its single responsibility is to turn a *pure-Rust match result* — the `Fire` value produced by the engine — into an actual child process launch.

The central idea is that switch should not contain Windows-specific logic unless it is required to spawn another program reliably. The `Fire` struct carries only metadata about which rule fired (`hotkey` or `double_hotkey`), which keys were pressed at once, and when this happened. It must be translated into something a user-defined executable can understand without forcing every custom launcher to re-implement the same timestamp, rule name, and key list parsing. That translation is performed by the environment bridge described below.

For end users, the practical consequence is simple: after a hotkey fires, an external program runs with four well-known environment variables available under the `QEX_` prefix. Those variables make it possible to log what happened, show a message box, toggle an application mode, write to a log file, or call any other tool — all without editing the core library.

[No sources needed since this section provides context rather than analyzing specific code lines]

## Project Structure

The action layer is one module among several pure-Rust crates. The relevant relationship is shown in the diagram below.

```mermaid
graph TB
    App["switch-app<br/>crates/app"] --> Core["switch-core<br/>crates/core"]
    Core --> Engine["engine<br/>Fire, RuleKind"]
    Core --> Config["config<br/>Action"]
    Core --> Action["action<br/>ResolvedAction, describe, run"]
    Core --> Stub["stub.exe<br/>crates/stub"]
    Stub -.reads.-> Core
    Action -.spawns.-> Stub
```

**Diagram sources**
- [lib.rs:9-17](file://crates/core/src/lib.rs#L9-L17)
- [engine.rs:19-49](file://crates/core/src/engine.rs#L19-L49)
- [config.rs:12-31](file://crates/core/src/config.rs#L12-L31)
- [action.rs:1-16](file://crates/core/src/action.rs#L1-L16)
- [main.rs:1-10](file://crates/stub/src/main.rs#L1-L10)

At the workspace level, `serde_json` is enabled with `preserve_order`, which influences how `Action.env` is serialized and therefore preserves insertion order through round-trips. This matters because the caller merges user-defined environment variables before attaching `QEX_*` values; order determines which value wins when names collide.

**Section sources**
- [Cargo.toml:1-20](file://Cargo.toml#L1-L20)
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)

## Core Components

The module exports three public building blocks plus an error type:

| Name | Kind | Purpose |
| --- | --- | --- |
| `ActionError` | Enum | Reports an empty configured program or a failure returned by the operating system during spawn. |
| `ResolvedAction` | Struct | Final target description used by every spawn call. |
| `resolve` | Function | Translates a configuration `Action` into an absolute path with a working directory. |
| `describe` | Function | Builds the `QEX_*` environment rows attached to the child process. |
| `run` | Function | Starts the process and returns its pid as a string. |

`ResolvedAction` holds exactly three fields:

| Field | Type | Meaning |
| --- | --- | --- |
| `program` | `PathBuf` | Absolute path chosen by resolution. |
| `args` | `Vec<String>` | Copy of the `Action.args` array from the configuration. |
| `cwd` | `PathBuf` | Working directory currently inherited from the configuration directory. |

`ActionError` has two variants:

| Variant | When Produced | Message Content |
| --- | --- | --- |
| `EmptyProgram` | `action.program.trim()` is empty. | Identifies the problematic config entry. |
| `Spawn { path, source }` | The OS rejected `Command::spawn`. | Carries the exact path attempted and the originating `std::io::Error`. |

Both variants are surfaced through `thiserror`, so callers see a single human-readable failure instead of matching multiple `io::ErrorKind` values.

**Section sources**
- [action.rs:11-104](file://crates/core/src/action.rs#L11-L104)

## Architecture Overview

The execution sequence begins in the application crate, which owns the event loop, reads the configuration, creates the hotkey rules, and consumes `Engine::on_key` outcomes. When the engine reports a match, the app converts the rule kind into an `Action`, resolves it, describes the fire, and finally calls `run`. The resulting `pid` string is logged but is not awaited; the action runs asynchronously with respect to the input pipeline.

```mermaid
sequenceDiagram
    participant Input as "Input Backend"
    participant Engine as "Engine::on_key"
    participant App as "switch-app Loop"
    participant Action as "action::resolve + describe"
    participant OS as "Process Creation API"
    participant Stub as "stub.exe"

    Input->>Engine: KeyEvent { key, at_ms, ... }
    Engine-->>App: Outcome { fires: [Fire], consume }
    Note over App: prepare_actions runs once at startup: hotkey from action, double from double_action with a fallback
    App->>App: actions.for_kind(fire.kind) yields Prepared { action, resolved }
    App->>Action: resolve(action, config_dir, exe_dir)
    Action-->>App: ResolvedAction
    App->>Action: describe(fire)
    Action-->>App: QEX_* rows
    App->>Action: run(action, fire, resolved)
    Action->>OS: Command::spawn with cwd, env, Stdio::null handles
    OS-->>Action: Ok(child)
    Action-->>App: "pid=N"
    OS->>Stub: Inherited env modified by envs(QEX_*)
    Stub->>Stub: Read QEX_RULE, QEX_SPEC, QEX_KEYS, QEX_AT_MS
```

**Diagram sources**
- [main.rs:32-43](file://crates/app/src/main.rs#L32-L43)
- [engine.rs:44-49](file://crates/core/src/engine.rs#L44-L49)
- [action.rs:33-104](file://crates/core/src/action.rs#L33-L104)
- [main.rs:24-59](file://crates/stub/src/main.rs#L24-L59)

The key architectural decision is that `Fire` remains free of serialization or encoding concerns beyond its stored fields, while `describe` performs the one-directional conversion to `(String, String)` tuples. This keeps the engine testable without constructing a full process graph.

**Section sources**
- [engine.rs:1-49](file://crates/core/src/engine.rs#L1-L49)
- [action.rs:71-84](file://crates/core/src/action.rs#L71-L84)

## Detailed Component Analysis

### Target Resolution: `ResolvedAction` and `resolve`

The most important safety property of the launcher is deterministic program selection. Users may write `program = "stub.exe"` without copying binaries into the current folder, yet the same `config.json` should still find the intended executable when invoked from `switch.bat`, Explorer’s double-click, Task Scheduler, or a different console session.

The resolution algorithm is:

1. Reject a trimmed-empty `program` field immediately; this produces `ActionError::EmptyProgram` rather than deferring failure to the OS.
2. Create `given` from the raw string.
3. If `given.is_absolute()`, use it directly. No search is performed for absolute paths, so explicit paths stay predictable even if a differently named binary exists elsewhere.
4. Otherwise, iterate `[config_dir, exe_dir]`:
   - Join the given name to the candidate directory.
   - Prefer an exact file match.
   - If no exact file matches, append `.exe` and try again.
   - Stop at the first existing file.
5. If neither directory contains the program, return the original relative name unchanged and defer to the operating system PATH search.

The trailing `.exe` fallback is essential on Windows, where `cmd.exe /c stub.exe` accepts both forms while `CreateProcessW` is more sensitive to missing extensions and slashes. It also lets users write short symbolic-looking names such as `"notepad"` without remembering the exact extension in every configuration entry.

#### Why the Two-Tier Search Matters

The configuration directory is normally located next to `config.json`. For portable installations, the convention is:

```text
qex-switch\
├── switch.exe
├── stub.exe
├── tools\
│   └── my-helper.exe
└── config.json
```

Placing the binary beside the configuration means the entire deployment directory can be copied, archived, or moved together. If the loader searched only the executable directory, a user would have to maintain a copy of `stub.exe` inside `C:\Program Files\` or rely on an installed copy shared across machines — destroying portability. Searching the executable directory *second* then falling back to PATH supports the traditional “binary installs itself into Program Files and expects helpers in PATH” layout while keeping the portable arrangement equally valid.

A useful mental model is precedence ranking:

```mermaid
flowchart TD
    Start(["Resolve Action"]) --> CheckEmpty{"program trimmed?"}
    CheckEmpty -->|No| EmptyError["Return ActionError::EmptyProgram"]
    CheckEmpty -->|Yes| IsAbsolute{"given.is_absolute()?"}
    IsAbsolute -->|Yes| UseAbsolute["Use given as program"]
    IsAbsolute -->|No| SearchConfig["Try config_dir"]
    SearchConfig --> FoundConfig{"File found?"}
    FoundConfig -->|Yes| UseConfig["Use resolved config path"]
    FoundConfig -->|No| SearchExe["Try exe_dir"]
    SearchExe --> FoundExe{"File found?"}
    FoundExe -->|Yes| UseExe["Use resolved exe path"]
    FoundExe -->|No| DeferPath["Defer to system PATH"]
    UseAbsolute --> SetCwd["cwd = config_dir"]
    UseConfig --> SetCwd
    UseExe --> SetCwd
    DeferPath --> SetCwd
    SetCwd --> Args["Copy Action.args"]
    Args --> Done(["Return ResolvedAction"])
    EmptyError --> Done
```

**Diagram sources**
- [action.rs:33-67](file://crates/core/src/action.rs#L33-L67)

#### Working-Directory Inheritance

Note that `resolve` always sets `cwd` to `config_dir`, never to the parent process’s working directory. This is deliberate: relative log files, templates, and helper scripts referenced by `args` are resolved against a stable location owned by the deployment, not whatever directory last received `cd`. A launcher that relies on `.` implicitly assumes its caller did not `cd` elsewhere; the design here avoids that assumption at the cost of overriding inherited state.

**Section sources**
- [action.rs:22-67](file://crates/core/src/action.rs#L22-L67)
- [config.rs:172-189](file://crates/core/src/config.rs#L172-L189)

### Environment Metadata Bridge: `describe`

The function builds the complete `QEX_*` row set from a `&Fire` reference. Each tuple consists of a fixed uppercase name and a string constructed from the corresponding field.

| Key | Source Value | Stability Notes |
| --- | --- | --- |
| `QEX_RULE` | `fire.kind.as_str()` | One of the two small `RuleKind` labels: `hotkey` or `double_hotkey`. Stable under refactoring unless the string is renamed. |
| `QEX_SPEC` | `fire.spec.clone()` | The display form used by the engine, typically something like `Ctrl+Shift+a`. Preserves capitalization conventions chosen by the spec formatter. |
| `QEX_KEYS` | Physical key names joined by `+` | Reflects the full pressed-key snapshot at the moment of the match, including modifiers. |
| `QEX_AT_MS` | `fire.at_ms.to_string()` | Millisecond timestamp recorded by the input backend when the event was observed. |

Because each rule already stores its own displayable `spec`, `describe` does not need access to `Rule` or `Spec` types. This makes `Fire` a fully serializable fire event that can be persisted, replayed, and inspected without resurrecting engine internals.

#### Merging Strategy with User-Defined Environment Variables

The configuration’s `Action.env` field is a `BTreeMap<String, String>`. In Rust, BTreeMap iterates keys in ascending order. During spawn, the application applies user entries first via `.envs(&action.env)`, then the generated `QEX_*` rows via `.envs(describe(fire))`. Because later values replace earlier ones for duplicate keys, a user cannot accidentally override the four metadata fields through `env`. The reverse ordering would be unsafe; the chosen order is therefore a protection feature, not merely cosmetic.

It is worth noting that `BTreeMap` also guarantees deterministic iteration regardless of disk order, so the merge behaves consistently between repeated loads and fresh deserialization. The workspace-level `serde_json` `preserve_order` feature complements this by preserving field insertion order through JSON round trips, making diagnostic diffs stable.

**Section sources**
- [action.rs:71-84](file://crates/core/src/action.rs#L71-L84)
- [engine.rs:19-49](file://crates/core/src/engine.rs#L19-L49)
- [config.rs:12-31](file://crates/core/src/config.rs#L12-L31)
- [Cargo.toml:13-15](file://Cargo.toml#L13-L15)

### Launch Implementation: `run` and Caller Consumption

`run` constructs a `std::process::Command` bound to `resolved.program`, attaches positional arguments, inherits the resolved working directory, layers the user environment, overlays the `QEX_*` rows, closes standard I/O handles, and spawns synchronously. On Windows, it adds the `CREATE_NO_WINDOW` creation flag so that GUI-mode instances do not open a spurious console window when launched from Explorer or another desktop host.

The returned value is a formatted string containing the new process id rather than an `ExitStatus`. This mirrors the subsystem’s design: actions are background tasks triggered by transient inputs, and the input thread should not block waiting for potentially interactive applications such as message boxes.

Typical caller consumption follows this shape:

1. Ask `Actions::for_kind(fire.kind)` for the action: a single rule yields `hotkey`, a double rule `double`, Caps `None`.
2. Pass it to `action::resolve(config_dir, exe_dir)` alongside the loaded configuration directory and executable directory.
3. Capture the engine’s `Fire`.
4. Construct the environment with `action::describe(&fire)`.
5. Forward everything to `action::run(&action, &fire, &resolved)`.
6. Log the returned pid.
7. Ignore exit status unless the surrounding policy requires post-launch cleanup.

An alternative consumer that wants synchronous behavior can hold the `Child` handle returned by `Command::spawn` directly, but that requires restructuring `run`; the current boundary deliberately hides handle ownership.

```mermaid
classDiagram
    class Action {
        +String program
        +Vec~String~ args
        +BTreeMap~String,String~ env
    }

    class Fire {
        +RuleKind kind
        +String spec
        +Vec~PhysicalKey~ keys
        +u64 at_ms
    }

    class ResolvedAction {
        +PathBuf program
        +Vec~String~ args
        +PathBuf cwd
    }

    class ActionError {
        <<enumeration>>
    }

    class Launcher {
        +resolve(Action, Path, Path) Result
        +describe(Fire) Vec
        +run(Action, Fire, ResolvedAction) Result
    }

    Launcher --> Action : "reads"
    Launcher --> Fire : "describes"
    Launcher --> ResolvedAction : "consumes"
    Launcher --> ActionError : "may return"
```

**Diagram sources**
- [config.rs:12-31](file://crates/core/src/config.rs#L12-L31)
- [engine.rs:19-49](file://crates/core/src/engine.rs#L19-L49)
- [action.rs:11-21](file://crates/core/src/action.rs#L11-L21)

**Section sources**
- [action.rs:86-104](file://crates/core/src/action.rs#L86-L104)

### Demonstration Scenario: `stub.exe` with `MessageBoxW`

The bundled stub is a runnable verification program. Its behavior is:

1. Parse optional `--log <path>`, `--popup`, and `--note <text>` arguments.
2. Read `QEX_RULE`, `QEX_SPEC`, and `QEX_KEYS` from the environment, substituting `?` when absent.
3. Write a timestamped line containing the process id, rule, specification, key list, and note to the selected log path.
4. Optionally call `MessageBoxW` with a topmost caption identifying the action as belonging to the switch workflow.

To reproduce the intended demonstration:

1. Configure `action.program` to refer to `stub.exe`.
2. Add `--popup` and a descriptive `--note` string to `action.args`.
3. Build the workspace so `stub.exe` appears beside `switch.exe`.
4. Press the configured hotkey.
5. Verify three artifacts:
   - A native Windows message box displays the collected environment text.
   - The configured log file receives a line with concrete values for `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and `QEX_AT_MS`.
   - A separate instance running without the hotkey does not receive those variables.

For an automated variant that skips UI interaction, pass only `--log <path>` and compare the resulting line contents against expected constants. The presence of `QEX_KEYS` proves that the physical key snapshot survived the process boundary; its absence indicates either an incomplete `describe` integration or an alternate launcher path that bypasses the environment bridge.

```mermaid
flowchart LR
    User["User presses hotkey"] --> Match["Engine emits Fire"]
    Match --> Resolve["resolve(config_path, exe_path)"]
    Resolve --> Describe["describe(Fire)"]
    Describe --> Spawn["run(envs + QEX_*, cwd, Stdio::null)"]
    Spawn --> Process["stub.exe created"]
    Process --> ReadEnv["Read QEX_* values"]
    ReadEnv --> Log["Write stub.log"]
    ReadEnv --> Popup{"--popup present?"}
    Popup -->|Yes| MessageBoxW["MessageBoxW(text)"]
    Popup -->|No| Exit["Process exits"]
    MessageBoxW --> Exit
```

**Diagram sources**
- [action.rs:86-104](file://crates/core/src/action.rs#L86-L104)
- [main.rs:14-59](file://crates/stub/src/main.rs#L14-L59)
- [main.rs:66-87](file://crates/stub/src/main.rs#L66-L87)

**Section sources**
- [main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)
- [action.rs:71-104](file://crates/core/src/action.rs#L71-L104)

## Dependency Analysis

The action module depends only on the engine, configuration, and standard library facilities. There are no direct imports from the Windows crate inside this file; platform-specific behavior is confined to a conditional block inside `run`.

```mermaid
graph TD
    ActionModule["action.rs"] --> ConfigMod["config.rs<br/>Action"]
    ActionModule --> EngineMod["engine.rs<br/>Fire"]
    ActionModule --> StdLib["std::path, std::process, std::os::windows"]
    ConfigMod --> EngineMod
    ConfigMod --> SerdeJson["serde_json with preserve_order"]
    AppCaller["crates/app/src/main.rs"] --> ActionModule
    AppCaller --> ConfigMod
    AppCaller --> EngineMod
```

**Diagram sources**
- [action.rs:1-16](file://crates/core/src/action.rs#L1-L16)
- [lib.rs:19-20](file://crates/core/src/lib.rs#L19-L20)
- [Cargo.toml:13-15](file://Cargo.toml#L13-L15)

The dependency direction is strictly downward. Neither `engine.rs` nor `config.rs` knows that a child process will eventually be spawned, so removing or replacing the launcher cannot corrupt the matcher. Conversely, `engine.rs` exposes enough fire metadata that future actions — logging-only wrappers, batch processors, or service proxies — can implement themselves without importing the current `action.rs`.

**Section sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [action.rs:1-16](file://crates/core/src/action.rs#L1-L16)

## Performance Considerations

The module performs no allocation beyond what is unavoidable:

| Operation | Cost Characteristic | Practical Impact |
| --- | --- | --- |
| `resolve` program lookup | At most two filesystem queries per candidate directory, plus optional `.exe` probing. | Usually zero network hits because the lookup targets local directories. |
| `describe` environment generation | Allocation of the joined `QEX_KEYS` string and a vector of four tuples. | Negligible compared to process creation and UI rendering. |
| `run` argument copying | One shallow clone of `action.args`. | Small vector; repeated often only per matched rule, not per keystroke. |
| Spawn with null handles | Standard kernel object construction plus redirected pipes. | Dominant cost of the layer. |

Because each keystroke potentially creates a process, repeated rapid-fire matches could generate many processes if misconfigured. Users should prefer a lightweight logger or IPC endpoint over spawning a graphical helper for every occurrence. The `create-no-window` flag prevents console overhead, but GUI startup costs remain the dominant factor.

Environment merging itself is cheap: `.envs` replaces previously inserted keys and performs linear insertion work proportional to the number of supplied rows. Since both sides are bounded by configuration size and the four fixed metadata entries, the operation is effectively constant-time with respect to hotkey frequency.

[No sources needed since this section generalizes measured characteristics already visible in the referenced functions]

## Troubleshooting Guide

| Symptom | Likely Cause | Resolution |
| --- | --- | --- |
| Error reporting an empty program | `action.program` contains only whitespace or is omitted. | Supply a non-empty string; absolute paths remain usable. |
| Program not found despite a correct filename | The program resides in a directory neither scanned by `resolve` nor present in PATH. | Place the binary beside the executable, beside the configuration, or add its directory to PATH. Avoid relying on implicit PATH when the installation must be portable. |
| Wrong executable launches unexpectedly | A matching file exists in the configuration directory and shadows a similarly named binary elsewhere. | Use absolute paths for unambiguous cases, or move the unintended candidate. Remember `.exe` fallback is applied after exact matching. |
| Relative logs or scripts resolve incorrectly | The caller’s working directory differs from the configuration directory. | Rely on `resolve`’s enforced `cwd = config_dir`. If legacy code needs true inheritance, introduce a dedicated resolver rather than mutating `ResolvedAction`. |
| `QEX_*` variables missing in the child | The action was started by a path that does not call `describe` or passes environment through `SetEnvironmentVariable` without overlaying `QEX_*`. | Always attach `action::describe(&fire)` using the same `.envs(...).envs(describe(fire))` ordering as `run`. |
| User `env` value silently lost | Duplicate key name in the user map and the `QEX_*` set. | The `QEX_*` values win because they are overlaid last. Rename the user key to avoid collision. |
| Permissions error launching elevated target | The low-privilege switch process lacks privileges for UAC elevation or cannot execute the target path. | Ensure the target program is readable and executable by the switching user, place it near the executable, or configure elevation explicitly outside the action layer. |
| Console window appears for GUI launchers | The target or a shell wrapper opens a console. | Keep `CREATE_NO_WINDOW` in effect for native Windows children, and avoid invoking `cmd.exe /c` wrappers unless necessary. |
| Action never executes despite successful resolve | The engine disabled itself, the hotkey spec did not complete, or the action’s rule kind does not match the current `Fire.kind`. | Print the resolved program and check what `Actions::for_kind` selects against the actual `Fire.kind`. |

The distinction between *resolution* failures and *spawn* failures is deliberate. An invalid `program` field fails fast and cleanly, which simplifies configuration validation. Only genuine I/O failures surface through `Spawn`, carrying the exact path attempted — a crucial hint when PATH and two-tier lookups are involved.

**Section sources**
- [action.rs:14-21](file://crates/core/src/action.rs#L14-L21)
- [action.rs:33-67](file://crates/core/src/action.rs#L33-L67)
- [action.rs:86-104](file://crates/core/src/action.rs#L86-L104)

## Conclusion

The action execution layer is a thin but carefully constrained boundary between pure matching and the operating system. `ResolvedAction` captures everything a process creator needs in a flat structure. `resolve` prefers explicit and deployment-relative paths over ambiguous PATH searches, which keeps portable deployments reliable. `describe` isolates environment formatting behind `Fire`, producing a fixed four-row contract with stable names. `run` applies that contract deterministically, closing standard streams and suppressing console windows on Windows.

Together these pieces allow a user to write `stub.exe` with popup verification, a production logger, or an IPC proxy while keeping the hotkey engine free of process-management details. Future actions can reuse the same resolver and environment generator, and consumers retain the freedom to ignore, await, or discard results according to their latency requirements.

[No sources needed since this section summarizes findings without analyzing additional code]

## Appendices

### Complete Module Surface

| Export | Visibility | Signature Shape |
| --- | --- | --- |
| `ActionError` | Public | `{ EmptyProgram, Spawn { path, source } }` |
| `ResolvedAction` | Public | `{ program: PathBuf, args: Vec<String>, cwd: PathBuf }` |
| `resolve` | Public | `(Action, &Path, &Path) -> Result<ResolvedAction, ActionError>` |
| `find` | Private | `(&Path, &Path) -> PathBuf` |
| `describe` | Public | `(&Fire) -> Vec<(String, String)>` |
| `run` | Public | `(&Action, &Fire, &ResolvedAction) -> Result<String, ActionError>` |

### Environment Contract Summary

| Variable | Defined By | Controlled by User? | Overrideable? |
| --- | --- | --- | --- |
| `QEX_RULE` | `describe` | No | No — applied last. |
| `QEX_SPEC` | `describe` | No | No — applied last. |
| `QEX_KEYS` | `describe` | No | No — applied last. |
| `QEX_AT_MS` | `describe` | No | No — applied last. |
| Any other name | `Action.env` | Yes | Only by inserting a duplicate name before `QEX_*` overlay. |

The table reflects the actual `.envs(&action.env).envs(describe(fire))` ordering implemented in the launcher.

**Section sources**
- [action.rs:71-104](file://crates/core/src/action.rs#L71-L104)

# Application Layer, Recorder & Stub Program

<cite>
**Referenced Files in This Document**
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
- [crates/app/src/record.rs](file://crates/app/src/record.rs)
- [crates/stub/src/main.rs](file://crates/stub/src/main.rs)
- [switch.bat](file://switch.bat)
- [crates/core/src/action.rs](file://crates/core/src/action.rs)
</cite>

## Table of Contents
1. Introduction
2. Project Structure
3. Core Components
4. Architecture Overview
5. Detailed Component Analysis
6. Dependency Analysis
7. Performance Considerations
8. Troubleshooting Guide
9. Conclusion

## Introduction
This document covers the user-facing layer of the workspace: the application entry point and its command set, the interactive key-recording loop, the built-in stub action used to confirm that hotkey actions work end-to-end, the program-resolution logic behind `Action::resolve`, and the `switch.bat` launcher that users start from a desktop shortcut or console session. It explains how arguments are parsed, how already-running instances are signaled, how recorded combinations are serialized back into configuration, what environment variables are attached to child processes, and which symptoms indicate common problems such as malformed JSON configuration or missing environment variables in spawned programs.

## Project Structure
The relevant source files for this documentation live under three crates plus a launcher batch script:

```mermaid
graph TB
  subgraph "User Entry"
    BAT["switch.bat"]
  end

  subgraph "App Crate"
    MAIN["crates/app/src/main.rs<br/>Options, parse_args,<br/>signal flow, tray"]
    RECORD["crates/app/src/record.rs<br/>--set-hotkey recorder"]
  end

  subgraph "Core Crate"
    ACTION["crates/core/src/action.rs<br/>Action::resolve,<br/>describe, run"]
  end

  subgraph "Stub Crate"
    STUB["crates/stub/src/main.rs<br/>QEX_* reader"]
  end

  BAT --> MAIN
  MAIN --> RECORD
  MAIN --> ACTION
  ACTION --> STUB
```

**Diagram sources**
- [crates/app/src/main.rs:1-80](file://crates/app/src/main.rs#L1-L80)
- [crates/app/src/record.rs:1-30](file://crates/app/src/record.rs#L1-L30)
- [crates/core/src/action.rs:1-99](file://crates/core/src/action.rs#L1-L99)
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)
- [switch.bat:1-118](file://switch.bat#L1-L118)

**Section sources**
- [crates/app/src/main.rs:1-80](file://crates/app/src/main.rs#L1-L80)
- [switch.bat:1-25](file://switch.bat#L1-L25)

## Core Components
The user-facing surface consists of four cooperating pieces:

| Component | Role | Key behaviors described here |
|---|---|---|
| `crates/app/src/main.rs` | CLI entry point and long-running listener | Parses `Options`; handles `--spy-keys`, `--set-hotkey`, `--set-double-hotkey`, `--selftest`, `--signal reload|takeover`, `--print-config`, `--print-log`, and `--init`. Posts IPC signals to an existing window. Integrates with a tray subsystem on Windows. |
| `crates/app/src/record.rs` | Interactive recorder | Listens through the input backend, accumulates `KeyEvent`s, stops on escape, timeout, or disconnect, and returns a human-readable combination string that falls back into `config.json`. |
| `crates/stub/src/main.rs` | Built-in proof-of-hook program | Reads `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and `QEX_AT_MS` environment variables, writes a log line, and optionally shows a native message box so a spawned action clearly proves that hotkey context was delivered. |
| `crates/core/src/action.rs` | Action resolution | Resolves the action program relative to the config directory and executable directory before delegating to `PATH`, inherits the config directory as working directory, merges extra `env` values, and attaches match metadata via `describe`. |

**Section sources**
- [crates/app/src/main.rs:1-200](file://crates/app/src/main.rs#L1-L200)
- [crates/app/src/record.rs:1-60](file://crates/app/src/record.rs#L1-L60)
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)
- [crates/core/src/action.rs:1-99](file://crates/core/src/action.rs#L1-L99)

## Architecture Overview
At runtime, `switch.bat` locates `switch.exe`, discovers configuration and log paths through the binary’s own options, and launches either the listener, the recorder, or diagnostic commands. The listener owns hotkeys and, when a rule matches, resolves the configured action, then runs it. `Action::resolve` selects the target program path, builds the execution context, and the action runner spawns the program. The stub is the default executable most often tested; it surfaces exactly what switch forwarded so a user can verify that `Action.resolve` selected the file they expected and that `QEX_*` variables arrived.

```mermaid
sequenceDiagram
  participant User as "User"
  participant Bat as "switch.bat"
  participant App as "main.rs Options"
  participant Signal as "IPC to Running Instance"
  participant Tray as "Tray Integration"
  participant Rec as "Recorder Loop"
  participant Act as "action.rs"
  participant Stub as "stub.exe"

  User->>Bat: launch shortcut
  Bat->>App: --print-config / --print-log
  Bat->>App: --set-hotkey or listen
  App->>Rec: record combination
  Rec-->>App: Done("ComboString")
  Note over Rec,App: Serialized back into config.json by caller
  Bat->>App: --selftest
  App->>Act: resolve(config_dir, exe_dir)
  Act-->>App: ResolvedAction
  App->>Stub: spawn QEX_* env
  Stub-->>User: MessageBoxW or log line
  User->>App: --signal reload/takeover
  App->>Signal: find window, post message
  App->>Tray: expose toggle / takeover / quit
```

**Diagram sources**
- [crates/app/src/main.rs:1-200](file://crates/app/src/main.rs#L1-L200)
- [crates/app/src/record.rs:60-180](file://crates/app/src/record.rs#L60-L180)
- [crates/core/src/action.rs:24-99](file://crates/core/src/action.rs#L24-L99)
- [crates/stub/src/main.rs:14-90](file://crates/stub/src/main.rs#L14-L90)
- [switch.bat:18-50](file://switch.bat#L18-L50)

## Detailed Component Analysis

### `Options` struct and `parse_args` Command Set
`main.rs` declares an `Options` structure whose fields drive every non-listening path:

| Option field | Primary command | Meaning handled by the parser and main flow |
|---|---|---|
| `config` | `-c <path>` | Overrides the search locations for the JSON configuration. |
| `send` | `--selftest <combo>` | Sends a self-test combination instead of using the configured one. |
| `selftest` | `--selftest` | Runs the internal self-check mode. |
| `record` | `--set-hotkey`, `--set-double-hotkey` | Selects which config field should be overwritten interactively. |
| `spy` | `--spy-keys` | Open keyboard observation without hiding presses from applications. |
| `spy_ms` | `--spy-keys --timeout-ms N` | Limits spy-mode observation time; zero means indefinite. |
| `consume` | `--consume` | Forces `consume` on for every rule; only the double rule actually hides presses. |
| `signal` | `--signal reload` or `--signal takeover` | Post an IPC message to an already-running instance and exit immediately. |
| `count` | `--count N` | Number of self-test repetitions. |
| `gap_ms` | `--gap-ms N` | Timing parameter reused by the listener and diagnostics. |
| `hold_ms` | `--hold-ms N` | Timing parameter reused by the listener and diagnostics. |
| `linger_ms` | `--linger-ms N` | Timing parameter reused by the listener and diagnostics. |
| `settle_ms` | `--settle-ms N` | Settling delay between paste and snapshot in self-test scenarios. |
| `help` | `--help` | Prints usage text and exits. |
| `print_config` | `--print-config` | Prints the resolved configuration path and exits. |
| `print_log` | `--print-log` | Prints the journal path without creating it. |
| `init` | `--init` | Ensures a default configuration exists and prints its location. |

Main routes early-exit flags first: help, print-config, print-log, signal dispatch, and init all return before opening the journal or starting the listener. When no listening mode is requested, the loaded configuration and journal are passed into the application’s run function. A Windows-only restart flag allows a freshly started copy to replace an old process after configuration changes.

**Section sources**
- [crates/app/src/main.rs:34-115](file://crates/app/src/main.rs#L34-L115)
- [crates/app/src/main.rs:115-200](file://crates/app/src/main.rs#L115-L200)

#### Command Flow
```mermaid
flowchart TD
  Start(["Process start"]) --> Prepare["Prepare standard I/O streams"]
  Prepare --> Parse{"parse_args succeeds?"}
  Parse -->|No| PrintHelp["Print error + usage"]
  PrintHelp --> Fail(["Exit failure"])
  Parse -->|Yes| Help{"--help"}
  Help -->|Yes| Usage(["Print usage and exit success"])
  Help -->|No| ConfigPath{"--print-config"}
  ConfigPath -->|Yes| PrintCfg(["Print config path"])
  ConfigPath -->|No| LogPath{"--print-log"}
  LogPath -->|Yes| PrintLog(["Print log path"])
  LogPath -->|No| SignalFlag{"--signal"}
  SignalFlag -->|Yes| Send(["Send IPC to running instance"])
  SignalFlag -->|No| InitFlag{"--init"}
  InitFlag -->|Yes| Init(["Create defaults and print path"])
  InitFlag -->|No| Load["Load config, open journal"]
  Load --> Run(["Enter main application loop"])
```

**Diagram sources**
- [crates/app/src/main.rs:115-200](file://crates/app/src/main.rs#L115-L200)

### Signal Handling and Tray Integration
The `--signal` path is intentionally separate from recording and listening. Its job is to locate an existing window belonging to the running application and notify it to reload rules or hand control to another instance. After the signal attempt prints either confirmation or an error, the option processing branch returns immediately without starting a new listener.

On Windows, a tray module is compiled alongside main. The documented purpose of the tray is to expose interactive operations without touching the console: toggling the recording behavior, requesting a takeover of an existing listener, and quitting gracefully. Because tray handling and hotkey capture are platform-specific, the crate gates those symbols behind Windows configuration.

A Windows-only global restart flag records that the application received a Reload request. Instead of patching individual listeners in place, the current process exits and is relaunched by the helper mechanism, ensuring fresh reading of all five configurable areas.

**Section sources**
- [crates/app/src/main.rs:20-33](file://crates/app/src/main.rs#L20-L33)
- [crates/app/src/main.rs:25-50](file://crates/app/src/main.rs#L25-L50)
- [crates/app/src/main.rs:150-200](file://crates/app/src/main.rs#L150-L200)

### `--set-hotkey` and `--set-double-hotkey` Recorder Loop
The recorder is a standalone module that turns physical keystrokes into a stable combination string suitable for writing into configuration.

Key properties:

| Concern | Implementation detail |
|---|---|
| Listening thread | Keyboard hook events are routed through `InputBackend.listen`, which blocks until an event arrives; therefore the hook runs in a scoped thread. |
| Inter-thread communication | Events are pushed onto a channel produced by the hook and consumed by the recorder loop. |
| Timeout control | Because the hooked thread only wakes on events, the recorder times out and explicitly calls a stop closure to remove the subscription. |
| Combination termination | A press-and-hold model is used. Release of the last physical key ends the combination unless a later release is still pending. |
| Escape | Pressing Esc before anything is recorded cancels immediately. If Esc becomes part of the sequence, it behaves as an ordinary key. |
| Backspace | Removes the last recorded key rather than adding itself to the combination. Emptying the combination also triggers cancellation. |
| Auto-repeat | Repeated key-down messages for a held key are ignored so holding Shift does not append duplicate entries. |
| Result types | Returned values include successful completion, cancellation, timeout, and a failure string if the hook backend cannot subscribe. |
| Output format | On success, the final combination string is printed and returned unchanged from the representation shown to the user, so serialization is lossless. |

The loop waits per-event with a timeout derived from elapsed milliseconds. Each tick also checks whether accumulated timing implies the combination is finished. When events disappear because the listener failed or was stopped, the current accumulated state is returned rather than a misleading timeout.

**Section sources**
- [crates/app/src/record.rs:1-25](file://crates/app/src/record.rs#L1-L25)
- [crates/app/src/record.rs:26-85](file://crates/app/src/record.rs#L26-L85)
- [crates/app/src/record.rs:85-150](file://crates/app/src/record.rs#L85-L150)
- [crates/app/src/record.rs:150-220](file://crates/app/src/record.rs#L150-L220)

#### Recorder Event Flow
```mermaid
flowchart TD
  Start(["record() called"]) --> Channel["Create mpsc channel"]
  Channel --> Hook["Spawn backend listener"]
  Hook --> Loop{"Wait for KeyEvent"}
  Loop -->|"Event"| Held{"Already held?"}
  Held -->|Yes| Keep["Ignore repeat"]
  Held -->|No| CheckEscape{"Empty combo and Esc?"}
  CheckEscape -->|Yes| Cancel(["Return Cancelled"])
  CheckEscape -->|No| CheckBackspace{"Backspace?"}
  CheckBackspace -->|Yes| Pop["Remove last key"]
  Pop --> Empty{"Combo empty now?"}
  Empty -->|Yes| Cancel
  Empty -->|No| Keep
  CheckBackspace -->|No| Push["Add key to combo"]
  Push --> Released{"All keys released?"}
  Released -->|No| Loop
  Released -->|Yes| Done(["Return Done(combination)"])
  Loop -->|"Timeout"| FinishCheck{"Finished by timing?"}
  FinishCheck -->|Yes| Done
  FinishCheck -->|No| Loop
  HookStop(["stop() closes hook"]) --> Join["Join listener thread"]
  Join --> Finalize(["Return outcome, preferring hook failure if present"])
```

**Diagram sources**
- [crates/app/src/record.rs:45-150](file://crates/app/src/record.rs#L45-L150)
- [crates/app/src/record.rs:150-220](file://crates/app/src/record.rs#L150-L220)

### `switch.bat`: Discovery, Menu, Editing, and Reuse Prevention
`switch.bat` is designed for both interactive desktop use and scripted invocation through a shortcut. Its essential behaviors are:

1. **Executable discovery order**
   - First, `%ROOT%\app\switch.exe`.
   - Second, `%ROOT%\target\release\switch.exe`.
   - Third, `%ROOT%\target\debug\switch.exe`.
   - Failure aborts with a build instruction.

2. **Configuration and log discovery**
   - The batch asks the compiled binary for the exact configuration and log paths. This avoids hardcoding directories because those paths belong to the configuration file, not to the batch file’s directory.

3. **Editor selection**
   - Notepad++ is preferred under both 32-bit and 64-bit program files locations, falling back to the system Notepad.

4. **Interactive menu**
   - Item 1 starts or replaces the key listener.
   - Items 2 and 3 launch the recorder in a separate console and wait for completion.
   - Item 4 runs the self-test with optional combination and repetition overrides.
   - Items 5 and 6 open the configuration and log in the chosen editor.
   - Item 7 starts the listener while hiding trigger output from applications.
   - Item 0 exits.

5. **Child-process isolation**
   - Interactive recording and listener modes are wrapped with `start /wait`. Without it, the parent shell would not block while a GUI-targeted process runs and could confuse subsequent prompts.

6. **Reuse prevention**
   - Before starting the listener, the script issues `taskkill /IM switch.exe /F`. This ensures a previously orphaned console process does not cause double activation. The kill operation suppresses output so the absence of a task is not reported as an error.

7. **Argument mode**
   - When the script receives an explicit item number, it skips the interactive prompt, executes directly, and exits without pausing afterward. This makes `switch.bat N` appropriate for desktop shortcuts and automation.

```mermaid
flowchart TD
  DiscoverExe["Find switch.exe:<br/>app, target\\release, target\\debug"] --> QueryPaths["Ask binary for --print-config and --print-log"]
  QueryPaths --> Editor["Resolve Notepad++ or Notepad"]
  Editor --> Mode{"Has explicit menu item?"}
  Mode -->|Yes| RunItem["Run selected action"]
  Mode -->|No| Menu["Show interactive menu"]
  Menu --> Choice{"Menu choice"}
  Choice -->|1| Kill["Kill existing switch.exe"]
  Choice -->|2| RecordHotkey["start /wait --set-hotkey"]
  Choice -->|3| RecordDouble["start /wait --set-double-hotkey"]
  Choice -->|4| Selftest["start /wait --selftest"]
  Choice -->|5| EditConfig["Open config in Notepad++ or Notepad"]
  Choice -->|6| EditLog["Open log in Notepad++ or Notepad"]
  Choice -->|7| HideListen["Kill existing process, start with --consume"]
  Choice -->|0| Exit(["End script"])
  Kill --> StartListener["start /wait switch.exe"]
  StartListener --> Prompt{"Explicit item?"}
  RecordHotkey --> Prompt
  RecordDouble --> Prompt
  Selftest --> Prompt
  EditConfig --> Prompt
  EditLog --> Prompt
  HideListen --> Prompt
  Prompt -->|No| Pause["Pause and return to menu"]
  Prompt -->|Yes| Exit
```

**Diagram sources**
- [switch.bat:8-25](file://switch.bat#L8-L25)
- [switch.bat:26-55](file://switch.bat#L26-L55)
- [switch.bat:56-95](file://switch.bat#L56-L95)
- [switch.bat:96-118](file://switch.bat#L96-L118)

**Section sources**
- [switch.bat:1-118](file://switch.bat#L1-L118)

### Built-in Proof-of-Hook Action: `stub.exe`
`stub.exe` is intentionally minimal. Its purpose is to demonstrate that a hotkey rule reaches an actual child process with its metadata intact.

On startup it parses simple options:

| Argument | Effect |
|---|---|
| `--log <path>` | Append a log line to the specified file. |
| `--popup` | Show a native Windows message box confirming activity. |
| `--note <text>` | Attach additional display text. |
| `-h` or `--help` | Print stub usage information. |
| Other arguments | Treated as free note text appended to the displayed message. |

The program formats a timestamped line containing its process id, `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and any note text. Unavailable environment variables fall back to `?`, which makes missing context immediately visible. If a log path was provided, the line is appended; the message is also written to standard output. On Windows with `--popup`, `MessageBoxW` displays the result above other windows so the user sees that the action truly executed.

This output design is important for debugging: if the stub appears with `QEX_RULE=?`, the problem is not the dialog but the action-spawning layer that failed to attach match metadata.

**Section sources**
- [crates/stub/src/main.rs:1-40](file://crates/stub/src/main.rs#L1-L40)
- [crates/stub/src/main.rs:40-90](file://crates/stub/src/main.rs#L40-L90)

### `Action::resolve` Program Resolution, Working Directory, and Extra Environment
Program resolution follows three ordered steps before returning the executable path:

1. Use the literal absolute path if it begins with an absolute path syntax.
2. Search the resolved configuration directory first.
3. Search the executable directory second.
4. Return the original unqualified path if neither candidate is an existing file.

For non-absolute names, each candidate is tried literally and once again with an `.exe` extension. This keeps relative action names predictable during development while allowing explicit installation-directory layout on production systems. Relative paths are always searched relative to those two directories; the operating system’s `PATH` is the fallback only when nothing else matched.

The resolved action object exposes:

| Field | Value |
|---|---|
| `program` | Selected executable path or unresolved original name. |
| `args` | Cloned list of arguments from configuration. |
| `cwd` | Always the configuration directory. |

The action runner creates a child command from the resolved program, attaches arguments, sets the current directory to the configuration directory, applies extra configuration environment variables first, and then overlays the match-description variables. Because the match description is applied last, explicit `env` entries named identically to `QEX_*` would win, making `QEX_*` reserved for hotkey context.

Match metadata is composed from the fired rule’s kind, specification, human-readable joined keys, and timestamp in milliseconds. These are exposed to children as plain environment pairs; the stub consumes them without argument parsing, keeping the action contract small and testable. Child standard streams are discarded, and on Windows the child is created without attaching a visible console window unless it owns one.

**Section sources**
- [crates/core/src/action.rs:16-58](file://crates/core/src/action.rs#L16-L58)
- [crates/core/src/action.rs:58-99](file://crates/core/src/action.rs#L58-L99)

## Dependency Analysis
The user-facing chain is deliberately layered. `main.rs` depends on core configuration, engine, clipboard, hotkey, journal, and input abstractions, while the recorder isolates time-sensitive interaction through a single-channel interface. The stub crate has no internal dependencies beyond standard libraries and core journal utilities used for timestamps. Action resolution connects app-level configuration choices to OS process creation.

```mermaid
graph LR
  Main["main.rs"] --> Config["core config"]
  Main --> Engine["core engine"]
  Main --> Input["core input"]
  Main --> Journal["core journal"]
  Main --> Recorder["record.rs"]
  Recorder --> Input
  Main --> Action["core action"]
  Action --> Process["OS child process"]
  Process --> Stub["stub.exe"]
  Launcher["switch.bat"] --> Main
```

**Diagram sources**
- [crates/app/src/main.rs:1-80](file://crates/app/src/main.rs#L1-L80)
- [crates/app/src/record.rs:1-30](file://crates/app/src/record.rs#L1-L30)
- [crates/core/src/action.rs:1-30](file://crates/core/src/action.rs#L1-L30)
- [crates/stub/src/main.rs:1-14](file://crates/stub/src/main.rs#L1-L14)
- [switch.bat:8-55](file://switch.bat#L8-L55)

**Section sources**
- [crates/app/src/main.rs:1-80](file://crates/app/src/main.rs#L1-L80)
- [crates/core/src/action.rs:1-99](file://crates/core/src/action.rs#L1-L99)

## Performance Considerations
Several user-facing characteristics have direct performance implications:

- **Recorder blocking:** The keyboard hook thread blocks until an event arrives. The recorder therefore manages its own per-event timeout and explicitly stops the listener to keep the join fast. Prolonged idle periods should be terminated by the recorder’s waiting-timeout boundary rather than relying on background wakeups.
- **Auto-repeat filtering:** Ignoring repeated key-down events for already-held keys prevents unnecessary vector growth and comparison overhead during long holds.
- **Single-pass decision:** The recorder combines timing checks on every loop iteration so continuous auto-repeat traffic cannot stall detection of the “finished” condition.
- **Action spawn cost:** `Action::run` passes null standard streams and avoids inheriting inherited child-console windows. This reduces pipe maintenance for typical silent actions.
- **Batch discovery:** `switch.bat` invokes the binary twice just to discover configuration and log paths. Users invoking the batch frequently should avoid placing expensive initialization inside those quick-print-only branches unless necessary.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

### Malformed `Spec` JSON in Configuration
If configuration contains a hotkey field that does not parse into a valid `Spec`, loading or recording workflows can fail at the boundaries where the configuration is applied. Indicators include failures when printing or initializing configuration, and unexpected behavior when recording produces a combination that later refuses to apply.

Recovery steps:

1. Use the menu option to open the configuration file directly.
2. Inspect the affected `hotkey` or `double_hotkey` value.
3. Remove trailing spaces, extra separators, or unsupported key names.
4. Recompose the combination using the built-in recorder instead of editing it manually.
5. Validate again through the recorder’s terminal feedback before restarting the listener.

The recorder returns a clean, normalized combination string precisely because manual edits are prone to formatting mistakes. Letting it produce the JSON-compatible token sequence minimizes round trips between editing and validation.

**Section sources**
- [crates/app/src/record.rs:35-60](file://crates/app/src/record.rs#L35-L60)
- [crates/app/src/record.rs:220-260](file://crates/app/src/record.rs#L220-L260)

### Missing `QEX_*` Variables in Child Processes
When the stub logs question marks for `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, or `QEX_AT_MS`, the child was spawned, but the match description was not attached. Confirm these conditions:

| Symptom | Likely cause | Verification step |
|---|---|---|
| All four variables show `?` | Rule never reached `Action::run`, or the wrong action path was invoked. | Use the self-test menu item to reproduce the exact path. |
| Only some variables show `?` | A partially constructed `Fire` context or stale configuration. | Restart the listener after configuration changes. |
| Custom `QEX_*` values unexpectedly override defaults | The configuration defines an `env` entry sharing a `QEX_*` key. | Remove the conflicting custom entry. |
| Program runs with `QEX_*` but stub reads different values | Two different executables were resolved. | Check resolved action details or temporarily inspect the action path through logs. |

Because `describe` assigns variables last, explicit `env` maps may shadow `QEX_*` names. Avoid naming custom environment variables after `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and `QEX_AT_MS`.

**Section sources**
- [crates/core/src/action.rs:68-99](file://crates/core/src/action.rs#L68-L99)
- [crates/stub/src/main.rs:40-75](file://crates/stub/src/main.rs#L40-L75)

### Tray Icon Does Not Appear
Tray integration is compiled only for Windows. If the icon is missing:

1. Confirm the binary was built for Windows and includes Windows-specific components.
2. Ensure the tray code path is enabled by the Windows feature gate rather than being silently excluded.
3. Verify that an instance actually started normally. Tray callbacks are owned by the running listener; a crash during listener setup will leave no icon.
4. Check that the earlier IPC signal branch did not intercept the command unintentionally. Commands ending in `--signal reload` or `--signal takeover` are designed to contact an existing window and exit without owning the tray lifecycle themselves.
5. Review the journal for a startup error printed before tray registration.

**Section sources**
- [crates/app/src/main.rs:16-26](file://crates/app/src/main.rs#L16-L26)
- [crates/app/src/main.rs:140-170](file://crates/app/src/main.rs#L140-L170)

### Recorder Hangs Because No New Keystroke Arrives After Release
The recorder intentionally uses a press-and-hold completion model. It stops only when:

- Escape is pressed before anything is recorded.
- Backspace removes the last key and leaves the combination empty.
- The last held key is released.
- The total waiting limit expires.
- The listener thread reports disconnection or throws a backend error.
- The user explicitly releases the remaining hold after typing.

Common misinterpretations occur when a user presses a modifier, pauses, and expects automatic completion. A modifier remains physically held, so the recorder continues waiting for its release. To finish cleanly, release all modifiers. To abandon the session, press Escape immediately.

If recording fails with a failure message instead of a timeout, the underlying input backend failed to establish its hook or crashed while subscribed. That error takes precedence over a timed-out empty session, because no keystroke stream existed in the first place.

**Section sources**
- [crates/app/src/record.rs:60-115](file://crates/app/src/record.rs#L60-L115)
- [crates/app/src/record.rs:115-220](file://crates/app/src/record.rs#L115-L220)

## Conclusion
The user-facing layer is organized around predictable entry points and explicit contracts. `main.rs` translates short commands into clearly separated responsibilities: instant informational requests, IPC signaling, configuration bootstrapping, recording, or launching the listener. `record.rs` isolates timing-sensitive interaction behind a small event interface, guaranteeing deterministic termination and a stable textual combination result. `stub.exe` makes the hotkey-to-action pipeline observable by printing exactly the metadata that `Action::resolve` and the action runner prepared. Finally, `switch.bat` wraps the whole workflow in a consistent launcher that finds binaries in a known order, asks the binary for its own configuration paths, isolates interactive modes in child consoles, and prevents multiple simultaneous listeners. Together, these pieces keep troubleshooting focused on a small set of well-understood interfaces: arguments, configuration files, environment variables, child process paths, and operating-system hooks.

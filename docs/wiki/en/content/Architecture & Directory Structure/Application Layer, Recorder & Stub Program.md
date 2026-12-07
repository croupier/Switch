# Application Layer, Recorder & Stub Program

<cite>
**Referenced Files in This Document**
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
- [crates/stub/src/main.rs](file://crates/stub/src/main.rs)
- [switch.bat](file://switch.bat)
- [crates/app/Cargo.toml](file://crates/app/Cargo.toml)
- [crates/core/src/record.rs](file://crates/core/src/record.rs)
- [crates/core/src/lib.rs](file://crates/core/src/lib.rs)
- [crates/core/src/hotkey.rs](file://crates/core/src/hotkey.rs)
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
This document covers the user-facing layer of the workspace: the application entry point and its command set, the interactive key-recording loop implemented by `switch_core::record` and invoked from the console entry point, the built-in stub action used to confirm that hotkey actions work end-to-end, the program-resolution logic behind `action::resolve`, and the `switch.bat` launcher that users start from a desktop shortcut or console session. It explains how arguments are parsed, how already-running instances are signaled, how recorded combinations are serialized back into configuration, what environment variables are attached to child processes, and which symptoms indicate common problems such as malformed JSON configuration, missing environment variables in spawned programs, a missing tray icon, or a recorder hanging because no new keystroke arrives after release.

The recorder no longer belongs to the application crate. Its module was moved to `switch_core::record` so that the same event interface drives both the console entry point (`switch.exe --set-hotkey`) and the Tauri webview’s `codes_to_spec` command. The application crate imports it through `use switch_core::record::{self, Capture, Note};` and contributes only the console-side note formatting, argument routing, and the signal/reload flow that closes the edited file with an IPC message.

## Project Structure
The relevant source files for this documentation live under three crates plus a launcher batch script; the recorder implementation itself is shared through the core crate:

```mermaid
graph TB
  subgraph "User Entry"
    BAT["switch.bat"]
  end

  subgraph "App Crate (switch-app)"
    MAIN["crates/app/src/main.rs<br/>Options, parse_args,<br/>signal flow, reload notify"]
    TRAY["crates/app/src/tray.rs<br/>toggle / takeover / quit"]
  end

  subgraph "Core Crate (switch-core)"
    CORE_RECORD["core/src/record.rs<br/>Capture, Note, Recorded,<br/>record() loop, Recorder, hint()"]
    HOTKEY["core/src/hotkey.rs<br/>Spec::parse, display, <br/>from_web_codes"]
    ACTION["core/src/action.rs<br/>action::resolve, describe, run"]
  end

  subgraph "Stub Crate (switch-stub)"
    STUB["crates/stub/src/main.rs<br/>QEX_* reader"]
  end

  BAT --> MAIN
  MAIN --> CORE_RECORD
  MAIN --> TRAY
  MAIN --> ACTION
  MAIN --> HOTKEY
  ACTION --> STUB
```

**Diagram sources**
- [crates/app/src/main.rs:1-44](file://crates/app/src/main.rs#L1-L44)
- [crates/core/src/record.rs:1-45](file://crates/core/src/record.rs#L1-L45)
- [crates/core/src/hotkey.rs:306-411](file://crates/core/src/hotkey.rs#L306-L411)
- [crates/stub/src/main.rs:1-40](file://crates/stub/src/main.rs#L1-L40)
- [switch.bat:9-25](file://switch.bat#L9-L25)

**Section sources**
- [crates/app/src/main.rs:1-44](file://crates/app/src/main.rs#L1-L44)
- [crates/core/src/lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [switch.bat:9-25](file://switch.bat#L9-L25)

## Core Components
The user-facing surface consists of four cooperating pieces:

| Component | Role | Key behaviors described here |
|---|---|---|
| `crates/app/src/main.rs` | CLI entry point and long-running listener | Parses `Options`; handles `--spy-keys`, `--set-hotkey`, `--set-double-hotkey`, `--selftest`, `--signal reload\|takeover\|pause\|resume`, `--print-config`, `--print-log`, and `--init`. Posts IPC signals to an existing window. Integrates with the Windows tray subsystem and triggers config reload by restarting itself. |
| `switch_core::record` | Interactive recorder | Listens through the input backend, accumulates `KeyEvent`s, stops on escape, timeout, cancel, or backend failure, and returns `Recorded::Done(combination)` alongside `Note` events describing keys added, removed, capped, finished, or cancelled. |
| `crates/stub/src/main.rs` | Built-in proof-of-hook program | Reads the `QEX_RULE`, `QEX_SPEC` and `QEX_KEYS` environment variables (`QEX_AT_MS` arrives too but the stub never prints it), writes a log line, and optionally shows a native `MessageBoxW` so a spawned action clearly proves that hotkey context was delivered. |
| `crates/core/src/action.rs` | Action resolution | Resolves the action program relative to the config directory and executable directory before delegating to `PATH`, inherits the configuration directory as working directory, merges extra `env` values, and attaches match metadata via `describe`. |

**Section sources**
- [crates/app/src/main.rs:88-145](file://crates/app/src/main.rs#L88-L145)
- [crates/app/src/main.rs:1593-1713](file://crates/app/src/main.rs#L1593-L1713)
- [crates/core/src/record.rs:1-45](file://crates/core/src/record.rs#L1-L45)
- [crates/stub/src/main.rs:1-80](file://crates/stub/src/main.rs#L1-L80)

## Architecture Overview
At runtime, `switch.bat` locates `switch.exe`, discovers configuration and journal paths through the binary’s own options, and launches either the listener, the recorder, or diagnostic commands. The listener owns hotkeys and, when a rule matches, resolves the configured action, then runs it. `action::resolve` selects the target program path, builds the execution context, and the action runner spawns the program. The stub is the default executable most often tested; it surfaces exactly what switch forwarded so a user can verify that `action::resolve` picked the expected file and that the `QEX_*` variables arrived.

Recording starts at the caller in `main.rs` through `record_and_save`, which parses the current value, opens the platform input backend, calls `switch_core::record::record` with `Capture::Pass`, formats each `Note` through `console_note`, reparses the returned string as a stable `Spec`, warns about unusual combinations, prompts for confirmation, persists only the affected field, and finally notifies the running listener via IPC so it restarts with the new configuration. Because recording lives in the core crate, the same routine is reachable from the Tauri webview without duplicating timing, timeout, auto-repeat filtering, and termination logic.

```mermaid
sequenceDiagram
  participant User as "User"
  participant Bat as "switch.bat"
  participant Main as "main.rs Options"
  participant RecCall as "record_and_save"
  participant Rec as "switch_core::record::record"
  participant Act as "action.rs"
  participant Stub as "stub.exe"

  User->>Bat: launch shortcut
  Bat->>Main: --print-config / --print-log
  Bat->>Main: --set-hotkey or listen
  Main->>RecCall: load config + journal
  RecCall->>Rec: record(backend, stop_listen, Capture::Pass, console_note)
  Rec-->>RecCall: Recorded::Done(spec) + Note events
  RecCall->>RecCall: Spec::parse(spec), warnings, ask_save
  RecCall->>Config: config::set_hotkey(path, kind, spec)
  RecCall->>Main: notify_reload(journal)
  Main-->>Main: ipc::post(Reload)
  Bat->>Main: --selftest
  Main->>Act: resolve(config_dir, exe_dir)
  Act-->>Main: ResolvedAction
  Main->>Stub: spawn QEX_* env
  Stub-->>User: MessageBoxW or log line
```

**Diagram sources**
- [crates/app/src/main.rs:1593-1713](file://crates/app/src/main.rs#L1593-L1713)
- [crates/core/src/record.rs:97-148](file://crates/core/src/record.rs#L97-L148)
- [crates/core/src/hotkey.rs:313-346](file://crates/core/src/hotkey.rs#L313-L346)
- [crates/stub/src/main.rs:11-37](file://crates/stub/src/main.rs#L11-L37)
- [switch.bat:27-84](file://switch.bat#L27-L84)

## Detailed Component Analysis

### `Options` struct and `parse_args` Command Set
`main.rs` declares an `Options` structure whose fields drive every non-listening path:

| Option field | Primary command | Meaning handled by the parser and main flow |
|---|---|---|
| `config` | `--config <path>` | Overrides the search locations for the JSON configuration; `-c` is not accepted, and a bare argument without a dash is rejected outright. |
| `send` | `--send <combo>` | Sends a test combination to the system instead of using the configured one. |
| `selftest` | `--selftest <combo>` | Runs the internal self-check mode with an optional explicit combo. |
| `record` | `--set-hotkey`, `--set-double-hotkey` | Selects which config field should be overwritten interactively. |
| `spy` | `--spy-keys` | Open keyboard observation without hiding presses from applications. |
| `spy_ms` | `--spy-keys --spy-ms N` | Limits spy-mode observation time; zero means indefinite. |
| `consume` | `--consume` | Forces `consume` on every rule without touching the config; it takes effect only for the double rule and the Caps tap, since a single rule is decided on release, when the keys already reached the applications. |
| `signal` | `--signal reload` or `--signal takeover` (also `pause` and `resume`) | Post an IPC message to an already-running instance and exit immediately. |
| `pause` | Internal `--pause pid` flag passed during restart. | Restores the muted-pause state carried over to the new process so the Tauri window watchdog does not see a dead parent. |
| `count` | `--count N` | Number of self-test repetitions. |
| `gap_ms` | `--gap-ms N` | Timing parameter reused by the listener and diagnostics. |
| `hold_ms` | `--hold-ms N` | Timing parameter reused by the listener and diagnostics. |
| `linger_ms` | `--linger-ms N` | Timing parameter reused by the listener and diagnostics. |
| `settle_ms` | `--settle-ms N` | Settling delay between paste and snapshot in self-test scenarios. |
| `help` | `--help` | Prints usage text and exits. |
| `print_config` | `--print-config` | Prints the resolved configuration path and exits. |
| `print_log` | `--print-log` | Prints the journal path without creating it. |
| `init` | `--init` | Ensures a default configuration exists and prints its location. |

Main routes early-exit flags first: help, print-config, print-log, signal dispatch, and init all return before opening the journal or starting the listener. When no listening mode is requested, the loaded configuration and journal are passed into the application’s run function. A Windows-only global restart flag records that the application received a Reload request. Instead of patching individual listeners in place, the current process exits and is relaunched, ensuring fresh reading of all five configurable areas.

**Section sources**
- [crates/app/src/main.rs:88-145](file://crates/app/src/main.rs#L88-L145)
- [crates/app/src/main.rs:163-218](file://crates/app/src/main.rs#L163-L218)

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
- [crates/app/src/main.rs:146-218](file://crates/app/src/main.rs#L146-L218)

### Signal Handling and Tray Integration
The `--signal` path is intentionally separate from recording and listening. Its job is to locate an existing window belonging to the running application and notify it to reload rules, hand control to another instance, mute, or resume the re-typing pipeline. On Windows, accepted names are normalized to lowercase and mapped to `Reload`, `Takeover`, `Pause`, or `Resume`; any other name produces a descriptive error including the received value. After the signal attempt prints either confirmation or an error, the option processing branch returns immediately without starting a new listener. Non-Windows builds return a localized error explaining that signals to the running listener are currently supported only on Windows.

The `notify_reload` helper performs the same IPC call in a way tailored to configuration changes: it always logs the outcome, returns a human message telling the user whether the listener restarted or whether they must restart manually, and never treats the absence of a listener as a fatal condition because the filesystem change already happened.

On Windows, a tray module is compiled alongside main and gated behind `[target.'cfg(windows)'.dependencies]` in the crate manifest. The documented purpose of the tray is to expose interactive operations without touching the console: toggling the encoding behavior, requesting a takeover of an existing listener, and quitting gracefully. Because tray handling and hotkey capture are platform-specific, the crate gates those symbols behind Windows features. The tray also participates in the shutdown path: after the listener exits normally, the process releases its IPC handle and quits the tray so no stale icon survives.

A Windows-only global restart flag records that the application received a Reload request. The `restart_self` function clears the IPC handle and tray before spawning a detached child, strips any inherited `--pause` argument, injects the current muted PID when appropriate, and launches the executable with `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP` so the new instance inherits neither the launcher's console nor its Ctrl+C, and cannot be killed along with its parent.

**Section sources**
- [crates/app/src/main.rs:1-44](file://crates/app/src/main.rs#L1-L44)
- [crates/app/src/main.rs:187-199](file://crates/app/src/main.rs#L187-L199)
- [crates/app/src/main.rs:648-740](file://crates/app/src/main.rs#L648-L740)
- [crates/app/Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)

### `--set-hotkey` and `--set-double-hotkey` Recorder Loop
Recording still behaves exactly like a press-and-hold combination capture, but the state machine and thread orchestration now live in `switch_core::record`. The application crate imports `record::{self, Capture, Note}` and delegates all low-level waiting and termination to `record::record`, passing a platform-independent `InputBackend`, a `stop_listen` closure, `Capture::Pass`, and a `console_note` sink.

Key properties of the shared recorder:

| Concern | Implementation detail |
|---|---|
| Listening thread | Keyboard hook events are routed through `InputBackend.listen`, which blocks until an event arrives; therefore the hook runs inside `thread::scope` alongside the main loop. |
| Inter-thread communication | Events are pushed onto an `mpsc` channel produced by the hook handler and consumed by the recorder loop. |
| Timeout control | Because the hooked thread only wakes on events, the recorder times out and explicitly calls the supplied `stop` closure to wake and join the listener. |
| Combination termination | A press-and-hold model is used. Release of the last physical key ends the combination unless a later release is still pending. |
| Escape | Pressing Esc before anything is recorded cancels immediately; if Esc becomes part of the sequence it behaves as an ordinary key. |
| Backspace | Removes the last recorded key rather than adding itself to the combination. Emptying the combination also triggers cancellation. |
| Auto-repeat | Repeated key-down messages for a held key are ignored so holding Shift does not append duplicate entries. |
| Result types | Returned values include `Recorded::Done`, `Cancelled`, `TimedOut`, and `Failed` carrying the backend error. |
| Output format | On success, the final combination string is printed through `Note::Finished` and returned unchanged from the representation shown to the user, so serialization is lossless. |
| Cap | Excess tokens beyond `MAX_TOKENS` trigger a single `Note::Capped` event and are discarded. |
| Hinting | `record::hint` warns about unusual selections such as modifiers alone; double-key recordings with more than one token receive a reliability warning. |
| Platform gate | The recording module is exposed publicly from `switch_core` through `pub mod record`, making it available to both `switch.exe` and the Tauri `switch-ui` webview. |

The loop waits per-event with a timeout derived from elapsed milliseconds. Each tick also checks whether accumulated timing implies the combination is finished. When events disappear because the listener failed or was stopped, the current accumulated state is returned rather than a misleading timeout, and a backend error replaces a timed-out result so the real cause remains visible.

After `record::record` returns, `record_and_save` parses the string back through `Spec::parse`, validates the field being edited, warns about redundant or risky patterns, prompts once for confirmation, saves only the affected field through `config::set_hotkey`, logs the exact value written, notifies the running listener so it restarts, and reloads the configuration again so the console shows the same warnings the listener will encounter. Once the branch returns, `run()` clears the console input buffer (`switch_win::console::flush_input`), otherwise the `pause` at the end of a `switch.bat` item would consume the keys of the chord that was just recorded and the user would never see the result.

**Section sources**
- [crates/app/src/main.rs:1589-1603](file://crates/app/src/main.rs#L1589-L1603)
- [crates/app/src/main.rs:1603-1692](file://crates/app/src/main.rs#L1603-L1692)
- [crates/core/src/record.rs:1-45](file://crates/core/src/record.rs#L1-L45)
- [crates/core/src/record.rs:45-95](file://crates/core/src/record.rs#L45-L95)
- [crates/core/src/record.rs:97-216](file://crates/core/src/record.rs#L97-L216)

#### Recorder Event Flow
```mermaid
flowchart TD
  Start(["record_and_save called"]) --> Current["Display current field value"]
  Current --> Record["record::record(backend, stop, Capture::Pass, console_note)"]
  Record --> Channel["Create mpsc channel"]
  Channel --> Hook["Spawn backend listener"]
  Hook --> Loop{"Wait for KeyEvent"}
  Loop -->|"Event"| Held{"Already held?"}
  Held -->|Yes| Keep["Ignore repeat"]
  Held -->|No| CheckEscape{"Empty combo and Esc?"}
  CheckEscape -->|Yes| Cancel(["Recorded::Cancelled"])
  CheckEscape -->|No| CheckBackspace{"Backspace?"}
  CheckBackspace -->|Yes| Pop["Remove last key"]
  Pop --> Empty{"Combo empty now?"}
  Empty -->|Yes| Cancel
  Empty -->|No| Keep
  CheckBackspace -->|No| Push["Add key to combo"]
  Push --> Released{"All keys released?"}
  Released -->|No| Loop
  Released -->|Yes| Done(["Recorded::Done(spec) + Note::Finished"])
  Loop -->|"Timeout"| FinishCheck{"finished(now_ms)?"}
  FinishCheck -->|Yes| Done
  FinishCheck -->|No| Loop
  HookStop(["stop() closes hook"]) --> Join["Join listener thread"]
  Join --> Finalize(["Return outcome, preferring hook failure if present"])
  Finalize --> Reparse["Spec::parse(spec) + hint check"]
  Reparse --> Confirm{"ask_save OK?"}
  Confirm -->|No| Abort(["File unchanged"])
  Confirm -->|Yes| Save["config::set_hotkey"]
  Save --> Notify["notify_reload(journal)"]
```

**Diagram sources**
- [crates/app/src/main.rs:1613-1683](file://crates/app/src/main.rs#L1613-L1683)
- [crates/core/src/record.rs:185-274](file://crates/core/src/record.rs#L185-L274)
- [crates/core/src/hotkey.rs:313-346](file://crates/core/src/hotkey.rs#L313-L346)

### `switch.bat`: Discovery, Menu, Editing, and Reuse Prevention
`switch.bat` is designed for both interactive desktop use and scripted invocation through a shortcut. Its essential behaviors are:

1. **Executable discovery order**
   - First, `%ROOT%\app\switch.exe`.
   - Second, `%ROOT%\target\release\switch.exe`.
   - Third, `%ROOT%\target\debug\switch.exe`.
   - Failure aborts with build instructions explaining why `cargo build --workspace --release` is unsuitable and suggesting separate profiles.

2. **Configuration and log discovery**
   - The batch asks the compiled binary for the exact configuration and log paths. This avoids hardcoding directories because those paths belong to the configuration file, not to the batch file’s directory.

3. **Editor selection**
   - Notepad++ is preferred under both 32-bit and 64-bit Program Files locations, falling back to the system Notepad.

4. **Interactive menu**
   - Item 1 starts or replaces the key listener.
   - Items 2 and 3 launch the recorder with `start "" /wait` and block until it finishes; the recorder is a GUI-subsystem binary, so it attaches to the batch window console itself instead of getting a new one.
   - Item 4 runs the self-test with optional combination and repetition overrides.
   - Items 5 and 6 open the configuration and log in the chosen editor.
   - Item 7 starts the listener with `--consume`, i.e. asking that the trigger be hidden from applications; for a single rule the request is a no-op, because it fires on release.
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
- [switch.bat:9-25](file://switch.bat#L9-L25)
- [switch.bat:27-47](file://switch.bat#L27-L47)
- [switch.bat:49-95](file://switch.bat#L49-L95)
- [switch.bat:97-125](file://switch.bat#L97-L125)

**Section sources**
- [switch.bat:1-125](file://switch.bat#L1-L125)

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
- [crates/stub/src/main.rs:11-57](file://crates/stub/src/main.rs#L11-L57)
- [crates/stub/src/main.rs:59-90](file://crates/stub/src/main.rs#L59-L90)

### `action::resolve` Program Resolution, Working Directory, and Extra Environment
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

The action runner creates a child command from the resolved program, attaches arguments, sets the current directory to the configuration directory, applies extra configuration environment variables first, and then overlays the match-description variables. Because the match description is applied last, a user `env` entry named like a `QEX_*` variable is silently overwritten, which makes `QEX_*` reserved for hotkey context.

Match metadata is composed from the fired rule’s kind, specification, human-readable joined keys, and timestamp in milliseconds. These are exposed to children as plain environment pairs; the stub consumes them without argument parsing, keeping the action contract small and testable. Child standard streams are discarded, and on Windows the child is created without attaching a visible console window unless it owns one.

**Section sources**
- [crates/core/src/action.rs:26-51](file://crates/core/src/action.rs#L26-L51)
- [crates/core/src/action.rs:79-99](file://crates/core/src/action.rs#L79-L99)

## Dependency Analysis
The user-facing chain is deliberately layered. `main.rs` depends on core configuration, engine, clipboard, hotkey, journal, and input abstractions. The recorder module itself moved to `switch_core::record` and is re-exported there, so the application crate gains recording capability without duplicating the event loop. The Windows tray and IPC facilities are gated behind the `[target.'cfg(windows)'.dependencies]` section that adds `switch-win`, the `tray-icon` crate, and the `windows` dependency. The stub crate has no internal dependencies beyond standard libraries and the core journal utilities used for timestamps. Action resolution connects app-level configuration choices to OS process creation.

```mermaid
graph LR
  Main["main.rs"] --> Config["core config"]
  Main --> Engine["core engine"]
  Main --> Input["core input"]
  Main --> Journal["core journal"]
  Main --> Record["switch_core::record"]
  Main --> Win["switch-win (Windows)"]
  Record --> Input
  Main --> Action["core action"]
  Main --> Tray["tray.rs (Windows)"]
  Action --> Process["OS child process"]
  Process --> Stub["stub.exe"]
  Launcher["switch.bat"] --> Main
```

**Diagram sources**
- [crates/app/src/main.rs:1-44](file://crates/app/src/main.rs#L1-L44)
- [crates/core/src/lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [crates/app/Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)
- [crates/stub/src/main.rs:6-37](file://crates/stub/src/main.rs#L6-L37)
- [switch.bat:12-47](file://switch.bat#L12-L47)

**Section sources**
- [crates/app/src/main.rs:1-44](file://crates/app/src/main.rs#L1-L44)
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/core/src/lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [crates/core/src/action.rs:1-99](file://crates/core/src/action.rs#L1-L99)

## Performance Considerations
Several user-facing characteristics have direct performance implications:

- **Recorder blocking:** The keyboard hook thread blocks until an event arrives. The recorder therefore manages its own per-event timeout and explicitly stops the listener to keep the join fast. Prolonged idle periods should be terminated by the recorder’s waiting-timeout boundary rather than relying on background wakeups.
- **Auto-repeat filtering:** Ignoring repeated key-down events for already-held keys prevents unnecessary vector growth and comparison overhead during long holds.
- **Single-pass decision:** The recorder combines timing checks on every loop iteration so continuous auto-repeat traffic cannot stall detection of the “finished” condition.
- **Action spawn cost:** `action::run` passes null standard streams and avoids inheriting inherited child-console windows. This reduces pipe maintenance for typical silent actions.
- **Batch discovery:** `switch.bat` invokes the binary twice just to discover configuration and log paths. Users invoking the batch frequently should avoid placing expensive initialization inside those quick-print-only branches unless necessary.
- **Self-test settling:** Long `--linger-ms` and `--settle-ms` values extend the duration of a self-test but are harmless for ordinary editing because they only apply to synthetic send sequences.

## Troubleshooting Guide

### Malformed `Spec` JSON in Configuration
If configuration contains a hotkey field that does not parse into a valid `Spec`, loading or recording workflows can fail at the boundaries where the configuration is applied. Indicators include failures when printing or initializing configuration, and unexpected behavior when recording produces a combination that later refuses to apply.

Recovery steps:

1. Use the menu option to open the configuration file directly.
2. Inspect the affected `hotkey` or `double_hotkey` value.
3. Remove trailing spaces, extra separators, or unsupported key names.
4. Recompose the combination using the built-in recorder instead of editing it manually.
5. Validate again through the recorder’s terminal feedback before restarting the listener.

The recorder returns a clean, normalized combination string precisely because manual edits are prone to formatting mistakes. Letting it produce the JSON-compatible token sequence minimizes round trips between editing and validation. The caller additionally re-parses the string through `Spec::parse` before writing anything to disk, so an impossible result is rejected immediately rather than corrupting the file.

**Section sources**
- [crates/app/src/main.rs:1616-1695](file://crates/app/src/main.rs#L1616-L1695)
- [crates/core/src/hotkey.rs:313-346](file://crates/core/src/hotkey.rs#L313-L346)

### Missing `QEX_*` Variables in Child Processes
When the stub logs question marks for `QEX_RULE`, `QEX_SPEC` or `QEX_KEYS`, the child was spawned, but the match description was not attached; `QEX_AT_MS` is passed as well, yet the stub never prints it. Confirm these conditions:

| Symptom | Likely cause | Verification step |
|---|---|---|
| All three printed variables show `?` | Rule never reached `action::run`, or the wrong action path was invoked. | Use the self-test menu item to reproduce the exact path. |
| Only some variables show `?` | A partially constructed `Fire` context or stale configuration. | Restart the listener after configuration changes. |
| A custom `env` entry named `QEX_*` never takes effect | `describe` is overlaid last and overwrites that entry. | Rename the custom entry. |
| Program runs with `QEX_*` but stub reads different values | Two different executables were resolved. | Check resolved action details or temporarily inspect the action path through logs. |

Because `describe` assigns variables last, `QEX_*` shadow matching `env` names. Avoid naming custom environment variables after `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and `QEX_AT_MS` — such an entry is silently replaced.

**Section sources**
- [crates/core/src/action.rs:64-99](file://crates/core/src/action.rs#L64-L99)
- [crates/stub/src/main.rs:29-61](file://crates/stub/src/main.rs#L29-L61)

### Tray Icon Does Not Appear
Tray integration is compiled only for Windows and declared in the Windows feature-gated dependency section. If the icon is missing:

1. Confirm the binary was built for Windows and includes Windows-specific components.
2. Ensure the tray code path is enabled by the Windows feature gate rather than being silently excluded.
3. Verify that an instance actually started normally. Tray callbacks are owned by the running listener; a crash during listener setup will leave no icon.
4. Check that the earlier IPC signal branch did not intercept the command unintentionally. Commands ending in `--signal reload`, `--signal takeover`, `--signal pause` (or its alias `mute`), or `--signal resume` are designed to contact an existing window and exit without owning the tray lifecycle themselves.
5. Review the journal for a startup error printed before tray registration.
6. Remember that the normal exit path calls both `shutdown()` on the IPC guard and `tray::quit()`, so an icon can survive only if the process terminates unexpectedly without reaching that cleanup.

**Section sources**
- [crates/app/src/main.rs:1-44](file://crates/app/src/main.rs#L1-L44)
- [crates/app/src/main.rs:250-313](file://crates/app/src/main.rs#L250-L313)
- [crates/app/Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)

### Recorder Hangs Because No New Keystroke Arrives After Release
The recorder intentionally uses a press-and-hold completion model. It stops only when:

- Escape is pressed before anything is recorded.
- Backspace removes the last key and leaves the combination empty.
- The last held key is released.
- The total waiting limit expires.
- The listener thread reports disconnection or throws a backend error.
- The user explicitly releases the remaining hold after typing.

Common misinterpretations occur when a user presses a modifier, pauses, and expects automatic completion. A modifier remains physically held, so the recorder continues waiting for its release. To finish cleanly, release all modifiers. To abandon the session, press Escape immediately.

If recording fails with a failure message instead of a timeout, the underlying input backend failed to establish its hook or crashed while subscribed. That error takes precedence over a timed-out empty session, because no keystroke stream existed in the first place. Because the recorder lives in `switch_core`, both the console entry point and the Tauri webview share exactly this termination policy and the same `WAIT_TIMEOUT_MS`, `Note`, `Capture`, and `Recorded` contracts.

**Section sources**
- [crates/core/src/record.rs:1-45](file://crates/core/src/record.rs#L1-L45)
- [crates/core/src/record.rs:185-274](file://crates/core/src/record.rs#L185-L274)
- [crates/app/src/main.rs:1593-1692](file://crates/app/src/main.rs#L1593-L1692)

## Conclusion
The user-facing layer is organized around predictable entry points and explicit contracts. `main.rs` translates short commands into clearly separated responsibilities: instant informational requests, IPC signaling, configuration bootstrapping, recording, or launching the listener. Recording no longer duplicates its loop in the application crate; instead it delegates to `switch_core::record`, whose `record` function owns the keyboard thread, the per-event timeout, auto-repeat filtering, backspace undo, escape cancellation, token capping, and deterministic termination, while the app side only formats console notes, reparses the outcome, prompts for confirmation, persists the changed field, and notifies the running listener. This separation lets the Tauri webview reuse identical recording behavior without rebuilding its own event machinery. `stub.exe` makes the hotkey-to-action pipeline observable by printing exactly the metadata that `action::resolve` and the action runner prepared. Finally, `switch.bat` wraps the whole workflow in a consistent launcher that finds binaries in a known order, asks the binary for its own configuration paths, isolates interactive modes in child consoles, and prevents multiple simultaneous listeners. Together, these pieces keep troubleshooting focused on a small set of well-understood interfaces: arguments, configuration files, environment variables, child process paths, IPC signals, and operating-system hooks.

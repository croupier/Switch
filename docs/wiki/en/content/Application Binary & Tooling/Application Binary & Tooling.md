# Application Binary & Tooling

<cite>
**Referenced Files in This Document**
- [main.rs](file://crates/app/src/main.rs)
- [record.rs](file://crates/core/src/record.rs)
- [tray.rs](file://crates/app/src/tray.rs)
- [switch.bat](file://switch.bat)
- [stub main.rs](file://crates/stub/src/main.rs)
- [make-tray-icons.py](file://tools/make-tray-icons.py)
- [app Cargo.toml](file://crates/app/Cargo.toml)
- [stub Cargo.toml](file://crates/stub/Cargo.toml)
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

The `switch-app` binary is the user-facing entry point for the Switch keyboard-recoding system on Windows. Its purpose is not only to listen for hotkeys, but also to:

- Provide a complete command-line interface.
- Start or operate a single listener that owns the low-level input hook.
- Drive clipboard reading, synthetic keystroke injection, and action execution.
- Offer interactive hotkey recording.
- Manage a system tray icon for pause/toggle and quit control.
- Communicate with a running listener through reload or takeover signals.
- Act as an optional launcher and configuration helper from the `switch.bat` menu.

The binary itself lives in `crates/app`, where `main.rs` is the primary module and `record.rs` implements hotkey recording. The related companion programs are:

| Program | Source | Purpose |
|---|---|---|
| `switch.exe` | `crates/app/src/main.rs` | Main listener, CLI parser, engine driver, tray owner. |
| `stub.exe` | `crates/stub/src/main.rs` | Minimal proof-of-hook program whose environment is validated by actions. |
| Tray icons | `tools/make-tray-icons.py` | Generator producing embedded RGBA assets used by `tray.rs`. |
| Launcher | `switch.bat` | Discovers the binary, finds config/log paths, launches editors, kills stale listeners, and wraps interactive modes. |

Because the project compiles several binaries with different targets, package names are distinct even though one binary is ultimately called `switch`:

- `crates/app/Cargo.toml` defines `name = "switch-app"` and exposes `[[bin]] name = "switch"` pointing at `src/main.rs`.
- `crates/stub/Cargo.toml` defines `name = "switch-stub"` and exposes `[[bin]] name = "stub"`.

**Section sources**
- [app Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [stub Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)

## Project Structure

```mermaid
graph TB
    A["switch.bat"]
    B["switch.exe"]
    C["Crates / app"]
    D["Crates / core"]
    E["Crates / win"]
    F["Stub program"]
    G["Tray asset generator"]

    A --> B
    B --> C
    C --> D
    C --> E
    B --> F
    C --> G
```

The top level contains:

- `switch.bat`: batch-driven menu and launcher.
- `crates/app`: the `switch-app` binary.
- `crates/core`: shared configuration, engine, journal, hotkey definitions, and recode pipeline.
- `crates/win`: Windows-specific hooks, clipboard, instance locking, IPC window, focus, and injection.
- `crates/stub`: small verifier program used for proofs-of-hook.
- `tools/make-tray-icons.py`: generator for tray visuals.
- `crates/app/assets`: generated `.rgba` resources included into the application binary.

```mermaid
graph LR
    subgraph "User tooling"
        BAT["switch.bat"]
    end

    subgraph "Application binary"
        APP_MAIN["crates/app/src/main.rs"]
        APP_RECORD["crates/core/src/record.rs"]
        APP_TRAY["crates/app/src/tray.rs"]
    end

    subgraph "Core library"
        CORE_CFG["config.rs"]
        CORE_ENGINE["engine.rs"]
        CORE_JOURNAL["journal.rs"]
        CORE_INPUT["input.rs"]
        CORE_HOTKEY["hotkey.rs"]
        CORE_RECODE["recode.rs"]
    end

    subgraph "Windows backend"
        WIN_HOOK["hook.rs"]
        WIN_IPC["ipc.rs"]
        WIN_INSTANCE["instance.rs"]
        WIN_CLIP["clipboard.rs"]
        WIN_INJECT["inject.rs"]
    end

    subgraph "Stubs & assets"
        STUB["crates/stub/src/main.rs"]
        TRAY_GEN["tools/make-tray-icons.py"]
    end

    BAT --> APP_MAIN
    APP_MAIN --> CORE_ENGINE
    APP_MAIN --> CORE_JOURNAL
    APP_MAIN --> CORE_INPUT
    APP_MAIN --> CORE_HOTKEY
    APP_MAIN --> CORE_RECODE
    APP_MAIN --> APP_RECORD
    APP_MAIN --> APP_TRAY
    APP_MAIN --> WIN_HOOK
    APP_MAIN --> WIN_IPC
    APP_MAIN --> WIN_INSTANCE
    APP_MAIN --> WIN_CLIP
    APP_MAIN --> WIN_INJECT
    APP_TRAY --> TRAY_GEN
    APP_MAIN --> STUB
```

**Diagram sources**
- [main.rs:1-219](file://crates/app/src/main.rs#L1-L219)
- [record.rs:1-80](file://crates/core/src/record.rs#L1-L80)
- [tray.rs:1-101](file://crates/app/src/tray.rs#L1-L101)
- [stub main.rs:1-30](file://crates/stub/src/main.rs#L1-L30)

**Section sources**
- [main.rs:1-219](file://crates/app/src/main.rs#L1-L219)
- [app Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)

## Core Components

### Options struct

`Options` holds every parsed flag and every value needed during the run loop:

| Field | Type | Meaning | Default |
|---|---|---|---|
| `config` | `Option<PathBuf>` | Explicit config file path. | None |
| `send` | `Option<String>` | Send a raw spec without starting a listener. | None |
| `selftest` | `Option<String>` | Listen and inject the same combination back. Empty string means “use configured hotkey”. | None |
| `record` | `Option<RuleKind>` | Interactive recording target: `hotkey` or `double_hotkey`. | None |
| `spy` | `bool` | Read keyboard events without consuming them. | `false` |
| `spy_ms` | `u64` | Time limit for spy mode; `0` means wait for explicit termination. | 0 |
| `consume` | `bool` | Consume hotkey presses this run without editing `config.json`. | `false` |
| `signal` | `Option<String>` | Send `reload` or `takeover` to a running listener and exit. | None |
| `count` | `u8` | How many presses to send or selftest with. | 1 |
| `gap_ms` | `u64` | Gap between injected presses. | 120 |
| `hold_ms` | `u64` | Synthetic modifier hold duration. | 40 |
| `linger_ms` | `u64` | Linger behavior between presses. | 700 |
| `settle_ms` | `u64` | Wait after Ctrl+V before restoring clipboard content. | 150 |
| `help` | `bool` | Print help and exit. | `false` |
| `print_config` | `bool` | Print located config path and exit. | `false` |
| `print_log` | `bool` | Print log path and exit. | `false` |
| `init` | `bool` | Create default config if missing and print its path. | `false` |

The help output documents roughly the following flags:

- `--config <файл>`
- `--set-hotkey`
- `--set-double-hotkey`
- `--signal reload`
- `--signal takeover`
- `--send "ctrl+shift"`
- `--selftest "rctrl"`
- `--consume`
- `--settle-ms 400`
- `--spy-keys [--spy-ms 10000]`
- `--print-config`
- `--print-log`
- `--init`

Flag-name normalization treats different spellings such as `--set-hotkey`, `--SetHotKey`, and `--set_hot_key` as the same key. Several combinations are explicitly rejected rather than silently chosen.

**Section sources**
- [main.rs:55-124](file://crates/app/src/main.rs#L55-L124)
- [main.rs:125-164](file://crates/app/src/main.rs#L125-L164)
- [main.rs:1415-1530](file://crates/app/src/main.rs#L1415-L1530)

### Main entry sequence

`main()` performs initialization, argument parsing, early-return diagnostics, configuration loading, journal creation, and the run loop:

```mermaid
flowchart TD
    START(["Process start"]) --> STDIO["Initialize standard streams<br/>and optional stdio probe"]
    STDIO --> PARSE["Parse arguments"]
    PARSE --> ARG_OK{"Arguments valid?"}
    ARG_OK -->|"No"| ERROR["Print error and usage"]
    ERROR --> FAIL([Exit failure])
    ARG_OK --> HELP_OR_EARLY{"Help,<br/>print config,<br/>print log,<br/>signal, or init?"}
    HELP_OR_EARLY -->|"Early options"| EARLY_EXIT([Exit])
    HELP_OR_EARLY -->|"Normal run"| LOAD_CONFIG["Load config"]
    LOAD_CONFIG --> OPEN_LOG["Open journal"]
    OPEN_LOG --> RUN["Execute run()"]
    RUN --> SIGNAL_EXIT{"Reload signal received?"}
    SIGNAL_EXIT -->|"Yes"| RESTART["Restart current process"]
    SIGNAL_EXIT -->|"No"| DONE([Exit success or error])
    RESTART --> DONE
```

Early exits have high priority so that diagnostic commands do not accidentally start the listener:

1. Initialize console handles when running on Windows.
2. If `--stdio-probe` is present, print available stream information and exit.
3. Parse arguments; otherwise print an error and full usage text.
4. If `--help`, print usage and succeed.
5. If `--print-config`, locate and print the config path.
6. If `--print-log`, print the log path without creating it.
7. If `--signal`, deliver the signal to a listener and exit.
8. If `--init`, create or confirm the default config and print its path.
9. Load the configuration.
10. Open the journal.
11. Call `run()`.
12. On Windows, check the global restart flag and relaunch the process if set.

**Section sources**
- [main.rs:125-219](file://crates/app/src/main.rs#L125-L219)

## Architecture Overview

```mermaid
graph TB
    subgraph "Launcher"
        BATCH["switch.bat"]
    end

    subgraph "Binary entry"
        MAIN["main.rs"]
        REC["record.rs"]
        TRAY["tray.rs"]
    end

    subgraph "Core runtime"
        ENGINE["Engine"]
        JOURNAL["Journal"]
        BACKEND["InputBackend"]
        ACTION["Action runner"]
        RECODE["Recode pipeline"]
    end

    subgraph "Windows platform"
        INSTANCE["Instance lock"]
        HOOK["Hook message pump"]
        IPC["IPC + Reload/Takeover"]
        WINDOW["Message-only window"]
        INJECT["Synthetic input"]
        CLIP["Clipboard access"]
    end

    BATCH --> MAIN
    MAIN --> JOURNAL
    MAIN --> BACKEND
    MAIN --> ENGINE
    MAIN --> ACTION
    MAIN --> RECODE
    MAIN --> REC
    MAIN --> TRAY
    MAIN --> INSTANCE
    MAIN --> IPC
    IPC --> WINDOW
    BACKEND --> HOOK
    RECODE --> CLIP
    RECODE --> INJECT
    TRAY --> IPC
    TRAY --> ENGINE
```

At runtime:

- `main.rs` owns lifecycle and orchestration.
- `record.rs` temporarily takes over the keyboard backend for manual selection.
- `tray.rs` runs a separate thread and Windows message loop for icon state, menu actions, and controlled quit.
- `Engine` stores rules and decides whether a pressed key sequence matches a rule.
- `Journal` writes both to file and console mirror.
- `InputBackend` supplies OS events through a callback.
- The IPC mechanism posts Reload or Takeover signals to the listener’s message-only window.
- The stub program proves that hotkey invocation reaches the action stage.

**Diagram sources**
- [main.rs:219-590](file://crates/app/src/main.rs#L219-L590)
- [record.rs:60-150](file://crates/core/src/record.rs#L60-L150)
- [tray.rs:101-261](file://crates/app/src/tray.rs#L101-L261)
- [switch.bat:1-142](file://switch.bat#L1-L142)

## Detailed Component Analysis

### CLI argument parser and option validation

The parser accepts flags by normalized name, maps each known name to an `Options` field, and then validates semantic combinations. Important behavior:

| Flag group | Behavior |
|---|---|
| `--config` | Sets the config override. |
| `--send` | Parses and returns a raw spec immediately; does not start the listener. |
| `--selftest` | Starts listening and optionally injects the same specification. |
| `--set-hotkey` | Records a single-key hotkey and persists it. |
| `--set-double-hotkey` | Records a double-press hotkey and persists it. |
| `--spy-keys` | Prints keys reaching applications without consuming them. |
| `--spy-ms` | Requires `--spy-keys`; times out spy mode after the given interval. |
| `--consume` | Temporarily consumes hotkey presses during this run. |
| `--count` | Number of repeated injected presses. |
| `--gap-ms` | Gap between injected presses. |
| `--hold-ms` | Modifier hold length used by both sending and internal clipboard simulation. |
| `--linger-ms` | Additional linger timing parameter. |
| `--settle-ms` | Delay after paste before restoring clipboard snapshot. |
| `--signal reload\|takeover` | Post a signal to another listener and exit. |
| `--print-config` | Print config location and exit. |
| `--print-log` | Print log location and exit. |
| `--init` | Create default config and print its path. |
| `--help` | Print usage. |

Validation rejects:

- `--set-hotkey` together with `--send` or `--selftest`.
- `--init` together with `--send`, `--selftest`, or any hotkey recording.
- `--spy-keys` together with `--send`, `--selftest`, recording, or `--consume`.
- `--spy-ms` without `--spy-keys`.
- Unknown `--signal` values.
- `--signal` together with any other actionable flag.

This design keeps non-invasive inspection tools compatible with a running listener while forcing mutually exclusive modes into explicit errors.

**Section sources**
- [main.rs:1415-1530](file://crates/app/src/main.rs#L1415-L1530)
- [main.rs:1611-1679](file://crates/app/src/main.rs#L1611-L1679)

### Main run loop

`run()` has four major responsibilities:

1. Write start diagnostics.
2. Separate special modes: recording, spy keys, plain send.
3. Acquire single-instance ownership.
4. Prepare rules, actions, backend, engine, IPC receiver, and keyboard handler.

```mermaid
sequenceDiagram
    participant User as "User"
    participant Main as "main.rs"
    participant Config as "Config loader"
    participant Journal as "Journal"
    participant Engine as "Engine"
    participant Backend as "InputBackend"
    participant Tray as "Tray thread"
    participant IPC as "IPC receiver"

    User->>Main: "launch with flags"
    Main->>Config: "load"
    Config-->>Main: "LoadedConfig"
    Main->>Journal: "open"
    Main->>Backend: "create platform backend"
    Main->>Engine: "new(rules, ignore_injected)"
    Main->>Tray: "spawn (Windows only, except selftest)"
    Tray->>IPC: "start IPC receiver"
    Main->>Backend: "listen(handler)"
    Backend->>Engine: "on_key(event)"
    Engine-->>Main: "match result"
    Main->>IPC: "post Deliver/Skipped task"
    IPC-->>Main: "handle Reload/Takeover"
```

Key sequencing decisions:

- Recording and spy modes return directly because they must not require valid rules.
- Plain sending uses a separate injector thread.
- A single-instance mutex prevents two listeners from both owning the hook.
- Hotkey rules are required before entering normal listener mode.
- Actions are prepared once and reused for both hotkey and double-hotkey fires.
- During `--selftest`, `ignore_injected` is temporarily disabled so the binary sees its own synthetic presses.
- The tray is started after the engine and before the hook, unless running under `--selftest`.
- IPC receives Reload and Takeover signals from the message-only window.
- The keyboard callback quickly evaluates `Engine::on_key`, checks the active foreground window, queues work, and returns promptly to avoid unhook timeouts.

```mermaid
flowchart TD
    START(["run()"]) --> LOG_START["Write start line and warnings"]
    LOG_START --> CHECK_MODE{"Special mode?"}
    CHECK_MODE -->|"Record"| RECORD["record_and_save()"]
    CHECK_MODE -->|"Spy"| SPY["spy_keys()"]
    CHECK_MODE -->|"Plain send"| SEND["start_injector()"]
    CHECK_MODE -->|"Normal"| SINGLE["acquire instance lock"]
    SINGLE --> RULES["Build rules"]
    RULES --> ACTIONS["Prepare hotkey/double actions"]
    ACTIONS --> BACKEND["Create InputBackend"]
    BACKEND --> ENGINE["Create Engine"]
    ENGINE --> IPC["Start IPC receiver"]
    IPC --> LOOP["backend.listen(handler)"]
    LOOP --> DELIVER["Deliver queued tasks"]
    DELIVER --> EXIT(["End listener loop"])
```

**Diagram sources**
- [main.rs:314-560](file://crates/app/src/main.rs#L314-L560)
- [main.rs:560-640](file://crates/app/src/main.rs#L560-L640)

**Section sources**
- [main.rs:374-590](file://crates/app/src/main.rs#L374-L590)

### Signal handling

Four signals reach the listener through its message-only window; two of them drive restart-based reconfiguration:

| Signal | Direction | Effect |
|---|---|---|
| `Reload` | From another process or tray record/save | Current listener sets the restart flag, shuts down its own listen loop, then relaunches itself with the same command-line arguments. |
| `Takeover` | Posted by a starting instance to the current owner | The listener journals "ipc: вытеснение — выхожу, слушать остаётся новый экземпляр", removes its tray icon and returns from the listen loop without restarting itself, so the newcomer can take `Local\QEX.Switch.listener`. The newcomer waits 50 ms × 40 attempts, and if the owner is still alive and still owns the window (`ipc::owner()`), calls `process::terminate(pid)` and waits another second. |
| `Pause` / `Resume` | Posted by the settings window | Flip `Engine::muted`: while the recording window has focus the listener stops intercepting anything, otherwise its own injected keys would fight the window. The listener also watches the sender process (`process::alive`), so a killed window cannot leave it muted forever, and `restart_self` passes the pause through `--pause <pid>`. |

The critical ordering detail is that reload exits through a path where:

1. IPC shutdown occurs.
2. The tray icon is removed.
3. The current process spawns a detached child with the same executable and arguments.
4. The child gets a fresh config, fresh rules, fresh actions, fresh journal, and fresh tray state.

This avoids partial live reload of five independently configurable areas, which would otherwise drift apart from the saved configuration.

```mermaid
stateDiagram-v2
    [*] --> Running
    Running --> Reloading : "Received Reload"
    Reloading --> Stopping : "Set RESTART, stop IPC, quit tray"
    Stopping --> Restarting : "Spawn detached child with same args"
    Restarting --> [*] : "Parent exits"
    Restarting --> Running : "Child starts fresh"
    Running --> TakeoverPending : "Received Takeover"
    TakeoverPending --> Running : "Logged as upcoming step"
```

**Diagram sources**
- [main.rs:219-334](file://crates/app/src/main.rs#L219-L334)
- [main.rs:490-590](file://crates/app/src/main.rs#L490-L590)

**Section sources**
- [main.rs:219-334](file://crates/app/src/main.rs#L219-L334)

### Worker failure and bounded self-restart

The listener runs two threads with different failure modes. The hook thread only decides whether a
combination matched; the `worker` thread owns the clipboard, the injected keys and the configured
action. Losing the second one loses the product: the hotkey keeps being swallowed and nothing
happens, which reads as "the hotkey broke" rather than as a dead pipeline.

| Step | Mechanism | Journal line |
|---|---|---|
| Detection | The hook thread's `send` fails on a closed channel; `worker_gone()` sets `WORKER_DEAD` and calls `stop_listen()`, so `run()` returns an error | "worker: рабочий поток умер — перекодировка больше невозможна" |
| Early detection | `worker-watch` waits on a condvar and repeats `stop_listen()` ten times every 100 ms: a worker that dies before the hook is registered leaves the single signal nowhere | — |
| Decision | `worker_restart_plan(attempts, uptime)` compares the inherited counter with `MAX_WORKER_RESTARTS = 2` and starts from zero if the process lived longer than `RESTART_WINDOW = 600` s | — |
| Restart | `restart_self()` relaunches the same exe with a fresh service key `--restarts <n+1>`, stripping the stale `--restarts` and `--pause` from argv first | "worker: поднимаю новую копию (попытка N/2)" |
| Refusal | No attempt left: the process exits and the icon goes with it | "worker: перезапусков подряд уже N/2 — остаюсь выключенным, запускай вручную" |

A `Reload` signal restarts the listener as well, but it does not move the counter — a person asked
for reconfiguration, a failure did not. The ceiling exists because a restart cannot cure "the thread
dies on startup"; such a build would only blink in the notification area, and two generations are
enough to prove that. Measured 2026-12-08 on a scratch build whose worker panics immediately: three
generations took 0.265 s in total, and one second after the refusal no `switch` process was left.

Panic accounting stays separate. `install_panic_hook` journals every panic together with the thread
name, and a panic inside a single recoding task does not end the worker at all — `guarded()` catches
it per task, so the restart path is reserved for a thread that is genuinely gone.

**Section sources**
- [main.rs:84-97](file://crates/app/src/main.rs#L84-L97)
- [main.rs:309-352](file://crates/app/src/main.rs#L309-L352)
- [main.rs:374-442](file://crates/app/src/main.rs#L374-L442)
- [main.rs:1214-1274](file://crates/app/src/main.rs#L1214-L1274)

### Interactive hotkey recording

`record.rs` implements a dedicated recording flow:

- It creates a channel from the keyboard event handler to the recording loop.
- The handler always returns `Control::Pass`, so recording stays transparent and never hides input.
- A listener thread runs `backend.listen(handler)`.
- The recorder loop reads events with a bounded timeout.
- Completion is determined when all held keys are released, when a maximum token count is exceeded, or when the overall timeout expires.
- Esc cancels before the first key.
- Backspace removes the last recorded key.
- Auto-repeat is suppressed for already held keys.
- At timeout or final release, the combination is formatted using exact key identifiers and sides.

```mermaid
flowchart TD
    ENTER(["record()"]) --> CHANNEL["Create mpsc channel"]
    CHANNEL --> LISTENER["Start backend.listen(handler)"]
    LISTENER --> LOOP["Loop over KeyEvent"]
    LOOP --> DOWN{"KeyDown?"}
    DOWN -->|"Yes"| ESCAPE_CHECK{"First press and Escape?"}
    ESCAPE_CHECK -->|"Yes"| CANCEL["Return Cancelled"]
    ESCAPE_CHECK -->|"No"| BACKSPACE_CHECK{"Backspace?"}
    BACKSPACE_CHECK -->|"Yes"| UNDO["Pop last key"]
    BACKSPACE_CHECK -->|"No"| VALIDATE["Validate limit, side, and duplicate"]
    VALIDATE --> UPDATE["Update combo and held lists"]
    DOWN -->|"No"| RELEASE["Remove from held list"]
    RELEASE --> FINISHED{"Any held keys?"}
    UPDATE --> FINISHED
    FINISHED -->|"No"| COMPLETED["Return Done(display)"]
    FINISHED -->|"Yes"| TIMEOUT{"Overall timeout?"}
    TIMEOUT -->|"Yes"| TIMEOUT_RESULT["Return TimedOut or partial combo"]
    TIMEOUT -->|"No"| LOOP
```

Persistence writes either `hotkey` or `double_hotkey` into the loaded configuration. Before writing, the recorder issues a warning when a modifier-only combination is recorded as a single hotkey, since such a rule triggers on every modifier press.

Important practical behavior:

- `WAIT_TIMEOUT_MS` limits idle recording.
- `MAX_TOKENS` limits the number of tokens written into a hotkey.
- Esc immediately cancels only before the first real key enters the combination.
- Backspace cannot become part of a recorded combination.
- The display output preserves left/right distinction unless converted intentionally later by higher layers.

**Section sources**
- [record.rs:1-120](file://crates/core/src/record.rs#L1-L120)
- [record.rs:120-260](file://crates/core/src/record.rs#L120-L260)
- [record.rs:260-360](file://crates/core/src/record.rs#L260-L360)

### System tray implementation

`tray.rs` creates a separate thread holding the Windows tray icon and its message loop. It relies on the `tray-icon` crate plus raw Windows messages for controlled quit behavior.

Design points:

- The icon thread exists because the hook message pump already occupies the main thread’s message processing.
- The tray thread uses `GetMessageW`, `TranslateMessageW`, and `DispatchMessageW`.
- Icon images are embedded via `include_bytes!` from generated `.rgba` files.
- `thread_local!` stores the `TrayIcon` so handlers can update the picture without crossing trait bounds.
- Left click toggles engine-enabled state.
- Double-click suppresses the immediate follow-up up-event so toggle does not flip twice.
- Right-click opens a menu with hotkey recording, double hotkey recording, and quit.
- Quit posts `WM_QUIT` to the tray thread and waits until the worker handle finishes.
- Reload asks the tray to quit before restarting the listener, preventing a zombie icon.

```mermaid
sequenceDiagram
    participant User as "User"
    participant Tray as "Tray thread"
    participant Icon as "tray-icon crate"
    participant Engine as "Engine"
    participant Win as "Windows message loop"
    participant Record as "Record subprocess"

    User->>Icon: "Left click"
    Icon->>Tray: "TrayIconEvent::Click"
    Tray->>Engine: "toggle is_enabled()"
    Engine-->>Tray: "next enabled state"
    Tray->>Icon: "update icon and tooltip"

    User->>Icon: "Right-click menu item"
    Icon->>Tray: "MenuEvent"
    alt "Quit"
        Tray->>Win: "PostThreadMessageW WM_QUIT"
        Win-->>Tray: "GetMessageW returns <= 0"
        Tray->>Tray: "Drop icon, stop listener, exit"
    else "Record hotkey"
        Tray->>Record: "Start cmd.exe with --set-hotkey"
        Record-->>Tray: "Save config and return"
    end
```

**Diagram sources**
- [tray.rs:101-241](file://crates/app/src/tray.rs#L101-L241)
- [tray.rs:241-327](file://crates/app/src/tray.rs#L241-L327)

Common pitfalls documented by the code include:

- Two clicks arriving within the same message queue cycle.
- `SendMessage` processing happening inside `GetMessageW` without returning to it.
- `PostThreadMessageW` requiring the correct thread id and working only for that thread.
- Deleting the icon after the window loop ends, so stale shell notifications do not remain visible.
- Forgetting that `TrayIconEvent::set_event_handler` is process-wide.

**Section sources**
- [tray.rs:1-101](file://crates/app/src/tray.rs#L1-L101)
- [tray.rs:101-201](file://crates/app/src/tray.rs#L101-L201)
- [tray.rs:201-327](file://crates/app/src/tray.rs#L201-L327)

### Launcher script behavior

`switch.bat` is the intended entry surface for daily use. It performs:

1. Set UTF-8 code page.
2. Discover the binary:
   - `app\switch.exe`
   - `target\release\switch.exe`
   - `target\debug\switch.exe`
3. Query actual config path through `switch.exe --print-config`.
4. Query log path through `switch.exe --print-log`.
5. Choose Notepad++ first, falling back to regular Notepad.
6. Either run a direct menu item or show the numbered menu.
7. Kill existing listeners before starting a new listener.
8. Use `start /wait` for interactive modes so the menu remains usable.
9. Launch editors by passing discovered paths instead of hardcoding filenames.

```mermaid
flowchart TD
    START(["Batch file starts"]) --> CODEPAGE["Set UTF-8 code page"]
    CODEPAGE --> FIND["Find switch.exe"]
    FIND --> FOUND{"Binary found?"}
    FOUND -->|"No"| ERROR["Show build instruction and pause"]
    FOUND -->|"Yes"| CFG["Run --print-config"]
    CFG --> LOG["Run --print-log"]
    EDITOR["Select editor"] --> MODE{"Direct index or menu?"}
    MODE -->|"1"| KILL["taskkill switch.exe"]
    KILL --> LISTEN["Start listener"]
    MODE -->|"2/3"| RECORD["start /wait --set-hotkey/--set-double-hotkey"]
    MODE -->|"4"| SELFTEST["start /wait --selftest"]
    MODE -->|"5/6"| EDIT["Open config or log"]
    MODE -->|"0"| EXIT["Exit"]
    LISTEN --> AFTER["After section"]
    RECORD --> AFTER
    SELFTEST --> AFTER
    EDIT --> AFTER
    AFTER --> PROMPT{"Direct mode?"}
    PROMPT -->|"No"| MENU["Show menu again"]
    PROMPT -->|"Yes"| EXIT
```

The most important operational rule is that stale listeners are killed before starting a new listener. This prevents duplicate actions caused by multiple processes both owning input hooks.

**Section sources**
- [switch.bat:1-142](file://switch.bat#L1-L142)

### Stub proof-of-hook program

`stub.exe` verifies that a hotkey actually invoked an action and delivered the expected environment context.

It supports:

- `--log <path>`
- `--popup`
- `--note <text>`
- `--help`
- trailing positional text appended to the note.

Environment variables read:

| Variable | Meaning |
|---|---|
| `QEX_RULE` | Rule context passed by the action caller. |
| `QEX_SPEC` | Spec passed by the action caller. |
| `QEX_KEYS` | Key identifiers passed by the action caller. |
| `QEX_AT_MS` | Timestamp or time-related context for the trigger. |

On Windows, `--popup` shows a `MessageBoxW` confirmation titled with the hotkey-worked status. The popup is useful for confirming that the hook chain reaches the action process, even when nothing obvious happens in the host application.

**Section sources**
- [stub main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)

### Tray icon generation

`tools/make-tray-icons.py` draws two states and writes exactly sized RGBA buffers:

- `tray-on.rgba`
- `tray-off.rgba`

Both are 32×32 pixels. Every pixel has alpha 255, because older conversion paths interpret half-transparent masks incorrectly. The generator also saves enlarged preview PNGs into `.sandbox`.

Design constraints enforced by the generator:

- Background is opaque.
- Arrow colors distinguish “enabled” and “paused”.
- Paused state adds a diagonal slash created by a background-colored groove followed by a red line.
- Supersampling is drawn at 4× size and reduced with LANCZOS.
- Preview images use NEAREST so visual inspection matches the actual embedded bytes.

**Section sources**
- [make-tray-icons.py:1-97](file://tools/make-tray-icons.py#L1-L97)

## Dependency Analysis

```mermaid
graph TB
    SUBAPP["switch-app binary"]
    CORE["switch-core"]
    WIN["switch-win"]
    TRAYICON["tray-icon"]
    WINDOWS_API["windows crate"]
    STUB["switch-stub"]

    SUBAPP --> CORE
    SUBAPP --> WIN
    SUBAPP --> TRAYICON
    SUBAPP --> WINDOWS_API
    SUBAPP --> STUB
    STUB --> CORE
    WIN --> WINDOWS_API
```

The application binary depends on:

- `switch-core` for configuration, engine, journal, input traits, hotkey tokens, and recode pipeline.
- `switch-win` for console helpers, IPC, instance locking, hook pumping, focus detection, clipboard, and synthetic injection.
- `tray-icon` for cross-crate tray abstraction.
- `windows` for Windows message API used by IPC and the tray quit path.
- `stub`, which depends only on `switch-core`.

There are no cyclic dependency edges among crates: `app` and `stub` both depend on `core`, while `win` provides Windows capabilities consumed by `app`.

**Diagram sources**
- [app Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [stub Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)

**Section sources**
- [app Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [stub Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)

## Performance Considerations

The hotkey path is explicitly designed to keep the hook callback fast. The handler:

1. Locks the engine.
2. Evaluates the key.
3. Immediately drops the lock.
4. Optionally checks focused window.
5. Queues a task.
6. Returns.

Long operations such as clipboard inspection, synthetic typing, action spawning, and logging occur in a separate worker thread or after the hook callback returns. Clipboard copy and paste operations use right-side modifiers specifically so that the left modifier held by the user’s physical hotkey is not disturbed by a synthetic key-up.

The recode pipeline waits for physical hotkey keys to release before synthetic Ctrl+C. If keys remain held past the timeout, it attempts synthetic key-up so the next injection does not inherit leftover modifier state.

Recording and spy modes avoid busy-waiting by using `recv_timeout` over the event channel and an overall `WAIT_TIMEOUT_MS` bound.

## Troubleshooting Guide

| Symptom | Likely cause | Recommended check |
|---|---|---|
| Exit immediately after parsing | Invalid or incomplete flag | Re-run the command and read the printed usage line. Verify that `--signal` has exactly one supported value. |
| No listener started | Another instance holds the lock | Use `switch.bat` item 1; it calls `taskkill /IM switch.exe /F` before starting. |
| Double action on one press | Multiple listeners alive | Kill all prior instances and restart. |
| Tray icon missing | Tray spawn failed or image broken | Check the journal for a tray error. Regenerate icons with `tools/make-tray-icons.py`. |
| Toggle has no effect | Engine lock poisoned or icon thread ended | Inspect journal for engine unavailable and tray error entries. |
| Hotkey recorded unexpectedly late | Long initial silence | Remember that completion normally happens immediately after the last held key is released, not after a fixed post-release delay. |
| Modifier-only hotkey triggers too often | Modifier-only `hotkey` rule | Use `hint` behavior awareness or choose `double_hotkey` for pure-modifier combinations. |
| Spy keys see nothing | Listener is already consuming | Stop the consumer or inspect hook order; spy mode does not consume. |
| Selftest appears silent | Synthetic input filtered by default | In selftest, `ignore_injected` is disabled by the run logic, but custom actions may still be absent or disabled. |
| Reload had no effect | No listener, IPC window not found, or takeover route pending | Read stdout/stderr; reload sends a restart request, not a zero-downtime merge. |
| Icon is alive, nothing is recoded | Worker thread died and the restart ceiling (2 per 600 s) is used up | Grep the journal for "worker: поднимаю новую копию" and "worker: перезапусков подряд уже 2/2", then start the listener by hand. |
| Recoding works for two presses and stops | Same as above, caught mid-chain | The refusal line says how many restarts the chain already spent; `--restarts` is a service key and is not meant to be typed by hand. |
| Edit button opened wrong file | Hardcoded filename assumption | Use the binary’s `--print-config` and `--print-log` paths. |
| Orphaned listener after crash | Window/message loop did not clean up | Run the kill-and-start sequence from `switch.bat`. |

Common root causes are missing arguments, incompatible flag combinations, stale listeners, and tray failures that prevent the user from cleanly stopping the listener. Wherever possible, rely on the binary’s own discovery and diagnostic flags rather than reconstructing config or log paths by hand.

**Section sources**
- [main.rs:125-219](file://crates/app/src/main.rs#L125-L219)
- [main.rs:314-590](file://crates/app/src/main.rs#L314-L590)
- [tray.rs:101-261](file://crates/app/src/tray.rs#L101-L261)
- [switch.bat:1-142](file://switch.bat#L1-L142)
- [make-tray-icons.py:1-97](file://tools/make-tray-icons.py#L1-L97)

## Conclusion

The `switch-app` binary is the central operational surface of the Switch system. It combines argument-driven diagnostics, a single-instance listener, clipboard recoding, action execution, interactive hotkey recording, and a tray-based control surface. Its strongest safety properties come from:

- Early, explicit exits for diagnostic flags.
- Strict option validation.
- Single-instance ownership.
- Fast hook handling with deferred long-running work.
- Process-level reload instead of fragile partial reload.
- Batch scripting that discovers real paths and removes old listeners.

For users, the safest workflow is:

1. Launch `switch.bat`.
2. Use recorded items 2 or 3 to capture hotkeys.
3. Use item 1 for normal listening.
4. Use item 4 to verify a hotkey reaches the listener.
5. Inspect the journal through item 6.
6. Remove stale listeners through the batch script rather than manually searching for stray processes.

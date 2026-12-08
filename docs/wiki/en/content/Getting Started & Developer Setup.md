# Getting Started & Developer Setup

<cite>
**Referenced Files in This Document **
- [switch.bat](file://switch.bat)
- [Cargo.toml](file://Cargo.toml)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
- [crates/core/src/record.rs](file://crates/core/src/record.rs)
- [crates/core/src/config.rs](file://crates/core/src/config.rs)
- [crates/stub/src/main.rs](file://crates/stub/src/main.rs)
- [crates/app/Cargo.toml](file://crates/app/Cargo.toml)
- [crates/core/Cargo.toml](file://crates/core/Cargo.toml)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
</cite>

## Table of Contents
1. [Introduction](#introduction)
2. [Prerequisites](#prerequisites)
3. [Project Structure](#project-structure)
4. [Installation and First Run](#installation-and-first-run)
5. [The Seven Menu Options Walkthrough](#the-seven-menu-options-walkthrough)
6. [Config File Locations](#config-file-locations)
7. [How the Batch Wrapper Queries Paths Programmatically](#how-the-batch-wrapper-queries-paths-programmatically)
8. [Minimal config.json Reference](#minimal-configjson-reference)
9. [End-to-End Scenario: Record, Trigger, Verify, Double-Tap](#end-to-end-scenario-record-trigger-verify-double-tap)
10. [Troubleshooting Guide](#troubleshooting-guide)
11. [Architecture Overview](#architecture-overview)
12. [Conclusion](#conclusion)

## Introduction
QEX Switch is a Windows hotkey engine that listens for keyboard combinations, optionally consumes them so they never reach applications, and then runs an external action (typically a helper program). It ships as a Rust workspace with five crates: `core` (config, rules, journal, the recorder logic, the clipboard contract), `win` (Windows input hooks, injection, clipboard implementation, IPC, instance guard, console), `app` (CLI + listener + tray, binary `switch`), `stub` (a tiny example target action), and `ui` (the Tauri settings window, binary `switch-ui`). This document gets you from a bare machine to a working hotkey using the supplied `switch.bat` menu.

[No sources needed since this section summarizes without analyzing specific files]

## Prerequisites
- **Operating system**: Windows 10 or later. Low-level keyboard hooks require Windows desktop APIs available on these versions.
- **Rust toolchain**: The `rustc` compiler and `cargo` must support Rust edition 2024, because the workspace declares `edition = "2024"`. Install via `rustup` if needed.
- **Build tool**: `cargo` from the same toolchain is used for the single build command.
- **A text editor**: Notepad++ is preferred by `switch.bat`, with automatic fallback to Notepad.

Edition 2024 matters because it affects which language features the crate set can compile against; older compilers will refuse the workspace root.

**Section sources**
- [Cargo.toml:18-20](file://Cargo.toml#L18-L20)

## Project Structure
The repository is a Cargo workspace whose members are declared centrally. The `app` crate compiles into the executable named `switch`; the `win` crate provides the Windows-specific hooks and clipboard layer; `core` holds configuration and the matching engine; `stub` is the default action target.

```mermaid
graph TB
    subgraph "Workspace Root"
        WT["Cargo.toml<br/>workspace + edition 2024"]
        SB["switch.bat<br/>menu + binary discovery"]
    end

    subgraph "crates"
        APP["crates/app<br/>switch.exe entry point + record"]
        CORE["crates/core<br/>config, engine, hotkey, journal"]
        WIN["crates/win<br/>hooks, clipboard, IPC, tray"]
        STUB["crates/stub<br/>stub.exe action target"]
    end

    WT --> APP
    WT --> CORE
    WT --> WIN
    WT --> STUB
    APP --> CORE
    APP --> WIN
    CORE --> WIN
    WIN --> CORE
```

**Diagram sources **
- [Cargo.toml:1-20](file://Cargo.toml#L1-L20)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)

Key facts derived from the manifest files:
- `crates/app` produces the binary named `switch` from `src/main.rs` (`[[bin]] name = "switch"`).
- All crates inherit `version.workspace` and `edition.workspace`, where the workspace sets edition `2024`.
- `switch-win` depends on the pre-release `windows` crate enabled with a focused feature set (input, windows/messaging, memory, COM, console, filesystem).
- `switch-app` additionally pulls in `chrono`, `serde_json`, and the `tray-icon` crate for tray integration on Windows.

**Section sources**
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [Cargo.toml:18-78](file://Cargo.toml#L18-L78)

## Installation and First Run
Follow these exact steps. They mirror the logic described inside the batch wrapper and the application's own CLI parsing.

1. Open **Command Prompt** or PowerShell in the repository root (the folder containing `switch.bat`).
2. Build the listener and its debug action in release mode:
   ```
   cargo build --release
   ```
   This compiles `switch-core`, `switch-win`, `switch-app` (producing `switch.exe`), and `crates/stub` (producing `stub.exe`). The Tauri settings window is intentionally outside `default-members`; build it with a separate invocation, `cargo build --release -p switch-ui`. The trap is not limited to `--workspace`: any single invocation that pulls `switch-ui` in beside `switch-app` unifies the features the same way. Measured 2026-12-08: `cargo build --release -p switch-app -p switch-ui -p switch-stub` produces a `switch.exe` that exits with `0xC0000139` in 0.04 s without writing a single journal line, while the same three packages built through three separate invocations produce a working listener.
   Do not use a single `cargo build --workspace --release`: Cargo unifies the `windows` crate features of all packages in one invocation, `switch.exe` gains an import of `TaskDialogIndirect` from comctl32 v6, and the listener dies in the loader with `0xC0000139` (STATUS_ENTRYPOINT_NOT_FOUND) without writing a single journal line. Measured on the development machine: `-p switch-app -p switch-stub` produces a listener that starts, the unified `--workspace` build of the same commit produces one that does not.
3. Launch the interactive menu:
   ```
   switch.bat
   ```

What happens at launch, in order:
- `switch.bat` resolves its own directory into `%ROOT%` and searches for `switch.exe` in three locations, stopping at the first match: `%ROOT%app\switch.exe`, `%ROOT%target\release\switch.exe`, `%ROOT%target\debug\switch.exe`. This order lets you keep a portable `app` folder separate from cargo output.
- If none is found, it prints a Russian-language error telling you to run `cargo build --release -p switch-app -p switch-stub` (and `-p switch-ui` separately for the settings window) and why one `--workspace --release` invocation is not enough, pauses, and exits non-zero.
- It then calls the built executable with `--print-config` and captures the first stdout line as the config path. If the program returns nothing, it warns and exits.
- It calls `--print-log` similarly; if that fails it falls back to `<root>/switch.log`.
- It locates Notepad++ under `ProgramFiles(x86)`, then `ProgramFiles`, and finally falls back to the shell command `notepad.exe`.
- Finally it shows the menu and waits for your choice.

Because the executable is compiled as a GUI subsystem process (`windows_subsystem = "windows"`), interactive menu items are started with `start "" /wait`, and the child process attaches a console itself on startup (`switch_win::console::prepare_stdio()`), so the recorder's prompts are visible.

```mermaid
flowchart TD
    Start(["Run switch.bat"]) --> ResolveRoot["Resolve %ROOT% to script directory"]
    ResolveRoot --> FindExe{"Find switch.exe?"}
    FindExe -->|Yes| QueryPaths["Query --print-config and --print-log"]
    FindExe -->|No| NotFound["Print build instruction, pause, exit 1"]
    QueryPaths --> LocateNPP["Locate Notepad++ else notepad"]
    LocateNPP --> ShowMenu["Show 7-option menu"]
    ShowMenu --> Choice{"User selection"}
    Choice -->|1/7| Listen["Kill existing listeners, start listener"]
    Choice -->|2| SetHotkey["Start --set-hotkey"]
    Choice -->|3| SetDouble["Start --set-double-hotkey"]
    Choice -->|4| Selftest["Prompt combo+count, run --selftest"]
    Choice -->|5| OpenCfg["Open config.json in NPP/notepad"]
    Choice -->|6| OpenLog["Open log file in NPP/notepad"]
    Choice -->|0| Exit(["Exit"])
```

**Diagram sources **
- [switch.bat:1-142](file://switch.bat#L1-L142)
- [main.rs:164-186](file://crates/app/src/main.rs#L164-L186)

**Section sources**
- [switch.bat:9-77](file://switch.bat#L9-L77)
- [main.rs:147-154](file://crates/app/src/main.rs#L147-L154)

## The Seven Menu Options Walkthrough
Each option below corresponds to a branch inside `switch.bat`. Option 7 differs only by prefixing `--consume` to the listener invocation.

### Option 1 — Listen to keys
Kills any already-running `switch.exe` instances, starts the listener, and reports when it stops. The listener installs low-level hooks and runs the engine with the settings from the file. Use this when you want to verify that key events actually reach other applications: the process has no window of its own, and a single combination fires on the release of the whole chord, so by that moment its presses have already reached the applications.

### Option 2 — Record hotkey
Launches `--set-hotkey` in a waitable child process. During recording you press your combination; `Backspace` rolls back the last key, `Esc` cancels, and releasing the last key commits it. On success the new `hotkey` value is written into the config file alongside the executable.

### Option 3 — Record double-hotkey
Same interaction model as option 2, but writes the `double_hotkey` field instead. Only one key is expected — pressing it twice within the configured window triggers the double rule.

### Option 4 — Self-test: send a combo back
Prompts for a combination (empty = use the config's hotkey) and how many times to send it (default 2). It then invokes `--selftest "<combo>" --count "<times>"`. Inside the app, if `--selftest` was given, it injects synthetic keystrokes itself and simultaneously starts listening, so you see whether the listener detects its own input. Note that during self-test `ignore_injected` is temporarily disabled, otherwise synthetic `SendInput` events would be dropped immediately. A caveat from the 2026-12-08 audit (item 1.4): `--selftest` displaces a live listener (it sends `Takeover`) and leaves nobody behind after the injector exits — hotkeys stop working until the listener is started again via menu option 1.

### Option 5 — Open config in Notepad++ / Notepad
Resolves the previously queried config path and opens it with Notepad++. Falls back to plain Notepad if Notepad++ is absent.

### Option 6 — Open log
Resolves the previously queried log path and opens it with the same editor chain as option 5.

### Option 7 — Listen with hidden firing (--consume)
Equivalent to option 1 but passes `--consume`, which sets `consume = true` on every rule in memory for this session without editing the file. What changes today is the double rule and the Caps tap: their hidden press is swallowed and never reaches applications above the listener. A single combination still decides on the release of the whole chord, so there is nothing left to hide, and the listener logs it as `consume=нет (решение на отпускании)`. Before starting, the wrapper kills any previous listener so two listeners do not both claim the keys.

```mermaid
flowchart TD
    Sel{"SEL = ?"} -->|1| Kill["taskkill /IM switch.exe /F"]
    Kill --> Listen1["start --wait switch.exe"]
    Sel -->|7| SetConsume["HIDE = --consume"]
    SetConsume --> Listen2["start --wait switch.exe --consume"]
    Sel -->|2| SHK["start --wait switch.exe --set-hotkey"]
    Sel -->|3| SDHK["start --wait switch.exe --set-double-hotkey"]
    Sel -->|4| ST["prompt combo+count -> --selftest ..."]
    Sel -->|5| OC["open CFG% in notepad++ / notepad"]
    Sel -->|6| OL["open LOG% in notepad++ / notepad"]
    Sel -->|0| Q(["exit"])
```

**Diagram sources **
- [switch.bat:70-118](file://switch.bat#L70-L118)

**Section sources**
- [switch.bat:45-118](file://switch.bat#L45-L118)

## Config File Locations
The configuration file is always resolved relative to the running executable, never relative to the current working directory. The search order is:

1. Explicit path passed via `--config <path>` (from `Options.config`).
2. `config.json` in the same directory as the executable, obtained through `std::env::current_exe()` then `parent()`.
3. `./config.json` (the current directory).

If no file exists, the loader creates it in place and logs that it was generated from defaults. Because the config lives beside the binary, packaging or relocating the whole folder keeps settings intact across machines.

The log filename comes from `config.log_file` (defaults to `switch.log`). The batch wrapper asks the program for this path rather than guessing, so a user who renames the log keeps the menu pointing at the right file. Relative log names are resolved against the directory of the resolved config path; absolute names are used verbatim.

| Setting | Field | Default | Purpose |
|---|---|---|---|
| Hotkey combo | `hotkey` | `ctrl+shift` | Primary rule |
| Double-tap combo | `double_hotkey` | `shift` | Second rule |
| Double-tap window | `double_press_window_ms` | `350` | Gap allowed between two taps |
| Consume keys | `consume_hotkey` | `true` | Hide presses from apps |
| Ignore synthetic | `ignore_injected` | `true` | Skip SendInput-generated events |
| Log file name | `log_file` | `switch.log` | Journal filename, relative to config dir |
| Action program | `action.program` | `stub.exe` | Executable launched on trigger |
| Action args | `action.args` | `["--log","stub.log"]` | Arguments forwarded to the action |

**Section sources**
- [crates/core/src/config.rs:39-124](file://crates/core/src/config.rs#L39-L124)
- [crates/core/src/config.rs:171-227](file://crates/core/src/config.rs#L171-L227)
- [main.rs:175-186](file://crates/app/src/main.rs#L175-L186)

## How the Batch Wrapper Queries Paths Programmatically
Rather than concatenating paths from `%~dp0`, the wrapper executes the built binary and reads its standard output. This guarantees the wrapper and the app agree on what counts as "the config".

The relevant flow is:

1. `set "CFG="` then a `for /f` loop runs `"path_to_switch.exe" --print-config` and captures each line into `%CFG%`.
2. If `%CFG%` remains unset, the wrapper warns "программа не вернула путь к конфигу" and exits.
3. A second `for /f` loop runs `--print-log`. If it fails, `%LOG%` falls back to `%ROOT%switch.log`.
4. These variables are displayed at the top of the menu and fed to options 5 and 6.

On the application side, `parse_args` recognizes the flags `--print-config` and `--print-log` (stored as the `print_config` and `print_log` fields of `Options`, set by the `printconfig`/`printlog` arms of `parse_args`). When set, `main` short-circuits before loading or opening anything: it prints `config::locate(opts.config.as_deref())` or `config::log_path(opts.config.as_deref())` and returns `ExitCode::SUCCESS`. This means the wrapper performs zero disk parsing of its own.

```mermaid
sequenceDiagram
    participant User as "User"
    participant BAT as "switch.bat"
    participant EXE as "switch.exe"
    participant CFG as "config.rs locate/log_path"

    User->>BAT: switch.bat
    BAT->>EXE: "--print-config"
    EXE->>CFG: locate(config=None)
    CFG-->>EXE: PathBuf
    EXE-->>BAT: stdout line = config path
    BAT->>EXE: "--print-log"
    EXE->>CFG: log_path(config=None)
    CFG-->>EXE: PathBuf
    EXE-->>BAT: stdout line = log path
    BAT->>User: show menu with paths
```

**Diagram sources **
- [switch.bat:27-39](file://switch.bat#L27-L39)
- [main.rs:164-186](file://crates/app/src/main.rs#L164-L186)
- [crates/core/src/config.rs:171-227](file://crates/core/src/config.rs#L171-L227)

**Section sources**
- [switch.bat:27-39](file://switch.bat#L27-L39)
- [main.rs:1881-1892](file://crates/app/src/main.rs#L1881-L1892)
- [crates/core/src/config.rs:171-227](file://crates/core/src/config.rs#L171-L227)

## Minimal config.json Reference
You do not need to edit a file manually on first use — options 2 and 3 create entries for you. But if you prefer to hand-edit or auto-generate a minimal configuration, the following fields are the smallest useful subset.

- `hotkey` — primary combination, e.g. `"ctrl+shift"`.
- `double_hotkey` — repeated single-key rule, e.g. `"shift"`.
- `consume_hotkey` — whether to hide the press from applications (default `true`).
- `ignore_injected` — ignore synthetic `SendInput` events from this app (default `true`).
- `action` — object with `program` (e.g. `"stub.exe"`) and optional `args`/`env`.

When `double_action` is omitted, the same `action` handles the double-tap. Both `action` and `double_action` accept `program`, `args`, and `env`. Unknown fields are rejected because the struct derives `deny_unknown_fields`.

For the quick scenario you can point `action.program` at the shipped `stub.exe`; its default args include `--log stub.log`, which writes one line per invocation plus printing to stdout, and optionally a popup.

| Field | Type | Required | Notes |
|---|---|---|---|
| `hotkey` | string | yes (at least one rule required) | Parsed into `Spec` |
| `double_hotkey` | string | no | Empty string disables the rule |
| `consume_hotkey` | boolean | no | Default `true` |
| `ignore_injected` | boolean | no | Default `true` |
| `action` | object | yes | Must have `program` |
| `action.program` | string | yes | Resolved relative to exe |
| `action.args` | array of string | no | Forwarded to the process |
| `action.env` | map | no | Process environment pairs |
| `double_action` | object | no | Overrides action for double-tap |
| `double_press_window_ms` | number | no | Default 350 |
| `log_file` | string | no | Default `switch.log` |

**Section sources**
- [crates/core/src/config.rs:28-124](file://crates/core/src/config.rs#L28-L124)
- [crates/stub/src/main.rs:11-57](file://crates/stub/src/main.rs#L11-L57)

## End-to-End Scenario: Record, Trigger, Verify, Double-Tap
This sequence uses only the `switch.bat` menu. Do not edit `config.json` manually.

1. Build once: `cargo build --release`, plus `cargo build --release -p switch-ui` if you want the settings window, then run `switch.bat`.
2. Choose **option 2** and press `Ctrl+Shift` while holding it, then release. The recorder prints the resulting spec and writes it as `hotkey`.
3. Choose **option 4** to self-test. Press Enter to reuse the just-recorded hotkey, and confirm the count. You should see the listener detect the injected keystroke (synthetic input detection is temporarily disabled inside `--selftest`), and `stub.exe` should appear in your task list briefly.
4. Select some text in any application, then press the recorded hotkey. If `consume_hotkey` is `true`, the key does not reach the active window; otherwise it does. Confirm that whatever `action` points at ran — with the default `stub.exe`, a `stub.log` line appears.
5. Now trigger the double-tap flow: choose **option 3**, record `Shift` (or whatever key you like), then double-tap it quickly. The engine compares the gap against `double_press_window_ms`; within the window it fires the double rule and runs `double_action` (or `action` if `double_action` is absent).

A helpful diagnostic trick: after changing `consume_hotkey` between `true` and `false`, restart the listener (options 1 or 7) so the engine reloads the rule state. The app supports a `Reload` signal over IPC, which shuts down the current listener and re-launches it with the updated config.

**Section sources**
- [crates/core/src/record.rs:1-24](file://crates/core/src/record.rs#L1-L24)
- [crates/core/src/config.rs:96-124](file://crates/core/src/config.rs#L96-L124)
- [main.rs:1510-1612](file://crates/app/src/main.rs#L1510-L1612)
- [main.rs:793-799](file://crates/app/src/main.rs#L793-L799)

## Troubleshooting Guide

### Binary not found
**Symptom**: `switch.bat` prints `Бинарник switch.exe не найден. Соберите: cargo build --release -p switch-app -p switch-stub` and pauses.  
**Cause**: None of the three searched locations contained `switch.exe`.  
**Fix**: Run the build command from the repository root so `target/release/switch.exe` (or `target/debug/`) is created, then rerun `switch.bat`.

### Config path missing
**Symptom**: `Программа не вернула путь к конфигу` or `нет ни одного правила: задайте hotkey или double_hotkey в конфиге`.  
**Cause**: `--print-config` returned nothing, or the config lacks usable rules.  
**Fix**: Run option 2 or 3 first to populate `hotkey`/`double_hotkey`. Remember the config lives next to the executable, not in the source tree. If you want the program to create defaults, use `--init`, which prints the chosen path on stdout and any warnings on stderr.

### Permission problems with low-level hooks
**Symptom**: Listener starts but never receives events, or it reports a hook/backend failure.  
**Cause**: Installing a low-level keyboard hook requires sufficient privileges. Running from an elevated vs. non-elevated shell, or sandboxed terminal emulators, can change availability.  
**Fix**: Run the terminal as Administrator if hooks fail, or run `switch.bat` from a regular elevated prompt. Check the log for the actual backend error line printed by the app.

### Stuck listeners requiring task restart
**Symptom**: Two listeners seem active, or a listener appears unresponsive.  
**Cause**: Exactly one listener may hold the instance mutex; if a previous process died leaving it behind, or if two were started inadvertently, behavior becomes unpredictable. The menu's listener options explicitly call `taskkill /IM switch.exe /F` before starting, so choose 1 or 7 to reset the state. To force a full stop outside the menu, kill `switch.exe` from Task Manager.

### Self-test appears silent
**Symptom**: `--selftest` seems to do nothing.  
**Cause**: By design `ignore_injected` is temporarily disabled only when `--selftest` is present, so synthetic events become visible. If a rule is absent or malformed, nothing matches.  
**Fix**: Verify a rule exists (option 4 prompts using the config's hotkey), then retry.

### Clipboard confusion
**Symptom**: You expect the clipboard to change but it does not.  
**Cause**: Clipboard operations happen after the hook match and may race with the foreground app's read. The engine waits a configurable settle time (`--settle-ms`, default 150 ms) before reading the backup buffer, precisely to avoid racing ahead of the target app.

### Log file not where you expected
**Symptom**: `switch.log` is nowhere to be found.  
**Cause**: `log_file` can be absolute or relative to the config directory, and relative names are joined against the config's parent.  
**Fix**: Ask the program directly — option 6 prints the resolved log path using `--print-log`, exactly as the menu uses it internally.

**Section sources**
- [switch.bat:9-39](file://switch.bat#L9-L39)
- [main.rs:381-440](file://crates/app/src/main.rs#L381-L440)
- [crates/core/src/config.rs:210-227](file://crates/core/src/config.rs#L210-L227)

## Architecture Overview
The runtime splits naturally into four cooperating parts: the Windows backend (hooks, injection, IPC, instance guard, console, window helpers), the core engine (rules, hotkey spec, recorder, clipboard pipeline, journal), the application entrypoint (argument parsing, modes, single-instance guard, tray), and the stub target.

```mermaid
graph TB
    subgraph "Process: switch.exe"
        MAIN["main.rs<br/>parse_args, main, run"]
        RECORD["record.rs<br/>interactive recorder"]
        ENGINE["engine.rs<br/>rule matching, Fire, RuleKind"]
        CONFIG["config.rs<br/>locate, load, log_path"]
        JOURNAL["journal.rs<br/>append-only log"]
        IPC["ipc.rs (in win)<br/>Reload/Takeover signals"]
    end

    subgraph "Windows Backend (switch-win)"
        HOOK["hook.rs<br/>low-level keyboard hook"]
        INPUT["input.rs<br/>InputBackend trait"]
        CLIP["clipboard.rs<br/>backup, Peek"]
        FOCUS["focus.rs<br/>foreground window"]
        INST["instance.rs<br/>singleton mutex"]
        VK["vk.rs<br/>virtual-key translation"]
        WI["window.rs<br/>window ops"]
    end

    subgraph "External"
        STUB["stub.exe<br/>action target"]
        CFG["config.json"]
        LOG["switch.log"]
    end

    MAIN --> ENGINE
    MAIN --> RECORD
    MAIN --> CONFIG
    MAIN --> JOURNAL
    MAIN --> INST
    MAIN --> IPC
    ENGINE --> CONFIG
    ENGINE --> JOURNAL
    ENGINE --> CLIP
    HOOK --> INPUT
    INPUT --> ENGINE
    INST --> MAIN
    IPC --> MAIN
    ENGINE --> STUB
    CONFIG --> CFG
    JOURNAL --> LOG
```

**Diagram sources **
- [main.rs:8-40](file://crates/app/src/main.rs#L8-L40)
- [crates/core/src/record.rs:1-24](file://crates/core/src/record.rs#L1-L24)
- [crates/core/src/config.rs:171-237](file://crates/core/src/config.rs#L171-L237)
- [crates/stub/src/main.rs:1-37](file://crates/stub/src/main.rs#L1-L37)

A few important design details worth noting up front:
- The binary is marked as a GUI subsystem process, so no console appears when double-clicked. Standard streams are prepared at startup so `println!` works from both a console parent (`switch.bat`) and detached launch (`NUL`).
- `run()` keeps a single listener through the named mutex `switch_win::instance::LISTENER` (`Local\QEX.Switch.listener`); if the name is already taken, the new instance displaces the running one instead of exiting. Rules are loaded eagerly, and `--consume` mutates the in-memory rules without touching the file.
- `--selftest` is special-cased: it injects the combination and turns `ignore_injected` off for the run, so its own synthetic events stay visible and the hook-to-engine path is validated end to end.
- On Windows, a global `RESTART` flag combined with `restart_self` allows a clean reload: the old process shuts down IPC and tray, then spawns a copy of itself with the same arguments, releasing the mutex in between.

**Section sources**
- [main.rs:1-14](file://crates/app/src/main.rs#L1-L14)
- [main.rs:42-48](file://crates/app/src/main.rs#L42-L48)
- [crates/core/src/record.rs:622-636](file://crates/core/src/record.rs#L622-L636)

## Conclusion
You now have everything needed to install, build, and operate QEX Switch: a Rust 2024 toolchain, `cargo build --release` (plus `-p switch-ui` for the settings window), and `switch.bat`. The batch wrapper discovers the binary in `app\`, then `target\release`, then `target\debug`; it asks the program for config and log paths via `--print-config` and `--print-log`; and it wires all seven modes — listen, record hotkey, record double-hotkey, self-test, open config, open log, and consume-listen. With a minimal `config.json` pointing `action.program` at `stub.exe`, you can record a hotkey, trigger it over selected text, verify the action ran, and then exercise the double-tap flow. When things go sideways, consult the troubleshooting table above focusing on privilege, permissions, and stale listeners.

[No sources needed since this section summarizes without analyzing specific files]

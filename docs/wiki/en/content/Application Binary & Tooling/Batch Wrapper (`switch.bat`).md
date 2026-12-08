# Batch Wrapper (`switch.bat`)

<cite>
**Referenced Files in This Document**
- [switch.bat](file://switch.bat)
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

## Introduction
`switch.bat` is a single-console launcher and interactive menu for `switch.exe`, the Windows GUI-process hotkey listener and action runner implemented in Rust. The batch file:
- Locates the built or permanent executable.
- Asks the running binary where its configuration and journal live by using `--print-config` and `--print-log`.
- Resolves an editor so the user can open those files.
- Presents a numeric menu with one-click listener, recorder, self-test, autostart switch, and exit behavior.
- Supports non-interactive scripted calls through a single positional parameter.

The documentation explains discovery order, path stability, parameterized launch mode, the kill-before-listen step, why every child process is launched with `start "" /wait "..."`, the effect of the `--print-config` and `--print-log` switches, the updated help output, and the pitfalls of encoding, orphaned listeners, and `pause`.

## Project Structure
At the repository root there is the wrapper script next to the Rust workspace.

```mermaid
graph TB
    Root["Repository Root"]
    BAT["switch.bat"]
    Crates["crates/"]
    App["crates/app<br/>src/main.rs"]
    Core["crates/core<br/>config / engine / journal"]
    Win["crates/win<br/>Windows bindings"]

    Root --> BAT
    Root --> Crates
    Crates --> App
    Crates --> Core
    Crates --> Win
    BAT -->|"queries"| App
```

**Diagram sources**
- [switch.bat:1-142](file://switch.bat#L1-L142)
- [main.rs:1-2343](file://crates/app/src/main.rs#L1-L2343)

The wrapper does not contain hotkey, input, hook, action, clipboard, window, or instance logic; it delegates all behavior to `switch.exe`. It therefore stays small, stable, and independent from rebuild artifacts except for the discovered executable path.

**Section sources**
- [switch.bat:1-142](file://switch.bat#L1-L142)
- [main.rs:1-2343](file://crates/app/src/main.rs#L1-L2343)

## Core Components
The wrapper exposes four cooperating responsibilities.

| Responsibility | Mechanism | Why it is designed this way |
| --- | --- | --- |
| Executable discovery | `%ROOT%app\switch.exe`, then `target\release\switch.exe`, then `target\debug\switch.exe` | `%ROOT%app` survives `cargo clean`. Keeping the location constant means config and journal paths relative to the executable stay valid across rebuilds. |
| Config and log path resolution | Executes `--print-config` and `--print-log`; falls back to `%ROOT%switch.log` if no log path is returned | The real config path, `log_file` value, and action-relative paths are owned by the binary and the loaded config file, not by `switch.bat`. Asking the binary avoids guessing an incorrect file. Both switch names were added to the application CLI and documented in the program's own help text. |
| Editor resolution | `ProgramFiles(x86)\Notepad++\notepad++.exe`, then `ProgramFiles\Notepad++\notepad++.exe`, finally `notepad.exe` | Covers both 64-bit installation locations and guarantees an editor even when Notepad++ is absent. |
| Menu and modes | Numbered options `1`–`8` plus `0`; parameter `$1` bypasses the menu | The same entry point works interactively as a desktop shortcut and non-interactively as a script command. |

The following table maps numbered options to their runtime effects.

| Option | Behavior | Notes |
| --- | --- | --- |
| `1` | Start the hotkey listener. | A previous `switch.exe` instance is terminated first. |
| `2` | Record a new `hotkey`. | Runs `--set-hotkey` and returns after completion. The recording UI is supplied by the Tauri `switch-ui.exe` window; the console path remains available for `--set-hotkey` too. |
| `3` | Record a new `double_hotkey`. | Runs `--set-double-hotkey` and returns after completion. |
| `4` | Self-test: send a combination and report what the listener observed. | Uses configurable combo and invocation count. |
| `5` | Open the configuration file in the resolved editor. | Does not start the listener. |
| `6` | Open the current journal file in the resolved editor. | Does not start the listener. |
| `7` | Listen while hiding matched key events. | Equivalent to option `1` plus `--consume`. |
| `8` | Show, enable, or disable the logon autostart entry. | Prints `--autostart status`, then runs `--autostart on` or `--autostart off` according to the answer; Enter changes nothing. The batch file never reads or writes the registry itself: only `switch.exe` knows its own path and what a stale entry means. |
| `0` or Enter at the prompt | Exit immediately. | No extra confirmation beyond the displayed prompt text. |

**Section sources**
- [switch.bat:1-142](file://switch.bat#L1-L142)
- [main.rs:1941-2032](file://crates/app/src/main.rs#L1941-L2032)

## Architecture Overview
The batch wrapper is a thin orchestration layer. The executable owns configuration loading, journal management, input handling, hotkey recording, signal forwarding, self-test reporting, and tray/reload behavior. The application prepares standard streams through `switch_win::console::prepare_stdio` before parsing arguments, which lets the same binary work correctly whether it is invoked from the batch wrapper or double-clicked without a parent console.

```mermaid
flowchart TD
    Launch["User runs switch.bat"] --> Locate["Locate switch.exe under ROOT\\app or ROOT\\target"]
    Locate --> PrintCfg["Run --print-config"]
    Locate --> PrintLog["Run --print-log"]
    PrintCfg --> Editor["Resolve editor from ProgramFiles or notepad.exe"]
    PrintLog --> Editor
    Editor --> ParamCheck{"Is $1 provided?"}
    ParamCheck -->|No| Menu["Show numeric menu"]
    ParamCheck -->|Yes| ModeSel["Select mode from $1"]
    Menu --> ModeSel
    ModeSel --> KillOld["taskkill /IM switch.exe /F"]
    KillOld --> RunMode{"Selected mode"}
    RunMode -->|1| Listener["Start switch.exe listener"]
    RunMode -->|2| RecordHotkey["Start switch.exe --set-hotkey"]
    RunMode -->|3| RecordDouble["Start switch.exe --set-double-hotkey"]
    RunMode -->|4| SelfTest["Start switch.exe --selftest and --count"]
    RunMode -->|5| OpenCfg["Open config in editor"]
    RunMode -->|6| OpenLog["Open journal in editor"]
    RunMode -->|7| Consume["Start switch.exe --consume"]
    RunMode -->|0| Exit(["Exit"])
    RecordHotkey --> After("Return immediately for scripted callers")
    RecordDouble --> After
    SelfTest --> After
    OpenCfg --> After
    OpenLog --> After
    Listener --> After
    Consume --> After
```

**Diagram sources**
- [switch.bat:1-142](file://switch.bat#L1-L142)
- [main.rs:1-2343](file://crates/app/src/main.rs#L1-L2343)

## Detailed Component Analysis

### Executable Discovery Path Order
The wrapper sets `ROOT=%~dp0`, meaning the directory containing the batch file itself. It then checks, in order:
1. `%ROOT%app\switch.exe` — the intended persistent artifact.
2. `%ROOT%target\release\switch.exe` — the release build.
3. `%ROOT%target\debug\switch.exe` — the debug build.

If none exists, the wrapper prints a build hint, pauses, and exits with status `1`. The ordering matters because the application treats its working directory as closely tied to its own location: configuration files and journal entries may be stored relative to the executable's parent directory. Permanently placing the launcher-targeted executable in `%ROOT%app` makes that relationship stable across repeated `cargo clean` and `cargo build --release` cycles.

```mermaid
flowchart TD
    Start(["Discover EXE"]) --> SetRoot["Set ROOT = folder containing switch.bat"]
    SetRoot --> TryApp{"%ROOT%app\\switch.exe exists?"}
    TryApp -->|Yes| UseApp["EXE = %ROOT%app\\switch.exe"]
    TryApp -->|No| TryRelease{"%ROOT%target\\release\\switch.exe exists?"}
    TryRelease -->|Yes| UseRelease["EXE = %ROOT%target\\release\\switch.exe"]
    TryRelease -->|No| TryDebug{"%ROOT%target\\debug\\switch.exe exists?"}
    TryDebug -->|Yes| UseDebug["EXE = %ROOT%target\\debug\\switch.exe"]
    TryDebug -->|No| Fail["Print build error, pause, exit 1"]
    UseApp --> Continue(["Continue"])
    UseRelease --> Continue
    UseDebug --> Continue
```

**Diagram sources**
- [switch.bat:9-18](file://switch.bat#L9-L18)

**Section sources**
- [switch.bat:9-18](file://switch.bat#L9-L18)

### Config and Log Path Querying with `--print-config` and `--print-log`
Rather than assembling file paths from `%~dp0`, the wrapper executes:
- `"%EXE%" --print-config`
- `"%EXE%" --print-log`

Both flags are short query modes implemented in the application: `--print-config` resolves the effective configuration path and returns it on stdout before exiting, while `--print-log` resolves the journal path the same way `--init` and the running listener would use it. In either case, `switch.exe` does not start the long-running listener. Because the flag names are normalized case-insensitively (`printconfig`, `printlog`, or `print_config`), any consistent spelling accepted by the argument parser reaches the same branch.

This matches the design stated inside the binary: the effective `log_file` field, custom config filename, and action-relative paths come from the config object created by the Rust code. If `switch.bat` guessed based only on its own directory, it could point the user at a different config or create a stray log file instead of showing the one actually used by `switch.exe`.

When `--print-log` produces no output, the wrapper uses `%ROOT%switch.log` as a safe fallback. If `--print-config` returns nothing, the wrapper reports that failure explicitly and exits with status `1`.

Both queries are reflected in the program's own usage help, which lists them alongside the other short-run flags such as `--init`, `--send`, and `--selftest`. Users who invoke `switch.exe` directly can read the same documentation through `--help`.

```mermaid
sequenceDiagram
    participant User as "User or Script"
    participant Bat as "switch.bat"
    participant Exe as "switch.exe"
    participant FS as "Filesystem"

    User->>Bat: Execute switch.bat
    Bat->>Exe: Execute --print-config
    Exe->>FS: Resolve configured config path
    FS-->>Exe: Effective config path
    Exe-->>Bat: Print path once
    Bat->>Exe: Execute --print-log
    Exe->>FS: Compute log path from config
    FS-->>Exe: Effective log path
    Exe-->>Bat: Print path once
    Bat->>User: Display program, config, and log locations
```

**Diagram sources**
- [switch.bat:20-40](file://switch.bat#L20-L40)
- [main.rs:171-189](file://crates/app/src/main.rs#L171-L189)
- [main.rs:1876-1880](file://crates/app/src/main.rs#L1876-L1880)

**Section sources**
- [switch.bat:20-40](file://switch.bat#L20-L40)
- [main.rs:109-2206](file://crates/app/src/main.rs#L109-L2206)

### Editor Resolution Chain
The wrapper attempts these editor locations in order:
1. `%ProgramFiles(x86)%\Notepad++\notepad++.exe`
2. `%ProgramFiles%\Notepad++\notepad++.exe`
3. `notepad.exe`

The final fallback must always resolve because `notepad.exe` is part of Windows. Using `notepad.exe` preserves the guarantee that the config and log can always be opened, even though users should prefer the dedicated installer-provided editor for correct font, tab handling, and Unicode editing.

```mermaid
flowchart TD
    Init(["Resolve editor"]) --> CheckX86{"%ProgramFiles(x86)\\Notepad++\\notepad++.exe exists?"}
    CheckX86 -->|Yes| UseX86["Editor = ProgramFiles(x86) Notepad++"]
    CheckX86 -->|No| Check64{"%ProgramFiles%\\Notepad++\\notepad++.exe exists?"}
    Check64 -->|Yes| Use64["Editor = ProgramFiles Notepad++"]
    Check64 -->|No| Fallback["Editor = notepad.exe"]
    UseX86 --> Done(["Editor ready"])
    Use64 --> Done
    Fallback --> Done
```

**Diagram sources**
- [switch.bat:42-46](file://switch.bat#L42-L46)

**Section sources**
- [switch.bat:42-46](file://switch.bat#L42-L46)

### Parameterized Launch Mode and Menu Flow
If no parameter is supplied, the wrapper shows a clean menu displaying the chosen executable, the computed config path, and the computed log path. Otherwise it jumps straight to execution using the first argument.

| Call form | Result |
| --- | --- |
| `switch.bat` | Shows interactive menu and waits for selection. |
| `switch.bat 1` | Skips the menu, kills any existing listener, and starts the listener. |
| `switch.bat 4` | Skips the menu, prompts for combination and repeat count, then performs the self-test. |
| `switch.bat 5` | Skips the menu and opens the configuration file immediately. |
| `switch.bat 0` | Exits without drawing the menu or pausing. |

```mermaid
stateDiagram-v2
    [*] --> Discover
    Discover --> QueryPaths : "Executable found"
    Discover --> ErrorExit : "Executable missing"
    QueryPaths --> CheckParam : "Config/log known"
    CheckParam --> InteractiveMenu : "$1 empty"
    CheckParam --> SelectMode : "$1 present"
    SelectMode --> Listener : "1 or 7"
    SelectMode --> Recorder : "2 or 3"
    SelectMode --> Selftest : "4"
    SelectMode --> OpenConfig : "5"
    SelectMode --> OpenLog : "6"
    SelectMode --> ExitCode : "0"
    SelectMode --> Unknown : "Anything else"
    Listener --> ReturnPath : "Child completes"
    Recorder --> ReturnPath : "Child completes"
    Selftest --> ReturnPath : "Child completes"
    OpenConfig --> ReturnPath : "Editor detached"
    OpenLog --> ReturnPath : "Editor detached"
    ReturnPath --> [*] : "Immediate return when $1 was given"
    ReturnPath --> InteractiveMenu : "Interactive caller receives pause + redraw"
```

**Diagram sources**
- [switch.bat:48-79](file://switch.bat#L48-L79)
- [switch.bat:121-125](file://switch.bat#L121-L125)

**Section sources**
- [switch.bat:48-79](file://switch.bat#L48-L79)
- [switch.bat:121-125](file://switch.bat#L121-L125)

### Listener Start and Previous Listener Termination
Option `1` and option `7` both route to the listener branch. Before starting the new listener, the wrapper issues:

`taskkill /IM switch.exe /F >nul 2>&1`

This terminates every currently running `switch.exe` by image name. Two design details are significant:
- Without it, two listeners would receive the same key event, causing every action to execute twice.
- The explicit redirection of both stdout and stderr to `NUL` hides the normal success line and the “no matching process” message, so automation scripts do not need special parsing.

There is no separate existence check before `taskkill`. Windows distinguishes between successfully terminating a process and receiving the standard “process was not found” message; the error suppression ensures both cases result in clean output. A preceding test would be redundant and would introduce a race condition between checking and killing.

```mermaid
flowchart TD
    EnterListener(["Enter listener branch"]) --> KillPrev["taskkill /IM switch.exe /F >nul 2>&1"]
    KillPrev --> IsHidden{"Hiding option selected?"}
    IsHidden -->|Yes| Warn["Warn about hidden key events"]
    IsHidden -->|No| SkipWarn["Do not warn"]
    Warn --> StartChild["start \"\" /wait switch.exe HIDE"]
    SkipWarn --> StartChild
    StartChild --> ChildDone{"switch.exe exited?"}
    ChildDone -->|"Yes"| StopMessage["Display stopped message"]
    ChildDone -->|"No"| StayAttached["Batch remains attached until child exits"]
    StopMessage --> AfterBranch(["After branch decides immediate vs paused return"])
    StayAttached --> AfterBranch
```

**Diagram sources**
- [switch.bat:81-96](file://switch.bat#L81-L96)

**Section sources**
- [switch.bat:81-96](file://switch.bat#L81-L96)

### Why Every Branch Uses `start "" /wait "..."`
The Rust main module compiles with `windows_subsystem = "windows"`, marking the process as a GUI application rather than a console application. When such a process is started directly from `cmd`, the parent cannot reliably wait for it using ordinary synchronous execution, and launching the recorder without detachment keeps the batch window waiting in a blocked state or causes UI/console attachment problems.

The wrapper works around this by:
1. Passing an empty window title as the first quoted argument.
2. Wrapping the actual `switch.exe` invocation in double quotes.
3. Using `/wait` so the batch file still blocks until the tool completes for short-lived tasks such as recording a hotkey, printing a path, writing a config, or performing a self-test.
4. Starting editors and listeners as separate windows so each operation has its own visible context.

The autostart branch (`:autostart`) follows the same rule for the same reason as the recorder: `switch --autostart status` is a GUI process that writes its answer into the console it attaches to, and without `/wait` the menu would run past the lines the child has not printed yet — the prompt for `1`/`2` would sit above stale text. That is also why the branch is not written as `for /f` command capture: measured on this launcher, a `for /f` run of a hidden console child returned no lines at all (a control probe of `where notepad` captured fine in the same script), so the registry answer would have to be parsed from output that never arrives. Asking the binary and letting it print is the only variant that shows the human what is recorded.

The application itself first calls `switch_win::console::prepare_stdio`, which supplies a valid console handle when started from the batch wrapper and `NUL` handles when double-clicked. That is why `switch.exe` can attach its own console safely and why the launcher does not have to manage standard streams.

```mermaid
sequenceDiagram
    participant Cmd as "Command Prompt"
    participant Bat as "switch.bat"
    participant Child as "switch.exe (GUI)"
    participant Editor as "Editor Process"

    Cmd->>Bat: Run option
    Bat->>Child: start "" /wait switch.exe args
    Note over Child: Attaches own console via prepare_stdio
    Child-->>Bat: Completes and exits
    Bat->>Cmd: Resume after wait
    Cmd->>Editor: Start editor without blocking listener
```

**Diagram sources**
- [main.rs:1-30](file://crates/app/src/main.rs#L1-L30)
- [switch.bat:80-105](file://switch.bat#L80-L105)

**Section sources**
- [main.rs:1-30](file://crates/app/src/main.rs#L1-L30)
- [switch.bat:80-105](file://switch.bat#L80-L105)

### Recording Hotkeys and the `switch-ui.exe` Window
Options `2` and `3` start `--set-hotkey` and `--set-double-hotkey`. The recording UI lives in the Tauri `switch-ui.exe` window rather than in the old console-only recorder: `--set-hotkey` and `--set-double-hotkey` raise that shared window on the correct tab, the window displays each pressed key, and the save request signals the running listener so the listener can restart with the new configuration. The console path remains available as a fallback for direct `switch --set-hotkey` invocations, but the menu items route through the same underlying flags that the window uses.

Because the recording tool is short-lived for scripting purposes, the batch wrapper wraps it in `start "" /wait "%EXE%" --set-hotkey` and jumps to the `:after` branch once the window closes or the recording completes.

**Section sources**
- [switch.bat:66-74](file://switch.bat#L66-L74)
- [main.rs:1966-1992](file://crates/app/src/main.rs#L1966-L1992)

### Self-Test Branch
Option `4` asks for:
1. A keyboard combination. An empty response becomes an empty string and lets the binary choose the configured `hotkey`.
2. The number of times the combination should be sent, defaulting to `2` when the user presses Enter.

It then launches:

`start "" /wait "%EXE%" --selftest "%COMBO%" --count "%TIMES%"`

The `--count` parameter repeats the send-and-observe cycle, making the verification faster and more deterministic during repeated testing. Because the call is wrapped in `start "" /wait`, the batch continues after the binary returns its result. Empty combinations are passed verbatim to the application, which interprets them as “use the configured hotkey”.

```mermaid
flowchart TD
    StartSelftest(["Enter selftest branch"]) --> ComboPrompt["Ask for keyboard combination"]
    ComboPrompt --> CountPrompt["Ask for TIMES, default 2"]
    CountPrompt --> LaunchSelftest["Launch --selftest with COMBO and COUNT"]
    LaunchSelftest --> BinaryDecision{"Empty COMBO received?"}
    BinaryDecision -->|Yes| UseConfigCombo["Binary uses hotkey from config"]
    BinaryDecision -->|No| UseProvidedCombo["Binary uses requested combination"]
    UseConfigCombo --> SendCycle["Repeat --count times"]
    UseProvidedCombo --> SendCycle
    SendCycle --> Report(["Report observation to console and return"])
```

**Diagram sources**
- [switch.bat:98-107](file://switch.bat#L98-L107)

**Section sources**
- [switch.bat:98-107](file://switch.bat#L98-L107)

### The `:after` Branch and Immediate Return Semantics
All branches except direct menu selection jump to `:after`. That branch answers one question: was the batch invoked with a parameter?
- If yes, it returns immediately with status `0`. A shortcut or automation script receives control without being paused or shown another menu.
- If no, it echoes a blank line, runs `pause`, and returns to the menu.

This single conditional cleanly separates the interactive experience from scripted behavior without duplicating exit logic across every option.

```mermaid
flowchart TD
    After(["Enter :after"]) --> ParamPresent{"Is $1 present?"}
    ParamPresent -->|Yes| DirectExit(["exit /b 0"])
    ParamPresent -->|No| ShowPause["Echo newline and run pause"]
    ShowPause --> ShowMenu(["Return to menu loop"])
```

**Diagram sources**
- [switch.bat:121-125](file://switch.bat#L121-L125)

**Section sources**
- [switch.bat:121-125](file://switch.bat#L121-L125)

## Dependency Analysis
The wrapper depends on:
- Environment variables `ROOT`, `EXE`, `CFG`, `LOG`, `NPP`, `SEL`, and `HIDE`.
- Command-line capability to invoke external executables.
- The presence or absence of `switch.exe` under three possible paths.
- Support for `--print-config` and `--print-log`, which read the same configuration resolution logic as the full listener.
- The operating system's `taskkill` utility and image-name termination semantics.
- One of the three editor locations, falling back to the system editor.
- The `--selftest` and `--count` flags used by option `4`.
- The `--set-hotkey` and `--set-double-hotkey` flags used by options `2` and `3`, which communicate with the Tauri `switch-ui.exe` window.

```mermaid
graph LR
    Env["Environment and %ROOT%"] --> Discover["Executable discovery"]
    Discover --> PrintCfg["--print-config"]
    Discover --> PrintLog["--print-log"]
    PrintCfg --> Menu["Menu"]
    PrintLog --> Menu
    Menu --> Options["Options 1 through 7 and 0"]
    Options --> TaskKill["taskkill switch.exe"]
    Options --> Child["switch.exe subprocess"]
    Options --> Editor["Resolved editor"]
    Options --> UIWindow["switch-ui.exe recording window"]
    Editor --> ConfigEdit["Edit configuration"]
    Editor --> LogView["View journal"]
    UIWindow --> ConfigUpdate["Signal listener to reload config"]
```

**Diagram sources**
- [switch.bat:1-142](file://switch.bat#L1-L142)
- [main.rs:1941-2032](file://crates/app/src/main.rs#L1941-L2032)

**Section sources**
- [switch.bat:1-142](file://switch.bat#L1-L142)
- [main.rs:1941-2032](file://crates/app/src/main.rs#L1941-L2032)

## Performance Considerations
For everyday use, the wrapper's performance is negligible compared to the listener itself. Still, the design contains several deliberate cost-saving decisions:
- Configuration and log paths are queried once at startup through `--print-config` and `--print-log`, then cached in environment variables. Every later branch reuses those values instead of restarting the executable.
- `taskkill` is invoked without a pre-check, avoiding a duplicate process lookup.
- The editor is resolved once. Opening the config twice does not restart anything expensive; the editor simply opens a file handle.
- The listener is killed exactly once before a new listener starts, preventing doubled processing of keystrokes.
- `--print-config` and `--print-log` terminate after printing a single path, so the two initialization queries are cheap compared with starting the listener, the recording window, or the self-test pipeline.

The main observable latency comes from the two initial query invocations plus the child processes themselves. Both are intentionally short-lived or deliberately long-running depending on the selected option.

[No sources needed since this section provides general guidance derived from the analyzed flow]

## Troubleshooting Guide

### Orphaned Listeners After a Crash
A crash or forced terminal closure can leave `switch.exe` alive. The next listener selection automatically terminates all prior instances through `taskkill /IM switch.exe /F`. To remove leftover processes outside the menu, terminate by image name; because `switch.bat` already redirects taskkill output, additional filtering is usually unnecessary. If a stale task refuses to close, investigate whether another unrelated copy also uses the `switch.exe` image name.

**Section sources**
- [switch.bat:81-87](file://switch.bat#L81-L87)

### `chcp 65001` and Encoding
The wrapper begins with `chcp 65001`, selecting UTF-8 code page output for the current command prompt session. Without it, Cyrillic menu text and potentially Unicode log data can render as replacement characters. Problems appear most often in legacy scripts or shells whose inherited code page differs from the active batch code page. If output looks corrupted after editing the batch file, verify that the file is saved as UTF-8 and that the consuming shell accepts UTF-8 output.

**Section sources**
- [switch.bat:1-3](file://switch.bat#L1-L3)

### `pause` Blocking Automated Workflows
`pause` appears only in the interactive return path. Scripts that pass a parameter skip it entirely and exit immediately. If `pause` unexpectedly appears in automation, confirm that no unintended parameterless invocation reaches the `:menu` path and that the calling chain does not clear `%1` before returning.

**Section sources**
- [switch.bat:121-125](file://switch.bat#L121-L125)

### No Executable Found
If none of the three candidate paths exist, the wrapper instructs building with `cargo build --release -p switch-app -p switch-stub`, adds that `-p switch-ui` is built separately, warns that a single `--workspace --release` invocation is forbidden because feature unification gives `switch.exe` a `TaskDialogIndirect` import it cannot satisfy, and exits with status `1`. Confirm that `ROOT` points at the intended project directory and that the `app\switch.exe` copy is kept updated whenever a new release artifact is produced.

**Section sources**
- [switch.bat:13-18](file://switch.bat#L13-L18)

### Config Path Not Returned
If `--print-config` returns nothing, the wrapper reports it explicitly and exits with status `1`. Verify that `switch.exe` can resolve the expected configuration location and that the executable pointed to by `EXE` actually implements the query parameters. The binary terminates immediately after printing the path, so the failure occurs before the listener starts.

**Section sources**
- [switch.bat:20-29](file://switch.bat#L20-L29)
- [main.rs:171-189](file://crates/app/src/main.rs#L171-L189)

### Editor Fallback Is Notepad
If Notepad++ is installed but not located, the wrapper silently falls back to `notepad.exe`. Install to one of the two standard ProgramFiles paths or set the desired editor manually elsewhere. Do not depend on Notepad++ being selected unless its installer places the binary in one of the checked locations.

**Section sources**
- [switch.bat:42-46](file://switch.bat#L42-L46)

### Duplicate Action Execution
Every action firing twice typically indicates two listening processes. Ensure the caller selects option `1` or `7` only once and that automation does not trigger a second listener before the first finishes. The wrapper kills existing processes before starting a new one, so the problem usually occurs when the termination step was skipped entirely.

**Section sources**
- [switch.bat:81-96](file://switch.bat#L81-L96)

### Self-Test Receives Unexpected Combination
Passing an empty combination is intentional: `switch.bat` passes an empty string to `--selftest`, and the application interprets it as “use the configured hotkey”. If you want to test a specific combination, type it explicitly; pressing Enter alone will not produce a syntax error but will reuse whatever `hotkey` is configured.

**Section sources**
- [switch.bat:98-107](file://switch.bat#L98-L107)

### Help Output Differs from Older Versions
The application's `usage()` function includes the new `--print-config` and `--print-log` lines as well as the description of the `switch-ui.exe` recording window. Invoke `switch.exe --help` to read it directly; the menu in `switch.bat` reflects the same operations through options `1`–`8` and `0`. New flags such as `--selftest`, `--send`, `--spy-keys`, and `--consume` are documented in the same block.

**Section sources**
- [main.rs:1941-2032](file://crates/app/src/main.rs#L1941-L2032)

## Conclusion
`switch.bat` is intentionally narrow. It finds the executable, asks the binary where configuration and logging actually live through `--print-config` and `--print-log`, chooses a usable editor, and presents a small menu. Its most important architectural choices are keeping the launcher-targeted executable path stable, delegating configuration resolution to `switch.exe`, terminating older listeners before starting a new one, detaching every child process appropriately, supporting parameter-driven immediate return, and reflecting the updated program help including the new print flags and the `switch-ui.exe` recording window. Following the practical examples and pitfalls above keeps the wrapper reliable for both manual desktop use and automated scripting.

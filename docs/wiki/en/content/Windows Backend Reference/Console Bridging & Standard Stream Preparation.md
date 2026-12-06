# Console Bridging & Standard Stream Preparation

<cite>
**Referenced Files in This Document**
- [crates/win/src/console.rs](file://crates/win/src/console.rs)
- [crates/win/src/console_window.rs](file://crates/win/src/console_window.rs)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
- [crates/win/src/instance.rs](file://crates/win/src/instance.rs)
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [switch.bat](file://switch.bat)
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

This document explains the file `crates/win/src/console.rs`, which solves a classic Windows problem: the `switch.exe` binary is compiled with `windows_subsystem = "windows"` so that double-clicking produces no console window, but this simultaneously makes `stdout`/`stderr` invalid, causing every `println!` to panic. Meanwhile, `switch.bat` launches `switch.exe` from an interactive `cmd` window where recorder prompts and diagnostics must be visible.

The module provides two public entry points — [`prepare_stdio()`](#preparestdio--idempotent-stdio-preparation) for process-startup preparation and [`flush_input()`](#flush_input--clearing-the-console-input-buffer) for clearing a stale keyboard buffer at the end of the interactive hotkey recorder. Both are invoked by the application crate's `main`. A third helper, [`open_device`](#open_devicename-write--opening-conin-conout-nul), opens console/device objects by name; a fourth, [`redirected`](#redirectedwhich---detecting-capture-tool-redirections), detects whether a standard handle points at a real pipe, file, or remote target. A single static memo, [`PREPARED`](#the-prepared-memo--why-the-tuple-is-kept), records the outcome of [`prepare_stdio()`](#preparestdio--idempotent-stdio-preparation) for diagnostics.

## Project Structure

The file is a crate-level Windows-only module under `crates/win`, exposed publicly via `lib.rs` and consumed by the application crate. Its role is confined to Win32 console handle preparation; everything else (argument parsing, config loading, hook installation) lives in other crates.

```mermaid
graph TB
    subgraph "Application Crate"
        AppMain["crates/app/src/main.rs"]
    end
    subgraph "Windows Crate"
        Lib["crates/win/src/lib.rs"]
        Console["crates/win/src/console.rs"]
        Instance["crates/win/src/instance.rs"]
        Clipboard["crates/win/src/clipboard.rs"]
        Hook["crates/win/src/hook.rs"]
    end
    subgraph "Runtime"
        Cmd["cmd.exe / switch.bat"]
        Ctx["Windows Console Subsystem"]
        Conout["CONOUT$ device"]
        Conin["CONIN$ device"]
        Nul["NUL device"]
    end

    AppMain --> Lib
    AppMain -->|"prepare_stdio()"| Console
    AppMain -->|"flush_input()"| Console
    Console --> Ctx
    Console -->|"AttachConsole"| Ctx
    Console -->|"CreateFileW"| Conout
    Console -->|"CreateFileW"| Conin
    Console -->|"CreateFileW"| Nul
    Console -->|"FlushConsoleInputBuffer"| Ctx
    Lib --> Instance
    Lib --> Hook
    Lib --> Clipboard
    Cmd --> AppMain
```

**Diagram sources**
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)
- [crates/app/src/main.rs:335-352](file://crates/app/src/main.rs#L335-L352)
- [crates/win/src/console.rs:1-200](file://crates/win/src/console.rs#L1-L200)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

**Section sources**
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Core Components

| Symbol | Kind | Visibility | Purpose |
| --- | --- | --- | --- |
| `prepare_stdio()` | Function | `pub` | Inspect the runtime environment, optionally attach to the parent console, and replace `stdin`/`stdout`/`stderr` with safe devices while honoring existing redirections. Idempotent. |
| `flush_input()` | Function | `pub` | Clear any buffered keyboard input on the current console input handle. Used after the record console window closes, so the blocking `pause` read at the end of the recorder command does not return immediately. |
| `probe()` | Function | `pub` | Emit a single diagnostic line describing what the process actually sees for the console window and each standard stream. Used by the `--stdio-probe` flag. |
| `PREPARED` | `static` | inner scope only | A `OnceLock<(bool, u8)>` memo recording whether the parent console was attached and how many handles were replaced. |

Additionally, the module defines two inner helpers:

| Symbol | Kind | Visibility | Purpose |
| --- | --- | --- | --- |
| `open_device(name, write)` | Function | `use` only | Open a Win32 named console/device object (`CONIN$`, `CONOUT$`, `NUL`) via `CreateFileW`, filtering `INVALID_HANDLE_VALUE` down to `None`. |
| `redirected(which)` | Function | `use` only | Detect whether a given standard handle is a real pipe/file/remote device rather than a console handle, so capture tools are left untouched. |

**Section sources**
- [crates/win/src/console.rs:1-200](file://crates/win/src/console.rs#L1-L200)

## Architecture Overview

At a high level, both public functions perform short decision trees driven purely by Win32 queries — no allocation, no thread synchronization beyond `OnceLock`, and no blocking I/O except `Pause`-adjacent state that `flush_input()` intentionally leaves alone. They are invoked twice in program lifetime: once at the very beginning of `main` (before any logging, configuration, or hook setup) and once on the record-mode return path (after the interactive recorder prompt finishes).

```mermaid
flowchart TD
    Start(["Program start"]) --> Prep["prepare_stdio() called"]
    Prep --> GetPrepared{"PREPARED already set?"}
    GetPrepared -->|Yes| ReturnMemo["Return cached (attached, replaced)"]
    GetPrepared -->|No| CheckConsole{"GetConsoleWindow() non-null?"}
    CheckConsole -->|Yes| AlreadyConsole["Already a console process<br/>(e.g. cargo run)<br/>return (true, 0)"]
    CheckConsole -->|No| AttachParent["AttachConsole(ATTACH_PARENT_PROCESS)"]
    AttachParent --> Attached{"Attachment succeeded?"}
    Attached -->|Yes| SetTrue["attached = true"]
    Attached -->|No| SetFalse["attached = false"]
    SetTrue --> LoopStdio["Loop over STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE"]
    SetFalse --> LoopStdio
    LoopStdio --> IsRedirected{"redirected(which) ?"}
    IsRedirected -->|Yes| Skip["Skip — leave capture pipes untouched"]
    IsRedirected -->|No| ChooseDevice{"which == STD_INPUT_HANDLE ?"}
    ChooseDevice -->|Yes| TryConin["Try open_device('CONIN$', false)"]
    ChooseDevice -->|No| TryConout["Try open_device('CONOUT$', true)"]
    TryConin --> Replacement["replacement = device or NUL"]
    TryConout --> Replacement
    Replacement --> SetStdHandle{"SetStdHandle ok?"}
    SetStdHandle -->|Yes| IncReplaced["replaced += 1"]
    SetStdHandle -->|No| KeepOld["Leave handle as-is (silent failure)"]
    IncReplaced --> NextStream["Next stream"]
    KeepOld --> NextStream
    Skip --> NextStream
    NextStream --> Done["Clear last-error, store PREPARED"]
    Done --> ReturnTuple["Return (attached, replaced)"]
    ReturnTuple --> RecordCheck{"opts.record set?"}
    RecordCheck -->|No| RunListener["Start listener mode"]
    RecordCheck -->|Yes| Record["Run interactive record_and_save"]
    Record --> Flush["flush_input(): clear buffered keys"]
    Flush --> Outcome["Return recorder outcome to user"]
```

**Diagram sources**
- [crates/win/src/console.rs:1-200](file://crates/win/src/console.rs#L1-L200)
- [crates/app/src/main.rs:335-352](file://crates/app/src/main.rs#L335-L352)

## Detailed Component Analysis

### `prepare_stdio()` — idempotent stdio preparation

`prepare_stdio()` is documented in source as idempotent and not required to avoid panicking: the worst case is missing output, not a listener crash. This is why it uses `_` ignores on `PREPARED.get_or_init(...)` and why failed `SetStdHandle` calls simply skip incrementing the counter instead of aborting.

The body follows a strict order:

1. **Acquire the memo slot.** `PREPARED.get_or_init(|| unsafe { ... })` guarantees the closure runs at most once across threads.
2. **Early exit for console processes.** If `GetConsoleWindow().0.is_null()` is false, the process already owns a console (typically `cargo run` from a terminal), so the routine returns `(true, 0)` without touching anything.
3. **Attach to the parent console.** `AttachConsole(ATTACH_PARENT_PROCESS)` succeeds only while the process has no console of its own; a failure means there is genuinely no console to attach to (GUI double-click, task scheduler). The result is recorded as `attached`.
4. **Iterate the three standard handles.** For `[STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]`, the loop skips any handle that `redirected(which)` reports as a disk/pipe/remote target.
5. **Choose a replacement device.** If `attached` is true, input gets `CONIN$` (read-only) and output/error get `CONOUT$` (read-write); otherwise the attempt yields `None`. A `None` fallback falls back to opening `NUL` (write), guaranteeing that `println!` never encounters an invalid handle. The resulting handle is passed to `SetStdHandle`; only on success is `replaced` incremented. Note that `SetStdHandle` does not close the old handle — ownership transfers to the new stream, which is the correct behaviour for standard streams.
6. **Clear leftover error state.** `SetLastError(WIN32_ERROR(0))` wipes error codes set by failed `AttachConsole` or `CreateFileW` calls, so the next unrelated Win32 call cannot misinterpret them.

A subtle detail worth highlighting: the device selection intentionally puts `CONOUT$` *first* and `NUL` *second*, so that when `attached` is true the real console wins and `NUL` is only used as a safety net when `CONOUT$` somehow fails.

```mermaid
sequenceDiagram
    participant Caller as "main()"
    participant Prep as "prepare_stdio()"
    participant W32 as "Win32 API"
    participant Handle as "Standard Handles"

    Caller->>Prep: prepare_stdio()
    Prep->>W32: GetConsoleWindow()
    alt console already present
        W32-->>Prep: non-null handle
        Prep-->>Caller: (true, 0)
    else no console
        Prep->>W32: AttachConsole(ATTACH_PARENT_PROCESS)
        W32-->>Prep: Ok or Error
        prep->>Handle: read STD_INPUT_HANDLE
        prep->>W32: GetStdHandle + GetFileType
        alt redirected to pipe/file
            W32-->>prep: FILE_TYPE_DISK / PIPE / REMOTE
            prep->>Handle: keep original handle
        else real console or invalid
            prep->>W32: CreateFileW(CONIN$ / CONOUT$ / NUL)
            W32-->>prep: HANDLE or INVALID
            prep->>Handle: SetStdHandle(handle)
        end
        Prep->>W32: SetLastError(WIN32_ERROR(0))
        Prep-->>Caller: (attached, replaced)
    end
```

**Diagram sources**
- [crates/win/src/console.rs:1-200](file://crates/win/src/console.rs#L1-L200)
- [crates/app/src/main.rs:95-120](file://crates/app/src/main.rs#L95-L120)

**Section sources**
- [crates/win/src/console.rs:121-156](file://crates/win/src/console.rs#L121-L156)
- [crates/app/src/main.rs:95-120](file://crates/app/src/main.rs#L95-L120)

### `flush_input()` — clearing the console input buffer

`flush_input()` solves a specific interaction between the interactive hotkey recorder and the console subsystem. When the record command runs, a console window opens on top of the current application and takes focus. While that window is in focus, every physical key pressed by the user enters **both** the low-level keyboard hook (which captures the combination) **and** the stdin buffer of the console that launched the process. Once the recorder finishes and the window closes, the blocking `pause` read at the end of the recorder command drains the already-buffered keys instantly, returning before the user can see the final result line (`применено` / `отменено, файл не изменён`).

The fix is straightforward: immediately before returning from the record branch, `flush_input()` discards any keystrokes sitting in the console input buffer so that `pause` truly blocks waiting for a fresh keypress from the user.

Implementation details:

1. **Fetch the input handle.** `GetStdHandle(STD_INPUT_HANDLE)` is called; if the identifier is malformed, the library returns `Err` and the function returns early without side effects.
2. **Reject non-console handles.** Invalid or null handles are rejected, and `FILE_TYPE_CHAR` is the only accepted type. This matters because, in GUI double-click mode, the input handle may be the `NUL` surrogate produced earlier by `open_device("NUL", ...)`: `NUL` opened through `CreateFileW` reports `FILE_TYPE_CHAR`, yet there is nothing meaningful to flush there, and attempting it would be pointless work. The guard silently returns for those cases.
3. **Call `FlushConsoleInputBuffer`.** The call clears the pending input queue. It is wrapped in `let _ =` because the operation is best-effort — even if it fails, the rest of the recorder pipeline is unaffected.
4. **Reset the last error.** `SetLastError(WIN32_ERROR(0))` clears any Win32 error code left behind by `FlushConsoleInputBuffer`, so subsequent Win32 calls in other modules do not interpret it as their own failure.

The function is imported via `switch_win::console::flush_input()` and is guarded by `#[cfg(windows)]` because the surrounding record-mode branch is Windows-specific. It is placed directly before the `return outcome;` statement, ensuring it always executes for the recorder flow.

```mermaid
flowchart TD
    Enter(["flush_input() called"]) --> GetHandle["GetStdHandle(STD_INPUT_HANDLE)"]
    GetHandle --> Got{"Handle valid?"}
    Got -->|Err| ReturnQuietly(["return (no-op)"])
    Got -->|Ok| Type["GetFileType(handle)"]
    Type --> Char{"Is FILE_TYPE_CHAR?"}
    Char -->|No| ReturnQuietly
    Char -->|Yes| Flush["FlushConsoleInputBuffer(handle)"]
    Flush --> ClearErr["SetLastError(WIN32_ERROR(0))"]
    ClearErr --> Exit(["return"])
```

**Diagram sources**
- [crates/win/src/console.rs:179-199](file://crates/win/src/console.rs#L179-L199)
- [crates/app/src/main.rs:343-350](file://crates/app/src/main.rs#L343-L350)

**Section sources**
- [crates/win/src/console.rs:179-199](file://crates/win/src/console.rs#L179-L199)
- [crates/app/src/main.rs:343-350](file://crates/app/src/main.rs#L343-L350)

### `open_device(name, write)` — opening `CONIN$`, `CONOUT$`, `NUL`

`open_device` is the low-level bridge between Rust and the Win32 device namespace. It accepts a UTF-8 device name and a write-flag, and returns `Option<HANDLE>`:

- Builds a UTF-16 wide string (`Vec<u16>`) by `encode_utf16()` plus a trailing `0` terminator, compatible with `PCWSTR`.
- Computes access flags: `GENERIC_READ \| GENERIC_WRITE` when `write` is `true`, otherwise `GENERIC_READ` alone.
- Opens with `OPEN_EXISTING`, `FILE_ATTRIBUTE_NORMAL`, and `SHARE_READ_WRITE`.
- Filters `INVALID_HANDLE_VALUE` down to `None` using `.ok().filter(|handle| !handle.is_invalid())`.

The share-mode constant deserves emphasis. Consoles are shared resources — `cmd`, a PowerShell tab, and multiple child processes may hold references to the same `CONOUT$` buffer concurrently. Opening with exclusive access would fail outright, which is why the module defines `SHARE_READ_WRITE` as `FILE_SHARE_READ | FILE_SHARE_WRITE`.

Because `CONOUT$` and `NUL` are opened with the same parameters except for the device name, their returned `HANDLE`s are of type `CHAR` (console character buffers), indistinguishable from an inherited console handle by type inspection alone. This is precisely why [`prepare_stdio()`](#preparestdio--idempotent-stdio-preparation) records the recorded `attached` and `replaced` counts in `PREPARED` — those are the only reliable signals of which of the two paths was taken.

```mermaid
classDiagram
    class ConsoleModule {
        +prepare_stdio() void
        +flush_input() void
        +probe() String
        -open_device(name, write) Option
        -redirected(which) bool
        -PREPARED OnceLock
    }
    class Win32Api {
        +CreateFileW(path, access, share, creation, attr, template) HANDLE
        +GetStdHandle(id) Result
        +GetFileType(handle) HANDLE_TYPE
        +AttachConsole(mode) BOOL
        +GetConsoleWindow() HWND
        +SetStdHandle(id, handle) BOOL
        +FlushConsoleInputBuffer(handle) BOOL
        +SetLastError(error) void
    }
    class Devices {
        <<enumeration>>
        +CONIN$
        +CONOUT$
        +NUL
    }
    ConsoleModule --> Win32Api : "calls"
    ConsoleModule --> Devices : "opens"
```

**Diagram sources**
- [crates/win/src/console.rs:1-200](file://crates/win/src/console.rs#L1-L200)

**Section sources**
- [crates/win/src/console.rs:30-65](file://crates/win/src/console.rs#L30-L65)

### `redirected(which)` — detecting capture tool redirections

`redirected(which)` answers a single question: is the current standard handle pointed at a real file, pipe, or remote resource? If so, the module must not touch it, because doing so would break text capture.

Detection logic:

1. Call `GetStdHandle(which)`. On malformed identifier the library returns `Err`, treated as `false` ("no handle").
2. Reject `is_invalid()` and null handles — a null handle cannot be interrogated.
3. Call `GetFileType(handle)` and match against `FILE_TYPE_DISK | FILE_TYPE_PIPE | FILE_TYPE_REMOTE`. Only these three values signal a genuine destination that capture tools (batch `for /f`, PowerShell `-Redirect`, `cargo test` harness) rely on.
4. All other values — most importantly `FILE_TYPE_CHAR` (a console character buffer) — fall through as `false`, meaning "not redirected, feel free to replace."

The in-source comment explains the rationale concretely: a cmd console handle is merely a reference to the parent process's screen buffer. A GUI process does not have that buffer attached, so writing to someone else's console handle either dies silently or panics. Without substitution, a run of `switch --print-config` from `cmd` returns code 0 with completely empty output — captured empirically in a 2026-12-05 measurement. The guard therefore preserves capture-tool redirects untouched while replacing raw console handles.

```mermaid
flowchart TD
    Enter(["redirected(which)"]) --> Get["GetStdHandle(which)"]
    Get --> Got{"Got handle?"}
    Got -->|Err(false)| False(["false"])
    Got -->|Ok| Invalid{"is_invalid() or null?"}
    Invalid -->|Yes| False
    Invalid -->|No| Type["GetFileType(handle)"]
    Type --> Match{"TYPE_DISK or TYPE_PIPE or TYPE_REMOTE?"}
    Match -->|Yes| True(["true"])
    Match -->|No| False
```

**Diagram sources**
- [crates/win/src/console.rs:67-92](file://crates/win/src/console.rs#L67-L92)

**Section sources**
- [crates/win/src/console.rs:67-92](file://crates/win/src/console.rs#L67-L92)

### `probe()` — diagnostic reporting for `--stdio-probe`

`probe()` returns a single-line diagnostic string suitable for printing to a console or writing to a file. It composes fields in this exact order:

- `console={true|false}` — whether `GetConsoleWindow()` returned a non-null handle.
- `attached={0|1}` — the boolean part of the `PREPARED` memo.
- `replaced={u8}` — how many of the three standard streams were successfully substituted.
- Per-stream entries `in={}`, `out={}`, `err={}` describing the live `STD_*_HANDLE`:
  - `INVALID` when `is_invalid()` is true,
  - `NULL` when the raw handle pointer is null,
  - `{address}/type={code}` for a valid handle,
  - `err({code})` when `GetStdHandle` itself errored.

The function deliberately re-reads `PREPARED.get_or_init(|| (false, 0))` to obtain a consistent snapshot even if `prepare_stdio()` was never called. This is safe: `OnceLock` initialises lazily, and the fallback tuple is harmless.

The `--stdio-probe` flag is handled in `main`, which prints the line to stdout and also writes it to `.sandbox/probe-last.txt` before returning `ExitCode::SUCCESS`. The file write survives regardless of how the process is started, making it useful for diagnosing headless or scheduled invocations.

```mermaid
stateDiagram-v2
    [*] --> Uninitialized
    Uninitialized --> ConsoleProcess : "GetConsoleWindow non-null"
    Uninitialized --> ParentAttached : "AttachConsole Ok"
    Uninitialized --> NoConsole : "AttachConsole failed"
    ConsoleProcess --> Ready : "return (true,0)"
    ParentAttached --> StreamsProcessed : "loop over STD_IN/OUT/ERR"
    NoConsole --> StreamsProcessed
    StreamsProcessed --> Ready : "store PREPARED"
    Ready --> Probed : "probe() reads PREPARED"
    Probed --> Ready : "report line"
```

**Diagram sources**
- [crates/win/src/console.rs:158-177](file://crates/win/src/console.rs#L158-L177)
- [crates/app/src/main.rs:95-115](file://crates/app/src/main.rs#L95-L115)

**Section sources**
- [crates/win/src/console.rs:158-177](file://crates/win/src/console.rs#L158-L177)

### The `PREPARED` memo — why the tuple is kept

The module stores `(bool, u8)` in a `OnceLock` rather than relying solely on handle inspection. The reason is type indistinguishability:

| Scenario | `GetFileType` result for output handle | Distinguishing signal |
| --- | --- | --- |
| Inherited console handle | `FILE_TYPE_CHAR` | `attached = true` |
| `CONOUT$` explicitly opened | `FILE_TYPE_CHAR` | `attached = true` and `replaced > 0` |
| `NUL` opened | `FILE_TYPE_CHAR` | `replaced > 0` with `attached = false` |

Because all three yield the same `CHAR` handle type, the only way to tell whether the process attached to a real console versus fell back to `NUL` is the recorded counts. This distinction matters for diagnostics and for callers who want to know how much interception occurred. The memo is also naturally idempotent: calling `prepare_stdio()` twice computes once and reuses the result.

**Section sources**
- [crates/win/src/console.rs:121-128](file://crates/win/src/console.rs#L121-L128)
- [crates/win/src/console.rs:121-156](file://crates/win/src/console.rs#L121-L156)

### Side effect: `SetLastError(WIN32_ERROR(0))`

The final statement of [`prepare_stdio()`](#preparestdio--idempotent-stdio-preparation)'s initialization closure calls `SetLastError(WIN32_ERROR(0))`. This clears any error code that might have been left behind by `AttachConsole` or `CreateFileW`. Without it, a subsequent Win32 call in another module — notably `instance.rs`, which reads `GetLastError()` immediately after `CreateMutexW` — could interpret a stale error as its own failure. Clearing it unconditionally is safe here because the caller did not request an error-indicating return value for this call.

The same discipline is applied inside [`flush_input()`](#flush_input--clearing-the-console-input-buffer): after `FlushConsoleInputBuffer`, any failure code is zeroed so later calls in other modules do not see stale state.

**Section sources**
- [crates/win/src/console.rs:145-150](file://crates/win/src/console.rs#L145-L150)
- [crates/win/src/console.rs:193-199](file://crates/win/src/console.rs#L193-L199)
- [crates/win/src/instance.rs:46-70](file://crates/win/src/instance.rs#L46-L70)

### The console window is not the terminal window

`console.rs` answers a single question: does this process have usable standard handles? It derives the answer from `GetConsoleWindow()` and `AttachConsole`, and for a console reached through ConPTY those calls describe the *console object*, not the window a person sees on screen. Measurements on the development machine (2026-12-06, `.sandbox/restart-stand.log`) show `GetConsoleWindow()` returning the invisible helper window `PseudoConsoleWindow` owned by `cmd.exe`, while the top-level window belongs to the terminal host — `windowsterminal.exe` with class `CASCADIA_HOSTING_WINDOW_CLASS`, or legacy `conhost.exe` with `ConsoleWindowClass`.

That gap is why a sibling module exists. `spawn_record()` launches the recorder with `CREATE_NEW_CONSOLE`, so `console=true` holds long before anybody can read the output, and the recorder cannot name the visible window either: the host owns one window per open tab, and none of them is reachable from our pid. `crates/win/src/console_window.rs` bridges from the inside — `set_title()` stamps `#QEXSW<token>#` into the console title, `top_window(token)` enumerates top-level windows through `EnumWindows` searching for that marker (matched by "contains", because Windows Terminal appends the profile name), and only if no marker turns up does the module fall back to `GetAncestor(GetConsoleWindow(), GA_ROOT)` and then to the pseudoconsole itself.

`set_title()` shows how little the console APIs guarantee. A GUI process started with `CREATE_NEW_CONSOLE` answers `NULL` to `GetConsoleWindow()` and still gets a success code from `SetConsoleTitleW`, so the function consults `hwnd()` first and returns `false` when there is no console to write into; the success code itself only means the call ran, which is why `top_window()` re-reads titles from the windows it enumerates. `describe(token)` prints the resolved window as one journal line — `hwnd=`, host process and pid, window class, `visible=`, `iconic=`, `foreground=` — or `консоли нет (GetConsoleWindow = NULL)` when `hwnd()` yields `None`, i.e. the same "no console" state that `probe()` reports as `console=false`.

**Section sources**
- [crates/win/src/console_window.rs:1-469](file://crates/win/src/console_window.rs#L1-L469)
- [crates/win/src/console.rs:90-155](file://crates/win/src/console.rs#L90-L155)
- [crates/app/src/tray.rs:221-357](file://crates/app/src/tray.rs#L221-L357)

## Dependency Analysis

`console.rs` depends only on the official Windows SDK bindings. Its dependency direction is strictly downward into Win32; nothing in the rest of the codebase depends on it except through `lib.rs` re-exports.

```mermaid
graph LR
    Console["console.rs"]
    Win32Foundation["Win32::Foundation<br/>HANDLE, WIN32_ERROR"]
    FileSystem["Win32::Storage::FileSystem<br/>CreateFileW, GetFileType,<br/>OPEN_EXISTING, SHARE_*"]
    ConsoleApi["Win32::System::Console<br/>AttachConsole, GetStdHandle,<br/>GetConsoleWindow, SetStdHandle,<br/>FlushConsoleInputBuffer"]
    Core["windows::core::PCWSTR"]
    StdLib["std::sync::OnceLock", "str::encode_utf16"]

    Console --> Win32Foundation
    Console --> FileSystem
    Console --> ConsoleApi
    Console --> Core
    Console --> StdLib
```

**Diagram sources**
- [crates/win/src/console.rs:1-25](file://crates/win/src/console.rs#L1-L25)

External consumers:

| Consumer | Import path | Usage |
| --- | --- | --- |
| `crates/app/src/main.rs` | `switch_win::console::prepare_stdio()` | Called as the very first statement in `main`, guarded by `#[cfg(windows)]`. |
| `crates/app/src/main.rs` | `switch_win::console::probe()` | Called conditionally when `--stdio-probe` is detected. |
| `crates/app/src/main.rs` | `switch_win::console::flush_input()` | Called on the record-mode return path, guarded by `#[cfg(windows)]`, just before returning the recorder outcome. |
| `crates/win/src/lib.rs` | `mod console;` | Declares the module; no additional re-export beyond `pub mod console`. |

Note that `main.rs` applies `#![cfg_attr(windows, windows_subsystem = "windows")]` at the top of its translation unit, marking the entire binary as a GUI process. This is what makes [`prepare_stdio()`](#preparestdio--idempotent-stdio-preparation) necessary in the first place.

**Section sources**
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)
- [crates/app/src/main.rs:95-120](file://crates/app/src/main.rs#L95-L120)
- [crates/app/src/main.rs:343-350](file://crates/app/src/main.rs#L343-L350)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Performance Considerations

- [`prepare_stdio()`](#preparestdio--idempotent-stdio-preparation) is O(1) in practice: at most three `GetStdHandle`/`GetFileType` calls plus up to three `CreateFileW` and three `SetStdHandle` calls, all synchronous and extremely fast. It runs exactly once thanks to `OnceLock`.
- [`flush_input()`](#flush_input--clearing-the-console-input-buffer) performs at most one `GetStdHandle`, one `GetFileType`, and one `FlushConsoleInputBuffer` call, then zeroes the last error. It is skipped entirely when the input handle is invalid or not a console, so the common GUI-double-click path is effectively a couple of integer comparisons.
- No heap allocations occur beyond the temporary UTF-16 vectors constructed per device open attempt in `open_device`, and those are freed immediately.
- `probe()` allocates a formatted `String` once per invocation; this is only exercised explicitly via `--stdio-probe`, so cost is negligible.
- Because `SetStdHandle` succeeds atomically and the whole init is serialized by `OnceLock`, there are no race windows where one thread sees partially prepared streams.

## Troubleshooting Guide

### Symptom: `println!` panics in GUI mode

**Cause.** The binary is built with `windows_subsystem = "windows"`, so the process starts with no console. Standard handles are therefore invalid, and the `println!` macro panics on write failure.

**Diagnosis.** Run `switch.exe --stdio-probe` (or add it to the command line) and observe the emitted `stdio:` line. If `console=false`, `attached=0`, `replaced=0`, the module did not find a console to attach to and the fallback `NUL` open also failed.

**Resolution.** Ensure `prepare_stdio()` is invoked before any logging occurs. In this project it is the first statement in `main` and guarded by `#[cfg(windows)]`. Also verify the build profile targets the `windows` platform so `windows_subsystem = "windows"` is applied.

**Section sources**
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)
- [crates/app/src/main.rs:95-105](file://crates/app/src/main.rs#L95-L105)

### Symptom: output disappears when `--print-config` is invoked from `cmd`

**Cause.** When launched from `switch.bat`, the child inherits `cmd`'s console handle. If `prepare_stdio()` is not called (or is called too late), the child writes to the inherited handle but the GUI process never attaches to it, so output vanishes while the program still exits with code 0.

**Diagnosis.** Compare the `stdio:` probe output between a `cargo run` and a `cmd` invocation. From `cmd` you should see `attached=1` and a positive `replaced` count, plus `out=` and `err=` entries whose `type=` field reflects the attached console handle rather than `INVALID`.

**Resolution.** Confirm that `prepare_stdio()` runs as the very first thing in `main`, before argument parsing and before any `println!`. Note that `--print-config` and `--print-log` branches in `main` execute *after* `prepare_stdio()`, so they are protected. Verify `switch.bat` does not wrap the executable in a way that isolates it from its console (the current script uses plain `%EXE%` invocation, which is correct).

**Section sources**
- [crates/app/src/main.rs:95-120](file://crates/app/src/main.rs#L95-L120)
- [crates/win/src/console.rs:67-92](file://crates/win/src/console.rs#L67-L92)

### Symptom: tests break because stdio was replaced with `NUL`

**Cause.** `prepare_stdio()` attempts to replace the standard handles. If it replaces the harness-inherited pipe with `NUL`, tests can no longer print test output, and subsequent assertions may appear to hang or pass vacuously.

**Diagnosis.** Run the failing test with `--stdio-probe` appended. You should see that `out=` and `err=` point at a pipe (detected by `FILE_TYPE_PIPE`), and `redirected()` returns `true`, preventing replacement.

**Resolution.** The module's design already guards against this: `redirected()` detects pipes and leaves them untouched. The dedicated unit test `prepare_stdio_leaves_test_harness_pipes_alone` asserts exactly this contract — it calls `prepare_stdio()` twice, retrieves `STD_OUTPUT_HANDLE`, verifies it is still valid, and asserts it is *not* substituted for a special device. If tests still break, confirm this assertion passes and that `prepare_stdio()` is not being called from elsewhere in a test fixture that lacks proper isolation.

**Section sources**
- [crates/win/src/console.rs:201-210](file://crates/win/src/console.rs#L201-L210)

### Symptom: `instance.rs` reports a spurious failure after `prepare_stdio()`

**Cause.** Stale Win32 error codes from a failed `AttachConsole` or `CreateFileW` inside the initialization closure.

**Resolution.** The module now calls `SetLastError(WIN32_ERROR(0))` at the end of initialization specifically to prevent this. If a new Win32 call is added inside the closure, ensure it happens before the `SetLastError` zeroing, or re-zero afterwards. `instance.rs` reads `GetLastError()` right after `CreateMutexW`, so it expects a clean slate.

**Section sources**
- [crates/win/src/console.rs:145-150](file://crates/win/src/console.rs#L145-L150)
- [crates/win/src/instance.rs:46-70](file://crates/win/src/instance.rs#L46-L70)

### Symptom: recorder ends before the user sees the `применено` / `отменено` result line

**Cause.** The interactive recorder opens its console window on top of the running process and grabs focus. Every key pressed while the window is focused is written to the low-level hook **and** to the console stdin buffer. After the recorder returns, the blocking `pause` at the end of the command line consumes those buffered keys instantly, so the final status line appears and vanishes before anyone can read it.

**Diagnosis.** Observe the recorder sequence: the confirmation prompt flashes, then the window closes, and the terminal returns without ever displaying the `применено` or `отменено, файл не изменённый` message. Running the same command outside of `switch.bat` (e.g. `cargo run -- --record hotkey`) exhibits the same symptom because the input buffer comes from the same underlying console.

**Resolution.** The fix is [`flush_input()`](#flush_input--clearing-the-console-input-buffer), inserted immediately before the record branch returns in `main`. It fetches the stdin handle with `GetStdHandle(STD_INPUT_HANDLE)`, rejects invalid/null handles and any non-`FILE_TYPE_CHAR` target (notably the `NUL` surrogate created when no real console exists), and calls `FlushConsoleInputBuffer`. With the buffer cleared, `pause` genuinely blocks for the user's next keypress and the result line stays visible long enough to read. If it still fails, check that the handler path is reached (it is guarded by `#[cfg(windows)]`) and that the input handle type is indeed `FILE_TYPE_CHAR` — a non-console handle causes an early return by design, which is acceptable because in that case the messages have already been printed.

**Section sources**
- [crates/win/src/console.rs:179-199](file://crates/win/src/console.rs#L179-L199)
- [crates/app/src/main.rs:343-350](file://crates/app/src/main.rs#L343-L350)

## Conclusion

`crates/win/src/console.rs` is a small, tightly-scoped module that resolves a genuinely tricky interaction between several separate concerns:

1. The `windows_subsystem = "windows"` attribute on `switch.exe`, which removes the console entirely on double-click.
2. The expectation from `switch.bat` and users that prompts and diagnostics remain visible in the `cmd` window that launched the program.
3. External capture tools (batch `for /f`, PowerShell `-Redirect`, `cargo test`) that expect unmodified pipe/file handles and will break if they are swapped for console devices.
4. The interactive recorder's focus-stealing behavior, which leaks keystrokes into the console stdin buffer and makes the final confirmation line disappear before it can be read.

It achieves all of these through four explicit mechanisms: an early-exit fast path for already-console processes, an `ATTACH_PARENT_PROCESS` attempt, a redirect-aware per-stream replacement loop, a recorded `(attached, replaced)` memo that carries semantic context beyond what handle type inspection can reveal, and an optional buffer-clearing call that neutralizes leaked keystrokes after recording. The side effect of clearing the Win32 last-error code is a deliberate integration boundary that prevents `instance.rs` from misreading stale failures. The `--stdio-probe` diagnostic surface, together with the harness-preservation unit test, provides operational visibility without changing production behaviour.

For maintainers extending the module, the recommended approach is to preserve the ordering invariant — console device first, `NUL` second, always honor `redirected()` output first — and to record any new semantic outcome in the `PREPARED` tuple if it affects downstream diagnostics. New Win32 cleanup steps should follow the existing pattern of resetting `SetLastError` afterwards so that unrelated modules continue to see a clean error state.

[No sources needed since this section summarizes without analyzing specific files]
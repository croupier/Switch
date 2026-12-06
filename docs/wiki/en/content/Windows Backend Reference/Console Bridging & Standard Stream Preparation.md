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

The module provides `prepare_stdio()`, called as the very first statement inside `main`, which inspects the running environment and decides which of four startup scenarios applies — a real console process (`cargo run`), a console launched from `cmd`, a GUI double-click, or a scheduler-run with no console — and prepares the standard streams accordingly, preserving any redirections that capture tools depend on.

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
    Console --> Ctx
    Console -->|"AttachConsole"| Ctx
    Console -->|"CreateFileW"| Conout
    Console -->|"CreateFileW"| Conin
    Console -->|"CreateFileW"| Nul
    Lib --> Instance
    Lib --> Hook
    Lib --> Clipboard
    Cmd --> AppMain
```

**Diagram sources**
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

**Section sources**
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Core Components

The module exposes exactly two public entry points and one static memo:

| Symbol | Kind | Visibility | Purpose |
| --- | --- | --- | --- |
| `prepare_stdio()` | Function | `pub` | Inspect the runtime environment, optionally attach to the parent console, and replace `stdin`/`stdout`/`stderr` with safe devices while honoring existing redirections. Idempotent. |
| `probe()` | Function | `pub` | Emit a single diagnostic line describing what the process actually sees for the console window and each standard stream. Used by the `--stdio-probe` flag. |
| `PREPARED` | `static` | `use` only (inner scope) | A `OnceLock<(bool, u8)>` memo recording whether the parent console was attached and how many handles were replaced. |

Additionally, the module defines two inner helpers:

| Symbol | Kind | Visibility | Purpose |
| --- | --- | --- | --- |
| `open_device(name, write)` | Function | `use` only | Open a Win32 named console/device object (`CONIN$`, `CONOUT$`, `NUL`) via `CreateFileW`, filtering `INVALID_HANDLE_VALUE` down to `None`. |
| `redirected(which)` | Function | `use` only | Detect whether a given standard handle is a real pipe/file/remote device rather than a console handle, so capture tools are left untouched. |

**Section sources**
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)

## Architecture Overview

At a high level, `prepare_stdio()` performs a short decision tree driven purely by Win32 queries — no allocation, no thread synchronization beyond `OnceLock`, and no blocking I/O. It is invoked once at program start, before any logging, configuration, or hook setup.

```mermaid
flowchart TD
    Start(["prepare_stdio() called"]) --> GetPrepared{"PREPARED already set?"}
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
    ReturnMemo --> End(["Function returns"])
    ReturnTuple --> End
```

**Diagram sources**
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)

## Detailed Component Analysis

### `prepare_stdio()` — idempotent stdio preparation

`prepare_stdio()` is documented in source as idempotent and not required to avoid panicking: the worst case is missing output, not a listener crash. This is why it uses `_` ignores on `PREPARED.get_or_init(...)` and why failed `SetStdHandle` calls simply skip incrementing the counter instead of aborting.

The body follows a strict order:

1. **Acquire the memo slot.** `PREPARED.get_or_init(|| unsafe { ... })` guarantees the closure runs at most once across threads.
2. **Early exit for console processes.** If `GetConsoleWindow().0.is_null()` is false, the process already owns a console (typically `cargo run` from a terminal), so the routine returns `(true, 0)` without touching anything. Owning a console is not the same as owning a visible window — see [The console window is not the terminal window](#the-console-window-is-not-the-terminal-window).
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
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)
- [crates/app/src/main.rs:95-120](file://crates/app/src/main.rs#L95-L120)

**Section sources**
- [crates/win/src/console.rs:90-155](file://crates/win/src/console.rs#L90-L155)
- [crates/app/src/main.rs:95-120](file://crates/app/src/main.rs#L95-L120)

### `open_device(name, write)` — opening `CONIN$`, `CONOUT$`, `NUL`

`open_device` is the low-level bridge between Rust and the Win32 device namespace. It accepts a UTF-8 device name and a write-flag, and returns `Option<HANDLE>`:

- Builds a UTF-16 wide string (`Vec<u16>`) by `encode_utf16()` plus a trailing `0` terminator, compatible with `PCWSTR`.
- Computes access flags: `GENERIC_READ \| GENERIC_WRITE` when `write` is `true`, otherwise `GENERIC_READ` alone.
- Opens with `OPEN_EXISTING`, `FILE_ATTRIBUTE_NORMAL`, and `SHARE_READ_WRITE`.
- Filters `INVALID_HANDLE_VALUE` down to `None` using `.ok().filter(|handle| !handle.is_invalid())`.

The share-mode constant deserves emphasis. Consoles are shared resources — `cmd`, a PowerShell tab, and multiple child processes may hold references to the same `CONOUT$` buffer concurrently. Opening with exclusive access would fail outright, which is why the module defines `SHARE_READ_WRITE` as `FILE_SHARE_READ | FILE_SHARE_WRITE`.

Because `CONOUT$` and `NUL` are opened with the same parameters except for the device name, their returned `HANDLE`s are of type `CHAR` (console character buffers), indistinguishable from an inherited console handle by type inspection alone. This is precisely why `prepare_stdio()` records the recorded `attached` and `replaced` counts in `PREPARED` — those are the only reliable signals of which of the two paths was taken.

```mermaid
classDiagram
    class ConsoleModule {
        +prepare_stdio() void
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
- [crates/win/src/console.rs:1-187](file://crates/win/src/console.rs#L1-L187)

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

- `console={true|false}` — whether `GetConsoleWindow()` returned a non-null handle. This reports the *console object*, not a window the user can see; under ConPTY the handle belongs to an invisible helper window.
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
- [crates/win/src/console.rs:157-187](file://crates/win/src/console.rs#L157-L187)
- [crates/app/src/main.rs:95-115](file://crates/app/src/main.rs#L95-L115)

**Section sources**
- [crates/win/src/console.rs:157-187](file://crates/win/src/console.rs#L157-L187)

### The `PREPARED` memo — why the tuple is kept

The module stores `(bool, u8)` in a `OnceLock` rather than relying solely on handle inspection. The reason is type indistinguishability:

| Scenario | `GetFileType` result for output handle | Distinguishing signal |
| --- | --- | --- |
| Inherited console handle | `FILE_TYPE_CHAR` | `attached = true` |
| `CONOUT$` explicitly opened | `FILE_TYPE_CHAR` | `attached = true` and `replaced > 0` |
| `NUL` opened | `FILE_TYPE_CHAR` | `replaced > 0` with `attached = false` |

Because all three yield the same `CHAR` handle type, the only way to tell whether the process attached to a real console versus fell back to `NUL` is the recorded counts. This distinction matters for diagnostics and for callers who want to know how much interception occurred. The memo is also naturally idempotent: calling `prepare_stdio()` twice computes once and reuses the result.

**Section sources**
- [crates/win/src/console.rs:94-98](file://crates/win/src/console.rs#L94-L98)
- [crates/win/src/console.rs:90-155](file://crates/win/src/console.rs#L90-L155)

### Side effect: `SetLastError(WIN32_ERROR(0))`

The final statement of `prepare_stdio()`'s initialization closure calls `SetLastError(WIN32_ERROR(0))`. This clears any error code that might have been left behind by `AttachConsole` or `CreateFileW`. Without it, a subsequent Win32 call in another module — notably `instance.rs`, which reads `GetLastError()` immediately after `CreateMutexW` — could interpret a stale error as its own failure. Clearing it unconditionally is safe here because the caller did not request an error-indicating return value for this call.

**Section sources**
- [crates/win/src/console.rs:145-148](file://crates/win/src/console.rs#L145-L148)
- [crates/win/src/instance.rs:46-70](file://crates/win/src/instance.rs#L46-L70)

## Dependency Analysis

`console.rs` depends only on the official Windows SDK bindings. Its dependency direction is strictly downward into Win32; nothing in the rest of the codebase depends on it except through `lib.rs` re-exports.

```mermaid
graph LR
    Console["console.rs"]
    Win32Foundation["Win32::Foundation<br/>HANDLE, WIN32_ERROR"]
    FileSystem["Win32::Storage::FileSystem<br/>CreateFileW, GetFileType,<br/>OPEN_EXISTING, SHARE_*"]
    ConsoleApi["Win32::System::Console<br/>AttachConsole, GetStdHandle,<br/>GetConsoleWindow, SetStdHandle"]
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
| `crates/win/src/lib.rs` | `mod console;` | Declares the module; no additional re-export beyond `pub mod console`. |

Note that `main.rs` applies `#![cfg_attr(windows, windows_subsystem = "windows")]` at the top of its translation unit, marking the entire binary as a GUI process. This is what makes `prepare_stdio()` necessary in the first place.

**Section sources**
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)
- [crates/app/src/main.rs:95-120](file://crates/app/src/main.rs#L95-L120)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Performance Considerations

- `prepare_stdio()` is O(1) in practice: at most three `GetStdHandle`/`GetFileType` calls plus up to three `CreateFileW` and three `SetStdHandle` calls, all synchronous and extremely fast. It runs exactly once thanks to `OnceLock`.
- No heap allocations occur beyond the temporary UTF-16 vectors constructed per device open attempt, and those are freed immediately.
- `PROBE()` allocates a formatted `String` once per invocation; this is only exercised explicitly via `--stdio-probe`, so cost is negligible.
- Because `SetStdHandle` succeeds atomically and the whole init is serialized by `OnceLock`, there are no race windows where one thread sees partially prepared streams.

[No sources needed since this section provides general guidance derived from the analysis above]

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
- [crates/win/src/console.rs:189-187](file://crates/win/src/console.rs#L189-L187)

### Symptom: `instance.rs` reports a spurious failure after `prepare_stdio()`

**Cause.** Stale Win32 error codes from a failed `AttachConsole` or `CreateFileW` inside the initialization closure.

**Resolution.** The module now calls `SetLastError(WIN32_ERROR(0))` at the end of initialization specifically to prevent this. If a new Win32 call is added inside the closure, ensure it happens before the `SetLastError` zeroing, or re-zero afterwards. `instance.rs` reads `GetLastError()` right after `CreateMutexW`, so it expects a clean slate.

**Section sources**
- [crates/win/src/console.rs:145-148](file://crates/win/src/console.rs#L145-L148)
- [crates/win/src/instance.rs:46-70](file://crates/win/src/instance.rs#L46-L70)

## Conclusion

`crates/win/src/console.rs` is a small, tightly-scoped module that resolves a genuinely tricky interaction between three separate concerns:

1. The `windows_subsystem = "windows"` attribute on `switch.exe`, which removes the console entirely on double-click.
2. The expectation from `switch.bat` and users that prompts and diagnostics remain visible in the `cmd` window that launched the program.
3. External capture tools (batch `for /f`, PowerShell `-Redirect`, `cargo test`) that expect unmodified pipe/file handles and will break if they are swapped for console devices.

It achieves all three through four explicit mechanisms: an early-exit fast path for already-console processes, an `ATTACH_PARENT_PROCESS` attempt, a redirect-aware per-stream replacement loop, and a recorded `(attached, replaced)` memo that carries semantic context beyond what handle type inspection can reveal. The side effect of clearing the Win32 last-error code is a deliberate integration boundary that prevents `instance.rs` from misreading stale failures. The `--stdio-probe` diagnostic surface, together with the harness-preservation unit test, provides operational visibility without changing production behaviour.

For maintainers extending the module, the recommended approach is to preserve the ordering invariant — console device first, `NUL` second, always honor `redirected()` output first — and to record any new semantic outcome in the `PREPARED` tuple if it affects downstream diagnostics.

[No sources needed since this section summarizes without analyzing specific files]

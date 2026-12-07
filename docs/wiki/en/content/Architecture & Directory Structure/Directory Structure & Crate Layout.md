# Directory Structure & Crate Layout

<cite>
**Referenced Files in This Document**
- [Cargo.toml](file://Cargo.toml)
- [switch.bat](file://switch.bat)
- [.gitignore](file://.gitignore)
- [.gitattributes](file://.gitattributes)
- [crates/core/Cargo.toml](file://crates/core/Cargo.toml)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/app/Cargo.toml](file://crates/app/Cargo.toml)
- [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml)
- [crates/core/src/lib.rs](file://crates/core/src/lib.rs)
- [crates/core/src/hotkey.rs](file://crates/core/src/hotkey.rs)
- [crates/core/src/input.rs](file://crates/core/src/input.rs)
- [crates/core/src/engine.rs](file://crates/core/src/engine.rs)
- [crates/core/src/config.rs](file://crates/core/src/config.rs)
- [crates/core/src/action.rs](file://crates/core/src/action.rs)
- [crates/core/src/journal.rs](file://crates/core/src/journal.rs)
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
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

## Introduction

This document describes the top-level layout of the QEX Switch workspace and explains why every crate lives under `crates/`. It covers the workspace definition in the root `Cargo.toml` (resolver "3", members list, `[workspace.package]` version/edition, and shared `[workspace.dependencies]`), how each child crate pins `serde`, `thiserror`, `chrono`, and the feature subset of `windows`, and the four-crate dependency graph.

The workspace is split into four crates:

| Crate | Responsibility |
| --- | --- |
| `switch-core` | Rule engine, hotkey spec parser, recode tables, config loader, journal; no internal dependencies. |
| `switch-win` | `InputBackend` Win32 implementation: hook/inject/clipboard/console/instance/ipc/focus/window/vk. |
| `switch-app` | `switch.exe` CLI parsing, recorder, tray. |
| `stub` | `stub.exe` debug action. |

**Section sources**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)

## Project Structure

All Rust code is located under `crates/`. The repository root contains only workspace configuration and launch helpers. The table below summarizes each file's role.

| Path | Role |
| --- | --- |
| `Cargo.toml` | Workspace definition: resolver = "3", members, package defaults, shared dependencies. |
| `Cargo.lock` | Locked dependency tree produced by Cargo. |
| `crates/core/` | Platform-independent rule engine, hotkey spec, recode tables, config, journal, actions. |
| `crates/win/` | Windows-specific backend implementing `switch_core::input::InputBackend`. |
| `crates/app/` | `switch.exe` CLI, recorder, tray icon; target `[[bin]] name = "switch"`. |
| `crates/stub/` | `stub.exe` debug action target `[[bin]] name = "stub"`. |
| `switch.bat` | Windows menu launcher that finds `switch.exe` and probes config/log paths. |
| `.gitignore` | Ignores `/target`, `/app`, `/.sandbox`, and `*.log`. |
| `.gitattributes` | EOL rules: LF for text, CRLF for `*.bat`, binary for `*.exe`/`*.png`. |

The rationale for `crates/` is straightforward: it isolates library crates from the workspace root, keeping build artifacts (`/target`) out of source control while giving every crate its own `Cargo.toml`. The root `Cargo.toml` declares `members` explicitly so Cargo knows which directories are part of the workspace.

```mermaid
graph TB
    Root["Cargo.toml<br/>workspace resolver 3"]
    Core["crates/core<br/>switch-core"]
    Win["crates/win<br/>switch-win"]
    App["crates/app<br/>switch-app / switch.exe"]
    Stub["crates/stub<br/>switch-stub / stub.exe"]
    Bat["switch.bat"]
    GitIgnore[".gitignore"]
    GitAttr[".gitattributes"]

    Root --> Core
    Root --> Win
    Root --> App
    Root --> Stub
    Bat --> App
    Root --> GitIgnore
    Root --> GitAttr
```

**Diagram sources**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [switch.bat:1-118](file://switch.bat#L1-L118)

**Section sources**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [.gitignore:1-4](file://.gitignore#L1-L4)
- [.gitattributes:1-4](file://.gitattributes#L1-L4)
- [switch.bat:1-118](file://switch.bat#L1-L118)

## Core Components

### Root workspace crate `Cargo.toml`

The root manifest defines the workspace shape:

- `resolver = "3"` — uses the Cargo resolver v3, which is required by `thiserror` 2.x and `windows` 0.62.
- `members` lists the four crates in dependency order: `crates/core`, `crates/win`, `crates/app`, `crates/stub`.
- `[workspace.package]` sets `version = "0.1.0"` and `edition = "2024"` so children inherit them via `version.workspace = true` / `edition.workspace = true`.
- `[workspace.dependencies]` centralizes shared deps: `serde` (version "1", `derive`), `serde_json` (version "1", `preserve_order`), `thiserror` ("2"), `chrono` ("0.4", default-features off, features `std` + `clock`), plus the full `windows` dependency.

The `windows` dependency pins a precise feature subset instead of enabling all features. The enabled features are: `Win32_Foundation`, `Win32_UI_Input_KeyboardAndMouse`, `Win32_UI_WindowsAndMessaging`, `Win32_System_LibraryLoader`, `Win32_Security`, `Win32_System_Threading`, `Win32_System_DataExchange`, `Win32_System_Memory`, `Win32_System_Ole`, `Win32_System_Com`, `Win32_System_Com_StructuredStorage`, `Win32_System_Graphics_Gdi`, `Win32_System_Console`, and `Win32_Storage_FileSystem`. Each corresponds to an actual usage:

| Feature | Why it is needed |
| --- | --- |
| `Win32_Foundation` | Base types such as `HWND`, `HANDLE`, `HGLOBAL`. |
| `Win32_UI_Input_KeyboardAndMouse` | `SendInput` and key/mouse event structures. |
| `Win32_UI_WindowsAndMessaging` | `MessageBoxW`, message loops, window messages. |
| `Win32_System_LibraryLoader` | Dynamic loading of system DLLs. |
| `Win32_Security` | `CreateMutexW` signature references `SECURITY_ATTRIBUTES`. |
| `Win32_System_Threading` | Thread primitives used by IPC. |
| `Win32_System_DataExchange` | `OpenClipboard`/`SetClipboardData`/`EnumClipboardFormats`. |
| `Win32_System_Memory` | `GlobalAlloc`/`GlobalLock`/`GlobalSize` for `CF_UNICODETEXT`. |
| `Win32_System_Ole` | Full clipboard snapshot via `OleGetClipboard`. |
| `Win32_System_Com` | `IDataObject`, `FORMATETC`, `STGMEDIUM`. |
| `Win32_System_Com_StructuredStorage` | Required struct union field `STGMEDIUM.hGlobal`; also needs `Graphics_Gdi`. |
| `Win32_System_Graphics_Gdi` | GDI surface support for structured storage. |
| `Win32_System_Console` | Console subsystem (attach console, `CONOUT$`/`CONIN$`/`NUL`). |
| `Win32_Storage_FileSystem` | `CreateFileW` for console handles. |

**Section sources**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)

### `switch-core` crate

`crates/core/Cargo.toml` declares `name = "switch-core"` and inherits `version`/`edition` from the workspace. Its only dependencies are `serde`, `serde_json`, `thiserror`, and `chrono` — all pulled from `[workspace.dependencies]` via `workspace = true`.

`lib.rs` re-exports `Config`, `Engine`, `Fire`, `Outcome`, `Rule`, `RuleKind` from the engine, `KeyId`, `PhysicalKey`, `Side`, `Spec`, `SpecError` from the hotkey module, and `BackendError`, `Control`, `EventHandler`, `InputBackend`, `KeyEvent` from input. This means `switch-core` exposes a platform-agnostic API that concrete backends must implement.

**Section sources**
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/core/src/lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)

### `switch-win` crate

`crates/win/Cargo.toml` names `switch-win` and inherits version/edition. It depends on `switch-core`, `thiserror`, and `windows` (all `workspace = true`). Notably, it does **not** declare `serde` or `chrono` because the Windows backend only needs the hotkey/input types from `switch-core`.

`lib.rs` implements `InputBackend` as `WindowsBackend`, exposing `listen` (via `KeyboardHook`) and `inject` (via `inject::send_keys`). It also exports `stop_listen()`, a process-wide helper that shuts down the singleton hook without needing an instance — this is required by the console recording mode where the hook thread must be woken up even when the user has stopped typing.

**Section sources**
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

### `switch-app` crate

`crates/app/Cargo.toml` names `switch-app` and declares `[[bin]] name = "switch" path = "src/main.rs"`. Its standard dependencies include `switch-core`, `chrono`, `serde`, and `serde_json`. Under `[target.'cfg(windows)'.dependencies]` it adds `switch-win` and the `windows` crate, plus `tray-icon = "0"` for the tray icon (which shares the same `windows` background as the project). The `windows` crate here is required because the tray loop calls `GetMessageW` directly.

Note that `switch-app` does **not** pin a separate `windows` feature list — it inherits the whole `[workspace.dependencies.windows]` definition exactly as declared in the root manifest.

**Section sources**
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/app/src/main.rs:1-124](file://crates/app/src/main.rs#L1-L124)

### `stub` crate

`crates/stub/Cargo.toml` names `switch-stub` and declares `[[bin]] name = "stub" path = "src/main.rs"`. It depends only on `switch-core` and, under `[target.'cfg(windows)'.dependencies]`, `windows`. The `windows` crate is used here solely to call `MessageBoxW` for the optional popup, gated by `#[cfg(windows)]`.

**Section sources**
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)

## Architecture Overview

The four crates form a strict layered dependency graph. `switch-core` has zero internal dependencies — it defines the contract. `switch-win` depends on `switch-core` plus `windows`. `switch-app` depends on both `switch-core` and `switch-win`. `stub` depends only on `switch-core`.

```mermaid
graph TD
    Core["switch-core<br/>crates/core"]
    Win["switch-win<br/>crates/win"]
    App["switch-app<br/>crates/app / switch.exe"]
    Stub["switch-stub<br/>crates/stub / stub.exe"]

    Core -- "no internal deps" --> Core
    Win -- "depends on switch-core" --> Core
    Win -- "depends on windows crate" --> Core
    App -- "depends on switch-core" --> Core
    App -- "depends on switch-win" --> Win
    App -- "depends on windows crate" --> Win
    Stub -- "depends on switch-core" --> Core
```

**Diagram sources**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [crates/core/Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)

## Detailed Component Analysis

### Crate Responsibilities Table

| Crate | Binary | Internal Dependencies | External Dependencies | Key Modules |
| --- | --- | --- | --- | --- |
| `switch-core` | none | none | serde, serde_json, thiserror, chrono | action, config, engine, hotkey, input, journal, recode |
| `switch-win` | none | `switch-core` | thiserror, windows | clipboard, console, focus, hook, inject, instance, ipc, vk, window |
| `switch-app` | `switch.exe` | `switch-core`, `switch-win` | chrono, serde, serde_json, windows, tray-icon | main, record, (tray) |
| `stub` | `stub.exe` | `switch-core` | windows | main |

**Section sources**
- [crates/core/src/lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/app/src/main.rs:1-124](file://crates/app/src/main.rs#L1-L124)
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)

### Module-Level Class Diagram for `switch-core`

The core library exposes a small number of well-defined modules. The diagram below shows their relationships.

```mermaid
classDiagram
    class Config {
        +String hotkey
        +String double_hotkey
        +u64 double_press_window_ms
        +bool consume
        +Vec~Action~ actions
    }
    class Action {
        +String program
        +Vec~String~ args
        +BTreeMap env
    }
    class Engine {
        +Rules rules
        +Fire fire(spec, keys) Outcome
    }
    class Rule {
        +RuleKind kind
        +Spec spec
        +u8 press_count
        +u64 window_ms
        +bool consume
    }
    class Hotkey {
        +KeyId key_id
        +PhysicalKey physical_key
        +Side side
        +Spec spec
    }
    class InputBackend {
        <<trait>>
        +listen(on_event) Result
        +inject(keys, down) Result
    }
    class KeyEvent {
        +PhysicalKey key
        +bool down
        +bool injected
        +u64 at_ms
    }
    class Journal {
        +PathBuf path
        +open(path, mirror) Journal
        +stamp() String
    }
    class Recode {
        +recode_selection(text, rules) Outcome
    }

    Config --> Action : "contains"
    Engine --> Rule : "uses"
    Rule --> Spec : "parses"
    InputBackend --> KeyEvent : "emits"
    Journal --> Action : "logs events"
    Recode --> Action : "runs action after recoding"
```

**Diagram sources**
- [crates/core/src/lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [crates/core/src/config.rs:1-40](file://crates/core/src/config.rs#L1-L40)
- [crates/core/src/engine.rs:1-40](file://crates/core/src/engine.rs#L1-L40)
- [crates/core/src/hotkey.rs:1-60](file://crates/core/src/hotkey.rs#L1-L60)
- [crates/core/src/input.rs:1-50](file://crates/core/src/input.rs#L1-L50)
- [crates/core/src/journal.rs:1-40](file://crates/core/src/journal.rs#L1-L40)

### `switch-win` Backend Class Diagram

```mermaid
classDiagram
    class InputBackend {
        <<trait>>
        +listen(on_event) Result
        +inject(keys, down) Result
    }
    class KeyboardHook {
        +listen(handler) Result
        +quit()
    }
    class WindowsBackend {
        -hook: KeyboardHook
        +new() WindowsBackend
        +default() WindowsBackend
    }
    class Inject {
        +send_keys(keys, down) Result
    }

    WindowsBackend ..|> InputBackend : "implements"
    WindowsBackend --> KeyboardHook : "holds"
    WindowsBackend --> Inject : "delegates inject"
```

**Diagram sources**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/core/src/input.rs:1-50](file://crates/core/src/input.rs#L1-L50)

### `switch.exe` Main Flow Sequence Diagram

The `main()` function in `crates/app/src/main.rs` performs argument parsing, config loading, journal opening, and then runs the listener/recorder. The sequence below reflects the actual call chain.

```mermaid
sequenceDiagram
    participant User as "User / switch.bat"
    participant Main as "main() in switch.exe"
    participant Args as "parse_args()"
    participant Cfg as "config::load()"
    participant Jnl as "Journal::open()"
    participant Run as "run() & listen()"
    participant Hook as "KeyboardHook.listen()"
    participant Engine as "Engine.fire()"
    participant Act as "action::resolve()"

    User->>Main: start switch.exe [args]
    Main->>Main: prepare_stdio() (cfg windows)
    Main->>Args: parse_args(env::args().skip(1))
    Args-->>Main: Options
    alt --help / --print-config / --print-log
        Main-->>User: print and exit
    else normal run
        Main->>Cfg: load(opts.config)
        Cfg-->>Main: LoadedConfig
        Main->>Jnl: Journal::open(resolve(dir, log_file), true)
        Jnl-->>Main: Journal
        Main->>Run: run(&loaded, &journal, &opts)
        Run->>Hook: listen(on_event)
        Hook->>Engine: dispatch KeyEvent
        Engine->>Act: resolve(action, config_dir, exe_dir)
        Act-->>Engine: ResolvedAction
        Engine-->>Hook: Control::{Pass,Consume,Stop}
    end
```

**Diagram sources**
- [crates/app/src/main.rs:1-124](file://crates/app/src/main.rs#L1-L124)
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/core/src/config.rs:1-40](file://crates/core/src/config.rs#L1-L40)
- [crates/core/src/action.rs:1-40](file://crates/core/src/action.rs#L1-L40)

### `stub.exe` Debug Action Flow

The `stub` binary reads environment variables set by `switch-app` (`QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, `QEX_AT_MS`) and writes a stamped line to either stdout or an append-mode log file, optionally showing a Windows message box.

```mermaid
flowchart TD
    Start([stub main]) --> ParseArgs["Parse --log / --popup / --note / --help"]
    ParseArgs --> HasHelp{"--help?"}
    HasHelp -->|Yes| PrintHelp["eprintln help and return"]
    HasHelp -->|No| BuildLine["Build log line with stamp(), pid, env vars"]
    BuildLine --> HasLog{"--log specified?"}
    HasLog -->|Yes| OpenLog["OpenOptions create append truncate=false open(path)"]
    OpenLog --> WriteLog["writeln(line) or eprintln error"]
    HasLog -->|No| SkipLog["Skip file write"]
    WriteLog --> PrintLine["println(line)"]
    SkipLog --> PrintLine
    PrintLine --> HasPopup{"--popup?"}
    HasPopup -->|Yes| ShowPopup["MessageBoxW (Windows) or eprintln"]
    HasPopup -->|No| End([Exit])
    ShowPopup --> End
    PrintHelp --> End
```

**Diagram sources**
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)

**Section sources**
- [crates/app/src/main.rs:1-124](file://crates/app/src/main.rs#L1-L124)
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)

## Dependency Analysis

### Per-Crate `windows` Feature Usage

Only two crates enable `windows`: `switch-win` and `switch-app`, and both obtain it entirely from `[workspace.dependencies]` in the root `Cargo.toml`. No crate overrides or narrows the feature list, which means every feature listed in the root manifest is transitively available wherever `windows` is used:

- `switch-win` uses `win32_input`, `win32_window_and_messaging`, `win32_system_dataexchange`, `win32_system_memory`, `win32_system_ole`, `win32_system_com_*`, `win32_system_gdi`, `win32_system_console`, and `win32_storage_filesystem`.
- `switch-app` uses `windows` indirectly through `switch-win` (the crate itself declares `windows.workspace = true` under `[target.'cfg(windows)'.dependencies]`), and additionally calls `GetMessageW` directly through `windows`.
- `stub` uses `windows` only for `MessageBoxW`, gated by `#[cfg(windows)]`.

Why `windows_subsystem = "windows"` is applied to the app binary: the attribute is declared on `crates/app/src/main.rs` with `#![cfg_attr(windows, windows_subsystem = "windows")]`. This marks the `switch.exe` process as a GUI process so that double-clicking the executable does not open a console window. The same file still prepares stdio via `prepare_stdio()` from `switch-win::console` so that output reaches either the parent console (when launched from `switch.bat`) or `NUL` (when launched by double-click).

Non-crate files affecting build/launch semantics:

| File | Effect |
| --- | --- |
| `.gitignore` | Excludes `/target`, `/app`, `/.sandbox`, and `*.log` so build artifacts and runtime logs never enter revision control. |
| `.gitattributes` | Forces LF line endings for text files except `*.bat` (CRLF); treats `*.exe`/`*.png` as binary. This keeps git diffs clean across platforms. |
| `switch.bat` | Locates `switch.exe` in `app\` first, then `target\release`, then `target\debug`; probes `--print-config` and `--print-log` to resolve relative paths; launches the GUI binary via `start /wait` so interactive menus work correctly. |

```mermaid
graph LR
    Root["root Cargo.toml<br/>[workspace.dependencies] windows"]
    SWin["switch-win<br/>windows.workspace = true"]
    SApp["switch-app<br/>windows.workspace = true (cfg windows)"]
    Stub["switch-stub<br/>windows.workspace = true (cfg windows)"]

    Root --> SWin
    Root --> SApp
    Root --> Stub
```

**Diagram sources**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)
- [crates/stub/Cargo.toml:1-14](file://crates/stub/Cargo.toml#L1-L14)

**Section sources**
- [Cargo.toml:1-42](file://Cargo.toml#L1-L42)
- [.gitignore:1-4](file://.gitignore#L1-L4)
- [.gitattributes:1-4](file://.gitattributes#L1-L4)
- [switch.bat:1-118](file://switch.bat#L1-L118)
- [crates/app/src/main.rs:1-10](file://crates/app/src/main.rs#L1-L10)

## Performance Considerations

- The `windows` crate is compiled with an explicit, narrow feature list rather than enabling everything. This keeps the generated bindings small and reduces compile time significantly compared to `* = true`.
- `chrono` is imported with `default-features = false` and only `std` + `clock`, avoiding the heavy regex-backed formatting feature that is unused.
- `thiserror` 2.x requires resolver v3, which is already declared, so there are no compatibility shims.
- Because `switch-core` has no internal dependencies, its compilation is extremely fast and can be cached aggressively.
- Relative `path = "crates/..."` dependencies mean Cargo never consults the registry for these crates, avoiding network lookups during local builds.

## Troubleshooting Guide

Common build/launch issues and their causes, drawn from the actual configuration:

1. **"Binary switch.exe not found"** — `switch.bat` cannot locate `app\switch.exe`, `target\release\switch.exe`, or `target\debug\switch.exe`. Resolve by running `cargo build --release` (or plain `cargo build` for the debug profile). Building the whole workspace with one `--workspace` invocation is not a fix: it unifies the `windows` crate features and produces a `switch.exe` that dies in the loader with `0xC0000139`. The script then queries `--print-config` and `--print-log` to avoid hardcoding paths.

2. **"Program did not return config path"** — `--print-config` returned nothing. This usually means the built binary could not initialize stdio; confirm the binary actually ran (check if a new process appears) and that `prepare_stdio()` succeeded.

3. **Hotkey not reaching applications** — the `consume` flag controls whether the event is hidden from apps. Use `--consume` to force hiding even when the config says otherwise, or inspect the journal path from `--print-log`.

4. **Stub debug action not logging** — pass `--log <path>` to `stub.exe`; it opens the file with `create(true)`/`append(true)`/`truncate(false)`. If the path is invalid, errors are printed to stderr.

5. **Console not visible when double-clicking** — expected behavior. `windows_subsystem = "windows"` removes the console; use `switch.bat` to get a console shell, or run from an existing terminal.

**Section sources**
- [switch.bat:1-118](file://switch.bat#L1-L118)
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)
- [crates/app/src/main.rs:1-124](file://crates/app/src/main.rs#L1-L124)

## Conclusion

The QEX Switch workspace follows a clean, layered design: `crates/core` is a fully self-contained, platform-independent rule engine; `crates/win` supplies a single `InputBackend` Win32 implementation gated behind a precise `windows` feature subset; `crates/app` wires the CLI, recorder, and tray around those abstractions; and `crates/stub` provides a minimal debug action. All crates live under `crates/` and are discovered by the root `[workspace]` members list, with `path = "crates/..."` resolving locally so no `docsrs` publish surface is required. The root `Cargo.toml` centralizes versions and the `windows` feature set, ensuring every crate pins identical dep variants. Non-crate files (`switch.bat`, `.gitignore`, `.gitattributes`) complete the picture by making build, launch, and version-control semantics consistent across developers.

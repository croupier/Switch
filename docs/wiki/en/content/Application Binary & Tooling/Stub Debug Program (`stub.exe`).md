# Stub Debug Program (`stub.exe`)

<cite>
**Referenced Files in This Document**   
- [crates/stub/src/main.rs](file://crates/stub/src/main.rs)
- [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml)
- [crates/stub/build.rs](file://crates/stub/build.rs)
- [assets/version-info-build.rs](file://assets/version-info-build.rs)
- [assets/version-info.rc.in](file://assets/version-info.rc.in)
- [crates/core/src/action.rs](file://crates/core/src/action.rs)
- [installer/build.ps1](file://installer/build.ps1)
- [installer/product.wxs](file://installer/product.wxs)
- [Cargo.toml](file://Cargo.toml)
</cite>

## Table of Contents

1. [Introduction](#introduction)
2. [Project Structure](#project-structure)
3. [Core Components](#core-components)
4. [Architecture Overview](#architecture-overview)
5. [Detailed Component Analysis](#detailed-component-analysis)
6. [Dependency Analysis](#dependency-analysis)
7. [Distribution and Installation Surface](#distribution-and-installation-surface)
8. [Performance Considerations](#performance-considerations)
9. [Troubleshooting Guide](#troubleshooting-guide)
10. [Conclusion](#conclusion)
11. [Appendices](#appendices)

## Introduction

`crates/stub/src/main.rs` builds the minimal executable `stub.exe` shipped with this Switch project as a proof-of-hook action. Its purpose is simple and specific: confirm that a hotkey event successfully reached the application layer and that the surrounding code delivered its match context. The program does not perform real work such as copying text, launching programs, or modifying focus; it only records what it received and exits quickly.

The program receives no meaningful data through ordinary command-line arguments. Instead, it treats four environment variables as the canonical API surface for an action invocation:

- `QEX_RULE`: the rule kind as a string.
- `QEX_SPEC`: the raw spec string used to select the fire.
- `QEX_KEYS`: physical-key display names joined by `+`.
- `QEX_AT_MS`: timestamp in milliseconds when the action was fired.

These variables are populated by the host crate's action runner in `crates/core/src/action.rs`. Because stub reads them directly from the process environment, stub works identically whether invoked from the host process or from another launcher that respects the same contract.

Stub is part of the released Windows package installed by the installer. It is built alongside `switch.exe` and `switch-ui.exe`, placed in the staged `%LOCALAPPDATA%\qexSwitcher` directory, embedded into the per-user MSI produced by `installer/build.ps1` using WiX v4 (`WixToolset.UI.wixext`), and given version-resource metadata through `crates/stub/build.rs` invoking `assets/version-info-build.rs` with `@NAME=stub`.

**Section sources**
- [crates/stub/src/main.rs:1-9](file://crates/stub/src/main.rs#L1-L9)
- [crates/core/src/action.rs:69-82](file://crates/core/src/action.rs#L69-L82)
- [installer/product.wxs:52-58](file://installer/product.wxs#L52-L58)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)

## Project Structure

Stub is one member of the workspace root and depends on `switch-core` only through its journal helper. It declares a single binary target named `stub` whose entry point is `src/main.rs`. A Windows-only dependency enables `MessageBoxW`, and a Windows-only build dependency includes `embed-resource`, which is skipped on Linux because `rc.exe` is unavailable there.

```mermaid
graph TB
    Workspace["Workspace root<br/>Cargo.toml"]
    Core["switch-core crate"]
    Win["switch-win crate"]
    App["switch-app crate"]
    Stub["switch-stub crate<br/>builds stub.exe"]
    BuildRS["crates/stub/build.rs"]
    VersionBuilder["assets/version-info-build.rs"]
    RCTemplate["assets/version-info.rc.in"]
    Installer["installer/product.wxs"]
    PSBuild["installer/build.ps1"]
    ActionRunner["core::action.run"]
    Journal["core::journal::stamp()"]
    MessageBox["Windows.MessageBoxW"]
    
    Workspace --> Core
    Workspace --> Win
    Workspace --> App
    Workspace --> Stub
    Stub --> BuildRS
    BuildRS --> VersionBuilder
    VersionBuilder --> RCTemplate
    Stub --> Core
    PSBuild --> Installer
    Installer --> Stub
    ActionRunner --> Journal
    Stub --> Journal
    Stub --> MessageBox
```

**Diagram sources**
- [Cargo.toml:1-10](file://Cargo.toml#L1-L10)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [assets/version-info-build.rs:1-75](file://assets/version-info-build.rs#L1-L75)
- [assets/version-info.rc.in:1-46](file://assets/version-info.rc.in#L1-L46)
- [installer/product.wxs:52-58](file://installer/product.wxs#L52-L58)

**Section sources**
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)
- [Cargo.toml:1-10](file://Cargo.toml#L1-L10)

## Core Components

### Command-line options

Arguments are consumed positionally after skipping the program name. The parser maintains three state values while iterating once over `env::args().skip(1)`.

| Option | Kind | Behavior | Fallback behavior |
|---|---|---|---|
| `--log <file>` | Value flag | Captures the following argument as the log path and appends lines afterward. | No log file is opened if the option is absent or its value is missing. |
| `--popup` | Flag | Enables the native dialog path after normal output. | Nothing happens if omitted. |
| `--note <text>` | Value flag | Replaces the note field of every emitted line. Missing text becomes an empty string. | Empty note on success; otherwise unknown arguments accumulate there too. |
| `-h` / `--help` | Flag | Prints usage to stderr and returns immediately. | Returns without emitting action output. |
| Unknown argument | Accumulated text | Parsed into the trailing position and appended to the note field. | The note may contain unrecognized tokens verbatim. |

The most important behavioral subtlety is the handling of unknown arguments: they do not produce errors. Instead, the parser appends each unrecognized token to `note`. Consequently, `--note`, unknown flags, and extra words can merge into a single note payload. If you rely on strict argument validation, add your own check before the loop consumes `--note`; otherwise treat stub as permissive rather than rejecting input.

**Section sources**
- [crates/stub/src/main.rs:16-27](file://crates/stub/src/main.rs#L16-L27)

### Environment-variable API

The program never parses `QEX_*` directly. It calls `env_or(key, fallback)` for each variable and then formats them into one fixed-width column layout. A failed lookup returns the fallback instead of panicking, so a broken action contract degrades gracefully rather than crashing.

| Variable | Meaning | Default fallback |
|---|---|---|
| `QEX_RULE` | Rule kind returned from the firing engine. | `?` |
| `QEX_SPEC` | Original specification text bound to the rule. | `?` |
| `QEX_KEYS` | Physical keys formatted by the key subsystem and joined with `+`. | `?` |
| `QEX_AT_MS` | Millisecond timestamp supplied by the caller. | `?` |

Because `env_or` uses `unwrap_or_else`, the function evaluates the fallback only on failure. This makes the default fast for correctly executed actions while remaining safe during debugging of early integration problems.

**Section sources**
- [crates/stub/src/main.rs:59-61](file://crates/stub/src/main.rs#L59-L61)
- [crates/core/src/action.rs:69-82](file://crates/core/src/action.rs#L69-L82)

### Log-file handling

When `--log` supplies a path, stub opens it through append semantics:

1. Create the file if it does not exist.
2. Append a single newline-terminated line.
3. Never truncate existing content.
4. Fail open for stdout if opening fails.
5. Emit diagnostics on stderr describing the target path and the underlying error.

This design means repeated hook firings accumulate readable history instead of overwriting prior evidence. However, the current implementation writes exactly one line per process startup. Long-running actions are not expected; if stub must stay alive across multiple firings, additional logic would be required.

**Section sources**
- [crates/stub/src/main.rs:29-52](file://crates/stub/src/main.rs#L29-L52)

### Popup path on Windows

On Windows, `show_popup(text)` converts both the message body and the caption to UTF-16, then calls `MessageBoxW`. The window handle is `None`, so the message has no owner. The style combines `MB_OK | MB_TOPMOST | MB_SETFOREGROUND`, making the dialog:

- Modeless to other threads but visible above other top-level windows.
- Brought to the foreground.
- Non-modal within its own message loop because only one button is requested.

The caption is a fixed human-readable identifier, which helps users distinguish stub popups from unrelated dialogs while inspecting hook behavior.

**Section sources**
- [crates/stub/src/main.rs:63-80](file://crates/stub/src/main.rs#L63-L80)
- [crates/stub/Cargo.toml:9-14](file://crates/stub/Cargo.toml#L9-L14)

## Architecture Overview

`stub.exe` participates in a very small two-part integration surface:

1. The host process resolves the action, prepares environment variables, spawns the program, suppresses inherited standard handles, and ignores its exit output.
2. Stub reads those environment variables, logs once, prints once, optionally shows a popup, and exits.

The most important architectural detail is that the *environment* is the contract, not argv. Stub's argument parser exists only for operator convenience during manual testing and inspection.

```mermaid
sequenceDiagram
    participant User as "User"
    participant Runner as "core::action.run"
    participant Stub as "stub.exe"
    participant Env as "Process environment"
    participant File as "Log file"
    participant UI as "MessageBoxW (Windows)"
    
    User->>Runner: Trigger matching hotkey
    Runner->>Env: Set QEX_RULE, QEX_SPEC,<br/>QEX_KEYS, QEX_AT_MS
    Runner->>Stub: Spawn with inherited environment,<br/>stdout/stderr nullified
    Stub->>Env: Read QEX_* through env_or
    Env-->>Stub: Values or fallback "?"
    Stub->>File: Append one timestamped line if --log given
    Stub->>UI: Show popup if --popup given
    Stub-->>User: Exit with logged result
```

**Diagram sources**
- [crates/core/src/action.rs:84-103](file://crates/core/src/action.rs#L84-L103)
- [crates/stub/src/main.rs:16-61](file://crates/stub/src/main.rs#L16-L61)

## Detailed Component Analysis

### Argument-parsing control flow

The parsing loop has no explicit break for known flags except help. Therefore, the first call of `args.next()` after a value flag becomes the value for that flag. The last successful assignment wins for `--note`, and every unknown token is appended to the final note value.

```mermaid
flowchart TD
    Start(["Start main"]) --> SkipProgram["Skip program argument"]
    SkipProgram --> Loop{"Next positional argument?"}
    Loop -->|"No"| BuildLine["Build stamp and metadata line"]
    Loop -->|"Yes"| IsLog{"Is --log?"}
    IsLog -->|"Yes"| ReadLogFile["Read next argument as log path"]
    ReadLogFile --> Loop
    IsLog -->|"No"| IsPopup{"Is --popup?"}
    IsPopup -->|"Yes"| TogglePopup["Set popup flag"]
    TogglePopup --> Loop
    IsPopup -->|"No"| IsNote{"Is --note?"}
    IsNote -->|"Yes"| ReadNote["Read next argument as note"]
    ReadNote --> Loop
    IsNote -->|"No"| IsHelp{"Is -h or --help?"}
    IsHelp -->|"Yes"| PrintUsage["Print usage to stderr"]
    PrintUsage --> End(["Exit 0"])
    IsHelp -->|"No"| AddNote["Append token to note"]
    AddNote --> Loop
    BuildLine --> OpenLog{"--log provided?"}
    OpenLog -->|"Yes"| TryOpen["Try open-create-append"]
    OpenLog -->|"No"| PrintStdout["Print line to stdout"]
    TryOpen --> Success{"Open succeeded?"}
    Success -->|"Yes"| WriteLine["Write one line"]
    Success -->|"No"| Warn["Warn on stderr with path"]
    WriteLine --> PrintStdout
    Warn --> PrintStdout
    PrintStdout --> PopupCheck{"--popup set?"}
    PopupCheck -->|"Yes"| CallPopup["Call show_popup"]
    PopupCheck -->|"No"| End
    CallPopup --> End
```

**Diagram sources**
- [crates/stub/src/main.rs:16-61](file://crates/stub/src/main.rs#L16-L61)

### Output contract

Every successful run emits exactly one logical record composed of the same fields. The formatter contains eight columns followed by the note payload:

| Field | Source | Example meaning |
|---|---|---|
| Timestamp | `switch_core::journal::stamp()` | When stub built the line. |
| Literal `stub` | Fixed tag | Identifies the consumer. |
| `pid={}` | Current process ID | Lets the user correlate this row with the host runner. |
| `rule={}` | `QEX_RULE`, default `?` | The selected rule kind. |
| `spec={}` | `QEX_SPEC`, default `?` | The original rule spec. |
| `keys={}` | `QEX_KEYS`, default `?` | Keys joined by `+`. |
| `note={}` | Constructed note | `--note` text plus unknown argv tokens. |
| Extra diagnostic | Optional | Present when the log file cannot be opened. |

The exact pattern is produced with a single format expression. The `pid={}`, `rule={}`, `spec={}`, `keys={}`, and `note={}` tokens are the stable identifiers to grep against when verifying that a configured action actually ran.

**Section sources**
- [crates/stub/src/main.rs:29-52](file://crates/stub/src/main.rs#L29-L52)

### Error-handling paths

Stub deliberately avoids failing hard under common misconfiguration. The table summarizes how each failure mode behaves.

| Failure mode | Where | Effect |
|---|---|---|
| `QEX_*` variable missing | `env_or` | Uses `"?"` and continues normally. |
| `--note` lacks a following value | Argument loop | Becomes an empty string. |
| `--log` lacks a following value | Argument loop | Consumes the next positional argument as the path. |
| Unknown argv token | Argument loop | Appended to the note value. |
| Cannot open log file | OpenOptions call | Emits the full line plus a diagnostic to stderr; stdout remains valid. |
| `--popup` on non-Windows | Compile conditional | Writes `popup: ...` to stderr instead of calling `MessageBoxW`. |
| Help requested | Early return | Exits after printing usage. |

The deliberate divergence between Windows and other targets is important: cross-compilation or remote verification will silently fall back to stderr rather than displaying a GUI dialog. This should not be mistaken for a broken popup option.

**Section sources**
- [crates/stub/src/main.rs:59-85](file://crates/stub/src/main.rs#L59-L85)

## Dependency Analysis

Stub is intentionally narrow. Its runtime dependencies are limited to standard library modules and one core feature.

```mermaid
classDiagram
    class Main {
        +main() void
        +env_or(key, fallback) String
    }
    
    class JournalStamp {
        +stamp() String
    }
    
    class ProcessId {
        +id() u32
    }
    
    class ConfigOptions {
        +create(bool)
        +append(bool)
        +truncate(bool)
        +open(PathBuf) Result
    }
    
    class MessageBoxW {
        +MessageBoxW(owner, text, caption, flags) i32
    }
    
    class WideEncoder {
        +to_wide(String) Vec<u16>
    }
    
    class EmbedResource {
        +embed(name, desc) void
    }
    
    Main --> JournalStamp : "uses"
    Main --> ProcessId : "reads pid"
    Main --> ConfigOptions : "opens log file"
    Main --> MessageBoxW : "calls on Windows"
    Main --> WideEncoder : "encodes UTF-16"
    Main --> EmbedResource : "linked via build.rs"
```

**Diagram sources**
- [crates/stub/src/main.rs:1-90](file://crates/stub/src/main.rs#L1-L90)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)

Stub does not depend on `switch-win`. All Windows-specific ABI work stays inside stub itself, while the host's spawn logic lives in `switch-core`. The two crates meet only through a shared filename contract and the four `QEX_*` environment variables.

**Section sources**
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)
- [Cargo.toml:1-10](file://Cargo.toml#L1-L10)

## Distribution and Installation Surface

Stub reaches end users through the installer pipeline. `installer/build.ps1` compiles the `switch-app` and `switch-stub` crates, verifies that `target\release\stub.exe` exists alongside `switch.exe` and `switch-ui.exe`, copies all three into `target\msi\stage`, invokes `switch.exe --init` to generate `config.json` there, and finally runs `wix build` over `product.wxs` using WiX v4 with `WixToolset.UI.wixext` and `-arch x64 -culture ru-RU`.

`installer/product.wxs` registers a per-user package under `StandardDirectory Id="LocalAppDataFolder"` whose child directory is named `qexSwitcher`, yielding `%LOCALAPPDATA%\qexSwitcher`. That directory contains `switch.exe`, `switch-ui.exe`, and `stub.exe` under a single `Application` component whose GUID is frozen manually. A second `Config` component owns `config.json` and is marked `NeverOverwrite="yes"` so user edits survive repair and major upgrades. The shortcut points at `[AppFolder]switch.exe` with `WorkingDirectory="AppFolder"`.

```mermaid
flowchart LR
    Cargo["cargo build<br/>switch-app switch-stub"] --> Stage["target/msi/stage"]
    Switch["switch.exe --init"] --> Stage
    Stage --> Wix["wix build product.wxs"]
    Wix --> MSI["qexSwitcher-&lt;version&gt;-win-x64.msi"]
    MSI --> Install["msiexec installs per-user"]
    Install --> LocApData["%LOCALAPPDATA%\\qexSwitcher"]
    LocApData --> SExe["switch.exe"]
    LocApData --> UExe["switch-ui.exe"]
    LocApData --> TExe["stub.exe"]
    LocApData --> Cfg["config.json (NeverOverwrite)"]
```

**Diagram sources**
- [installer/build.ps1:55-111](file://installer/build.ps1#L55-L111)
- [installer/product.wxs:50-79](file://installer/product.wxs#L50-L79)

Stub's own build script, `crates/stub/build.rs`, conditionally includes `assets/version-info-build.rs` and calls `embed("stub", "qexSwitcher — заглушка действия по хоткею")` when compiling for Windows. The generator reads `CARGO_PKG_VERSION`, strips any `-rcN` suffix, expands it into a four-part numeric quad and dotted string, substitutes the placeholders into `assets/version-info.rc.in`, and hands the generated `.rc` file to `embed_resource::compile(...).manifest_optional()`. The template defines `VOS_NT_WINDOWS32`, `VFT_APP`, and `VFT2_UNKNOWN` locally so `rc.exe` does not need SDK headers, sets Russian string-file culture `0x041904B0`, exposes `ProductName = qexSwitcher`, `FileDescription`, `FileVersion`, and an icon resource `101 ICON "@ICON@"`.

Because `installer/product.wxs` documents that the three executables all carry a version resource, the MSBuild-generated `ProductCode` changes per build while the `UpgradeCode` stays constant, allowing old installs to be replaced automatically on major version bumps. The comment also notes that `EmbedCab="yes"` packs the cab inline and that `DisplayIcon` resolution requires care outside this script.

For consumers of stub-as-a-real-action:

1. Treat `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and `QEX_AT_MS` as the immutable canonical API surface.
2. Ignore all argv tokens except `--log`, `--popup`, `--note`, and `--help/--h`, preserving stub's permissive contract.
3. On non-Windows targets remember that `show_popup` only echoes to stderr.
4. Use `pid={}` to correlate the stub process with the parent runner's `pid=` return value from `action::run`.

**Section sources**
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [assets/version-info-build.rs:1-75](file://assets/version-info-build.rs#L1-L75)
- [assets/version-info.rc.in:1-46](file://assets/version-info.rc.in#L1-L46)
- [installer/build.ps1:55-111](file://installer/build.ps1#L55-L111)
- [installer/product.wxs:1-25](file://installer/product.wxs#L1-L25)
- [installer/product.wxs:50-79](file://installer/product.wxs#L50-L79)

## Performance Considerations

Stub is designed for near-zero cost per hook event:

- It performs exactly one linear pass over argv.
- It does at most one filesystem operation when `--log` is given.
- It allocates only the single output line and, on Windows, two temporary UTF-16 buffers.
- It does not parse JSON, query external processes, block on I/O, or hold resources across events.
- It suppresses inherited stdout and stderr in the caller, avoiding console noise.
- On Windows it sets `CREATE_NO_WINDOW` before spawning, preventing a console window when invoked from a graphical action.

The only measurable growth is the growing log file when `--log` is enabled. That is intentional and desirable for debugging repeated hooks. Do not leave `--log` enabled in long-lived deployments unless you rotate or monitor the file externally.

**Section sources**
- [crates/core/src/action.rs:93-103](file://crates/core/src/action.rs#L93-L103)
- [crates/stub/src/main.rs:29-52](file://crates/stub/src/main.rs#L29-L52)

## Troubleshooting Guide

### No line appears anywhere

Check these conditions in order:

1. Confirm `stub.exe` resolved from either the configuration directory or the installed binary directory before delegating to `PATH`.
2. Verify that `action.program` points at `stub.exe` literally.
3. Ensure the invoking rule actually matches; nothing else triggers `action::run`.
4. Look for the process ID emitted from the parent runner first, since stub stdout is discarded.
5. Check whether `action.env` in the config overrides any `QEX_*` variable.

**Section sources**
- [crates/core/src/action.rs:28-82](file://crates/core/src/action.rs#L28-L82)
- [crates/core/src/action.rs:84-103](file://crates/core/src/action.rs#L84-L103)

### Only the timestamp and `pid` appear

If `rule=`, `spec=`, `keys=`, and `note=` still show `?`, stub could not find those environment variables. This usually indicates a custom launcher that does not call the documented `describe` function, or an override that removes the variables. Treat `?` as evidence that the environment contract is violated, not as a crash.

**Section sources**
- [crates/stub/src/main.rs:29-37](file://crates/stub/src/main.rs#L29-L37)
- [crates/stub/src/main.rs:59-61](file://crates/stub/src/main.rs#L59-L61)

### Log file was not created

If `--log` was supplied, verify that the target directory is writable before starting the hotkey subsystem. The program reports the failure path to stderr together with the attempted path, but the line itself still reaches stdout. Also verify that you did not pass another positional argument accidentally, because the parser treats the token immediately following `--log` as the path.

**Section sources**
- [crates/stub/src/main.rs:29-52](file://crates/stub/src/main.rs#L29-L52)
- [crates/stub/src/main.rs:18-20](file://crates/stub/src/main.rs#L18-L20)

### Popup does not appear on Linux, macOS, or a container build

That is expected. The `show_popup` implementation under `#[cfg(not(windows))]` echoes the line to stderr. Replace the flag check with stderr observation if you are cross-testing. To restore real dialog behavior, build for the Windows target.

**Section sources**
- [crates/stub/src/main.rs:82-85](file://crates/stub/src/main.rs#L82-L85)

### Note contains unexpected tokens

Remember that unrecognized positional arguments are appended to `note` rather than rejected. If you write `stub --log file.txt arg`, then `arg` becomes part of the note. Add explicit argument validation if you need rejection semantics, or document the convention precisely for users editing `action.args`.

**Section sources**
- [crates/stub/src/main.rs:25-27](file://crates/stub/src/main.rs#L25-L27)

### Version info missing from Explorer or installer list

Stub ships a compiled-in version block, so `explorer.properties` displays `ProductName = qexSwitcher`, `FileVersion`, and `FileDescription`, and Windows Installer picks up the file icon. If the block is absent, the failure is in `assets/version-info-build.rs` not finding the template or icon, `embed_resource` failing to run `rc.exe`, or the stub crate being compiled under a non-Windows target where `build.rs` skips embedding entirely. Verify `CARGO_MANIFEST_DIR`, `OUT_DIR`, and `CARGO_PKG_VERSION` at build time.

**Section sources**
- [assets/version-info-build.rs:1-75](file://assets/version-info-build.rs#L1-L75)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [assets/version-info.rc.in:1-46](file://assets/version-info.rc.in#L1-L46)

## Conclusion

`stub.exe` is deliberately minimal. Its entire contribution to the system is proving that a hotkey matched a rule, that the runner invoked the configured program, and that the `QEX_*` environment contract delivered its match context. Every extension beyond this goal should start from the documented API surface: treat `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and `QEX_AT_MS` as immutable inputs, keep argument handling strictly permissive for backward compatibility, and prefer appending a structured log line over producing interactive output unless the running target is Windows.

Stub is packaged in the per-user MSI, installed alongside `switch.exe` and `switch-ui.exe` under `%LOCALAPPDATA%\qexSwitcher`, and carries version-resource metadata from `assets/version-info-build.rs` and `assets/version-info.rc.in`. Consumers should continue ignoring all arguments except `--log`, `--popup`, `--note`, and help, so that future switches to the host action runner do not break third-party integrations. Use `pid={}` to correlate stub rows with host-side runner entries, and always validate the environment values rather than assuming presence, exactly as the `env_or` fallback already demonstrates.

[No sources needed since this section summarizes without analyzing specific files]

## Appendices

### Recommended verification workflow

A reliable way to confirm that `action.program` pointing at `stub.exe` is working:

1. Configure an action whose `program` is the resolved absolute path to `stub.exe`.
2. Enable `--log` pointing at a dedicated file.
3. Trigger the configured hotkey.
4. Open the file and locate the most recent line.
5. Confirm that `pid` corresponds to a newly started process, that `rule` identifies the expected rule kind, that `spec` matches the configured spec, and that `keys` shows the combined keys.
6. Optionally add `--note debug-test` and search the file for that literal token.
7. On Windows, also enable `--popup` to visually confirm the message arrives and is topmost.
8. Cross-validate by temporarily changing the rule kind or spec and observing both the new values and the resulting process ID.
9. Validate distribution separately by reinstalling the MSI and confirming `stub.exe` landed in `%LOCALAPPDATA%\qexSwitcher` with version properties visible in Explorer.

This workflow requires no tooling beyond the generated log file and confirms the complete chain from hotkey capture to action execution.

**Section sources**
- [crates/stub/src/main.rs:29-52](file://crates/stub/src/main.rs#L29-L52)
- [crates/core/src/action.rs:84-103](file://crates/core/src/action.rs#L84-L103)
- [installer/product.wxs:50-79](file://installer/product.wxs#L50-L79)

### Exact environment contract reference

| Variable | Provided by | Joined or transformed | Safe default |
|---|---|---|---|
| `QEX_RULE` | Host runner | Converted from rule kind. | `?` |
| `QEX_SPEC` | Host runner | Raw copied spec string. | `?` |
| `QEX_KEYS` | Host runner | Physical-key display names separated by `+`. | `?` |
| `QEX_AT_MS` | Host runner | Decimal millisecond timestamp. | `?` |

Treat this four-variable list as the public interface to stub. Anything else is operational machinery and may change without notice.

**Section sources**
- [crates/core/src/action.rs:69-82](file://crates/core/src/action.rs#L69-L82)

### Installed binary set reference

The MSI places exactly four artifacts in `%LOCALAPPDATA%\qexSwitcher`:

| Artifact | Role | Component policy |
|---|---|---|
| `switch.exe` | Listener and host application | KeyPath; replaces on upgrade. |
| `switch-ui.exe` | Tauri-based UI window. | Replaces on upgrade. |
| `stub.exe` | Proof-of-hook debug action. | Replaces on upgrade. |
| `config.json` | Per-user hotkey configuration. | `NeverOverwrite`; survives repair and upgrade. |

**Section sources**
- [installer/product.wxs:50-79](file://installer/product.wxs#L50-L79)
- [installer/build.ps1:72-101](file://installer/build.ps1#L72-L101)

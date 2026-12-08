# Configuration Schema

<cite>
**Referenced Files in This Document**
- [config.rs](file://crates/core/src/config.rs)
- [action.rs](file://crates/core/src/action.rs)
- [journal.rs](file://crates/core/src/journal.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [lib.rs](file://crates/core/src/lib.rs)
- [main.rs](file://crates/app/src/main.rs)
- [tray.rs](file://crates/app/src/tray.rs)
- [Cargo.toml](file://Cargo.toml)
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

This document describes the configuration system of the QEX Switch project, which is a keyboard-hooking text re-encoder analogous to Punto Switcher. The entire user-driven behaviour of the application — which key combination triggers re-encoding, whether the keystroke is hidden from applications, what program is spawned on a match, and where logs are written — is expressed through a single JSON file named `config.json`. That file is parsed into Rust structs defined in `crates/core/src/config.rs`, validated for logical correctness, and then consumed by the keyboard hook engine, the action spawner, and the tray icon subsystem. Understanding this schema is essential because it is the only place where user intent meets runtime behaviour; every other subsystem is derived from it.

The configuration system is intentionally small and explicit. It uses Serde with `deny_unknown_fields` so that any typo or deprecated field name fails loudly rather than being silently ignored, and it provides helpers to read/write individual fields without reshuffling the whole file.

## Project Structure

The configuration logic lives entirely inside `switch-core`, exposed through `switch_core::config`. The app crate (`crates/app`) is the consumer: it parses command-line flags, calls `config::load`, opens the journal using `log_path`, and builds the `Engine` from `Config::rules()`. The Win crate supplies Windows-specific hooks and IPC, while the stub crate is the default action binary that gets spawned.

```mermaid
graph TB
    subgraph "Crate: switch-core"
        CONFIG["config.rs<br/>Config, LoadedConfig"]
        ACTION["action.rs<br/>Action, resolve, run"]
        ENGINE["engine.rs<br/>Rule, RuleKind"]
        HOTKEY["hotkey.rs<br/>Spec, SpecError"]
        JOURNAL["journal.rs<br/>Journal"]
        LIB["lib.rs<br/>pub use"]
    end

    subgraph "Crate: app"
        MAIN["main.rs<br/>CLI, --init, --signal"]
        TRAY["tray.rs<br/>toggles state"]
    end

    subgraph "Runtime artifacts"
        CFGJSON["config.json"]
        STUB["stub.exe"]
    end

    MAIN --> CONFIG
    MAIN --> JOURNAL
    MAIN --> ENGINE
    CONFIG --> ACTION
    CONFIG --> ENGINE
    CONFIG --> HOTKEY
    TRAY --> MAIN
    ACTION --> STUB
    CONFIG --- CFGJSON
```

**Diagram sources**
- [config.rs:1-575](file://crates/core/src/config.rs#L1-L575)
- [action.rs:1-99](file://crates/core/src/action.rs#L1-L99)
- [engine.rs:1-200](file://crates/core/src/engine.rs#L1-L200)
- [main.rs:1-1679](file://crates/app/src/main.rs#L1-L1679)
- [tray.rs:1-201](file://crates/app/src/tray.rs#L1-L201)

**Section sources**
- [config.rs:1-575](file://crates/core/src/config.rs#L1-L575)
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)

## Core Components

### The `Action` Struct

`Action` describes a single child process to spawn when a rule fires. It is embedded inside `Config` twice (as `action` and optionally as `double_action`).

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `program` | `String` | none (required) | Executable path. Can be absolute, a filename next to the config/exe, or a bare name resolved via `PATH`. |
| `args` | `Vec<String>` | empty vector | Argument list passed verbatim to the spawned process. |
| `env` | `BTreeMap<String, String>` | empty map | Environment variables merged into the child process environment. They are applied *before* the built-in `QEX_*` variables, so a key that collides with `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS` or `QEX_AT_MS` is overwritten by the engine. |

Because `program` is accepted as a plain string rather than a `PathBuf`, the resolver in `action::resolve` performs the relative-to-absolute lookup described later. The `env` field uses `BTreeMap` specifically so that iteration order is deterministic and stable across serialisation.

**Section sources**
- [config.rs:28-37](file://crates/core/src/config.rs#L28-L37)
- [action.rs:28-99](file://crates/core/src/action.rs#L28-L99)

### The `Config` Struct — Field-by-Field

`Config` is the root document. It derives `Default`, `Serialize`, `Deserialize`, `Clone`, `Debug`, `PartialEq`, and `Eq`, and is annotated with `#[serde(deny_unknown_fields)]`, so any field not listed here will cause a parse error identifying the offending key.

| Field | Type | Default value | Behaviour |
| --- | --- | --- | --- |
| `hotkey` | `String` | `"ctrl+shift"` | Primary key combination. Empty string disables it. A `+`-separated list of physical keys such as `lctrl+lshift` or just `shift`. |
| `double_hotkey` | `String` | `"shift"` | Secondary combo: two presses of the same physical key within `double_press_window_ms`. Empty string disables it. |
| `double_press_window_ms` | `u64` | `350` | Time window (milliseconds) between two presses of the same key to count as a double press. A value of `0` together with a non-empty `double_hotkey` emits a warning. |
| `consume_hotkey` | `bool` | `true` | When `true`, the matched keystroke is hidden from applications: the hook swallows that press and its release, so no window sees them. Only the double rule and a Caps press can be hidden this way — a single rule decides on release, when the keys have already reached applications. Defaults to `true` because the hotkey belongs to Switch. Set to `false` (or override via CLI) only for debugging to verify that the event reaches applications. |
| `ignore_injected` | `bool` | `true` | When `true`, synthetic events whose `injected` flag is set are discarded before any rule evaluation, preventing the program's own `SendInput`/hooked injections from re-triggering rules. |
| `log_file` | `String` | `"switch.log"` | Path of the log file. If relative, it is interpreted relative to the directory containing the config file. |
| `action` | `Action` | spawns `stub.exe --log stub.log` | Command executed on a normal (single) rule match. |
| `double_action` | `Option<Action>` | `Some(Action { program: "stub.exe", args: ["--log", "stub.log"], env: {} })` | Command executed on a double press. `None` means reuse `action`; `Some` lets you redirect the double press elsewhere. |
| `log_max_bytes` | `u64` | `1048576` (`journal::DEFAULT_MAX_BYTES`) | Size cap of one journal file in bytes. When exceeded, the current file moves to `<name>.1` and logging restarts from an empty file, so at most two journal files exist. `0` disables the cap — used for long debugging runs and measurements. |
| `caps_switches_layout` | `bool` | `false` | Tray checkbox "Change layout with Caps": a short Caps Lock tap switches the keyboard layout, a long press keeps the normal Caps Lock behaviour. Off by default, because a person expects the key to do what is printed on it; it is turned on only deliberately. |
| `caps_hold_ms` | `u64` | `400` (`DEFAULT_CAPS_HOLD_MS`) | Boundary between "tapped" and "held" for the rule above. Shorter than this is a layout switch, longer is an ordinary Caps Lock toggle. |
| `recode_switches_layout` | `bool` | `true` | Tray checkbox "Change layout while recoding". When off, the recode pipeline changes only the characters in the clipboard instead of emulating the system layout switcher. On by default, matching Punto Switcher. |
| `smart_replace` | `bool` | `true` | Tray checkbox "Smart replacement". When on — and only when nothing is selected — the recode pipeline (a) expands word by word with the right-hand `RCtrl+RShift+Left` tap until a space or the start of the line appears, instead of taking a single word, and (b) rewrites only Latin runs that sit next to Cyrillic, so a correctly typed "моя" stays "моя" while "k.,jdm" becomes "любовь". A selection the person made by hand is recoded as a whole either way. When off the pipeline makes one pass over the selection or the last word, i.e. classic Punto Switcher behaviour. |

Note that `hotkey` and `double_hotkey` are stored as *raw strings*; validation happens at deserialization time and again in `validate()`, which detects shared keys between the two rules.

**Section sources**
- [config.rs:40-94](file://crates/core/src/config.rs#L40-L94)
- [config.rs:96-124](file://crates/core/src/config.rs#L96-L124)

### The `LoadedConfig` Struct

After locating and reading the file, `load()` returns `LoadedConfig`, which bundles everything needed to operate without reopening the file.

| Field | Type | Meaning |
| --- | --- | --- |
| `path` | `PathBuf` | Absolute(ish) path of the file that was actually read or created. |
| `dir` | `PathBuf` | Directory containing the config, used to resolve relative paths in `action.program` and `log_file`. |
| `config` | `Config` | The parsed settings. |
| `created` | `bool` | `true` if the loader had to create `config.json` with defaults because nothing existed. |
| `warnings` | `Vec<String>` | Non-fatal warnings produced by `Config::validate()`. These are emitted on stderr during `--init` and applied when reloading. |

**Section sources**
- [config.rs:155-166](file://crates/core/src/config.rs#L155-L166)

### Error Enumeration

`ConfigError` groups all failure modes with human-readable messages via `thiserror`:

| Variant | Cause |
| --- | --- |
| `Read` | Cannot open/read the config path. |
| `Write` | Cannot create parent directories or write a freshly generated default file. |
| `Parse` | Invalid JSON syntax (wraps `serde_json::Error`). |
| `Serialize` | Failure writing back an edited config. |
| `Hotkey` | `hotkey` string could not be parsed into a `Spec` (`SpecError`). |
| `DoubleHotkey` | `double_hotkey` string could not be parsed into a `Spec`. |

**Section sources**
- [config.rs:126-154](file://crates/core/src/config.rs#L126-L154)

## Architecture Overview

The lifecycle of configuration follows a fixed path: locate → read/create → parse → validate → consume.

```mermaid
flowchart TD
    Start([locate(explicit)]) --> Explicit{"explicit given?"}
    Explicit -->|Yes| ReturnExplicit["Return exact path"]
    Explicit -->|No| AppDir["default_config_path()<br/>next to running exe"]
    AppDir --> AppExists{"File exists?"}
    AppExists -->|Yes| ReturnApp["Return app-dir config"]
    AppExists -->|No| LocalDir["current working directory /config.json"]
    LocalDir --> LocalExists{"File exists?"}
    LocalExists -->|Yes| ReturnLocal["Return local config"]
    LocalExists -->|No| Fallback["Fall back to app-dir path"]

    Load([load(explicit)]) --> Locate["path = locate(explicit)"]
    Locate --> Read["fs::read_to_string(path)"]
    Read --> Exists{"Found?"}
    Exists -->|Err NotFound| Create["create dirs, write pretty-default,<br/>mark created=true"]
    Exists -->|Ok| Parse["serde_json::from_str"]
    Create --> Parse
    Parse --> Validate["config.validate() -> warnings"]
    Validate --> Done["LoadedConfig{path, dir, config, created, warnings}"]
```

**Diagram sources**
- [config.rs:173-193](file://crates/core/src/config.rs#L173-L193)
- [config.rs:236-296](file://crates/core/src/config.rs#L236-L296)

The search order of `locate()` is strictly:

1. **Explicit path** — the value passed through `--config` / the first argument. Always returned verbatim (no existence check).
2. **Directory containing the running executable** — obtained via `std::env::current_exe()`, taking its parent. This keeps all files together so the folder can be moved between machines.
3. **Current working directory** — literally `./config.json` (`CONFIG_FILE_NAME`).

If neither 2 nor 3 exists, `locate()` returns the path under step 2 anyway, so `load()` always has a destination where it can write the defaulted config.

`load()` then either creates a pretty-printed default JSON file (when `NotFound`) or reads the existing one, runs Serde deserialisation, and finally computes `dir` as the config's parent directory (falling back to `.`). It then invokes `Config::validate()` and returns all resulting warnings.

**Section sources**
- [config.rs:173-193](file://crates/core/src/config.rs#L173-L193)
- [config.rs:236-296](file://crates/core/src/config.rs#L236-L296)

## Detailed Component Analysis

### File Location Utilities

Three module-level functions cooperate around discovery.

| Function | Signature | Purpose |
| --- | --- | --- |
| `locate` | `(explicit: Option<&Path>) -> PathBuf` | Returns the path searched/used per the priority order above. Does not guarantee existence. |
| `config_dir` | `() -> Option<PathBuf>` | Parent of `current_exe()`, or `None` if the OS cannot report it (for example when the binary disappeared while running). |
| `log_path` | `(explicit: Option<&Path>) -> PathBuf` | Resolves the final log path *without* creating a config file. Reads `log_file` from the config if readable, otherwise uses `Config::default().log_file`. Handles absolute vs relative paths correctly. |
| `default_config_path` | `() -> PathBuf` | `config_dir().join(CONFIG_FILE_NAME)` or just `config.json`. |

`log_path` is deliberately side-effect free: the shell wrapper (`switch.bat`) calls `--print-config` and `--print-log` merely to tell the user where things live, so creating a file would be surprising. It also makes this helper useful for any host that wants to display the log location before launching the listener.

**Section sources**
- [config.rs:173-235](file://crates/core/src/config.rs#L173-L235)

### Deserialization and Validation

Validation runs once after parsing, through `Config::validate()`. It collects warnings but never aborts — the idea is that a partially-wrong config still starts so that logging continues.

| Condition | Warning Produced |
| --- | --- |
| `hotkey` and `double_hotkey` share any key token | Warns that a double press would also count as a single press and suggests using a key not present in `hotkey`. |
| Both `hotkey` and `double_hotkey` are empty | Warns that the application will only write the log. |
| `double_press_window_ms == 0` while `double_hotkey` is non-empty | Warns that a double press window of zero makes a double press impossible. |

There is no parser error for these cases because an empty `hotkey`/`double_hotkey` is legal and simply results in an empty ruleset via `rules()`.

`Config::rules()` converts the raw fields into `Rule` objects. For each non-empty field it constructs a `Rule` with `press_count` of `1` (hotkey) or `2` (double_hotkey), the configured `window_ms`, and `consume` taken from `consume_hotkey`. Crucially, both rules are added independently, so a configuration like `hotkey="ctrl+shift"` plus `double_hotkey="shift"` produces two parallel rules — hence the shared-key warning above.

Action selection no longer lives in the core: `prepare_actions` ([main.rs:1963-1977](file://crates/app/src/main.rs#L1963-L1977)) builds `hotkey` from `action` and `double` from `double_action.unwrap_or(&action)` once at startup, and `Actions::for_kind` ([main.rs:1358-1370](file://crates/app/src/main.rs#L1358-L1370)) picks between them by rule kind; a missing `double_action` falls back to the same handler.

A leading UTF-8 BOM is stripped before parsing: `strip_bom` ([config.rs:200-208](file://crates/core/src/config.rs#L200-L208)) runs in all three read sites — `load`, `log_path` and `set_field`. Editors put it there: Windows PowerShell 5.1 appends `EF BB BF` both through `Set-Content -Encoding UTF8` and through `Out-File -Encoding utf8`, while pwsh 7.7 writes none. `serde_json` rejects `U+FEFF` with "expected value", and before the 2026-12-08 fix the listener exited with code 1 before the journal was even opened; started from the tray that reads as "icon present, no recoding, empty log". Parsing now succeeds and `warnings` gains the leading line «config.json начинается с UTF-8 BOM: срезали перед разбором, файл не переписан», which goes to both stderr and the journal (`run` logs every warning). The file itself is untouched: the BOM disappears only once `set_field` rewrites the config after an edit from the settings window.

**Section sources**
- [config.rs:200-208](file://crates/core/src/config.rs#L200-L208)
- [config.rs:236-293](file://crates/core/src/config.rs#L236-L293)
- [config.rs:363-521](file://crates/core/src/config.rs#L363-L521)

### Config Editing Without Rewriting Everything

`set_hotkey(path, kind, spec)` demonstrates a careful update strategy. It:

1. Reads the whole file into memory.
2. Parses it into `serde_json::Value` (not `Config`) so malformed content is reported exactly where the user put it.
3. Mutates exactly one key on the JSON object.
4. Serialises back with `to_string_pretty` and writes with a trailing newline.

This preserves key order and untouched fields, avoiding the problem where a round-trip through a typed struct would reorder entries or drop nulls. Tests verify that only `double_hotkey` changes, that other fields stay identical in value, that JSON remains valid, and that a broken input file is left untouched on failure.

**Section sources**
- [config.rs:297-355](file://crates/core/src/config.rs#L297-L355)
- [config.rs:564-622](file://crates/core/src/config.rs#L564-L622)

### Relationship to `Journal`

The journal is opened in the app layer, never directly inside `config.rs`. The listener resolves the path itself — `resolve(&loaded.dir, &loaded.config.log_file)` against the directory of the config that was read — and opens the journal through `Journal::with_max(path, true, log_max_bytes)`. `config::log_path()`, which internally calls `locate()` and reads the `log_file` field (with fallback to the default), serves `--print-log` only: that command must not create anything.

`Journal::open(path, mirror)` — and the `with_max(path, mirror, max_bytes)` it delegates to — creates (or opens) the file in append mode, stores it behind a `Mutex<Option<File>>` so concurrent `line()` calls from multiple threads do not interleave bytes, and mirrors to stderr when `mirror` is set; once the file passes `max_bytes` it moves to `<name>.1` and logging continues from an empty file. `stamp()` produces a `YYYY-MM-DD HH:MM:SS.mmm` timestamp in local time. If the file handle could not be obtained, `file_failed()` returns `true` and subsequent `line()` calls silently skip disk writes while still printing to stderr when `mirror` is enabled.

The relationship is therefore: `config.json` → `log_file` → `resolve()` → `Journal::with_max()`; `log_path()` mirrors the same answer for `--print-log`. Any change to `log_file` takes effect on the next full reload.

**Section sources**
- [journal.rs:21-143](file://crates/core/src/journal.rs#L21-L143)
- [config.rs:213-228](file://crates/core/src/config.rs#L213-L228)
- [main.rs:233-253](file://crates/app/src/main.rs#L233-L253)

### Complete `config.json` Examples

All thirteen top-level keys are illustrated below. The defaults are printed when `--init` requests creation.

```json
{
  "hotkey": "ctrl+shift",
  "double_hotkey": "shift",
  "double_press_window_ms": 350,
  "consume_hotkey": true,
  "ignore_injected": true,
  "log_file": "switch.log",
  "action": {
    "program": "stub.exe",
    "args": ["--log", "stub.log"],
    "env": {
      "MY_VAR": "value",
      "APP_MODE": "debug"
    }
  },
  "double_action": {
    "program": "stub.exe",
    "args": ["--log", "stub_double.log"],
    "env": {}
  },
  "log_max_bytes": 1048576,
  "caps_switches_layout": false,
  "caps_hold_ms": 400,
  "recode_switches_layout": true,
  "smart_replace": true
}
```

The `env` array concept described in the objective is represented here as a map of `K=V`-style strings (JSON object mapping keys to their values), since `env` is declared as `BTreeMap<String, String>`. Each value is passed verbatim into the child process environment via `.envs(&action.env)` in `action::run`. Because `env` is inserted before the variables supplied by `describe()`, the auto-populated `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and `QEX_AT_MS` win over a user key with the same name.

To emit a default file interactively, the CLI accepts `--init`. On success it prints to stdout only the absolute path of the resulting config file (so scripts can capture it); all diagnostic output, including "configured created with default values" and every `warning:` line, goes to stderr. To print the already-resolved config path without touching the filesystem, use `--print-config`; to print the resolved log path, use `--print-log`.

**Section sources**
- [config.rs:41-124](file://crates/core/src/config.rs#L41-L124)
- [main.rs:175-225](file://crates/app/src/main.rs#L175-L225)
- [action.rs:79-99](file://crates/core/src/action.rs#L79-L99)

### How Reload Is Triggered

The tray icon and the `--signal reload` pathway both avoid mutating in-process state and instead restart the whole process, which is the safest way to refresh five independent mutable places (rules, `ignore_injected`, the action, the journal, and tray state).

1. **Tray menu**: selecting "Assign hotkey" or "Assign double hotkey" opens the settings window — `open_settings` starts `switch-ui.exe --tab <tab> --config <path>` from the folder of `switch.exe`. That window installs its own low-level hook, so the combo being assigned is captured there instead of firing the running listener; on save it calls `config::set_hotkey(...)`, rewriting only the targeted key in `config.json`, and posts `Signal::Reload`. The console recorder `--set-hotkey` / `--set-double-hotkey` remains for scripts.
2. **`--signal reload`**: a separate invocation sends an IPC message (`switch_win::ipc::post(Signal::Reload)`) to the running listener. That listener sets the global `RESTART` atomic flag, writes a journal line and stops the hook loop; `main` then calls `restart_self`, which shuts the IPC receiver down, removes the tray icon and spawns a detached copy of the same executable with the same arguments. Because the old process exits first, the new copy calls `config::load` fresh and re-derives rules, the engine, the journal, and the tray icon from disk.

On Windows the listener installs an IPC handler thread (`switch_win::ipc::spawn`) that receives signals and dispatches them; the signal handling path is guarded by `cfg(windows)`.

```mermaid
sequenceDiagram
    participant User as "User / switch.bat"
    participant CLI as "switch CLI (--signal)"
    participant IPC as "IPC Channel"
    participant Listener as "Running listener"
    participant FS as "config.json on disk"

    User->>CLI: switch --signal reload
    CLI->>IPC: post(Signal::Reload)
    IPC-->>Listener: Signal::Reload
    Listener->>FS: set_hotkey writes new key
    Listener->>Listener: RESTART = true
    Listener->>Listener: notify_reload(journal)
    Listener->>Listener: exit()
    Note over Listener,FS: Old process releases the listener mutex
```

**Diagram sources**
- [main.rs:787-799](file://crates/app/src/main.rs#L787-L799)
- [main.rs:568-581](file://crates/app/src/main.rs#L568-L581)
- [config.rs:297-355](file://crates/core/src/config.rs#L297-L355)

**Section sources**
- [tray.rs:451-530](file://crates/app/src/tray.rs#L451-L530)
- [main.rs:258-262](file://crates/app/src/main.rs#L258-L262)
- [main.rs:298-374](file://crates/app/src/main.rs#L298-L374)

### Program Resolution in Actions

When an action matches, `action::resolve(action, config_dir, exe_dir)` turns `Action.program` into an absolute path:

- If `trim()` yields empty, return `ActionError::EmptyProgram`.
- If absolute, keep it as-is.
- Otherwise try `<config_dir>/<given>` and `<config_dir>/<given>.exe`, then `<exe_dir>/<given>` and `<exe_dir>/<given>.exe`, and finally fall back to the original given name (which the OS will look up via `PATH`).

Once resolved, `run()` builds a `process::Command` with:
- `program` and `args`,
- `current_dir` set to `config_dir`,
- `envs(&action.env)` followed by `envs(describe(fire))` — so the built-in `QEX_*` variables override anything with the same name the user supplied,
- `stdin`, `stdout`, and `stderr` all redirected to `Stdio::null()`,
- on Windows, `CREATE_NO_WINDOW` so no console flickers when `stub.exe` is a GUI-less helper,
- and returns `"pid=<id>"` from the `Child`.

`describe(&fire)` populates `QEX_RULE` (rule kind string), `QEX_SPEC` (displayable spec), `QEX_KEYS` (keys joined with `+`), and `QEX_AT_MS` (timestamp in ms) — the mechanism by which a spawned process learns which rule fired without needing its own argument parser.

**Section sources**
- [action.rs:28-99](file://crates/core/src/action.rs#L28-L99)

### Security Implications

Two security properties deserve explicit attention because they flow directly from the schema.

1. **Arbitrary `program` + `args` execution.** `Config.action.program` is a free-form string forwarded unmodified into `process::Command`. There is no whitelist of allowed executables, no sandboxing, and no command-length limit. A malicious or malformed `config.json` (or one edited in place by another process) can therefore launch anything found in `PATH` or anywhere on the filesystem, with the effective privileges of the Switch process. Treat `config.json` as trusted input only from a trustworthy source, or wrap it with external policy checks if untrusted edits are possible.

2. **Environment variable leakage.** Every entry in `action.env` is merged into the spawned process's environment. Sensitive values placed there (tokens, paths to private data, secrets) travel out of process boundaries and become visible to the child process and its descendants. Additionally, `QEX_KEYS` can reveal which physical keys matched a rule, so it should not carry tokens encoded into key names. Because `env` is applied *before* `describe()`, a user-provided key with the same name as a `QEX_*` variable is silently overwritten by it — note this when reasoning about what the child process actually observes.

Because these are runtime effects rather than compile-time errors, validation does not guard against them; responsibility lies with the author of `config.json`.

[No sources needed since this section discusses general security principles derived from the documented API]

## Dependency Analysis

```mermaid
graph LR
    CONFIG["config.rs"]
    ENGINE["engine.rs"]
    ACTION["action.rs"]
    HOTKEY["hotkey.rs"]
    APP["app main.rs"]
    TRAY["app tray.rs"]
    BOOTSTRAP["Cargo.toml workspace deps"]

    CONFIG --> ENGINE
    CONFIG --> ACTION
    CONFIG --> HOTKEY
    ENGINE --> HOTKEY
    ENGINE --> ACTION
    APP --> CONFIG
    APP --> ENGINE
    APP --> ACTION
    TRAY --> APP
    BOOTSTRAP -.-> CONFIG
    BOOTSTRAP -.-> ENGINE
    BOOTSTRAP -.-> ACTION
```

**Diagram sources**
- [lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [Cargo.toml:35-78](file://Cargo.toml#L35-L78)
- [config.rs:1-10](file://crates/core/src/config.rs#L1-L10)
- [action.rs:1-15](file://crates/core/src/action.rs#L1-L15)
- [engine.rs:1-5](file://crates/core/src/engine.rs#L1-L5)

Key observations:

- `switch-core` depends only on `serde`, `serde_json`, `thiserror`, and `chrono`. It has no direct Windows dependency; platform coupling is isolated in `switch-win`.
- `switch-app` depends on both `switch-core` and `switch-win`, making it the composition boundary.
- `serde_json` is requested with the `preserve_order` feature, which guarantees `set_hotkey` preserves key ordering when rewriting the file — a contract relied upon by tests.
- No circular dependency exists: `engine.rs` knows nothing about `Action` and emits `Fire` records only; `action.rs` is the module that consumes both `config::Action` and `engine::Fire`, while `config.rs` depends on `engine::{Rule, RuleKind}` and on `hotkey`.

**Section sources**
- [Cargo.toml:35-78](file://Cargo.toml#L35-L78)
- [lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)

## Performance Considerations

The configuration path is designed to be cheap:

- `locate()` is pure string/path work with at most two filesystem existence checks.
- `log_path()` avoids opening or creating the config file entirely, performing only a single read and a minimal parse when possible.
- `validate()` short-circuits `Spec::parse` for empty fields and accumulates warnings in a single pass.
- `rules()` allocates at most three `Rule` entries (single, double, and the synthetic Caps rule) regardless of file size.
- The only potentially expensive part is `serde_json` round-trips on `set_hotkey`, but those only occur on explicit edit requests, not on startup.

The heavy I/O is deferred until the actual run: the log file is opened once at startup through `Journal::with_max`, and the `config.json` itself is loaded once per process lifetime (a reload means a new process, not a second read). The design intentionally prefers full process restart on reload rather than incremental field patching precisely to avoid inconsistent in-memory state across many mutable locations, trading process startup cost for correctness.

[No sources needed since this section provides general guidance based on the implemented functions]

## Troubleshooting Guide

Common problems surfaced by the configuration system and how to address them:

| Symptom | Likely Cause | Resolution |
| --- | --- | --- |
| Startup fails with a parse error naming a key | Unknown or deprecated field in `config.json` | Remove it; `deny_unknown_fields` reports the exact key name. |
| `hotkey:` / `double_hotkey:` error wrapping `SpecError` | Malformed modifier/key spec | Check for extra characters or wrong separators; the inner `SpecError` identifies the position. |
| Conflicting double press behaviour | Shared keys between `hotkey` and `double_hotkey` | Change `double_hotkey` to a key not present in `hotkey`. |
| Double press never fires | `double_press_window_ms == 0` or too small | Raise it above `0`; the default is `350`. |
| Application does not see the keystroke | `consume_hotkey: true` | Temporarily set to `false` (or use the CLI `--consume` override) to confirm the hook intercepts it. |
| Keystrokes trigger rules recursively | `ignore_injected: false` | Re-enable it so synthetic events from the hook are discarded. |
| Log file not written | `log_file` points somewhere unwritable or `Journal::open` failed | Check permissions; `journal.file_failed()` indicates the handle is absent. |
| `--print-config` or `--print-log` returns nothing | `config.json` not found in any expected location | Run `--init` first, which creates a default at the app-directory path. |
| Child process cannot find its executable | Relative `program` not next to config or exe | Use an absolute path, place it alongside the config, or rely on `PATH`. |
| Icon present, no recoding, empty log | The config never parsed: a leading BOM, broken JSON or an unknown key | Run `switch --init` — the warning and the error print to stderr. Since 2026-12-08 a BOM is stripped, and any parse failure additionally lands in the default journal as a `config error:` line. |

Diagnostic shortcuts available at the CLI level:

- `switch --init` — creates `config.json` with defaults and prints the path on stdout; all warnings go to stderr.
- `switch --print-config` — prints the path that would be used, without creating anything.
- `switch --print-log` — prints the resolved log path without creating anything.
- `switch --signal reload` — instructs a running listener to exit and restart with the updated config.

**Section sources**
- [config.rs:41-124](file://crates/core/src/config.rs#L41-L124)
- [config.rs:126-166](file://crates/core/src/config.rs#L126-L166)
- [main.rs:171-225](file://crates/app/src/main.rs#L171-L225)
- [main.rs:298-374](file://crates/app/src/main.rs#L298-L374)
- [journal.rs:21-96](file://crates/core/src/journal.rs#L21-L96)

## Conclusion

The configuration system in `crates/core/src/config.rs` is a compact, well-bounded layer that maps a tiny declarative JSON surface onto a strongly-typed `Config` struct and a validated `Rules` list. Its design choices are consistent: `deny_unknown_fields` for defensive typing, `preserve_order` Serde for lossless editing, explicit defaults via `Default` for sensible out-of-the-box behaviour, and `Vec<String>` warnings instead of hard failures so that a partially-imperfect configuration still launches and logs. The three public discovery functions (`locate`, `config_dir`, `log_path`) provide predictable resolution semantics, and the two edit helpers (`set_hotkey`, `set_flag`) keep mutation focused.

The principal security responsibility sits with whoever controls `config.json`, since `program` + `args` and `env` are handed straight to `process::Command`. Treating the file as trusted configuration material is therefore the correct stance, and the documentation here clarifies exactly which fields drive that exposure.

**Section sources**
- [config.rs:12-522](file://crates/core/src/config.rs#L12-L522)
- [action.rs:1-99](file://crates/core/src/action.rs#L1-L99)

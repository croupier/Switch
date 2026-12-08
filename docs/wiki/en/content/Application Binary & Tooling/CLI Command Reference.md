# CLI Command Reference

<cite>
**Referenced Files in This Document**
- [main.rs](file://crates/app/src/main.rs)
- [ipc.rs](file://crates/win/src/ipc.rs)
- [autostart.rs](file://crates/win/src/autostart.rs)
- [Cargo.toml](file://crates/app/Cargo.toml)
- [config.rs](file://crates/core/src/config.rs)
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

This document is a complete reference for every command-line flag exposed by the `switch` executable (`crates/app/src/main.rs`, compiled as binary name `switch` per `crates/app/Cargo.toml`). The CLI controls how the program starts, whether it listens for hotkeys, injects synthetic key events into the system, records a combo interactively, communicates with an already-running listener, or prints diagnostic locations.

The flag set is defined by the `Options` struct and its `Default` implementation in `crates/app/src/main.rs`, consumed by `parse_args()`, and printed by `usage()`. Every short-circuit mode (help, print-config, print-log, signal, autostart, start-listener, stop-listener, init) returns early from `main()` before the expensive load/run stages, so flags that only affect injection timing and runtime behaviour are unreachable in those paths.

## Project Structure

The CLI lives entirely in one source file plus a small interactive recording helper:

```mermaid
graph TB
    subgraph "switch-app crate"
        main_rs["crates/app/src/main.rs<br/>main(), Options, parse_args(), usage()"]
        record_rs["crates/core/src/record.rs<br/>record(), Recorded, Recorder"]
        cargo["crates/app/Cargo.toml<br/>[[bin]] name = switch"]
    end
    subgraph "core crate"
        config_mod["config module"]
        engine_mod["engine module"]
        journal_mod["journal module"]
        hotkey_mod["hotkey module"]
    end
    subgraph "win crate (Windows only)"
        console_mod["console::prepare_stdio / probe"]
        ipc_mod["ipc::post / spawn / Signal"]
        instance_mod["instance::acquire(LISTENER)"]
        inject_mod["inject::wait_for_release / force_release"]
        clipboard_mod["clipboard::WinClipboard"]
    end

    cargo --> main_rs
    main_rs --> record_rs
    main_rs --> config_mod
    main_rs --> engine_mod
    main_rs --> journal_mod
    main_rs --> hotkey_mod
    main_rs --> console_mod
    main_rs --> ipc_mod
    main_rs --> instance_mod
    main_rs --> inject_mod
    main_rs --> clipboard_mod
```

**Diagram sources**
- [main.rs:1-109](file://crates/app/src/main.rs#L1-L109)
- [Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)

**Section sources**
- [main.rs:1-109](file://crates/app/src/main.rs#L1-L109)
- [Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)

## Core Components

### The `Options` Struct

Every flag is a field on `Options`. Defaults live in `Options::default()`.

| Field | Type | Default | Meaning |
|---|---|---|---|
| `config` | `Option<PathBuf>` | `None` | Explicit path to the configuration file; overrides the default location. |
| `send` | `Option<String>` | `None` | One-shot injector: send a spec without rules. |
| `selftest` | `Option<String>` | `None` | Injects a combo into itself; temporarily disables `ignore_injected`. |
| `record` | `Option<RuleKind>` | `None` | Interactive field to record: `hotkey` or `double_hotkey`. |
| `spy` | `bool` | `false` | Observer mode — shows keys reaching applications, no hide. |
| `spy_ms` | `u64` | `0` | Milliseconds to observe in `--spy-keys`; `0` means until Ctrl+C. |
| `consume` | `bool` | `false` | Override `consume_hotkey` in memory, never touching the file. |
| `signal` | `Option<String>` | `None` | IPC to a running listener: `reload`, `takeover`, `pause`, or `resume`. |
| `pause` | `Option<u32>` | `None` | Internal pid of the settings window whose process should keep recode muted. Only meaningful to a listener; rejected on senders/spy/recorders. |
| `count` | `u8` | `1` | How many times to send in self-test / send. |
| `gap_ms` | `u64` | `120` | Sleep between repeated sends. |
| `hold_ms` | `u64` | `40` | Duration keys are held during synthetic injection. |
| `linger_ms` | `u64` | `700` | Delay before exiting self-test after sending. |
| `settle_ms` | `u64` | `150` | Wait after Ctrl+V before returning buffer snapshot. |
| `help` | `bool` | `false` | Print usage and exit. |
| `print_config` | `bool` | `false` | Print resolved config path and exit. |
| `print_log` | `bool` | `false` | Print journal path and exit. |
| `init` | `bool` | `false` | Create default config and print its path. |
| `start_listener` | `bool` | `false` | Short-lived launcher for the installer: raise a detached copy of the listener and exit immediately. |
| `stop_listener` | `bool` | `false` | Stop the running listener and exit only when the process is gone (for the installer: before `InstallValidate`). |
| `autostart` | `Option<String>` | `None` | Logon autostart mode: `on`, `off`, `off-mine` or `status`. Reads and writes one `REG_SZ` value named `qexSwitcher` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`; the configuration file is not touched. |

**Section sources**
- [main.rs:89-148](file://crates/app/src/main.rs#L89-L148)

## Architecture Overview

`main()` implements a strict early-return chain. Once a branch returns, no later stage runs — this is what makes flags like `--send`, `--set-hotkey`, `--spy-keys`, `--consume`, `--signal`, and `--pause` mutually exclusive in practice.

```mermaid
flowchart TD
    Start(["main()"]) --> Probe{"--stdio-probe ?"}
    Probe -->|Yes| ProbePrint["probe stdio handles<br/>write .sandbox/probe-last.txt"]
    ProbePrint --> Success1([ExitCode::SUCCESS])
    Probe -->|No| Parse["parse_args()"]
    Parse --> ParseErr{"Err?"}
    ParseErr -->|Yes| UsageFail["eprintln(\"switch: <err>\\n\\n\" + usage())<br/>ExitCode::FAILURE"]
    ParseErr -->|No| Help{"opts.help ?"}
    Help -->|Yes| PrintHelp["print!(usage())<br/>ExitCode::SUCCESS"]
    Help -->|No| PrintCfg{"opts.print_config ?"}
    PrintCfg -->|Yes| Pcfg["println(config::locate(path))<br/>ExitCode::SUCCESS"]
    PrintCfg -->|No| PrintLog{"opts.print_log ?"}
    PrintLog -->|Yes| Plog["println(config::log_path(path))<br/>ExitCode::SUCCESS"]
    PrintLog -->|No| SignalCheck{"opts.signal ?"}
    SignalCheck -->|Yes| SendSig["send_signal(name)<br/>println(text) or eprintln(err)"]
    SendSig -->|Ok| SigOk([ExitCode::SUCCESS])
    SendSig -->|Err| SigErr([ExitCode::FAILURE])
    SigOk -->|No| InitCheck{"opts.init ?"}
    InitCheck -->|Yes| DoInit["config::load()<br/>eprintln created/warnings<br/>println path<br/>ExitCode::SUCCESS"]
    InitCheck -->|No| Load["config::load()"]
    Load --> LoadErr{"Err?"}
    LoadErr -->|Yes| LoadFail["eprintln(\"switch: {err}\")<br/>ExitCode::FAILURE"]
    LoadErr -->|No| Journal["Journal::open(resolve(dir, log_file))"]
    Journal --> JErr{"Err?"}
    JErr -->|Yes| JFail["eprintln(... журнал ...)<br/>ExitCode::FAILURE"]
    JErr -->|No| Run["run(loaded, journal, opts)"]
    Run --> Result{"Err?"}
    Result -->|Yes| Fail("journal.line(...) ExitCode::FAILURE")
    Result -->|No| Done([ExitCode::SUCCESS])
```

**Diagram sources**
- [main.rs:147-285](file://crates/app/src/main.rs#L147-L285)

## Detailed Component Analysis

### Early-Return Chain in `main()`

The chain runs in this exact order, and each successful branch exits immediately:

1. **stdio probe** — if any argument equals exactly `--stdio-probe`, call `switch_win::console::probe()`, print `stdio: <line>`, write `.sandbox/probe-last.txt`, and return `ExitCode::SUCCESS`. This exists because a Windows GUI-subsystem process has invalid stdio, and `prepare_stdio()` must run first.
2. **parse** — `parse_args(std::env::args().skip(1))`. On error, print `switch: <err>` followed by `usage()` to stderr and return `ExitCode::FAILURE`.
3. **help** — if `opts.help`, `print!(usage())` and return `ExitCode::SUCCESS`.
4. **print-config** — if `opts.print_config`, `println!("{}", config::locate(opts.config.as_deref()).display())` and exit. No config load happens.
5. **print-log** — if `opts.print_log`, `println!("{}", config::log_path(opts.config.as_deref()).display())` and exit. No config load or file creation.
6. **signal** — if `opts.signal.is_some()`, call `send_signal(name)` and return immediately (success prints text, failure prints `switch: <err>`). Nothing else runs.
7. **autostart** — if `opts.autostart.is_some()`, call `autostart_cmd(mode)` and return immediately: success prints one Russian sentence describing what happened to the registry value, failure prints `switch: <err>` and `ExitCode::FAILURE`. Neither the config file nor the journal is opened, so the mode works with a broken or missing `config.json`.
8. **start-listener** — if `opts.start_listener`, call `start_listener_cmd(&opts)`: exit immediately when a listener is alive, otherwise spawn a detached copy and exit within ~50 ms. A short-circuit mode for the installer.
9. **stop-listener** — if `opts.stop_listener`, call `stop_listener_cmd()`: post `Takeover`, wait for the process to end (2 s politely, then forcibly) and return only when the process is gone. Also a short-circuit mode.
10. **init** — if `opts.init`, `config::load(opts.config.as_deref())` prints diagnostics to stderr (`конфиг создан значениями по умолчанию` or `конфиг уже был`, plus warnings), then `println!("{}", loaded.path.display())` to stdout and exits.
11. **load** — normal `config::load()`.
12. **journal** — `Journal::open(resolve(&loaded.dir, &loaded.config.log_file), true)` when `log_file` is non-empty, otherwise `Journal::console_only(true)`. Right after it the process-wide panic hook is installed (`install_panic_hook`) so that a panic reaches the journal and not only `stderr`.
13. **run** — full listener/injector lifecycle.

Because of this chain, in short-circuit modes (help, print-config, print-log, signal, autostart, start-listener, stop-listener, init) the flags `--send`, `--selftest`, `--set-hotkey`, `--set-double-hotkey`, `--spy-keys`, `--consume`, `--count`, `--gap-ms`, `--hold-ms`, `--linger-ms`, `--settle-ms`, and `--pause` are never observed at runtime even though they are still parsed.

**Section sources**
- [main.rs:147-285](file://crates/app/src/main.rs#L147-L285)

### Flag Reference

#### `--config <path>`

- **Type**: `PathBuf` (string value required).
- **Default**: `None` → config is located via `config::locate()`.
- **Behavior**: stored in `opts.config` and passed through to `config::locate()`, `config::load()`, and `config::log_path()`.
- **Interaction**: used by every other flag that needs a config path. It is also propagated to the restarted child via `std::env::args_os().skip(1)` in `restart_self()`.

Example: `switch --config C:\my\settings.json`

**Section sources**
- [main.rs:90](file://crates/app/src/main.rs#L90)
- [main.rs:331-345](file://crates/app/src/main.rs#L331-L345)

#### `--send <spec>`

- **Type**: `String` (value required).
- **Default**: `None`.
- **Behavior**: does **not** listen for input and does not need rules/actions. It calls `Spec::parse(spec_raw)` then `start_injector(journal, spec, opts, false)`. Because `exit_when_done = false`, the injector thread runs but the main process continues normally — meaning a running listener must already exist to receive the injected event.
- **Interaction**: mutually exclusive with `--set-hotkey`, `--set-double-hotkey`, `--signal`, and `--pause`; excluded by the spy check and the signal check. Ignored in short-circuit modes.
- **Timing knobs**: consumes `--count`, `--gap-ms`, `--hold-ms`, `--linger-ms` inside `start_injector` (see below).

Example: `switch --send "ctrl+shift"`

Common pitfall: passing `--send` while no listener is running produces no visible effect other than a thread spawning.

**Section sources**
- [main.rs:91](file://crates/app/src/main.rs#L91)
- [main.rs:1792-1820](file://crates/app/src/main.rs#L1792-L1820)

#### `--selftest [spec]`

- **Type**: `String` (value required; empty string permitted).
- **Default**: `None`.
- **Behavior**: enters the normal `run()` flow, so rules and actions are prepared and a real listener is started. Before the injector starts, `ignore_injected` is forced to `false` if it was `true`, logged as `selftest: ignore_injected временно выключен...`. Then:
  - If `spec.trim().is_empty()`, it finds the first rule whose `kind == RuleKind::Hotkey`, falling back to `rules.first()`.
  - Otherwise it parses `Spec::parse(spec_raw)`.
  - Calls `start_injector(Arc::clone(journal), spec, opts, true)` — note `exit_when_done = true`.
- **Exit behavior**: the injector sleeps `--linger-ms` (default 700 ms) after all sends then calls `std::process::exit(0)`.
- **Interaction**: mutually exclusive with `--set-hotkey`, `--set-double-hotkey`, `--signal`, `--pause`; excluded by spy/signal checks. Requires at least one rule unless an explicit spec is given.

A critical caveat from the 2026-12-08 audit (item 1.4): the mode goes through `acquire_listener`, so with a live listener it sends `Takeover` and displaces it, and the injector thread ends with `std::process::exit(0)` — after the self-test no listener is left at all, and hotkeys silently stop working without a single line shown to the user. Queue 3 of the audit roadmap requires the mode to refuse to run while the mutex is held (or to run without `Takeover`); until it is fixed, start the listener again after `--selftest`.

Examples:
- `switch --selftest ""` — use the combo recorded in config.
- `switch --selftest "rctrl" --count 2` — send twice with the default gap.

**Section sources**
- [main.rs:92](file://crates/app/src/main.rs#L92)
- [main.rs:1792-1820](file://crates/app/src/main.rs#L1792-L1820)

#### `--set-hotkey` / `--set-double-hotkey`

- **Type**: boolean flags.
- **Default**: `None`.
- **Behavior**: both map into `opts.record`: `--set-hotkey → RuleKind::Hotkey`, `--set-double-hotkey → RuleKind::DoubleHotkey`. In `run()`, any `opts.record` value causes an immediate `return record_and_save(loaded, journal, kind)` **before** anything else runs (no global hook, no single-instance acquire, no normal rule loading).
- **Inside `record_and_save`**: prints the current value (parsed spec or raw `?` form), shows `prompt_for(kind)`, calls `record::record()`, validates with `Spec::parse`, prints `record::hint()` on mismatches, asks `ask_save()`, writes via `config::set_hotkey()`, logs to journal, and finally calls `notify_reload(journal)` so the running listener restarts.
- **Interaction**: mutually exclusive with `--send` and `--selftest`; also mutually exclusive with `--init`.

Examples:
- `switch --set-hotkey`
- `switch --set-double-hotkey`

**Section sources**
- [main.rs:94](file://crates/app/src/main.rs#L94)
- [main.rs:1510-1609](file://crates/app/src/main.rs#L1510-L1609)

#### `--spy-keys [--spy-ms <ms>]`

- **Type**: boolean flag (`--spy-keys` or `--spy`); optional integer `--spy-ms`.
- **Defaults**: `spy = false`, `spy_ms = 0`.
- **Behavior**: in `run()`, any `opts.spy` causes an immediate `return spy_keys(journal, opts)`. A backend and handler are created; every keyevent is cloned into an `mpsc` channel and always returns `Control::Pass`. A loop polls with `recv_timeout`, printing `+{at_ms}  {key}  вниз/вверх  синт.` and counting total events. The timeout logic:
  - If `limit == 0` (`--spy-ms` absent), uses a 3600-second artificial wait (functionally "until Ctrl+C").
  - Else computes `left = limit - elapsed` and breaks when `left <= 0`, sleeping `min(200, left)` milliseconds between iterations.
- **Interaction**: mutually exclusive with `--send`, `--selftest`, `--set-hotkey`, `--set-double-hotkey`, `--consume`, `--signal`, and `--pause`; `--spy-ms` requires `--spy-keys`.

Examples:
- `switch --spy-keys`
- `switch --spy-keys --spy-ms 10000`

**Section sources**
- [main.rs:96-98](file://crates/app/src/main.rs#L96-L98)
- [main.rs:1631-1696](file://crates/app/src/main.rs#L1631-L1696)

#### `--consume`

- **Type**: boolean flag.
- **Default**: `false`.
- **Behavior**: inside `run()` (only the normal listener path), if `opts.consume && rules.iter().any(|rule| !rule.consume)`, it logs `consume: включён ключом --consume, конфиг не меняем` and sets every rule's `consume = true` in memory only. The file is never touched.
- **Interaction**: mutually exclusive with spy, `--send`, `--selftest`, `--signal`, and `--pause`. Useful when `consume_hotkey: false` in config but you want to test interception without editing the file.

Example: `switch --consume`

**Section sources**
- [main.rs:101](file://crates/app/src/main.rs#L101)
- [main.rs:671-676](file://crates/app/src/main.rs#L671-L676)

#### `--count N`

- **Type**: `u8`, derived from a string.
- **Default**: `1`.
- **Behavior**: clamped to `>= 1` inside `start_injector` via `opts.count.max(1)`, then loops `0..count`. For `i > 0`, sleeps `gap_ms` before sending.
- **Interaction**: effective only in `--send` and `--selftest` (via `start_injector`). Ignored elsewhere.

Example: `switch --send "ctrl+shift" --count 2`

**Section sources**
- [main.rs:109](file://crates/app/src/main.rs#L109)
- [main.rs:1792-1820](file://crates/app/src/main.rs#L1792-L1820)

#### `--gap-ms`

- **Type**: `u64`, derived from a string. Normalized key is `gapms`.
- **Default**: `120`.
- **Behavior**: stored in `opts.gap_ms`, used as the inter-send sleep in `start_injector`.

Example: `switch --send "ctrl+shift" --gap-ms 200`

**Section sources**
- [main.rs:110](file://crates/app/src/main.rs#L110)
- [main.rs:1874](file://crates/app/src/main.rs#L1874)
- [main.rs:1792-1820](file://crates/app/src/main.rs#L1792-L1820)

#### `--hold-ms`

- **Type**: `u64`, derived from a string. Normalized key is `holdms`.
- **Default**: `40`.
- **Behavior**: passed to `tap()` and used inside `run_recode()` (copy/paste hold), plus forwarded to the worker thread as `worker_hold` for synthetic `Ctrl+C`/`Ctrl+V`.

Example: `switch --hold-ms 100`

**Section sources**
- [main.rs:111](file://crates/app/src/main.rs#L111)
- [main.rs:1875](file://crates/app/src/main.rs#L1875)
- [main.rs:922-949](file://crates/app/src/main.rs#L922-L949)

#### `--linger-ms`

- **Type**: `u64`, derived from a string. Normalized key is `lingerms`.
- **Default**: `700`.
- **Behavior**: stored in `opts.linger_ms`; after all sends in `start_injector`, if `exit_when_done` (i.e., `--selftest`), sleeps this duration then calls `std::process::exit(0)`.

Example: `switch --selftest "rctrl" --linger-ms 1200`

**Section sources**
- [main.rs:112](file://crates/app/src/main.rs#L112)
- [main.rs:1877](file://crates/app/src/main.rs#L1877)
- [main.rs:1792-1820](file://crates/app/src/main.rs#L1792-L1820)

#### `--settle-ms`

- **Type**: `u64`, derived from a string. Normalized key is `settlems`.
- **Default**: `150`.
- **Behavior**: passed into `run_recode()` and then to `recode_selection` as the interval before restoring the buffer snapshot — gives slow apps time to read the clipboard.

Example: `switch --settle-ms 400`

**Section sources**
- [main.rs:115](file://crates/app/src/main.rs#L115)
- [main.rs:1876](file://crates/app/src/main.rs#L1876)
- [main.rs:1331-1334](file://crates/app/src/main.rs#L1331-L1334)

#### `--signal reload|takeover|pause|resume`

- **Type**: `String` (value required).
- **Default**: `None`.
- **Behavior**: if present, the very next step in `main()` is the signal branch. `send_signal()` lowercases the name and maps `"reload"` → `Signal::Reload`, `"takeover"` → `Signal::Takeover`, `"pause"` → `Signal::Pause`, `"resume"` → `Signal::Resume`; anything else returns `Err("--signal: ждали reload, takeover, pause или resume, получено {other:?}")`. On success it prints `сигнал {name} отправлен слушателю (pid {})`.

The `pid {}` value comes from `switch_win::ipc::post(signal)`, which resolves the target window by class `QEX.Switch.listener` and reads the **listener process id** via `GetWindowThreadProcessId(hwnd, &mut listener_pid)`. That number is therefore the pid of the *running listener*, not of the process that typed the flag. This is deliberate: `post()` also carries the caller's own pid in the message's `lParam` (via `std::process::id()`) so that the listener can record `ipc: пришёл сигнал {signal:?} от pid N` in the journal, producing two distinct ids in one exchange — the outgoing `pid {}` and the incoming `от pid N`.

On `--cfg(not(windows))`, `send_signal` returns `Err("сигналы работающему слушателю пока умеет отправлять только Windows")`; this is **not** a panic — it is a plain `Result::Err` string that `main()` surfaces as `switch:` on stderr and `FAILURE` as the exit code.

Note: the `usage()` block lists all four signals (`reload`, `takeover`, `pause`, `resume`) explicitly in its examples. `--signal pause` and `--signal resume` are recognized by parsing and handled by the listener's `Signal::Pause` / `Signal::Resume` variants (window classes `QEX.Switch.pause` and `QEX.Switch.resume`), which the mute/resume machinery in the listener applies via `set_muted()` → `Engine::set_muted`. `--pause` itself is a separate internal flag described below.

Signal delivery was verified by a live measurement on 2026-12-08: `--signal reload` reached the running listener — the journal shows «ipc: пришёл сигнал Reload от pid 26712», and listener 28112 restarted as 35856. The layer reviews' claim that `FindWindowExW(None, …)` cannot find a message-only window and the signals do not work was **refuted** by that measurement. A separate audit caveat (item 2.11): the `RegisterWindowMessageW` result in `ipc.rs` is unchecked — on failure id = 0 = `WM_NULL`, `PostMessageW` succeeds, and the CLI prints success although the listener received nothing.

- **Interaction**: mutually exclusive with every other action flag (`--send`, `--selftest`, `--record`, `--spy`, `--consume`, `--init`, `--pause`).

Examples:
- Windows: `switch --signal reload`
- Linux/macOS: same flag, but returns an error string (never fails with an exception; printed to stderr and exits `FAILURE`).

Common pitfalls:
- Expecting `--signal` to work on non-Windows platforms. It is a no-op and emits the above error text instead.
- Assuming `pid {}` is the current process. It is the listener's pid. A mismatch against `std::process::id()` is expected and correct by design, because the sender and listener are different processes.

**Section sources**
- [main.rs:104](file://crates/app/src/main.rs#L104)
- [main.rs:541-555](file://crates/app/src/main.rs#L541-L555)
- [main.rs:1930-1938](file://crates/app/src/main.rs#L1930-L1938)
- [ipc.rs:61-63](file://crates/win/src/ipc.rs#L61-L63)
- [ipc.rs:70-82](file://crates/win/src/ipc.rs#L70-L82)
- [ipc.rs:350-374](file://crates/win/src/ipc.rs#L350-L374)

#### `--pause <pid>`

- **Type**: `u32` (value required). Normalized key is `pause`.
- **Default**: `None`.
- **Behavior**: internally applied to a listener instance. When set, `set_muted(engine, journal, on, pid)` stores the pid into `MUTED_PID` and, if muting, starts `spawn_watchdog`, which polls `OpenProcess(pid)` once per second (`WATCHDOG_STEP_MS = 1000`) and clears the mute when the target process disappears. The window class `QEX.Switch.pause` and the `Signal::Pause` message carry this pid in `lParam`. The flag is deliberately restricted to a listener: if combined with `--send`, `--selftest`, `--record`, `--spy`, or `--signal`, `parse_args` rejects it with `--pause работает только у слушателя`. It is also silently stripped from the argument list rebuilt by `restart_self()` before restarting, and replaced with the fresh `muted` pid so the new copy is born muted correctly.
- **Interaction**: mutually exclusive with all non-listener modes; always paired with a pid.

Example: `switch --pause 1234`

**Section sources**
- [main.rs:429](file://crates/app/src/main.rs#L429)
- [main.rs:108](file://crates/app/src/main.rs#L108)
- [main.rs:328-345](file://crates/app/src/main.rs#L328-L345)
- [main.rs:490-525](file://crates/app/src/main.rs#L490-L525)
- [main.rs:451-471](file://crates/app/src/main.rs#L451-L471)
- [main.rs:809-816](file://crates/app/src/main.rs#L809-L816)
- [main.rs:1942-1949](file://crates/app/src/main.rs#L1942-L1949)

#### `--print-config`

- **Type**: boolean flag.
- **Default**: `false`.
- **Behavior**: prints only `config::locate(opts.config.as_deref()).display()` to stdout and returns `SuccessCode::SUCCESS`. No config parsing, no journal opening, no listener.

Example: `switch --print-config`

**Section sources**
- [main.rs:117](file://crates/app/src/main.rs#L117)
- [main.rs:175-177](file://crates/app/src/main.rs#L175-L177)

#### `--print-log`

- **Type**: boolean flag.
- **Default**: `false`.
- **Behavior**: prints only `config::log_path(opts.config.as_deref()).display()` to stdout and returns `SuccessCode::SUCCESS`. Does not create the log file; documented as being useful for shells such as `switch.bat` to show a human where to read it.

Example: `switch --print-log`

**Section sources**
- [main.rs:118](file://crates/app/src/main.rs#L118)
- [main.rs:181-183](file://crates/app/src/main.rs#L181-L183)

#### `--init`

- **Type**: boolean flag.
- **Default**: `false`.
- **Behavior**: calls `config::load(opts.config.as_deref())`, which creates a default file if missing. All diagnostics (created vs already existed, all `loaded.warnings`) go to stderr, while `println!("{}", loaded.path.display())` goes to stdout so scripts can capture it unambiguously. Returns `ExitCode::SUCCESS` afterwards.
- **Interaction**: mutually exclusive with `--send`, `--selftest`, and any hotkey recording flag.

Example: `switch --init`

**Section sources**
- [main.rs:119](file://crates/app/src/main.rs#L119)
- [main.rs:218-243](file://crates/app/src/main.rs#L218-L243)

#### `--start-listener`

- **Type**: boolean flag.
- **Default**: `false`.
- **Behavior**: `start_listener_cmd()` checks the instance mutex: if a listener is alive it exits immediately, otherwise it raises a **detached** copy of itself (`DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`, all three stdio to null) and exits within ~50 ms. The listener keeps living as a grandchild outside the caller's process tree. The switch exists for the installer: an exe CustomAction with `Return="ignore"` (type 82) synchronously waits for the direct child, so launching the listener itself would hang msiexec (measured 2026-12-08). The MSI action `StartApp` calls this switch after `InstallFinalize`.
- **Interaction**: not combinable with any other action (`--start-listener не совмещается ни с одним другим действием`).

Example: `switch --start-listener`

#### `--stop-listener`

- **Type**: boolean flag.
- **Default**: `false`.
- **Behavior**: `stop_listener_cmd()` posts `Takeover` to the running listener and waits for the process to end itself: 2 s for a graceful exit (40 probes of 50 ms), then a forced kill and up to 1 s more of waiting. It returns control only when the process is gone; if no listener is running there is nothing to stop, which is success; if the pid has already been replaced, the new process is not touched. Unlike `--signal takeover`, which only posts a message and returns at once, this switch gives the installer the invariant “nobody is left holding the files”. The MSI action `StopListener` calls it before `InstallValidate`. On non-Windows builds it returns an error.
- **Interaction**: not combinable with any other action (`--stop-listener не совмещается ни с одним другим действием`).

Example: `switch --stop-listener`

**Section sources**
- [main.rs:778-855](file://crates/app/src/main.rs#L778-L855)
- [product.wxs:193-240](file://installer/product.wxs#L193-L240)

#### `--autostart on|off|off-mine|status`

- **Type**: string value required (`on`, `off`, `off-mine`, `status`); case and dashes in the flag name are irrelevant, the value is lower-cased by `parse_args`.
- **Default**: `None`.
- **Behavior**: `autostart_cmd(mode)` asks the operating system for the path of the running executable (`std::env::current_exe()`) and works only with the single `qexSwitcher` value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, through `switch_win::autostart`. `on` writes the path in double quotes as `REG_SZ` (quotes always, not only when the path has spaces, because the shell truncates an unquoted command at the first space). `off` deletes the value. `off-mine` clears the entry only when it points at THIS copy: with a foreign path (`Stale`, e.g. a portable copy in another folder) it answers `автозапуск оставлен: запись указывает на другой файл (<старое>), а не на эту копию` and touches nothing — the installer uses this switch on uninstall (the `AutostartOff` action) so removing the MSI copy does not switch off the portable copy's autostart. `status` never writes. The sentences are fixed and say which state was found, not only that something happened: `on` answers `автозапуск включён: <значение>` for a fresh entry, `автозапуск уже включён: <значение>` when this exact copy was already recorded, `автозапуск переведён на эту копию: было <старое>, стало <новое>` when a different path was replaced; `off` answers `автозапуск выключен: снято <значение>`, `автозапуск выключен: снято устаревшее <значение>` or `автозапуск выключен: значения в реестре нет`; `status` answers `автозапуск включён: <значение>`, `автозапуск выключен · было бы: <значение>` (what `on` would record), or two lines naming the recorded path, this executable, and the command that would move the entry here.
- **State model**: `switch_win::autostart::state()` returns `Off` (no value), `On` (value equals this exe) or `Stale(previous)` (value points elsewhere). Path comparison ignores case and treats `/` as `\`, everything else must match — a similar but different path means a different copy will start at logon.
- **Interaction**: rejected together with `--send`, `--selftest`, `--set-hotkey`, `--set-double-hotkey`, `--spy-keys`, `--signal`, `--init`, `--consume` and `--pause`, and an unknown mode is a parse error, so a typo never looks like a completed action. `--help`, `--print-config` and `--print-log` are not rejected, because their branches return earlier in `main()`: combined with them the registry is not touched at all, and the printed path is what the caller sees.
- **Ownership**: the program owns this one registry value — the checkboxes in the tray and in the settings window (`set_autostart`) and this flag are its writers, and none of them touches `config.json`. The MSI wizard has no autostart checkbox (WiX cannot make it work, measured), so installing does not add a logon entry the user did not ask for; uninstall clears only the package's own entry through `off-mine`.

Example: `switch --autostart on` · `switch --autostart status`

**Section sources**
- [main.rs:204-217](file://crates/app/src/main.rs#L204-L217)
- [main.rs:581-632](file://crates/app/src/main.rs#L581-L632)
- [autostart.rs:1-102](file://crates/win/src/autostart.rs#L1-L102)
- [main.rs:1953-2031](file://crates/app/src/main.rs#L1953-L2031)

#### `--help` / `-h`

- **Type**: boolean flag (also `-h`).
- **Default**: `false`.
- **Behavior**: in `main()`, `print!(usage())` and return `ExitCode::SUCCESS`. Note that help is handled **after** parsing succeeds; the usage block is returned by the `usage()` function.

Example: `switch --help`

**Section sources**
- [main.rs:175-178](file://crates/app/src/main.rs#L175-L178)
- [main.rs:2047-2174](file://crates/app/src/main.rs#L2047-L2174)

### Argument Parsing (`parse_args`)

`parse_args(args)` iterates manually over `std::env::args().skip(1)` so values following a flag can be consumed from the same iterator. Two helpers are defined locally:

- `value(name)` — grabs the next arg or errors with `<name> требует значение`.
- `number(name, raw)` — `raw.parse::<u64>().map_err(|_| format!("{name}: нужно целое число"))`.

Unknown arguments produce `format!("неизвестный аргумент {arg:?}")`, including the exact token typed (so case/dashes are preserved in the error).

Normalization: `flag_key(arg)` strips everything except alphanumeric characters and lowercases them. That is why `--set-hotkey`, `--SetHotKey`, `--set_hotkey` are identical, and why dashes/hyphens do not matter. However, positional tokens (those not starting with `-`) fail with `ожидался ключ вида --help, получено {arg:?}` — so a bare filename is an error, not silently swallowed.

Validation (post-loop, in order):

| Check | Condition | Error Message |
|---|---|---|
| Record conflicts | `opts.record` + `opts.send` or `opts.selftest` | `--set-hotkey/--set-double-hotkey не совмещаются с --send и --selftest` |
| Init conflicts | `opts.init` + (`send` / `selftest` / `record`) | `--init не совмещается с --send, --selftest и записью хоткея` |
| Spy conflicts | `opts.spy` + (`send` / `selftest` / `record` / `consume`) | `--spy-keys не совмещается с --send, --selftest, записью хоткея и --consume` |
| Spy-ms standalone | `opts.spy_ms > 0 && !opts.spy` | `--spy-ms работает только вместе с --spy-keys` |
| Signal conflicts | `opts.signal` + any other action flag | `--signal не совмещается ни с одним другим действием` |
| Autostart mode | `--autostart` value outside `on` / `off` / `off-mine` / `status` | `--autostart: нужно on, off, off-mine или status, получено {mode:?}` |
| Start-listener conflicts | `opts.start_listener` + any other action flag | `--start-listener не совмещается ни с одним другим действием` |
| Stop-listener conflicts | `opts.stop_listener` + any other action flag | `--stop-listener не совмещается ни с одним другим действием` |
| Pause-only-for-listener | `opts.pause.is_some()` + (`send` / `selftest` / `record` / `spy` / `signal`) | `--pause работает только у слушателя` |

**Section sources**
- [main.rs:1863-1952](file://crates/app/src/main.rs#L1863-L1952)

### Failure Path for Invalid Arguments

When `main()` receives an error from `parse_args`, it prints:

```
switch: <err>

<usage text>
```

All of this goes to **stderr**, and the process exits with `ExitCode::FAILURE`. The user gets the specific message plus the full usage block, making unknown flags discoverable.

**Section sources**
- [main.rs:164-170](file://crates/app/src/main.rs#L164-L170)
- [main.rs:1863-1952](file://crates/app/src/main.rs#L1863-L1952)

### Injection Timing Engine (`start_injector` and `tap`)

Both `--send` and `--selftest` funnel through `start_injector(journal, spec, opts, exit_when_done)`:

```mermaid
flowchart TD
    A(["start_injector"]) --> B["concretize(&spec)"]
    B --> C{"make_injector() returns Some?"}
    C -->|No| D["journal line \"error: отправка клавиш на этой платформе недоступна\"<br/>spawn(empty thread)"]
    C -->|Yes| E["spawn(thread): sleep 500 ms"]
    E --> F["loop i in 0..count"]
    F --> G{"i > 0 ?"}
    G -->|Yes| H["sleep gap_ms"]
    G -->|No| I["tap(backend, keys, hold)"]
    H --> I
    I --> J{"Err?"}
    J -->|Yes| K["journal line error ... break"]
    J -->|No| L{"i < count-1 ?"}
    L -->|Yes| F
    L -->|No| M{"exit_when_done ?"}
    M -->|Yes| N["sleep linger_ms<br/>process.exit(0)"]
    M -->|No| O(["thread ends"])
```

**Diagram sources**
- [main.rs:1792-1820](file://crates/app/src/main.rs#L1792-L1820)
- [main.rs:1823-1833](file://crates/app/src/main.rs#L1823-L1833)

`tap(backend, keys, hold_ms)` presses keys down in declaration order, sleeps `hold_ms`, then releases them in reverse order. Keys are concretized so modifier sides become concrete (`Side::Any` modifiers resolve to `Left`).

**Section sources**
- [main.rs:1792-1833](file://crates/app/src/main.rs#L1792-L1833)

### `usage()` Text

`usage()` returns a multi-line static string containing:

- Program description (`qexSwitcher — переключатель раскладки по горячим клавишам (аналог Punto Switcher)`).
- `Использование:` section listing the canonical forms of every flag combination, including `--gap-ms 120`, `--hold-ms 70`, `--linger-ms 700`, and `--settle-ms 150` with their actual defaults from `Options::default()`, plus `--signal reload`, `--signal takeover`, `--signal pause`, and `--signal resume`, the `--start-listener` and `--stop-listener` lines, and the four `--autostart status|on|off|off-mine` lines.
- Notes on flag naming insensitivity, recording workflow, tray menu, intercept-check procedure with `--spy-keys`, what `--autostart` writes and why the scheduler is not used, the second-instance restriction, console gate, clipboard pipeline steps 1.1–1.5, selection restoration, `--settle-ms` rationale, config format and fields (including `log_file`, `log_max_bytes`, `caps_switches_layout`, `caps_hold_ms`, and `recode_switches_layout`), and journal/config location.

The help branch prints it verbatim via `print!(usage())`. The error branch embeds it under `switch: <err>\n\n`.

The 2026-12-08 audit (item 2.16) notes that the help is incomplete: `usage()` does not describe `--help`, `--config`, `--restarts` and `--pause`, although the parser accepts them.

**Section sources**
- [main.rs:2047-2174](file://crates/app/src/main.rs#L2047-L2174)

## Dependency Analysis

The CLI layer depends on the core library for configuration, engine, journal, and hotkey types, and conditionally on the Windows-specific crate.

```mermaid
graph LR
    subgraph "crates/app"
        app["switch-app (main.rs)"]
        rec["record.rs"]
    end
    subgraph "crates/core"
        cfg["config"]
        eng["engine"]
        jrn["journal"]
        hk["hotkey"]
        act["action"]
        clip["clipboard"]
        inp["input"]
    end
    subgraph "crates/win"
        win["windows hooks / IPC / instance / inject / clipboard / focus / vk"]
    end

    app --> cfg
    app --> eng
    app --> jrn
    app --> hk
    app --> act
    app --> clip
    app --> inp
    app --> win
    rec --> hk
    rec --> inp
    app -.cfg(windows).-> win
```

**Diagram sources**
- [main.rs:1-109](file://crates/app/src/main.rs#L1-L109)

Coupling summary:

- `main.rs` owns the entire control plane: parsing, early-exit orchestration, and dispatch into recorder/spy/injector/listener.
- Platform code is gated behind `#[cfg(windows)]` and `#[cfg(not(windows))]`, notably `send_signal`, `notify_reload`, `restart_self`, `make_backend`, `make_injector`, `make_clipboard`, and `wait_hotkey_release`.
- No circular dependency: `app` → `core` → `win` only through the Windows feature gate.

**Section sources**
- [main.rs:1-109](file://crates/app/src/main.rs#L1-L109)
- [main.rs:541-555](file://crates/app/src/main.rs#L541-L555)

## Performance Considerations

- **Early returns**: help, print-config, print-log, signal, autostart, and init avoid the costly `config::load()` and `Journal::open()` paths entirely. Only the full listener path pays these costs.
- **Injector startup**: `start_injector` always sleeps 500 ms before the first send so the target application is ready; this is fixed overhead regardless of `--count`.
- **Hold vs gap trade-off**: increasing `--hold-ms` lengthens each synthetic press; increasing `--gap-ms` increases delay between repetitions. Tune `--hold-ms` for slow applications that miss rapid synthetic key-ups.
- **Settle window**: `--settle-ms` prevents a race where the destination app reads the clipboard before the injected paste completes. Larger values are safer for heavy editors; smaller values make the tool feel snappier.
- **Self-test linger**: `--linger-ms` buffers the exit after the last send so observers (and consoles) get a chance to flush output.
- **Spy polling granularity**: the spy loop caps its `recv_timeout` at 200 ms, which bounds reactivity against CPU idle. When `--spy-ms` is unset, the artificial 3600 s timeout keeps the loop alive indefinitely.
- **Pause watchdog cost**: the mute-watchdog polls `OpenProcess` once per second (`WATCHDOG_STEP_MS = 1000`), which is negligible load but guarantees the pause is cleared promptly if the settings window is killed.

## Troubleshooting Guide

### Common Pitfalls and Diagnostics

| Symptom | Cause | Resolution |
|---|---|---|
| `switch: незнакомый аргумент "--foo"` (plus usage) | Unknown flag passed. Note the token is printed verbatim. | Confirm spelling and that dashes do not matter for parsing. |
| `switch: --signal требует значение` | Missing the required value for `--signal`. | Add a name: `reload`, `takeover`, `pause`, or `resume`. |
| `switch: <name> требует значение` | A flag that expects a value received none. | Supply the required value (all flags except booleans require one). |
| `switch: несовместимые комбинации...` | Conflicting flags combined. | Remove the conflicting flag; see the mutual-exclusion table above. |
| `switch: --pause работает только у слушателя` | `--pause` combined with a non-listener mode. | Run only a listener with `--pause`; it cannot combine with `--send`, `--selftest`, `--set-hotkey`, `--spy-keys`, or `--signal`. |
| `switch: сигналы работающему слушателю пока умеет отправлять только Windows` | `--signal` run on Linux/macOS. | Restart the listener on the target platform instead; or accept that in-process reload must be manual. |
| `второй экземпляр не запускаем: ...` | Another listener already holds the instance mutex. | Close the existing listener or run a mode that deliberately shares (`--send`, `--spy-keys`, `--set-hotkey`). |
| `нет ни одного правила: задайте hotkey или double_hotkey в конфиге` | Listener started with no rules. | Set `hotkey`/`double_hotkey` first using `--set-hotkey`/`--set-double-hotkey`. |
| `самопроверка молчала бы и выглядела как сломанный хоткей` | `ignore_injected` blocking its own injection. | This is expected; `--selftest` forces `ignore_injected` off automatically. |
| No output from `--send` | No listener is running to receive the injected event. | Start `switch.exe` (the listener) separately, or use `--selftest`. |
| `recode error: буфер обмена на этой платформе ещё не подключён` (journal line, not console output) | Non-Windows target. | Run on Windows, where clipboard APIs are wired. |
| `сигнал reload отправлен слушателю (pid 1234)`, but `std::process::id()` prints something else | `pid {}` is intentionally the **listener's** pid, reported by `ipc::post`, which derives it via `GetWindowThreadProcessId`. The two processes differ by design. | This is correct behaviour. Match the `pid {}` in `--signal` output against the corresponding `ipc: пришёл сигнал ... от pid N` line in the journal rather than against your own process id. |

### Verification Checklist

1. Use `switch --print-config` to verify where the config is resolved.
2. Use `switch --print-log` to find the journal path without starting a listener.
3. Use `switch --help` to confirm every accepted flag form.
4. For intercept verification, start a listener, then run `switch --spy-keys` (optionally `--spy-ms 5000`) and compare whether keys appear; absence proves hiding works.
5. For functional verification, use `switch --selftest "" --count 3 --gap-ms 100 --hold-ms 60 --linger-ms 500`.
6. To confirm an in-place reload, run `switch --signal reload` and look for both `сигнал reload отправлен слушателю (pid …)` on stdout and the matching `ipc: пришёл сигнал Reload от pid …` line in the journal of the receiving listener.

**Section sources**
- [main.rs:164-170](file://crates/app/src/main.rs#L164-L170)
- [main.rs:541-555](file://crates/app/src/main.rs#L541-L555)
- [main.rs:671-676](file://crates/app/src/main.rs#L671-L676)
- [main.rs:1631-1696](file://crates/app/src/main.rs#L1631-L1696)
- [main.rs:1792-1820](file://crates/app/src/main.rs#L1792-L1820)

## Conclusion

The `switch` CLI is a small, deliberate control surface built around `Options`, `parse_args()`, and `usage()`. Its design philosophy centers on three ideas:

- **Explicit short-circuits**: every single-purpose mode (help, print-config, print-log, signal, autostart, init) returns early, preventing accidental overlap with the heavy listener/injection path.
- **Normalized flag names**: `flag_key()` makes dashes, casing, and underscores interchangeable, reducing friction for users while preserving the original token in error messages.
- **Separation of injection and listening**: `--send` talks to an existing listener and needs no rules; `--selftest` becomes its own listener and temporarily disables `ignore_injected`; `--set-hotkey` and `--set-double-hotkey` record to disk and notify the running listener to reload; `--signal` dispatches to an external listener without owning either role.

Flag interactions are enforced in two places: `parse_args()` validation blocks prevent contradictory combinations at parse time, and the `main()` early-return chain prevents meaningless combinations at runtime. Platform differences are concentrated in `#[cfg(windows)]` / `#[cfg(not(windows))]` guards, most visibly around `--signal` and the clipboard/recoding pipeline. The addition of `--signal pause` / `--signal resume` and the internal `--pause <pid>` flag lets the settings window temporarily suspend recode processing so that `Ctrl+C`/`Ctrl+V`/arrow combinations used for recording and selection do not leak into the editor under focus.

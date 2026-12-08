# Journal & Logging

<cite>
**Referenced Files in This Document**
- [journal.rs](file://crates/core/src/journal.rs)
- [config.rs](file://crates/core/src/config.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [action.rs](file://crates/core/src/action.rs)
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

The `Journal` type is an append-only event log for the Switch application. Its job is deliberately narrow: given a file path, open it for appending and write one timestamped line per event. The `mirror` flag additionally duplicates each line to `stderr`; the listener constructor turns it on, so a console run shows the same lines live, while the settings window opens its own `switch-ui.log` next to the executable with mirroring switched off. The design emphasizes reliability over completeness — if the log file cannot be created (for example, because the target directory lacks write permissions), startup does **not** abort; instead the journal silently degrades to mirror-only output so that the rest of the application can still run. The file is not unbounded: once the recorded byte count passes `log_max_bytes`, `line()` renames the full file to `<name>.1` and continues from a fresh one.

This document explains the struct and its methods, the thread-safety model provided by an interior `Mutex<Sink>`, how the byte counter and the built-in rotation work, how the open handle is retained across runs, how the logger integrates with configuration loading, engine rule matching, lifecycle events, and spawn failures, and finally the operational caveats such as the single-generation `.1` backup and append performance decay on very large files.

## Project Structure

The logging facility lives entirely in a single module under the `core` crate, and every journal write comes from outside it: the CLI entry point (`app/src/main.rs`), the tray loop (`app/src/tray.rs`), and the settings window (`ui/src/main.rs`). Inside `core` nothing logs — neither `engine.rs` nor `action.rs` imports the type, `config.rs` only borrows `journal::DEFAULT_MAX_BYTES` as the default of `log_max_bytes`, and `stub` calls the free `stamp()` function.

```mermaid
graph TB
    subgraph "switch_app"
        main_rs["crates/app/src/main.rs<br/>--print-log, --spy-keys, --selftest"]
    end

    subgraph "switch_core"
        journal_rs["crates/core/src/journal.rs<br/>Journal struct + line/stamp"]
        config_rs["crates/core/src/config.rs<br/>LoadedConfig.log_path"]
        engine_rs["crates/core/src/engine.rs<br/>RuleKind, Engine::on_key"]
        action_rs["crates/core/src/action.rs<br/>spawn error reporting"]
    end

    fs_file[("switch.log<br/>on disk")]
    stderr[("stderr<br/>console mirror")]

    main_rs -->|constructs| journal_rs
    main_rs -->|resolves path from| config_rs
    main_rs -->|lifecycle writes| journal_rs
    main_rs -->|deliver() logs every fired rule| journal_rs
    engine_rs -->|per-fire Outcome produces| main_rs
    action_rs -->|spawn failure reports| journal_rs
    journal_rs --> fs_file
    journal_rs --> stderr
```

**Diagram sources**
- [journal.rs:21-142](file://crates/core/src/journal.rs#L21-L142)
- [config.rs:59-65](file://crates/core/src/config.rs#L59-L65)
- [main.rs:233-253](file://crates/app/src/main.rs#L233-L253)
- [main.rs:589-621](file://crates/app/src/main.rs#L589-L621)

**Section sources**
- [journal.rs:21-142](file://crates/core/src/journal.rs#L21-L142)
- [main.rs:233-253](file://crates/app/src/main.rs#L233-L253)

## Core Components

### The `Journal` Struct

`Journal` holds five fields:

- `path: PathBuf` — the filesystem path handed to the constructor; `Journal::console_only` stores an empty one. It is exposed publicly via `path()` so callers can display it or reuse it elsewhere, and `main.rs` prints it in the startup `journal:` line.
- `sink: Mutex<Sink>` — the only interior mutable state. `Sink` pairs the open handle `file: Option<std::fs::File>` with `written: u64`, the running byte count kept up to date by increment so that no `metadata()` call is needed per line. `Some(file)` means writes go to disk, `None` means the file could not be opened or is switched off by an empty `log_file`. One `Mutex` over that pair makes the same `Journal` safely shareable between threads and keeps a rotation from splitting a line between two files.
- `mirror: bool` — when `true`, every line written to disk is also emitted to `stderr` via `eprint!`. This is what makes `--spy-keys` and `--selftest` console modes self-explanatory.

### `stamp()` — Timestamp Formatting

The free function `stamp()` produces the human-readable prefix attached to every log line. It calls `chrono::Local::now()` and formats it with the format string `%Y-%m-%d %H:%M:%S%.3f`, producing a fixed-width `YYYY-MM-DD HH:MM:SS.mmm` token such as `2026-12-06 12:03:45.127`. Millisecond precision is sufficient to order high-frequency key events while staying short enough to keep the log readable. `line()` concatenates this stamp with the caller's message and a newline before writing.

### `open(path, mirror)` — Constructor and Fail-Open Behavior

`Journal::open` builds an `OpenOptions` set with `.create(true).append(true)` and opens the path. The crucial detail is the `.ok()` adaptor chained onto `open(&path)`: it converts the resulting `std::io::Result<File>` into an `Option<File>`, so a permission error, invalid path, or missing parent directory becomes `None` rather than bubbling up. The constructor then wraps that option in a `Mutex` and returns `Ok(Self)`. Because `open` always returns `Ok` (it never returns `Err`), callers must check `file_failed()` after construction to detect the degraded mode.

This "fail open" design is intentional: the journal is a diagnostics aid, not a hard dependency. If the log file cannot be written, the user still gets console output (when mirroring is enabled) and the application continues to function.

### `path()` and `file_failed()` Accessors

- `path()` simply returns a reference to the stored path, used by `main.rs` to resolve the log filename against the config directory.
- `file_failed()` takes ownership of no data and borrows mutably through the mutex just long enough to inspect whether the inner `Option` is `None`. It uses `unwrap_or(true)` so that a poisoned mutex (a panic while holding the lock) is treated conservatively as "file failed". This lets `run()` print a warning ("journal is mirror-only") early, before any serious work begins.

### `line(msg)` — The Write Primitive

`line` is the only way to emit a log line. Its algorithm is:

1. Build the full line string by formatting the current stamp followed by the message and a newline.
2. Acquire the lock on the inner file option.
3. If the guard holds `Some(file)`, call `write_all` on the bytes and immediately `flush()`. Both results are discarded with `let _ = ...`, so a write or flush failure is recorded nowhere and no error propagates — the caller is responsible for `file_failed()`.
4. After releasing the lock, if `mirror` is `true`, `eprint!(line)` outputs the identical text to the standard error stream.

Note that the mirror emission happens **outside** the lock, so failing to write to `stderr` (for example a broken pipe or closed TTY) cannot deadlock the hot path.

**Section sources**
- [journal.rs:109-124](file://crates/core/src/journal.rs#L109-L124)

## Architecture Overview

The journal sits at the bottom of the logging layer: nothing writes to it except through `Journal::line`. Every writer — the CLI bootstrap, the hook callback thread, and the action spawner — holds a shared reference (`Arc<Journal>` in the app, bare references in core code). Shared access is serialized by the interior `Mutex`, giving each write atomicity and ordering without any explicit coordination at the call sites.

```mermaid
sequenceDiagram
    participant CLI as "main.rs::run"
    participant Cfg as "config::load"
    participant J as "Journal::open"
    participant FS as "OS Filesystem"
    participant Hook as "input backend / hook thread"
    participant Eng as "engine.rs::on_key -> Outcome{fired}"
    participant Del as "main.rs::deliver()"
    participant Act as "action.rs::run"

    CLI->>Cfg: load(explicit)
    Cfg-->>CLI: LoadedConfig { path, dir, config }
    CLI->>J: open(resolve(dir, config.log_file), true)
    J->>FS: OpenOptions::create(true).append(true).open(path)
    FS-->>J: Option<File> (Some or None)
    J-->>CLI: Ok(Journal)
    CLI->>Hook: start_backend(journal)
    Hook->>Eng: on_key(event)
    Eng-->>CLI: Outcome { fired: Fire{kind, spec, keys, consume} }
    CLI->>Del: deliver(journal, actions, fire, hold_ms, settle_ms)
    Del->>J: line("fired: rule=... spec=... keys=...")
    Del->>Act: action::run(prepared, fire, resolved)
    Act-->>Del: Ok(status) / Err(err)
    Del->>J: line("recode: ..." / "recode error: ..." / "action: ...")
```

**Diagram sources**
- [journal.rs:49-81](file://crates/core/src/journal.rs#L49-L81)
- [main.rs:233-253](file://crates/app/src/main.rs#L233-L253)
- [main.rs:1163-1220](file://crates/app/src/main.rs#L1163-L1220)

**Section sources**
- [journal.rs:49-124](file://crates/core/src/journal.rs#L49-L124)
- [main.rs:233-253](file://crates/app/src/main.rs#L233-L253)

## Detailed Component Analysis

### `Journal` Field-by-Field Semantics

| Field | Type | Purpose | Thread-Safety Implication |
| --- | --- | --- | --- |
| `path` | `PathBuf` | Resolved log file path; exposed via `path()` | Immutable after construction; `&Path` return is cheap and safe |
| `file` | `Mutex<Option<std::fs::File>>` | Optional OS file handle for append-only writes | The only mutable interior; every write locks it, guaranteeing serialized append and flush |
| `mirror` | `bool` | Whether to duplicate each line to `stderr` | Immutable boolean read; printed outside the lock |

### Constructor Detail: `open(path, mirror)`

The constructor accepts an owned `PathBuf` plus a `mirror: bool`. It constructs `OpenOptions` with create-and-append semantics, opens the file, and normalizes any `io::Error` away using `.ok()`. The resulting `Option<File>` is placed into a fresh `Mutex` and returned inside `Ok(Self)`. Because `mirror` is stored, later `line()` calls know whether to `eprint!`.

**Section sources**
- [journal.rs:49-81](file://crates/core/src/journal.rs#L49-L81)

### Write Path Detail: `line(msg)`

`line` performs the following steps internally:

1. Format the line: `{stamp()}  {msg}\n`.
2. Lock `self.file` and inspect the guard.
3. If `guard.as_mut()` yields `Some(file)`, write all bytes and flush.
4. On the `None` branch, both operations are skipped — the method remains non-blocking and side-effect-free beyond the successful cases.
5. Emit to `stderr` if `mirror` is set.

Because the lock is released before the mirror step, a slow or broken `stderr` sink can never hold up the next log write.

```mermaid
flowchart TD
    Start([line(msg) called]) --> Format["format('{}  {}\\n', stamp(), msg)"]
    Format --> Lock{"lock(self.file)"}
    Lock --> HasFile{"guard.is_some()?"}
    HasFile -->|No| MirrorCheck{"mirror == true?"}
    HasFile -->|Yes| Write["file.write_all(line.bytes())"]
    Write --> Flush["file.flush()"]
    Flush --> MirrorCheck
    MirrorCheck -->|No| Done([return])
    MirrorCheck -->|Yes| Eprint["eprint!(line)"]
    Eprint --> Done
```

**Diagram sources**
- [journal.rs:109-137](file://crates/core/src/journal.rs#L109-L137)

**Section sources**
- [journal.rs:109-137](file://crates/core/src/journal.rs#L109-L137)

### Integration Point 1 — Configuration Resolution (`config.rs`)

The log destination originates from configuration rather than being hard-coded. `config::log_path(explicit)` locates the config file, reads `log_file` out of the parsed JSON if present, falls back to `Config::default().log_file` (which is `"switch.log"`), and joins relative names against the config directory. This means `--print-log` can report a log location without ever opening the file, and the listener resolves the same name against `loaded.dir` during bootstrap.

**Section sources**
- [config.rs:213-227](file://crates/core/src/config.rs#L213-L227)
- [config.rs:59-65](file://crates/core/src/config.rs#L59-L65)

### Integration Point 2 — CLI Bootstrap and Lifecycle (`main.rs`)

`main.rs` is the primary owner of a `Journal` instance. At boot it resolves the log path using `resolve(&loaded.dir, &loaded.config.log_file)` and passes `mirror = true`, so every event is echoed to the console. The constructed `Journal` is wrapped in `Arc` and handed into `run(...)`. Inside `run()` the first writes record:

- The loaded config path, including whether a default config was created.
- Each config warning.
- A "mirror only" warning when `file_failed()` is true.
- The single-instance acquisition result.
- Each resolved rule (kind, spec, count, window, consume flag).
- Each prepared action (program path and arguments).
- The `--selftest` note about `ignore_injected` being temporarily disabled.
- IPC signals, takeover messages, and reload notifications.

Lifecycle writes also occur around restart handling: the process prints the command line used for the child, reports restart errors, and records when a reload signal was sent or rejected. Finally, `start_injector` and `deliver` write hook-start and rule-match lines, and `notify_reload` logs signal delivery outcomes. Right after the journal is opened, `main()` installs the process-wide panic hook: the listener has no window and nobody reads `stderr` when the process starts from the tray, so `panic: …` with file and line goes into the journal, and the death of the worker thread adds the line `worker: рабочий поток умер — перекодировка больше невозможна` ([main.rs:306-308](file://crates/app/src/main.rs#L306-L308), [main.rs:1294-1329](file://crates/app/src/main.rs#L1294-L1329), [main.rs:1089-1120](file://crates/app/src/main.rs#L1089-L1120)).

**Section sources**
- [main.rs:233-253](file://crates/app/src/main.rs#L233-L253)
- [main.rs:298-364](file://crates/app/src/main.rs#L298-L364)
- [main.rs:589-621](file://crates/app/src/main.rs#L589-L621)

### Integration Point 3 — Rule Match Writes (`deliver()` in `main.rs`)

Engine rules themselves do not call the journal directly. Instead, `engine.rs::on_key` returns an `Outcome` carrying a `Fire` object whose fields include `kind`, `spec`, `keys`, and `consume`. The caller in `main.rs` maps each `Fire` into a `deliver(...)` invocation, and `deliver` is where `line()` is called exactly once per matched rule. Its first journal write emits `fired: rule={kind} spec={spec} keys={...}`, followed by hook-key release waiting, recode outcome/error reporting, and action status reporting.

The `consume` field is resolved by the rule engine itself — decisions are made on key release, when held keys can finally be hidden retroactively — and is propagated into the `Fire` that reaches `deliver`. Consequently, a single matched rule produces exactly one `fired:` line whose `keys=` column lists every physical key involved, together with timestamps around recode and action phases. There is no per-completion firing loop; the journal reflects one emission per rule that actually fired.

**Section sources**
- [main.rs:1163-1220](file://crates/app/src/main.rs#L1163-L1220)
- [engine.rs:55-106](file://crates/core/src/engine.rs#L55-L106)
- [engine.rs:441-466](file://crates/core/src/engine.rs#L441-L466)

### Integration Point 4 — Spawn Failure Reporting (`action.rs`)

`action.rs` defines `ActionError`, which carries an `EmptyProgram` variant and a `Spawn { path, source }` variant wrapping the underlying `std::io::Error`. The `run` helper builds a `Command`, attaches `Stdio::null()` for stdin/stdout/stderr (and `CREATE_NO_WINDOW` on Windows), and calls `.spawn()`. A spawn failure maps to `ActionError::Spawn`. Up in the call chain this error is caught and reported through the journal — for example the `deliver` path writes a line prefixed `action error:`. Note that the journal is **not** imported inside `action.rs`; the error bubbles up to the caller, which owns the `Journal` and decides what to log.

**Section sources**
- [action.rs:64-99](file://crates/core/src/action.rs#L64-L99)
- [main.rs:1211-1219](file://crates/app/src/main.rs#L1211-L1219)

### `--print-log` Display

`main.rs` parses a `--print-log` flag into `Options.print_log`. During argument handling, if this flag is set the program prints the result of `config::log_path(opts.config.as_deref()).display()` and exits immediately with `ExitCode::SUCCESS`. Crucially, it does **not** create the log file — the config loader only reads it. This exists specifically so shell wrappers like `switch.bat` can tell the user where the log is located without launching the listener or touching the filesystem.

**Section sources**
- [main.rs:179-184](file://crates/app/src/main.rs#L179-L184)
- [config.rs:213-227](file://crates/core/src/config.rs#L213-L227)

### Sample Log Fragments

Representative timestamped entries produced by `line()` follow the pattern `{stamp}  {message}`. Based on the formatting calls throughout `main.rs` and `engine.rs`, fragments look like:

```
2026-12-06 12:03:45.127  start: config=C:\Switch\config.json
2026-12-06 12:03:45.128  fired: rule=hotkey spec=ctrl+shift keys=LCtrl+RShift
2026-12-06 12:03:45.129  action: stub.exe --log stub.log
2026-12-06 12:03:46.310  recode: OK
2026-12-06 12:03:47.005  keys: клавиши хоткея отпущены
2026-12-06 12:03:47.412  action: pid=8421
```

Every `fired:` line corresponds to exactly one matched rule, and the decision about whether `consume=true` is made on key release and carried into the corresponding log entry. In mirror mode (`--spy-keys`, `--selftest`) the exact same lines are also emitted to `stderr`, interleaved with the application's own console output.

**Section sources**
- [journal.rs:109-124](file://crates/core/src/journal.rs#L109-L124)
- [main.rs:1163-1220](file://crates/app/src/main.rs#L1163-L1220)

## Dependency Analysis

The journal depends on two standard-library features and one third-party crate: `std::fs::OpenOptions` for creating/opens handles, `std::io::Write` for writing/flushing, `std::sync::Mutex` for concurrency control, and `chrono::Local` for timestamps. It has no knowledge of the engine, config, or action modules — it is a leaf dependency, which keeps the logger testable and replaceable.

```mermaid
classDiagram
    class Journal {
        -PathBuf path
        -Mutex~Option~File~~ file
        -bool mirror
        +open(PathBuf, bool) Result
        +path() &Path
        +file_failed() bool
        +line(str) void
    }

    class Stamp {
        <<function>>
        +stamp() String
    }

    class Config {
        +String log_file
    }

    class LoadedConfig {
        +PathBuf path
        +PathBuf dir
        +Config config
        +bool created
        +Vec~String~ warnings
    }

    class Options {
        +bool print_log
        +bool spy
        +u64 spy_ms
        +bool selftest
    }

    Journal --> Stamp : "uses"
    LoadedConfig --> Config : "contains"
    Options --> LoadedConfig : "resolves log via"
```

**Diagram sources**
- [journal.rs:30-45](file://crates/core/src/journal.rs#L30-L45)
- [config.rs:59-65](file://crates/core/src/config.rs#L59-L65)
- [main.rs:89-120](file://crates/app/src/main.rs#L89-L120)

**Section sources**
- [journal.rs:30-142](file://crates/core/src/journal.rs#L30-L142)
- [config.rs:59-65](file://crates/core/src/config.rs#L59-L65)

## Performance Considerations

Several characteristics follow directly from the implementation.

**Concurrent writers contend on the mutex.** All callers — the input hook thread, the tray thread, the IPC receiver thread, and the main thread — share the same `Journal` (via `Arc` in the app) or borrow it (in tests and pure core logic). Writes are serialized by the interior `Mutex`, so contention is possible under heavy activity, but the critical section is extremely short: a couple of syscalls plus a `flush()`. The hook callback path therefore blocks only briefly; it never waits on anything external.

**Append semantics and retained open handle.** `open` opens the file once with `append(true)` and retains the handle for the lifetime of the process. Reopening per line would incur a syscall and an `fseek` to EOF on every message; retaining the handle lets the OS append buffer internally and reduces I/O overhead. `flush()` after every write trades some throughput for the guarantee that a crash loses at most one line — acceptable for a diagnostic log.

**Mirror emission is uncoupled from the lock.** Because `eprint!` runs after the `Mutex` is released, a slow `stderr` sink cannot stall subsequent log writes. This matters in `--spy-keys`, where keystrokes arrive continuously and the consumer may be a terminal emulator or a redirected file.

**Large log files degrade append performance.** As the file grows, the OS kernel's internal append buffer and the disk subsystem's write amplification increase, and seeking to EOF on fully buffered implementations becomes more expensive. There is no built-in rotation, so a long-running listener with many rule matches accumulates unbounded growth.

**Rotation must be handled externally.** The library intentionally knows nothing about rotating windows or size limits. Operators should rotate the log file through a scheduler or by replacing it between process restarts. Because `open` uses `create(false)` semantics (it never truncates), rotation by renaming and recreating works correctly: the running process continues writing into the old handle until exit, and the new process opens the fresh file.

**Section sources**
- [journal.rs:54-81](file://crates/core/src/journal.rs#L54-L81)
- [main.rs:589-621](file://crates/app/src/main.rs#L589-L621)

## Troubleshooting Guide

Common symptoms and their origins:

- **"switch: журнал пишется только в консоль (файл недоступен)"** — `file_failed()` returned `true` during `run()`. The underlying file could not be opened (permission error, missing parent directory, reserved path). Logs still appear in the console when mirroring is enabled, but nothing reaches disk. Verify the resolved path from `--print-log` and the directory's write permissions.
- **No log file at all after startup** — if `mirror` is `false` (the non-default case) and the file fails to open, `line()` silently skips all work. Only the `--spy-keys`/`--selftest` bootstrap sets `mirror = true`. Check the `Journal::open` call site if the log path looks wrong.
- **Missing keystrokes in `--spy-keys` output** — the observer uses `recv_timeout` with a 200 ms cadence and breaks when the monotonic deadline elapses or the channel disconnects. If `--spy-ms` is not supplied, it waits up to 3600 s (effectively forever) and requires Ctrl+C. Ensure `--spy-ms` is set when testing scripted behavior.
- **Duplicate or interleaved console lines** — because mirror writes to `stderr`, they mix with any other program output written there. Redirection of `stdout` alone will not capture them; redirect `stderr` explicitly.
- **Stale rules after editing `config.json`** — editing the config in place does not apply changes to a running listener. Use the reload mechanism (`--signal reload`) which logs its success or failure and restarts the process; `--init` is safer for scripting since it always reports whether a file was created.
- **Fewer log lines than expected during complex key sequences** — `deliver` writes exactly one `fired:` line per matched rule, not once per completion. When multiple hotkeys overlap within a press window, the rule engine aggregates them into a single `Fire` whose `keys=` list carries every involved physical key; confirm you are counting `fired:` lines rather than expecting one line per individual key-up event.

**Section sources**
- [journal.rs:102-107](file://crates/core/src/journal.rs#L102-L107)
- [main.rs:1163-1220](file://crates/app/src/main.rs#L1163-L1220)
- [main.rs:619-621](file://crates/app/src/main.rs#L619-L621)
- [main.rs:1652-1667](file://crates/app/src/main.rs#L1652-L1667)
- [main.rs:179-184](file://crates/app/src/main.rs#L179-L184)

## Conclusion

The `Journal` type is a compact, fail-open append-only logger that provides exactly what the rest of Switch needs: a timestamped, thread-safe, optionally mirrored event log backed by a single retained file handle. Its design decisions — `Mutex<Option<File>>` for interior mutation, `.ok()`-based fail-open in `open`, immediate `flush()` per line, and mirroring done outside the lock — collectively make it robust against I/O problems, safe to share across threads, and inexpensive enough to call from the hook callback path. Interaction points span configuration resolution (`log_path`), CLI bootstrap (construction, `--print-log`, lifecycle logging), engine-driven rule matching through `deliver()` (one `fired:` line per matched rule, with consume decisions carried from key release), and action spawn failures (error logging at the caller). Operational caveats are equally deliberate: external rotation is required, large files degrade append performance, and concurrent writers contend only on a tiny critical section that the hook path never meaningfully blocks on.

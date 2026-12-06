# Interactive Hotkey Recorder

<cite>
**Referenced Files in This Document**
- [record.rs](file://crates/app/src/record.rs)
- [main.rs](file://crates/app/src/main.rs)
- [config.rs](file://crates/core/src/config.rs)
- [hotkey.rs](file://crates/core/src/hotkey.rs)
- [input.rs](file://crates/core/src/input.rs)
- [hook.rs](file://crates/win/src/hook.rs)
- [lib.rs (win)](file://crates/win/src/lib.rs)
- [console_window.rs](file://crates/win/src/console_window.rs)
- [Cargo.toml (app)](file://crates/app/Cargo.toml)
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
10. [Appendices](#appendices)

## Introduction

This document explains the interactive hotkey recorder that lets a user type a keyboard shortcut and persist it into `config.json`. It is implemented in `crates/app/src/record.rs` and wired into the command-line entry point through `--set-hotkey` / `--set-double-hotkey`, which route into `record_and_save()` inside `crates/app/src/main.rs`.

The recorder is deliberately unusual compared with ordinary GUI input handling, because Windows low-level keyboard hooks impose three hard constraints:

1. **A message-loop thread is required.** A Windows low-level hook (`SetWindowsHookEx` with a hook installed from another process, or the equivalent `InputBackend::listen`) must run on a thread that pumps `GetMessageW`. That loop blocks until the next event, so recording cannot live on the main thread — it must be spawned as a separate thread whose decisions are delegated back to the recorder.
2. **The hook thread only wakes on events.** Because the blocking message loop has no native timer wake-up, the recording routine cannot rely on a background tick to discover "the user stopped pressing keys". The main thread therefore calls `stop()` explicitly once it knows the recording should end, which unblocks `Listen::run()` sitting on `GetMessageW`.
3. **Keystrokes arrive in batches.** A single human combination produces a stream of press and release events in a specific order — for example Ctrl down, Shift down, pause, Shift up, Ctrl up. A combination is considered complete exactly when the last key is released. The previous implementation held an open 600 ms post-release window hoping a late key would arrive; that window accidentally swallowed stray Backspace or number keystrokes pressed while the user was doing something else. The current design removes that window entirely: the only way to add a key while a combo is accumulating is to keep already-held modifiers held down. Backspace backs off the last key, Esc cancels before the first key.

All time-based logic uses milliseconds sourced from `KeyEvent::at_ms`, which means it can be unit-tested without a real OS and without actually sleeping.

## Project Structure

The recorder spans two crates: the application crate (`switch_app`) provides the interactive UI, option parsing, and persistence, while the core crate (`switch_core`) defines the types consumed by the recorder.

```mermaid
graph TB
    subgraph "Application Crate"
        Main["main.rs<br/>--set-hotkey, --set-double-hotkey<br/>record_and_save()"]
        Record["record.rs<br/>record(), Recorder, Recorded"]
    end

    subgraph "Core Crate"
        Hotkey["hotkey.rs<br/>Spec, Token, KeyId,<br/>PhysicalKey, MAX_TOKENS"]
        Input["input.rs<br/>KeyEvent, EventHandler,<br/>InputBackend, Control"]
        Config["config.rs<br/>set_hotkey(), LoadedConfig"]
    end

    subgraph "Windows Crate"
        Hook["hook.rs<br/>low-level hook + GetMessageW"]
        WinLib["lib.rs<br/>stop_listen(), WindowsBackend"]
        ConsoleWin["console_window.rs<br/>set_title(), describe(), own_token()"]
    end

    Main --> Record
    Main --> Config
    Main --> ConsoleWin
    Record --> Input
    Record --> Hotkey
    Record -.uses.-> Hook
    WinLib --> Hook
    Hook --> Input
```

**Diagram sources**
- [main.rs:954-1050](file://crates/app/src/main.rs#L954-L1050)
- [record.rs:1-60](file://crates/app/src/record.rs#L1-L60)
- [config.rs](file://crates/core/src/config.rs)
- [hotkey.rs](file://crates/core/src/hotkey.rs)
- [input.rs](file://crates/core/src/input.rs)
- [hook.rs](file://crates/win/src/hook.rs)
- [lib.rs (win)](file://crates/win/src/lib.rs)

**Section sources**
- [record.rs:1-60](file://crates/app/src/record.rs#L1-L60)
- [main.rs:954-1050](file://crates/app/src/main.rs#L954-L1050)

## Core Components

### `Recorded` enum

`Recorded` is the single typed result returned by every recording session. It carries the exact string that will fall into the selected `hotkey` configuration field, plus the four terminal states the interaction may reach.

| Variant | Meaning | When it occurs | What reaches `config.json` |
|---|---|---|---|
| `Done(String)` | Combination captured successfully | Last held key released, or overall timeout reached | The raw spec string, e.g. `LCtrl+Shift` |
| `Cancelled` | User cancelled before committing | Esc pressed while combo is empty, or Backspace backing off the final key | Nothing — the caller returns early without touching the file |
| `TimedOut` | No key ever arrived | `WAIT_TIMEOUT_MS` elapsed with an empty combo | Nothing — printed as "no presses, file unchanged" |
| `Failed(String)` | The listener backend failed | Hook install error, or the listener thread panicked | Error surfaced to `eprintln!` and returned as `Result::Err` |

The comment block in the source notes that the variant set is deliberately testable: `#[derive(Debug, PartialEq, Eq)]` lets tests assert equality against recorded results and distinguish "recording was cancelled" from other outcomes.

**Section sources**
- [record.rs:30-56](file://crates/app/src/record.rs#L30-L56)

### `WAIT_TIMEOUT_MS` constant

`pub const WAIT_TIMEOUT_MS: u64 = 120_000;` defines how long the recorder waits for the first press before declaring that nobody intends to record anything. One hundred and twenty seconds gives a human comfortably long to re-read prompts, find the right key, or press Ctrl+C to abort. It also bounds the idle period so a hung hook cannot pin a thread forever.

**Section sources**
- [record.rs:26-27](file://crates/app/src/record.rs#L26-L27)

### `Recorder` state machine

`Recorder` tracks everything needed to decide whether a combination is ready.

| Field | Type | Purpose |
|---|---|---|
| `combo` | `Vec<PhysicalKey>` | Ordered keys that belong to the combination, deduplicated |
| `held` | `Vec<PhysicalKey>` | Keys physically held right now; drives auto-repeat detection and completion detection |
| `started_at_ms` | `u64` | Wall-clock moment the recorder started, used to compute remaining time |
| `capped_hinted` | `bool` | One-shot flag that suppresses repeated "more than N keys ignored" messages |

`Default` seeds `combo` and `held` as empty vectors, sets `started_at_ms` to the current millisecond timestamp via `now_ms()`, and leaves `capped_hinted` false.

**Section sources**
- [record.rs:100-124](file://crates/app/src/record.rs#L100-L124)

### Event pipeline overview

The pipeline connects a platform-specific hook handler (producer) to the `run()` loop (consumer) through a bounded channel pair created with `mpsc::channel::<KeyEvent>()`.

```mermaid
sequenceDiagram
    participant Caller as "record_and_save()"
    participant App as "record()"
    participant Scope as "thread::scope"
    participant Listener as "backend.listen(handler)"
    participant Handler as "EventHandler closure"
    participant Loop as "Recorder::run(rx)"
    participant OS as "Windows hook + GetMessageW"

    Caller->>App: record(&mut backend, stop_listen)
    App->>App: tx, rx = mpsc::channel()
    App->>Scope: spawn listener thread
    Scope->>Listener: listen(handler)
    Listener->>OS: register low-level hook
    OS-->>Handler: KeyEvent (press / release)
    Handler->>Loop: tx.send(ev)
    Loop->>Loop: on_key(ev) updates combo / held
    Loop->>Loop: finished(now) checks completion
    alt All keys released
        Loop-->>Caller: Recorded::Done(spec)
    else Timed out
        Loop-->>Caller: Recorded::TimedOut
    else Channel closed
        Loop->>App: current() snapshot
        App->>Caller: Recorded::Failed(err) if listener errored
    end
    App->>Loop: stop() via stop_listen()
    App->>Listener: join() collect listen error
```

**Diagram sources**
- [record.rs:57-103](file://crates/app/src/record.rs#L57-L103)
- [record.rs:126-170](file://crates/app/src/record.rs#L126-L170)

**Section sources**
- [record.rs:57-170](file://crates/app/src/record.rs#L57-L170)

## Architecture Overview

The overall flow begins at `parse_args()`, where the flag `sethotkey` maps to `RuleKind::Hotkey` and `setdoublehotkey` maps to `RuleKind::DoubleHotkey`. These flags co-exist with `--send`, `--selftest`, and `--init`, but each pairing is rejected unless it makes sense: `--set-hotkey` / `--set-double-hotkey` cannot be combined with `--send`, `--selftest`, or `--init`.

Once parsed, `run()` inspects `opts.record`. If present, it short-circuits straight to `record_and_save()`, bypassing normal rule loading — this is intentional, because during recording the rules may be empty or malformed and the program still needs to work. After `record_and_save()` returns, normal execution proceeds with signal forwarding and tray integration.

```mermaid
flowchart TD
    Start([Program start]) --> Parse["parse_args()"]
    Parse --> Help{"--help?"}
    Help -->|Yes| PrintHelp["Print usage and exit"]
    Help -->|No| Load["Load config + Journal"]
    Load --> RecordCheck{"opts.record present?"}
    RecordCheck -->|Yes| RecSave["record_and_save(kind)"]
    RecordCheck -->|No| SpyCheck{"--spy-keys?"}
    SpyCheck -->|Yes| SpyMode["spy_keys()"]
    SpyCheck -->|No| SendCheck{"--send ?"}
    SendCheck -->|Yes| SendMode["send mode"]
    SendCheck -->|No| Normal["Normal hotkey engine"]
    RecSave --> SaveCheck{"Recorded result?"}
    SaveCheck -->|Done| Confirm["ask_save()"]
    SaveCheck -->|Cancelled| ExitClean["Exit unchanged"]
    SaveCheck -->|TimedOut| ExitClean
    SaveCheck -->|Failed| Fail["Return error"]
    Confirm --> Write["config::set_hotkey()"]
    Write --> Notify["notify_reload()"]
    Notify --> Reload["Reload config and show warnings"]
```

**Diagram sources**
- [main.rs:340-350](file://crates/app/src/main.rs#L340-L350)
- [main.rs:954-1050](file://crates/app/src/main.rs#L954-L1050)

**Section sources**
- [main.rs:1260-1288](file://crates/app/src/main.rs#L1260-L1288)
- [main.rs:340-350](file://crates/app/src/main.rs#L340-L350)

## Detailed Component Analysis

### `record()` — lifecycle of one recording session

`record()` takes a mutable reference to any `InputBackend` (usually a boxed `switch_win::WindowsBackend`) and a function pointer `stop: fn()` used to unblock the listening thread. It does the following in order:

1. Creates a one-directional `mpsc` channel of `KeyEvent`.
2. Wraps the sink in `Arc<Mutex<move |ev: KeyEvent| { let _ = tx.send(ev); Control::Pass }>>`. The closure is `move`-captured so the channel survives in the hook thread; `Control::Pass` deliberately does not hide keystrokes and does not unsubscribe — the thread stays alive until `stop()` runs.
3. Spawns the listener via `thread::scope`, borrowing data from the parent scope and guaranteeing `join()` before the scope exits.
4. Invokes `Recorder::default().run(&rx)` to drive the interaction loop.
5. Calls `stop()` unconditionally so the blocked `GetMessageW` call wakes and the join completes instead of hanging the process.
6. Collects the listener's outcome: `Ok(Ok(()))` means normal exit, `Ok(Err(e))` captures the backend's `BackendError` as a string, and a `join()` panic produces the "listener thread finished with a panic" message.
7. If the recorded outcome was `Cancelled` or `TimedOut` but the listener reported an error, `Failed(err)` wins — a timeout that stems from a broken hook is more informative than "you timed out".

Note that the `stop()` call happens *after* the loop returns, which is precisely what constraint #2 requires: the hook thread cannot self-terminate on a timer, so the owner must push it awake.

**Section sources**
- [record.rs:57-103](file://crates/app/src/record.rs#L57-L103)

### `Recorder::run()` — iteration-driven timing

`run()` owns the event loop and performs the timing work on every iteration rather than on a dedicated timer:

- It computes `finished(now_ms())` first, printing the captured spec exactly once (only when it resolves to `Done`), then returns immediately. This avoids printing "received …" on every subsequent release event.
- It computes `left = left_ms(now_ms())` and calls `rx.recv_timeout(Duration::from_millis(left))`.
- `Ok(ev)` feeds the event into `on_key()`; if it returns `Step::Cancel`, the loop returns `Recorded::Cancelled`.
- `RecvTimeoutError::Timeout` is silently ignored — the next iteration will re-evaluate `finished()` and eventually time out.
- `RecvTimeoutError::Disconnected` means the producer thread vanished (hook uninstalled externally, or subscription could not be established), so it returns `current()` and lets `record()` translate potential backend errors into `Failed`.

Because both the idle check and the dead-listener check are evaluated every loop iteration, there is no possibility of a busy-wait loop spinning when autorepeat events arrive: `recv_timeout` releases the CPU between iterations.

**Section sources**
- [record.rs:126-170](file://crates/app/src/record.rs#L126-L170)

### `on_key()` — semantics per event direction

`on_key()` is the heart of the state machine. Its behaviour differs depending on whether the event is a press (`down == true`) or a release.

#### Press branch (`down == true`)

1. **Duplicate held keys are ignored.** If `held.contains(&ev.key)`, the event is an autorepeat produced by the operating system while a key is held down; returning `Step::Keep` discards it without mutating state.
2. **Esc before the first key cancels.** If `combo.is_empty()` and the key is `NamedKey::Escape`, it prints "отмена" and returns `Step::Cancel`. This is the intended cancellation path.
3. **Backspace backs off the last key.** It pops from `combo`, printing "убрали: <key>". If the combo was empty, printing "отмена" and returning `Step::Cancel`. After popping, if `combo` is again empty, it cancels rather than ending with a zero-length combination. Backspace itself never becomes a combo key — capturing `Ctrl+Backspace` would conflict with rolling back.
4. **Already-recorded keys are ignored.** If the key is already present in `combo`, return `Step::Keep` without duplication.
5. **MAX_TOKENS cap.** If `combo.len() >= MAX_TOKENS`, print a one-shot hint "более N клавиш конфиг не принимает — лишние игнорируем" and ignore the rest. The hint uses `capped_hinted` so it is printed once regardless of how many excess keys follow.
6. **Append and report.** Otherwise push into `combo`, print "клавиша: <display>", and return `Step::Keep`.

Note the ordering of steps 4 and 5 relative to the append step is what ensures duplicate keys within a combination are discarded while new keys are accepted — this supports multi-modifier combinations such as holding Ctrl, then adding Shift.

#### Release branch

Release events do not mutate `combo`. They remove the key from `held` using `retain(|k| *k != ev.key)` and return `Step::Keep`. Completion is determined purely by `finished()` observing an empty `held` set combined with a non-empty `combo`. This separation is deliberate: "released the last key" means "finished", and deciding that belongs to the loop that knows the clock, not to the per-event handler.

```mermaid
flowchart TD
    Enter(["on_key(event)"]) --> Down{"event.down?"}
    Down -->|No| Release["Remove from held via retain()"] --> Keep1(["Return Step::Keep"])
    Down -->|Yes| InHeld{"key already in held?"}
    InHeld -->|Yes| AutoRepeat["Ignore — autorepeat"] --> Keep2(["Return Step::Keep"])
    InHeld -->|No| FirstKey{"combo empty AND key == Esc?"}
    FirstKey -->|Yes| Cancel(["Return Step::Cancel"])
    FirstKey -->|No| IsBackspace{"key == Backspace?"}
    IsBackspace -->|Yes| Pop{"combo.pop()"}
    Pop -->|Some(k)| PrintRemoved["Print 'убрали: k'"] --> Empty{"combo now empty?"}
    Empty -->|Yes| Cancel
    Empty -->|No| Keep3(["Return Step::Keep"])
    Pop -->|None| Cancel
    IsBackspace -->|No| AlreadyInCombo{"key in combo?"}
    AlreadyInCombo -->|Yes| Keep4(["Return Step::Keep"])
    AlreadyInCombo -->|No| OverCap{"combo.len() >= MAX_TOKENS?"}
    OverCap -->|Yes| Hint["One-shot capped hint"] --> Keep5(["Return Step::Keep"])
    OverCap -->|No| Push["Push to combo, print"] --> Keep6(["Return Step::Keep"])
```

**Diagram sources**
- [record.rs:171-200](file://crates/app/src/record.rs#L171-L200)
- [record.rs:201-230](file://crates/app/src/record.rs#L201-L230)

**Section sources**
- [record.rs:171-230](file://crates/app/src/record.rs#L171-L230)

### Time helpers — `left_ms()` and `finished()`

`left_ms()` returns `(started_at_ms + WAIT_TIMEOUT_MS).saturating_sub(now)`. Using `saturating_sub` prevents panics when the deadline has already passed, always clamping to zero.

`finished()` implements the completion policy:

- If `combo` is non-empty and `held` is empty, return `Some(self.current())` — the combination is done the instant the last key lifts. There is no post-release delay window, removing the source of stray-key corruption.
- Else if `now >= started_at_ms + WAIT_TIMEOUT_MS`, return `Some(self.current())` — the user held keys too long, so capture whatever has been recorded so far (or `TimedOut` if nothing was recorded).
- Else return `None` so the loop keeps waiting.

`current()` translates state into a `Recorded`: an empty combo yields `TimedOut`; otherwise it builds the display string via `display(&combo)`.

**Section sources**
- [record.rs:232-270](file://crates/app/src/record.rs#L232-L270)

### `display()` — forming the spec string

`display()` converts the captured `PhysicalKey` sequence into the exact same text shown to the user and written into `config.json`:

- Each `PhysicalKey` maps to a `Token { id, side }`, preserving the physical side (Left Ctrl stays Left Ctrl, not "any Ctrl").
- Tokens are displayed individually and joined with `"+"`.
- The comment in the source warns that guessing intent ("ctrl+shift") is worse than reporting facts: who pressed the right Ctrl will press it again later, so writing the actual observed combination keeps matching predictable and avoids accidental cross-triggering.

A future TODO notes that the tool could ask whether side matters and collapse `LCtrl+LShift` into `ctrl+shift` for users who alternate between left and right modifiers.

**Section sources**
- [record.rs:272-305](file://crates/app/src/record.rs#L272-L305)

### `hint()` — modifier-only warning

`hint(spec)` parses the resulting spec and, if *every* token is a modifier, returns a message telling the user that a single `hotkey` consisting only of modifiers will fire on every keystroke — acceptable for `double_hotkey` but dangerous for `hotkey`. Non-modifier combos get `None`, so no warning is shown. This is invoked in `record_and_save()` only when `kind == RuleKind::Hotkey`.

**Section sources**
- [record.rs:307-325](file://crates/app/src/record.rs#L307-L325)

### `record_and_save()` — persistence flow

`record_and_save(loaded, journal, kind)` is the bridge between the recorder and the filesystem.

1. Resolve the target field name and its current value based on `RuleKind`.
2. Print the prompt describing which field is being recorded and the current value (parsed through `Spec::parse` so typos such as "ctrl+shit" are shown literally alongside the parse failure).
3. **Windows only**: before subscribing to the keyboard, the process stamps its console window with the recorder marker. `record_token()` resolves the token, `switch_win::console_window::set_title(&token)` writes the title `QEX Switch · запись хоткея · #QEXSW<token>#`, and the journal line `record: токен окна <token> заголовок=<true|false>, окно: <describe>` records both the result and the window snapshot. The marker is written *before* the listener starts, so that a second tray click arriving while the human still reads the prompt finds this exact window rather than "some terminal tab".
4. Create the backend via `make_backend()` — on Windows this constructs a `WindowsBackend`, elsewhere it returns `BackendError::Unsupported`.
5. Call `record::record(backend.as_mut(), stop_listen)` and match on `Recorded`:
   - `Done(spec)` continues to validation.
   - `Cancelled` prints "отменено, файл не изменён" and returns `Ok(())`.
   - `TimedOut` prints "нажатий не было, файл не изменён" and returns `Ok(())`.
   - `Failed(err)` returns the error up the chain.
6. Round-trip-parse the spec through `Spec::parse`; if it fails, wrap it in an internal error explaining the captured spec could not be read back.
7. Warn on modifier-only `hotkey` values via `record::hint`.
8. Warn on multi-key `double_hotkey` values because they require two synchronous hold-and-release cycles.
9. Ask for confirmation through `ask_save(field, &spec)`; declining exits unchanged.
10. Persist through `config::set_hotkey(&loaded.path, kind, &spec)`.
11. Append a journal line naming the field and the saved path.
12. Notify the running listener via `notify_reload()` — on Windows this posts a `Reload` IPC signal; on non-Windows platforms it reports that on-the-fly reload is unsupported.
13. Reload the file and re-print any warnings (for example overlap between `hotkey` and `double_hotkey`) so the user sees exactly what the listener will observe at next startup.

**Section sources**
- [main.rs:950-1050](file://crates/app/src/main.rs#L950-L1050)
- [main.rs:927-948](file://crates/app/src/main.rs#L927-L948)
- [console_window.rs:106-137](file://crates/win/src/console_window.rs#L106-L137)

### The window marker — `record_token()` and `--record-token`

The recorder cannot point at "its own window", because it does not own one: `cmd.exe` is started with `CREATE_NEW_CONSOLE`, and the top-level window on screen belongs to the terminal host (`windowsterminal.exe`, class `CASCADIA_HOSTING_WINDOW_CLASS`, or legacy `conhost.exe`). Under ConPTY, `GetConsoleWindow()` returns the invisible `PseudoConsoleWindow` service window of `cmd.exe`, which neither can be raised nor identifies what the user sees. The marker in the window title is therefore the only handle that survives the process boundary.

`record_token()` reads `--record-token` straight out of `std::env::args()` — it is deliberately not a field of `Options`, because the flag exists only to carry a value from the tray to the child. Without the flag (the human ran `switch --set-hotkey` in their own terminal) it falls back to `switch_win::console_window::own_token()`, which is the process id: nobody will raise that window, but the journal line stops being anonymous.

Two facts about the marker deserve to be remembered when extending this code:

- `title_for(token)` closes the marker with a second `#`, so a search for token `1` cannot match the window of token `12`. The unit tests in `console_window.rs` pin exactly that (`markers_of_different_runs_do_not_collide`, `plain_titles_do_not_match_a_marker`).
- The search matches by *contains*, not by equality: Windows Terminal appends the profile name to the title it displays. The host also applies a new title asynchronously, which is why `describe()` and the tray's raise retry instead of reading once.

One asymmetry in the current code is worth flagging for maintainers: `parse_args()` has no arm for `--record-token` and rejects unknown keys with `неизвестный аргумент`, while `record_token()` is reached only after parsing succeeds. The marker path described above therefore works for a recorder started without the flag (pid token), and the tray-supplied token makes the whole flow functional only once the parser accepts the key.

**Section sources**
- [main.rs:927-948](file://crates/app/src/main.rs#L927-L948)
- [console_window.rs:96-137](file://crates/win/src/console_window.rs#L96-L137)
- [console_window.rs:424-469](file://crates/win/src/console_window.rs#L424-L469)

### Unit tests — verifying the state machine

The `mod tests` block validates every invariant of `on_key()`, `finished()`, and `left_ms()` without involving the real OS. Notable assertions include:

- `combo_completes_the_moment_everything_is_released` — verifies the 0 ms gap after the last release with no post-release window.
- `key_after_release_is_not_part_of_combo` — confirms a fifth key pressed after the combo ended is not seen by the recorder.
- `auto_repeat_counts_once` — repeated press events for the same key count as one entry.
- `repress_of_a_recorded_key_does_not_extend_the_combo` — releasing and repressing a key completes the combo on the first pause.
- `esc_before_any_key_cancels_but_esc_in_combo_is_a_key` — Esc as first key cancels; Esc after Ctrl is a legitimate component.
- `backspace_rolls_back_the_last_key`, `backspace_without_a_combo_cancels`, `backspace_never_becomes_a_combo_key`.
- `nothing_pressed_times_out` — `left_ms(0) == WAIT_TIMEOUT_MS` and overflow-safe saturation.
- `held_keys_are_capped_at_max_tokens` — asserts `MAX_TOKENS == 4` and that the fifth key is dropped.
- `waiting_is_bounded_by_the_overall_timeout` — remaining time counts from `started_at_ms`, not from the last event.
- `keys_left_held_at_timeout_are_recorded_as_is` — partially held keys are still captured at timeout.
- `hint_only_for_modifier_only_combos`.

Helper functions `recorder()` (zero-start timestamp), `replay()` (direct `on_key` + `finished`), and `replay_run()` (loop-mimicking replay counting consumed events) support these checks.

**Section sources**
- [record.rs:327-570](file://crates/app/src/record.rs#L327-L570)

## Dependency Analysis

The recorder depends on a small but critical set of external contracts.

```mermaid
graph LR
    RecordModule["record.rs"] --> Spec["hotkey::Spec"]
    RecordModule --> Token["hotkey::Token"]
    RecordModule --> KeyId["hotkey::KeyId"]
    RecordModule --> PhysicalKey["hotkey::PhysicalKey"]
    RecordModule --> NamedKey["hotkey::NamedKey"]
    RecordModule --> MAX["hotkey::MAX_TOKENS"]
    RecordModule --> KeyEvent["input::KeyEvent"]
    RecordModule --> Control["input::Control"]
    RecordModule --> Handler["input::EventHandler"]
    RecordModule --> Backend["input::InputBackend"]
    RecordModule --> NowMs["input::now_ms"]
    RecordModule --> Mpsc["std::sync::mpsc"]
    MainModule["main.rs"] --> RecordModule
    MainModule --> ConfigMod["config::set_hotkey"]
    MainModule --> WinStop["switch_win::stop_listen"]
    MainModule --> WinConsole["switch_win::console_window<br/>set_title(), describe()"]
    TrayModule["tray.rs"] --> WinConsole
```

**Diagram sources**
- [record.rs:22-28](file://crates/app/src/record.rs#L22-L28)
- [main.rs:954-1050](file://crates/app/src/main.rs#L954-L1050)

**Section sources**
- [record.rs:22-28](file://crates/app/src/record.rs#L22-L28)
- [main.rs:1120-1150](file://crates/app/src/main.rs#L1120-L1150)

## Performance Considerations

The recorder is designed around the fact that it may be polled very frequently when autorepeat fires — potentially dozens of times per second for a held key. Several choices keep overhead negligible:

- **Timing is computed on iteration, not on a timer.** `left_ms()` and `finished()` are called on every loop pass. This means a burst of autorepeat events does not leave the loop stuck past the deadline, and the timeout remains accurate to wall clock rather than event count.
- **`recv_timeout` sleeps.** The receiver blocks for the computed `left` duration, releasing the CPU while idle. There is no busy spin under load.
- **State mutations are cheap.** `held` and `combo` are small vectors of `PhysicalKey`; `contains` and `retain` run over at most a handful of entries.
- **Hint deduplication.** `capped_hinted` guarantees the "too many keys" message is emitted once per recording session even when the user types repeatedly beyond the cap.
- **One-shot print on finish.** The spec is printed only when `finished()` returns `Some(Done(...))`, not on every release event, avoiding redundant I/O bursts.
- **No heap allocations beyond the channel payload.** Events and the channel use Rust's standard types; no dynamic sizing grows arbitrarily because `MAX_TOKENS` bounds `combo`.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

### "No keys received" / the window looks frozen

Three distinct causes produce this symptom. Diagnose them in order:

1. **Hook installation failed.** `record()` calls `backend.listen(handler)`, and any `BackendError` raised inside the listener thread propagates through `join()`. `record()` converts it to a `Failed(String)` message. If `make_backend()` itself fails, `record_and_save()` surfaces the error before the recording loop even starts. On non-Windows targets `make_backend()` returns `BackendError::Unsupported`, so recording will refuse to begin.
2. **Orphaned or already-running listener.** A previous invocation of `switch` may still own the hook. Because the hook's `GetMessageW` loop blocks a thread, the new instance can appear to hang waiting for the old one. The recommended remedy is to terminate all prior instances of the application so the hook handle is released, then rerun recording.
3. **`listen()` not started.** `record()` spawns the listener via `thread::scope`. If `scope.spawn` cannot create the OS thread, or if `listen()` exits without ever entering `GetMessageW`, the channel sends will fail and `rx.recv_timeout` will return `RecvTimeoutError::Disconnected`. The loop then returns `current()`, which is `TimedOut` when no keys were recorded.

Practical check: confirm the process holds the expected hook handle and that `--set-hotkey` is run as a fresh process. The module header's constraint #1 exists precisely to prevent these classes of deadlock.

4. **The window exists but is not in front.** None of the above is wrong — the console was simply left under other windows. The recorder's own journal line (`record: токен окна …, окно: …`) shows what the process can see; a second click on the tray menu item runs `console_window::raise()`, which looks for the title marker, walks the escalation chain and, if foreground rights stay refused, blinks the window instead.

**Section sources**
- [record.rs:57-103](file://crates/app/src/record.rs#L57-L103)
- [record.rs:126-170](file://crates/app/src/record.rs#L126-L170)
- [main.rs:1141-1150](file://crates/app/src/main.rs#L1141-L1150)

### "Combination contains random keys"

This used to be the default behavior caused by a 600 ms post-release window. Keys pressed in that window were appended to the combination even though the user had finished typing their shortcut. Current code removes the window entirely:

- A combination finishes the moment `combo` is non-empty and `held` is empty — zero milliseconds of grace.
- Once completed, the loop returns immediately; any subsequent key is a new, unrelated press.
- Verify this with the `key_after_release_is_not_part_of_combo` test, which asserts that a fifth key arrives *after* the recorder has finished and is counted as unconsumed by the recorder.

If random keys still appear in practice, the likely causes are:

- The recording window is still open — the user pressed additional keys expecting them to be part of the combo, but the combo already completed.
- The `--set-hotkey` invocation was paired with another mode (the parser rejects combining `--set-hotkey` with `--send` or `--selftest`), causing unexpected control flow.
- The listener thread was terminated mid-session by `stop_listen()`, producing `Disconnected` and a silent `current()` snapshot.

To recover, cancel with Esc (if before the first key) or Backspace (to roll back the last key, which also cancels once the combo is empty).

**Section sources**
- [record.rs:232-270](file://crates/app/src/record.rs#L232-L270)
- [main.rs:1277-1288](file://crates/app/src/main.rs#L1277-L1288)

## Conclusion

The interactive hotkey recorder in `record.rs` is a compact but carefully constrained finite-state machine built around three platform realities: Windows hooks need a message-loop thread, that thread wakes only on events, and keystrokes arrive as interleaved press/release batches. `record()` solves the first by spawning a scoped thread and calling `stop()` afterwards; `Recorder::run()` solves the second by evaluating deadlines on every `recv_timeout` iteration; and `on_key()` plus `finished()` solve the third by completing the combination exactly when the last held key releases, with no post-release grace window.

The `Recorded` enum cleanly separates success, user cancellation, idle timeout, and backend failure — each handled distinctly in `record_and_save()`. Persistence goes through `config::set_hotkey()` followed by `notify_reload()`, ensuring the edited `config.json` applies without requiring a manual tray interaction. Finally, the extensive test suite pins the semantics of autorepeat handling, Backspace rollback, Esc cancellation, the `MAX_TOKENS` cap, and the absence of a post-release window — giving confidence that the behavior described here matches the implementation exactly.

[No sources needed since this section summarizes without analyzing specific files]

## Appendices

### Usage walkthrough

1. Run `switch --set-hotkey` to record a single-press shortcut, or `switch --set-double-hotkey` for a double-press shortcut. Both are recognised with flexible casing (`--set-hotkey`, `--SetHotKey`, `--set_hotkey`). When the tray starts the child it also passes `--record-token <token>`; typing that flag by hand is not part of the documented CLI.
2. The program prints the path to the active configuration file, the currently stored value (or an unparsable literal with the associated parse error), and the instruction prompt. The console window title changes to `QEX Switch · запись хоткея · #QEXSW<token>#` — the readable half tells a human which window to click, the marker half lets the tray raise exactly that window later.
3. Press your desired key combination. Each key prints a line so you can confirm what was captured. Modifiers must be held together when adding further keys; release them in any order to finalize.
4. Confirm the prompt. On `hotkey` only, a modifier-only warning is offered. On `double_hotkey` with more than one key, a synchrony warning is offered.
5. The spec is round-trip-parsed, persisted, journaled, and the running listener is notified for immediate reload. A final config reload reprints any warnings about overlapping fields.

**Section sources**
- [main.rs:954-1050](file://crates/app/src/main.rs#L954-L1050)
- [main.rs:1317-1348](file://crates/app/src/main.rs#L1317-L1348)

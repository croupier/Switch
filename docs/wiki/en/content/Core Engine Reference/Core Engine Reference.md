# Core Engine Reference

<cite>
**Referenced Files in This Document**
- [lib.rs](file://crates/core/src/lib.rs)
- [Cargo.toml](file://crates/core/Cargo.toml)
- [engine.rs](file://crates/core/src/engine.rs)
- [hotkey.rs](file://crates/core/src/hotkey.rs)
- [config.rs](file://crates/core/src/config.rs)
- [action.rs](file://crates/core/src/action.rs)
- [journal.rs](file://crates/core/src/journal.rs)
- [input.rs](file://crates/core/src/input.rs)
- [recode.rs](file://crates/core/src/recode.rs)
- [clipboard.rs](file://crates/core/src/clipboard.rs)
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
10. [Appendices](#appendices)

## Introduction

`switch-core` is the platform-independent heart of QEX Switch. It is a pure-Rust library (`switch-core`) that owns all keyboard-hotkey, layout-recode, config-loading, rule-matching, and action-spawn logic — and deliberately keeps Windows APIs behind a thin `InputBackend` trait so the same kernel can run on other targets later. The crate's top-level doc comment states this contract plainly: *the platform does not leak into the core* ([lib.rs](file://crates/core/src/lib.rs)).

The public surface exported from `lib.rs` consists of:

| Exported Item | Module | Purpose |
| --- | --- | --- |
| `Config` | `config` | Human-readable JSON settings with defaults and validation warnings |
| `Engine`, `Fire`, `Outcome`, `Rule`, `RuleKind` | `engine` | Rule-matching state machine driven by key events |
| `KeyId`, `PhysicalKey`, `Side`, `Spec`, `SpecError` | `hotkey` | Key identification and combo-spec parsing |
| `InputBackend`, `EventHandler`, `KeyEvent`, `Control`, `BackendError` | `input` | Platform input abstraction contract |
| `Action` (via re-exported `config::Action`) | `action` / `config` | Executable target and environment metadata for rule fires |
| `Journal` | `journal` | Append-only timestamped log mirror |
| `Recode` tables and functions (`rows`, `recode`, `recode_smart`, `skipped`) | `recode` | Physical-key → character swap table |
| `Clipboard`, `Hotkeys`, `BufferKind`, `Peek`, `Backup`, `recode_selection` | `clipboard` | Selection-recode pipeline over the OS clipboard contract |
| `Capture`, `Recorded`, `Note`, `record()`, `hint` | `record` | Console capture of a pressed combo for hotkey editing |

The engine is tested end-to-end against synthetic `KeyEvent` streams — no hardware, no OS calls. This makes it directly testable and portable.

**Section sources**
- [lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)

## Project Structure

The crate is flat at the source level — one module per responsibility, and every one of the nine modules declared in `lib.rs` is public; `clipboard` and `record` are simply not re-exported at the crate root.

```mermaid
graph TB
    subgraph "switch-core"
        lib["lib.rs<br/>re-exports"]
        hotkey["hotkey.rs<br/>KeyId, Spec, PhysicalKey"]
        engine["engine.rs<br/>Engine, Rule, Fire, Outcome"]
        config["config.rs<br/>Config, Action, LoadedConfig"]
        recode["recode.rs<br/>ROW tables, rows(), recode()"]
        action["action.rs<br/>resolve(), describe(), run()"]
        journal["journal.rs<br/>Journal, stamp()"]
        input["input.rs<br/>InputBackend, KeyEvent, Control"]
        clipboard["clipboard.rs<br/>selection recode pipeline"]
        record["record.rs<br/>hotkey capture"]
    end

    lib --> hotkey
    lib --> engine
    lib --> config
    lib --> recode
    lib --> journal
    lib --> input
    lib --> clipboard
    lib --> record
    engine --> hotkey
    engine --> input
    config --> hotkey
    config --> engine
    action --> config
    action --> engine
```

**Diagram sources**
- [lib.rs:10-23](file://crates/core/src/lib.rs#L10-L23)
- [engine.rs:1-5](file://crates/core/src/engine.rs#L1-L5)
- [config.rs:1-10](file://crates/core/src/config.rs#L1-L10)
- [action.rs:1-8](file://crates/core/src/action.rs#L1-L8)

Configuration resolution flows through `locate` / `load`, which feed `Config::rules()` and produce the `Vec<Rule>` given to `Engine::new`. The host layer supplies `KeyEvent`s via an `EventHandler` closure installed on an `InputBackend`; each event returns an `Outcome` that decides whether to consume the keys.

**Section sources**
- [lib.rs:10-23](file://crates/core/src/lib.rs#L10-L23)
- [config.rs:155-296](file://crates/core/src/config.rs#L155-L296)

## Core Components

### `Config`, `Action`, `LoadedConfig`

`Config` models the entire user-facing configuration object. Every field has a documented default applied by `Config::default`:

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `hotkey` | `String` | `"ctrl+shift"` | Primary combo; single-press rule |
| `double_hotkey` | `String` | `"shift"` | Double-press rule; empty string disables it |
| `double_press_window_ms` | `u64` | `350` | Window between two presses for double rules |
| `consume_hotkey` | `bool` | `true` | Hide matching press + release from applications. Applies to the double rule only: a single rule decides on release, and the keys cannot be retroactively hidden |
| `ignore_injected` | `bool` | `true` | Ignore synthetic input so our own `SendInput` does not re-trigger rules |
| `log_file` | `String` | `"switch.log"` | Journal filename |
| `action` | `Action` | `stub.exe --log stub.log` | Target program for primary rules |
| `double_action` | `Option<Action>` | `Some(stub.exe --log stub.log)` | Target for double rules; `None` falls back to `action` |

`LoadedConfig` carries not just the parsed value but also `path`, `dir` (for resolving relative paths), a `created` flag, and `warnings` produced by `Config::validate`. Search order for locating the file is **explicit path → exe-relative `config.json` → CWD `config.json`**; if nothing exists, a default file is created and `created = true` is reported.

`validate()` produces human-readable warnings when both rules are empty, when `double_press_window_ms == 0` with a non-empty double spec, or — most importantly — when `double_hotkey` shares any token with `hotkey`, because such a shared key would fire twice.

`rules()` converts the spec strings into `Vec<Rule>`. Choosing between `action` and `double_action` belongs to the application layer: `prepare_actions` builds both at startup ([main.rs:1963-1977](file://crates/app/src/main.rs#L1963-L1977)) and `Actions::for_kind` selects by rule kind ([main.rs:1358-1370](file://crates/app/src/main.rs#L1358-L1370)).

**Section sources**
- [config.rs:41-124](file://crates/core/src/config.rs#L41-L124)
- [config.rs:155-296](file://crates/core/src/config.rs#L155-L296)
- [config.rs:356-509](file://crates/core/src/config.rs#L356-L509)

### `Rule`, `RuleKind`, `Fire`, `Outcome`

`RuleKind` distinguishes a plain hotkey from a double hotkey and from the synthetic `CapsLayout` rule `Config::rules()` appends when the Caps checkbox is on, with `as_str()` returning the JSON-style tag used for config mutation. `Rule` bundles its kind, a compiled `Spec`, a `press_count` (1 or 2), the double-window, and whether to consume. `Fire` is the immutable record handed to the caller and serialized into environment variables: `kind`, `spec`, `keys` (the physical keys that closed the combination — for a single rule all of them are already released when it fires), and `at_ms`. `Outcome` is the per-event result: a list of `Fire` objects, a `consume` flag, and the `caps` verdict of a Caps Lock release.

**Section sources**
- [engine.rs:8-106](file://crates/core/src/engine.rs#L8-L106)

### `KeyEvent`, `Control`, `EventHandler`, `BackendError`, `InputBackend`

`input.rs` declares the platform contract. `KeyEvent` describes raw key state with `key`, `down`, `injected`, and a monotonic `at_ms`. `Control` is a three-valued response: `Pass` (let it through), `Consume` (swallow it), `Stop` (tear down the listener thread). `EventHandler` is an `Arc<Mutex<dyn FnMut(KeyEvent) -> Control + Send>>` callback, giving the platform layer ownership of the call stack while allowing multiple subscribers. `BackendError` enumerates listen / unknown-key / inject / clipboard / unsupported failures. A process-wide `now_ms()` helper reads a `OnceLock`'d base `Instant` so timestamps are relative to process start.

**Section sources**
- [input.rs:10-59](file://crates/core/src/input.rs#L10-L59)

## Architecture Overview

The runtime connects four layers: a host entry point, an `InputBackend` implementation, the `Engine` state machine, and the `action` executor. Configuration drives rule construction outside the loop so that hot paths only iterate a `Vec<Rule>`.

```mermaid
sequenceDiagram
    participant Host as "Host Layer (win app)"
    participant Backend as "InputBackend"
    participant Engine as "Engine"
    participant Action as "action"
    participant Stub as "Stub / QEX_* consumer"

    Host->>Backend: subscribe EventHandler
    Backend->>Engine: on_key(KeyEvent)
    Engine->>Engine: stale-gap reset / enabled check
    Engine->>Engine: held tracking & armed slots
    Engine->>Engine: spec.completes(...) for double rules
    Engine->>Engine: single rules fire once nothing is held
    Engine-->>Backend: Outcome { fires, consume, caps }
    alt outcome.consume
        Backend->>Backend: swallow key event
    else fires present
        Backend->>Action: resolve(Action) then run()
        Action->>Action: describe(Fire) builds QEX_* vars
        Action->>Stub: spawn process with env
        Stub-->>Host: pid written to stdout
    end
```

**Diagram sources**
- [engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)
- [action.rs:28-104](file://crates/core/src/action.rs#L28-L104)
- [input.rs:21-52](file://crates/core/src/input.rs#L21-L52)

## Detailed Component Analysis

### `hotkey` — Keys, Specs, and Parsing

`hotkey.rs` defines the platform-independent key vocabulary. `KeyId` covers six families: `Ctrl`, `Shift`, `Alt`, `Win` modifiers; `Char(char)` for single alphabetic/digit keys; `Digit(u8)` for the number row; `Function(u8)` for F1–F24; `Numpad(u8)` for Num0–Num9; and `Named(NamedKey)` for special keys like `Space`, `Enter`, `Tab`, `Escape`, `Backspace`, `Delete`, `Insert`, `Home`, `End`, `PageUp`, `PageDown`, arrow keys, minus/equals, brackets, backslash, semicolon, quote, comma, period, slash, grave, `CapsLock`, `PrintScreen`, `Menu`, and `NumpadEnter`.

`Side` disambiguates left vs right modifier variants with `Left`, `Right`, and `Any`. `PhysicalKey` pairs a `KeyId` with a `Side` and exposes `display()` producing canonical forms such as `LCtrl` and `RShift`. `Token` is the parsed half of a spec token; `matches(key)` applies the side filter.

`SpecError` reports `Empty`, `TooLong(usize)` (max `MAX_TOKENS = 4`), `Unknown { name }`, `SideOnNonModifier(String)`, and `Duplicate(String)`. `Spec::parse` splits on `+`, trims each part, enforces the token limit, parses with `parse_token` (which accepts `l`/`r` prefixes only for modifiers and forbids repeats), and stores both the tokens and the original `raw` string so round-tripping preserves case. `completes(held, completing)` checks that one token matches the closing key, that no extra modifier besides those in the spec is pressed, and that every remaining token still appears among the held keys — i.e., order is irrelevant. `accepts(key)` is the subset test used to invalidate armed double rules when any unrelated key breaks the sequence. `same_keys(a, b)` compares two held sets by membership. `KeyId::parse` and `parse_named` accept the names, `KeyId::name` and `NamedKey::name` render them, and the test `every_displayed_name_parses_back` keeps every displayed name re-parsable.

```mermaid
flowchart TD
    Start(["Spec::parse(raw)"]) --> Split["Split on '+', trim, skip empty"]
    Split --> Limit{"tokens.len >= MAX_TOKENS?"}
    Limit -->|Yes| ErrTooLong["Err SpecError::TooLong"]
    Limit -->|No| ParseTok["parse_token(part)"]
    ParseTok --> TokOK{"valid token?"}
    TokOK -->|No| ErrUnknown["Err SpecError::Unknown / SideOnNonModifier"]
    TokOK -->|Yes| Duplicate{"duplicate of earlier token?"}
    Duplicate -->|Yes| ErrDup["Err SpecError::Duplicate"]
    Duplicate -->|No| More{"more parts?"}
    More -->|Yes| ParseTok
    More -->|No| Empty{"any tokens?"}
    Empty -->|No| ErrEmpty["Err SpecError::Empty"]
    Empty -->|Yes| Ok(["Return Spec { tokens, raw }"])
```

**Diagram sources**
- [hotkey.rs:249-333](file://crates/core/src/hotkey.rs#L249-L333)
- [hotkey.rs:505-531](file://crates/core/src/hotkey.rs#L505-L531)

**Section sources**
- [hotkey.rs:6-113](file://crates/core/src/hotkey.rs#L6-L113)
- [hotkey.rs:152-248](file://crates/core/src/hotkey.rs#L152-L248)
- [hotkey.rs:295-402](file://crates/core/src/hotkey.rs#L295-L402)

### `engine` — The Rule-Matching State Machine

`engine.rs` implements the core matching loop. Its central constant is `STALE_GAP_MS = 3_000`: if two consecutive events are farther apart than this, the engine resets all held, armed and episode state, modeling situations like a stuck modifier after a UAC prompt that the hook cannot see through.

Per-rule state lives in parallel `armed: Vec<Option<Armed>>` and `episode: Vec<Episode>` slots and a `held: Vec<Held>` list. Each `Armed` records the timestamp and pressed-key set of the first press of a double tap; each `Episode` tracks the current key episode of a single-shot rule (whether the group gathered, which keys gathered it, whether a key outside the group appeared, and whether Caps Lock was held); each `Held` tracks a physically held key, whether its press was already decided hidden, and whether it is a toggle key. `caps_press` additionally remembers the one open Caps Lock press the engine hid by itself.

`on_key(KeyEvent) -> Outcome` performs the following steps in order:

1. Drop injected events early when `ignore_injected` is set.
2. Check the stale gap since `last_event_ms`; exceed it ⇒ `reset()`.
3. Update `last_event_ms` and, if disabled (paused from tray) or muted (settings window open), clear state and return `Outcome::default()`.
4. Handle key-up: find whether the corresponding press was hidden and remove it from `held`; resolve an open Caps press into `caps` (a short tap also pushes a `CapsLayout` fire); if no non-toggle key is left, single-shot rules whose episode is complete and unspoiled fire, and all episodes reset. Return that `consume` with the collected fires.
5. If the key is already in `held`, treat it as auto-repeat: preserve the existing `consume` flag but emit no fires. A held Caps press short-circuits the same way just before it.
6. Push the key into `held` with `hidden = false` and `toggle = key == CAPS_KEY`.
7. Update each single-shot rule's episode: a key outside the group sets `foreign` (disqualification is irreversible until the episode ends), and a fully gathered clean group sets `complete`. A single-shot rule never fires on a press.
8. Invalidate any armed double-rule slot whose rule does not accept the stray key.
9. Collect the current pressed set and, for every double rule whose `Spec` completes with this key, try to take the armed slot; if it exists and elapsed ≤ `window_ms` and the held keys match, fire; otherwise store a new armed slot and emit nothing.
10. If the double rule asks for `consume`, flip the matching key's `hidden` flag in `held` and set `Outcome.consume`; then let `caps_press_at_down` hide a Caps press that was alone in the hand.

```mermaid
flowchart TD
    Enter(["on_key(event)"]) --> Injected{"ignore_injected && injected?"}
    Injected -->|Yes| RetDefault(["return Outcome::default()"])
    Injected -->|No| Stale{"elapsed > STALE_GAP_MS?"}
    Stale -->|Yes| Reset(["reset()"])
    Stale -->|No| Enabled{"enabled && !muted?"}
    Reset --> SetLast["last_event_ms = Some(at_ms)"]
    SetLast --> Enabled
    Enabled -->|No| Reset2["reset() + return default"]
    Enabled -->|Yes| Up{"event.down == false?"}
    Up -->|Yes| HoldHidden{"held has hidden==this key?"}
    HoldHidden --> ClearHold["retain key from held"]
    ClearHold --> CapsUp["caps_press_at_up ⇒ Outcome.caps"]
    CapsUp --> HandsEmpty{"any non-toggle key held?"}
    HandsEmpty -->|Yes| RetUp(["return { consume: hidden, fires: [] }"])
    HandsEmpty -->|No| EpFire["for each single rule:<br/>complete && !foreign ⇒ Fire<br/>episodes reset"]
    EpFire --> RetUpF(["return { consume: hidden, fires }"])
    Up -->|No| Repeat{"already in held?"}
    Repeat -->|Yes| RetRepeat(["return { consume: held.hidden, fires: [] }"])
    Repeat -->|No| PushHeld["push Held{key, hidden:false, toggle}"]
    PushHeld --> EpisodeUpdate["update single-rule episodes:<br/>outside group ⇒ foreign=true<br/>group gathered ⇒ complete"]
    EpisodeUpdate --> Invalidate["invalidate armed slots where !rule.spec.accepts(key)"]
    Invalidate --> LoopRules["for each double rule"]
    LoopRules --> Completes{"rule.spec.completes(pressed, key)?"}
    Completes -->|No| NextRule["next rule"]
    Completes -->|Yes| Slot{"armed slot ok?<br/>within window && same keys?"}
    Slot -->|Yes| EmitDouble["emit Fire"]
    Slot -->|No| Arm["armed[i] = Some(Armed)"]
    EmitDouble --> Consume{"rule.consume?"}
    Consume -->|Yes| Hide["mark held key hidden + set consume"]
    Consume -->|No| Done(["collect fires"])
    Hide --> Done
    Arm --> More{"more double rules?"}
    Done --> More
    NextRule --> More
    More -->|Yes| LoopRules
    More -->|No| CapsDown["caps_press_at_down<br/>hide a lone Caps press"]
    CapsDown --> End2(["Outcome"])
    RetUp --> End2
    RetUpF --> End2
```

**Diagram sources**
- [engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)
- [engine.rs:493-558](file://crates/core/src/engine.rs#L493-L558)

**Section sources**
- [engine.rs:8-53](file://crates/core/src/engine.rs#L8-L53)
- [engine.rs:108-197](file://crates/core/src/engine.rs#L108-L197)
- [engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)

### `recode` — Physical-Key Character Tables

`recode.rs` encodes English/Russian character pairs as `(VK_code, en_no_shift, en_shift, ru_no_shift, ru_shift)` tuples keyed by Windows Virtual-Key codes rather than by characters, precisely because the physical layout is invariant even though the active language changes. Three tables define the mappings:

- `LETTERS` — `0x41..=0x5A` mapping A–Z positions to Cyrillic equivalents.
- `DIGITS` — `0x30..=0x39` for the number row (digits match across layouts; only shifted values differ).
- `OEM` — punctuation keys, deliberately excluding `VK_OEM_102` to avoid ambiguity.

`rows()` chains them into an iterator. `is_cyrillic` recognizes Unicode Cyrillic plus `Ё`/`ё`, which sit outside `А..я`. The `table()` function lazily builds a `HashMap<char,char>` via `OnceLock` during first access, inserting bidirectional entries only when exactly one member of a pair is Cyrillic — this is what guarantees unambiguous reverse lookup. `recode(text)` maps each character through that map, leaving digits, spaces, emoji, and ambiguous punctuation untouched. `skipped()` enumerates the deliberate exceptions: pairs where both symbols are non-Cyrillic, because the same symbol could be reached from two different keys.

```mermaid
flowchart TD
    Input(["recode(text)"]) --> BuildTable["build table once via OnceLock"]
    BuildTable --> RowLoop["for each row (vk,en0,en1,ru0,ru1)"]
    RowLoop --> Pairs["yield pairs (en0,ru0), (en1,ru1)"]
    Pairs --> IsCyr{"exactly one of en,ru is cyrillic?"}
    IsCyr -->|No| SkipPair["skip pair"]
    IsCyr -->|Yes| Insert["map[en]=ru; map[ru]=en"]
    Insert --> CharMap["final HashMap<char,char>"]
    CharMap --> MapText["text.chars().map(|c| map[c].unwrap_or(c))"]
    MapText --> Output(["String with swapped chars"])
    SkipPair --> CharMap
```

**Diagram sources**
- [recode.rs:106-144](file://crates/core/src/recode.rs#L106-L144)

**Section sources**
- [recode.rs:30-126](file://crates/core/src/recode.rs#L30-L126)
- [recode.rs:127-199](file://crates/core/src/recode.rs#L127-L199)

### `action` — Resolving and Launching Actions

`action.rs` turns a configured `Action` into a spawned process. `resolve(action, config_dir, exe_dir)` validates that `program` is non-empty, treats absolute paths literally, and otherwise searches `[config_dir, exe_dir]` in order, trying the exact path first and then appending `.exe`. The resolved `cwd` is always the config directory. `describe(fire)` builds the `QEX_RULE`, `QEX_SPEC`, `QEX_KEYS`, and `QEX_AT_MS` environment variables from the fired `Fire`; `run()` spawns with `stdin`/`stdout`/`stderr` closed and sets `CREATE_NO_WINDOW` on Windows so GUI binaries do not inherit the console.

**Section sources**
- [action.rs:28-104](file://crates/core/src/action.rs#L28-L104)

### `journal` — Timestamped Logging

`journal.rs` provides append-only logging with optional console mirroring. `stamp()` formats `%Y-%m-%d %H:%M:%S%.3f` using chrono's local time. `Journal::open(path, mirror)` opens the file with `create` + `append`, guarded by a `Mutex<Option<File>>` so concurrent writes serialize safely. `line(msg)` formats the prefixed line, writes and flushes the file handle if open, and mirrors to stderr when `mirror` is enabled. `file_failed()` inspects the guarded handle without blocking on a missing file.

**Section sources**
- [journal.rs:38-143](file://crates/core/src/journal.rs#L38-L143)

### `config` — Validation and Hot Updates

Beyond loading, `config.rs` offers `set_hotkey(path, kind, spec)`, which reads the JSON, mutates exactly one key under the object, and writes back pretty-printed — preserving ordering and unchanged fields, confirmed by tests. `log_path(explicit)` returns the journal location without touching disk, reading `log_file` from an existing config or falling back to the default, resolving relative names against the config directory.

**Section sources**
- [config.rs:194-355](file://crates/core/src/config.rs#L194-L355)

## Dependency Analysis

`switch-core` depends only on workspace dependencies declared in `Cargo.toml`: `serde`, `serde_json`, `thiserror`, and `chrono`. There are no external crates beyond these.

Internally, dependencies form a strict layered graph with no cycles: `hotkey` is a leaf (only `std::fmt`); `config` depends on `hotkey` and `engine`; `engine` depends on `hotkey` and `input`; `action` depends on `config` and `engine`; `journal` is standalone. `clipboard` and `record` are public modules as well, but neither is re-exported at the crate root: `clipboard` defines the `Clipboard` and `Hotkeys` contracts the host implements and the selection-recode steps built on top of them, `record` turns a raw key stream into a captured combo.

```mermaid
graph LR
    hotkey["hotkey.rs<br/>(leaf)"] --> engine["engine.rs"]
    input["input.rs<br/>(contract)"] --> engine
    hotkey --> config["config.rs"]
    engine --> config
    config --> action["action.rs"]
    engine --> action
    journal["journal.rs"] -.->|"optional"| host["host layer"]
    action --> host
```

**Diagram sources**
- [lib.rs:10-23](file://crates/core/src/lib.rs#L10-L23)
- [engine.rs:1-5](file://crates/core/src/engine.rs#L1-L5)
- [config.rs:1-10](file://crates/core/src/config.rs#L1-L10)
- [action.rs:1-8](file://crates/core/src/action.rs#L1-L8)

**Section sources**
- [Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)
- [lib.rs:10-23](file://crates/core/src/lib.rs#L10-L23)

## Performance Considerations

- `Engine::on_key` is `O(r)` per event, where `r` is the number of rules, plus bounded work over `held` (typically very small). The single-shot pass checks the gathered group against `held`; `Spec::completes` iterates the tokens of the matched double rule.
- `STALE_GAP_MS` caps how long a partially-held modifier can remain in effect, preventing stale state from accumulating indefinitely.
- `recode` builds its `HashMap` once via `OnceLock`, so every subsequent `recode` call is pure hash lookup per character — negligible overhead.
- `Journal` uses a `Mutex<Option<File>>`, serializing writes and flushing after each line; `mirror` is off by default to avoid interleaved console output cost.
- `InputBackend` callbacks carry an `Arc<Mutex<_>>`, so multiple listeners pay one lock per event.

## Troubleshooting Guide

Common failure modes surfaced by explicit errors:

| Symptom | Source | Likely Cause | Resolution |
| --- | --- | --- | --- |
| `SpecError::Empty` | `hotkey` | Combined spec string is blank or contains only whitespace | Supply at least one valid key |
| `SpecError::TooLong(n)` | `hotkey` | More than `MAX_TOKENS = 4` keys joined by `+` | Reduce combination length |
| `SpecError::Unknown { name }` | `hotkey` | Typo or unsupported token in spec | Check the `KeyId::parse`/`parse_named` lexicon; only letters, digits, f1-f24, num0-num9, and named keys are accepted |
| `SpecError::SideOnNonModifier` | `hotkey` | `l`/`r` prefix used on a non-modifier key | Omit the side prefix |
| `SpecError::Duplicate(name)` | `hotkey` | Same key listed twice | Remove the repeat |
| Config parse error naming `word_hotkey` | `config` | `#[serde(deny_unknown_fields)]` rejects removed/deprecated fields | Use only documented keys |
| Validation warning about shared keys | `config` | `double_hotkey` overlaps `hotkey` | Give double rule a key outside the primary combo |
| `ActionError::EmptyProgram` | `action` | `action.program` is empty | Provide a program name |
| `BackendError::Unsupported` | `input` | Platform layer has not implemented an operation | Expected default fallback for unimplemented methods |
| Silent mode after restart | `engine` | Both `hotkey` and `double_hotkey` empty | `validate` warns; supply at least one |

**Section sources**
- [hotkey.rs:249-294](file://crates/core/src/hotkey.rs#L249-L294)
- [config.rs:126-166](file://crates/core/src/config.rs#L126-L166)
- [config.rs:433-509](file://crates/core/src/config.rs#L433-L509)
- [action.rs:10-20](file://crates/core/src/action.rs#L10-L20)
- [input.rs:30-52](file://crates/core/src/input.rs#L30-L52)

## Conclusion

`switch-core` encapsulates the complete hotkey-recode kernel of QEX Switch in a dependency-minimal, platform-agnostic Rust crate. Its design separates concerns cleanly: `hotkey` owns key identity and spec syntax, `config` owns persisted settings and validation, `engine` owns the deterministic `KeyEvent → Outcome` state machine, `action` owns cross-process activation, `recode` owns the physical-layout ↔ character mapping, and `input` provides the minimal trait boundary toward operating-system code. The constant `STALE_GAP_MS`, the parallel `armed` and `episode` slots, the `Held` hidden-flag and the separate `caps` verdict together guarantee correct handling of double taps, release-time single hotkeys, auto-repeats, injected events, pauses, and stuck modifiers — all verified by an extensive suite of unit tests against synthetic timelines rather than real devices.

## Appendices

### Configuration JSON Reference

The configuration schema is defined by `Config`/`Action` with `serde(default)` and `deny_unknown_fields`. A minimal working file follows the shape below; fields absent from the file take defaults.

```json
{
  "hotkey": "ctrl+shift",
  "double_hotkey": "shift",
  "double_press_window_ms": 350,
  "consume_hotkey": true,
  "ignore_injected": true,
  "log_file": "switch.log",
  "action": { "program": "stub.exe", "args": ["--log", "stub.log"], "env": {} },
  "double_action": { "program": "stub.exe", "args": ["--log", "stub.log"], "env": {} }
}
```

- `hotkey` supports `Ctrl+Shift`, `lctrl+lshift+q`, and similar combos.
- `double_hotkey` is disabled when an empty string is provided.
- `double_action` may be `null`, in which case `action` is reused.
- Unknown keys are rejected at load time, which makes typos visible immediately.

**Section sources**
- [config.rs:41-124](file://crates/core/src/config.rs#L41-L124)

### Spec Syntax Examples

| Expression | Tokens | Notes |
| --- | --- | --- |
| `Ctrl+Shift` | Ctrl, Shift | Case-insensitive; `display()` normalizes |
| `lctrl+rshift` | Left Ctrl, Right Shift | Sides narrow matching |
| `win+f12` | Win, Function(12) | f1–f24 accepted |
| `num5` | Numpad(5) | num0–num9 accepted |
| `r` | Char('R') | Single letter resolves to uppercase char |
| `left` | Named(Left) | Named-key alias |
| `space` | Named(Space) | Also `spacebar` |
| `numenter` | Named(NumpadEnter) | Also `kpenter` |
| `backspace` | Named(Backspace) | Also `bs` |
| `printscreen` | Named(PrintScreen) | Also `prtsc`, `prntscrn` |

Invalid expressions produce descriptive `SpecError` variants — for example, `lq`, `lspace`, `ctrl+ctrl`, `a+b+c+d+e`, and misspelled names like `ctrl+shit`.

**Section sources**
- [hotkey.rs:64-113](file://crates/core/src/hotkey.rs#L64-L113)
- [hotkey.rs:114-149](file://crates/core/src/hotkey.rs#L114-L149)

### Subscribing to `EventHandler`

The engine never holds the application callback directly. Instead, `InputBackend::listen(on_event)` receives an `Arc<Mutex<dyn FnMut(KeyEvent) -> Control + Send>>` subscription. Inside that closure, callers typically:

1. Feed the event to an `Engine` instance built from `Config::rules()` and read back the `Outcome`.
2. Return `Control::Stop` when the session should end (for example, on a quit command).
3. Otherwise forward or drop the key according to `outcome.consume`, and launch the action whenever `outcome.fires` is non-empty.

The `Engine` is constructed with `Engine::new(rules, ignore_injected)`; the listener instead calls `Engine::with_caps(rules, ignore_injected, Config::caps_switch())`, because `new` leaves the Caps Lock handling off. The resulting `Outcome.fires` supplies the `Fire` object consumed by `action::describe` and `action::run`.

**Section sources**
- [input.rs:21-52](file://crates/core/src/input.rs#L21-L52)
- [engine.rs:199-226](file://crates/core/src/engine.rs#L199-L226)
- [action.rs:69-104](file://crates/core/src/action.rs#L69-L104)

### Relationship Between Modules

```mermaid
graph TB
    Config["Config<br/>config.rs"] --> Rules["Vec&lt;Rule&gt;<br/>config::rules()"]
    Rules --> Engine["Engine<br/>engine.rs"]
    Config --> Validate["validate()<br/>warnings"]
    Config --> Resolve["resolve()<br/>config.rs locate/load"]
    Engine --> Outcome["Outcome<br/>engine.rs"]
    Outcome --> Consumer["action::describe + action::run"]
    Outcome -.->|"consume flag"| Listener["InputBackend subscriber"]
    Recode["recode<br/>recode.rs"] -.->|"character swap"| Consumer
    Journal["Journal<br/>journal.rs"] -.->|"audit trail"| Listener
```

**Diagram sources**
- [config.rs:173-425](file://crates/core/src/config.rs#L173-L425)
- [engine.rs:92-197](file://crates/core/src/engine.rs#L92-L197)
- [action.rs:69-104](file://crates/core/src/action.rs#L69-L104)

# Rule Engine & State Machine

<cite>
**Referenced Files in This Document**   
- [engine.rs](file://crates/core/src/engine.rs)
- [config.rs](file://crates/core/src/config.rs)
- [action.rs](file://crates/core/src/action.rs)
- [input.rs](file://crates/core/src/input.rs)
- [recode.rs](file://crates/core/src/recode.rs)
- [hotkey.rs](file://crates/core/src/hotkey.rs)
- [lib.rs](file://crates/core/src/lib.rs)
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
This document describes the rule-matching state machine that drives every hotkey decision. The core is `Engine`, which receives raw keyboard events, matches them against an ordered list of rules, tracks held modifier keys, follows press episodes for single-shot rules, arms two-step double-tap rules within a configurable time window, detects stale gaps longer than `STALE_GAP_MS` (3 seconds), and produces an `Outcome` describing:
- which `Fire` records to dispatch downstream, and
- whether the current key event should be hidden from applications (`consume`).

The engine is intentionally platform-free: it works purely on monotonically increasing timestamps supplied in each `KeyEvent`.

**Section sources**
- [engine.rs:1-140](file://crates/core/src/engine.rs#L1-L140)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

## Project Structure
The hotkey subsystem lives under `crates/core/`:

```mermaid
graph TB
  subgraph "switch-core crate"
    I["input.rs<br/>KeyEvent, Control"]
    H["hotkey.rs<br/>PhysicalKey, Spec, Token"]
    C["config.rs<br/>Config, Action, load"]
    E["engine.rs<br/>Engine, Rule, Fire, Outcome"]
    A["action.rs<br/>resolve, describe, run"]
    R["recode.rs<br/>recode, skipped"]
    L["lib.rs<br/>exports"]
  end

  L --> E
  L --> H
  L --> I
  L --> C

  E -- "matches" --> H
  E -- "reads rules" --> C
  E -- "spawns process" --> A
  A -- "uses Fire" --> E
  R -- "text remapping" --> A
```

**Diagram sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [engine.rs:1-60](file://crates/core/src/engine.rs#L1-L60)
- [hotkey.rs:230-340](file://crates/core/src/hotkey.rs#L230-L340)
- [config.rs:20-110](file://crates/core/src/config.rs#L20-L110)
- [action.rs:1-99](file://crates/core/src/action.rs#L1-L99)
- [recode.rs:1-70](file://crates/core/src/recode.rs#L1-L70)

**Section sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)

## Core Components

### Rule and RuleKind
A `Rule` describes one user-configured behavior. Its fields are:
- `kind`: either `Hotkey` for a single-shot combination or `DoubleHotkey` for a two-step double-tap.
- `spec`: the parsed set of physical keys forming the combination.
- `press_count`: gates the matching path — `1` fires at the end of a key episode: once every key has been released and no key outside the rule's group appeared during the episode; `2` requires a second press of the same physical key within `window_ms`.
- `window_ms`: allowed gap between two taps for `press_count == 2`.
- `consume`: when true, the matched key’s down and up events are suppressed so applications never see them. This works only for the double rule: a single rule decides on release, by which time the keys have already reached applications.

`RuleKind` is converted to stable strings `"hotkey"` and `"double_hotkey"` for the action launcher environment variable `QEX_RULE`.

**Section sources**
- [engine.rs:8-48](file://crates/core/src/engine.rs#L8-L48)

### Outcome and Fire
`Outcome` is the contract returned by `on_key`:
- `fires`: zero or more `Fire` records describing a successful match.
- `consume`: whether this event must be removed from the OS input stream.

`Fire` carries `kind`, `spec` display string, the pressed `keys` snapshot, and `at_ms`, all of which become environment variables for the spawned action. For a single-shot rule all of these keys have already been released by the time the fire happens.

**Section sources**
- [engine.rs:36-52](file://crates/core/src/engine.rs#L36-L52)

### Engine State
- `rules`: sorted, immutable list consumed once at construction.
- `armed`: index-aligned slot per rule holding an `Option<Armed>` only for enabled matching paths; grows lazily because the vector size equals the number of rules.
- `episode`: parallel index-aligned array holding each single-shot rule's state for the current key episode.
- `held`: stack-like list of currently held keys plus whether their down event was hidden.
- `ignore_injected`: first filter applied to synthetic events.
- `last_event_ms` and `enabled`: timestamp monotonicity check and runtime pause switch.

Three private structures support this:
- `Armed { at_ms, keys }` — when a double-tap’s first step occurred and what keys were pressed then.
- `Episode { complete, keys, foreign }` — a single-shot rule's state inside one episode: whether the rule's group fully gathered, which keys gathered it, and whether a key outside the group was pressed.
- `Held { key, hidden }` — marks the key whose down was hidden so its up can be suppressed too; only the double rule uses this.

**Section sources**
- [engine.rs:54-140](file://crates/core/src/engine.rs#L54-L140)

## Architecture Overview
The following diagram shows how the engine integrates with the input backend, configuration loader, action launcher, and text recoding pipeline.

```mermaid
flowchart TD
  App["OS / Input Backend"] --> K["KeyEvent<br/>input::now_ms()"]
  K --> Eng["Engine::on_key"]
  Eng -->|filter injected| F1{"ignore_injected ?"}
  F1 -->|yes| Skip["return default Outcome"]
  F1 -->|no| G{"gap > STALE_GAP_MS ?"}
  G -->|yes| Reset["reset armed + episode + held"]
  G -->|no| Enabled{"enabled ?"}
  Reset --> Enabled
  Enabled -->|no| Passthrough["passthrough, reset on every event"]
  Enabled -->|no| End
  Enabled -->|yes| UpCheck{"key-up event?"}
  UpCheck -->|yes| ClearHeld["remove key from held<br/>consume = hidden flag"]
  ClearHeld --> HandsEmpty{"any keys still held?"}
  HandsEmpty -->|yes| End
  HandsEmpty -->|no| EpisodeFire["single rules with a whole,<br/>unspoiled episode ⇒ Fire<br/>episodes reset"]
  EpisodeFire --> End
  UpCheck -->|no| HeldCheck{"same key already held?"}
  HeldCheck -->|repeat| ConsumeHold["preserve consume flag"]
  HeldCheck -->|new| Push["push Held"]
  Push --> EpisodeUp["update single-rule episode:<br/>foreign key disqualifies until all released;<br/>group gathered ⇒ complete"]
  EpisodeUp --> ArmReset["clear slots whose spec rejects foreign key"]
  ArmReset --> LoopRules["loop double rules × pressed_keys"]
  LoopRules --> Match{"completes() ?"}
  Match -->|no| NextRule["next rule"]
  Match -->|yes| Compare["window_ok AND same_keys() ?"]
  Compare -->|yes| Fire["collect Fire"]
  Compare -->|no| Store["store Armed"]
  Fire --> Consumed{"rule.consume ?"}
  Consumed -->|yes| MarkHidden["mark held.hidden = true"]
  Consumed -->|no| Collect["collect Fire"]
  MarkHidden --> Collect
  Collect --> More{"more rules ?"}
  More -->|yes| NextRule
  More -->|no| ConsumeOut{"any consume ?"}
  ConsumeOut --> End
  Passthrough --> End(["Outcome"])
  Skip --> End
  ConsumeHold --> End
  Store --> End
```

**Diagram sources**
- [engine.rs:88-216](file://crates/core/src/engine.rs#L88-L216)
- [input.rs:9-24](file://crates/core/src/input.rs#L9-L24)

## Detailed Component Analysis

### Event filtering and staleness reset
`on_key` begins with three cheap guards:
1. If `ignore_injected` is true and the event has `injected`, return an empty `Outcome` without touching state.
2. If the elapsed time since `last_event_ms` exceeds `STALE_GAP_MS`, clear `held`, all `armed` slots and all `episode` states before recording `last_event_ms`.
3. If `enabled` is false, reset every event and return an empty `Outcome`; this keeps the engine silent while paused from the tray icon.

The staleness check prevents a modifier pressed across long delays — such as a UAC prompt outside the hook — from being remembered as still held.

**Section sources**
- [engine.rs:100-130](file://crates/core/src/engine.rs#L100-L130)
- [engine.rs:33-34](file://crates/core/src/engine.rs#L33-L34)

### Release handling and auto-repeat suppression
For key-up events the engine:
- Looks up whether any currently held instance of the same physical key was marked hidden.
- Removes the key from the held list.
- If nothing is held afterwards, the episode of single-shot rules has ended: rules whose group fully gathered and was never spoiled by a foreign key fire, and every single-shot episode is reset.
- Returns `consumes = hidden`.

Before rule matching, if the incoming down event shares a key with an existing held entry, it is treated as an OS auto-repeat. Only the previously decided consume status is propagated; no armed slot advances and no fire is recorded. This is essential: auto-repeats must not count as a second tap for double-hotkey rules.

**Section sources**
- [engine.rs:167-197](file://crates/core/src/engine.rs#L167-L197)

### Foreign key resets double-tap armed slots
After pushing a new held key, any rule whose `Spec::accepts(key)` is false has its armed slot cleared. This implements the invariant that “any unrelated key interrupts a double-tap progression.” Consequently, pressing another character while waiting for a second shift tap invalidates that rule’s wait. For single-shot rules a foreign key does the same to the episode: the `foreign` flag disqualifies it until everything is released.

**Section sources**
- [engine.rs:224-236](file://crates/core/src/engine.rs#L224-L236)
- [engine.rs:245-249](file://crates/core/src/engine.rs#L245-L249)

### Single-shot matching (press_count == 1)
A single-shot rule never fires on a press. The engine tracks an “episode” — from the first press of any key until no key is held at all. Inside an episode each rule keeps an `Episode`: `keys` collects the group's physical keys (the same group typed with other hands is a different value), `complete` records that the group fully gathered without foreign keys, and `foreign` records that a key outside the group was pressed.

The decision happens on the key-up event after which the held set became empty: a `Fire` is created only if `complete` is true and `foreign` is false. A foreign key (an arrow, a letter, an extra modifier) irreversibly disqualifies the episode until its end, so “Ctrl+Shift+arrow” stays entirely the editor's system word-selection combo, while simply pressing and releasing “Ctrl+Shift” does trigger the recode. Release order does not matter: releasing the arrow first still leaves the episode spoiled.

Because the decision arrives after the keys have already reached applications, `consume` cannot physically hide a single-shot rule's presses; `Held.hidden` remains a double-rule mechanism.

**Section sources**
- [engine.rs:66-83](file://crates/core/src/engine.rs#L66-L83)
- [engine.rs:138-148](file://crates/core/src/engine.rs#L138-L148)
- [engine.rs:176-237](file://crates/core/src/engine.rs#L176-L237)

### Two-step double-tap matching (press_count == 2)
For `DoubleHotkey`, matching still closes on the press:
- Take the existing `Armed` slot.
- On a match inside `window_ms` with identical pressed keys, emit a `Fire` instead of replacing the armed state.
- Otherwise store the current `at_ms` and pressed `keys` as the next expected arm and return no fire.

Two important consequences follow:
- The first press never consumes output, because the engine cannot yet know whether a second press will arrive.
- The second press consumes both its own down and its corresponding up once matched.

**Section sources**
- [engine.rs:240-290](file://crates/core/src/engine.rs#L240-L290)

### Consume finalization and fire collection
`Outcome.consume` becomes true if any rule’s `consume` bit is set for this event. That single flag is sufficient because the engine hides only the specific physical key whose down event completed a double rule — not every held modifier. Single-shot rules never raise `consume`: their decision comes on release. Downstream input code uses the boolean to decide whether to suppress the OS event.

**Section sources**
- [engine.rs:277-286](file://crates/core/src/engine.rs#L277-L286)

### State transition sequences

#### Sequence 1: typing Ctrl+Shift once triggers a match on release
1. `Ctrl` down enters `held`; the episode records the group's first key.
2. `Shift` down gathers the group: `complete` becomes true, but nothing fires — the episode is still running.
3. `Shift` up: `Ctrl` is still in `held` — no fire.
4. `Ctrl` up: nothing is held anymore, the episode ended clean — a `Fire` is pushed and the episode resets.
5. If an arrow joins the same episode, `foreign` disqualifies it and no fire happens at all.

```mermaid
sequenceDiagram
  participant BE as "InputBackend"
  participant ENG as "Engine"
  participant OUT as "Outcome"

  BE->>ENG: on_key(CTRL down)
  ENG->>ENG: push Held + episode.keys
  ENG-->>BE: Outcome{fires:[]}
  BE->>ENG: on_key(SHIFT down)
  ENG->>ENG: group gathered ⇒ complete
  ENG-->>BE: Outcome{fires:[]}
  BE->>ENG: on_key(SHIFT up)
  ENG->>ENG: held not empty ⇒ episode continues
  ENG-->>BE: Outcome{fires:[]}
  BE->>ENG: on_key(CTRL up)
  ENG->>ENG: held empty && complete && !foreign ⇒ Fire
  ENG-->>OUT: Outcome{fires:[Fire], consume:false}
```

**Diagram sources**
- [engine.rs:167-237](file://crates/core/src/engine.rs#L167-L237)

#### Sequence 2: pressing the same combination twice within window_ms
For `shift` double-tap with a short window:
1. First press stores `{at_ms, keys}` and emits no fire.
2. Second press within `window_ms` and with the same physical pressed set produces a fire.
3. Any intervening non-matching key clears that rule’s armed slot.
4. Pressing the opposite-side Shift does not count as the same physical key unless the rule explicitly accepts both sides — the implementation compares complete physical keys, including side.

```mermaid
stateDiagram-v2
  [*] --> Idle
  Idle --> Arming : "first press<br/>stores Armed"
  Arming --> Fired : "second press within window_ms<br/>same PhysicalKey set"
  Arming --> Idle : "foreign key or expired window"
  Fired --> Idle : "fire collected,<br/>slot cleared"
```

**Diagram sources**
- [engine.rs:201-224](file://crates/core/src/engine.rs#L201-L224)

#### Sequence 3: past STALE_GAP_MS behaviour
A delay longer than `STALE_GAP_MS` resets the entire engine state. A modifier held through that gap is released from `held`, so a later completion cannot succeed until the missing key arrives again. Subsequent events after the gap start fresh without carrying over previous partial states.

**Section sources**
- [engine.rs:100-112](file://crates/core/src/engine.rs#L100-L112)

#### Sequence 4: releasing a held key early
On key-up, the engine searches `held` for the same physical key. If it was hidden, `consume` becomes true for the release. The entry is then removed, so the next press of the same key re-enters normal rule matching rather than being mistaken for a repeat.

**Section sources**
- [engine.rs:132-145](file://crates/core/src/engine.rs#L132-L145)

### Post-match behaviour controlled by Config and Action
Configuration sets policy before the engine runs:
- `consume_hotkey` controls default consumption behavior for loaded rules.
- `ignore_injected` determines whether synthetic events bypass matching entirely.
- `double_press_window_ms` supplies the timing gate for double-tap mode.

The `Action` struct provides the program, arguments, environment, and these two behavioral switches. When the engine returns `consume: true`, the calling input loop suppresses the OS-level down and up events, preventing the application from seeing the matched key. Only the double rule can do this: a single rule fires on release, when the hiding decision can no longer be made.

**Section sources**
- [config.rs:20-110](file://crates/core/src/config.rs#L20-L110)
- [engine.rs:66-140](file://crates/core/src/engine.rs#L66-L140)

## Dependency Analysis

```mermaid
graph LR
  Engine["engine.rs<br/>Engine, Rule, Fire, Outcome"]
  Hotkey["hotkey.rs<br/>Spec, PhysicalKey, Token"]
  Config["config.rs<br/>Config, Action"]
  Input["input.rs<br/>KeyEvent, InputBackend"]
  Action["action.rs<br/>resolve, describe, run"]
  Recode["recode.rs<br/>recode"]
  Lib["lib.rs<br/>public surface"]

  Lib --> Engine
  Engine --> Hotkey
  Engine --> Config
  Input --> Engine
  Engine --> Action
  Action --> Recode
  Action --> Engine
```

**Diagram sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [engine.rs:1-60](file://crates/core/src/engine.rs#L1-L60)
- [action.rs:1-99](file://crates/core/src/action.rs#L1-L99)

### Contract between Engine and Action launcher
Every `Fire` provides four pieces of data passed into the child process environment:
- `QEX_RULE`: human-friendly kind.
- `QEX_SPEC`: canonical display form of the specification.
- `QEX_KEYS`: joined physical key names.
- `QEX_AT_MS`: monotonically increasing timestamp.

The launcher resolves the configured executable relative to the config directory or binary directory, defaults the working directory to the config location, and spawns the process with null standard streams.

**Section sources**
- [action.rs:62-99](file://crates/core/src/action.rs#L62-L99)
- [engine.rs:36-52](file://crates/core/src/engine.rs#L36-L52)

### Text remapping via recode.rs
Text remapping is separate from hotkey matching but part of the action pipeline. The recoder maps individual characters using a static table keyed by Windows Virtual-Key codes rather than displayed characters, so ambiguity is minimized and uppercase/lowercase is preserved. Ambiguous punctuation pairs are deliberately excluded and exposed through `skipped()` so tests assert documented no-op behavior. The engine itself does not call recode; the surrounding clipboard/pipeline applies remapping after actions consume the relevant selection or last word.

**Section sources**
- [recode.rs:1-70](file://crates/core/src/recode.rs#L1-L70)
- [recode.rs:148-190](file://crates/core/src/recode.rs#L148-L190)

## Performance Considerations
Each `on_key` invocation performs:
- Constant-time stale-gap comparison.
- Up to `O(held)` search for an equal physical key.
- One linear pass over `rules` where each rule invokes `Spec::accepts` and possibly `Spec::completes`. With the maximum token limit, these scans are small and fixed-capacity.
- On armed double-tap rules, `Spec::same_keys` compares the full pressed array element-wise using ordinal equality of `PhysicalKey`.

Overall cost is approximately `O(rules × armed_slots)`, where the number of armed slots equals the number of rules. The armed list grows lazily only for enabled rules because the vector length is allocated once during construction, avoiding repeated allocations during the hot path. Time complexity per event is dominated by constant-factor scans over a bounded token set rather than by arbitrary collections, making the engine suitable for high-frequency key events.

**Section sources**
- [engine.rs:88-224](file://crates/core/src/engine.rs#L88-L224)
- [hotkey.rs:288-320](file://crates/core/src/hotkey.rs#L288-L320)

## Troubleshooting Guide
- **Double-tap never fires**: Check that the second press falls within `double_press_window_ms` and that the pressed key set matches exactly, including left/right side.
- **Auto-repeat counts as a second tap**: Verify that the platform backend sends separate auto-repeat down events; the engine treats repeats differently by rejecting duplicates in `held` before rule scanning.
- **Matched key leaks into applications**: Confirm `consume_hotkey` is enabled and that `rule.consume` is set. Hidden releases are paired automatically by marking the held entry. Do not expect hiding from a single-shot rule: it decides on release and never hides presses at all.
- **Long pause causes stale modifiers**: Delays beyond `STALE_GAP_MS` intentionally reset state, which is required when the system blocks the hook between applications.
- **Paused engine appears alive**: While paused, the engine resets on every event, so no fire or consume occurs. Rules resume only after `set_enabled(true)` and fresh key presses.

**Section sources**
- [engine.rs:100-140](file://crates/core/src/engine.rs#L100-L140)
- [engine.rs:162-224](file://crates/core/src/engine.rs#L162-L224)

## Conclusion
The engine cleanly separates three concerns: parsing and completeness checking live in `hotkey.rs`; rule loading and policy live in `config.rs`; and the event-driven state machine lives in `engine.rs`. It achieves low-latency decisions with predictable bounds by using a fixed-length rule list, a lazily sized armed array aligned to rule indices, cheap ordinal comparisons for physical keys, and conservative state clearing across stale gaps. The `Outcome { fires, consume }` contract gives downstream code precise control over both action spawning and input suppression.

[No sources needed since this section summarizes without analyzing specific files]

## Appendices

### Key lifecycle summary
- **Down event**: enter held list, update the single-shot rule's episode (gather the group or spoil it with a foreign key), reset incompatible armed slots, advance or record double-tap state, optionally mark hidden (double rule only).
- **Up event**: locate held entry, decide consume based on visibility flag, remove entry; if nothing is held anymore, fire single-shot rules with a whole unspoiled episode and reset the episodes.
- **Stale gap**: clear held, all armed slots and all episode states.
- **Disabled engine**: reset and return an empty outcome for every event.

**Section sources**
- [engine.rs:88-216](file://crates/core/src/engine.rs#L88-L216)

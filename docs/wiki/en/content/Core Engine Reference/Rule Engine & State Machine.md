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
This document describes the rule-matching state machine that drives every hotkey decision. The core is `Engine`, which receives raw keyboard events, matches them against an ordered list of rules, tracks held modifier keys, arms two-step double-tap rules within a configurable time window, detects stale gaps longer than `STALE_GAP_MS` (3 seconds), and produces an `Outcome` describing:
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
- `press_count`: gates the matching path — `1` fires immediately when the combination completes; `2` requires a second press of the same physical key within `window_ms`.
- `window_ms`: allowed gap between two taps for `press_count == 2`.
- `consume`: when true, the matched key’s down and up events are suppressed so applications never see them.

`RuleKind` is converted to stable strings `"hotkey"` and `"double_hotkey"` for the action launcher environment variable `QEX_RULE`.

**Section sources**
- [engine.rs:8-48](file://crates/core/src/engine.rs#L8-L48)

### Outcome and Fire
`Outcome` is the contract returned by `on_key`:
- `fires`: zero or more `Fire` records describing a successful match.
- `consume`: whether this event must be removed from the OS input stream.

`Fire` carries `kind`, `spec` display string, the pressed `keys` snapshot, and `at_ms`, all of which become environment variables for the spawned action.

**Section sources**
- [engine.rs:36-52](file://crates/core/src/engine.rs#L36-L52)

### Engine State
- `rules`: sorted, immutable list consumed once at construction.
- `armed`: index-aligned slot per rule holding an `Option<Armed>` only for enabled matching paths; grows lazily because the vector size equals the number of rules.
- `held`: stack-like list of currently held keys plus whether their down event was hidden.
- `ignore_injected`: first filter applied to synthetic events.
- `last_event_ms` and `enabled`: timestamp monotonicity check and runtime pause switch.

Two private structures support this:
- `Armed { at_ms, keys }` — when a double-tap’s first step occurred and what keys were pressed then.
- `Held { key, hidden }` — marks the key whose down was hidden so its up can be suppressed too.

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
  G -->|yes| Reset["reset armed + held"]
  G -->|no| Enabled{"enabled ?"}
  Reset --> Enabled
  Enabled -->|no| Passthrough["passthrough, reset on every event"]
  Enabled -->|no| End
  Enabled -->|yes| HeldCheck{"same key already held?"}
  HeldCheck -->|repeat| ConsumeHold["preserve consume flag"]
  HeldCheck -->|new| Push["push Held"]
  Push --> ArmReset["clear slots whose spec rejects foreign key"]
  ArmReset --> LoopRules["loop rules × pressed_keys"]
  LoopRules --> Match{"completes() ?"}
  Match -->|no| NextRule["next rule"]
  Match -->|yes| PressCount{"press_count == 2 ?"}
  PressCount -->|no| Fire["collect Fire"]
  PressCount -->|yes| Compare["window_ok AND same_keys() ?"]
  Compare -->|yes| Fire
  Compare -->|no| Store["store Armed"]
  Fire --> Consumed{"rule.consume ?"}
  Consumed -->|yes| MarkHidden["mark held.hidden = true"]
  Consumed -->|no| Collect["collect Fire"]
  MarkHidden --> Collect
  Collect --> More{"more rules ?"}
  More -->|yes| NextRule
  More -->|no| ConsumeOut{"any consume ?"}
  HoldOut["consume = held key hidden"] --> ConsumeOut
  Passthrough --> End(["Outcome"])
  Skip --> End
  ConsumeHold --> End
  ConsumeOut --> End
  Store --> End
```

**Diagram sources**
- [engine.rs:88-216](file://crates/core/src/engine.rs#L88-L216)
- [input.rs:9-24](file://crates/core/src/input.rs#L9-L24)

## Detailed Component Analysis

### Event filtering and staleness reset
`on_key` begins with three cheap guards:
1. If `ignore_injected` is true and the event has `injected`, return an empty `Outcome` without touching state.
2. If the elapsed time since `last_event_ms` exceeds `STALE_GAP_MS`, clear `held` and all `armed` slots before recording `last_event_ms`.
3. If `enabled` is false, reset every event and return an empty `Outcome`; this keeps the engine silent while paused from the tray icon.

The staleness check prevents a modifier pressed across long delays — such as a UAC prompt outside the hook — from being remembered as still held.

**Section sources**
- [engine.rs:100-130](file://crates/core/src/engine.rs#L100-L130)
- [engine.rs:33-34](file://crates/core/src/engine.rs#L33-L34)

### Release handling and auto-repeat suppression
For key-up events the engine:
- Looks up whether any currently held instance of the same physical key was marked hidden.
- Removes the key from the held list.
- Returns `consumes = hidden`.

Before rule matching, if the incoming down event shares a key with an existing held entry, it is treated as an OS auto-repeat. Only the previously decided consume status is propagated; no armed slot advances and no fire is recorded. This is essential: auto-repeats must not count as a second tap for double-hotkey rules.

**Section sources**
- [engine.rs:132-160](file://crates/core/src/engine.rs#L132-L160)

### Foreign key resets double-tap armed slots
After pushing a new held key, any rule whose `Spec::accepts(key)` is false has its armed slot cleared. This implements the invariant that “any unrelated key interrupts a double-tap progression.” Consequently, pressing another character while waiting for a second shift tap invalidates that rule’s wait.

**Section sources**
- [engine.rs:162-176](file://crates/core/src/engine.rs#L162-L176)

### Single-shot matching (press_count == 1)
When a rule’s `Spec::completes(&pressed, key)` succeeds, the engine creates a `Fire` containing the full pressed snapshot and appends it to `Outcome.fires`. The pressed sequence therefore represents the exact physical combination that closed the rule, independent of pressing order; `Spec::completes` checks that every token is present in the held set excluding the completing key.

If `rule.consume` is true, `Outcome.consume` becomes true and the matching `Held` entry is marked `hidden`, ensuring the corresponding up event will also be swallowed.

**Section sources**
- [engine.rs:178-200](file://crates/core/src/engine.rs#L178-L200)
- [hotkey.rs:288-312](file://crates/core/src/hotkey.rs#L288-L312)

### Two-step double-tap matching (press_count == 2)
For `DoubleHotkey`:
- Take the existing `Armed` slot.
- On a match inside `window_ms` with identical pressed keys, emit a `Fire` instead of replacing the armed state.
- Otherwise store the current `at_ms` and pressed `keys` as the next expected arm and return no fire.

Two important consequences follow:
- The first press never consumes output, because the engine cannot yet know whether a second press will arrive.
- The second press consumes both its own down and its corresponding up once matched.

**Section sources**
- [engine.rs:201-224](file://crates/core/src/engine.rs#L201-L224)

### Consume finalization and fire collection
`Outcome.consume` becomes true if any rule’s `consume` bit is set for this event. That single flag is sufficient because the engine hides only the specific physical key whose down event completed a rule — not every held modifier. Downstream input code uses the boolean to decide whether to suppress the OS event.

**Section sources**
- [engine.rs:205-224](file://crates/core/src/engine.rs#L205-L224)

### State transition sequences

#### Sequence 1: typing Ctrl+Shift once triggers a match
1. `Ctrl` down enters `held`.
2. `Shift` down calls `Spec::completes`. All tokens exist in the held set minus the completing key, so the rule completes.
3. For `press_count == 1`, a `Fire` is pushed.
4. If `consume` is true, the `Shift` `Held` entry is marked hidden; otherwise it remains visible.
5. Repeated `Shift` repeats keep `consume` but do not refire.

```mermaid
sequenceDiagram
  participant BE as "InputBackend"
  participant ENG as "Engine"
  participant SPEC as "Spec"
  participant OUT as "Outcome"

  BE->>ENG: on_key(CTRL down)
  ENG->>ENG: push Held
  ENG-->>BE: Outcome{fires:[]}
  BE->>ENG: on_key(SHIFT down)
  ENG->>SPEC: completes([CTRL], SHIFT)
  SPEC-->>ENG: true
  ENG->>ENG: press_count==1 ⇒ Fire
  ENG->>ENG: optional consume → mark held.hidden
  ENG-->>OUT: Outcome{fires:[Fire], consume}
```

**Diagram sources**
- [engine.rs:162-224](file://crates/core/src/engine.rs#L162-L224)
- [hotkey.rs:288-312](file://crates/core/src/hotkey.rs#L288-L312)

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

The `Action` struct provides the program, arguments, environment, and these two behavioral switches. When the engine returns `consume: true`, the calling input loop suppresses the OS-level down and up events, preventing the application from seeing the matched key.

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
- **Matched key leaks into applications**: Confirm `consume_hotkey` is enabled and that `rule.consume` is set. Hidden releases are paired automatically by marking the held entry.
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
- **Down event**: enter held list, reset incompatible armed slots, match rules, advance or record double-tap state, optionally mark hidden.
- **Up event**: locate held entry, decide consume based on visibility flag, remove entry.
- **Stale gap**: clear held and all armed slots.
- **Disabled engine**: reset and return an empty outcome for every event.

**Section sources**
- [engine.rs:88-216](file://crates/core/src/engine.rs#L88-L216)

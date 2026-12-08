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
This document describes the rule-matching state machine that drives every hotkey decision. The core is `Engine`, which receives raw keyboard events, matches them against an ordered list of rules, tracks held modifier keys, follows the key episode of every single-shot rule, arms two-step double-tap rules within a configurable time window, resolves a lone Caps Lock press, detects stale gaps longer than `STALE_GAP_MS` (3 seconds), and produces an `Outcome` describing:
- which `Fire` records to dispatch downstream,
- whether the current key event should be hidden from applications (`consume`), and
- what the release of Caps Lock turned into (`caps`).

The engine is intentionally platform-free: it works purely on monotonically increasing timestamps supplied in each `KeyEvent`.

**Section sources**
- [engine.rs:1-197](file://crates/core/src/engine.rs#L1-L197)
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
  L --> A
  L --> R

  E -- "matches" --> H
  E -- "consumes events from" --> I
  C -- "builds Vec<Rule>" --> E
  A -- "uses Fire" --> E
  A -- "uses Action" --> C
```

**Diagram sources**
- [lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [engine.rs:8-106](file://crates/core/src/engine.rs#L8-L106)
- [hotkey.rs:190-402](file://crates/core/src/hotkey.rs#L190-L402)
- [config.rs:28-296](file://crates/core/src/config.rs#L28-L296)
- [action.rs:1-104](file://crates/core/src/action.rs#L1-L104)
- [recode.rs:30-90](file://crates/core/src/recode.rs#L30-L90)

**Section sources**
- [lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)

## Core Components

### Rule and RuleKind
A `Rule` describes one user-configured behavior. Its fields are:
- `kind`: either `Hotkey` for a single-shot combination or `DoubleHotkey` for a two-step double-tap; the third variant, `CapsLayout`, is not a config line but a synthetic rule `Config::rules()` appends when the "switch layout with Caps" checkbox is on — its source of truth is the OS toggle state, not our combination, and its decision comes from the press duration.
- `spec`: the parsed set of physical keys forming the combination.
- `press_count`: gates the matching path — `1` fires at the end of a key episode: once every key has been released and no key outside the rule's group appeared during the episode; `2` requires a second press of the same physical key within `window_ms`.
- `window_ms`: allowed gap between two taps for `press_count == 2`.
- `consume`: when true, the matched key’s down and up events are suppressed so applications never see them. This works only for the double rule: a single rule decides on release, by which time the keys have already reached applications.

`RuleKind` is converted to stable strings `"hotkey"`, `"double_hotkey"` and `"caps_layout"` for the action launcher environment variable `QEX_RULE`.

**Section sources**
- [engine.rs:8-53](file://crates/core/src/engine.rs#L8-L53)

### Outcome and Fire
`Outcome` is the contract returned by `on_key`:
- `fires`: zero or more `Fire` records describing a successful match.
- `consume`: whether this event must be removed from the OS input stream.
- `caps`: what the Caps Lock release was — `Some(CapsPress::Switch)`, `Some(CapsPress::Hold)` or `None`. The field cannot be folded into `consume`: a short tap asks for a layout change, a long one for the toggle, while in both cases the keys are hidden identically.

`Fire` carries `kind`, `spec` display string, the pressed `keys` snapshot, and `at_ms`, all of which become environment variables for the spawned action. For a single-shot rule all of these keys have already been released by the time the fire happens.

**Section sources**
- [engine.rs:55-106](file://crates/core/src/engine.rs#L55-L106)

### Engine State
- `rules`: sorted, immutable list consumed once at construction.
- `armed`: index-aligned slot per rule holding an `Option<Armed>` only while a double tap waits for its second press; the vector is sized once at construction, because its length equals the number of rules.
- `episode`: index-aligned `Episode` per rule — the state of the running key series for every single-shot rule.
- `held`: stack-like list of currently held keys plus whether their down event was hidden and whether the key is a toggle.
- `ignore_injected`: first filter applied to synthetic events.
- `last_event_ms` and `enabled`: timestamp monotonicity check and runtime pause switch.
- `muted`: a second, independent switch — "the settings window is open". The tray pause is set by a person, so closing the window must not lift it.
- `caps_hold_ms` and `caps_press`: the "long Caps press" threshold (`None` means the checkbox is off and the engine never touches Caps Lock) and the currently open, self-hidden Caps press.

Four private structures support this:
- `Armed { at_ms, keys }` — when a double-tap’s first step occurred and what keys were pressed then.
- `Episode { complete, keys, foreign, caps }` — a single-shot rule's state inside one episode: whether the rule's group fully gathered, which keys gathered it, whether a key outside the group was pressed, and whether Caps Lock was held (the last flag only explains a missed fire in the journal).
- `Held { key, hidden, toggle }` — marks the key whose down was hidden so its up can be suppressed too; `toggle` keeps a switch key out of the "hands are empty" test, and only the double rule hides anything.
- `CapsPressState { down_ms, disqualified }` — the open Caps press, when it started, and whether a foreign key spoiled it.

**Section sources**
- [engine.rs:111-197](file://crates/core/src/engine.rs#L111-L197)

## Architecture Overview
The following diagram shows how the engine integrates with the input backend, configuration loader, action launcher, and text recoding pipeline.

```mermaid
flowchart TD
  App["OS / Input Backend"] --> K["KeyEvent<br/>input::now_ms()"]
  K --> Eng["Engine::on_key"]
  Eng -->|filter injected| F1{"ignore_injected ?"}
  F1 -->|yes| Skip["return default Outcome"]
  F1 -->|no| G{"gap > STALE_GAP_MS ?"}
  G -->|yes| Reset["reset armed + episode + held + caps_press"]
  G -->|no| Enabled{"enabled && !muted ?"}
  Reset --> Enabled
  Enabled -->|no| Passthrough["passthrough, reset on every event"]
  Passthrough --> End
  Enabled -->|yes| UpCheck{"key-up event?"}
  UpCheck -->|yes| ClearHeld["drop key from held<br/>consume = hidden flag"]
  ClearHeld --> CapsUp["caps_press_at_up<br/>Switch adds a CapsLayout Fire"]
  CapsUp --> HandsEmpty{"any non-toggle key still held?"}
  HandsEmpty -->|yes| End
  HandsEmpty -->|no| EpisodeFire["single rules with a whole,<br/>unspoiled episode ⇒ Fire<br/>episodes reset"]
  EpisodeFire --> End
  UpCheck -->|no| HeldCheck{"same key already held?"}
  HeldCheck -->|repeat| ConsumeHold["preserve consume flag"]
  HeldCheck -->|new| Push["push Held{key, hidden, toggle}"]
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
  More -->|no| CapsDown["caps_press_at_down<br/>hide the Caps press if it was alone"]
  CapsDown --> ConsumeOut{"any consume ?"}
  ConsumeOut --> End(["Outcome"])
  Skip --> End
  ConsumeHold --> End
  Store --> End
```

**Diagram sources**
- [engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)
- [input.rs:10-29](file://crates/core/src/input.rs#L10-L29)

## Detailed Component Analysis

### Event filtering and staleness reset
`on_key` begins with three cheap guards:
1. If `ignore_injected` is true and the event has `injected`, return an empty `Outcome` without touching state.
2. If the elapsed time since `last_event_ms` exceeds `STALE_GAP_MS`, call `reset()`: clear `held`, fill every `armed` slot with `None`, return every `episode` to its default and forget an open Caps press — all before recording `last_event_ms`.
3. If `enabled` is false or `muted` is set, reset on every event and return an empty `Outcome`; this keeps the engine silent while paused from the tray icon and while the settings window is open.

The staleness check prevents a modifier pressed across long delays — such as a UAC prompt outside the hook — from being remembered as still held.

**Section sources**
- [engine.rs:279-295](file://crates/core/src/engine.rs#L279-L295)
- [engine.rs:547-558](file://crates/core/src/engine.rs#L547-L558)
- [engine.rs:105-108](file://crates/core/src/engine.rs#L105-L108)

### Release handling and auto-repeat suppression
For key-up events the engine:
- Notes whether the held instance of the same physical key was marked hidden, and removes the key from the held list.
- Resolves an open Caps press through `caps_press_at_up`: a short tap gives `CapsPress::Switch` and its `CapsLayout` fire, a long or spoiled one gives `CapsPress::Hold`; the release is hidden in both cases because the press was hidden. Releasing any other key marks that Caps press as disqualified instead.
- Checks whether any non-toggle key is left in `held` — a Caps tap must not end the series of a combination. If the hands are empty, the episode of single-shot rules has ended: rules whose group fully gathered and was never spoiled by a foreign key fire, and every single-shot episode is reset.
- Returns that `consume` together with the fires collected above.

Before rule matching, if the incoming down event shares a key with an existing held entry, it is treated as an OS auto-repeat. Only the previously decided consume status is propagated; no armed slot advances and no fire is recorded. This is essential: auto-repeats must not count as a second tap for double-hotkey rules. A held Caps Lock with an open press takes the same shortcut just before it, so its timer is never restarted.

**Section sources**
- [engine.rs:298-379](file://crates/core/src/engine.rs#L298-L379)
- [engine.rs:524-545](file://crates/core/src/engine.rs#L524-L545)

### Foreign key resets double-tap armed slots
After pushing a new held key, any rule whose `Spec::accepts(key)` is false has its armed slot cleared. This implements the invariant that “any unrelated key interrupts a double-tap progression.” Consequently, pressing another character while waiting for a second shift tap invalidates that rule’s wait. For single-shot rules the same key does more damage: it sets `foreign`, which disqualifies the episode until every key is released. Caps Lock is the exception — it is a switch, not a member of the chord, so it only sets `caps`.

**Section sources**
- [engine.rs:381-434](file://crates/core/src/engine.rs#L381-L434)
- [engine.rs:473-480](file://crates/core/src/engine.rs#L473-L480)

### Single-shot matching (press_count == 1)
A single-shot rule never fires on a press, and `Spec::completes` is not part of its path — that helper is only consulted by the double rules. Instead the engine tracks an “episode”: from the first press of any key until no key is held at all. Inside an episode each rule keeps an `Episode`: `keys` collects the group's physical keys (the same group typed with other hands is a different value), `complete` records that the group fully gathered without foreign keys, and `foreign` records that a key outside the group was pressed.

The decision happens on the key-up event after which the held set became empty: a `Fire` is created only if `complete` is true and `foreign` is false, and the episode is cleared right there, so one series yields at most one fire per rule. A foreign key (an arrow, a letter, an extra modifier) irreversibly disqualifies the episode until its end, so “Ctrl+Shift+arrow” stays entirely the editor's system word-selection combo, while simply pressing and releasing “Ctrl+Shift” does trigger the recode. Release order does not matter: releasing the arrow first still leaves the episode spoiled.

Because the decision arrives after the keys have already reached applications, `consume` cannot physically hide a single-shot rule's presses; `Held.hidden` remains a double-rule mechanism. The `single_rule_hides_nothing` test pins this down as a contract, not an accident.

**Section sources**
- [engine.rs:124-141](file://crates/core/src/engine.rs#L124-L141)
- [engine.rs:336-357](file://crates/core/src/engine.rs#L336-L357)
- [engine.rs:387-419](file://crates/core/src/engine.rs#L387-L419)
- [engine.rs:779-795](file://crates/core/src/engine.rs#L779-L795)

### Two-step double-tap matching (press_count == 2)
For `DoubleHotkey`, matching still closes on the press; the loop skips every rule with `press_count == 1`:
- Take the existing `Armed` slot.
- On a match inside `window_ms` with identical pressed keys, emit a `Fire` instead of replacing the armed state.
- Otherwise store the current `at_ms` and pressed `keys` as the next expected arm and return no fire.

Two important consequences follow:
- The first press never consumes output, because the engine cannot yet know whether a second press will arrive.
- The second press consumes both its own down and its corresponding up once matched.

**Section sources**
- [engine.rs:427-472](file://crates/core/src/engine.rs#L427-L472)

### Consume finalization and fire collection
`Outcome.consume` becomes true if any rule’s `consume` bit is set for this event. That single flag is sufficient because the engine hides only the specific physical key whose down event completed a double rule — not every held modifier. Single-shot rules never raise `consume`: their decision comes on release. A hidden Caps Lock press raises the flag too, and `Outcome.caps` then says whether the worker thread should switch the layout or restore the toggle. Downstream input code uses the boolean to decide whether to suppress the OS event.

**Section sources**
- [engine.rs:463-480](file://crates/core/src/engine.rs#L463-L480)
- [engine.rs:298-335](file://crates/core/src/engine.rs#L298-L335)

### State transition sequences

#### Sequence 1: typing Ctrl+Shift once triggers a match on release
1. `Ctrl` down enters `held`; the episode records the group's first key.
2. `Shift` down gathers the group: `complete` becomes true, but nothing fires — the episode is still running.
3. `Shift` up: `Ctrl` is still in `held` — no fire.
4. `Ctrl` up: no non-toggle key is left, the episode ended clean — a `Fire` is pushed and the episode resets.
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
  ENG->>ENG: a non-toggle key is held ⇒ episode continues
  ENG-->>BE: Outcome{fires:[]}
  BE->>ENG: on_key(CTRL up)
  ENG->>ENG: nothing held && complete && !foreign ⇒ Fire
  ENG-->>OUT: Outcome{fires:[Fire], consume:false, caps:None}
```

**Diagram sources**
- [engine.rs:381-419](file://crates/core/src/engine.rs#L381-L419)
- [engine.rs:298-357](file://crates/core/src/engine.rs#L298-L357)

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
- [engine.rs:439-459](file://crates/core/src/engine.rs#L439-L459)

#### Sequence 3: past STALE_GAP_MS behaviour
A delay longer than `STALE_GAP_MS` calls `reset()`: `held` is cleared, every `armed` slot becomes `None`, every `episode` returns to its default, and an open Caps press is forgotten. A modifier held through that gap is released from `held`, so a later completion cannot succeed until the missing key arrives again. Subsequent events after the gap start fresh without carrying over previous partial states.

**Section sources**
- [engine.rs:282-287](file://crates/core/src/engine.rs#L282-L287)
- [engine.rs:547-558](file://crates/core/src/engine.rs#L547-L558)

#### Sequence 4: releasing a held key early
On key-up, the engine searches `held` for the same physical key. If it was hidden, `consume` becomes true for the release. The entry is then removed, so the next press of the same key re-enters normal rule matching rather than being mistaken for a repeat. Releasing a non-Caps key while a hidden Caps press is still open marks that press disqualified, so its own release resolves as `CapsPress::Hold` instead of a layout switch.

**Section sources**
- [engine.rs:298-335](file://crates/core/src/engine.rs#L298-L335)

### Post-match behaviour controlled by Config and Action
Configuration sets policy before the engine runs:
- `consume_hotkey` controls default consumption behavior for loaded rules — the bit lands on single-shot rules too, they just cannot act on it.
- `ignore_injected` determines whether synthetic events bypass matching entirely.
- `double_press_window_ms` supplies the timing gate for double-tap mode.

The `Action` struct carries the program, the arguments and the environment; the two behavioral switches above live on `Config` itself, not on `Action`. When the engine returns `consume: true`, the calling input loop suppresses the OS-level down and up events, preventing the application from seeing the matched key. Only the double rule and a Caps press can do this: a single rule fires on release, when the hiding decision can no longer be made.

**Section sources**
- [config.rs:28-124](file://crates/core/src/config.rs#L28-L124)
- [engine.rs:165-197](file://crates/core/src/engine.rs#L165-L197)

## Dependency Analysis

```mermaid
graph LR
  Engine["engine.rs<br/>Engine, Rule, Fire, Outcome"]
  Hotkey["hotkey.rs<br/>Spec, PhysicalKey, Token"]
  Config["config.rs<br/>Config, Action"]
  Input["input.rs<br/>KeyEvent, InputBackend"]
  Action["action.rs<br/>resolve, describe, run"]
  Recode["recode.rs<br/>recode"]
  Clipboard["clipboard.rs<br/>recode_selection"]
  Lib["lib.rs<br/>public surface"]

  Lib --> Engine
  Lib --> Clipboard
  Engine --> Hotkey
  Engine --> Input
  Config --> Engine
  Config --> Hotkey
  Action --> Config
  Action --> Engine
  Clipboard --> Recode
```

**Diagram sources**
- [lib.rs:1-23](file://crates/core/src/lib.rs#L1-L23)
- [engine.rs:8-106](file://crates/core/src/engine.rs#L8-L106)
- [action.rs:1-104](file://crates/core/src/action.rs#L1-L104)

### Contract between Engine and Action launcher
Every `Fire` provides four pieces of data passed into the child process environment:
- `QEX_RULE`: human-friendly kind.
- `QEX_SPEC`: canonical display form of the specification.
- `QEX_KEYS`: joined physical key names.
- `QEX_AT_MS`: monotonically increasing timestamp.

The launcher resolves the configured executable relative to the config directory or binary directory, defaults the working directory to the config location, and spawns the process with null standard streams.

**Section sources**
- [action.rs:69-104](file://crates/core/src/action.rs#L69-L104)
- [engine.rs:55-75](file://crates/core/src/engine.rs#L55-L75)

### Text remapping via recode.rs
Text remapping is separate from hotkey matching but part of the action pipeline. The recoder maps individual characters using a static table keyed by Windows Virtual-Key codes rather than displayed characters, so ambiguity is minimized and uppercase/lowercase is preserved. Ambiguous punctuation pairs are deliberately excluded and exposed through `skipped()` so tests assert documented no-op behavior. The engine itself does not call recode; the surrounding clipboard/pipeline applies remapping after actions consume the relevant selection or last word.

**Section sources**
- [recode.rs:30-90](file://crates/core/src/recode.rs#L30-L90)
- [recode.rs:127-199](file://crates/core/src/recode.rs#L127-L199)

## Performance Considerations
Each `on_key` invocation performs:
- Constant-time stale-gap comparison.
- Up to `O(held)` search for an equal physical key, plus the same scan for "is anything but a toggle still held".
- One linear pass over `rules` updating the single-shot episodes, where each rule calls `Spec::accepts` and checks the gathered group against `held`, and a second pass over the double rules, which additionally calls `Spec::completes`. With the maximum token limit, these scans are small and fixed-capacity.
- On armed double-tap rules, `Spec::same_keys` compares the full pressed array element-wise using ordinal equality of `PhysicalKey`.

Overall cost is approximately `O(rules × held_keys)`, where every rule owns one armed slot and one episode slot, and the `press_count` test skips the irrelevant half. Both arrays are allocated once during construction, because their length equals the number of rules, so the hot path does no repeated allocation. Time complexity per event is dominated by constant-factor scans over a bounded token set rather than by arbitrary collections, making the engine suitable for high-frequency key events.

**Section sources**
- [engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)
- [hotkey.rs:361-384](file://crates/core/src/hotkey.rs#L361-L384)

## Troubleshooting Guide
- **Double-tap never fires**: Check that the second press falls within `double_press_window_ms` and that the pressed key set matches exactly, including left/right side.
- **Auto-repeat counts as a second tap**: Verify that the platform backend sends separate auto-repeat down events; the engine treats repeats differently by rejecting duplicates in `held` before rule scanning.
- **Matched key leaks into applications**: Confirm `consume_hotkey` is enabled and that `rule.consume` is set. Hidden releases are paired automatically by marking the held entry. Do not expect hiding from a single-shot rule: it decides on release and never hides presses at all.
- **Single hotkey fires late or not at all**: A single-shot rule waits until nothing but toggles is held, so a key still under a finger delays it, and any key outside the group during the episode cancels it outright until everything is released.
- **Long pause causes stale modifiers**: Delays beyond `STALE_GAP_MS` intentionally reset state, which is required when the system blocks the hook between applications.
- **Paused engine appears alive**: While paused, the engine resets on every event, so no fire or consume occurs. Rules resume only after `set_enabled(true)` and fresh key presses. The settings window mutes independently through `set_muted`, and closing it must not lift a tray pause.

**Section sources**
- [engine.rs:249-295](file://crates/core/src/engine.rs#L249-L295)
- [engine.rs:336-472](file://crates/core/src/engine.rs#L336-L472)

## Conclusion
The engine cleanly separates three concerns: parsing and completeness checking live in `hotkey.rs`; rule loading and policy live in `config.rs`; and the event-driven state machine lives in `engine.rs`. It achieves low-latency decisions with predictable bounds by using a fixed-length rule list, index-aligned armed and episode arrays allocated once at construction, cheap ordinal comparisons for physical keys, and conservative state clearing across stale gaps. The `Outcome { fires, consume, caps }` contract gives downstream code precise control over action spawning, input suppression, and the Caps Lock verdict.

[No sources needed since this section summarizes without analyzing specific files]

## Appendices

### Key lifecycle summary
- **Down event**: enter held list, update the single-shot rule's episode (gather the group or spoil it with a foreign key), reset incompatible armed slots, advance or record double-tap state, optionally mark hidden — the last step belongs to the double rule and to a lone Caps press only.
- **Up event**: locate held entry, decide consume based on visibility flag, resolve an open Caps press, remove entry; if no non-toggle key is left, fire single-shot rules with a whole unspoiled episode and reset the episodes.
- **Stale gap**: clear held, all armed slots, all episode states and the open Caps press.
- **Disabled engine**: reset and return an empty outcome for every event.

**Section sources**
- [engine.rs:278-482](file://crates/core/src/engine.rs#L278-L482)

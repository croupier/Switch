# Synthetic Input Injection

<cite>
**Referenced Files in This Document**
- [inject.rs](file://crates/win/src/inject.rs)
- [vk.rs](file://crates/win/src/vk.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [hook.rs](file://crates/win/src/hook.rs)
- [hotkey.rs](file://crates/core/src/hotkey.rs)
- [input.rs](file://crates/core/src/input.rs)
- [recode.rs](file://crates/core/src/recode.rs)
- [stub_main.rs](file://crates/stub/src/main.rs)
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
This document describes the synthetic input subsystem implemented in `crates/win/src/inject.rs`. It is the write-side counterpart to the read-side keyboard hook (`crates/win/src/hook.rs`). The module comment states its purpose clearly: synthetic input via `SendInput` exists for (1) self-testing the hook and (2) recoding a highlighted text selection back into the system clipboard context.

The subsystem exposes two public capabilities:
- Press or release physical keys through the operating system using `SendInput`.
- Poll whether the requested keys are still physically held by the user, and force-release them if they are.

## Project Structure
The synthetic input layer lives under `crates/win/src/` and is re-exported through `crates/win/src/lib.rs`, which wires `WindowsBackend::inject` to `inject::send_keys`. The data model for a physical key (`PhysicalKey`) is defined in `crates/core/src/hotkey.rs`, the error type (`BackendError`) in `crates/core/src/input.rs`, and the Virtual-Key mapping helpers live in `crates/win/src/vk.rs`. The consumer that validates end-to-end keystroke delivery is `crates/stub/src/main.rs`.

```mermaid
graph TB
    subgraph "crates/win"
        WLIB["win/lib.rs"]
        INJECT["win/inject.rs"]
        VK["win/vk.rs"]
        HOOK["win/hook.rs"]
    end
    subgraph "crates/core"
        HOTKEY["core/hotkey.rs"]
        INPUT["core/input.rs"]
        CLIP["core/clipboard.rs"]
    end
    subgraph "crates/stub"
        STUB["stub/main.rs"]
    end
    WLIB --> INJECT
    INJECT --> VK
    INJECT --> HOTKEY
    INJECT --> INPUT
    HOOK --> HOTKEY
    HOOK --> INPUT
    CLIP --> RECODE["core/recode.rs"]
    STUB --> JOURNAL["core/journal.rs"]
```

**Diagram sources**
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [hotkey.rs:239-283](file://crates/core/src/hotkey.rs#L239-L283)
- [input.rs:1-59](file://crates/core/src/input.rs#L1-L59)

**Section sources**
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)

## Core Components
The synthetic input subsystem is small but precise. Its surface consists of:

| Function | Signature Summary | Responsibility |
|---|---|---|
| `send_keys` | `(keys: &[PhysicalKey], down: bool) -> Result<(), BackendError>` | Build `KEYBDINPUT` structures and dispatch them through `SendInput`. |
| `wait_for_release` | `(keys: &[PhysicalKey], timeout: Duration) -> Vec<PhysicalKey>` | Busy-poll until all requested keys are physically released; returns any still-held keys. |
| `held_keys` | `(keys: &[PhysicalKey]) -> Vec<PhysicalKey>` | Filter helper reading `GetAsyncKeyState`; documents the hidden-key invariant. |
| `force_release` | `(keys: &[PhysicalKey]) -> Result<Vec<String>, BackendError>` | Synthesise key-up for every still-held key and return their displayed names. |

All four functions share a single invariant: **callers own releasing held modifiers afterwards**. If `wait_for_release` returns a non-empty list, the caller must call `force_release`, otherwise those modifiers will contaminate subsequent synthetic keystrokes.

**Section sources**
- [inject.rs:17-108](file://crates/win/src/inject.rs#L17-L108)

## Architecture Overview
The injection flow connects the high-level backend abstraction to raw Win32 API calls, while remaining orthogonal to the read-side hook.

```mermaid
sequenceDiagram
    participant Caller as "Caller (self-test / recode)"
    participant WBackend as "WindowsBackend"
    participant Inject as "inject::send_keys"
    participant VK as "vk::encode"
    participant Win32 as "Win32 SendInput"
    Caller->>WBackend: inject(keys, down)
    WBackend->>Inject: send_keys(keys, down)
    loop per key
        Inject->>VK: encode(key)
        VK-->>Inject: (vk_code, extended)
        Inject->>Win32: MapVirtualKeyW(vk_code, MAPVK_VK_TO_VSC)
    end
    Inject->>Win32: SendInput(inputs)
    alt accepted count mismatch
        Inject-->>Caller: BackendError::Inject(...)
    else ok
        Inject-->>Caller: Ok(())
    end
```

**Diagram sources**
- [lib.rs (WindowsBackend):37-45](file://crates/win/src/lib.rs#L37-L45)
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)
- [vk.rs (encode):101-136](file://crates/win/src/vk.rs#L101-L136)

## Detailed Component Analysis

### `send_keys()` — building and dispatching `SendInput`
`send_keys` implements the complete press/release path:

1. Allocates an `inputs` buffer sized to `keys.len()`.
2. For each `PhysicalKey`, calls `vk::encode`, obtaining `(vk_code, extended)`. On failure it returns `BackendError::UnknownKey(key.display())`.
3. Computes `scan` via `MapVirtualKeyW(vk_code, MAPVK_VK_TO_VSC)`, cast to `u16`.
4. Constructs a default `KEYBD_EVENT_FLAGS`:
   - sets `KEYEVENTF_EXTENDEDKEY` when the key is marked extended,
   - sets `KEYEVENTF_KEYUP` when `down == false`.
5. Pushes an `INPUT { type: INPUT_KEYBOARD, ki: KEYBDINPUT {...} }` entry with `wVk`, `wScan`, `dwFlags`, zeroed `time` and `dwExtraInfo`.
6. Calls `SendInput(&inputs, size_of::<INPUT>() as i32)` and asserts the returned count equals `inputs.len()`; on mismatch returns `BackendError::Inject(format!(...))` recording both the accepted count and the expected count.

The function's contract to callers: successful return means exactly `keys.len()` synthetic events were queued. Because `SendInput` can truncate a batch, the length assertion is the only safety net — it converts a partial success into a hard error rather than silently ignoring missing entries.

```mermaid
flowchart TD
    Start(["send_keys(entry)"]) --> Loop{"For each PhysicalKey"}
    Loop --> Encode["vk::encode(key)"]
    Encode --> OkEnc{"Mapped?"}
    OkEnc -->|No| ErrUnknown["Err BackendError::UnknownKey(display)"]
    OkEnc -->|Yes| Scan["MapVirtualKeyW(vk_code, MAPVK_VK_TO_VSC)"]
    Scan --> Flags["Build flags:<br/>extended? EXTENDEDKEY : no<br/>down==false? KEYUP : no"]
    Flags --> Push["Push INPUT{INPUT_KEYBOARD, ki}"]
    Push --> More{"More keys?"}
    More -->|Yes| Loop
    More -->|No| Call["SendInput(inputs)"]
    Call --> Count{"sent == inputs.len()?"}
    Count -->|No| ErrInject["Err BackendError::Inject(...)"]
    Count -->|Yes| Ok(["Ok(())"])
```

**Diagram sources**
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)
- [vk.rs (encode):101-136](file://crates/win/src/vk.rs#L101-L136)

**Section sources**
- [inject.rs:17-51](file://crates/win/src/inject.rs#L17-L51)

### `wait_for_release()` — busy-wait polling
`wait_for_release` computes `deadline = Instant::now() + timeout` and enters a busy-wait loop that polls `held_keys(keys)`. Between iterations it sleeps `Duration::from_millis(10)`. It returns whichever requested keys are still physically held after the deadline, or an empty vector if everything was released early.

The documented intent is the crucial behavioral guarantee: when a hotkey fires while the modifier is still under the finger, the target window may read `Ctrl+Shift+C` (open menu) instead of `Ctrl+C`. Therefore the implementation checks exactly the codes of the keys that fired, so a hotkey built from `LCtrl+RCtrl` waits for right Ctrl separately from left Ctrl. Returning the remainder lets the caller decide whether to force-release.

```mermaid
flowchart TD
    Entry(["wait_for_release(keys, timeout)"]) --> Deadline["deadline = now + timeout"]
    Deadline --> Poll["held = held_keys(keys)"]
    Poll --> Empty{"held.empty OR now >= deadline?"}
    Empty -->|Yes| ReturnHeld(["Return held"])
    Empty -->|No| Sleep["sleep 10ms"]
    Sleep --> Poll
```

**Diagram sources**
- [inject.rs:61-70](file://crates/win/src/inject.rs#L61-L70)

**Section sources**
- [inject.rs:61-70](file://crates/win/src/inject.rs#L61-L70)

### `held_keys()` — filtering helper over `GetAsyncKeyState`
`held_keys` is a filtering helper that reads `GetAsyncKeyState(code)` for each key, interprets the high bit (`0x8000`) as pressed-at-the-moment-of-call, and returns only keys whose press actually reached the system.

Two design decisions are worth emphasizing:

- **Invariant about hidden keystrokes.** Keystrokes hidden by our own hook (`Control::Consume`) do NOT appear here, and that is intentional — we only want to release exactly what could contaminate a subsequent synthetic `Ctrl+C`. A consumed key never leaked to the system, so nothing needs releasing.
- **The `unsafe` block scope.** It exists only around the read-only `GetAsyncKeyState` call, because that is the only direct Windows API access and it performs no mutation.

```mermaid
flowchart TD
    Entry(["held_keys(keys)"]) --> Iterate{"For each key"}
    Iterate --> Enc["vk::encode(key)"]
    Enc --> Has{"Mapped?"}
    Has -->|No| Skip["skip"]
    Has -->|Yes| Get["GetAsyncKeyState(code)"]
    Get HighBit{"high bit 0x8000 set?"}
    HighBit -->|Yes| Keep["keep key"]
    HighBit -->|No| Skip
    Keep --> More{"More keys?"}
    Skip --> More
    More -->|Yes| Iterate
    More -->|No| Collect(["collect filtered Vec"])
```

**Diagram sources**
- [inject.rs:78-87](file://crates/win/src/inject.rs#L78-L87)
- [vk.rs (encode):101-136](file://crates/win/src/vk.rs#L101-L136)

**Section sources**
- [inject.rs:78-87](file://crates/win/src/inject.rs#L78-L87)

### `force_release()` — safe cleanup of lingering modifiers
`force_release` implements the documented cleanup contract:

1. Calls `held_keys(keys)` to discover what is still physically held.
2. If nothing is held, returns `Ok(Vec::new())` immediately — no superfluous key-ups.
3. Otherwise invokes `send_keys(&held, false)` to synthesise key-up for every still-held physical key.
4. Returns the list of displayed names of actually released keys — intended for journaling.

Documented side-effect and consequence: when a finger finally releases the key naturally, the application receives a second key-up for an already-released key. Windows treats such a duplicate key-up as a no-op, whereas our own engine core sees the genuine (non-synthetic) up-stroke and simply removes the key from its list of held keys. Empirical validation cited in the source comments notes that checking `target/release/switch.log` dated 2026-12-05 showed five triggers reporting "still held LShift by timeout" with zero successes among them, versus six out of seven successes among those released in time — demonstrating that the forced release path materially improves reliability.

```mermaid
flowchart TD
    Entry(["force_release(keys)"]) --> Held["held = held_keys(keys)"]
    Held --> Any{"held is empty?"}
    Any -->|Yes| RetEmpty(["Ok([])"])
    Any -->|No| Up["send_keys(&held, false)"]
    Up --> OkUp{"success?"}
    OkUp -->|No| Err["Err BackendError from send_keys"]
    OkUp -->|Yes| Names["mapped to key.display()"]
    Names --> RetNames(["Ok(names)"])
```

**Diagram sources**
- [inject.rs:101-108](file://crates/win/src/inject.rs#L101-L108)

**Section sources**
- [inject.rs:101-108](file://crates/win/src/inject.rs#L101-L108)

### Data Model: `PhysicalKey`, `Side`, and display names
The synthetic input subsystem models a physical key as `PhysicalKey { id: KeyId, side: Side }`. Display names are produced by `PhysicalKey::display`, which prefixes `L` or `R` based on `Side::Left`/`Side::Right` and leaves `Side::Any` blank, then appends `KeyId::name()`. Named keys map to canonical labels such as `Space`, `Enter`, `Esc`, `Backspace`, `Del`, `Ins`, `Home`, `End`, `PgUp`, `PgDn`, `Up`, `Down`, `Left`, `Right`, `-`, `=`, `[`, `]`, `\`, `;`, `'`, `,`, `.`, `/`, `` ` ``, `CapsLock`, `PrtSc`, `Apps`, and `NumEnter`.

This matters for diagnostics: `BackendError::UnknownKey(key.display())` and `force_release`'s returned names both derive from these exact strings, ensuring log lines remain parseable across restarts.

```mermaid
classDiagram
    class PhysicalKey {
        +KeyId id
        +Side side
        +display() String
    }
    class KeyId {
        <<enum>>
        +name() String
        +is_modifier() bool
    }
    class Side {
        <<enum>>
        Left
        Right
        Any
    }
    class Token {
        +KeyId id
        +Side side
        +matches(key) bool
        +display() String
    }
    PhysicalKey --> KeyId : "contains"
    PhysicalKey --> Side : "has"
    Token --> KeyId : "references"
    Token --> Side : "has"
```

**Diagram sources**
- [hotkey.rs:239-283](file://crates/core/src/hotkey.rs#L239-L283)
- [hotkey.rs (KeyId):53-82](file://crates/core/src/hotkey.rs#L53-L82)

**Section sources**
- [hotkey.rs:239-263](file://crates/core/src/hotkey.rs#L239-L263)
- [hotkey.rs (NamedKey):200-235](file://crates/core/src/hotkey.rs#L200-L235)

### Hook integration: `Control::Consume` and the hidden-key invariant
The read-side hook translates raw `KBDLLHOOKSTRUCT` events into `KeyEvent` values and routes them to the handler. When the handler returns `Control::Consume`, the hook returns `LRESULT(1)` to hide the event from the system. This is why `held_keys` does not see consumed keystrokes — there is nothing at the system level to observe.

```mermaid
flowchart TD
    HW["Win32 WH_KEYBOARD_LL"] --> Proc["hook_proc"]
    Proc --> Decode["vk::decode(vkCode, LLKHF_EXTENDED)"]
    Decode --> Build["KeyEvent{key, down, injected, at_ms}"]
    Build --> Dispatch["dispatch -> handler(event)"]
    Dispatch --> Branch{"Control::Consume?"}
    Branch -->|Yes| Hide["return LRESULT(1)"]
    Branch -->|No| Next["CallNextHookEx(...)"]
```

**Diagram sources**
- [hook.rs (hook_proc):182-206](file://crates/win/src/hook.rs#L182-L206)

**Section sources**
- [hook.rs (hook_proc):182-206](file://crates/win/src/hook.rs#L182-L206)

### Consumer verification: stub
`crates/stub/src/main.rs` is the consumer that verifies the resulting keystroke arrived in a target process. It writes a line containing timestamp, pid, rule, spec, keys, and note either to stdout or to a file given via `--log`. In this project, the synthetic input path feeds the same channel of environment variables that the stub consumes, so the presence of a stub log line confirms the synthetic `Ctrl+C` reached the target process.

**Section sources**
- [stub_main.rs (main):11-57](file://crates/stub/src/main.rs#L11-L57)

## Dependency Analysis
The synthetic input layer depends on three core abstractions and one platform mapping module.

```mermaid
graph LR
    Inject["inject.rs"] --> VKMod["vk.rs"]
    Inject --> Hotkey["hotkey.rs (PhysicalKey)"]
    Inject --> Input["input.rs (BackendError)"]
    Inject --> Win32["Win32 UI.Input"]
    WLib["win/lib.rs"] --> Inject
    Clip["core/clipboard.rs"] --> Recode
    Stub["stub/main.rs"] --> Journal["core/journal.rs"]
```

**Diagram sources**
- [inject.rs:1-15](file://crates/win/src/inject.rs#L1-L15)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)
- [clipboard.rs (recode_selection):276-380](file://crates/core/src/clipboard.rs#L276-L380)

**Section sources**
- [inject.rs:1-15](file://crates/win/src/inject.rs#L1-L15)
- [lib.rs:1-54](file://crates/win/src/lib.rs#L1-L54)

## Performance Considerations
- `send_keys` builds an iterator-free loop and pre-allocates the `inputs` buffer to `keys.len()`, avoiding reallocations during the hot path.
- `wait_for_release` uses a fixed 10 ms sleep between polls, trading a small amount of latency for CPU efficiency. The busy-poll model keeps the thread simple and avoids synchronization primitives; it is bounded strictly by `timeout`.
- `held_keys` short-circuits keys that fail `vk::encode`, so unmappable keys never reach the unsafe `GetAsyncKeyState` call.
- `force_release` short-circuits when nothing is held, preventing unnecessary `SendInput` batches and redundant key-ups.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide
Common failures and how to diagnose them.

| Failure | Symptom | Root cause | Resolution |
|---|---|---|---|
| `BackendError::Inject` mismatch | Error containing accepted count vs. expected count. | `SendInput` truncated the batch — often due to rapid successive calls or anti-cheat drivers intercepting injection. | Reduce call frequency, coalesce multiple keys per batch, and check the returned counts. Investigate third-party security software. |
| `BackendError::UnknownKey` | Error naming a specific physical key. | An invalid or unmappable `PhysicalKey` value; `vk::encode` returned `None`. | Verify the key originates from a valid config spec. Confirm `PhysicalKey` display names round-trip through `Spec::parse`. |
| Timeout remaining non-empty | `wait_for_release` returns a non-empty list. | The user never released the modifier. | Call `force_release(keys)` unconditionally; it safely handles the empty case. |
| Extra key-ups after natural release | Application ignores a spurious key-up. | `force_release` emits synthetic key-ups; Windows treats duplicates as a no-op, but our own engine core still removes the key from its list of held keys. This is the documented, harmless side-effect. | No fix required; treat extra key-ups as a known artifact. |
| Stale held-state artifacts | Unexpected `Ctrl+Shift+C` (open menu) instead of pure `Ctrl+C`. | Modifier held from a previous trigger leaked into the next synthetic `Ctrl+C`. | Always wait for release before recoding, then force-release. Check `target/release/switch.log` dated 2026-12-05: five triggers reporting "still held LShift by timeout" had zero successes, versus six out of seven among those released in time. |

**Section sources**
- [inject.rs:17-108](file://crates/win/src/inject.rs#L17-L108)

## Conclusion
The synthetic input subsystem in `inject.rs` provides a narrow, well-contractual interface for pressing and releasing physical keys and for safely cleaning up leftover modifiers. Its correctness hinges on two guarantees:

1. `send_keys` refuses partial acceptance, returning `BackendError::Inject` with both accepted and expected counts.
2. The caller owns releasing held modifiers; `wait_for_release` reports the remainder and `force_release` performs the actual cleanup, documenting the duplicate key-up side-effect and grounding its necessity in empirical log data.

Together with `vk::encode` for Virtual-Key resolution and `hook.rs` for the hidden-key invariant, these pieces form a coherent write-side path that complements the read-side hook and enables reliable recoding of highlighted text selections.

[No sources needed since this section summarizes without analyzing specific files]

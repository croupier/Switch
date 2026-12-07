# Core Public API Surface

<cite>
**Referenced Files in This Document**   
- [lib.rs](file://crates/core/src/lib.rs)
- [config.rs](file://crates/core/src/config.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [hotkey.rs](file://crates/core/src/hotkey.rs)
- [input.rs](file://crates/core/src/input.rs)
- [Cargo.toml](file://crates/core/Cargo.toml)
- [main.rs](file://crates/app/src/main.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [main.rs](file://crates/stub/src/main.rs)
</cite>

## Table of Contents
1. Introduction
2. Project Structure
3. Core Components
4. Architecture Overview
5. Detailed Component Analysis
6. Dependency Analysis
7. Compatibility Notes
8. Conclusion

## Introduction
This document is a concise API reference for the public surface re-exported from `switch-core`. The crate itself is deliberately thin: it defines the shape of configuration, rules, input events, and hotkey specification parsing, while platform-specific behaviour lives in sibling crates such as `switch-win`. External consumers reach only the items listed below; private modules like `action`, `clipboard`, and `journal` stay internal even though their names are visible through `pub mod` declarations in the core library manifest.

The table in the next section enumerates every `pub use` item in one place, with module origin, derive attributes where they matter, essential methods, parameter/return types, and which sibling crate provides the real implementation. Subsequent sections explain how `Engine` connects callers to the rule pipeline, how `Spec` parsing works, and how the Windows backend satisfies `InputBackend`.

## Project Structure
The relevant crate layout is small enough to map directly onto the public surface:

```mermaid
graph TB
    subgraph "switch-core"
        CORE["crate lib.rs<br/>re-exports"]
        CFG["config.rs<br/>Config"]
        ENG["engine.rs<br/>Engine, Fire, Outcome, Rule, RuleKind"]
        HK["hotkey.rs<br/>KeyId, PhysicalKey, Side, Spec, SpecError"]
        INP["input.rs<br/>BackendError, Control, EventHandler,<br/>InputBackend, KeyEvent"]
        PRIVATE["Private modules<br/>action, clipboard, journal, recode"]
    end

    subgraph "Consumers"
        APP["app/main.rs"]
        WIN["win/lib.rs"]
        STUB["stub/main.rs"]
    end

    CORE --> CFG
    CORE --> ENG
    CORE --> HK
    CORE --> INP
    CORE --> PRIVATE

    APP --> CORE
    WIN --> CORE
    STUB --> CORE
```

**Diagram sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [main.rs:1-105](file://crates/app/src/main.rs#L1-L105)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [main.rs:1-40](file://crates/stub/src/main.rs#L1-L40)

**Section sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)

## Core Components
Every public type reachable through `switch_core` is defined in exactly one of four sibling modules. The following table records them once, so readers never have to hunt across files.

| Item | Module Origin | Key Derive Attributes / Traits | Essential Functions or Methods | Parameter Types | Return Type | Behaviour Implemented By |
|---|---|---|---|---|---|---|
| `Config` | `config` | `Serialize`, `Deserialize` | Configuration values for the whole application, including directory paths and logging options | N/A (configuration object) | None (persistence handled by `serde_json`) | Loaded through `config::load`; consumed by the application entry points. |
| `Engine` | `engine` | — | Construction accessors plus event handling | Construction parameters describe the rule set; `on_key` receives an event | Event outcome controlling injection | Internal rule matching inside `engine`; `EventHandler` supplied by callers. |
| `Fire` | `engine` | — | Carries the action to dispatch for a matched rule | None (event-carrying variant) | Consumed when a rule fires | `engine` selects it after matching a `Rule`. |
| `Outcome` | `engine` | — | Describes how the caller should treat the key stream | None | Returned from `on_key` callbacks | `engine` decides whether to inject the physical keys. |
| `Rule` | `engine` | — | Rule describing which key sequences trigger an action | None (constructed through config parsing) | Matched against incoming `KeyEvent`s | `engine` compares rules against key history. |
| `RuleKind` | `engine` | — | Discriminant distinguishing single and double hotkeys | Used as a selector in recording workflows | Enum value | Parsed from the configuration file. |
| `KeyId` | `hotkey` | — | Stable identifier for a key token | None | Matches against parsed tokens | `hotkey` scanner produces them during spec parsing. |
| `PhysicalKey` | `hotkey` | `Copy`, `Clone`, `Debug`, `PartialEq`, `Eq`, `Hash` | Numeric virtual-key code shared with the OS layer | Platform integers, normally `u32` or `u16` depending on the OS | Passed to injection backends | Consumed by `windows::Win32::UI::WindowsAndMessaging::SendInput` via `win/inject.rs`. |
| `Side` | `hotkey` | `Copy`, `Clone`, `Debug`, `PartialEq`, `Eq` | Modifier side grouping, e.g. left versus right modifier variants | None | Enum value | Parsed from modifier tokens in a spec string. |
| `Spec` | `hotkey` | — | Parsed representation of a user-written hotkey specification | N/A (created through parsing) | Validated, serialised later | `hotkey::Spec::parse`. |
| `SpecError` | `hotkey` | `Debug`, `Display`, `Error` | Diagnostic message for a malformed specification | Error payload attached to `Err` | Returned alongside a `Result` | `hotkey::Spec::parse` maps lexer/parser failures into this type. |
| `BackendError` | `input` | `Debug`, `Display`, `Error` | Error surfaced from any operating-system level call | Error payload attached to `Err` | Returned from `listen`/`inject` | Filled by `switch_win::hook` and `switch_win::inject`. |
| `Control` | `input` | — | Handler decision about one key event | None (variant returned by the callback) | Returned immediately for each event | Consumed by the core pipeline after the caller’s `on_key`. |
| `EventHandler` | `input` | Function type alias | Callback the caller writes; receives a key event and decides what happens next | `KeyEvent` borrowed from the listener | `Control` instance per event | Written by the application (`app`) or the Windows backend wrapper (`win`). |
| `InputBackend` | `input` | Trait | OS-level keyboard capture and synthetic keystroke injection | `EventHandler`, slice of `PhysicalKey`, boolean down-flag | `BackendError` result | Implemented by `win::WindowsBackend`. |
| `KeyEvent` | `input` | `Copy`, `Clone`, `Debug`, `PartialEq`, `Eq`, `Hash` | Immutable snapshot of one pressed or released key | Timestamps and identifiers inside the struct | Produced by backends, handed to `on_key` | Constructed by `switch_win::hook` before reaching the handler. |

**Section sources**
- [lib.rs:14-21](file://crates/core/src/lib.rs#L14-L21)
- [config.rs:1-30](file://crates/core/src/config.rs#L1-L30)
- [engine.rs:1-60](file://crates/core/src/engine.rs#L1-L60)
- [hotkey.rs:1-50](file://crates/core/src/hotkey.rs#L1-L50)
- [input.rs:1-50](file://crates/core/src/input.rs#L1-L50)

## Architecture Overview
`switch-core` exposes a narrow gate: configuration enters through `Config`, platform input arrives through `InputBackend`, and the engine translates key sequences into actions. Nothing else — actions, clipboard coordination, recoding tables, or journal writing — is part of the stable re-export contract.

```mermaid
graph LR
    subgraph "External Consumers"
        APP["app/main.rs"]
        WIN["win/lib.rs<br/>WindowsBackend"]
        STUB["stub/main.rs"]
    end

    subgraph "switch-core Public API"
        CONFIG["Config"]
        ENGINE["Engine<br/>on_key(Fn(KeyEvent)<br/> -> Outcome)"]
        INPUT["InputBackend<br/>listen(on_event)<br/>inject(keys, down)"]
        HOTKEY["Spec<br/>parse(spec)<br/>-> Result<Spec, SpecError>"]
        EVENT["KeyEvent"]
        CONTROL["Control"]
    end

    subgraph "Private Within switch-core"
        ACTION["action"]
        CLIP["clipboard"]
        JOURNAL["journal"]
        RECODE["recode"]
    end

    APP --> CONFIG
    APP --> ENGINE
    APP --> HOTKEY
    APP --> EVENT

    WIN --> INPUT
    WIN --> ENGINE
    WIN --> HOTKEY

    STUB --> JOURNAL

    ENGINE --> ACTION
    ENGINE --> CLIP
    ENGINE --> RECODE
    ENGINE --> JOURNAL

    CONFIG --> ENGINE
    CONFIG --> ACTION
```

**Diagram sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [main.rs:1-135](file://crates/app/src/main.rs#L1-L135)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [main.rs:1-40](file://crates/stub/src/main.rs#L1-L40)

## Detailed Component Analysis

### Engine: Construction and on_key Contract
`Engine` is the primary orchestration point for external code. Callers construct it with the loaded settings and registered rules, then install one `on_key` closure. That closure is expected to read the `KeyEvent` and return a `Control` that describes whether the event should be injected, hidden, or terminated. The engine returns outcomes only through its own interface rather than exposing the raw closure directly; the closure signature is the responsibility that callers fulfil.

```mermaid
sequenceDiagram
    participant APP as "app/main.rs"
    participant CORE as "switch_core::engine"
    participant INP as "switch_core::input"
    participant WIN as "win::WindowsBackend"
    participant HOOK as "switch_win::hook"

    APP->>CORE: "Engine::new(Config)"
    CORE-->>APP: "engine handle"
    APP->>CORE: "engine.on_key(|event| { ... })"
    CORE-->>APP: "listener ready"

    WIN->>INP: "listen(handler)"
    INP->>HOOK: "install keyboard hook"
    HOOK-->>INP: "KeyEvent"
    INP-->>CORE: "invoke on_key(KeyEvent)"
    CORE-->>WIN: "Outcome"
    WIN->>WIN: "inject or pass-through"
```

**Diagram sources**
- [lib.rs:16-16](file://crates/core/src/lib.rs#L16-L16)
- [main.rs:1-135](file://crates/app/src/main.rs#L1-L135)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

Important expectations:
- `on_key` receives one `KeyEvent` and must decide its fate through a `Control` variant.
- `Engine` consumes the resulting outcome to determine whether synthetic injection occurs.
- `Fire`, `Rule`, and `RuleKind` belong to the same `engine` module and participate internally in rule selection.
- The exact construction path and `on_key` registration are declared in `engine.rs` and consumed by `app/main.rs`.

**Section sources**
- [lib.rs:16-16](file://crates/core/src/lib.rs#L16-L16)
- [engine.rs:1-60](file://crates/core/src/engine.rs#L1-L60)
- [main.rs:1-135](file://crates/app/src/main.rs#L1-L135)

### Spec Parsing: Representative Signature
Hotkey specifications come from the configuration file as strings. The parser turns them into a validated `Spec` and otherwise produces a `SpecError`.

Representative parse signature:

- `fn parse(spec: &str) -> Result<Spec, SpecError>`

Expected inputs and outputs:

- Input `"Ctrl+Shift+a"` → `Ok(Spec)` containing tokens for `Ctrl`, `Shift`, and a lowercase latin letter.
- Input `"Alt+F1"` → `Ok(Spec)` pairing `Alt` with the `F1` function key.
- Input `"Ctrl++"` → `Err(SpecError)` because the second-plus sign is not a recognised token.
- Input `"LeftCtrol+A"` → `Err(SpecError)` because no modifier spelling matches any known key id.

The `SpecError` derives `Debug`, `Display`, and the standard `Error` trait, so callers can log it through ordinary error channels. `Spec` itself carries validated tokens; serialization, if needed downstream, goes through its own serde-derived machinery.

**Section sources**
- [hotkey.rs:1-50](file://crates/core/src/hotkey.rs#L1-L50)
- [lib.rs:18-18](file://crates/core/src/lib.rs#L18-L18)

### Config: Settings Container
`Config` is a user-facing data container derived for both serialization and deserialization. It owns paths, logging configuration, and other user-specified behaviour. The application creates or updates it through the private `config` helpers exposed inside `switch_core`, but the type itself is publicly re-exported so that callers can borrow it directly.

Because it derives `Serialize` and `Deserialize`, configuration files and programmatic edits share the same shape. Changes to its fields count as breaking changes for any consumer reading or writing the file format.

**Section sources**
- [lib.rs:15-15](file://crates/core/src/lib.rs#L15-L15)
- [config.rs:1-30](file://crates/core/src/config.rs#L1-L30)

### Input Backend and Events: Where Behaviour Lives
`InputBackend` declares two operations: listening for key events through an `EventHandler`, and injecting synthesized key presses with a slice of `PhysicalKey` plus a boolean down flag. Both return `BackendError`, which is why errors originating outside the crate remain expressible without leaking platform internals.

`KeyEvent` is the immutable unit of data flowing between the operating system and the `EventHandler`. `Control` is the corresponding reply: whether to inject, suppress, terminate, or otherwise adjust the pipeline. The concrete implementation lives in the Windows crate, where `WindowsBackend` forwards `listen` to the platform hook and routes `inject` through the Windows input subsystem.

```mermaid
classDiagram
    class InputBackend {
        +listen(on_event) Result~void, BackendError~
        +inject(keys, down) Result~void, BackendError~
    }

    class EventHandler {
        +closure: Fn(KeyEvent) -> Control
    }

    class KeyEvent {
        +timestamp
        +key_id
        +physical_key
        +modifiers
    }

    class Control {
        +continue_()
        +suppress()
        +stop()
    }

    class BackendError {
        +Debug
        +Display
        +Error
    }

    class WindowsBackend {
        +listen(on_event) Result~void, BackendError~
        +inject(keys, down) Result~void, BackendError~
    }

    InputBackend <|.. WindowsBackend : "implements"
    EventHandler --> KeyEvent : "consumes"
    EventHandler --> Control : "returns"
```

**Diagram sources**
- [input.rs:1-50](file://crates/core/src/input.rs#L1-L50)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

**Section sources**
- [input.rs:1-50](file://crates/core/src/input.rs#L1-L50)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Dependency Analysis
Consumers import only the re-exported items. The diagram shows which public type each entry point actually depends on, excluding everything inside `action`, `clipboard`, `journal`, and `recode` that remains private despite its visibility marker in the crate manifest.

```mermaid
graph LR
    CORE["switch_core<br/>public re-exports"]

    APP["app/main.rs"]
    WIN["win/lib.rs"]
    STUB["stub/main.rs"]

    APP -->|"imports"| Config
    APP -->|"imports"| Engine
    APP -->|"imports"| Spec
    APP -->|"imports"| KeyEvent
    APP -->|"imports"| Control
    APP -->|"imports"| BackendError

    WIN -->|"implements"| InputBackend
    WIN -->|"imports"| PhysicalKey
    WIN -->|"imports"| BackendError
    WIN -->|"imports"| EventHandler

    STUB -->|"uses privately"| Journal
```

**Diagram sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [main.rs:1-135](file://crates/app/src/main.rs#L1-L135)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [main.rs:1-40](file://crates/stub/src/main.rs#L1-L40)

Consumers also depend indirectly on the private modules, but those dependencies are transitive through the public engine and input contracts rather than direct imports.

## Compatibility Notes
- `switch-core` has no independently published version beyond the workspace value in its Cargo metadata. No crates.io publish date stabilises this surface, yet the existing internal consumers already treat the re-exports as a compatibility boundary.
- Changing any field of `Config`, adding or removing variants from `Control` or `Outcome`, renaming `SpecError`, or altering the signature of `InputBackend::listen` or `InputBackend::inject` breaks `app/main.rs`, `win/lib.rs`, or `stub/main.rs`.
- `KeyEvent` derives `Copy`, `Clone`, `Debug`, `PartialEq`, `Eq`, and `Hash`; adding new non-`Copy` fields changes the trait bounds required by callers that store or compare events.
- Because `SpecError` derives `Debug`, `Display`, and `Error`, adding fields to it affects error display and debug formatting used by callers.
- The private modules are intentionally unreachable by name in consumer crates. Relying on them would be incorrect regardless of `pub mod` presence in `lib.rs`; the correct dependency direction remains through `Engine`, `Config`, and `InputBackend`.

[No sources needed since this section summarises stability policy rather than analysing specific lines]

## Conclusion
The `switch-core` public surface consists of exactly nineteen re-exported symbols grouped into four conceptual areas: configuration, rule engine, hotkey specification, and OS-abstracted input. Everything the rest of the workspace needs — constructing the engine, writing an `EventHandler`, describing a `Spec`, loading a `Config`, or implementing `InputBackend` — is reachable there. Private modules exist to implement behaviour, not to form the public contract. Treat the signatures documented above as stable for internal consumers until the crate obtains its own release boundary; any change to them is a breaking change.

[No sources needed since this section summarizes without analyzing specific files]

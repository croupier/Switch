# Hotkey Specification & Parsing

<cite>
**Referenced Files in This Document**
- [hotkey.rs](file://crates/core/src/hotkey.rs)
- [engine.rs](file://crates/core/src/engine.rs)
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

## Introduction

The hotkey specification subsystem defines a platform-independent description for key combinations and provides a short, human-readable textual syntax used by configuration. It separates three concerns:

- **Symbolic keys** — `KeyId` represents a logical key such as Ctrl, Shift, Alt, Win, a typed character, a digit, a function key, a numpad key, or a named physical key.
- **Physical binding** — `PhysicalKey` pairs a `KeyId` with a `Side`, distinguishing left, right, or unspecified modifier sides so that event handling can tell them apart.
- **Specification syntax** — `Spec` parses strings like `Ctrl+Shift+a` into an ordered list of tokens, rejects malformed input through `SpecError`, and exposes matching methods used by the engine to decide when a rule fires.

This layer is deliberately free of operating-system details. The Windows layer binds physical keyboard codes (Win32 `VK_*`) to `PhysicalKey` values, while the engine consumes only the abstract types exported from this module.

## Project Structure

The subsystem lives entirely in one file, which the core crate re-exports for public consumption:

| Path | Responsibility |
|---|---|
| `crates/core/src/hotkey.rs` | Key IDs, physical key, side, token, spec parser, and error types |
| `crates/core/src/lib.rs` | Public `pub use` of `KeyId`, `PhysicalKey`, `Side`, `Spec`, and `SpecError` |
| `crates/core/src/engine.rs` | Consumes `Spec` when constructing `Rule` instances and running matching logic |

```mermaid
graph TB
    subgraph "Hotkey Layer"
        HOTKEY["hotkey.rs"]
    end
    subgraph "Core Crate"
        LIB["lib.rs<br/>public re-exports"]
        ENGINE["engine.rs<br/>Rule / Engine"]
    end
    subgraph "Windows Layer"
        VK["vk.rs<br/>maps VK_* to PhysicalKey"]
    end
    VK --> HOTKEY
    HOTKEY --> LIB
    LIB --> ENGINE
```

**Diagram sources**
- [hotkey.rs:1-40](file://crates/core/src/hotkey.rs#L1-L40)
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [engine.rs:1-20](file://crates/core/src/engine.rs#L1-L20)

**Section sources**
- [hotkey.rs:1-40](file://crates/core/src/hotkey.rs#L1-L40)
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)

## Core Components

The subsystem exports five public types and one helper constant:

| Type | Purpose |
|---|---|
| `KeyId` | Logical key identity covering modifiers, characters, digits, function keys, numpad keys, and named keys |
| `NamedKey` | Concrete non-modifier, non-typed names such as Space, Enter, Tab, Escape, Backspace, Delete, Insert, Home, End, PageUp, PageDown, directional arrows, punctuation, CapsLock, PrintScreen, Menu, and NumpadEnter |
| `PhysicalKey` | Pairing of `KeyId` and `Side`; implements `Ord` so events can be sorted deterministically |
| `Side` | Modifier location disambiguation: Left, Right, or Any |
| `Spec` | Parsed representation of a configuration combo string, including tokens and original raw text |
| `SpecError` | Validation errors exposed to callers, including unknown tokens, duplicate tokens, length violations, and side-prefix misuse |

`Token` is an internal intermediate representation produced during parsing; it holds one `KeyId` plus its associated `Side`.

**Section sources**
- [hotkey.rs:1-12](file://crates/core/src/hotkey.rs#L1-L12)
- [hotkey.rs:14-43](file://crates/core/src/hotkey.rs#L14-L43)
- [hotkey.rs:45-53](file://crates/core/src/hotkey.rs#L45-L53)
- [hotkey.rs:55-77](file://crates/core/src/hotkey.rs#L55-L77)
- [hotkey.rs:223-240](file://crates/core/src/hotkey.rs#L223-L240)
- [hotkey.rs:242-266](file://crates/core/src/hotkey.rs#L242-L266)
- [hotkey.rs:268-294](file://crates/core/src/hotkey.rs#L268-L294)

## Architecture Overview

At runtime, configuration yields a sequence of `Spec` values. Each `Spec` becomes part of a `Rule`, and `Engine::on_key` repeatedly checks whether incoming `KeyEvent`s satisfy those specifications. The following diagram maps the parsing-and-consumption path between the two modules.

```mermaid
sequenceDiagram
    participant Config as "Configuration Parser"
    participant Spec as "hotkey::Spec::parse"
    participant Token as "parse_token"
    participant KeyId as "KeyId::parse"
    participant Named as "NamedKey::name"
    participant Rule as "engine::Rule"
    participant Engine as "engine::Engine"

    Config->>Spec: parse("Ctrl+Shift+a")
    Spec->>Token: split on "+" and process each part
    Token->>KeyId: resolve modifier, digit, F-key, numpad, or named key
    KeyId-->>Token: KeyId variant
    Token-->>Spec: Token { id, side }
    Spec-->>Config: Result<Spec, SpecError>
    Config->>Rule: Rule { kind, spec, press_count, window_ms, consume }
    Rule->>Engine: rules() -> &[Rule]
    Engine->>Spec: completes(held, current_key)
    Engine->>Spec: accepts(key)
    Engine->>Spec: display()
    Engine-->>Config: Outcome { fires, consume }
```

**Diagram sources**
- [hotkey.rs:296-324](file://crates/core/src/hotkey.rs#L296-L324)
- [hotkey.rs:326-365](file://crates/core/src/hotkey.rs#L326-L365)
- [engine.rs:24-35](file://crates/core/src/engine.rs#L24-L35)
- [engine.rs:90-220](file://crates/core/src/engine.rs#L90-L220)

## Detailed Component Analysis

### KeyId Variants

`KeyId` is the central abstraction. Every variant has `Debug`, `Clone`, `Copy`, `PartialEq`, `Eq`, `Hash`, `PartialOrd`, and `Ord` derived, so identifiers are comparable and usable inside hash collections.

| Variant | Shape | Meaning | Example Parse Tokens |
|---|---|---|---|
| `Ctrl` | unit | Control modifier | `ctrl`, `control` |
| `Shift` | unit | Shift modifier | `shift` |
| `Alt` | unit | Alt/Option modifier | `alt`, `option` |
| `Win` | unit | Windows/Super/Meta/Cmd modifier | `win`, `windows`, `super`, `meta`, `cmd` |
| `Char(char)` | single uppercase ASCII letter | Character produced by typing | `a` → `Char('A')` |
| `Digit(u8)` | `0–9` | Numeric digit key | `5` → `Digit(5)` |
| `Function(u8)` | `1–24` | Function key range | `f13` → `Function(13)` |
| `Numpad(u8)` | `0–9` | Numpad digit range | `num5` → `Numpad(5)` |
| `Named(NamedKey)` | named enumeration | Physical key without character meaning | `space`, `enter`, `pgup` |

#### Modifier Distinction: `is_modifier()`

`is_modifier()` returns true only for the four classic keyboard modifiers:

| Key | Returns |
|---|---|
| `KeyId::Ctrl` | `true` |
| `KeyId::Shift` | `true` |
| `KeyId::Alt` | `true` |
| `KeyId::Win` | `true` |
| `KeyId::Char(...)` | `false` |
| `KeyId::Digit(...)` | `false` |
| `KeyId::Function(...)` | `false` |
| `KeyId::Numpad(...)` | `false` |
| `KeyId::Named(...)` | `false` |

This distinction drives several behaviors:

- `completes()` treats held `KeyId` values whose `is_modifier()` result differs from those accepted by the spec as an extra modifier, causing the combo not to fire.
- Side-prefix validation rejects `lctrl`, `lshift`, `lalt`, `lwin`, but allows `lctrl+lalt+q`.
- `Display` output normalizes names through `name()`.

#### Display Rendering: `name()`

`name()` renders each variant for user-facing output:

| Input Variant | Rendered String |
|---|---|
| `Ctrl` | `Ctrl` |
| `Shift` | `Shift` |
| `Alt` | `Alt` |
| `Win` | `Win` |
| `Char(c)` | Uppercased single character |
| `Digit(n)` | Decimal digit string |
| `Function(n)` | `F` followed by the number |
| `Numpad(n)` | `Num` followed by the number |
| `Named(n)` | Delegates to `NamedKey::name()` |

For example, `Char('a')` displays as `A`, `Function(13)` displays as `F13`, and `Numpad(5)` displays as `Num5`.

#### Token-to-Variant Mapping: `parse()`

`KeyId::parse()` performs case-insensitive normalization before classification:

1. Trim whitespace and lowercase the entire token.
2. Return `None` for empty input.
3. If exactly one ASCII letter remains, convert to uppercase and return `Char`.
4. If exactly one ASCII digit remains, convert to `Digit`.
5. If prefixed with `f` and the remainder parses as `1..=24`, return `Function`.
6. If prefixed with `num` and the remainder parses as `0..=9`, return `Numpad`.
7. Otherwise match literal aliases:
   - `ctrl`, `control` → `Ctrl`
   - `shift` → `Shift`
   - `alt`, `option` → `Alt`
   - `win`, `windows`, `super`, `meta`, `cmd` → `Win`
   - otherwise delegate to `parse_named()` for `NamedKey` variants.

Aliases documented in the error message and tests include both forms of Control, Option-for-Alt semantics, and multiple Windows-equivalent names.

```mermaid
flowchart TD
    Start(["KeyId::parse(raw)"]) --> Lower["Trim and lowercase"]
    Lower --> Empty{"Empty?"}
    Empty -->|Yes| None(["Return None"])
    Empty -->|No| OneChar{"Exactly one character?"}
    OneChar -->|Yes| Letter{"ASCII letter?"}
    Letter -->|Yes| Char(["Return KeyId::Char(uppercase)"])
    Letter -->|No| DigitCheck{"ASCII digit?"}
    DigitCheck -->|Yes| D([Return KeyId::Digit])
    DigitCheck -->|No| Next
    OneChar -->|No| FunctionPrefix{"Starts with 'f'?"}
    FunctionPrefix -->|Yes| FunctionRange{"Number in 1..=24?"}
    FunctionRange -->|Yes| F([Return KeyId::Function])
    FunctionRange -->|No| NumpadPrefix
    FunctionPrefix -->|No| NumpadPrefix{"Starts with 'num'?"}
    NumpadPrefix -->|Yes| NumpadRange{"Number 0..=9?"}
    NumpadRange -->|Yes| NP([Return KeyId::Numpad])
    NumpadRange -->|No| LiteralMatch
    NumpadPrefix -->|No| LiteralMatch{"Modifier alias?"}
    LiteralMatch -->|Yes| Mod(["Return Ctrl/Shift/Alt/Win"])
    LiteralMatch -->|No| NamedLookup["Look up NamedKey"]
    NamedLookup --> NamedFound{"Found?"}
    NamedFound -->|Yes| NamedOut([Return KeyId::Named])
    NamedFound -->|No| None
```

**Diagram sources**
- [hotkey.rs:84-124](file://crates/core/src/hotkey.rs#L84-L124)

**Section sources**
- [hotkey.rs:55-77](file://crates/core/src/hotkey.rs#L55-L77)
- [hotkey.rs:79-82](file://crates/core/src/hotkey.rs#L79-L82)
- [hotkey.rs:84-124](file://crates/core/src/hotkey.rs#L84-L124)

### NamedKey Variants and Known Names

`NamedKey` lists concrete physical keys that do not map directly to letters or numbers. Its `name()` method returns the canonical display form.

| Enum Variant | Canonical Name |
|---|---|
| `Space` | `Space` |
| `Enter` | `Enter` |
| `Tab` | `Tab` |
| `Escape` | `Esc` |
| `Backspace` | `Backspace` |
| `Delete` | `Del` |
| `Insert` | `Ins` |
| `Home` | `Home` |
| `End` | `End` |
| `PageUp` | `PgUp` |
| `PageDown` | `PgDn` |
| `Up` | `Up` |
| `Down` | `Down` |
| `Left` | `Left` |
| `Right` | `Right` |
| `Minus` | `-` |
| `Equals` | `=` |
| `LeftBracket` | `[` |
| `RightBracket` | `]` |
| `Backslash` | `\` |
| `Semicolon` | `;` |
| `Quote` | `'` |
| `Comma` | `,` |
| `Period` | `.` |
| `Slash` | `/` |
| `Grave` | `` ` `` |
| `CapsLock` | `CapsLock` |
| `PrintScreen` | `PrtSc` |
| `Menu` | `Apps` |
| `NumpadEnter` | `NumEnter` |

Input aliases are more permissive than the canonical names:

| Canonical Name | Accepted Input Forms |
|---|---|
| `Space` | `space`, `spacebar` |
| `Enter` | `enter`, `return` |
| `Tab` | `tab` |
| `Escape` | `esc`, `escape` |
| `Backspace` | `backspace`, `bs` |
| `Delete` | `del`, `delete` |
| `Insert` | `ins`, `insert` |
| `Home` | `home` |
| `End` | `end` |
| `PageUp` | `pgup`, `pageup` |
| `PageDown` | `pgdn`, `pagedn`, `pagedown` |
| `Up` | `up` |
| `Down` | `down` |
| `Left` | `left` |
| `Right` | `right` |
| `Minus` | `minus`, `-` |
| `Equals` | `equals`, `=` |
| `LeftBracket` | `[`, `leftbracket`, `bracketleft` |
| `RightBracket` | `]`, `rightbracket`, `bracketright` |
| `Backslash` | `\`, `backslash` |
| `Semicolon` | `;`, `semicolon` |
| `Quote` | `'`, `quote`, `apostrophe` |
| `Comma` | `,`, `comma` |
| `Period` | `.`, `period`, `dot` |
| `Slash` | `/`, `slash` |
| `Grave` | `` ` ``, `grave`, `backtick` |
| `CapsLock` | `capslock`, `caps` |
| `PrintScreen` | `printscreen`, `prtsc`, `prntscrn` |
| `Menu` | `apps`, `menu` |
| `NumpadEnter` | `numenter`, `kpenter` |

`known_names()` publishes a compact summary array rather than every individual alias. It includes ranges for alphabetic characters (`a-z`), digits (`0-9`), function keys (`f1-f24`), and numpad digits (`num0-num9`), then enumerates commonly written names such as `ctrl`, `shift`, `alt`, `win`, `space`, `enter`, `numenter`, `tab`, `esc`, `backspace`, `delete`, `insert`, `home`, `end`, `pgup`, `pgdn`, `up`, `down`, `left`, `right`, `minus`, `equals`, `[`, `]`, `\`, `;`, `'`, `,`, `.`, `/`, `` ` ``, `capslock`, `printscreen`, and `apps`.

Note that the known-name summary differs slightly from the full alias set. For example, `return`, `bs`, `spacebar`, `del`, `ins`, `pageup`, `pagedn`, `pagedown`, `leftbracket`, `bracketleft`, `rightbracket`, `bracketright`, `backslash`, `semicolon`, `quote`, `apostrophe`, `period`, `dot`, `slash`, `grave`, `backtick`, `caps`, `prtsc`, `prntscrn`, `menu`, `kpenter`, and Windows aliases such as `windows`, `super`, `meta`, `cmd` are supported at parse time even though they are not individually listed in the summary array.

```mermaid
classDiagram
    class KeyId {
        +Ctrl
        +Shift
        +Alt
        +Win
        +Char(char)
        +Digit(u8)
        +Function(u8)
        +Numpad(u8)
        +Named(NamedKey)
        +is_modifier() bool
        +name() String
        +parse(raw) Option
        +known_names() ~static&str[]
    }
    class NamedKey {
        +Space
        +Enter
        +Tab
        +Escape
        +Backspace
        +Delete
        +Insert
        +Home
        +End
        +PageUp
        +PageDown
        +Up
        +Down
        +Left
        +Right
        +Minus
        +Equals
        +LeftBracket
        +RightBracket
        +Backslash
        +Semicolon
        +Quote
        +Comma
        +Period
        +Slash
        +Grave
        +CapsLock
        +PrintScreen
        +Menu
        +NumpadEnter
        +name() static str
    }
    class PhysicalKey {
        +id KeyId
        +side Side
        +new(id, side) PhysicalKey
        +display() String
    }
    class Side {
        +Left
        +Right
        +Any
        +is_exact() bool
    }
    class Spec {
        +tokens Vec~Token~
        +raw String
        +parse(raw) Result
        +completes(held, completing) bool
        +accepts(key) bool
        +same_keys(a, b) bool
        +display() String
    }
    class Token {
        +id KeyId
        +side Side
        +matches(key) bool
        +display() String
    }
    PhysicalKey --> KeyId : "contains"
    PhysicalKey --> Side : "contains"
    KeyId --> NamedKey : "wraps"
    Token --> KeyId : "references"
    Token --> Side : "references"
    Spec --> Token : "contains many"
```

**Diagram sources**
- [hotkey.rs:55-77](file://crates/core/src/hotkey.rs#L55-L77)
- [hotkey.rs:201-219](file://crates/core/src/hotkey.rs#L201-L219)
- [hotkey.rs:223-240](file://crates/core/src/hotkey.rs#L223-L240)
- [hotkey.rs:242-266](file://crates/core/src/hotkey.rs#L242-L266)
- [hotkey.rs:268-294](file://crates/core/src/hotkey.rs#L268-L294)
- [hotkey.rs:296-324](file://crates/core/src/hotkey.rs#L296-L324)

**Section sources**
- [hotkey.rs:14-43](file://crates/core/src/hotkey.rs#L14-L43)
- [hotkey.rs:126-199](file://crates/core/src/hotkey.rs#L126-L199)
- [hotkey.rs:201-219](file://crates/core/src/hotkey.rs#L201-L219)
- [hotkey.rs:126-199](file://crates/core/src/hotkey.rs#L126-L199)

### PhysicalKey and Ordering

`PhysicalKey` wraps a `KeyId` with a `Side`. Because both fields derive `Ord`, sorting compares the identifier first and uses the side ordering second: `Left < Right < Any`. The default `Ordering` therefore treats unspecified side as greater than any explicitly selected side, which keeps deterministic comparison results when events come from different physical locations.

This ordering supports:

- Consistent history tracking of pressed keys inside the engine.
- Deterministic equality and containment comparisons.
- Stable event ordering when multiple keys are held.

`PhysicalKey::display()` prefixes the appropriate side marker:

| `Side` | Display Prefix |
|---|---|
| `Left` | `L` |
| `Right` | `R` |
| `Any` | none |

So `PhysicalKey::new(Ctrl, Left).display()` produces `LCtrl`, and `PhysicalKey::new(Shift, Any).display()` produces `Shift`.

```mermaid
stateDiagram-v2
    [*] --> Any
    Any --> Left : "explicit l prefix"
    Any --> Right : "explicit r prefix"
    Left --> Left : "exact match"
    Right --> Right : "exact match"
    Any --> Any : "non-side-specific key"
    Left --> Done : "is_exact = true"
    Right --> Done : "is_exact = true"
    Any --> Done : "is_exact = false"
```

**Diagram sources**
- [hotkey.rs:1-12](file://crates/core/src/hotkey.rs#L1-L12)
- [hotkey.rs:223-240](file://crates/core/src/hotkey.rs#L223-L240)

**Section sources**
- [hotkey.rs:223-240](file://crates/core/src/hotkey.rs#L223-L240)
- [hotkey.rs:1-12](file://crates/core/src/hotkey.rs#L1-L12)

### Side and Exactness

`Side` distinguishes physical modifier placement. `is_exact()` returns `true` only for `Left` and `Right`. This distinction is critical because:

- A rule written as `LCtrl+Shift` should match left-Control plus any Shift, but not necessarily vice versa unless both sides are specified.
- The `Token::matches()` method accepts any side when the token's `Side` is `Any`, while narrowing to the exact physical side otherwise.

Examples validated by tests:

| Rule | Holds | Current Key | Matches? |
|---|---|---|---|
| `LCtrl+Shift` | `Lctrl`, `Lshift` | `Lshift` | Yes |
| `LCtrl+Shift` | `Lctrl`, `Rshift` | `Lshift` | Yes |
| `LCtrl+Shift` | `Lctrl`, `Lshift` | `Q` | No |
| `Lctrl` | `Lctrl` | `Lctrl` | Yes |
| `Lctrl` | `Rctrl` | `Rctrl` | No |
| `Ctrl` | `Lctrl` | `Lctrl` | Yes |
| `Ctrl` | `Rctrl` | `Rctrl` | Yes |

**Section sources**
- [hotkey.rs:1-12](file://crates/core/src/hotkey.rs#L1-L12)
- [hotkey.rs:242-266](file://crates/core/src/hotkey.rs#L242-L266)
- [hotkey.rs:505-550](file://crates/core/src/hotkey.rs#L505-L550)

### Specification Syntax and `Spec::parse`

`Spec::parse(raw)` converts a combo string into validated tokens and stores both the parsed structure and the original text.

#### Splitting and Normalization

1. Split the input on `+`.
2. Trim each segment.
3. Drop empty segments.
4. Enforce `MAX_TOKENS` before adding each token.

#### Token Resolution

Each segment passes through `parse_token`:

1. Lowercase the whole segment.
2. Detect a leading `l` or `r` byte and record that as `Side::Left` or `Side::Right`.
3. If a side prefix was detected, the remaining name must still be longer than one character, and it may not already be literally `left` or `right`.
4. Attempt resolution through `KeyId::parse(rest)`.
5. Reject the side prefix when the resolved key is not a modifier, producing `SideOnNonModifier`.
6. Accept modifier-side combos such as `lctrl`, `rshift`, and `lctrl+lalt+q`.
7. Otherwise, fall back to resolving the full lowercased segment without any side prefix.
8. Produce `Unknown` if nothing resolves.

#### Duplicate Checking

After pushing a token, the parser compares it against all previously pushed tokens. Equality uses both `KeyId` and `Side`, so `ctrl+ctrl` is rejected as a duplicate, while `lctrl+rctrl` is valid because the sides differ.

#### Ordering and Completeness Semantics

Although tokens remain in their configured order, semantic completion does not require that order. `completes()` checks whether:

- The currently pressed key matches one of the tokens.
- Every other token also appears among the held keys after removing the closing key.
- No additional held modifier is present that is not part of the rule.

```mermaid
flowchart TD
    Start(["Spec::parse(raw)"]) --> Split["Split on '+'"]
    Split --> Loop{"More segments?"}
    Loop -->|Yes| CheckLen{"Already >= MAX_TOKENS?"}
    CheckLen -->|Yes| TooLong(["Err SpecError::TooLong"])
    CheckLen -->|No| ParseToken["parse_token(segment)"]
    ParseToken --> TokenOk{"Parse successful?"}
    TokenOk -->|No| MapError["Map to Unknown or SideOnNonModifier"]
    TokenOk -->|Yes| Push["Push token"]
    Push --> DupCheck{"Token duplicates earlier token?"}
    DupCheck -->|Yes| DupErr(["Err SpecError::Duplicate"])
    DupCheck -->|No| Loop
    Loop -->|No| EmptyCheck{"Any tokens?"}
    EmptyCheck -->|Yes| Ok(["Ok Spec { tokens, raw }"])
    EmptyCheck -->|No| EmptyErr(["Err SpecError::Empty"])
```

**Diagram sources**
- [hotkey.rs:296-324](file://crates/core/src/hotkey.rs#L296-L324)
- [hotkey.rs:367-416](file://crates/core/src/hotkey.rs#L367-L416)

#### Concrete Examples

| Spec String | Parsed Tokens | Notes |
|---|---|---|
| `Ctrl+Shift+a` | `Ctrl`, `Shift`, `Char(A)` | Single letter normalized to uppercase |
| `Alt+F7` | `Alt`, `Function(7)` | Function-range enforced at `1..=24` |
| `Num1` | `Numpad(1)` | Only `num0` through `num9` accepted |
| `Win+d` | `Win`, `Char(D)` | Multiple Windows equivalent names accepted |
| `Space` | `Named(Space)` | Named key without modifiers |
| `lctrl+rshift` | `Ctrl(Left)`, `Shift(Right)` | Side prefixes restricted to modifiers |
| `lctrl+lalt+q` | `Ctrl(Left)`, `Alt(Left)`, `Char(Q)` | Three-token combination |
| `Win+F12` | `Win`, `Function(12)` | Confirmed by test assertions |

**Section sources**
- [hotkey.rs:296-324](file://crates/core/src/hotkey.rs#L296-L324)
- [hotkey.rs:367-416](file://crates/core/src/hotkey.rs#L367-L416)
- [hotkey.rs:451-460](file://crates/core/src/hotkey.rs#L451-L460)

### How `Spec` Feeds the Engine

Engine code imports `Spec` and `PhysicalKey`, then constructs `Rule` objects carrying the parsed specification. The lifecycle is:

1. Configuration produces `Rule { kind, spec, press_count, window_ms, consume }`.
2. `Engine::new(rules, ignore_injected)` retains the rule list alongside state buffers.
3. `on_key()` processes each `KeyEvent`:
   - Skips injected events according to configuration.
   - Resets armed and episode state after `STALE_GAP_MS`.
   - Treats key release by marking the corresponding held key consumed when applicable; if nothing is held after the removal, single-shot rules with a whole unspoiled episode emit `Fire` and the episodes reset.
   - Ignores auto-repeat presses beyond the initially recorded hold.
   - Disarms double-hotkey slots when any non-matching key breaks continuity; for single-shot rules the same key spoils the episode via the `foreign` flag until everything is released.
   - Updates each single-shot rule's episode through `rule.spec.accepts(key)` and group completeness; a single rule never fires on a press.
   - Evaluates `rule.spec.completes(&pressed, key)` for each double rule.
   - On a double match, emits a `Fire` carrying `spec.display()`, the pressed `PhysicalKey` list, and the timestamp (a single rule's keys are already released when it fires).
   - Sets `consume` when a double rule requests hidden injection; a single rule can no longer hide its presses.

```mermaid
sequenceDiagram
    participant Event as "KeyEvent"
    participant Engine as "Engine::on_key"
    participant Spec as "Spec"
    participant Rule as "Rule"
    participant Fire as "Fire"

    Event->>Engine: KeyEvent { key, down, at_ms }
    Engine->>Engine: stale-check and reset
    alt key release
        Engine->>Engine: mark held key consume
        Engine->>Engine: held empty ⇒ single rules with a<br/>whole episode emit Fire
    else key press
        Engine->>Engine: update held list
        Engine->>Spec: accepts(key)
        Engine->>Engine: update single-rule episode
        Engine->>Spec: completes(pressed, key) for double rules
        Spec-->>Engine: completion result
        alt completed (double rule)
            Engine->>Fire: build Fire { kind, spec, keys, at_ms }
            alt rule.consume
                Engine->>Engine: mark key hidden
            end
        end
    end
    Engine-->>Event: Outcome { fires, consume }
```

**Diagram sources**
- [engine.rs:24-35](file://crates/core/src/engine.rs#L24-L35)
- [engine.rs:90-220](file://crates/core/src/engine.rs#L90-L220)
- [engine.rs:1-8](file://crates/core/src/engine.rs#L1-L8)

**Section sources**
- [engine.rs:1-8](file://crates/core/src/engine.rs#L1-L8)
- [engine.rs:24-35](file://crates/core/src/engine.rs#L24-L35)
- [engine.rs:90-220](file://crates/core/src/engine.rs#L90-L220)

## Dependency Analysis

The dependency direction is intentionally narrow:

- `hotkey.rs` depends only on standard library formatting utilities.
- `lib.rs` re-exports the hotkey public surface alongside engine, config, input, action, journal, recode, and clipboard modules.
- `engine.rs` depends on `hotkey::{PhysicalKey, Spec}` and `input::KeyEvent`.

There are no circular dependencies among these three modules. The Windows platform layer supplies `PhysicalKey` values but does not depend on parsing behavior.

```mermaid
graph LR
    HOT["hotkey.rs"]
    LIB["lib.rs"]
    ENG["engine.rs"]
    WIN["Windows vk layer"]
    IO["input.rs"]

    HOT --> LIB
    HOT -.re-export.-> LIB
    LIB --> ENG
    ENG --> HOT
    ENG --> IO
    WIN --> HOT
```

**Diagram sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [engine.rs:1-8](file://crates/core/src/engine.rs#L1-L8)
- [hotkey.rs:1-4](file://crates/core/src/hotkey.rs#L1-L4)

**Section sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [engine.rs:1-8](file://crates/core/src/engine.rs#L1-L8)

## Performance Considerations

The parsing path is small and linear:

- `Spec::parse()` splits once, validates up to `MAX_TOKENS = 4` tokens, and compares the latest token against at most three previous tokens.
- `KeyId::parse()` short-circuits after inspecting one or two leading bytes and never allocates large structures.
- `completes()` copies the held key vector, removes one element, then performs bounded iteration over tokens and held keys. With four maximum tokens, this cost is constant relative to meaningful configuration sizes.
- `accepts()` stops at the first matching token.
- `same_keys()` requires equal lengths and containment checks, which is efficient for four-element sequences but could become quadratic under larger hypothetical rulesets.
- `Spec::display()` builds a string with a small buffer and inserts plus signs only between tokens.

Potential optimization opportunities include:

- Avoid recomputing `raw.split('+').count()` when reporting `TooLong`; reuse the segment iterator or cache the count.
- Replace `rest.to_vec()` in `completes()` with index-based removal where beneficial.
- Keep token ordering stable across reloads, since equality comparisons incorporate token order.

[No sources needed since this section provides general guidance grounded in the observed algorithmic bounds]

## Troubleshooting Guide

### Error Surface

| User Symptom | Likely Cause | Error Produced |
|---|---|---|
| Blank or whitespace-only combo | Empty input | `SpecError::Empty` |
| Typo such as `shit` instead of `shift` | Unrecognized token | `SpecError::Unknown { name }` |
| Writing `lq` or `lspace` | Side prefix used on a non-modifier | `SpecError::SideOnNonModifier(name)` |
| Writing `ctrl+ctrl` | Duplicate modifier | `SpecError::Duplicate(name)` |
| Writing five or more tokens | Exceeds `MAX_TOKENS` | `SpecError::TooLong(count)` |
| Combo silently never fires | Extra modifier held, wrong side, or token mismatch | None thrown; debugging via `display()` and `completes()` |

### Common Pitfalls

| Pitfall | Explanation | Recommendation |
|---|---|---|
| `Option` vs `Alt` naming | macOS-style users may expect `option`, but the logical value is `KeyId::Alt`. The parser accepts `alt` or `option`, so either spelling works. | Prefer `Alt` in comments and logs for consistency. |
| Windows name variants | Users may write `win`, `windows`, `super`, `meta`, or `cmd`. All map to the same `Win` modifier. | Use `Win` for clarity and consistent logging. |
| Digits versus `Char` | A single digit token becomes `KeyId::Digit`, not `KeyId::Char`. A lone letter becomes `KeyId::Char`. | Use digits for numeric behavior and letters for typed-character behavior. |
| Case-sensitive named keys | The input is lowercased before lookup, but `Display` output preserves canonical capitalization. | Rely on `Spec::display()` output for saved configurations. |
| Side prefixes on regular keys | Only `Ctrl`, `Shift`, `Alt`, and `Win` accept `l`/`r` prefixes. | Use explicit modifier names for non-modifiers. |
| Function-range violations | `F0` and `F25` fail parsing. | Restrict to `F1` through `F24`. |
| Numpad-range violations | Only `num0` through `num9` are recognized. | Do not use `num10` or similar. |
| Duplicate tokens | Comparing both key ID and side means `ctrl+ctrl` fails, but `lctrl+rctrl` succeeds. | Specify distinct sides when intentionally duplicating a modifier. |
| Order expectations | `Ctrl+Shift+A` and `A+Ctrl+Shift` can represent the same held-set, although configured order is preserved for round-tripping. | Write modifiers before the finishing key for readability. |

### Diagnostic Workflow

1. Compare the raw configuration value with `Spec::display()` output.
2. Confirm the tokenized list using `rules().iter()` inspection.
3. Verify held physical keys match the expected `KeyId` and `Side`.
4. Inspect `Spec::completes()` conditions: required keys present, closing key present, no extra modifiers.
5. Validate side constraints explicitly by constructing representative `PhysicalKey` values.
6. When reloading configuration, rely on the round-trip guarantee: the saved `display()` form must parse back to an equal `Spec`.

**Section sources**
- [hotkey.rs:268-294](file://crates/core/src/hotkey.rs#L268-L294)
- [hotkey.rs:326-365](file://crates/core/src/hotkey.rs#L326-L365)
- [hotkey.rs:367-416](file://crates/core/src/hotkey.rs#L367-L416)
- [hotkey.rs:461-488](file://crates/core/src/hotkey.rs#L461-L488)

## Conclusion

The hotkey subsystem cleanly separates symbolic key identity, physical key binding, and textual specification syntax. `KeyId` covers modifiers, characters, digits, function keys, numpad keys, and named keys. `PhysicalKey` adds left/right precision while preserving total ordering. `Spec::parse` enforces a small, safe grammar with clear errors, while `Spec` exposes matching primitives designed around held sets rather than strict press-order assumptions. The engine consumes `Spec` through `completes()` and `accepts()` and translates successful matches into `Fire` records. Round-tripping through `display()` preserves saved configurations, reducing migration risk when programs restart. Users should prefer canonical modifier names, respect the side-prefix constraint, keep combinations within four tokens, and validate function and numpad ranges to avoid parsing failures.

# Text Remapping Tables

<cite>
**Referenced Files in This Document**
- [recode.rs](file://crates/core/src/recode.rs)
- [lib.rs](file://crates/core/src/lib.rs)
- [clipboard.rs](file://crates/core/src/clipboard.rs)
- [vk.rs](file://crates/win/src/vk.rs)
- [win clipboard.rs](file://crates/win/src/clipboard.rs)
- [core Cargo.toml](file://crates/core/Cargo.toml)
- [win Cargo.toml](file://crates/win/Cargo.toml)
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
This document describes the text remapping tables subsystem in `crates/core/src/recode.rs`. Its purpose is to swap typed Latin letters ↔ Cyrillic letters while staying **layout-invariant**: it matches by physical Windows Virtual-Key (`vk`) codes rather than by characters, so the same physical key produces either the Latin or Cyrillic form depending on which layout was active when the character reached the application. The module exposes three static tables plus helpers that drive the rest of the text pipeline. It intentionally does not mutate any clipboard state itself; instead it returns transformed characters that other layers consume — most notably the clipboard selection pipeline.

## Project Structure
`recode.rs` lives inside the platform-agnostic core crate. It has no external crate dependencies beyond the Rust standard library, which keeps the mapping tables pure and testable without a GUI or Windows FFI.

```mermaid
graph TB
    subgraph "switch-core"
        R["recode.rs<br/>tables + recode + skipped"]
        L["lib.rs<br/>pub mod recode"]
        C["clipboard.rs<br/>recode_selection consumes recode"]
        O["engine.rs / config.rs<br/>(rule execution, not recode)"]
    end
    subgraph "switch-win"
        WVK["vk.rs<br/>VK constants, encode/decode"]
        WCLI["clipboard.rs<br/>Win32 clipboard wrapper"]
    end
    subgraph "switch-app"
        APP["app main"]
    end

    L --> R
    C --> R
    WCLI --> WCLI
    R -. "consumed by" .-> C
    WVK -. "shared VK constant set" .-> R
```

**Diagram sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [recode.rs:1-100](file://crates/core/src/recode.rs#L1-L100)
- [clipboard.rs:1-18](file://crates/core/src/clipboard.rs#L1-L18)
- [vk.rs:1-40](file://crates/win/src/vk.rs#L1-L40)
- [win clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)

**Section sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [recode.rs:1-20](file://crates/core/src/recode.rs#L1-L20)

## Core Components
- **`Row` type alias** — one row maps a single physical key to four alternate forms: `(vk, en_shiftless, en_shifted, ru_shiftless, ru_shifted)`.
- **`LETTERS` table** — rows for `VK 0x41..=0x5A`, i.e. physical keys `A`–`Z` regardless of current language.
- **`DIGITS` table** — rows for top-row digits `0x30..=0x39`; Latin and Cyrillic digit glyphs are the same, but shifted forms differ.
- **`OEM` table** — punctuation marks for ANSI/OEM keys such as semicolon, comma, period, slash, grave accent, brackets, backslash, equals, and quote.
- **`rows()` iterator** — joins all three tables for traversal.
- **`table()` lazy cache** — builds an in-memory bidirectional `HashMap<char, char>` once per process lifetime using `OnceLock`.
- **`recode(text)`** — character-by-character replacement into a new `String`.
- **`recode_smart(text)`** — same table, but when the text mixes Cyrillic and Latin it rewrites only the Latin side and leaves Cyrillic words alone; with a single alphabet in the text it is exactly `recode`.
- **`skipped()`** — enumerates pairs where neither side is Cyrillic; these are ambiguous mappings excluded by design and asserted by tests.
- **`is_cyrillic(c)`** — predicate used throughout to decide whether a pair is safe to index.

**Section sources**
- [recode.rs:22-145](file://crates/core/src/recode.rs#L22-L145)
- [core Cargo.toml:1-10](file://crates/core/Cargo.toml#L1-L10)

## Architecture Overview
The remapping layer is deliberately flat and data-driven. Three ordered slice tables provide the source of truth; everything else is built from them. The only exported entry point into the transformation logic is `recode`; `skipped` is exported for consumers that need explicit knowledge of excluded pairs (including tests).

```mermaid
flowchart TD
    A["Input &str"] --> B["chars().map(|c| table.get(c))"]
    B --> C{"Entry present?"}
    C -->|Yes| D["Replace with map value"]
    C -->|No| E["Keep original char"]
    D --> F["Collect into String"]
    E --> F
    F --> G["Return recoded String"]

    subgraph "Cache construction"
        H["rows() iter"] --> I["for each row"] --> J["enumerate (en,ru) pairs"] --> K{"both sides Cyrillic?"}
        K -->|Yes| L["Skip pair"]
        K -->|No| M["Insert en→ru and ru→en"]
    end
```

**Diagram sources**
- [recode.rs:91-145](file://crates/core/src/recode.rs#L91-L145)

## Detailed Component Analysis

### Row shape and table layout
Each `Row` encodes exactly one physical key position. The first field is the Windows virtual-key code; the next four fields are the glyph variants produced at that key across the two layouts and Shift states. Keeping the tuples positional avoids extra field names in dozens of literal rows, and the `Row` alias documents the contract in one place. The tables are ordered so `LETTERS` covers the alphabetic block, then `DIGITS`, then `OEM` punctuation.

| Column | Meaning | Example (row 0x41) |
|---|---|---|
| `Row.0` | Physical `vk` code | `0x41` |
| `Row.1` | Unshifted Latin form | `'a'` |
| `Row.2` | Shifted Latin form | `'A'` |
| `Row.3` | Unshifted Cyrillic form | `'ф'` |
| `Row.4` | Shifted Cyrillic form | `'Ф'` |

Because `LETTER` rows span `0x41..=0x5A`, the index is the **physical** position under Windows, not the emitted symbol. Under a Cyrillic layout the same `0x41` key emits `'ф'`, while under Latin it emits `'a'`.

**Section sources**
- [recode.rs:22-58](file://crates/core/src/recode.rs#L22-L58)
- [vk.rs:60-75](file://crates/win/src/vk.rs#L60-L75)

### LETTERS table
Covers `VK 0x41..=0x5A` (`A`–`Z`). Every row contains exactly one Latin letter and one Cyrillic letter per Shift state, including both upper-case and lower-case alternates. Because case must round-trip, both unshifted and shifted variants are indexed separately.

**Section sources**
- [recode.rs:30-58](file://crates/core/src/recode.rs#L30-L58)

### DIGITS table
Covers `VK 0x30..=0x39`. The Latin and Cyrillic digit glyphs are visually identical, so the first column always equals the third. Translation therefore applies only to the Shifted variants (for example `!` ↔ `№`, `@` ↔ `"`), and only where the pair is non-ambiguous. Note that some Shifted digit symbols are later filtered out as skipped.

**Section sources**
- [recode.rs:59-73](file://crates/core/src/recode.rs#L59-L73)

### OEM table
Covers ANSI punctuation: semicolon/colon, equals/plus, comma/angle bracket, minus/equals, period/greater-than, slash/question, grave/accent, left bracket/brace, backslash/pipe, right bracket/slash, and quote/underscore-style quote. Each punctuation mark can be the Cyrillic form of one key and the Latin form of another, which is precisely the ambiguity problem this module solves for letters but deliberately avoids for many punctuation marks by omitting them from the map or listing them in `skipped`. Notably, the ISO-102 additional key `VK_OEM_102` is intentionally absent because its Russian values collide with `]` and `\`.

**Section sources**
- [recode.rs:74-89](file://crates/core/src/recode.rs#L74-L89)

### Why rows contain duplicate-looking columns
Two situations justify keeping multiple entries whose values overlap:

1. Both shift variants produce the same glyph on one side. For `DIGITS`, the unshifted digits are identical in Latin and Cyrillic, so `(vk, d, s, d, rs)` is required even when `en0 == ru0`. Without both positions the shifted form would still be indexable but the invariant “one row = one physical key” would be harder to verify.
2. Two forms may happen to share one value across languages (for example Latin `'='` also appearing in the Cyrillic slot of minus). The table stores both because the *key* identity matters more than the glyph identity. Ambiguity between two *keys* pointing at the same symbol is handled outside the row by the `is_cyrillic` gate and `skipped`, not by removing rows.

**Section sources**
- [recode.rs:59-73](file://crates/core/src/recode.rs#L59-L73)
- [recode.rs:100-125](file://crates/core/src/recode.rs#L100-L125)

### How the selection algorithm picks the correct column
There is no per-layout flag checked during lookup. The algorithm treats the input as raw Unicode characters regardless of Windows keyboard layout. During table construction every `(Latin, Cyrillic)` pair is inserted into the cache in both directions; `is_cyrillic(en) == is_cyrillic(ru)` filters out pairs where both sides are either Latin or Cyrillic. That filter is what prevents punctuation collisions from entering the map in the first place. At lookup time `recode` simply asks the cache for the mapped character, falling back to the original otherwise. The active layout therefore influences which character arrived in the first place; the mapper assumes it came from a different layout than the output should target and swaps accordingly. This is documented as deliberate: `'ф' → 'a'` and `'a' → 'ф'` work in both directions irrespective of the currently selected Windows layout.

```mermaid
flowchart TD
    S(["recoderecode(char)"]) --> T{"char in table.cache?"}
    T -->|Yes| U["return cached partner"]
    T -->|No| V["return original char"]
    W(["cache init"]) --> X["rows() iterate"]
    X --> Y["for (en,ru) in (unshifted, shifted)"]
    Y --> Z{"is_cyrillic(en) != is_cyrillic(ru)?"}
    Z -->|No| Skip["skip pair"]
    Z -->|Yes| Insert["insert en↔ru"]
```

**Diagram sources**
- [recode.rs:98-145](file://crates/core/src/recode.rs#L98-L145)

**Section sources**
- [recode.rs:98-145](file://crates/core/src/recode.rs#L98-L145)

### Lookup entry point and the `skipped()` list
The public lookup entry point is `recode(text: &str) -> String`, which iterates input characters through the lazily initialized cache. There is no separate per-VK short-circuit path exposed publicly: the `vk` field of `Row` is the table's indexing *concept*, while `recode` operates on characters after the system has already resolved them. Conceptually, the `vk` field enables the whole design — keys, not glyphs, are the stable identifier — but the runtime lookup decouples from `vk` entirely by materializing the inverse map once and looking up by character.

The `skipped()` helper exists for documentation and testing rather than as a runtime guard. It scans every row and every Shift variant and collects `(vk, latin_glyph, cyrillic_glyph)` triples where **both sides are non-Cyrillic**. These are the genuinely ambiguous cases: the same glyph could arrive from more than one physical key. The function is intentionally conservative — it does not translate them, which leaves those characters untouched. Tests assert the exact expected pairs, so adding a new row that introduces a new ambiguous pair will fail the assertion unless it is accounted for.

| Category | Examples | Behavior |
|---|---|---|
| Letter rows | `A`/`а`, `B`/`б` | Always translated when encountered. |
| Digit unshifted | `0`–`9` | Identical across layouts; pass-through. |
| Digit shifted | `!`/`№`, `@`/`"` | Some enter the map; others are explicitly skipped. |
| Punctuation | `/`, `?`, `]`, `+`, `_` | Often ambiguous; collected by `skipped()` and passed through. |
| Skipped pairs | `'@' ↔ '"'`, `'#' ↔ '№'`, `'/' ↔ '.'`, etc. | Never translated. |

**Section sources**
- [recode.rs:113-145](file://crates/core/src/recode.rs#L113-L145)

### Interaction with the clipboard pipeline
`recode.rs` has **no direct dependency on the Win32 clipboard**. It is consumed purely through the cross-platform trait pipeline defined in `crates/core/src/clipboard.rs`:

1. `clipboard::recode_selection(clipboard, keys, settle, word_fallback, smart)` performs the full cycle: peek buffer → snapshot → trigger copy → wait for change → (optionally expand the selection word by word) → call `recode`/`recode_smart` on the copied text → if nothing changed return `NothingToRecode` → write transformed text → paste → settle → restore snapshot. The cycle itself lives in the private `recode_pass`, and `recode_selection` is a wrapper over it: any `Err` after our own `Ctrl+C` triggers `clipboard.restore()`, and if the snapshot did not come back, the second error is appended to the first ([clipboard.rs:312-343](file://crates/core/src/clipboard.rs#L312-L343)).
2. Direction is chosen once per call. With `smart` off, the pipeline imports `crate::recode::recode` and calls it on whatever was copied. With `smart` on, the text the pipeline grew itself goes through `recode_smart`, which detects a mixed-script selection and repairs only the Latin runs — plain `recode` would turn an already-correct "моя" into "bdf" and make the text worse. A selection the person made by hand still goes through plain `recode`: the checkbox changes the no-selection case only, and someone who highlighted "ффф aaa" expects "aaa ффф", not "ффф ффф".
3. With `smart` on there is also an expansion loop: if the first copy came back without whitespace left of its last word, `keys.select_word()` (the right-hand `RCtrl+RShift+Left` chord) is tapped and the clipboard is polled again, up to `MAX_EXPAND` = 10 times. The loop stops on the first space to the LEFT of the last word, on a copy that did not grow TWICE IN A ROW (the caret is at the start of the line), or on a copy containing a newline. A newline is a boundary like a space, not a refusal: the tail of newlines and spaces comes back byte for byte, so "привет k.,jdm" with two line breaks and spaces after the word becomes "привет любовь" with them. When a tap brings no new copy at all, the chord is tapped again — up to `WORD_RETRY` = 2 times, 120 ms apart, and the retry counter resets whenever the copy does grow (`clipboard.rs:330-332`, `clipboard.rs:350-358`). The live journal of 2026-12-07 measured the copy landing 47 ms after the chord, and an editor that has not moved its selection by then reports the OLD selection: without the retry the loop reads that as "the caret is at the start of the line" and finishes on a whitespace tail, which is the reported «выделение поползло, а перекодировки нет». Only after the budget is spent does the text collected from the previous tap get used, so the word that was captured first is recoded instead of losing the whole trigger. A space typed after the word is not that boundary: the first tap of an editor brings "jdm ", and if its trailing space counted as the boundary, only "jdm" would be recoded and the field would keep "k.," in front of it. A zero-width character is a boundary as well: `is_boundary` counts U+200B, U+200C, U+200D, U+2060 and U+FEFF next to spaces and line breaks, because Chromium appends a U+200B to the end of every contenteditable line and `char::is_whitespace` does not call it whitespace. Such a tail is handled exactly like trailing spaces: it stays out of the word search and comes back into the field byte for byte. `head_of` strips the tail before the check ([clipboard.rs:207-242](file://crates/core/src/clipboard.rs#L207-L242)), the tail itself never enters the mapping and returns to the field byte for byte ([clipboard.rs:447-465](file://crates/core/src/clipboard.rs#L447-L465)).
4. When the recoded text differs, the pipeline replaces the clipboard content with it, simulates `Ctrl+V`, waits the configured settle duration, and restores the snapshot taken at step 1. The selection itself is not re-created after the paste: the next hotkey press re-expands what the person has typed with the same chord.

The module never writes to, locks, or owns clipboard memory — that remains the responsibility of the platform-layer `Clipboard` implementation. This keeps the mapping logic testable with a fake implementation that records calls.

```mermaid
sequenceDiagram
    participant Client as "Caller (e.g. engine rule)"
    participant Pipe as "clipboard::recode_selection"
    participant CB as "Platform Clipboard"
    participant Map as "recode table/cache"
    participant HK as "Hotkeys"

    Client->>Pipe: recode_selection(clipboard, hotkeys, settle, word_fallback, smart)
    Pipe->>CB: peek()
    Pipe->>CB: snapshot()
    Pipe->>HK: copy()
    HK-->>Pipe: Ok
    Pipe->>CB: wait_change(before)
    CB-->>Pipe: Peek{text}
    loop smart mode: no space, text grows, taps below MAX_EXPAND
        Pipe->>HK: select_word()
        Pipe->>CB: wait_change(text)
        CB-->>Pipe: Peek{text}
    end
    Pipe->>Map: recode(&copied) или recode_smart(&copied)
    Map-->>Pipe: recoded String
    alt nothing changed
        Pipe-->>Client: NothingToRecode
    else changed
        Pipe->>CB: set_text(recoded)
        Pipe->>HK: paste()
        Pipe->>CB: restore()
        Pipe-->>Client: Done{from, to}
    end
```

**Diagram sources**
- [clipboard.rs:193-445](file://crates/core/src/clipboard.rs#L193-L445)
- [recode.rs:113-145](file://crates/core/src/recode.rs#L113-L145)

**Section sources**
- [clipboard.rs:1-18](file://crates/core/src/clipboard.rs#L1-L18)
- [clipboard.rs:193-445](file://crates/core/src/clipboard.rs#L193-L445)

### Single-shot translate-and-paste action path
Within this repository snapshot the translate-and-paste sequence is centralized in `clipboard::recode_selection`, which performs the complete single-shot flow of copying, transforming via `recode`, pasting, and restoring. Other action machinery in `action.rs` handles program spawning and environment forwarding for generic actions, but there is no distinct `translate_and_paste` action handler in the analyzed files; the mapping layer itself remains agnostic and offers only `recode` and `skipped`. Any future single-shot translate-and-paste entry point should follow the same discipline: call `recode`, compare results, write transformed text, simulate paste, and never touch clipboard internals directly from `recode.rs`.

**Section sources**
- [action.rs:1-99](file://crates/core/src/action.rs#L1-L99)
- [clipboard.rs:193-445](file://crates/core/src/clipboard.rs#L193-L445)

### Worked examples
The module’s own tests cover representative behavior and serve as the authoritative reference for outcomes. The following summarize them conceptually.

| Input | Active context | Output | Notes |
|---|---|---|---|
| `A` | Cyrillic layout on the same physical key | `А` | Letter row swaps both cases independently. |
| `0x30` ('0') | Any | `0` unchanged | Digit columns are identical; no Shift involved. |
| `'/'` | Ambiguous punctuation | `'/'` unchanged | Pairs where both sides are non-Cyrillic are skipped; `/` appears in the `skipped` assertion list. |
| `','` | Punctuation | `'.'` or vice versa depending on direction | Punctuation that has a clean one-way pairing does translate. |
| `'@'` | Any | `'@'` unchanged | Explicitly ambiguous: both sides are non-Cyrillic; listed in `skipped`. |
| `ghbdtn` | English text entered on a Cyrillic keyboard | `привет` | Whole-word round-trip verified by test. |
| `привет` | Cyrillic text entered on a Latin keyboard | `ghbdtn` | Inverse verified by test. |
| Mixed `"ghbdtn ghbdtn!"` | Layout ignored | `"привет привет!"` | Letters translate, `!` stays as-is; space passes through. |

Tests further verify that uppercase survives, mixed text converts every reachable character, digits between letters pass through, ambiguous punctuation falls through to pass-through, and applying `recode` twice is idempotent.

**Section sources**
- [recode.rs:147-243](file://crates/core/src/recode.rs#L147-L243)

### Known limitations and maintenance notes
- **Rows keyed by numeric `vk` codes.** The tables are ordered by Windows virtual-key literals. They must stay synchronized with the shared `vk` constants in `crates/win/src/vk.rs` (for example `0x41..=0x5A` for letters and `0x30..=0x39` for digits). If `vk.rs` gains new constants or ranges, the corresponding table rows must be added manually — there is no compile-time derivation from the constant table.
- **Manual tuple editing.** Extending support for additional layouts or correcting typos requires editing `LETTERS`, `DIGITS`, and `OEM` tuple literals directly. There is no generated schema or external data file; the tuple shape is the schema.
- **Ambiguity cannot be fully eliminated for punctuation.** Many symbols (such as `/`, `?`, `@`, `#`, `$`, `^`, `&`, `_`, `+`, `]`, `}`) collide across layouts. They are deliberately omitted from the mapping map and enumerated in `skipped()`, with their exact contents pinned by tests so accidental additions surface as failures.
- **Case handling is implicit in rows.** Upper and lower cases are separate columns rather than derived, so every case variant must be present in the table. Adding a new letter means adding both case variants.
- **`OnceLock` cache is per-process.** The constructed `HashMap` is never dropped during normal operation; building it costs a small amount of CPU once per process, then all lookups are `O(1)`.

**Section sources**
- [recode.rs:22-145](file://crates/core/src/recode.rs#L22-L145)
- [vk.rs:60-75](file://crates/win/src/vk.rs#L60-L75)
- [recode.rs:147-243](file://crates/core/src/recode.rs#L147-L243)

## Dependency Analysis
`recode.rs` depends only on the Rust standard library. It is re-exported through `lib.rs`, imported by `clipboard.rs`, and conceptually aligned with `vk.rs` through matching `vk` literal ranges — though `recode.rs` does not import `vk.rs`.

```mermaid
graph LR
    CORE_LIB["core lib.rs"] --> RECODE["recode.rs"]
    CLIP["core clipboard.rs"] --> RECODE
    RECODE -. "shares vk ranges" .-> WIN_VK["win vk.rs"]
    RECODE -. "static only" .-> STD["std collections + sync"]
```

**Diagram sources**
- [lib.rs:14-18](file://crates/core/src/lib.rs#L14-L18)
- [recode.rs:22-145](file://crates/core/src/recode.rs#L22-L145)
- [clipboard.rs:13-18](file://crates/core/src/clipboard.rs#L13-L18)
- [vk.rs:1-40](file://crates/win/src/vk.rs#L1-L40)

**Section sources**
- [lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)
- [recode.rs:1-20](file://crates/core/src/recode.rs#L1-L20)

## Performance Considerations
- **Table construction cost is paid once.** The cache is wrapped in `OnceLock` and built lazily on first access. All subsequent `recode` calls reuse the same `HashMap<char, char>` — no rebuild happens per call.
- **Lookup complexity is `O(1)` per character** on average, driven by `HashMap::get`. Building takes `O(N)` over all row columns.
- **Allocation pattern is predictable.** `recode` allocates exactly one `String` containing the transformed output and iterates input characters once.
- **Memory footprint** consists of the three static `Row` slices plus one `HashMap` populated by at most one entry per unique glyph pair — well within typical limits, even on constrained processes.
- **No locking overhead after initialization.** `get_or_init` runs only once; callers do not hold any lock.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide
Common symptoms and how they map to the table design:

| Symptom | Likely cause | Where to look |
|---|---|---|
| A letter fails to swap | Missing or incorrect `Row` entry, or both sides accidentally non-Cyrillic | `LETTERS`, `is_cyrillic` predicate |
| Digit shifts translate unexpectedly | Unexpected glyph collision entering the map | `skipped()` assertion list and `DIGITS` rows |
| A punctuation mark silently unchanged | Expected — it is ambiguous and belongs to `skipped()` | `skipped()` and its test assertion |
| Uppercase not preserved | Missing Shifted column for a letter row | `LETTERS` upper-case entries |
| Double application changes text | Cache inconsistency or missing symmetric insertion | `table_has_no_conflicting_entries` and `recode_is_own_inverse` tests |
| New ambiguous pair breaks assertion | Test pins exact `skipped` contents | `ambigious_punctuation_is_documented_not_broken` test |

Resolution checklist:
1. Confirm the `vk` literal in the relevant row matches `vk.rs` conventions.
2. Verify both Shift variants are present when the letter has distinct upper/lower glyphs.
3. If a pair has both sides non-Cyrillic, it is intentional; add the resulting pair to the `skipped()` expectation rather than forcing it into the map.
4. Run the tests guarding symmetry and ambiguity before committing table edits.

**Section sources**
- [recode.rs:100-145](file://crates/core/src/recode.rs#L100-L145)
- [recode.rs:147-243](file://crates/core/src/recode.rs#L147-L243)

## Conclusion
The remapping tables subsystem implements a compact, data-driven solution: three statically defined tables keyed by physical `vk` codes, a one-time bidirectional character map, and a single-thread-safe lookup function. By matching physical keys and filtering only cross-language pairs, it achieves layout-invariant swapping for letters while explicitly and testably excluding ambiguous punctuation from translation. The module contributes transformation capability without owning clipboard resources, letting the surrounding clipboard pipeline orchestrate capture, replacement, paste, restoration, and journaling around `recode`. Maintenance hinges on keeping the tuple literals consistent with `vk.rs` constants and accounting for every new glyph pair in both the mapping and the `skipped` assertions.

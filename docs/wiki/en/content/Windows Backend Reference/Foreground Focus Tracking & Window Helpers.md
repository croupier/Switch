# Foreground Focus Tracking & Window Helpers

<cite>
**Referenced Files in This Document**
- [focus.rs](file://crates/win/src/focus.rs)
- [window.rs](file://crates/win/src/window.rs)
- [vk.rs](file://crates/win/src/vk.rs)
- [clipboard.rs](file://crates/win/src/clipboard.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [hotkey.rs](file://crates/core/src/hotkey.rs)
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

The `windows` crate provides three small, narrow-focus modules that bridge platform-independent key concepts (from `switch-core`) and low-level Win32 calls. They are intentionally small so that each can be read, tested, and reasoned about independently:

- **`focus.rs`** — Determines what window currently has keyboard focus and decides whether the foreground application is a terminal that must be entirely skipped from re-encoding.
- **`window.rs`** — Creates a tiny message-only owner window used as the clipboard owner, avoiding a race where reading an empty clipboard would otherwise occur.
- **`vk.rs`** — Maps between Windows virtual-key codes (`u32`) and platform-independent `PhysicalKey` / `KeyId` values for both directions: decoding incoming keystrokes and encoding outgoing injected events.

Together these form the "foreground awareness" half of the input pipeline: before step 0 of translation, the system needs to know which process owns the focused window; before injecting replacements, it needs to know how to turn a logical key into a physical Windows code.

## Project Structure

All three modules live under `crates/win/src/`, alongside the lower-level hook, injection, clipboard, IPC, and instance modules. The win crate re-exports only `KeyboardHook`, `WindowsBackend`, and `stop_listen`; the helper modules are consumed internally by those components.

```mermaid
graph TB
    subgraph "switch-core"
        hotkey["hotkey.rs<br/>PhysicalKey, KeyId, NamedKey"]
    end

    subgraph "crates/win/src"
        lib["lib.rs<br/>exposes KeyboardHook"]
        focus["focus.rs<br/>current(), blocked_reason()"]
        vk["vk.rs<br/>decode(), encode()"]
        window["window.rs<br/>owner(), create()"]
        clipboard["clipboard.rs<br/>full snapshot, restores buffer"]
    end

    hotkey --> focus
    hotkey --> vk
    focus --> lib
    vk --> lib
    window --> lib
    clipboard --> lib
    window -.->|"cross-reference"| clipboard
```

**Diagram sources**
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [focus.rs:1-10](file://crates/win/src/focus.rs#L1-L10)
- [vk.rs:1-5](file://crates/win/src/vk.rs#L1-L5)
- [window.rs:1-10](file://crates/win/src/window.rs#L1-L10)

**Section sources**
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

## Core Components

### Focus tracking

`Focus { pid, process, class }` is a plain data holder carrying the foreground window's process id, the lowercase process name (path stripped off), and the raw Windows class name. It exists so the blocking decision can be made from two strings without touching files or console I/O — the comment explicitly notes the function runs from the low-level hook thread.

Two constant tables drive the decision:

- `CONSOLE_CLASSES`: `"CASCADIA_HOSTING_WINDOW_CLASS"`, `"PseudoConsoleWindow"`, `"ConsoleWindowClass"`. The first two belong to Windows Terminal / pseudo-console; the third covers classic `conhost` when legacy mode is enabled.
- `CONSOLE_PROCESSES`: the long list of terminal executables, from `alacritty.exe` through `zsh.exe`, covering shells, shells runners, and terminals alike. Both lists are compared with case-insensitive ASCII comparison and pathless names.

`blocked_reason(&Focus) -> Option<String>` returns the first matching description, e.g. `"класс окна ConsoleWindowClass"` or `"процесс powershell.exe"`. `None` means ordinary GUI.

`current() -> Option<Focus>` performs the Win32 query chain: `GetForegroundWindow`, then `GetWindowThreadProcessId` (the thread id is intentionally ignored here because it is needed later only to discover the actual child edit field), then `class_name(hwnd)` and `process_name(pid)`. It returns `None` when the screen is locked or the user switched context, which is exactly the safe thing to do — there is nothing to translate in that state.

`process_name` opens the target with `PROCESS_QUERY_LIMITED_INFORMATION`, calls `QueryFullProcessImageNameW` into a 1024-wchar buffer, closes the handle unconditionally (`let _ = CloseHandle(handle);`), and slices the last component off a `\`/`/`-split path. If `OpenProcess` fails, it falls back to an empty string rather than propagating an error. This deliberate fallback matters: when a process denies access, pretending the process is unknown is safer than aborting the whole translation pass — we simply cannot determine that this specific foreground belongs to a terminal, so we let the normal flow proceed.

### Owner window for the clipboard

`window.rs` documents why an owner window is required at all: `OpenClipboard` takes a window handle, and after `EmptyClipboard` that window is considered the owner of the data. Passing `NULL` makes Windows "attach the clipboard to the current task", leaving no window to receive `WM_DESTROYCLIPBOARD` and `WM_RENDERALLFORMATS`. A test captured the practical effect on 2026-12-05: writes succeed but the next read of the same process yields an empty format enumeration — the clipboard snapshot appears empty even though its content was full. With a real owner window, that race disappears.

The owner window is created per-thread via `thread_local! OWNER`, lives until the thread exits, and uses `WNDCLASSW` registered once per process with `OnceLock`. Its class name is `"QEX.Switch.ClipboardOwner"` and title `"QEX Switch clipboard owner"` — visible only in a window inspector, but identifiable enough for diagnostics. The window procedure just delegates to `DefWindowProcW`; no messages are handled and no message pump runs, because the snippet logic is synchronous and does not need delayed rendering.

### Virtual-key mapping

`vk.rs` declares the Win32 virtual constants (`VK_LSHIFT`…`VK_APPS`, `VK_RETURN`) and the `EXTENDED_VKS` table that identifies extended keys for `SendInput`. Right modifiers plus the navigation block require the extended flag, otherwise an application receives the main Enter instead of numpad Enter.

`is_extended(vk)` looks up the table. `decode(vk, extended) -> Option<PhysicalKey>` walks a match on ranges and constants: the modifier block (`VK_*`), the char range `0x41..=0x5A`, the digit range `0x30..=0x39`, function range `0x70..=0x87`, numpad range `0x60..=0x69`, and finally `named_from_vk` for everything else. `encode(key) -> Option<(u32, bool)>` implements the reverse map through `vk_from_named`, including side resolution for modifiers and normalization of characters to uppercase ASCII.

**Section sources**
- [focus.rs:1-120](file://crates/win/src/focus.rs#L1-L120)
- [window.rs:1-115](file://crates/win/src/window.rs#L1-L115)
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)

## Architecture Overview

The three modules connect the platform-independent `PhysicalKey` model in `hotkey.rs` to Win32 in opposite directions: `decode` converts raw hardware reports into the common model, while `encode` converts the common model back into Win32 scancodes for `SendInput`. `focus` and `window` provide the surrounding environment state that the rest of the pipeline consults.

```mermaid
sequenceDiagram
    participant HW as "Windows keyboard hook"
    participant VK as "vk::decode"
    participant F as "focus::current"
    participant W as "window::owner"
    participant CB as "clipboard"

    HW->>F: GetForegroundWindow / GetWindowThreadProcessId
    F-->>HW: Focus {pid, process, class}
    HW->>F: blocked_reason(Focus)
    F-->>HW: None | Some(desc)
    Note over F: Terminal? Skip translation entirely.
    HW->>VK: decode(vk, extended)
    VK-->>HW: PhysicalKey {KeyId, Side}
    HW->>W: owner() for clipboard ops
    W-->>HW: HWND_MESSAGE owner window
    HW->>CB: open + snapshot + restore
    CB-->>HW: backup replaced
```

**Diagram sources**
- [focus.rs:100-175](file://crates/win/src/focus.rs#L100-L175)
- [vk.rs:37-72](file://crates/win/src/vk.rs#L37-L72)
- [window.rs:60-115](file://crates/win/src/window.rs#L60-L115)

## Detailed Component Analysis

### focus.rs analysis

The module header states the gating requirement directly: translation of selected text works through `Ctrl+C` / `Ctrl+V`, but in a terminal `Ctrl+C` kills the foreground process and copies nothing. Therefore if focus is on a terminal window, the system must behave as if it were not present at all — it must neither hide keys nor launch the action.

#### Data model

```mermaid
classDiagram
    class Focus {
        +u32 pid
        +String process
        +String class
    }

    class CONSOLE_CLASSES {
        <<constant>>
        "CASCADIA_HOSTING_WINDOW_CLASS"
        "PseudoConsoleWindow"
        "ConsoleWindowClass"
    }

    class CONSOLE_PROCESSES {
        <<constant>>
        "alacritty.exe" ... "zsh.exe"
    }

    class BlockedReason {
        +Option~String~ blocked_reason(focus)
        +Option~Focus~ current()
        +String class_name(hwnd)
        +String process_name(pid)
    }

    Focus <.. BlockedReason : input
    CONSOLE_CLASSES <.. BlockedReason : compare
    CONSOLE_PROCESSES <.. BlockedReason : compare
```

**Diagram sources**
- [focus.rs:27-95](file://crates/win/src/focus.rs#L27-L95)

#### Blocking decision flow

```mermaid
flowchart TD
    Start(["blocked_reason(Focus)"]) --> CheckClass{"Class in CONSOLE_CLASSES?"}
    CheckClass -->|Yes| ClassBlocked["Return Some(\"класс окна {...}\")"]
    CheckClass -->|No| CheckProc{"Process in CONSOLE_PROCESSES?"}
    CheckProc -->|Yes| ProcBlocked["Return Some(\"процесс {...}\")"]
    CheckProc -->|No| Allowed["Return None"]
    ClassBlocked --> End(["Decision made"])
    ProcBlocked --> End
    Allowed --> End
```

**Diagram sources**
- [focus.rs:97-112](file://crates/win/src/focus.rs#L97-L112)

#### current() pipeline

`current()` returns `None` when the screen is locked or the user switched context, because `GetForegroundWindow()` returns an invalid handle in those states. When it does return a focus, the class name is always available (Win32's historical 256-wide limit is the maximum it writes), but the process name may be empty if `OpenProcess` is denied — which is exactly the "access denied" path discussed above.

```mermaid
flowchart TD
    Start(["current()"]) --> GetFg["GetForegroundWindow()"]
    GetFg --> Invalid{"hwnd invalid?"}
    Invalid -->|Yes| ReturnNone["return None"]
    Invalid -->|No| GetPid["GetWindowThreadProcessId(hwnd, pid)"]
    GetPid --> Build["Build Focus{pid, process_name(pid), class_name(hwnd)}"]
    Build --> ReturnFocus["return Some(Focus)"]
```

**Diagram sources**
- [focus.rs:114-136](file://crates/win/src/focus.rs#L114-L136)

#### process_name fall-back behavior

`process_name` is notable for failing softly. `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)` returning `Err` immediately yields an empty `String`. Likewise `QueryFullProcessImageNameW` failure yields an empty string. The handle is closed unconditionally with `let _ = CloseHandle(handle);` because the process id belongs to another process while the returned handle is ours and must be released either way. Path slicing splits on both `\` and `/` and takes the last segment, falling back to the whole string if there is no separator, then lowercases the result.

**Section sources**
- [focus.rs:1-246](file://crates/win/src/focus.rs#L1-L246)

### window.rs analysis

The module documents the owner-window mechanism in prose rather than code comments, so this section cross-references the dedicated clipboard section in `clipboard.rs`, which consumes this ownership contract to read and restore the full clipboard snapshot without corrupting or losing formats.

The key design decisions are:

- **Per-thread owner**: `thread_local! OWNER` stores the creation attempt (`None` = never tried, `Some(None)` = failed, so it is retried). A global process-owned window would fail across threads because `OpenClipboard` requires the owning window to belong to the calling thread — verified as `ERROR_INVALID_WINDOW_HANDLE (0x80070578)` when moved between threads.
- **Once-per-process registration**: `class_registered()` uses `OnceLock` so `RegisterClassW` runs only once; repeated calls would get 0 ("name already taken") and windows on subsequent threads would stop creating.
- **Message-only window**: `HWND_MESSAGE` creates a window invisible to all window lists, whose geometry is meaningless.
- **No message pump**: `wnd_proc` only forwards to `DefWindowProcW`; there is no custom handling and no loop pumping messages, since content is sent synchronously.

```mermaid
sequenceDiagram
    participant Thread as "Clipboard thread"
    participant Owner as "window::owner"
    participant Reg as "window::class_registered"
    participant Win as "CreateWindowExW / RegisterClassW"

    Thread->>Owner: owner()
    Owner->>Reg: class_registered()?
    Reg->>Win: RegisterClassW(template)?
    Win-->>Reg: success or 0
    Reg-->>Owner: bool
    Owner->>Win: CreateWindowExW(HWND_MESSAGE)
    Win-->>Owner: HWND_MESSAGE or error
    Owner-->>Thread: Some(owner) or None
```

**Diagram sources**
- [window.rs:60-115](file://crates/win/src/window.rs#L60-L115)

**Section sources**
- [window.rs:1-115](file://crates/win/src/window.rs#L1-L115)
- [clipboard.rs:1-40](file://crates/win/src/clipboard.rs#L1-L40)

### vk.rs analysis

#### Constant and table layout

`vk.rs` exports public constants (`VK_LSHIFT`, `VK_RSHIFT`, `VK_LCONTROL`, `VK_RCONTROL`, `VK_LMENU`, `VK_RMENU`, `VK_LWIN`, `VK_RWIN`, `VK_APPS`, `VK_RETURN`) plus two private helpers and one internal helper.

| Item | Type | Purpose |
| --- | --- | --- |
| `VK_LSHIFT` | `u32 = 0xA0` | Left Shift |
| `VK_RSHIFT` | `u32 = 0xA1` | Right Shift |
| `VK_LCONTROL` | `u32 = 0xA2` | Left Ctrl |
| `VK_RCONTROL` | `u32 = 0xA3` | Right Ctrl |
| `VK_LMENU` | `u32 = 0xA4` | Left Alt |
| `VK_RMENU` | `u32 = 0xA5` | Right Alt |
| `VK_LWIN` | `u32 = 0x5B` | Left Win |
| `VK_RWIN` | `u32 = 0x5C` | Right Win |
| `VK_APPS` | `u32 = 0x5D` | Context Menu |
| `VK_RETURN` | `u32 = 0x0D` | Enter (main) |
| `EXTENDED_VKS` | `&[u32]` | Right modifiers + navigation block |
| `is_extended(vk)` | `fn` | Table lookup |
| `decode(vk, extended)` | `fn` | `u32` → `PhysicalKey` |
| `encode(key)` | `fn` | `PhysicalKey` → `(u32, bool)` |

#### Supported KeyId variants mapped through these functions

| `KeyId` variant | `decode` source | `encode` target |
| --- | --- | --- |
| `Ctrl` | `VK_LCONTROL` / `VK_RCONTROL` | `VK_LCONTROL` / `VK_RCONTROL` |
| `Shift` | `VK_LSHIFT` / `VK_RSHIFT` | `VK_LSHIFT` / `VK_RSHIFT` |
| `Alt` | `VK_LMENU` / `VK_RMENU` | `VK_LMENU` / `VK_RMENU` |
| `Win` | `VK_LWIN` / `VK_RWIN` | `VK_LWIN` / `VK_RWIN` |
| `Named(NamedKey::Menu)` | `VK_APPS` | `VK_APPS` |
| `Named(NamedKey::NumpadEnter)` | `VK_RETURN` (extended branch) | `VK_RETURN` (special-cased extended) |
| `Char(c)` | `0x41..=0x5A` ASCII alpha | ASCII alpha, uppercased |
| `Digit(d)` | `0x30..=0x39` | `0x30 + d` |
| `Function(n)` | `0x70..=0x87` → `n - 0x6F` | `0x6F + n`, guard `1..=24` |
| `Numpad(n)` | `0x60..=0x69` | `0x60 + n`, guard `n < 10` |
| `Named(other)` | `named_from_vk` | `vk_from_named` |

#### Asymmetry between encode and decode

A deliberate asymmetry exists: `encode` normalizes characters to ASCII uppercase before mapping, rejecting anything that is not an ASCII alphabetic character, whereas `decode` preserves the raw `char` value obtained from the Unicode position of the key code. Consequently, Cyrillic letters sitting at those Unicode positions are *not* decoded as `KeyId::Char`; they fall through to `named_from_vk` and are lost (`None`), which means non-ASCII characters must go through remapping tables elsewhere in the pipeline. This is documented as a known gap.

#### Known gaps

The character-range decode relies on US-layout Unicode positions for the letter blocks, so:

- Cyrillic letters are not decoded as `KeyId::Char` and must be resolved via remapping tables in other layers.
- Any non-ASCII character outside the matched ranges will resolve through `named_from_vk`, which returns `None` for unmapped codes, causing `decode` to return `None` overall.

```mermaid
flowchart TD
    Start(["decode(vk, extended)"]) --> Mods{"Modifier constant?"}
    Mods -->|Yes| ModOut["Mapped with Side::Left / Side::Right"]
    Mods -->|No| Range1{"0x41..=0x5A?"}
    Range1 -->|Yes| CharOut["KeyId::Char(char) Side::Any"]
    Range1 -->|No| Range2{"0x30..=0x39?"}
    Range2 -->|Yes| DigitOut["KeyId::Digit(vk-0x30)"]
    Range2 -->|No| Range3{"0x70..=0x87?"}
    Range3 -->|Yes| FunOut["KeyId::Function(vk-0x6F)"]
    Range3 -->|No| Range4{"0x60..=0x69?"}
    Range4 -->|Yes| NumOut["KeyId::Numpad(vk-0x60)"]
    Range4 -->|No| Named["named_from_vk(vk)"]
    Named --> Ok{"Found?"}
    Ok -->|Yes| NamedOut["KeyId::Named(...) Side::Any"]
    Ok -->|No| Fail["return None"]
```

**Diagram sources**
- [vk.rs:37-72](file://crates/win/src/vk.rs#L37-L72)
- [vk.rs:74-110](file://crates/win/src/vk.rs#L74-L110)

#### encode() reverse map

`encode` mirrors the decode branches with side resolution for modifiers (`Side::Right` selects right-hand constants, `Side::Left | Side::Any` selects left), uppercases `Char` values, guards `Function` to `1..=24` and digits/numpad to their expected ranges, and dispatches `Named` through `vk_from_named`. The returned `bool` combines `is_extended(vk)` with an explicit check for `NamedKey::NumpadEnter`, ensuring numpad Enter is reported as extended even though its raw code overlaps the main Enter.

**Section sources**
- [vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [hotkey.rs:1-171](file://crates/core/src/hotkey.rs#L1-L171)

## Dependency Analysis

The three modules pull dependencies outward in predictable ways: `focus` depends on Win32 process/query APIs plus the `windows::core::PWSTR` type; `window` depends on Win32 window management APIs plus `std::iter::once` and `std::sync::OnceLock`; `vk` depends only on the `switch_core::hotkey` types `KeyId`, `NamedKey`, and `PhysicalKey`.

```mermaid
graph LR
    hotkey["switch_core::hotkey<br/>KeyId, NamedKey, PhysicalKey"] --> vk
    windows_api["windows::Win32<br/>Threading / Messaging / Foundation"] --> focus
    windows_api --> window
    hotkey -.->|"used by"| focus
    hotkey -.->|"used by"| window
    vk -.->|"consumed by"| focus
```

**Diagram sources**
- [focus.rs:13-19](file://crates/win/src/focus.rs#L13-L19)
- [window.rs:12-19](file://crates/win/src/window.rs#L12-L19)
- [vk.rs:1-5](file://crates/win/src/vk.rs#L1-L5)

**Section sources**
- [focus.rs:13-19](file://crates/win/src/focus.rs#L13-L19)
- [window.rs:12-19](file://crates/win/src/window.rs#L12-L19)
- [vk.rs:1-5](file://crates/win/src/vk.rs#L1-L5)

## Performance Considerations

- **Gating cost at step 0** is deliberately minimal. `blocked_reason` performs two linear scans over small static arrays (`CONSOLE_CLASSES` has 3 entries, `CONSOLE_PROCESSES` ~22 entries) using fast ASCII-case-insensitive comparisons. There is no file I/O and no console interaction inside the low-level hook thread.
- **`class_name`** allocates a fixed 256-wide stack buffer per call and copies up to the reported length with lossy UTF-16 conversion. Because the class name is short, this is bounded and cheap.
- **`process_name`** opens a process handle for every query and closes it unconditionally. `OpenProcess` is relatively expensive, so callers should cache results or avoid frequent polling. The `PROCESS_QUERY_LIMITED_INFORMATION` privilege is the least-privileged handle option available, minimizing permission overhead.
- **`decode`/`encode`** are pure, branch-heavy matches over small constant tables — effectively O(1) with no allocations.
- **`owner()`** registers the window class once via `OnceLock` and caches the resulting window per thread with `RefCell<Option<Option<HWND>>>`, avoiding redundant creation attempts.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

### Terminal detection is wrong (translation still runs in a terminal)

- Verify the window class of the foreground terminal. The measured classes on this machine (2026-12-05, default console = Windows Terminal) are `CASCADIA_HOSTING_WINDOW_CLASS` and `PseudoConsoleWindow`; `ConsoleWindowClass` covers classic `conhost` when legacy mode is enabled. Confirm against `.sandbox/gate/classes.txt`.
- Check whether the executable name appears in `CONSOLE_PROCESSES`. Names are normalized to lowercase and pathless before comparison, so `pwsh.exe` matches `PWSH.EXE` and any path like `C:\Program Files\PowerShell\7\pwsh.exe`.
- Remember the class check wins: a browser tab running in a terminal is blocked because the terminal's top-level class applies regardless of the tab's own class.

### `current()` keeps returning `None`

This happens intentionally when the screen is locked or the user switched context, since `GetForegroundWindow()` returns an invalid handle. Also, `process_name` returns an empty string when `OpenProcess` is denied — which is expected for protected/system processes. The tests assert that an empty focus passes through unchanged.

### Clipboard reads yield empty snapshots with a NULL owner

This is precisely the race the owner window fixes. Without an explicit owner window, `OpenClipboard(NULL)` attaches the clipboard to the current task, and the next read enumerates zero formats despite full content. Using `window::owner()` eliminates the race. Creating a window in one thread and passing it to another also throws `ERROR_INVALID_WINDOW_HANDLE (0x80070578)`, so the per-thread owner is mandatory.

### Non-ASCII characters are dropped during decode

Because character-range decode relies on US-layout Unicode positions, Cyrillic letters are not decoded as `KeyId::Char` and fall through to `named_from_vk`, returning `None`. Remap such characters in other layers of the pipeline rather than expecting `decode` to recognize them.

### Layout differences break modifier positioning

`encode` and `decode` assume Western-modifier semantics: left/right hand is encoded/decoded literally through the left/right VK constants. On layouts where modifier keys are physically swapped relative to the US layout, the left/right distinction becomes misleading for users who expect physical placement rather than code-point placement. Treat left/right modifiers as code-position labels, not ergonomic labels, in such layouts.

### Stop lists contain duplicates or mixed case

The test `stop_lists_are_lowercase_and_unique` asserts every entry in `CONSOLE_PROCESSES` is lowercase, ends with `.exe`, contains no duplicates, and that `CONSOLE_CLASSES` is non-empty. If new entries are added, verify these properties hold.

**Section sources**
- [focus.rs:138-246](file://crates/win/src/focus.rs#L138-L246)
- [window.rs:1-60](file://crates/win/src/window.rs#L1-L60)
- [vk.rs:37-110](file://crates/win/src/vk.rs#L37-L110)

## Conclusion

The trio `focus.rs`, `window.rs`, and `vk.rs` each expose a single, well-scoped slice of Win32 with clear contracts:

- `focus.rs` gates the entire translation pass at step 0 by checking foreground window class and process name against small, tested tables, and deliberately fails softly on process access denial so one uncooperative process cannot break the pass.
- `window.rs` solves a concrete clipboard ownership race by providing a per-thread message-only owner window registered once per process.
- `vk.rs` implements the round-trip mapping between Windows virtual keys and platform-independent `PhysicalKey` values, with a documented asymmetry where `encode` uppercases characters but `decode` preserves them, and a known limitation that non-US-layout character ranges must be handled by remapping tables elsewhere.

Together they keep the low-level platform details isolated and testable while the rest of the pipeline operates on stable, shared types from `switch-core`.

[No sources needed since this section summarizes without analyzing specific files]

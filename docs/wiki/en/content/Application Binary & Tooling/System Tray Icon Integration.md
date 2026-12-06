# System Tray Icon Integration

<cite>
**Referenced Files in This Document**
- [tray.rs](file://crates/app/src/tray.rs)
- [main.rs](file://crates/app/src/main.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [console_window.rs](file://crates/win/src/console_window.rs)
- [Cargo.toml](file://crates/app/Cargo.toml)
- [make-tray-icons.py](file://tools/make-tray-icons.py)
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

This document describes the Windows-only system tray icon feature implemented in `crates/app/src/tray.rs`. The tray is not cosmetic: because pre-release builds start without any console window, the tray icon is the **only** way for a user to pause/resume the engine or quit the program when the application was launched by double-clicking `switch.exe`. Without it, the only recourse would be an outright `taskkill`.

The tray implements a dual-UX model driven entirely by which mouse button is pressed:

| Action | Mouse Input | Behavior |
| --- | --- | --- |
| Toggle pause/resume | Left click (button up) | Flips the engine's `enabled` flag; the icon redraws and tooltip changes |
| Open context menu | Right click | Shows three entries: set single hotkey, set double hotkey, quit |

Both behaviors are gated behind `#[cfg(windows)]`, because macOS and Linux use completely different tray libraries and no equivalent integration point exists there. The relevant dependency is declared under a conditional block in `crates/app/Cargo.toml`: `tray-icon = "0"`, plus the `windows` crate used for `PostThreadMessageW` / `PostQuitMessage`.

At its heart, `spawn(journal, engine)` creates a dedicated thread that owns a message-only window whose message pump (`GetMessageW` loop) lets the `tray-icon` crate's window procedure run. A `thread_local` slot stores the `TrayIcon` handle so the global `set_event_handler` callbacks can update it — crucially because `TrayIcon` is built on `Rc` and therefore is not `Send`, so it cannot live behind a `Mutex`. The handler flips the `Arc<Mutex<Engine>>` enabled flag while the hook thread sits blocked in `backend.listen(handler)`, and the whole thing participates in the restart flow via `quit()` / `shutdown()`, which `restart_self()` calls before spawning the new process so a dead icon does not linger above the fresh instance.

A companion asset pipeline lives in `tools/make-tray-icons.py`. It draws two 32×32 states (green arrow "encoding works", yellow slash-over arrow "paused") using Pillow at 4× supersampling then downscaling with LANCZOS, writes exactly `32*32*4` bytes RGBA to `crates/app/assets/tray-on.rgba` and `crates/app/assets/tray-off.rgba` (consumed by `include_bytes!`), and emits `.sandbox/tray-*.png` previews.

**Section sources**
- [tray.rs:1-60](file://crates/app/src/tray.rs#L1-L60)
- [main.rs:1-60](file://crates/app/src/main.rs#L1-L60)
- [Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)

## Project Structure

The tray feature spans four layers inside the repository:

```mermaid
graph TB
    subgraph "App Layer (crates/app)"
        MAIN["main.rs<br/>spawn + IPC handler + restart"]
        TRAY["tray.rs<br/>spawn / quit / toggle / menu"]
        RECORD["record.rs<br/>--set-hotkey recorder"]
        ASSETS["assets/*.rgba<br/>embedded RGBA PNG data"]
    end

    subgraph "Core (crates/core)"
        ENGINE["engine.rs<br/>Engine::set_enabled / is_enabled"]
        JOURNAL["journal.rs<br/>Journal::line"]
    end

    subgraph "Win (crates/win)"
        WINLIB["lib.rs<br/>stop_listen / listen"]
        IPC["ipc.rs<br/>Signal post / shutdown"]
        HOOK["hook.rs<br/>listen blocks here"]
        CONSOLE_WIN["console_window.rs<br/>set_title / raise / balloon protocol"]
    end

    subgraph "Tools (tools/)"
        PY["make-tray-icons.py<br/>Pillow generator"]
    end

    MAIN --> TRAY
    MAIN --> RECORD
    TRAY --> ENGINE
    TRAY --> JOURNAL
    TRAY --> CONSOLE_WIN
    MAIN --> ENGINE
    MAIN --> IPC
    IPC --> WINLIB
    WINLIB --> HOOK
    PY -.-> ASSETS
    TRAY -. reads .bytes .-> ASSETS
```

**Diagram sources**
- [tray.rs:1-60](file://crates/app/src/tray.rs#L1-L60)
- [main.rs:1-60](file://crates/app/src/main.rs#L1-L60)
- [engine.rs:1-60](file://crates/core/src/engine.rs#L1-L60)
- [lib.rs:1-53](file://crates/win/src/lib.rs#L1-L53)
- [console_window.rs:1-469](file://crates/win/src/console_window.rs#L1-L469)

**Section sources**
- [tray.rs:1-60](file://crates/app/src/tray.rs#L1-L60)
- [main.rs:1-60](file://crates/app/src/main.rs#L1-L60)
- [Cargo.toml:1-21](file://crates/app/Cargo.toml#L1-L21)

## Core Components

### `spawn(journal, engine)`

`spawn` is the public entry point invoked from `run()` after the `Engine` is constructed but before the low-level keyboard hook starts listening. Its responsibilities are:

1. Build a named thread ("switch-tray") executing `run(journal, engine)`.
2. Record the resulting `JoinHandle` in the static `WORKER` so `quit()` can wait for it.

Errors during spawn are intentionally dropped — an absent tray icon should never prevent key interception.

**Section sources**
- [tray.rs:105-115](file://crates/app/src/tray.rs#L105-L115)
- [main.rs:365-385](file://crates/app/src/main.rs#L365-L385)

### Message-Only Window Pump

The `run()` function constructs the `Menu`, appends item IDs `SET_HOTKEY`, `SET_DOUBLE_HOTKEY`, and `QUIT`, then builds a `TrayIconBuilder` with `with_menu_on_left_click(false)` so left clicks act as toggles rather than opening the menu. The `TrayIconEvent::set_event_handler` callback:

- Swallows double-left to suppress the immediate `Up` event that follows a Win32 double-click.
- On left-button `Up`, calls `toggle(&journal, &engine, &suppress)`.

After storing the `TrayIcon` into the `TRAY` `thread_local` slot and registering `THREAD_ID`, the loop dispatches messages until `GetMessageW` returns ≤ 0 (i.e., `WM_QUIT`). This is required because the `tray-icon` crate owns a window procedure, and Windows routes notifications to `GetMessageW` of the thread that created the icon.

**Section sources**
- [tray.rs:190-320](file://crates/app/src/tray.rs#L190-L320)

### `quit()` / Shutdown Entry Points

`quit()` performs a two-step teardown:

1. Swap out `THREAD_ID` (reset to 0) and, if non-zero, call `PostThreadMessageW(WM_QUIT, …)` to the tray thread — this unblocks the `GetMessageW` loop since `PostQuitMessage` only works "from within".
2. Take and join the stored worker handle, which drops the `TrayIcon` and removes it from the shell notification area.

`tray::quit()` is called inside `restart_self()`, right after `switch_win::ipc::shutdown()`, and before spawning the child process. The ordering is deliberate: closing the message-only window and removing the icon first ensures the new instance doesn't pick up the stale one.

The IPC handler in `main.rs` also invokes `switch_win::stop_listen()` from within the `Reload` branch, letting the hook thread's `listen` loop return so `run()` releases the instance mutex.

**Section sources**
- [tray.rs:117-135](file://crates/app/src/tray.rs#L117-L135)
- [main.rs:225-290](file://crates/app/src/main.rs#L225-L290)
- [lib.rs:40-51](file://crates/win/src/lib.rs#L40-L51)

### Engine Integration via `Arc<Mutex<Engine>>`

The tray holds an `Arc<Mutex<Engine>>` clone passed from `main.rs`. In `toggle()`, it:

1. Checks and clears the `suppress` atomic flag (double-click guard).
2. Acquires the engine lock, reads `is_enabled()`, and calls `set_enabled(!enabled)`.
3. Builds the new icon via `icon(!enabled)` and calls `tray.set_icon(Some(picture))`.
4. Refreshes the tooltip via `tray.set_tooltip(Some(tooltip(enabled)))`.

Because `Engine::set_enabled(on)` zeroes the internal state when turned off (so keys held during the pause don't resurface), the flip happens atomically with respect to the hook thread — even though `backend.listen(handler)` is blocking, the mutex serializes access from both threads.

**Section sources**
- [tray.rs:322-358](file://crates/app/src/tray.rs#L322-L358)
- [engine.rs:96-125](file://crates/core/src/engine.rs#L96-L125)

### Context Menu Entries

`MenuEvent::set_event_handler` handles three identifiers:

| ID | Title | Effect |
| --- | --- | --- |
| `SET_HOTKEY` | "Назначить одиночный хоткей" | Launches a new `cmd.exe`-backed console running the same exe with `--set-hotkey` |
| `SET_DOUBLE_HOTKEY` | "Назначить двойной хоткей" | Same, with `--set-double-hotkey` |
| `QUIT` | "Выход" | Sets a `quit` flag and posts `WM_QUIT` so `GetMessageW` returns |

The record spawner is deduplicated, but deduplication no longer means "drop the click". The static `RECORD: Mutex<Option<(Child, String)>>` holds the live `cmd.exe` child together with the marker token of its window. While that child is alive (`child.try_wait()` returns `Ok(None)`), a second click on the same menu entry raises the existing window instead of launching a second recorder: `switch_win::console_window::raise(&token)` runs, the journal gets `tray: окно записи уже открыто (<flag>, токен <token>) — поднимаем: <protocol>`, and the balloon "Окно записи поднято" tells the user the recorder is still waiting in that same window. A `Ok(Some(_))` (process gone) or an error clears the slot first, so the click then starts a fresh window.

The token is minted by the tray, not by the recorder: `format!("{}-{}", std::process::id(), RECORD_SEQ.fetch_add(1, Ordering::SeqCst) + 1)` — the tray pid plus a monotonic counter, because a pid alone cannot tell the first record window from the second one after a restart. It travels down the process chain as `--record-token <token>` on the child's command line. Only the holder of the token can find the window again, and the window belongs to none of our processes: `cmd.exe` gets a terminal host, and under ConPTY `GetConsoleWindow()` answers with the invisible `PseudoConsoleWindow` service window instead of anything on screen, so searching by pid is pointless by construction.

After a successful spawn the raise is not done inline: a detached thread named `switch-record-raise` calls `raise_after_spawn(&token)`, which polls for the marker up to `SPAWN_ATTEMPTS = 30` times with `SPAWN_STEP_MS = 100` (the host rewrites its title asynchronously, so the marker is not there the instant the child starts) and then walks the raise chain. The tray thread returns to its `GetMessageW` pump immediately and keeps answering clicks while that thread waits.

**Section sources**
- [tray.rs:58-68](file://crates/app/src/tray.rs#L58-L68)
- [tray.rs:221-357](file://crates/app/src/tray.rs#L221-L357)
- [tray.rs:435-450](file://crates/app/src/tray.rs#L435-L450)
- [console_window.rs:258-329](file://crates/win/src/console_window.rs#L258-L329)

## Architecture Overview

The following diagram maps the runtime interaction between the main thread, the tray thread, and the hook backend.

```mermaid
sequenceDiagram
    participant Main as "main.rs run()"
    participant TrayT as "tray thread run()"
    participant Win as "Win32 GetMessageW"
    participant Engine as "Arc<Mutex<Engine>>"
    participant Hook as "backend.listen(handler)"

    Main->>TrayT: spawn(journal, engine)
    TrayT->>TrayT: build Menu + TrayIconBuilder
    TrayT->>Win: message-only window pump
    TrayT->>Engine: store Arc in thread_local TRAY
    Note over TrayT,Win: loop waits for WM_QUIT

    Main->>Hook: backend.listen(handler)
    Hook-->>Main: blocked (hook processing)

    alt Left click (button up)
        Win->>TrayT: TrayIconEvent::Click(Left, Up)
        TrayT->>Engine: lock -> is_enabled()
        Engine-->>TrayT: bool
        TrayT->>Engine: set_enabled(!enabled)
        TrayT->>TrayT: set_icon / set_tooltip
        TrayT-->>Win: continue waiting
    end

    alt Quit menu item
        Win->>TrayT: MenuEvent::QUIT
        TrayT->>TrayT: quit.store(true)
        TrayT->>Win: PostQuitMessage(0)
        Win->>TrayT: GetMessageW <= 0
        TrayT->>Hook: switch_win::stop_listen()
        TrayT-->>Main: join() returns
    end

    alt Reload signal
        Main->>TrayT: PostThreadMessageW(WM_QUIT)
        Win->>TrayT: GetMessageW <= 0
        TrayT->>Hook: stop_listen()
    end
```

**Diagram sources**
- [tray.rs:190-320](file://crates/app/src/tray.rs#L190-L320)
- [main.rs:365-473](file://crates/app/src/main.rs#L365-L473)
- [engine.rs:96-125](file://crates/core/src/engine.rs#L96-L125)

## Detailed Component Analysis

### Component: Tray Message Loop and Icon State Machine

```mermaid
flowchart TD
    Start(["spawn() → run()"]) --> Menu["Build Menu with<br/>SET_HOTKEY, SET_DOUBLE_HOTKEY, QUIT"]
    Menu --> Icon["icon(false) → 'on' icon"]
    Icon --> Builder["TrayIconBuilder<br/>with_menu_on_left_click(false)<br/>tooltip(tooltip(true))"]
    Builder --> TrayOk{"build() ok?"}
    TrayOk -->|No| LogErr["journal.line('tray error: ...')"] --> Exit
    TrayOk -->|Yes| Store["TRAY slot = tray.clone()"]
    Store --> Handler["set_event_handler:<br/>DoubleClick.Left=suppress<br/>Click(Left,Up)=toggle()"]
    Handler --> MenuHandler["MenuEvent::set_event_handler:<br/>QUIT / SET_HOTKEY / SET_DOUBLE_HOTKEY"]
    MenuHandler --> ThreadId["THREAD_ID = GetCurrentThreadId()"]
    ThreadId --> Pump["GetMessageW loop"]
    Pump --> Event{"GetMessage result"}
    Event -->|"Translate/Dispatch, > 0"| Pump
    Event -->|"<= 0 (WM_QUIT)"| CheckQuit{"quit flag?"}
    CheckQuit -->|Yes| StopListen["switch_win::stop_listen()"] --> DropIcon["drop(tray)"] --> Exit
    CheckQuit -->|No| DropIcon --> Exit
```

**Diagram sources**
- [tray.rs:190-320](file://crates/app/src/tray.rs#L190-L320)

### Component: `toggle()` — State Flip and Redraw

`toggle()` is the single place where the tray changes application behavior. The flow below captures its logic:

```mermaid
flowchart TD
    Entry(["toggle(journal, engine, suppress)"]) --> SuppressCheck{"suppress.swap(false)?"}
    SupressCheck -->|true| ReturnEarly(["return — ignored double-click"])
    SupressCheck -->|false| LockEngine["engine.lock()"]
    LockEngine --> LockOk{"guard acquired?"}
    LockOk -->|No| LogPoisoned["log 'двигок недоступен'<br/>return"]
    LockOk -->|Yes| ReadFlag["next = !guard.is_enabled()"]
    ReadFlag --> SetFlag["guard.set_enabled(next)"]
    SetFlag --> BuildIcon["icon(!enabled)"]
    BuildIcon --> IconOk{"ok?"}
    IconOk -->|No| LogIconErr["log icon error"] --> Return
    IconOk -->|Yes| GetSlot["TRAY slot.borrow().clone()"]
    GetSlot --> SlotOk{"slot present?"}
    SlotOk -->|No| LogNoSlot["log 'иконка недоступна'"] --> Return
    SlotOk -->|Yes| SetIcon["tray.set_icon(Some(picture))"]
    SetIcon --> SetTooltip["tray.set_tooltip(Some(tooltip(enabled)))"]
    SetTooltip --> LogState["journal.log toggle state"]
    LogState --> Return(["return"])
```

**Diagram sources**
- [tray.rs:322-358](file://crates/app/src/tray.rs#L322-L358)

### Component: `spawn_record()` — One Window, Found by Its Title Marker

```mermaid
flowchart TD
    Click(["MenuEvent: SET_HOTKEY / SET_DOUBLE_HOTKEY"]) --> Lock["RECORD.lock()"]
    Lock --> State{"child.try_wait()"}
    State -->|"Ok(None) — window alive"| Raise["console_window::raise(token)"]
    Raise --> LogRaise["journal: 'окно записи уже открыто … поднимаем: …'"]
    LogRaise --> BalloonUp["balloon: 'Окно записи поднято'"] --> End(["return — no second recorder"])
    State -->|"Ok(Some(_)) or Err"| Reset["slot = None"]
    Reset --> Token["token = pid + RECORD_SEQ counter"]
    Token --> Spawn["cmd.exe /c chcp 65001 >nul & switch.exe <flag> --record-token <token> & echo. & pause<br/>CREATE_NEW_CONSOLE"]
    Spawn -->|Ok| BalloonOpen["journal + balloon: 'Окно записи открыто'"]
    BalloonOpen --> Thread["thread 'switch-record-raise'<br/>raise_after_spawn(token): up to 30 × 100 ms"]
    Thread --> LogRaise2["journal: 'подъём окна записи (токен …): …'"]
    Spawn -->|Err| BalloonFail["journal error + balloon: 'Окно записи не открыто'"]
```

The raise itself is a chain, not a single call, because the window is somebody else's. `raise()` first looks for the top-level window whose title contains the marker `#QEXSW<token>#` (`EnumWindows`, match by *contains* — Windows Terminal appends the profile name to titles); it retries `SEARCH_ATTEMPTS = 12` times with `SEARCH_STEP_MS = 25`, since the host applies a new title asynchronously. If the marker never appears, the module falls back to its own `GetConsoleWindow()` handle.

Then `attempt()` runs the escalation, checking `GetForegroundWindow()` after every step and comparing it against the target both directly and through `GetAncestor(…, GA_ROOT)` — the focus may sit on a child element of the terminal, in which case the top-level window is still ours:

1. `ShowWindow(SW_RESTORE)` when `IsIconic()` says the window is minimized.
2. `BringWindowToTop` followed by `SetForegroundWindow`.
3. `SwitchToThisWindow`, the shell's task-switching entry point, which is not bound by the foreground-lock rules.
4. If the window still is not in front: `FlashWindowEx(FLASHW_ALL, 3)` as a fallback so the user can at least find it by eye.

Return values of these functions are deliberately ignored as success signals — Windows denies foreground rights routinely, and treating a refusal as failure would hide the case where `SwitchToThisWindow` still delivered. The outcome and the full protocol of attempts are written to the journal as a single ` → `-joined line, which is the only way to tell afterwards which call actually worked.

**Diagram sources**
- [tray.rs:238-357](file://crates/app/src/tray.rs#L238-L357)
- [console_window.rs:157-179](file://crates/win/src/console_window.rs#L157-L179)
- [console_window.rs:263-363](file://crates/win/src/console_window.rs#L263-L363)

**Section sources**
- [tray.rs:58-68](file://crates/app/src/tray.rs#L58-L68)
- [console_window.rs:1-33](file://crates/win/src/console_window.rs#L1-L33)

### Component: Asset Pipeline — `tools/make-tray-icons.py`

The generator produces exactly two files consumed at compile time. Its design decisions are documented directly in the script header and comments.

| Aspect | Detail |
| --- | --- |
| Output size | `SIZE = 32`; supersampled at `SCALE = 4` → `(128, 128)` canvas |
| Downsampling | `Image.LANCZOS` to 32×32 |
| Alpha policy | `small.putalpha(255)` forces full opacity |
| Raw bytes written | Exactly `32*32*4` RGBA per file |
| Output paths | `crates/app/assets/tray-on.rgba`, `crates/app/assets/tray-off.rgba` |
| Preview path | `.sandbox/tray-on.png`, `.sandbox/tray-off.png` (nearest-neighbor scaled ×4) |
| Rebuild command | `python tools/make-tray-icons.py` followed by a rebuild of `switch-app` |

**Section sources**
- [make-tray-icons.py:1-97](file://tools/make-tray-icons.py#L1-L97)

#### Color Constants and Drawing Helpers

| Constant | Value | Meaning |
| --- | --- | --- |
| `BG` | `(16, 23, 32, 255)` | Dark background plate shared by both states — prevents icon "jumping" |
| `ON_ARROW` | `(61, 220, 130, 255)` | Green double arrow ↔ — encoding works |
| `OFF_ARROW` | `(240, 176, 32, 255)` | Yellow double arrow ↔ — paused state, distinguished by color alone |
| `SLASH` | `(226, 68, 68, 255)` | Red strike-through line over the arrow |
| `SLASH_HALO` | `BG` | Background-colored groove behind the red line |

Helper functions:

| Helper | Purpose |
| --- | --- |
| `u(v)` | Layout units → pixels (`v * SCALE`) |
| `key(d)` | Rounded-rectangle background plate filling the canvas |
| `arrow(d, color)` | Draws the horizontal double arrow ←→ shaft plus left/right polygons |
| `slash(d)` | Two-line stroke: wide BG-colored groove, then a narrower `SLASH` line |
| `build(off)` | Assembles a state: `key` → `arrow` (off-arrow if `off`, else on-arrow) → optional `slash` → resize with LANCZOS → force alpha 255 |

**Section sources**
- [make-tray-icons.py:38-97](file://tools/make-tray-icons.py#L38-L97)

#### Why Fully Opaque Background

The critical detail is documented in the script header and enforced in `build()`: Windows reads the `HICON` AND-mask as **one byte per pixel**, not one bit. Consequently it consumes only the first 128 mask bytes, taking the "transparent/non-transparent" decision for entire rows from the alpha of the first few rows. With semi-transparent pixels this tears chunks out of the image. With `alpha = 255` everywhere the AND-mask is zero and the icon renders exactly as drawn. This is why `small.putalpha(255)` is mandatory.

**Section sources**
- [make-tray-icons.py:1-35](file://tools/make-tray-icons.py#L1-L35)
- [make-tray-icons.py:73-90](file://tools/make-tray-icons.py#L73-L90)

### Component: Restart Flow

The restart sequence ensures a clean handoff so no dead tray icon lingers above the freshly launched listener:

```mermaid
sequenceDiagram
    participant Caller as "Config write side"
    participant Main as "main.rs send_signal"
    participant IPC as "switch_win::ipc"
    participant OldProc as "Old listener process"
    participant TrayOld as "tray::quit()"
    participant NewProc as "New switch.exe"

    Caller->>Main: --signal reload
    Main->>IPC: post(Reload)
    IPC->>OldProc: WM_USER signal delivered
    OldProc->>OldProc: RESTART.store(true)
    OldProc->>IPC: ipc.shutdown()
    OldProc->>TrayOld: tray::quit()
    TrayOld->>TrayOld: PostThreadMessageW(WM_QUIT)
    TrayOld->>OldProc: tray thread joins, icon removed
    OldProc->>OldProc: spawn(child with same args)
    OldProc->>OldProc: exit (RESTART == true → restart_self again? No, already done)
    NewProc->>IPC: ipc.spawn(monitor)
    NewProc->>IPC: IPC handler sees Reload, sets RESTORE
    NewProc->>OldProc: (old exited by then)
```

Key ordering guarantees from the source comments:

- `restart_self()` calls `switch_win::ipc::shutdown()` then `tray::quit()` **before** spawning the child. If it spawned first, the new process's `FindWindowExW` could match the exiting parent's window class, leaving a dead icon above the living one.
- `tray::quit()` posts `WM_QUIT` to the tray thread; `GetMessageW` returns ≤ 0, the loop exits, and `stop_listen()` wakes the hook thread.
- `DETACHED_PROCESS` = `0x0000_0008` (corrected from `0x0000_0010`, which was `CREATE_NEW_CONSOLE`); combined with `CREATE_NEW_PROCESS_GROUP = 0x0000_0200`.

**Section sources**
- [main.rs:225-290](file://crates/app/src/main.rs#L225-L290)
- [tray.rs:117-135](file://crates/app/src/tray.rs#L117-L135)

## Dependency Analysis

The following diagram shows how the tray module depends on other crates and how those dependencies compose.

```mermaid
graph LR
    SWITCH_APP["switch-app (crate/app)"]
    SWITCH_WIN["switch-win (crate/win)"]
    SWITCH_CORE["switch-core (crate/core)"]
    TRAY_ICON["tray-icon (external)"]
    WINDOWS_CRATE["windows (external)"]
    PILLOW["Pillow (dev tool)"]
    EMB_BYTES["include_bytes! assets"]

    SWITCH_APP --> SWITCH_WIN
    SWITCH_APP --> SWITCH_CORE
    SWITCH_APP -.cfg(windows).-> TRAY_ICON
    SWITCH_APP -.cfg(windows).-> WINDOWS_CRATE
    SWITCH_APP --> EMB_BYTES
    TRAY_ICON -.uses.-> WINDOWS_CRATE
    TRAY_ICON --> WINDOWS_CRATE
    PILLOW -.generates.-> EMB_BYTES
```

**Diagram sources**
- [Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)
- [tray.rs:60-70](file://crates/app/src/tray.rs#L60-L70)
- [make-tray-icons.py:1-20](file://tools/make-tray-icons.py#L1-L20)

**Section sources**
- [Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)
- [tray.rs:60-70](file://crates/app/src/tray.rs#L60-L70)

## Performance Considerations

- **`set_event_handler` over polling.** The module comment explains why a global `set_event_handler` was chosen over polling `TrayIconEvent::receiver()`: empirical testing on 2026-12-05 showed eight state transitions accumulated within a single millisecond. Because the shell delivers notifications through `SendMessage` to the window procedure while `GetMessageW` still blocks, posted events were batched and processed all at once upon the next real posted message — a pair of clicks returning the state to its original value ("clicking, nothing changed"). The library's handler runs synchronously from the window procedure, so the event queue drains immediately.
- **Mutex overhead.** Every toggle acquires `Mutex<Engine>`; the engine's `on_key` also locks it. Both are bounded (per-click / per-event) and trivial compared to clipboard capture and subprocess spawning.
- **Icon allocation.** `icon(...)` allocates a `Vec<u8>` copy of the embedded bytes each time. This is negligible relative to a UI redraw and keeps `Icon` free of `Sync` requirements in the global closure.
- **Suppressed double-click.** The `suppress` atomic avoids two `toggle()` calls per double-click, halving unnecessary locking work.
- **Record window deduplication.** The `RECORD` static guard prevents a runaway chain of recorder processes if the user rapidly repeats menu cycles: a repeat click raises the existing window instead of spawning another recorder. The marker wait and the raise chain run on the separate `switch-record-raise` thread, so the tray's `GetMessageW` pump never sleeps for the up-to-3-second search; the inline raise on a second click is bounded by `SEARCH_ATTEMPTS × SEARCH_STEP_MS` = 300 ms.

**Section sources**
- [tray.rs:1-40](file://crates/app/src/tray.rs#L1-L40)
- [tray.rs:137-188](file://crates/app/src/tray.rs#L137-L188)
- [tray.rs:322-358](file://crates/app/src/tray.rs#L322-L358)

## Troubleshooting Guide

### Tray Icon Never Appears

| Symptom | Likely Cause | Resolution |
| --- | --- | --- |
| No icon, process hangs | Running under `--selftest` | `--selftest` intentionally skips tray creation; `run()` gates `tray::spawn(...)` with `if opts.selftest.is_none()` |
| No icon, process seems fine | GUI process has no console | The binary is marked `#![cfg_attr(windows, windows_subsystem = "windows")]`. Standard handles are prepared via `prepare_stdio`; errors must be read from the journal file (`--print-log`) rather than stdout |
| No icon, icon flickers then gone | Stale `*.rgba` assets | Regenerate: `python tools/make-tray-icons.py`, then rebuild `switch-app` |
| No icon, crash on load | Asset size mismatch | The generator must produce exactly `32*32*4` bytes; the module's `ICON_SIZE` constant must match |

### Other Common Issues

| Symptom | Cause | Resolution |
| --- | --- | --- |
| Left click opens menu instead of toggling | `with_menu_on_left_click(false)` not applied | Ensure `tray.rs` builds the `TrayIconBuilder` with this flag (it is set in `run()`) |
| Double click has no effect | Suppress flag logic expected | The double-click handler stores `suppress = true`; the subsequent `Up` event is skipped by `toggle` |
| Recorder window spawns many copies | `RECORD` slot poisoning | The static is guarded by `Mutex<Option<(Child, String)>>`; a poisoned lock logs `tray error: состояние окна записи не узнать`, resets the slot and lets the click start a fresh window |
| Second click reports "window raised" but nothing appears | Foreground rights denied to a foreign window | `raise()` logs its full protocol (`по маркеру → BringWindowToTop → SetForegroundWindow=… → SwitchToThisWindow → итог: foreground=…`). Windows refusing the foreground is normal; the fallback is `FlashWindowEx` blinking three times, so look for a blinking taskbar entry, and note the title carries the `#QEXSW<token>#` marker |
| Marker never found in the title | Recorder not started, or title not yet rewritten by the host | The marker is written by the child (`record_and_save` → `console_window::set_title`), not by the tray; check the journal for `record: токен окна <token> заголовок=<true|false>`. `заголовок=false` with `консоли нет` means the child has no console at all |
| Reload signal applied to wrong instance | IPC window lookup | `send_signal` targets the first matching window via `switch_win::ipc::post`; ensure only one listener holds the instance mutex |
| Quit leaves icon | `get_message` loop didn't receive `WM_QUIT` | `quit()` posts via `PostThreadMessageW` using the recorded `THREAD_ID`; verify `THREAD_ID` was non-zero (it is reset to 0 at loop exit) |

**Section sources**
- [tray.rs:105-135](file://crates/app/src/tray.rs#L105-L135)
- [tray.rs:190-320](file://crates/app/src/tray.rs#L190-L320)
- [console_window.rs:279-363](file://crates/win/src/console_window.rs#L279-L363)
- [make-tray-icons.py:1-35](file://tools/make-tray-icons.py#L1-L35)

## Conclusion

The Windows system tray is a purpose-built, minimal UI for pausing/resuming and quitting the switch listener when no console window exists. It achieves this by:

- Creating a dedicated tray thread with a `GetMessageW`-driven message-only window so the `tray-icon` crate's window procedure can run alongside the hook's own message pump.
- Holding an `Arc<Mutex<Engine>>` so `toggle()` can safely flip the `enabled` flag while `backend.listen(handler)` blocks.
- Using `arc<Mutex<TrayIcon>>` via a `thread_local` slot to avoid making `TrayIcon` `Send`.
- Integrating tightly with the restart flow: `tray::quit()` is called before `restart_self()` spawns the child, and `PostThreadMessageW` unblocks the tray thread so it can release the hook via `stop_listen()`.
- Embedding pre-generated 32×32 RGBA icons (`include_bytes!("../assets/tray-*.rgba")`) produced by `tools/make-tray-icons.py`, which uses Pillow, 4× supersampling, LANCZOS downscaling, and forces fully opaque alpha so Windows' one-byte-per-pixel AND-mask does not tear the image.
- Keeping exactly one record window per session: `RECORD` pairs the live child with its title marker, a repeat menu click raises that window through `switch_win::console_window` (search by `#QEXSW<token>#`, escalation, then balloon), and the wait for the marker happens off the tray thread so the icon stays responsive.

Regenerating artwork requires running the Python script and rebuilding `switch-app`; otherwise the embedded bytes stay stale.

[No sources needed since this section summarizes without analyzing specific files]

# System Tray Icon Integration

<cite>
**Referenced Files in This Document**
- [tray.rs](file://crates/app/src/tray.rs)
- [main.rs](file://crates/app/src/main.rs)
- [engine.rs](file://crates/core/src/engine.rs)
- [lib.rs](file://crates/win/src/lib.rs)
- [Cargo.toml](file://Cargo.toml)
- [make-tray-icons.py](file://tools/make-tray-icons.py)
</cite>

## Table of Contents
1. [Introduction](#introduction)
2. [Project Structure](#project-structure)
3. [Core Components](#core-components)
4. [Architecture Overview](#architecture-overview)
5. [Detailed Component Analysis](#detailed-component-analysis)
6. [Balloon Confirmation UX](#balloon-confirmation-ux)
7. [Dependency Analysis](#dependency-analysis)
8. [Performance Considerations](#performance-considerations)
9. [Troubleshooting Guide](#troubleshooting-guide)
10. [Conclusion](#conclusion)

## Introduction

This document describes the Windows-only system tray icon feature implemented in `crates/app/src/tray.rs`. The tray is not cosmetic: because pre-release builds start without any console window, the tray icon is the **only** way for a user to pause/resume the engine or quit the program when the application was launched by double-clicking `switch.exe`. Without it, the only recourse would be an outright `taskkill`.

The tray implements a dual-UX model driven entirely by which mouse button is pressed:

| Action | Mouse Input | Behavior |
| --- | --- | --- |
| Toggle pause/resume | Left click (button up) | Flips the engine's `enabled` flag; the icon redraws and tooltip changes; a balloon confirms the result |
| Open context menu | Right click | Shows entries for assigning a single hotkey, assigning a double hotkey, the three layout checkboxes, "Запускать при входе в систему", and quit — which asks "Да/Нет" before it stops anything |

Both behaviors are gated behind `#[cfg(windows)]`, because macOS and Linux use completely different tray libraries and no equivalent integration point exists there. The relevant dependency is declared under a conditional block in `crates/app/Cargo.toml`: `tray-icon = "0"`, plus the `windows` crate used for `PostThreadMessageW` / `PostQuitMessage` and for `Shell_NotifyIconW(NIM_MODIFY, NIF_INFO)`.

At its heart, `spawn(journal, engine, config)` creates a dedicated thread that owns a message-only window whose message pump (`GetMessageW` loop) lets the `tray-icon` crate's window procedure run. A `thread_local` slot stores the `TrayIcon` handle so the global `set_event_handler` callbacks can update it — crucially because `TrayIcon` is built on `Rc` and therefore is not `Send`, so it cannot live behind a `Mutex`. The handler flips the `Arc<Mutex<Engine>>` enabled flag while the hook thread sits blocked in `backend.listen(handler)`, and the whole thing participates in the restart flow via `quit()` / `shutdown()`, which `restart_self()` calls before spawning the new process so a dead icon does not linger above the fresh instance.

Every visible outcome of tray interaction — successful toggle, a failed settings-window spawn, and a poisoned engine mutex — now fires a balloon confirmation targeting the existing icon; an already-open settings window is raised instead of explained. The implementation captures the icon's `(hWnd, uID)` pair in static atomics (`TRAY_HWND`, `TRAY_UID`) so Win32 `Shell_NotifyIconW(NIM_MODIFY, NIF_INFO)` can target the existing icon without a public API from `tray-icon` 0.28.

A companion asset pipeline lives in `tools/make-tray-icons.py`. It draws two 32×32 states (green arrow "encoding works", yellow slash-over arrow "paused") using Pillow at 4× supersampling then downscaling with LANCZOS, writes exactly `32*32*4` bytes RGBA to `crates/app/assets/tray-on.rgba` and `crates/app/assets/tray-off.rgba` (consumed by `include_bytes!`), and emits `.sandbox/tray-*.png` previews.

**Section sources**
- [tray.rs:1-87](file://crates/app/src/tray.rs#L1-L87)
- [main.rs:1-60](file://crates/app/src/main.rs#L1-L60)
- [Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)

## Project Structure

The tray feature spans four layers inside the repository:

```mermaid
graph TB
    subgraph "App Layer (crates/app)"
        MAIN["main.rs<br/>spawn + IPC handler + restart"]
        TRAY["tray.rs<br/>spawn / quit / toggle / menu / balloons"]
        WINDOW["switch-ui.exe<br/>settings window spawned by the tray"]
        ASSETS["assets/*.rgba<br/>embedded RGBA PNG data"]
    end

    subgraph "Core (crates/core)"
        ENGINE["engine.rs<br/>Engine::set_enabled / is_enabled"]
        JOURNAL["journal.rs<br/>Journal::line"]
        REC["record.rs<br/>--set-hotkey recording (core)"]
    end

    subgraph "Win (crates/win)"
        WINLIB["lib.rs<br/>stop_listen / listen"]
        IPC["ipc.rs<br/>Signal post / shutdown"]
        HOOK["hook.rs<br/>listen blocks here"]
    end

    subgraph "Tools (tools/)"
        PY["make-tray-icons.py<br/>Pillow generator"]
    end

    MAIN --> TRAY
    TRAY --> WINDOW
    MAIN --> REC
    TRAY --> ENGINE
    TRAY --> JOURNAL
    MAIN --> ENGINE
    MAIN --> IPC
    IPC --> WINLIB
    WINLIB --> HOOK
    PY -.-> ASSETS
    TRAY -. reads .bytes .-> ASSETS
```

**Diagram sources**
- [tray.rs:1-64](file://crates/app/src/tray.rs#L1-L64)
- [main.rs:1-60](file://crates/app/src/main.rs#L1-L60)
- [engine.rs:1-60](file://crates/core/src/engine.rs#L1-L60)
- [lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)

**Section sources**
- [tray.rs:1-64](file://crates/app/src/tray.rs#L1-L64)
- [main.rs:1-60](file://crates/app/src/main.rs#L1-L60)
- [Cargo.toml:1-25](file://Cargo.toml#L1-L25)

## Core Components

### `spawn(journal, engine, config)`

`spawn` is the public entry point invoked from `run()` after the `Engine` is constructed but before the low-level keyboard hook starts listening. Its responsibilities are:

1. Build a named thread ("switch-tray") executing `run(journal, engine, config)`.
2. Pass the config path to `run()` so `toggle_flag` knows which `config.json` to rewrite; record the resulting `JoinHandle` in the static `WORKER` so `quit()` can wait for it.

Errors during spawn are intentionally dropped — an absent tray icon should never prevent key interception.

**Section sources**
- [tray.rs:334-339](file://crates/app/src/tray.rs#L334-L339)
- [main.rs:775-780](file://crates/app/src/main.rs#L775-L780)

### Message-Only Window Pump

The `run()` function constructs the `Menu`, appends the item IDs `SET_HOTKEY` and `SET_DOUBLE_HOTKEY`, then three `CheckMenuItem`s whose IDs are the configuration field names they own — `caps_switches_layout`, `recode_switches_layout`, `smart_replace` — a fourth `CheckMenuItem` whose ID is deliberately not a configuration field (`switch.autostart`, because it owns one registry value instead of a `config.json` key) and whose initial mark comes from `switch_win::autostart::state()` — a separator, and finally `QUIT`, then builds a `TrayIconBuilder` with `with_menu_on_left_click(false)` so left clicks act as toggles rather than opening the menu. When `current_exe()` or the registry read fails the item is drawn unchecked and the reason is journalled (`tray error: автозапуск не проверить: …`, `tray error: свой путь не узнать: …`): a state nobody read must not present itself as "this copy starts at logon". After building the icon, it records `tray.window_handle()` into the `TRAY_HWND` static atomics and sets `TRAY_UID` lazily through `balloon()`'s probe loop.

`TrayIconEvent::set_event_handler` callback:

- Swallows double-left to suppress the immediate `Up` event that follows a Win32 double-click.
- On left-button `Up`, calls `toggle(&journal, &engine, &suppress)`.

`MenuEvent::set_event_handler` handles `QUIT` (asks "Да/Нет" through `confirm_exit` and posts `WM_QUIT` to the same thread only after "Да"), `SET_HOTKEY` and `SET_DOUBLE_HOTKEY` (delegate to `open_settings(tab, …)`, which starts `switch-ui.exe` with `--tab hotkey` / `--tab double-hotkey` and the listener's own `--config` path), and the three check-item IDs, each of which calls `toggle_flag(&journal, &config, Flag::…)`. `AUTOSTART` goes to `toggle_autostart(&journal)`, which never opens the configuration file.

`toggle_flag` reads `config.json`, writes the new boolean, and then signals the running listener to reload; the checkbox state in the menu is re-derived from the file (`Flag::read`), not from what muda reports, because a check mark can be stale if the listener restarted with a different config.

The logon item cannot reuse that path, because its truth lives in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. `toggle_autostart` reads `autostart::state(current_exe())` first, then writes the quoted path (`autostart: записано "…\switch.exe"`) or erases whatever is recorded (`autostart: снято <значение>`), and redraws the mark from that registry state. The redraw is not cosmetic: on Windows muda inverts a `CheckMenuItem` itself at the moment of the click, so after a rejected write the check mark would keep promising a logon start that never happens until the menu is opened again. Direction is taken from the registry rather than from the drawn mark for the same reason a `Stale` entry — the path of a moved folder or of another copy — is displayed as checked: clicking it must delete the dead command, not add a second one next to it. No branch sends `Signal::Reload`, because the running engine is untouched and the value only describes the next logon; the balloon says so in words.

After storing the `TrayIcon` into the `TRAY` `thread_local` slot and registering `THREAD_ID`, the loop dispatches messages until `GetMessageW` returns ≤ 0 (i.e., `WM_QUIT`). This is required because the `tray-icon` crate owns a window procedure, and Windows routes notifications to `GetMessageW` of the thread that created the icon.

**Section sources**
- [tray.rs:578-754](file://crates/app/src/tray.rs#L578-L754)
- [tray.rs:651-733](file://crates/app/src/tray.rs#L651-L733)

### `quit()` / Shutdown Entry Points

`quit()` returns `bool` — whether the tray thread really finished inside the budget — and spends one
bounded wait on both phases at once:

1. `THREAD_ID.swap(0)`; if the id is non-zero, post `WM_QUIT` to the tray thread once (`PostQuitMessage`
   only works "from within", so a cross-thread stop needs the id).
2. `worker.is_finished()`; when the thread has ended, take the handle, join it and return. There is no
   unbounded `join()` — the thread may be sitting in the modal "Выйти?" question.

Both phases share `WAIT_TICKS = 80` × `WAIT_TICK_MS = 25` ms, so two seconds per call rather than two
seconds per phase. Two ceilings in a row cost the process 2.022 s in the ordinary case (measured
2026-12-08): the loop was hunting an id that could not reappear, because `run()` zeroes `THREAD_ID`
when the tray thread exits.

Two further mechanisms cover a request that arrives before the thread owns a message queue:

- `static QUIT_REQUESTED: AtomicBool` is set by `quit()` and cleared by `spawn()`. A thread that has
  not reached its loop cannot receive a posted message, so on entry it reads the flag and posts
  `WM_QUIT` to itself — the loop then ends before it starts.
- `THREAD_ID` is published only after a probing `PeekMessageW(…, PM_NOREMOVE)`, because a thread's
  message queue is created by the first `GetMessageW`/`PeekMessageW`. Publishing the id earlier left
  a window in which `quit()` took a real id, the post was dropped for the queue that did not exist
  yet, and the thread then sat in `GetMessageW` forever. That is the hang the worker-death restart
  measured on 2026-12-08: the journal stopped right after "worker: поднимаю новую копию" while the
  process stayed alive with a dead recoding pipeline.

When `quit()` answers `false`, the caller writes it to the journal ("restart: нить трея не вышла за
ожидание — иконка может пережить перезапуск"). The child is started anyway: a stale icon is a smaller
evil than a listener without recoding, but two icons in the tray must read as a timeout, not as a new
mystery.

`tray::quit()` is called inside `restart_self()`, right after `switch_win::ipc::shutdown()`, and before spawning the child process. The ordering is deliberate: closing the message-only window and removing the icon first ensures the new instance doesn't pick up the stale one.

The IPC handler in `main.rs` also invokes `switch_win::stop_listen()` from within the `Reload` branch, letting the hook thread's `listen` loop return so `run()` releases the instance mutex.

**Section sources**
- [tray.rs:221-227](file://crates/app/src/tray.rs#L221-L227)
- [tray.rs:352-407](file://crates/app/src/tray.rs#L352-L407)
- [tray.rs:804-833](file://crates/app/src/tray.rs#L804-L833)
- [main.rs:340-352](file://crates/app/src/main.rs#L340-L352)
- [main.rs:374-387](file://crates/app/src/main.rs#L374-L387)
- [lib.rs:47-54](file://crates/win/src/lib.rs#L47-L54)

### Exit Confirmation ("Да/Нет")

Because the shipped build starts without any window, the menu item "Выход" is the only way a person stops the listener — an accidental click must not kill it. `QUIT` therefore goes through `confirm_exit(&journal, &quit)`, which shows a system modal question with `MB_YESNO | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND` and only posts `WM_QUIT` when the answer is "Да".

The dialog is raised on its own thread (`thread::Builder::new().name("switch-tray-confirm")` around `confirm_dialog()`), never inside the menu handler. The handler runs from the tray window procedure, and a modal message box would hold that thread's queue for as long as the person reads the question — exactly the defect that earlier made clicks pile up in the event channel (see "Message-Only Window Pump"). The worker reports its decision through the shared `quit` atomic, and the tray loop exits on the next `GetMessageW`. `MB_TOPMOST | MB_SETFOREGROUND` are not decoration: the process owns no window, so without them the question sinks under the folded app and the menu click looks like silence.

`static CONFIRM: AtomicBool` guarantees a single question: `confirm_exit` opens with `CONFIRM.swap(true, …)`, and if the flag was already set it journals "tray: вопрос о выходе уже задан — повторный клик пропущен" and returns. Two modal dialogs for one intention would mean the answer to whichever one the person notices decides the process. If spawning the dialog thread fails, the flag is cleared and the process quits directly — a person who pressed "Выход" without getting a second chance should not be left with a listener that ignores the menu.

Every branch is journalled with the reason: "tray: выход подтверждён («Да» в запросе)", "tray: выход отменён человеком («Нет» в запросе)", "tray error: выход по меню невозможен — нить трея уже завершилась" (the thread id is read before spawning, because the loop zeroes it on exit and there would be nowhere to post).

**Section sources**
- [tray.rs:358-409](file://crates/app/src/tray.rs#L358-L409)
- [tray.rs:411-431](file://crates/app/src/tray.rs#L411-L431)

### Engine Integration via `Arc<Mutex<Engine>>`

The tray holds an `Arc<Mutex<Engine>>` clone passed from `main.rs`. In `toggle()`, it:

1. Checks and clears the `suppress` atomic flag (double-click guard) and takes a `TRAY` slot handle.
2. Acquires the engine lock, reads `is_enabled()`, and calls `set_enabled(!enabled)`.
3. Builds the new icon via `icon(!enabled)` and calls `tray.set_icon(Some(picture))`.
4. Refreshes the tooltip via `tray.set_tooltip(Some(tooltip(enabled)))` — the state text plus the ` · билд {BUILD}` suffix in every build except a release one.

Because `Engine::set_enabled(on)` zeroes the internal state when turned off (so keys held during the pause don't resurface), the flip happens atomically with respect to the hook thread — even though `backend.listen(handler)` is blocking, the mutex serializes access from both threads. When the engine mutex is poisoned, `toggle()` logs a descriptive error and fires a warning balloon instead of silently ignoring the click.

**Section sources**
- [tray.rs:854-923](file://crates/app/src/tray.rs#L854-L923)
- [tray.rs:634-676](file://crates/app/src/tray.rs#L634-L676)
- [tray.rs:893-976](file://crates/app/src/tray.rs#L893-L976)
- [engine.rs:228-249](file://crates/core/src/engine.rs#L228-L249)

### Context Menu Entries

`MenuEvent::set_event_handler` is process-wide, so the tray thread dispatches all seven identifiers itself:

| ID | Title | Effect |
| --- | --- | --- |
| `SET_HOTKEY` | "Назначить одиночный хоткей" | Opens the settings window at the single-hotkey tab (`switch-ui.exe --tab hotkey --config <путь>`); a balloon explains what to press next |
| `SET_DOUBLE_HOTKEY` | "Назначить двойной хоткей" | Same, with `--tab double-hotkey` |
| `caps_switches_layout` | "Менять раскладку по Caps" | Check item; toggling rewrites the config field and signals reload, then a balloon states the new behaviour |
| `recode_switches_layout` | "Менять раскладку при перекодировке" | Check item; when off, recoding substitutes clipboard characters only, without emulating the system layout switcher |
| `smart_replace` | "Умная замена" | Check item; when on, a match with nothing selected expands the word by word and rewrites only Latin runs next to Cyrillic. A selection the person made by hand is recoded as a whole either way (see "Smart replacement" below) |
| `switch.autostart` | "Запускать при входе в систему" | Check item; the mark mirrors one registry value rather than a config field. A click records the quoted path of the running `switch.exe` or removes the recorded value — including an entry left behind by a moved folder — and reports what happened in a balloon |
| `QUIT` | "Выход" | Asks "Да/Нет" through `confirm_exit`; only "Да" sets the `quit` flag and posts `WM_QUIT` so `GetMessageW` returns |

Since commit `8e7badc` the same four checkboxes are duplicated in the settings window (`switch-ui`, commands `set_flag`/`set_autostart`): the tray and the window write the same `config.json` and the same `qexSwitcher` registry value, so the state is shared — details on the “Tauri Settings Window Crate (switch-ui)” page.

The record spawner is deduplicated: it keeps a `static RECORD: Mutex<Option<Child>>`. While the previous settings window is alive, a repeated click does not start a second one and does not warn — `open_settings` grants the window the right to come to the foreground (`allow_foreground(child.id())`) and raises it by its title (`raise_by_title(SETTINGS_TITLE)`), logging "tray: окно настройки уже открыто (вкладка {tab}, pid {pid}) — поднимаю его: …". A request from a person looking at the tray is answered by focus, not by a balloon. Once `try_wait()` reports the child exited, the slot is cleared and the next click starts a fresh window. If `try_wait()` itself fails, the slot is cleared too and the failure is journalled, because an unknowable child state must not block the menu forever.

`settings_exe(journal)` looks for `switch-ui.exe` in the directory of the running `switch.exe` and nowhere else; when the file is missing the item logs "tray error: окно настройки не найдено: …", shows a balloon telling the person to build it with `cargo build --release -p switch-ui` and place it beside the listener, and returns without spawning anything — the listener and its checkboxes keep working without the settings window.

**Section sources**
- [tray.rs:173-197](file://crates/app/src/tray.rs#L173-L197)
- [tray.rs:651-733](file://crates/app/src/tray.rs#L651-L733)
- [tray.rs:854-923](file://crates/app/src/tray.rs#L854-L923)

## Architecture Overview

The following diagram maps the runtime interaction between the main thread, the tray thread, and the hook backend, including the balloon notification path.

```mermaid
sequenceDiagram
    participant Main as "main.rs run()"
    participant TrayT as "tray thread run()"
    participant Win as "Win32 GetMessageW"
    participant Engine as "Arc<Mutex<Engine>>"
    participant Hook as "backend.listen(handler)"
    participant Shell as "Windows shell balloon"

    Main->>TrayT: spawn(journal, engine, config)
    TrayT->>TrayT: build Menu + TrayIconBuilder
    TrayT->>Win: message-only window pump
    TrayT->>Engine: store Arc in thread_local TRAY
    TrayT->>Shell: set TRAY_HWND / TRAY_UID
    Note over TrayT,Win: loop waits for WM_QUIT

    Main->>Hook: backend.listen(handler)
    Hook-->>Main: blocked (hook processing)

    alt Left click (button up)
        Win->>TrayT: TrayIconEvent::Click(Left, Up)
        TrayT->>Engine: lock -> is_enabled()
        Engine-->>TrayT: bool
        TrayT->>Engine: set_enabled(!enabled)
        TrayT->>TrayT: set_icon / set_tooltip
        TrayT->>Shell: send_balloon(info balloon)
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
- [tray.rs:578-754](file://crates/app/src/tray.rs#L578-L754)
- [main.rs:401-513](file://crates/app/src/main.rs#L401-L513)
- [engine.rs:228-249](file://crates/core/src/engine.rs#L228-L249)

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
    Store --> Hwnd["TRAY_HWND = tray.window_handle()"]
    Hwnd --> Handler["set_event_handler:<br/>DoubleClick.Left=suppress<br/>Click(Left,Up)=toggle()"]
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
- [tray.rs:578-754](file://crates/app/src/tray.rs#L578-L754)

### Component: `toggle()` — State Flip, Redraw, and Balloon Confirmation

`toggle()` is the single place where the tray changes application behavior. The flow below captures its logic, including the balloon confirmation path that makes the toggle result visible even when the Windows 11 folded-tray icon change is invisible.

```mermaid
flowchart TD
    Entry(["toggle(journal, engine, suppress)"]) --> SuppressCheck{"suppress.swap(false)?"}
    SupressCheck -->|true| ReturnEarly(["return — ignored double-click"])
    SupressCheck -->|false| LockEngine["engine.lock()"]
    LockEngine --> LockOk{"guard acquired?"}
    LockOk -->|No| Poisoned["log poison error<br/>+ balloon(warn=true)<br/>return"]
    LockOk -->|Yes| ReadFlag["next = !guard.is_enabled()"]
    ReadFlag --> SetFlag["guard.set_enabled(next)"]
    SetFlag --> BuildIcon["icon(!enabled)"]
    BuildIcon --> IconOk{"ok?"}
    IconOk -->|No| LogIconErr["log icon error"] --> Return
    IconOk -->|Yes| GetSlot["TRAY slot.borrow().clone()"]
    GetSlot --> SlotOk{"slot present?"}
    SlotOk -->|No| LogNoSlot["log 'иконка недоступна'<br/>return"]
    SlotOk -->|Yes| SetIcon["tray.set_icon(Some(picture))"]
    SetIcon --> SetTooltip["tray.set_tooltip(Some(tooltip(enabled)))"]
    SetTooltip --> LogState["journal.log toggle state"]
    LogState --> BalloonInfo["balloon(title + text,<br/>warn=false)"]
    BalloonInfo --> Return(["return"])
```

**Diagram sources**
- [tray.rs:854-923](file://crates/app/src/tray.rs#L854-L923)

### Component: Build Number in the Tooltip and the Log

A live check needs to answer "which build is in the tray right now" before anyone opens a log. `crates/app/build.rs` puts the commit ordinal into the binary with `cargo:rustc-env=QEX_BUILD`, and `BUILD` reads it back. `0` means "no number at all": that is a release build (`QEX_BADGE=0 cargo build --release`) or a build without `.git`; a `+` suffix marks uncommitted changes in the working tree.

The number is text, not pixels. `tooltip(on)` appends ` · билд {BUILD}` to the state text, because hovering works even when the notification area is folded, and the same suffix goes into the start-up journal line. `icon(off)` hands the untouched 32×32 RGBA asset straight to `Icon::from_rgba`, so the picture carries only the state. Two digits used to be painted over the bottom-right corner of that picture; the drawing was removed on 2026-12-07 at the review request quoted verbatim: «убираем бейдж с иконки, оставляем только в тайтле номер билда».

`tooltip_names_the_build_except_in_release` pins the remaining behaviour: the suffix must appear in both states exactly when `BUILD` is not `0`.

**Section sources**
- [tray.rs:61-64](file://crates/app/src/tray.rs#L61-L64)
- [tray.rs:207-233](file://crates/app/src/tray.rs#L207-L233)
- [tray.rs:318-327](file://crates/app/src/tray.rs#L318-L327)
- [build.rs:6-44](file://crates/app/build.rs#L6-L44)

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
| `ON_ARROW` | `(61, 220, 130, 255)` | Green double arrow ⇄ — encoding works |
| `OFF_ARROW` | `(240, 176, 32, 255)` | Yellow double arrow ⇄ — paused state, distinguished by color alone |
| `SLASH` | `(226, 68, 68, 255)` | Red strike-through line over the arrow |
| `SLASH_HALO` | `BG` | Background-colored groove behind the red line |

Helper functions:

| Helper | Purpose |
| --- | --- |
| `u(v)` | Layout units → pixels (`v * SCALE`) |
| `key(d)` | Rounded-rectangle background plate filling the canvas |
| `arrow(d, color)` | Draws the horizontal double arrow shaft plus left/right polygons |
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
- The same `restart_self()` serves the worker-death restart (see "Worker failure and bounded self-restart" in "Application Binary & Tooling"): it appends the service key `--restarts <n>` for the child and strips the old value from argv, so a chain of failures cannot grow the counter by itself.
- `tray::quit()` posts `WM_QUIT` to the tray thread; `GetMessageW` returns ≤ 0, the loop exits, and `stop_listen()` wakes the hook thread.
- `DETACHED_PROCESS` = `0x0000_0008` (corrected from `0x0000_0010`, which was `CREATE_NEW_CONSOLE`); combined with `CREATE_NEW_PROCESS_GROUP = 0x0000_0200`.

**Section sources**
- [main.rs:309-352](file://crates/app/src/main.rs#L309-L352)
- [main.rs:374-442](file://crates/app/src/main.rs#L374-L442)
- [tray.rs:352-407](file://crates/app/src/tray.rs#L352-L407)

## Balloon Confirmation UX

The balloon subsystem answers a specific usability problem reported on 2026-12-06: users cannot tell whether a tray action worked when the icon lives in the collapsed Windows 11 tray ("не вижу, что сработало"). Because `tray-icon` 0.28 has no public API for balloon notifications, the code uses the underlying Win32 channel — `Shell_NotifyIconW(NIM_MODIFY, NIF_INFO)` — targeted at the exact `(hWnd, uID)` pair that the library used to register the icon.

### Static Window Handle and Icon-ID Capture

Two atomics capture the icon's identity immediately after the icon is built, independent of the thread-local slot:

- `TRAY_HWND: AtomicIsize` — the raw `HWND` of the message-only window created by `tray-icon`. Set once right after `TrayIconBuilder.build()`, cleared to 0 when the thread exits.
- `TRAY_UID: AtomicU32` — the icon's `uID`. Because `tray-icon` derives it from an internal counter and exposes nothing, the value is discovered experimentally: `balloon()` probes `[cached]` followed by `1..=8`, caching the first successful number.

`copy_wide()` converts UTF-8 input to a `u16` buffer terminated with a null terminator, capping at `dst.len() - 1` to avoid overwriting the terminator. Both title and text buffers come from fixed-size arrays (`szInfoTitle: [u16; 64]`, `szInfo: [u16; 256]`).

### `send_balloon(hwnd, uid, title, text, warn)`

The lowest-level sender builds a `NOTIFYICONDATAW` structure with `cbSize` set to `std::mem::size_of::<NOTIFYICONDATAW>() as u32`, fills `hWnd` and `uID` from the supplied parameters, sets `uFlags = NIF_INFO`, copies both strings, and selects `dwInfoFlags` from the `warn` argument:

- `NIIF_WARNING` (yellow triangle) when something went wrong.
- `NIIF_INFO` (blue "i") for informational results.

It then calls `Shell_NotifyIconW(NIM_MODIFY, &nid)` and returns `!= FALSE`. Returning early means callers observe whether the shell actually accepted the notification; when all `uID` probes fail, `balloon()` falls back to journaling instead of emitting a nested failure balloon — you cannot ask a shell that refused your balloon to show another balloon.

### `balloon(title, text, warn, journal)`

Public helper that looks up `TRAY_HWND` and, if non-zero, iterates candidate `uID`s starting with the cached value, returning as soon as `send_balloon` succeeds and remembering the successful ID for subsequent calls. If every probe fails it logs "tray error: уведомление не принято оболочкой (иконка по (hwnd, uID) не найдена)" and returns `()`. Passing a zero `TRAY_HWND` short-circuits immediately with "tray: уведомление не показать — иконка уже снята".

### Where Balloons Fire

Every visible tray-side decision that can surprise the user now emits a balloon alongside the normal log line:

| Path | Condition | Flag | Balloon Title | Notes |
| --- | --- | --- | --- | --- |
| `toggle()` success | Engine mutex acquired and flipped | `false` (info) | "Перекодировка включена" / "Перекодировка на паузе" | Confirms the new state; shown even when icon redraw is invisible |
| `toggle()` poisoned engine | `engine.lock()` returns `Err` | `true` (warning) | "Состояние не изменилось" | User's left-click was ignored; explains why |
| `toggle()` missing slot | `TRAY` slot is `None` | none | — | Logged "иконка недоступна"; no balloon since the icon itself is gone |
| `open_settings()` already open | `RECORD` slot holds a live `Child` (`try_wait()` → `Ok(None)`) | none | — | No balloon: an already visible window gets focus instead. Raises it by title and grants it the foreground right, logging "tray: окно настройки уже открыто (вкладка {tab}, pid {pid}) — поднимаю его: …" |
| `open_settings()` child state unknowable | `try_wait()` returns `Err` | none | — | Slot is cleared so the menu is not blocked forever; logged "tray error: состояние окна настройки не узнать: …" |
| `open_settings()` own path resolution fails | `current_exe()` error | `true` (warning) | "Окно настройки не открыто" | Error forwarded verbatim into the balloon body |
| `open_settings()` spawn succeeds | `Command::new(switch-ui.exe) --tab … --config …` `Ok` | `false` (info) | "Окно настройки открыто" | Instructs the person to press «Записать», then the combination and «Сохранить»; child PID and config path logged |
| `open_settings()` spawn fails | `switch-ui.exe` failed to start | `true` (warning) | "Окно настройки не открыто" | Original `Error` propagated into balloon body |

### Windows 11 Folded-Tray Visibility

On modern Windows the tray icon often lives in the overflow collection, so visual updates may be hidden. The distinction between `NIIF_INFO` and `NIIF_WARNING` is intentional: warnings stand out against info bubbles so a failed action is distinguishable from a status update even without reading the balloon text.

**Section sources**
- [tray.rs:235-327](file://crates/app/src/tray.rs#L235-L327)
- [tray.rs:651-733](file://crates/app/src/tray.rs#L651-L733)
- [tray.rs:854-923](file://crates/app/src/tray.rs#L854-L923)

### Smart replacement and what a checkbox changes

`smart_replace` is a plain boolean in `config.json`, and the tray only flips it; the behaviour lives in the recode pipeline (`recode_selection`). The checkbox changes one thing: what happens when NOTHING is selected.

With the checkbox on, a hotkey match with nothing selected no longer recodes exactly one word: the pipeline taps the right-hand `RCtrl+RShift+Left` chord (`TapKeys::word`) and re-reads the clipboard after each simulated `Ctrl+C`, stopping when the copied text contains whitespace, when the selection stops growing across `WORD_RETRY` (2) repeated taps, after `MAX_EXPAND` (10) taps, or when a newline appears in the copy (a newline counts as a boundary too, and its tail of newlines and spaces is pasted back unchanged). The grown text is rewritten by `recode_smart`, so "моя k.,jdm" becomes "моя любовь" while an already-correct Cyrillic word is left alone. If the expansion crossed a word boundary, only the LAST word is rewritten and everything to its left is returned byte for byte — the person typed that word earlier and decides themselves whether to fix it.

A selection the person made by hand stays outside the checkbox: `recode` over the whole fragment in one pass, with no `word` taps, exactly as with the checkbox off. Highlighting a fragment means "swap the layout of everything I selected", not "choose which word looks correct". On a mixed "ффф aaa" the word-by-word rewrite spares the Cyrillic word and moves the Latin run to the same side, producing "ффф ффф"; the plain swap produces the expected "aaa ффф".

With the checkbox off, the pipeline performs the single-pass behaviour in all cases: the user's selection if there is one, otherwise exactly one last word, and `recode` over the whole string.

The three check items share one code path (`Flag`, `ALL`, `field()`, `title()`, `read()`, `done_text()`), so adding a fourth checkbox means adding an enum variant and four match arms; the menu builds `items: [CheckMenuItem; 3]` from `ALL` and the event handler compares `event.id` against the field-name constants. The logon item sits outside that machinery: `Flags` keeps it in a separate `autostart: CheckMenuItem` field, and its state is read from the registry. Routing it through `Flag` would write a key into `config.json` that the engine never reads and would ask the listener to reload a setting that was not there.

**Section sources**
- [tray.rs:104-197](file://crates/app/src/tray.rs#L104-L197)
- [tray.rs:696-753](file://crates/app/src/tray.rs#L696-L753)
- [tray.rs:769-850](file://crates/app/src/tray.rs#L769-L850)
- [clipboard.rs:193-489](file://crates/core/src/clipboard.rs#L193-L489)
- [recode.rs:127-186](file://crates/core/src/recode.rs#L127-L186)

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
- [tray.rs:66-76](file://crates/app/src/tray.rs#L66-L76)
- [make-tray-icons.py:1-20](file://tools/make-tray-icons.py#L1-L20)

The root `Cargo.toml` declares the `windows` crate with the `Win32_UI_Shell` feature explicitly, because the tray's balloon path needs `Shell_NotifyIconW`, `NOTIFYICONDATAW`, `NIM_MODIFY`, `NIF_INFO`, `NIIF_INFO`, and `NIIF_WARNING` from that API surface — features that were unnecessary before the balloon layer was added.

**Section sources**
- [Cargo.toml:12-21](file://crates/app/Cargo.toml#L12-L21)
- [Cargo.toml:1-78](file://Cargo.toml#L1-L78)
- [tray.rs:66-76](file://crates/app/src/tray.rs#L66-L76)

## Performance Considerations

- **`set_event_handler` over polling.** The module comment explains why a global `set_event_handler` was chosen over polling `TrayIconEvent::receiver()`: empirical testing on 2026-12-05 showed eight state transitions accumulated within a single millisecond. Because the shell delivers notifications through `SendMessage` to the window procedure while `GetMessageW` still blocks, posted events were batched and processed all at once upon the next real posted message — a pair of clicks returning the state to its original value ("clicking, nothing changed"). The library's handler runs synchronously from the window procedure, so the event queue drains immediately.
- **Mutex overhead.** Every toggle acquires `Mutex<Engine>`; the engine's `on_key` also locks it. Both are bounded (per-click / per-event) and trivial compared to clipboard capture and subprocess spawning.
- **Icon allocation.** `icon(...)` allocates a `Vec<u8>` copy of the embedded bytes each time. This is negligible relative to a UI redraw and keeps `Icon` free of `Sync` requirements in the global closure.
- **Suppressed double-click.** The `suppress` atomic avoids two `toggle()` calls per double-click, halving unnecessary locking work.
- **Record window deduplication.** The `RECORD` static guard prevents a runaway chain of recorder processes if the user rapidly repeats-menu-cycles.
- **Balloon probe cache.** `TRAY_UID` remembers the successful icon ID after the first probe, so subsequent balloons are a single `Shell_NotifyIconW` call rather than a sequential search — the common case stays cheap. Only the initial `TRAY_UID == 0` case pays the scan.
- **Short-circuit on destroyed icon.** `balloon()` checks `TRAY_HWND` before allocating `NOTIFYICONDATAW`; a zero handle bails out before any Win32 call.

**Section sources**
- [tray.rs:1-51](file://crates/app/src/tray.rs#L1-L51)
- [tray.rs:235-327](file://crates/app/src/tray.rs#L235-L327)
- [tray.rs:173-197](file://crates/app/src/tray.rs#L173-L197)
- [tray.rs:854-923](file://crates/app/src/tray.rs#L854-L923)

## Troubleshooting Guide

### Tray Icon Never Appears

| Symptom | Likely Cause | Resolution |
| --- | --- | --- |
| No icon, process hangs | Running under `--selftest` | `--selftest` intentionally skips tray creation; `run()` gates `tray::spawn(...)` with `if opts.selftest.is_none()` |
| No icon, process seems fine | GUI process has no console | The binary is marked `#![cfg_attr(windows, windows_subsystem = "windows")]`. Standard handles are prepared via `prepare_stdio`; errors must be read from the journal file (`--print-log`) rather than stdout |
| No icon, icon flickers then gone | Stale `*.rgba` assets | Regenerate: `python tools/make-tray-icons.py`, then rebuild `switch-app` |
| No icon, crash on load | Asset size mismatch | The generator must produce exactly `32*32*4` bytes; the module's `ICON_SIZE` constant must match |
| Balloons silently ignored | `TRAY_HWND` already 0 or all `uID` probes returned FALSE | Verify the tray thread is still running; check the journal for "уведомление не принять оболочкой (иконка по (hwnd, uID) не найдена)" |

### Other Common Issues

| Symptom | Cause | Resolution |
| --- | --- | --- |
| Left click opens menu instead of toggling | `with_menu_on_left_click(false)` not applied | Ensure `tray.rs` builds the `TrayIconBuilder` with this flag (it is set in `run()`) |
| Double click has no effect | Suppress flag logic expected | The double-click handler stores `suppress = true`; the subsequent `Up` event is skipped by `toggle` |
| Recorder window spawns many copies | `RECORD` slot poisoning | The static is guarded by `Mutex<Option<Child>>`; a poisoned lock logs an error and resets the slot |
| Reload signal applied to wrong instance | IPC window lookup | `send_signal` targets the first matching window via `switch_win::ipc::post`; ensure only one listener holds the instance mutex |
| Quit leaves icon | `get_message` loop didn't receive `WM_QUIT` | `quit()` posts via `PostThreadMessageW` using the recorded `THREAD_ID`; verify `THREAD_ID` was non-zero (it is reset to 0 at loop exit) |
| Left-click toggle does nothing despite correct state | Balloon shows "Состояние не изменилось" with a warning bubble | Engine mutex is poisoned by a panicked thread; restart `switch.exe` to clear it |
| Hotkey menu item appears to do nothing | A settings window is already open | `open_settings` deliberately sends no balloon there — it raises the live window by title and hands it the foreground right. Look for "tray: окно настройки уже открыто (вкладка …, pid …) — поднимаю его: окно найдено …, право на передний план выдано …"; if either flag is `false`, Windows kept the window behind the others |
| Balloon says "Окно настройки не открыто: ..." | `switch-ui.exe` is missing next to `switch.exe`, or `spawn()` failed | Build it with `cargo build --release -p switch-ui` and place it beside the listener; the raw OS error is in the journal line right before the balloon. `--set-hotkey` in a console still works without the window |

**Section sources**
- [tray.rs:451-530](file://crates/app/src/tray.rs#L451-L530)
- [tray.rs:578-754](file://crates/app/src/tray.rs#L578-L754)
- [tray.rs:651-733](file://crates/app/src/tray.rs#L651-L733)
- [tray.rs:854-923](file://crates/app/src/tray.rs#L854-L923)
- [make-tray-icons.py:1-35](file://tools/make-tray-icons.py#L1-L35)

## Conclusion

The Windows system tray is a purpose-built, minimal UI for pausing/resuming and quitting the switch listener when no console window exists. It achieves this by:

- Creating a dedicated tray thread with a `GetMessageW`-driven message-only window so the `tray-icon` crate's window procedure can run alongside the hook's own message pump.
- Holding an `Arc<Mutex<Engine>>` so `toggle()` can safely flip the `enabled` flag while `backend.listen(handler)` blocks.
- Using a `thread_local! { static TRAY }` slot to avoid making `TrayIcon` `Send`.
- Integrating tightly with the restart flow: `tray::quit()` is called before `restart_self()` spawns the child, and `PostThreadMessageW` unblocks the tray thread so it can release the hook via `stop_listen()`.
- Embedding pre-generated 32×32 RGBA icons (`include_bytes!("../assets/tray-*.rgba")`) produced by `tools/make-tray-icons.py`, which uses Pillow, 4× supersampling, LANCZOS downscaling, and forces fully opaque alpha so Windows' one-byte-per-pixel AND-mask does not tear the image.
- Exposing a balloon confirmation channel backed by `Shell_NotifyIconW(NIM_MODIFY, NIF_INFO)`, targeting a captured `(hWnd, uID)` pair stored in `TRAY_HWND` / `TRAY_UID`, so every significant user-visible outcome — successful toggle, a failed settings-window spawn, and a poisoned-engine ignore — is surfaced to the user as either an `NIIF_INFO` or `NIIF_WARNING` bubble, while an already-open settings window is raised instead of announced. This compensates for the fact that Windows 11 frequently hides tray icons in the overflow collection.

Regenerating artwork requires running the Python script and rebuilding `switch-app`; otherwise the embedded bytes stay stale. Changes to balloon wording or flags need only a rebuild of `switch-app` (no asset regeneration).

[No sources needed since this section summarizes without analyzing specific files]

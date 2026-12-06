# InputBackend Trait & WindowsBackend Assembly

<cite>
**Referenced Files in This Document**
- [crates/win/src/lib.rs](file://crates/win/src/lib.rs)
- [crates/core/src/input.rs](file://crates/core/src/input.rs)
- [crates/core/src/lib.rs](file://crates/core/src/lib.rs)
- [crates/win/src/hook.rs](file://crates/win/src/hook.rs)
- [crates/win/src/inject.rs](file://crates/win/src/inject.rs)
- [crates/win/src/vk.rs](file://crates/win/src/vk.rs)
- [crates/win/src/clipboard.rs](file://crates/win/src/clipboard.rs)
- [crates/win/src/console.rs](file://crates/win/src/console.rs)
- [crates/win/src/focus.rs](file://crates/win/src/focus.rs)
- [crates/win/src/instance.rs](file://crates/win/src/instance.rs)
- [crates/win/src/ipc.rs](file://crates/win/src/ipc.rs)
- [crates/win/src/window.rs](file://crates/win/src/window.rs)
- [crates/win/Cargo.toml](file://crates/win/Cargo.toml)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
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

The `switch-win` crate is the Windows implementation behind a single trait from `switch-core`: `InputBackend`. That split exists for one reason — keep `switch-core` free of any Windows or system-specific dependency, so kernel logic (hotkey parsing, rule matching, clipboard recoding, journaling, config loading) can be compiled without pulling in the Windows SDK. Everything that touches Win32 lives under `crates/win/src`, and it is exposed only through this small contract plus one top-level free function.

This document explains exactly how `crates/win/src/lib.rs` assembles that contract: what `WindowsBackend` owns, how `listen` and `inject` forward across the platform boundary, why `stop_listen()` is implemented as a module-free function rather than another method, which win modules are exported, and what each of them does. It also documents the error shapes consumers observe and the common failure modes.

## Project Structure

```mermaid
graph TB
    subgraph "Platform-independent core"
        Core["switch-core<br/>input::InputBackend,<br/>KeyEvent, Control,<br/>BackendError"]
        Hotkey["switch-core<br/>hotkey::PhysicalKey"]
    end

    subgraph "Windows backend switch-win"
        Lib["crates/win/src/lib.rs<br/>pub struct WindowsBackend<br/>impl Default<br/>impl InputBackend<br/>pub fn stop_listen()"]
        Hook["hook.rs<br/>KeyboardHook +<br/>WH_KEYBOARD_LL thread"]
        Inject["inject.rs<br/>send_keys +<br/>force_release"]
        Vk["vk.rs<br/>decode / encode<br/>Virtual-Key ↔ PhysicalKey"]
        Ipc["ipc.rs<br/>QEX.Switch.listener<br/>Reload / Takeover"]
        Instance["instance.rs<br/>Local\\QEX.Switch.listener<br/>single instance guard"]
        Window["window.rs<br/>message-only clipboard owner"]
        Clipboard["clipboard.rs"]
        Console["console.rs<br/>stdio preparation"]
        Focus["focus.rs"]
    end

    subgraph "App binary"
        AppMain["app/src/main.rs<br/>make_backend()<br/>make_injector()<br/>stop_listen()"]
    end

    Core --> Hook
    Core --> Inject
    Core --> Lib
    Hotkey --> Lib
    Lib --> Hook
    Lib --> Inject
    Hook --> Vk
    Inject --> Vk
    Lib --> Ipc
    Lib --> Instance
    Lib --> Window
    AppMain --> Lib
```

**Diagram sources**
- [crates/win/src/lib.rs:1-51](file://crates/win/src/lib.rs#L1-L51)
- [crates/core/src/input.rs:1-59](file://crates/core/src/input.rs#L1-L59)
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [crates/app/src/main.rs:1100-1205](file://crates/app/src/main.rs#L1100-L1205)

The crate declares four dependencies in its manifest: `switch-core` for the platform-neutral API surface, `thiserror` for error formatting, `windows` for all Win32 bindings, and an implicit dependency on the process's own executable module handle, which every message-loop component uses.

**Section sources**
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/core/src/lib.rs:1-21](file://crates/core/src/lib.rs#L1-L21)

## Core Components

### The `InputBackend` Trait Boundary

`InputBackend` is declared in `switch-core` and is marked `Send`, so ownership may cross threads — but no OS call is allowed inside the trait methods themselves. It has two responsibilities:

| Member | Signature shape | Purpose | Default |
|---|---|---|---|
| `listen` | `fn(&mut self, on_event: EventHandler) -> Result<(), BackendError>` | Block the calling thread, translate raw keyboard events into `KeyEvent`, and invoke `on_event` per event. `Control::Stop` must tear down the subscription and unblock the loop. | Required |
| `inject` | `fn(&self, keys: &[PhysicalKey], down: bool) -> Result<(), BackendError>` | Emit synthetic keyboard input into the system. Used for self-testing hotkeys and for sending keystrokes during text recoding. | Returns `BackendError::Unsupported` |

The default `inject` makes unsupported platforms compile cleanly — the app layer already checks for this in `make_injector()` and logs that injection is unavailable when the result is `None`.

**Section sources**
- [crates/core/src/input.rs:28-53](file://crates/core/src/input.rs#L28-L53)
- [crates/app/src/main.rs:1140-1160](file://crates/app/src/main.rs#L1140-L1160)

### `WindowsBackend`

`WindowsBackend` is intentionally trivial. Its fields and constructors look like this:

| Item | Kind | Visibility | Role |
|---|---|---|---|
| `hook: KeyboardHook` | field | private | Holds the active keyboard hook; a zero-sized owning wrapper around it. |
| `new()` | method | public | Constructs the backend with a fresh `KeyboardHook`. |
| `Default` impl | trait impl | derived by code | Delegates to `new()`, so callers can write `WindowsBackend::default()` where owned ownership is required. |
| `listen` | trait impl | inherited visibility | Forwards to `KeyboardHook::listen(on_event)` verbatim. |
| `inject` | trait impl | inherited visibility | Forwards to `inject::send_keys(keys, down)`. |

Because both trait implementations are one-line forwards, `lib.rs` is purely assembly glue: it connects the platform-neutral API to the three layers beneath it — `hook` for observation, `inject` for synthesis, and `vk` for translation in both directions. The `KeyboardHook` type is re-exported publicly too, allowing test code and higher layers to construct it directly while still being reachable through the trait.

**Section sources**
- [crates/win/src/lib.rs:16-46](file://crates/win/src/lib.rs#L16-L46)

### Why `stop_listen()` Is Not a Method

`stop_listen()` is declared at crate level and calls `hook::quit()` directly. It cannot be attached to `InputBackend`, because `InputBackend::listen` consumes itself (`&mut self`) and returns only after the message loop finishes. There is therefore no stable instance reference available when another part of the program wants to say “wake up now”.

The design is deliberately stateless from the caller’s point of view: the hook thread identity lives in a module-static `HOOK_THREAD` atomic in `hook.rs`, so any thread — including console-record mode, which spawns recording work and later needs to abort it — can signal termination without holding a reference to whatever object originally called `listen`.

That solves the exact problem described in the function’s documentation comment: when a user records a hotkey combination and then releases their hands, no further keyboard events arrive until some key presses again. Without an explicit quit signal, the `listen` thread would sit in `GetMessageW` forever and recording would hang.

**Section sources**
- [crates/win/src/lib.rs:47-51](file://crates/win/src/lib.rs#L47-L51)
- [crates/win/src/hook.rs:25-53](file://crates/win/src/hook.rs#L25-L53)
- [crates/app/src/main.rs:1120-1135](file://crates/app/src/main.rs#L1120-L1135)

## Architecture Overview

```mermaid
sequenceDiagram
    participant App as "App main.rs"
    participant Back as "WindowsBackend"
    participant HK as "KeyboardHook / hook.rs"
    participant Sys as "Windows WH_KEYBOARD_LL"
    participant VK as "vk.rs"
    participant SND as "inject.rs"

    App->>Back: new()
    Note over App,Back: Box<dyn InputBackend> stored at process start
    App->>Back: listen(handler)
    Back->>HK: listen(handler)
    HK->>Sys: SetWindowsHookExW(WH_KEYBOARD_LL)
    Sys-->>HK: hook handle
    HK->>HK: HOOK_THREAD = GetCurrentThreadId()
    HK->>HK: GetMessageW / DispatchMessageW loop
    Sys-->>HK: KBDLLHOOKSTRUCT on key press/release
    HK->>VK: decode(vkCode, extended flag)
    VK-->>HK: Option<PhysicalKey>
    HK->>HK: dispatch → handler.on_event(KeyEvent)
    App-->>Back: inject(keys, down)
    Back->>SND: send_keys(keys, down)
    SND->>VK: encode(PhysicalKey)
    VK-->>SND: (virtual_key, is_extended)
    SND->>Sys: SendInput(INPUT_KEYBOARD[], size)
    Sys-->>SND: number sent
```

**Diagram sources**
- [crates/win/src/lib.rs:34-41](file://crates/win/src/lib.rs#L34-L41)
- [crates/win/src/hook.rs:40-121](file://crates/win/src/hook.rs#L40-L121)
- [crates/win/src/inject.rs:17-60](file://crates/win/src/inject.rs#L17-L60)
- [crates/win/src/vk.rs:39-84](file://crates/win/src/vk.rs#L39-L84)

The diagram shows the complete cross-boundary path: entry through `WindowsBackend`, translation through `vk`, and the two separate Windows subsystems used — `WH_KEYBOARD_LL` for reading events and `SendInput` for writing them.

## Detailed Component Analysis

### `lib.rs` Module Exports and Responsibilities

```mermaid
graph LR
    Root["switch_win (lib.rs)"]
    Root --> C["clipboard — read/write clipboard data<br/>owns message-only window via window::owner()"]
    Root --> CO["console — prepare_stdio + probe"]
    Root --> F["focus — active-window helpers"]
    Root --> H["hook — KeyboardHook,<br/>SetWindowsHookExW loop,<br/>HANDLER, HOOK_THREAD"]
    Root --> I["inject — send_keys, force_release,<br/>wait_for_release"]
    Root --> N["instance — LISTENER mutex name,<br/>acquire() + Guard"]
    Root --> P["ipc — QEX.Switch.listener<br/>window class, Reload/Takeover signals"]
    Root --> V["vk — Virtual-Key ↔ PhysicalKey"]
    Root --> W["window — message-only<br/>clipboard owner HWND"]
```

**Diagram sources**
- [crates/win/src/lib.rs:3-11](file://crates/win/src/lib.rs#L3-L11)
- [crates/win/src/hook.rs:25-29](file://crates/win/src/hook.rs#L25-L29)
- [crates/win/src/ipc.rs:68-83](file://crates/win/src/ipc.rs#L68-L83)
- [crates/win/src/window.rs:56-115](file://crates/win/src/window.rs#L56-L115)
- [crates/win/src/instance.rs:17-84](file://crates/win/src/instance.rs#L17-L84)

| Module | Responsibility | Public surface | Depends on other win modules |
|---|---|---|---|
| `clipboard` | Bridge between `switch-core` clipboard API and real `OpenClipboard` / `SetClipboardData` calls; manages clipboard formats, snapshots, and restoration | Re-exported items used by core clipboard pipeline | `window` (owner HWND), `focus`, `instance` |
| `console` | Makes standard streams usable from a GUI-subsystem binary; provides diagnostic probe output | `prepare_stdio`, probe helpers | none internal |
| `focus` | Locate or interact with the focused application window | Window-focused helpers | `instance`, `window` |
| `hook` | Install and run `WH_KEYBOARD_LL`; convert `KBDLLHOOKSTRUCT` into `KeyEvent`; store the current `EventHandler` in a static mutex | `KeyboardHook`, `quit`, `pump_messages` internals visible via `InputBackend` | `vk`, `switch_core::input` |
| `inject` | Synthesize keyboard events via `SendInput`; wait for and force-release held modifier keys before synthetic commands | `send_keys`, `wait_for_release`, `force_release` | `vk`, `switch_core::hotkey` |
| `instance` | Single-instance gate using a session-scoped named mutex so two listeners do not steal each other’s consumed hotkeys | `LISTENER`, `Guard`, `acquire` | none internal |
| `ipc` | Message-only listener window `QEX.Switch.listener` for inter-process `Reload` / `Takeover`; maintains worker thread id and shutdown synchronization | `Signal`, `spawn`, `shutdown`, `Handler` | none internal |
| `vk` | Convert between `PhysicalKey` and Windows virtual-key codes plus extended-flag decision | `decode`, `encode`, `is_extended`, constants | none internal |
| `window` | Create a message-only `QEX.Switch.ClipboardOwner` owned by the current thread, needed because `OpenClipboard` binds data to an actual window | `owner`, `create`, `class_registered` | none internal |

Note that `instance.rs` and `ipc.rs` use the same mutex-name pattern (`Local\QEX.Switch...`) and both rely on global named objects scoped to the interactive session, while `window.rs` keeps its window thread-local precisely because `OpenClipboard` requires the owning window to belong to the calling thread.

**Section sources**
- [crates/win/src/lib.rs:3-13](file://crates/win/src/lib.rs#L3-L13)
- [crates/win/src/vk.rs:1-171](file://crates/win/src/vk.rs#L1-L171)
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/win/src/hook.rs:1-121](file://crates/win/src/hook.rs#L1-L121)
- [crates/win/src/ipc.rs:1-251](file://crates/win/src/ipc.rs#L1-L251)
- [crates/win/src/instance.rs:1-84](file://crates/win/src/instance.rs#L1-L84)
- [crates/win/src/window.rs:1-115](file://crates/win/src/window.rs#L1-L115)

#### `KeyboardHook` Class Shape

```mermaid
classDiagram
    class KeyboardHook {
        +new() KeyboardHook
    }

    class InputBackend {
        <<trait>>
        +listen(on_event) Result
        +inject(keys, down) Result
    }

    class Handler {
        +on_event(event) Control
    }

    class KeyEvent {
        +PhysicalKey key
        +bool down
        +bool injected
        +u64 at_ms
    }

    KeyboardHook ..|> InputBackend : implements
    KeyboardHook --> Handler : stores in HANDLER
    Handler --> KeyEvent : produces
```

**Diagram sources**
- [crates/win/src/hook.rs:25-52](file://crates/win/src/hook.rs#L25-L52)
- [crates/core/src/input.rs:28-53](file://crates/core/src/input.rs#L28-L53)

#### Event-to-Send Flow Inside `listen`

```mermaid
flowchart TD
    Start(["KeyboardHook::listen"]) --> Store["Acquire HANDLER lock,<br/>replace current EventHandler"]
    Store --> Pump["Call pump_messages()<br/>blocking loop"]
    Pump --> HookInstall["GetModuleHandleW<br/>+ SetWindowsHookExW"]
    HookInstall --> InstallOk{"Hook installed?"}
    InstallOk -->|No| ReturnListen["Return BackendError::Listen"]
    InstallOk -->|Yes| SaveId["Store thread id in HOOK_THREAD"]
    SaveId --> Loop["GetMessageW / TranslateMessage / DispatchMessageW"]
    Loop --> Quit{"WM_QUIT received?"}
    Quit -->|No| Handle["hook_proc:<br/>vk::decode, build KeyEvent, dispatch"]
    Handle --> Ctrl{"Control result"}
    Ctrl -->|Pass| Loop
    Ctrl -->|Consume| Loop
    Ctrl -->|Stop| QuitMsg["PostQuitMessage"]
    QuitMsg --> Loop
    Quit -->|Yes| Unhook["UnhookWindowsHookEx<br/>clear HOOK_THREAD"]
    Unhook --> ReleaseHandler["Clear HANDLER slot"]
    ReleaseHandler --> Ok(["Return Ok(()))])
    ReturnListen --> End(["Exit"])
    Ok --> End
```

**Diagram sources**
- [crates/win/src/hook.rs:40-96](file://crates/win/src/hook.rs#L40-L96)

The important detail here is that `listen` installs the hook **in the calling thread**, not in a newly spawned thread — `pump_messages` runs `GetMessageW` synchronously. This is why `HOOK_THREAD` is an `AtomicU32` storing the caller’s thread id: it lets `quit()` target the correct loop even though `quit()` itself never blocks.

#### `inject` Path Through `vk` Encoding

```mermaid
flowchart TD
    S(["inject::send_keys"]) --> Build["Iterate PhysicalKey slice"]
    Build --> Encode{"vk::encode(key)?"}
    Encode -->|UnknownKey| ErrU["Err(BackendError::UnknownKey)"]
    Encode -->|VK + extended| Map["MapVirtualKeyW(VK_TO_VSC)<br/>for wScan"]
    Map --> Flags["Build KEYBD_EVENT_FLAGS:<br/>extended key? key-up?"]
    Flags --> Push["Push INPUT_KEYBOARD"]
    Push --> Next{"More keys?"}
    Next -->|Yes| Build
    Next -->|No| Send["SendInput(inputs.len(), size_of<INPUT>)"]
    Send --> Count{"sent == inputs.len()?"}
    Count -->|No| ErrI["Err(BackendError::Inject(format))"]
    Count -->|Yes| OK(["Return Ok(())"])
```

**Diagram sources**
- [crates/win/src/inject.rs:17-60](file://crates/win/src/inject.rs#L17-L60)
- [crates/win/src/vk.rs:106-139](file://crates/win/src/vk.rs#L106-L139)

Two distinct errors can emerge here, and they mean different things:

| Error | Where produced | Meaning | Likely cause |
|---|---|---|---|
| `BackendError::UnknownKey(String)` | `inject::send_keys` during encoding | The given `PhysicalKey` has no Windows virtual-key mapping | Non-standard hardware layout, unusual key id, or key rejected by `encode` |
| `BackendError::Inject(String)` | `inject::send_keys` after `SendInput` | `SendInput` returned fewer accepted events than were submitted | System-level rejection — focus rules, security restrictions, timing races with modifiers, or already-injected state |

A third possibility worth naming comes from the higher layer: if the injector was created for a non-Windows configuration, `make_injector` returns `None` and the app logs that injection is unavailable on the current platform instead of attempting a call at all.

**Section sources**
- [crates/win/src/inject.rs:1-108](file://crates/win/src/inject.rs#L1-L108)
- [crates/app/src/main.rs:1152-1178](file://crates/app/src/main.rs#L1152-L1178)

#### Poison Lock Errors Are Treated as Unrecoverable

Three places in `hook.rs` use `expect("handler lock poisoned")` on the static `HANDLER` mutex, and two more in `ipc.rs` protect `IDS`, `THREAD_ID`, and `WORKER`. The reasoning is consistent:

- `HANDLER` contains the only live `EventHandler` callable from `hook_proc`. If that lock is poisoned, some earlier panic happened inside user-supplied callback closure execution. Calling `OnEvent` from within the low-level hook would then either recurse into a broken state or drop it on a poisoned lock. Returning `Control::Pass` there is already the safe behavior for a missing or locked handler, so poison on `HANDLER` is treated as fatal — recovery would be impossible without losing the running hook entirely.
- `HOOK_THREAD` is an `AtomicU32` rather than a mutex precisely because it is written outside synchronized contexts and accessed from `quit()` on arbitrary threads. No poison risk exists there.
- In `ipc.rs`, poison on `THREAD_ID`/`WORKER` means the IPC worker failed to spawn or exit correctly, leaving the listener window in an inconsistent lifecycle state. The caller of `spawn` or `shutdown` already receives no meaningful additional diagnostics from these expectations.

In short: a poisoned static lock indicates prior corruption of shared runtime state, not a transient condition anyone can reasonably retry.

**Section sources**
- [crates/win/src/hook.rs:25-52](file://crates/win/src/hook.rs#L25-L52)
- [crates/win/src/hook.rs:70-96](file://crates/win/src/hook.rs#L70-L96)
- [crates/win/src/ipc.rs:129-190](file://crates/win/src/ipc.rs#L129-L190)

#### When the User Releases Hands During Recording

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Listening : "record(backend, stop)"
    Listening --> WaitingForRelease : "user releases hands,<br/>no more events"
    WaitingForRelease --> Timeout : "no further keys arrive"
    Timeout --> Stuck : "old design: listen() never returns"
    WaiterStops : "stop_listen() posts WM_QUIT<br/>to stored HOOK_THREAD"
    Stuck --> Resolved : "stop_listen() reaches hook::quit()"
    Quitting : "HOOK_THREAD = 0,<br/>unhook installed, handler cleared"
    Listening --> Quitting : "Control::Stop or quit()"
    Quitting --> Closed : "thread exits,"
```

**Diagram sources**
- [crates/win/src/hook.rs:40-53](file://crates/win/src/hook.rs#L40-L53)
- [crates/win/src/lib.rs:47-51](file://crates/win/src/lib.rs#L47-L51)

Recording mode depends on `stop_listen()` because nothing else can reach the blocked message loop. Once every physical key from the recorded sequence has been released, the next keyboard interrupt may never come. Freeing the background recorder then requires breaking `GetMessageW`, which only knows how to do that reliably through `PostThreadMessageW(id, WM_QUIT)`.

**Section sources**
- [crates/win/src/lib.rs:47-51](file://crates/win/src/hook.rs#L47-L51)
- [crates/win/src/hook.rs:40-53](file://crates/win/src/hook.rs#L40-L53)

## Dependency Analysis

```mermaid
graph TD
    SW["crates/win"]
    SC["crates/core"]
    A["crates/app"]

    SW -- "uses" SC
    A -- "uses" SW
    A -- "uses" SC

    H["hook.rs"]
    INJ["inject.rs"]
    VK["vk.rs"]
    IPC["ipc.rs"]
    INST["instance.rs"]
    WIN["window.rs"]
    CL["clipboard.rs"]
    FO["focus.rs"]
    CO["console.rs"]

    H --> VK
    H --> SC
    INJ --> VK
    INJ --> SC
    CL --> WIN
    CL --> FO
    CL --> INST
    IPC --> None
    INST --> None
    WIN --> None
    CO --> None
```

**Diagram sources**
- [crates/win/src/lib.rs:3-11](file://crates/win/src/lib.rs#L3-L11)
- [crates/win/src/hook.rs:1-10](file://crates/win/src/hook.rs#L1-L10)
- [crates/win/src/inject.rs:1-12](file://crates/win/src/inject.rs#L1-L12)
- [crates/win/src/clipboard.rs](file://crates/win/src/clipboard.rs)
- [crates/win/src/window.rs:1-15](file://crates/win/src/window.rs#L1-L15)
- [crates/win/src/instance.rs:1-12](file://crates/win/src/instance.rs#L1-L12)

There is no circular dependency between `hook` and `ipc` despite both maintaining static handler storage and worker lifetimes. `hook` depends only on `vk` and `switch-core`; `ipc` has no internal win-module import. `clipboard` is the deepest consumer, depending on `window` and indirectly on `focus` and `instance`. `lib.rs` flattens everything except the private plumbing into a single flat namespace.

The only outward dependency of the backend proper is on `switch-core`; the reverse direction happens at call sites in `app/src/main.rs`, where `make_backend`, `make_injector`, and `stop_listen` are gated by `#[cfg(windows)]`.

**Section sources**
- [crates/win/Cargo.toml:1-9](file://crates/win/Cargo.toml#L1-L9)
- [crates/app/src/main.rs:1100-1160](file://crates/app/src/main.rs#L1100-L1160)

## Performance Considerations

- **Hook dispatch avoids long holds.** `dispatch` acquires `HANDLER`, clones the `Arc` closure, drops the lock, then invokes the closure separately. Holding the `Mutex` during rule matching in the app layer would make every keystroke wait on every subsequent keystroke. This splitting matters even at typical typing cadence because the hook callback runs in the context of `DispatchMessageW`.
- **`SendInput` batch size matches key count.** Allocating `Vec::with_capacity(keys.len())` once per call prevents per-key reallocation for compound hotkeys such as `Ctrl+Alt+Shift+Delete`.
- **`SendInput` validation is cheap but strict.** Only the return value is compared against the constructed vector length — no retry or partial-consumption recovery. This keeps the critical path fast and forces the caller to fail loudly when the system refuses events.
- **IPC messages reuse registered IDs.** `Signal::message_id` calls `RegisterWindowMessageW` once per signal enum variant and caches through repeated calls, so inter-process reload signals do not pay registration cost repeatedly.
- **Clipboard owner is process-cached per class.** `class_registered` uses `OnceLock` so registering `QEX.Switch.ClipboardOwner` happens once regardless of how many threads open the clipboard.
- **No thread-pool overhead.** Both the hook loop and the IPC worker are dedicated threads, avoiding pool setup cost and keeping the termination protocol simple and deterministic.

## Troubleshooting Guide

| Symptom | Observed error | Root location | What to check |
|---|---|---|---|
| Application refuses to start listening for hotkeys | `BackendError::Listen(String)` | `hook.rs` `pump_messages`, after `GetModuleHandleW` or `SetWindowsHookExW` | Restricted context (elevated app calling non-elevated service, hooked-by-another-agent process, invalid module handle, DLL load failure). Verify the process token and whether another hook is already set. |
| Synthetic command silently ignored or partially applied | `BackendError::Inject(String)` mentioning accepted count | `inject.rs` after `SendInput` | The number of accepted inputs was smaller than submitted. Check held-modifier state, `wait_for_release` timing, whether another program swallowed the keys, or whether the target window accepts synthesized input. |
| Unknown key during replay or injection | `BackendError::UnknownKey(name)` | `inject.rs` | `vk::encode` returned `None`; validate the key source and layout. |
| Second `switch` instance fails to launch | String containing “already started” | `instance.rs::acquire` | Session-scoped mutex `Local\QEX.Switch.listener` is still held by a previous process. |
| IPC reload/takeover appears to do nothing | Window-class lookup mismatch | `ipc.rs` | Listener must have called `spawn`; message IDs depend on `RegisterWindowMessageW` returning the same ID string. |
| Clipboard snapshot appears empty after copy attempt | Empty format enumeration | `window.rs` | Clipboard owner window is required; passing `NULL` attaches ownership to the task, and destruction leaves stale references. Use `owner()`. |
| Hang on recording timeout | No direct `BackendError` | `hook.rs` `HOOK_THREAD` | Without `stop_listen()`, `GetMessageW` has no exit route once physical keys have been released. |
| Crash or immediate exit from hook thread | Panic from `expect("handler lock poisoned")` | `hook.rs` | Earlier panic inside the handler closure poisoned `HANDLER`. Inspect logs for callback failures rather than catching the poison. |

A useful operational distinction: `BackendError::Listen` and `BackendError::Inject` travel up to the app binary and become human-readable stderr lines, whereas poison panics bypass normal error handling entirely. Treat `Listen` as recoverable at startup (try again, downgrade logging, report cause), `Inject` as conditional failure (some keys may still have reached the system), and poison locks as evidence of prior unrecoverable corruption.

**Section sources**
- [crates/win/src/hook.rs:64-96](file://crates/win/src/hook.rs#L64-L96)
- [crates/win/src/inject.rs:17-60](file://crates/win/src/inject.rs#L17-L60)
- [crates/win/src/instance.rs:56-83](file://crates/win/src/instance.rs#L56-L83)
- [crates/win/src/window.rs:66-115](file://crates/win/src/window.rs#L66-L115)
- [crates/core/src/input.rs:30-41](file://crates/core/src/input.rs#L30-L41)

## Conclusion

`crates/win/src/lib.rs` is the assembly point between a deliberately minimal platform-neutral contract and six cooperating Windows subsystems. `InputBackend` exists so that `switch-core` contains no Windows symbols; every Win32 call crosses the boundary exactly once — through `KeyboardHook::listen` for observation and through `inject::send_keys` for synthesis. `WindowsBackend` carries no logic of its own, which makes the boundary easy to verify by inspection.

`stop_listen()` sits at crate scope rather than on the trait because the hook’s blocking message loop has no usable instance at the moment it must be broken, and because the thread identifier is stored statically specifically to allow terminal signaling from anywhere. That single design choice resolves the record-with-released-hands deadlock.

The remaining win modules specialize narrowly: `vk` for keycode translation, `hook` for observation, `inject` for synthesis, `ipc` for cross-process control, `instance` for singleton semantics, `window` for clipboard ownership, and `clipboard`, `focus`, and `console` for higher-layer platform integration. Errors map cleanly onto those subsystems, and poison locks are correctly treated as unrecoverable because they represent corruption of shared runtime state rather than a retryable failure.

# Tauri Settings Window Crate (switch-ui)

<cite>
**Referenced Files in This Document**
- [Cargo.toml](file://Cargo.toml)
- [crates/ui/Cargo.toml](file://crates/ui/Cargo.toml)
- [crates/ui/tauri.conf.json](file://crates/ui/tauri.conf.json)
- [crates/ui/build.rs](file://crates/ui/build.rs)
- [crates/ui/capabilities/default.json](file://crates/ui/capabilities/default.json)
- [crates/ui/web/index.html](file://crates/ui/web/index.html)
- [crates/ui/web/styles.css](file://crates/ui/web/styles.css)
- [crates/ui/src/main.rs](file://crates/ui/src/main.rs)
- [crates/core/src/hotkey.rs](file://crates/core/src/hotkey.rs)
- [crates/app/src/main.rs](file://crates/app/src/main.rs)
- [crates/app/src/tray.rs](file://crates/app/src/tray.rs)
- [crates/win/src/ipc.rs](file://crates/win/src/ipc.rs)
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

`switch-ui` is the small visual replacement for the console hotkey recorder. Its binary, `switch-ui.exe`, opens one non-resizable dialog that records a physical key combination, shows its canonical form, writes the same `config.json` field used by the listener (`hotkey` or `double_hotkey`), and asks the running listener to reload it through an inter-process signal. Since commit `8e7badc` the window also shows four checkboxes duplicated from the tray menu: three config fields (`caps_switches_layout`, `recode_switches_layout`, `smart_replace`) and autostart from the registry — see [The four checkboxes](#the-four-checkboxes-set_flag-and-set_autostart).

The crate exists because keeping a WebView2 process alive inside the always-on tray/listener would add roughly 100 MB of memory and a child `msedgewebview2.exe` process. Instead, only this short-lived UI process loads the WebView bundle. It launches from the system tray, not as part of the default workspace build: the root workspace intentionally omits `crates/ui` from `default-members` so that the listener stays free of Win32 controls that would otherwise force `comctl32.dll` version 6 on every release build.

The recording logic was deliberately moved out of a low-level hook into the web page: normal DOM `keydown`/`keyup` events expose `KeyboardEvent.code`, which names the *physical* key independently of keyboard layout or Caps Lock. The Rust side only validates and normalizes that code list through `Spec::from_web_codes`, then serializes the result with `Spec::display`. There is no longer any second process dedicated to recording keystrokes.

## Project Structure

The crate is minimal by design. All behavior lives in three layers:

| Layer | Location | Responsibility |
|---|---|---|
| Configuration | `tauri.conf.json`, `capabilities/default.json` | Package identity, window size and position, security CSP, single-capability whitelist |
| Embedding | `build.rs`, `web/index.html`, `web/styles.css` | Tell Tauri to embed the `web` directory as frontend assets and declare icon resources |
| Host | `src/main.rs` | Argument parsing, state management, Tauri commands, journal opening, focus-signal loop, single-instance guard |
| Shared semantics | `crates/core/src/hotkey.rs` | Physical token model, W3C UI Events → `Token` mapping, `from_web_codes` validation, display normalization |

```mermaid
graph TB
    subgraph "Build output"
        BIN["switch-ui.exe"]
        WEB["embedded web/<br/>index.html + styles.css"]
    end

    subgraph "Runtime"
        CFG["config.json<br/>(same path as switch.exe)"]
        LOG["switch-ui.log<br/>(next to exe)"]
        IPC["QEX.Switch.listener<br/>message-only window"]
    end

    subgraph "Sibling binaries"
        APP["switch.exe<br/>listener + tray"]
        STUB["stub.exe"]
    end

    BIN --> WEB
    BIN --> CFG
    BIN --> LOG
    BIN --> IPC
    APP --> IPC
    BIN --- APP
    BIN --- STUB
```

**Diagram sources**
- [crates/ui/tauri.conf.json:1-43](file://crates/ui/tauri.conf.json#L1-L43)
- [crates/ui/build.rs:1-3](file://crates/ui/build.rs#L1-L3)
- [crates/ui/src/main.rs:1-68](file://crates/ui/src/main.rs#L1-L68)
- [crates/win/src/ipc.rs:49-82](file://crates/win/src/ipc.rs#L49-L82)

**Section sources**
- [Cargo.toml:1-20](file://Cargo.toml#L1-L20)
- [crates/ui/Cargo.toml:1-28](file://crates/ui/Cargo.toml#L1-L28)
- [crates/ui/tauri.conf.json:1-43](file://crates/ui/tauri.conf.json#L1-L43)

## Core Components

### `tauri.conf.json` configuration

The configuration is intentionally narrow: there is exactly one window, no bundling for this binary, and permissions restricted to the core runtime.

| Field | Value | Effect |
|---|---|---|
| `productName` | `qexSwitcher` | Display name shown in generated artifacts; does not change `switch-ui.exe` |
| `version` | `0.3.1` | Version reported to Tauri during context generation |
| `identifier` | `su.qex.switcher.ui` | Application identifier used by Windows AppUserModelID-style grouping |
| `build.frontendDist` | `web` | Directory treated as the embedded SPA |
| `app.withGlobalTauri` | `true` | Makes `window.__TAURI__` available to `app.js` so commands can be invoked without a custom bridge |
| `app.windows[0].title` | `qexSwitcher · запись хоткея` | Must match `switch_win::window::SETTINGS_TITLE`; both tray and single-instance search use it |
| Width / height | 470 × 510, fixed minimums (height raised from 396 for the checkbox block, commit `8e7badc`) | Exact pixel dialog; resize, maximize, minimize disabled |
| `center` / `alwaysOnTop` / `skipTaskbar` | Centered above everything, not pinned to taskbar | Records without becoming a normal application window |
| `backgroundColor` | `[16, 23, 28, 255]` | Matches `--graphite` CSS variable at load time |
| `browserAcceleratorKeys` | `false` | Prevents Chromium accelerators from interfering with modifier capture |
| `devtools` | `false` | Not distributed with dev tools enabled |
| `security.csp` | `default-src 'self'; style-src 'self'; script-src 'self'; img-src 'self' data:` | Blocks inline scripts unless loaded through the configured channel; keeps the page self-contained |
| `bundle.active` | `false` | Does not produce its own MSI — packaging is delegated to the application bundle |
| `bundle.icon` | `icons/32x32.png`, `128x128.png`, `128x128@2x.png`, `icon.ico` | Resources included when bundling is later turned on |

**Section sources**
- [crates/ui/tauri.conf.json:1-43](file://crates/ui/tauri.conf.json#L1-L43)

### `Cargo.toml` dependencies

| Dependency | Role |
|---|---|
| `switch-core` | Same config loader (`config::load`, `config::set_hotkey`, `config::locate`), rule kind enums, `Spec` parser, `record` hints, and journal |
| `serde` | Serialization of `Field`, `Snapshot`, and `Saved` returned to the WebView |
| `tauri = "2"` | Command dispatcher, window lifecycle, app handle, and builder |
| `switch-win` (Windows only) | Single-instance acquisition, window raise by title, IPC signals, and process metadata |
| `tauri-build = "2"` | Generates the schema file and context consumed by `tauri.conf.json` and `tauri::generate_context!()` |

The package declares `bin.name = "switch-ui"` pointing at `src/main.rs`. The comment block documents why the binary was removed from the default member set: including it would bring `Win32_UI_Controls` into the combined feature set and inject a reference to `TaskDialogIndirect` from comctl32 v6, which crashes the listener at load with `STATUS_ENTRYPOINT_NOT_FOUND`. Building `-p switch-ui` avoids that merge entirely.

**Section sources**
- [crates/ui/Cargo.toml:1-28](file://crates/ui/Cargo.toml#L1-L28)
- [Cargo.toml:1-20](file://Cargo.toml#L1-L20)

### `build.rs` embedding

`build.rs` is three lines: it calls `tauri_build::build()`, which reads `tauri.conf.json`, generates the capability schema under `gen/schemas/desktop-schema.json`, and registers the `web` directory as the built frontend. No static string embedding occurs here; embedding is purely a Tauri build-time contract rather than a manual `include_bytes!` step.

**Section sources**
- [crates/ui/build.rs:1-3](file://crates/ui/build.rs#L1-L3)
- [crates/ui/capabilities/default.json:1-7](file://crates/ui/capabilities/default.json#L1-L7)

### Capabilities: `capabilities/default.json`

The only declared permission is `core:default`, scoped to the `main` window. Keyboard handling, configuration access, and window closure are implemented as Tauri commands in `crates/ui/src/main.rs` (`read_state`, `codes_to_spec`, `key_trace`, `save`, `quit`), so the WebView does not request native browser APIs or additional plugins directly. This keeps the granted surface aligned with what actually crosses the IPC boundary.

| Declaration | Purpose |
|---|---|
| `identifier` | `default` — the capability applied to the window |
| `windows` | `["main"]` — matches `app.windows[0].label` |
| `permissions` | `["core:default"]` — window and IPC primitives only |

**Section sources**
- [crates/ui/capabilities/default.json:1-7](file://crates/ui/capabilities/default.json#L1-L7)

### WebView interface: `web/index.html` and `web/styles.css`

`index.html` defines two ARIA-managed tabs: `hotkey` and `double-hotkey`. Each tab shares a panel containing:

- Current value read from the active config via `read_state`
- A hint paragraph updated by each recorded key
- A large capsule container (`#caps`) acting as both indicator and record button
- Status text
- Record, Save, Close buttons
- A block of four checkboxes (`section.flags`): “Менять раскладку по Caps”, “Менять раскладку при перекодировке”, “Умная замена”, “Запускать при входе в систему” — labels match the tray menu word for word, applied immediately on click, with no separate Save button
- A custom confirmation sheet replacing `window.confirm`, because Tauri’s WebView silently suppresses the built-in dialog

`styles.css` pulls the project graphite/mint palette from `site/assets/styles.css` and renders each captured key as a capsule with inset highlight and drop shadow. Empty fields show an em dash instead of appearing broken, and unparseable values render with the danger color so users can distinguish “not understood” from “empty”.

Both files are referenced by ID and class names from `app.js`, which wires the tab selector, the capsule interaction, key capture, and command dispatch. The Rust host exposes seven Tauri commands consumed by that script:

| Command | Direction | Contract |
|---|---|---|
| `read_state` | Rust → Web | `Snapshot{tab, path, hotkey, double_hotkey, auto_record, warnings, flags}` |
| `codes_to_spec` | Web → Rust | `[String]` → canonical `LCtrl+RShift` form |
| `key_trace` | Web → Rust | One-line debug line: `key: {kind} code={code} key={key} repeat={flag}` |
| `save` | Web → Rust | Persists the chosen field, re-reads disk, emits reload signal |
| `set_flag` | Web → Rust | Writes one whitelisted config field and emits reload signal |
| `set_autostart` | Web → Rust | Writes/clears the `HKCU\...\Run` value; does not wake the listener |
| `quit` | Web → Rust | Clears pause, exits the process |

**Section sources**
- [crates/ui/web/index.html:1-88](file://crates/ui/web/index.html#L1-L88)
- [crates/ui/web/styles.css:1-50](file://crates/ui/web/styles.css#L1-L50)
- [crates/ui/src/main.rs:221-258](file://crates/ui/src/main.rs#L221-L258)

### Recording flow: `keyboard_capture` feeding `Spec::from_web_codes`

The page listens on `document` for `keydown`/`keyup`, collects each event’s `KeyboardEvent.code`, and forwards the ordered list to `codes_to_spec`. That command calls `Spec::from_web_codes(&codes)`, returning either the normalized display string or an error. The same enum variant set (`Empty`, `TooLong`, `Unknown`, `Duplicate`) is reused as the typed-config error surface, so messages like “too long”, “duplicate”, or “unknown key” are identical regardless of input source.

`from_web_codes` maps each W3C UI Events code through `web_code`:

| Code pattern | Mapped token |
|---|---|
| `ControlLeft` / `ControlRight` | `Ctrl` with explicit left/right side |
| `ShiftLeft` / `ShiftRight` | `Shift` with side |
| `AltLeft` / `AltRight` | `Alt` with side |
| `MetaLeft` / `OSLeft`, `MetaRight` / `OSRight` | `Win` with side |
| `KeyA` … `KeyZ` | `Char` uppercased |
| `Digit0` … `Digit9` | `Digit` |
| `Numpad0` … `Numpad9` | `Numpad` |
| `F1` … `F24` | `Function` |
| `Space`, `Enter`, `Tab`, `Escape`, `Backspace`, `Delete`, `Insert`, `Home`, `End`, `PageUp`, `PageDown`, arrow keys, braces, backslash, semicolon, quote, comma, period, slash, grave, `CapsLock`, `PrintScreen`, `ContextMenu` | `NamedKey` |
| Everything else | `None` → `Unknown` error |

Modifiers are matched by full name precisely so that `ArrowLeft` does not accidentally become “left arrow with Left side”. Letters, digits, functions, and numpad entries match by prefix; everything else falls through to the named-key table. After mapping, duplicates are rejected, the empty case is rejected, and `MAX_TOKENS` bounds the sequence to four tokens.

```mermaid
flowchart TD
    Start(["WebView keydown/keyup"]) --> Collect["Append KeyboardEvent.code to pending list"]
    Collect --> Save{"Save pressed?"}
    Save -->|No| Collect
    Save -->|Yes| ToSpec["Send codes_to_spec(codes)"]
    ToSpec --> Loop{"More codes?"}
    Loop -->|"Next"| Map["web_code(code) → Token?"]
    Map -->|"Unknown"| ErrorU["SpecError::Unknown"]
    Map -->|"Present"| Dup{"Already in tokens?"}
    Dup -->|"Yes"| ErrorD["SpecError::Duplicate"]
    Dup -->|"No"| Push["push(token)"]
    Push --> Loop
    Loop -->|"Done"| Len{"tokens == [] or > MAX_TOKENS?"}
    Len -->|"Empty"| ErrorE["SpecError::Empty"]
    Len -->|"Over"| ErrorT["SpecError::TooLong"]
    Len -->|"OK"| Normalize["raw = codes.join('+')"]
    Normalize --> Display["spec.display()"]
    ErrorU --> ReturnErr["Return err.to_string()"]
    ErrorD --> ReturnErr
    ErrorE --> ReturnErr
    ErrorT --> ReturnErr
    Display --> SaveCommand["write hotkey/double_hotkey<br/>notify reload"]
    ReturnErr --> ShowError["Status text shows human message"]
```

**Diagram sources**
- [crates/core/src/hotkey.rs:334-504](file://crates/core/src/hotkey.rs#L334-L504)
- [crates/ui/src/main.rs:221-258](file://crates/ui/src/main.rs#L221-L258)

### Configuration and reload integration

The selected tab determines which rule kind is written: `Hotkey` or `DoubleHotkey`. The save sequence is strict:

1. Parse the user-visible spec again so invalid text fails before touching the disk.
2. Load the resolved config path.
3. Call the same `config::set_hotkey` used by the CLI.
4. Re-read from disk so validation warnings such as “single and double hotkeys are equal” reflect what actually survived.
5. Send the `Reload` signal through `switch_win::ipc::post`.

On Windows, `notify_reload` reports the listening pid or explains why the live apply failed. On non-Windows it returns a message instructing the user to restart manually.

Focus handling communicates back through the same IPC channel: gaining focus sends `Pause`, releasing focus waits `BLUR_SETTLE_MS` (250 ms) to absorb WebView2’s false deactivation burst, then sends `Resume`. Both directions track whether the requested state already held and skip redundant posts. When `destroyed` fires, or `quit` runs, the listener is always resumed before process exit so that a leftover logical-modifier state never persists after the dialog disappears.

```mermaid
sequenceDiagram
    participant User as "User"
    participant Page as "Web page (app.js)"
    participant UI as "switch-ui main"
    participant Core as "switch_core"
    participant Config as "config.json"
    participant IPC as "switch_win::ipc"
    participant Listener as "switch.exe"

    User->>Page: Click Записать
    User->>Page: Press keys
    Page->>UI: key_trace(kind, code, key, repeat)
    Note over Page,UI: Page records KeyboardEvent.code only
    User->>UI: Click Сохранить
    UI->>Core: Spec::from_web_codes(codes)
    Core-->>UI: canonical string or SpecError
    UI->>Core: Spec::parse(spec)
    Core-->>UI: validated tokens
    UI->>Config: config::set_hotkey(path, kind, spec)
    UI->>Core: config::load(path) for Snapshot
    UI->>IPC: post(Reload)
    IPC->>Listener: QEX.Switch.reload on QEX.Switch.listener
    Listener-->>IPC: new pid
    UI-->>Page: Saved{snapshot, applied, advice}
```

**Diagram sources**
- [crates/ui/src/main.rs:304-343](file://crates/ui/src/main.rs#L304-L343)
- [crates/core/src/hotkey.rs:334-383](file://crates/core/src/hotkey.rs#L334-L383)
- [crates/win/src/ipc.rs:49-82](file://crates/win/src/ipc.rs#L49-L82)

**Section sources**
- [crates/ui/src/main.rs:201-343](file://crates/ui/src/main.rs#L201-L343)
- [crates/core/src/hotkey.rs:249-383](file://crates/core/src/hotkey.rs#L249-L383)

### The four checkboxes: set_flag and set_autostart

Commit `8e7badc` duplicated the tray's four checkboxes into the window — the promise made to the user instead of an MSI-wizard checkbox that WiX cannot make work (measured, see the installer page). Three checkboxes are `config.json` fields, the fourth is a registry value, so their sources differ and are read separately: the snapshot (`snapshot()`) takes the three fields from the already-loaded config, while autostart queries `switch_win::autostart::state()` on its own.

| Checkbox | Field | Command | Writes to | Reload to listener |
|---|---|---|---|---|
| Менять раскладку по Caps | `caps_switches_layout` | `set_flag` | `config.json` | yes |
| Менять раскладку при перекодировке | `recode_switches_layout` | `set_flag` | `config.json` | yes |
| Умная замена | `smart_replace` | `set_flag` | `config.json` | yes |
| Запускать при входе в систему | the `Run` value | `set_autostart` | `HKCU\...\CurrentVersion\Run` | no |

Decisions fixed in the code:

- **A field whitelist.** `set_flag` accepts only names from `FLAG_FIELDS` (`caps_switches_layout`, `recode_switches_layout`, `smart_replace`); an unknown name is the error `неизвестная галка: {name}`. The list is white, not “any name”, because the core's `config::set_flag` accepts any field (item 2.3 of the 2026-12-08 audit), and a typo on the page would write a config the listener can no longer read.
- **Applied immediately.** The checkboxes have no separate Save button: a click writes the config and sends `Reload` through the same `notify_reload` as `save`. Otherwise a person who closed the window after clicking would lose the setting. Save belongs to the combo being recorded only.
- **Autostart does not wake the listener.** The value describes the next logon and changes nothing in the running engine — the same argument as in the tray.
- **The listener's path, not its own.** `listener_exe()` takes `switch.exe` from the folder of `switch-ui.exe`: writing its own path into `Run` would open the settings window at every logon.
- **A stale entry is cleared before enabling.** The direction is decided by the registry fact: a `Stale` entry (another copy's path) is shown as enabled, and clicking it must clear the dead value rather than add a second one; enabling always writes THIS listener copy's path and never keeps a foreign one. Disabling clears the `qexSwitcher` value — the name is shared by all copies; the gentle “clear only my own” mode (`off-mine`) exists in the CLI and is used by the installer on uninstall.
- **The checkbox is hidden where unsupported.** `Flags.autostart` is `Option<bool>`: `None` means there is nothing to draw (a non-Windows build or the registry did not answer), the reason lives in `autostart_note`, and the page shows it instead of silently hiding. A registry failure does not drop the snapshot: the person can still edit hotkeys.

Live run of the commit: the checkboxes write the config and the Reload journal line, autostart writes and clears `HKCU\...\Run`, Escape closes the window.

**Section sources**
- [crates/ui/src/main.rs:167-260](file://crates/ui/src/main.rs#L167-L260)
- [crates/ui/src/main.rs:381-458](file://crates/ui/src/main.rs#L381-L458)
- [crates/ui/web/index.html:66-91](file://crates/ui/web/index.html#L66-L91)
- [crates/app/src/tray.rs:8-15](file://crates/app/src/tray.rs#L8-L15)

### Packaging alongside `switch.exe` and `stub.exe`

`switch-ui.exe` is not compiled by the default workspace build, but it is still expected to land next to the other two binaries. Evidence for the packaging relationship:

- The root `Cargo.toml` lists `crates/ui` in `members` but excludes it from `default-members`.
- Comments in `Cargo.toml` measure the difference: building just `switch-app` and `switch-stub` produces a working ~1.099 MB listener, while building the whole workspace produces ~1.103 MB that fails to start because of the unwanted control features.
- `tauri.conf.json` sets `bundle.active = false`, meaning Tauri will not produce an independent installer; packaging is controlled by the application’s installation manifest rather than by the UI crate itself.
- `assets/version-info.rc.in` supplies product-name and version resources shared between the main executables, so all three processes share the same version metadata produced by the repository’s build assets.
- The tray explicitly locates `switch-ui.exe` relative to the listener’s directory and passes `--tab <value>` plus `--config <path>` when opening the dialog, proving that the UI is expected to run beside the listener and edit its configuration.

| Binary | Build role | Packaging note |
|---|---|---|
| `switch.exe` | Listener and tray, default members | Compiled with LTO, one codegen unit, no strip |
| `stub.exe` | Test helper, default members | Also benefits from the release profile |
| `switch-ui.exe` | Hotkey-recording dialog, opt-in member | Only built with `-p switch-ui`; no bundling |

**Section sources**
- [Cargo.toml:1-20](file://Cargo.toml#L1-L20)
- [crates/ui/tauri.conf.json:34-43](file://crates/ui/tauri.conf.json#L34-L43)
- [crates/app/src/tray.rs:79-87](file://crates/app/src/tray.rs#L79-L87)

## Architecture Overview

```mermaid
graph LR
    subgraph "Visual replacement layer"
        HTML["web/index.html<br/>+ styles.css"]
        JS["page key capture"]
    end

    subgraph "switch-ui process"
        MAIN["src/main.rs<br/>commands + focus loop"]
        CORE["switch_core<br/>config, Spec, record, journal"]
    end

    subgraph "Native bridge"
        WIN["switch_win<br/>instance, ipc, window"]
    end

    subgraph "Persistent state"
        CONF["config.json"]
        LOGF["switch-ui.log"]
    end

    subgraph "Running listener"
        SWITCH["switch.exe<br/>hook + recode engine"]
    end

    HTML --> JS
    JS -->|read_state| MAIN
    JS -->|codes_to_spec| MAIN
    JS -->|key_trace| MAIN
    JS -->|save| MAIN
    JS -->|set_flag| MAIN
    JS -->|set_autostart| MAIN
    JS -->|quit| MAIN
    MAIN --> CORE
    CORE --> CONF
    MAIN --> WIN
    WIN --> SWITCH
    MAIN -. debug .-> LOGF
```

**Diagram sources**
- [crates/ui/web/index.html:1-88](file://crates/ui/web/index.html#L1-L88)
- [crates/ui/src/main.rs:201-343](file://crates/ui/src/main.rs#L201-L343)
- [crates/win/src/ipc.rs:49-82](file://crates/win/src/ipc.rs#L49-L82)

## Detailed Component Analysis

### Recording: why the page, not the hook

The module header documents the decision with measurements. Placing `WH_KEYBOARD_LL` in the Tauri process intercepts nothing useful: the hook chain is called in reverse order of registration, so a process-local low-level hook receives callbacks without delivering them below it. Tests show synthetic injection succeeds while the hook procedure counter stays at zero across independent snapshots, meaning the listener below remains permanently deaf while the dialog exists. The recording process previously existed only to work around that limitation; once the page itself receives `keydown`/`keyup`, the native hook becomes unnecessary noise.

Additionally, any running rule engine immediately reacts to ordinary key combinations: a `Ctrl+C` typed while recording would be injected into the foreground window — which is the recording dialog itself — leaving modifiers logically held afterward and corrupting `Alt+Tab` and icon clicks. Hence the host mutes the listener while focus is inside the window and wakes it only after a 250 ms settle window.

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Armed : "Записать or --record"
    Armed --> Recording : "KeyDown with unknown code"
    Recording --> Armed : "keyup / Stop"
    Recording --> Recording : "more codes"
    Armed --> Saved : "Сохранить"
    Saved --> Muted : "focus received"
    Muted --> Active : "focus lost after 250 ms settle"
    Active --> Muted : "focus received"
    Muted --> Deleted : "Destroyed or Quit"
    Active --> Deleted : "Destroyed or Quit"
```

**Diagram sources**
- [crates/ui/src/main.rs:344-449](file://crates/ui/src/main.rs#L344-L449)

### Configuration field representation

`Field` distinguishes four cases deliberately, so the UI cannot mistake bad data for success:

| Case | `stored` | `display` | `parses` | `empty` | Visual consequence |
|---|---|---|---|---|---|
| Blank config value | `""` | `""` | `true` | `true` | Muted empty label |
| Valid `LCtrl+RShift` | original string | canonical display | `true` | `false` | Crisp normal key caption |
| Known-but-invalid string | original string | original string | `false` | `false` | Danger-colored raw text |
| Unknown format | original string | original string | `false` | `false` | Danger-colored raw text |

`Snapshot` carries both tab states eagerly so switching tabs never re-reads the disk and cannot briefly show an older value. Warnings collected during initial load — most notably equal single and double hotkeys — travel through to the page even if the user has not yet clicked Save.

**Section sources**
- [crates/ui/src/main.rs:141-220](file://crates/ui/src/main.rs#L141-L220)
- [crates/ui/src/main.rs:204-227](file://crates/ui/src/main.rs#L204-L227)

### Journaling

`open_journal()` writes to `switch-ui.log` next to the executable, opened with mirror disabled because a GUI process has no valid console handle. Crucially, the journal is tried before Tauri state construction so that failure on startup — including rejection of a second instance — can still be recorded. If journal creation fails, `Ui.journal` stays `None` and every `say` call silently continues; the dialog never refuses to open because the user’s writable folder failed.

Journal entries cover start pid/exe, tab/config/`--record` choice, raw key traces, each save attempt and result, IPC send attempts and failures, and final quit. This lets a reporter distinguish “no key arrived” from “key arrived but was rejected as duplicate/too-long/unknown”.

**Section sources**
- [crates/ui/src/main.rs:260-290](file://crates/ui/src/main.rs#L260-L290)
- [crates/ui/src/main.rs:453-537](file://crates/ui/src/main.rs#L453-L537)

### Single-instance and tray coordination

Only one dialog may exist per session. On Windows, `switch_win::instance::acquire(switch_win::instance::SETTINGS)` obtains the guard; on refusal the existing window is raised by title and the process exits. The `WINDOW_TITLE` constant is sourced directly from `switch_win::window::SETTINGS_TITLE`, so the tray menu and the raise routine agree without duplication.

When `tauri.conf.json` `app.windows[0].title` changes, both the host const and the config must stay synchronized — the comment in `main.rs` marks this contract explicitly because the title is also the activation search key.

The tray holds a `Mutex<Option<Child>>` for the dialog and passes:

| Tray parameter | Meaning |
|---|---|
| `hotkey` | Open the single-hotkey tab |
| `double-hotkey` | Open the double-hotkey tab |
| `--config <path>` | Edit the exact file used by the running listener |
| `--record` | Start recording immediately on load |

**Section sources**
- [crates/ui/src/main.rs:57-128](file://crates/ui/src/main.rs#L57-L128)
- [crates/ui/src/main.rs:453-537](file://crates/ui/src/main.rs#L453-L537)
- [crates/app/src/tray.rs:79-87](file://crates/app/src/tray.rs#L79-L87)

### Non-Windows behavior

On platforms other than Windows, `notify_reload` and `send_pause` degrade gracefully: no reload signal can reach a listener, and pause/resume requests are no-ops. The dialog still reads/writes `config.json` and still offers `--config`, so the recorder remains usable; applying live requires restarting the listener manually.

**Section sources**
- [crates/ui/src/main.rs:344-413](file://crates/ui/src/main.rs#L344-L413)

## Dependency Analysis

```mermaid
graph TB
    UI["crates/ui"]
    CORE["crates/core"]
    WIN["crates/win"]
    APP["crates/app"]
    CONF["system config.json"]
    JOURNAL["local switch-ui.log"]

    UI --> CORE
    UI -.cfg(windows).-> WIN
    CORE --> CONF
    UI --> JOURNAL
    APP --> CORE
    APP --> WIN
```

| Consumer | Direct dependency | Consumed capability |
|---|---|---|
| `crates/ui` | `switch-core` | `config::load/set_hotkey/locate`, `hotkey::Spec`, `engine::RuleKind`, `record::hint`, `journal::Journal` |
| `crates/ui` (Windows only) | `switch-win` | `instance::acquire`, `window::raise_by_title`, `ipc::post`, `window::SETTINGS_TITLE` |
| `crates/ui` | `tauri` v2 | Builder, `AppHandle`, `State`, `Manager`, window events, generated command handler |
| `crates/ui` (build) | `tauri-build` v2 | Schema and context generation from `tauri.conf.json` |
| `crates/app` | `switch-win` | Console prep, IPC listener spawn, low-level hook pump |
| `crates/app` | `switch-core` | Input backend trait, rule engine, clipboard pipeline, journal, action resolver |

There is one structural coupling worth noting: `SWITCH_TITLE` and `TAB_SINGLE` / `TAB_DOUBLE` appear both in the tray and in `crates/ui/src/main.rs`. They must stay byte-identical because the tray searches by title and parses the same tab string accepted by the UI. No header is shared — consistency is maintained by explicit comments rather than a compile-time assertion.

**Section sources**
- [crates/ui/Cargo.toml:1-28](file://crates/ui/Cargo.toml#L1-L28)
- [crates/app/src/tray.rs:79-87](file://crates/app/src/tray.rs#L79-L87)
- [crates/ui/src/main.rs:57-128](file://crates/ui/src/main.rs#L57-L128)

## Performance Considerations

| Factor | Decision | Rationale |
|---|---|---|
| Process separation | One small listener plus a short-lived UI process | Keeps WebView2 (~100 MB plus child) out of the always-running tray |
| Build inclusion | Opt-in `-p switch-ui` | Avoids merging `Win32_UI_Controls` and failing to start |
| Release optimization | Fat LTO, one codegen unit | Reduces cross-crate call overhead in the small binary |
| Panic strategy | Unwind (default) | A worker/tray/receiver thread panicking abort-and-crash would kill the entire intercept |
| Tab loading | Eager snapshot for both fields | No disk read on tab switch; cannot show stale values |
| Focus wake-up | 250 ms settle window | Absorbs WebView2’s false `blur` spikes without re-triggering recode mid-sequence |
| Signal coalescing | `AtomicBool` + generation counter | Skips redundant `Pause`/`Resume` and discards stale wake-ups |
| Journal mirror | Disabled | No console buffer to copy into anyway |
| IPC delivery | Message-only window + registered IDs | Targets exactly one listener by HWND class, no filesystem watching or debouncing needed |

## Troubleshooting Guide

### Dialog opens twice after Save

The single-instance guard should prevent this. If two dialogs appear, check whether the earlier one failed to acquire its guard, or whether a prior instance crashed without releasing `switch_win::instance::SETTINGS`. Look for `ui: второй экземпляр: поднимаю открытое окно и выхожу` in the journal.

### Keys recorded as “unknown”

`web_code` returns `None` for any W3C code outside its table. Inspect the exact string through `key_trace`, which logs `kind`, `code`, `key`, and `repeat`. A repeated or non-standard modifier may arrive under an unexpected Chromium code.

### Saved combination not recognized

Save re-parses through `Spec::parse` after writing, and the status shows `применено:` or `на лету не применилось:` depending on whether `switch_win::ipc::post(Signal::Reload)` found a listener. If the listener is not running, start it first or restart it manually. If the field looks correct in `config.json` but is highlighted with the danger color, `Spec::parse` refused it — verify spelling against the supported token set.

### Combinations fail while the dialog is open

This is expected until focus leaves. As long as the dialog has focus the host sent `Pause`, and the listener resumes 250 ms after losing focus. If a rule seems to fire while typing, the settle timer may have raced with a focus-change edge; the journal entry `ui: ipc: Pause не прошёл` identifies whether the signal reached the listener at all.

### Changes disappear after closing

If the listener is not running, `on_focus` and `quit` still attempt to resume, which will log the underlying IPC error. Confirm that `QEX.Switch.listener` is present before saving. Use `switch.exe --signal reload` to confirm that message-only signaling works when the listener exists.

### Missing `comctl32` crash when building the whole workspace

Do not rely on `cargo build --release` alone. The documentation comment records the measured breakage: adding `Win32_UI_Controls` injects a reference to `TaskDialogIndirect`, producing `STATUS_ENTRYPOINT_NOT_FOUND`. Build only the members needed — `-p switch-ui` for the dialog, or the default set for the listener and stub.

**Section sources**
- [crates/ui/src/main.rs:240-413](file://crates/ui/src/main.rs#L240-L413)
- [crates/core/src/hotkey.rs:334-504](file://crates/core/src/hotkey.rs#L334-L504)
- [Cargo.toml:1-20](file://Cargo.toml#L1-L20)

## Conclusion

`switch-ui` replaces a console-based hotkey recorder with a focused Tauri dialog whose only job is to translate `KeyboardEvent.code` sequences into `switch_core::hotkey::Spec` values and write the same `config.json` fields the listener consumes. Its architecture trades a small extra binary for a much smaller, permanently resident listener, and it keeps the WebView2 cost strictly inside a short-lived process.

The important contracts are tight: the window title must equal `switch_win::window::SETTINGS_TITLE`; the tab identifiers must equal `data-tab` attributes and `--tab` arguments; `tauri.conf.json`’s `frontendDist` must match the actual directory; and `Spec::from_web_codes` is the sole authority for translating browser codes into the token model tested alongside the regular parser. Changing any of those locations breaks only callers in adjacent modules, which is the main reason the codebase centralizes the symbol definitions rather than scattering literal strings throughout the tray, the builder, and the page markup.

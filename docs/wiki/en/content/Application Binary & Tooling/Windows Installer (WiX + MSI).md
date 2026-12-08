# Windows Installer (WiX + MSI)

<cite>
**Referenced Files in This Document**
- [product.wxs](file://installer/product.wxs)
- [build.ps1](file://installer/build.ps1)
- [license-ru.rtf](file://installer/license-ru.rtf)
- [make-installer-art.py](file://tools/make-installer-art.py)
- [Cargo.toml](file://Cargo.toml)
- [main.rs](file://crates/app/src/main.rs)
- [config.rs](file://crates/core/src/config.rs)
</cite>

## Table of Contents
1. [Introduction](#introduction)
2. [Project Structure](#project-structure)
3. [Core Components](#core-components)
4. [Detailed Component Analysis](#detailed-component-analysis)
5. [Dependency Analysis](#dependency-analysis)
6. [Performance Considerations](#performance-considerations)
7. [Troubleshooting Guide](#troubleshooting-guide)
8. [Conclusion](#conclusion)

## Introduction

The Windows installer produces a per-user, self-contained MSI package for qexSwitcher. It packages three executables and a generated configuration file into `%LOCALAPPDATA%\qexSwitcher`, adds a Start Menu shortcut, embeds the license text and the wizard artwork, stops the listener before replacing files and raises it again after installation, removes only its own autostart registry value on uninstall, and exposes the application through the standard “Add/Remove Programs” interface without requesting administrator privileges or elevation.

The deliverable is created by a single PowerShell build script that compiles two Cargo crate pairs, stamps assets into a staging folder, initializes `config.json` with defaults using the release executable itself, and calls WiX v4 to assemble the MSIs. The WiX project then maps the staged files to explicit components, marks the configuration file as `NeverOverwrite` + `Permanent`, registers a user-scoped Start Menu shortcut, overrides the license and artwork variables inherited from the WiX UI library, and schedules three actions: `StopListener` (take the listener down before `InstallValidate`), `StartApp` (raise the listener after `InstallFinalize`), and `AutostartOff` (take the package's own autostart entry out of `HKCU` on uninstall).

This page focuses only on installation behavior and the artifacts directly involved in building and deploying the MSI. Application hotkey handling, clipboard pipeline, and UI behavior are not installer concerns.

## Project Structure

The installer area holds the manifest, the orchestration script, and the assets that the wizard displays:

- `installer/product.wxs` — WiX v4 product definition using `WixToolset.UI.wixext`.
- `installer/build.ps1` — one-command orchestration script used during release builds.
- `installer/license-ru.rtf` — MIT license text rendered on the `LicenseAgreementDlg` page.
- `installer/bitmap/banner.bmp` (105 270 bytes) and `installer/bitmap/dialog.bmp` (156 118 bytes) — wizard artwork as 8-bit BMP.

The three generated assets come from `tools/make-installer-art.py`. The generator is deterministic: re-running it reproduces the committed bytes, which was measured by comparing MD5 sums before and after a regeneration.

```mermaid
graph TB
    Cargo["Cargo workspace"] --> App["switch.exe"]
    Cargo --> Stub["stub.exe"]
    Cargo --> Ui["switch-ui.exe"]

    BuildScript["installer/build.ps1"] --> Binaries["target\\release<br/>switch.exe<br/>switch-ui.exe<br/>stub.exe"]
    BuildScript --> Stage["target\\msi\\stage<br/>switch.exe<br/>switch-ui.exe<br/>stub.exe<br/>config.json"]

    Wxs["installer/product.wxs"] --> Stage
    Wxs --> Msi["target\\msi<br/>qexSwitcher-<version>-win-x64.msi"]

    App --> AppConfig["config.json<br/>next to switch.exe"]
    InstallRoot["%LOCALAPPDATA%\\qexSwitcher"] --> App
    InstallRoot --> Stub
    InstallRoot --> Ui
    InstallRoot --> AppConfig
```

**Diagram sources**
- [product.wxs:40-181](file://installer/product.wxs#L40-L181)
- [build.ps1:55-119](file://installer/build.ps1#L55-L119)

### Relevant Package Layout

| Level | Purpose | Owned By |
|---|---|---|
| `crates/app` | Hotkey listener (`switch.exe`) | `cargo -p switch-app` |
| `crates/stub` | Debug helper (`stub.exe`) | `cargo -p switch-stub` |
| `crates/ui` | Hotkey editor (`switch-ui.exe`) | `cargo -p switch-ui` |
| `crates/core` | Configuration schema and default writer | shared Rust crate |
| `installer/product.wxs` | MSI component mapping | WiX v4 |
| `installer/build.ps1` | Compilation, staging, initialization, and MSI build | PowerShell |

**Section sources**
- [build.ps1:1-120](file://installer/build.ps1#L1-L120)
- [product.wxs:1-181](file://installer/product.wxs#L1-L181)

## Core Components

### Product Definition (`installer/product.wxs`)

The product is per-user and installs under `LocalAppDataFolder`. Its metadata uses an explicit `UpgradeCode`, so older installations are replaced rather than accumulating alongside new ones when the version changes. `ProductCode` is left to automatic generation per build.

The MSI contains three top-level entities:

| Entity | Type | Key Path | Preservation Rule |
|---|---|---|---|
| `Application` | Component | `switch.exe` | Replaced on reinstall unless already present |
| `Config` | Component | `config.json` | `NeverOverwrite="yes"` + `Permanent="yes"` |
| `Shortcut` | Component | registry value under `HKCU\Software\QEX\qexSwitcher` | Tied to shortcut presence |

Beside these three components the manifest declares three custom actions (`StopListener`, `StartApp`, `AutostartOff`) and one UI property (`WIXUI_EXITDIALOGOPTIONALTEXT`); it deliberately declares no `Run`-key component. See [Autostart Ownership](#autostart-ownership) and [Listener Lifecycle: StopListener and StartApp](#listener-lifecycle-stoplistener-and-startapp).

#### Installed File Roles

| Artifact | Location | Role |
|---|---|---|
| `switch.exe` | `%LOCALAPPDATA%\qexSwitcher` | Primary listener; also creates `config.json` through `--init` |
| `switch-ui.exe` | `%LOCALAPPDATA%\qexSwitcher` | Hotkey editing window |
| `stub.exe` | `%LOCALAPPDATA%\qexSwitcher` | Debug program referenced by documentation |
| `config.json` | `%LOCALAPPDATA%\qexSwitcher` | User settings; survives repair, major upgrades and full uninstall (`Permanent`, measured 2026-12-08) |

The license RTF and the two bitmaps are not installed files. WiX moves the license into the `RichText` table (it appears in the decompile as the `Text` of the `LicenseText` control) and the artwork into the `Binary` table as `WixUI_Bmp_Banner` and `WixUI_Bmp_Dialog`, so neither reaches `%LOCALAPPDATA%\qexSwitcher`.

#### Upgrade and Overwrite Behavior

| Operation | `switch.exe` / binaries | `config.json` |
|---|---|---|
| Repair | Not overwritten again after first install | Not overwritten again after first install |
| Major update | Replaced | Preserved if present at update time |
| Change option | Binary components may be refreshed according to their `KeyPath` | Protected from replacement by `NeverOverwrite` |
| Uninstall | Removed | Preserved (`Permanent="yes"`, commit `41d745a`) |

The distinction between binary components and the `NeverOverwrite` config component is intentional. Because all three executables carry version information in native resources, component GUIDs cannot be automatically generated by WiX; they must remain constant across releases. Using separate GUIDs instead of per-file versioning avoids the error raised when multiple versioned files share one component.

```mermaid
flowchart TD
    Start["Installer starts"] --> CheckPerUser{"Operating system scope"}
    CheckPerUser -->|"perUser"| Target["Install to %LOCALAPPDATA%\\qexSwitcher"]
    CheckPerUser -->|"System-wide"| Error["Scope requires per-user"]

    Target --> WriteBinaries["Write switch.exe, switch-ui.exe, stub.exe"]
    WriteBinaries --> HasConfig{"config.json already exists?"}
    HasConfig -->|"No"| WriteDefault["Create config.json"]
    HasConfig -->|"Yes"| SkipWrite["Skip file replacement"]
    WriteDefault --> Register["Register Start Menu shortcut"]
    SkipWrite --> Register
    Register --> Feature["Enable Product feature"]
    Feature --> Ready(["MSI installed"])

    CheckPerUser -.->|"Repair"| RepairCheck{"File present?"}
    RepairCheck -->|"Yes"| NoTouch["Leave file untouched"]
    RepairCheck -->|"No"| Rewrite["Rewrite according to key-path rule"]
```

**Diagram sources**
- [product.wxs:81-124](file://installer/product.wxs#L81-L124)

#### Autostart Ownership

The MSI does not author the autostart entry. `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\qexSwitcher` belongs to the program: the checkboxes in the tray and in the settings window and `switch.exe --autostart on|off` write and clear it. On uninstall the installer removes only its own entry, through a single scheduled action:

| Action | Command | Schedule | Condition | Return |
|---|---|---|---|---|
| `AutostartOff` | `switch.exe --autostart off-mine` (`FileRef="SwitchExe"`, `Execute="immediate"`) | `InstallExecuteSequence`, `Before="RemoveFiles"` | `REMOVE AND NOT UPGRADINGPRODUCTCODE` | `ignore` |

Three details of that row are measurements rather than assumptions:

1. `msiexec /x` logs `ACTION=INSTALL` and `REMOVE=ALL`, not `ACTION=UNINSTALL`. An `ACTION="UNINSTALL"` test therefore never fired and the `Run` value survived removal; the condition must read `REMOVE`.
2. `Before="RemoveFiles"` is required because the action executes the binary that is about to be deleted.
3. `UPGRADINGPRODUCTCODE` is excluded so that a major update cannot leave autostart switched off. The installation path does not change, so the existing value survives the upgrade on its own.

`Return="ignore"` is deliberate: clearing a convenience key is a wish, not a correctness requirement, and a failure of that process must not roll the uninstall back.

The flip side was measured by the 2026-12-08 audit (item 2.23): `--autostart off` also removes a `Stale` path, so uninstalling the MSI copy used to switch off the **portable** copy's autostart. Closed by commit `41d745a`: the action calls `--autostart off-mine` — the entry is cleared only when it points at the exe being removed; a foreign path (a portable copy in another folder) is left alone by uninstall. The `off` behavior in the CLI remains deliberate (with a comment in `main.rs`): the value name `qexSwitcher` is shared by all copies of the program. Cycle measurement: the foreign Run entry survived uninstall. See [2026-12-08 Audit: Defects Found and Their Closure](#2026-12-08-audit-defects-found-and-their-closure).

Keeping the value out of the MSI's `Registry` table is what makes repair safe. A repair re-applies the registry values a package authors — that is the `u` bit of `REINSTALLMODE`, documented as “apply all registry keys and values that are written to HKEY_CURRENT_USER” — so an MSI-owned `Run` entry would return after a user switched autostart off in the tray. Measured on 2026-12-08 with `msiexec /f "{ProductCode}" /qn REINSTALLMODE=pecms`: repair left a manually deleted entry absent and a tray-enabled entry intact. With the value owned by the program this outcome does not depend on the mode string at all.

**Section sources**
- [product.wxs:26-38](file://installer/product.wxs#L26-L38)
- [product.wxs:144-164](file://installer/product.wxs#L144-L164)
- [autostart.rs:1-40](file://crates/win/src/autostart.rs#L1-L40)

#### Listener Lifecycle: StopListener and StartApp

The installer manages the listener through two short-lived calls of the same `switch.exe` (commits `fcc28fd` and `41d745a`):

| Action | Command | Position | Condition | Return |
|---|---|---|---|---|
| `StopListener` | `switch.exe --stop-listener` | `Before="InstallValidate"` | `NOT UPGRADINGPRODUCTCODE` | `ignore` |
| `StartApp` | `switch.exe --start-listener` | `After="InstallFinalize"` | `NOT REMOVE` | `ignore` |

The `--start-listener` switch is a short-lived launcher: it checks the instance mutex, exits immediately if a listener is alive, otherwise raises a **detached** copy (`DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`, stdio to null) and exits within ~50 ms. The listener keeps living as a grandchild outside the msiexec process tree. This is a necessity, not a convenience: an exe CustomAction with `Return="ignore"` is type 82, a **synchronous wait for the direct child**; the exit code does not affect the transaction outcome. Launching the listener itself hung msiexec dead (measured 2026-12-08: listener alive, `InstallFinalize` completed, the action never finishes; killing the listener's pid completed the transaction instantly). `asyncWait` (type 146) also waits — the transaction waits for deferred actions at the end.

The `--stop-listener` switch posts `Takeover` and waits for the process to end itself: 2 s for a graceful exit (40 probes of 50 ms), then a forced kill and up to 1 s more of waiting; it returns control only when the process is gone. If no listener is running there is nothing to stop, which is success. If the pid has already been replaced, the new process is not touched. The `--signal takeover` signal is not suitable for the installer: it only posts a message and returns, while the listener finishes its journal and removes the icon after the action has already returned.

The positions were chosen by measurement. Stopping after `InstallValidate` left uninstall hanging for 29.7–58 s: `InstallValidate` opens a Restart Manager session, which finds `switch.exe` holding the file and waits for it to exit, while the listener's message-only window does not answer `WM_QUERYENDSESSION`. The early stop removes the holder before costing — there is nobody left to wait for; the position works both for install (before `InstallFiles`, which will not overwrite a busy exe) and for uninstall (before `RemoveFiles`). In the context of the old version being removed `UPGRADINGPRODUCTCODE` is set, so `StopListener` stays silent there and the new version stops the listener itself. `StartApp` after `InstallFinalize` raises the program on both install and upgrade (condition `NOT REMOVE`); otherwise an upgrade would leave the product switched off until the next logon.

The action Id is `StartApp`, not `StartListener`: `StartListener` is already the name of the Start Menu shortcut in the manifest, and two identical names would be indistinguishable in the installation log.

**Section sources**
- [product.wxs:179-246](file://installer/product.wxs#L179-L246)
- [main.rs:778-855](file://crates/app/src/main.rs#L778-L855)

#### Why the completion-page checkbox is not used

The WiX UI library offers `WIXUI_EXITDIALOGOPTIONALCHECKBOX` on `ExitDialog`, and shipping a dead control was rejected. Two independent facts make it dead here:

- The library publishes no event on the `Finish` button — the decompile shows `Finish` => `EndDialog Return` only — so nothing reads the checkbox property.
- Any action scheduled `After="InstallFinalize"` executes *before* the completion page is displayed (`ExitDialog` runs `OnExit="success"`). The measured log confirms it: the `Run` value was already present in the registry while the final page was open, and unchecking the box (`BM_GETCHECK` 1 → 0) then pressing “Готово” (Finish) left the value in place.

The workarounds were each tried against the compiler rather than argued about:

| Attempt | Result |
|---|---|
| `<Control>` inside `<DialogRef>` of `ExitDialog` | error WIX0005 |
| `<Publish>` inside `<DialogRef>` | error WIX0005 |
| Own copy of `ExitDialog` next to `ui:WixUI` | error WIX0091 — Duplicate Dialog/Control/Property |
| Action scheduled `After="ExitDialog"` | error WIX0177 — a special termination action with a negative sequence number |
| `[&AppFolder]` in a `CustomAction` target | ICE03 — invalid format string |

A real checkbox needs an interface of the project's own — a burn-based `.exe` installer or a custom wizard page. That is recorded in the release backlog. The checkboxes promised to the user arrived earlier and live in the settings window (commit `8e7badc`): three config fields and autostart, see the “Tauri Settings Window Crate (switch-ui)” page. Until then the completion page carries a plain sentence instead, through the library's own `OptionalText` control:

```xml
<Property Id="WIXUI_EXITDIALOGOPTIONALTEXT"
          Value="Автозапуск при входе в систему включается галкой в значке в трее или командой switch.exe --autostart on" />
```

The control's `ShowCondition` contains `NOT Installed`, so the line is hidden during repair and during “Change”. The stock `OptionalCheckBox` control remains in the package but stays hidden because `WIXUI_EXITDIALOGOPTIONALCHECKBOXTEXT` is not defined.

**Section sources**
- [product.wxs:126-142](file://installer/product.wxs#L126-L142)
- [product.wxs:144-164](file://installer/product.wxs#L144-L164)

### Build Script (`installer/build.ps1`)

The build script has three primary responsibilities: compile release artifacts safely, prepare an isolated staging directory, and produce the final MSI.

It accepts:

| Parameter | Effect |
|---|---|
| `-Version` | Overrides the version extracted from `[workspace.package]` |
| `-SkipCompile` | Uses already built binaries under `target\release` |
| `-OutDir` | Changes the output root, defaulting to `target\msi` |

Two separate `cargo build --release` invocations are required because `crates/ui` is excluded from `default-members`. Including it in a normal release build would merge Windows feature flags into `switch.exe`, introduce `TaskDialogIndirect`, and cause load-time failure even though the application binary itself does not call it. Compiling `switch-app` and `switch-stub` together produces a small listener that remains free of unnecessary imports; `switch-ui` is built explicitly afterward as its own process.

#### Build Sequence

```mermaid
sequenceDiagram
    participant Dev as "Developer"
    participant Script as "installer/build.ps1"
    participant Cargo as "cargo build"
    participant Switch as "switch.exe --init"
    participant WiX as "wix build"
    participant FS as "File System"

    Dev->>Script: Run installer/build.ps1
    Script->>Script: Parse Version / OutDir / SkipCompile
    alt Compile required
        Script->>Cargo: build -p switch-app -p switch-stub
        Cargo-->>Script: target\release switch.exe, stub.exe
        Script->>Cargo: build -p switch-ui
        Cargo-->>Script: target\release switch-ui.exe
    end
    Script->>FS: Create target\msi\stage
    Script->>FS: Copy three binaries into stage
    Script->>Switch: Run --init inside stage directory
    Switch-->>FS: Create stage\config.json
    Switch-->>Script: Exit code and default config path
    Script->>WiX: wix build product.wxs
    WiX-->>FS: Write MSI into OutDir
```

**Diagram sources**
- [build.ps1:48-120](file://installer/build.ps1#L48-L120)

#### Asset Stamping and Safety Checks

The script enforces several preconditions before reaching WiX:

1. It reads the first `version = ...` line from `Cargo.toml` when no override is supplied.
2. Missing release binaries abort compilation early rather than failing inside WiX.
3. The staging directory is deleted and recreated so previous build artifacts do not persist silently.
4. `--init` runs in the same working directory where the staged `switch.exe` will live, because the configuration logic places `config.json` next to the running executable.
5. The script waits explicitly with `Start-Process -Wait`, since GUI-subsystem binaries launched via PowerShell otherwise return control before the initialization completes.
6. The resulting `config.json` is verified before `wix build` is invoked.
7. If `wix` is not present, it reports the required `dotnet tool install --global wix` instruction instead of producing a vague command-not-found error.

A useful debugging artifact is `target\msi\stage`: it can be inspected visually before installation, including whether `config.json` contains expected default settings rather than a collaborator’s local configuration.

#### Quiet Installation Notes

Windows Installer quiet modes supported by this MSI follow standard `msiexec` behavior:

| Scenario | Practical Result |
|---|---|
| Normal GUI install | Shows the WiX `WixUI_InstallDir` dialog pointing at `%LOCALAPPDATA%\qexSwitcher`, with the bundled license page and product artwork |
| `ALLUSERS=1` or machine-scope upgrade | The product is declared `Scope="perUser"`, so a system-wide intent is inconsistent with the manifest |
| Silent user install | Use an accepted `msiexec` property list with `/i`; the silent form should not require admin privileges |
| Silent uninstall | Use `/x` with the product GUID or product name; removes ARP entries, the shortcut, and — through `AutostartOff` — the package's own autostart value (`off-mine`); `config.json` survives uninstall (`Permanent`) |
| Logging | Add `log=path.log` to capture MSI operation details |
| Forced overwrite | `REINSTALL=ALL REINSTALLMODE=vomus` overrides standard `NeverOverwrite` rules |
| Test-only installation | `MSIINSTALLPERUSER=1` is redundant because the product already requests per-user installation |

In particular, the product intentionally targets the current user. It stores shortcuts and related state under `HKCU`, so forcing a machine-wide install would elevate every subsequent update. For automated deployment, prefer the per-user implicit behavior unless a group policy environment explicitly needs another strategy.

```mermaid
flowchart TD
    Invoke["Invoke MSI"] --> ScopeCheck{"Admin rights required?"}
    ScopeCheck -->|"No"| PerUser["Apply to current user"]
    ScopeCheck -->|"Yes"| Elevation{"UAC prompt needed?"}
    Elevation -->|"Machine scope"| Reject["Declines per-user product manifest"]
    Elevation -->|"User scope"| Continue["Continue silently"]
    PerUser --> WriteFiles["Write non-versioned files"]
    WriteFiles --> PreserveConfig{"config.json exists?"}
    PreserveConfig -->|"Yes"| Keep["Keep existing file"]
    PreserveConfig -->|"No"| Write["Write default config"]
    Keep --> Complete["Complete"]
    Write --> Complete
```

[No sources needed since this flow illustrates general Windows Installer behavior applied to the existing per-user manifest]

## Detailed Component Analysis

### WiX Product Structure

The `.wxs` file follows WiX v4 conventions and enables `WixToolset.UI.wixext` for the installation dialog. The installer path is rooted in `LocalAppDataFolder\AppFolder`, while the shortcut is rooted in `ProgramMenuFolder\AppMenu`.

| Attribute | Value or Source | Why It Matters |
|---|---|---|
| `UpgradeCode` | Constant UUID in the manifest | Identifies the product across versions |
| `ProductCode` | Generated per build | Allows automatic removal of the previous version during a major update |
| `Scope` | `perUser` | Keeps installation within the current user profile |
| `InstallerVersion` | `500` | Matches modern Windows Installer behavior |
| `Language` | `1049` | Russian language identity |
| `MediaTemplate` | Embedded CAB | Keeps the MSI self-contained |
| `WixUI_InstallDir` | Points to `AppFolder` | Allows the user to review the per-user install location |
| `WIXUI_EXITDIALOGOPTIONALTEXT` | Russian sentence about the tray and `--autostart on` | Informs the user instead of offering a checkbox that cannot work |
| `WixUILicenseRtf` | `installer/license-ru.rtf` | Replaces the Lorem-ipsum placeholder that the stock library ships |
| `WixUIBannerBmp` / `WixUIDialogBmp` | `installer/bitmap/banner.bmp`, `installer/bitmap/dialog.bmp` | Replaces the red WiX logo artwork with the product palette |
| `MajorUpgrade/@Schedule` | `afterInstallExecute` | Moves `RemoveExistingProducts` from 1401 to 6501, which is what keeps `config.json` through an upgrade |
| `MajorUpgrade/@AllowSameVersionUpgrades` | `yes` | A rebuilt MSI of the same version counts as an upgrade and removes the previous ARP registration instead of adding a second one (measured 2026-12-08: two entries with the same version without the attribute) |

#### ARP Integration

The MSI registers application metadata in the Windows Add/Remove Programs table. The relevant properties include display name, version, URL, icon reference, description, and keywords. Although WiX sets most ARP fields automatically, `DisplayIcon` must be set explicitly because the installer does not bind the executable resource directly for this view.

#### Generated Installer Assets

`installer/build.ps1` does not create the license or the artwork; both live in the repository and are referenced by `WixVariable`. `tools/make-installer-art.py` produces them on demand so the placeholders never come back silently:

| Asset | Target | Constraint that shaped it |
|---|---|---|
| `license-ru.rtf` | `RichText` table, shown by `LicenseText` | `ScrollableText` reads RTF, not plain text; Cyrillic is written as `\uN?` escapes in an ANSI RTF header with `fcharset204` |
| `banner.bmp` | `Binary/WixUI_Bmp_Banner` | 493×212, 8-bit indexed; landing palette — graphite `#10171C`, mint `#7CE7B2` |
| `dialog.bmp` | `Binary/WixUI_Bmp_Dialog` | 497×312, 8-bit indexed; the tray sign glyph scaled from `crates/ui/icons` |

`wix msi validate` on the finished package reports no ICE08 finding for these two streams (105 270 and 156 118 bytes); the accepted findings remain ICE38 ×2 and ICE91 ×4.

**Section sources**
- [product.wxs:166-177](file://installer/product.wxs#L166-L177)
- [make-installer-art.py:1-135](file://tools/make-installer-art.py#L1-L135)

#### Upgrade Code Consistency

`UpgradeCode` is fixed by hand. That choice has two direct consequences:

1. A version bump generates a new `ProductCode`, causing Windows Installer to detect an update or replacement scenario rather than creating an unrelated second entry.
2. Static component GUIDs avoid the multi-file versioning limitation that occurs when more than one component file carries its own version resource.

Changing any of these identifiers now would break smooth upgrading unless a coordinated legacy migration step is added to the release plan.

#### Component Relationships

```mermaid
classDiagram
    class WixPackage {
        +string Name
        +string Manufacturer
        +string Version
        +string UpgradeCode
        +string Scope
        +short InstallerVersion
        +uint Language
    }

    class StandardDirectory {
        +string Id
        +string Name
        +Directory[] Children
    }

    class Component {
        +string Id
        +bool Bitness
        +string Guid
        +string NeverOverwrite
        +File[] Files
        +Shortcut[] Shortcuts
        +RegistryValue[] RegistryValues
    }

    class File {
        +string Source
        +string KeyPath
    }

    class Shortcut {
        +string Id
        +string Name
        +string Description
        +string Target
        +string WorkingDirectory
    }

    class RegistryValue {
        +string Root
        +string Key
        +string Name
        +string Type
        +string Value
        +string KeyPath
    }

    class MediaTemplate {
        +bool EmbedCab
    }

    WixPackage --> MediaTemplate : "contains"
    WixPackage --> StandardDirectory : "roots install layout"
    StandardDirectory --> Directory : "local app data folder"
    Directory --> Component : "Application"
    Directory --> Component : "Config"
    Component --> File : "has 1..3"
    WixPackage --> StandardDirectory : "roots start menu"
    StandardDirectory --> Directory : "application menu folder"
    Directory --> Component : "Shortcut"
    Component --> Shortcut : "adds entry"
    Component --> RegistryValue : "tracks shortcut"
```

**Diagram sources**
- [product.wxs:81-124](file://installer/product.wxs#L81-L124)

#### Upgrade and Repair Data Model

```mermaid
stateDiagram-v2
    [*] --> CleanInstallation
    CleanInstallation --> Installed : "first install"
    CleanInstallation --> ExistingConfigPreserved : "already installed without config"

    Installed --> Repaired : "repair"
    Installed --> Upgraded : "major update replaces old version"
    Installed --> Deleted : "uninstall"

    ExistingConfigPreserved --> Repaired : "repair"
    ExistingConfigPreserved --> ConfigStillExists : "update finds user config"
    ExistingConfigPreserved --> Deleted : "uninstall"

    Repaired --> Installed : "component restored"
    ConfigStillExists --> Installed : "preserved config retained"
    Installed --> Deleted : "uninstall"

    Deleted --> [*]
    Upgraded --> Installed : "new version active"
```

[No sources needed since this diagram summarizes documented upgrade, repair, and uninstall transitions implied by the manifest and script behavior]

Measured transitions on 2026-12-08 (WiX 7.0.1, `qexSwitcher-0.3.1-win-x64.msi`, 2 961 408 bytes, md5 `3170b81c…`):

| Scenario | Observed result |
|---|---|
| `msiexec /i "<MSI>" /qn` | four files in `%LOCALAPPDATA%\qexSwitcher`, Start Menu shortcut, ARP entry — and **no** `Run` value |
| Full GUI walk | license page renders the Russian MIT text, wizard art is the product's, completion page shows the autostart hint line |
| `msiexec /f "{ProductCode}" /qn REINSTALLMODE=pecms` | binaries refreshed, `Run` value untouched, `config.json` untouched |
| major upgrade 0.2.0 → 0.3.1 (default schedule) | old version removed, new one registered — but `config.json` gone with it: three files left in the folder |
| major upgrade 0.2.0 → 0.3.2 (`afterInstallExecute`) | one ARP entry, `config.json` intact, the user edit and the file `mtime` unchanged |
| `--autostart on`, then 0.3.2 → 0.3.3 | the `Run` value and `config.json` both survive the upgrade |
| `msiexec /x "{ProductCode}" /qn` | folder, shortcut, ARP entry removed and the `Run` value cleared by `AutostartOff` (measured before `Permanent`: since commit `41d745a` `config.json` survives uninstall and the non-empty folder stays) |

Because `ProductCode` is regenerated per build, the value used by `/x` and `/f` has to be read from the live ARP key or from the log; reusing an old code returns 1603.

**Section sources**
- [product.wxs:26-38](file://installer/product.wxs#L26-L38)

#### Upgrade Scheduling and Config Survival

`wix msi decompile` does not print the standard action rows, so the order has to be read from the database itself: `MsiOpenDatabaseW` → `MsiDatabaseOpenViewW` → `MsiViewExecute` → `MsiViewFetch` over `SELECT * FROM InstallExecuteSequence`. Those `msi.dll` entry points are reachable from plain Python through `ctypes`, which is the least ceremony available.

| Manifest | `RemoveExistingProducts` | `InstallFinalize` | Consequence for `config.json` |
|---|---|---|---|
| `<MajorUpgrade>` (WiX default) | 1401 | 6600 | the old version is uninstalled before the new files are written, so `NeverOverwrite` has nothing left to protect |
| `<MajorUpgrade Schedule="afterInstallExecute">` | 6501 | 6600 | the components — eternal GUIDs — already belong to the new installation, so the late removal leaves its files alone |

Measured on 2026-12-08 against identical binaries (`-SkipCompile`): the default schedule deleted the file on 0.2.0 → 0.3.1, while `afterInstallExecute` kept both the user edit and the `mtime` on 0.2.0 → 0.3.2 and on 0.3.2 → 0.3.3, with exactly one Add/Remove Programs entry afterwards in both cases. Autostart enabled before the upgrade survived it too, because the `AutostartOff` condition excludes `UPGRADINGPRODUCTCODE`.

The price of the late schedule: during the upgrade the old product is still registered, and a failed upgrade can leave two entries in Add/Remove Programs. For a program with no services and no drivers that is cheaper than losing the user's hotkeys.

**Section sources**
- [product.wxs:64-79](file://installer/product.wxs#L64-L79)
- [product.wxs:35-38](file://installer/product.wxs#L35-L38)

### Build Pipeline Details

#### Cargo Crate Boundary Enforcement

The build script replicates the reasoning expressed in the workspace manifest comment: compiling `crates/ui` together with `crates/app` changes the feature graph of the shared `windows` crate. The result can bring in controls APIs that fail to resolve at load time for the headless listener process. Separating the commands keeps the listener stable.

| Command | Produces | Included by Default |
|---|---|---|
| `cargo build --release -p switch-app -p switch-stub` | `switch.exe`, `stub.exe` | Yes, via `default-members` |
| `cargo build --release -p switch-ui` | `switch-ui.exe` | No, deliberately excluded |
| `wix build` | `qexSwitcher-<version>-win-x64.msi` | Outside Cargo |

#### Initialization Contract

`--init` performs a deterministic setup contract suitable for scripted use:

1. The caller launches `switch.exe --init` in the intended install directory.
2. The executable writes a default `config.json` beside itself.
3. The executable exits with a success code on completion.
4. The script verifies both the exit code and file existence before packaging.

This prevents packaging a stale, developer-specific `config.json`. The actual `config.json` source comes from `Config::default()` serialization and is validated by tests that assert it round-trips cleanly and produces predictable warnings.

```mermaid
flowchart TD
    Entry["build.ps1 begins"] --> ReadVersion{"Version argument provided?"}
    ReadVersion -->|"No"| ReadCargo["Read first version line from Cargo.toml"]
    ReadVersion -->|"Yes"| UseGiven["Use supplied Version"]
    ReadCargo --> PrepareStage
    UseGiven --> PrepareStage

    PrepareStage{"SkipCompile enabled?"} -->|"Yes"| CheckBinaries
    PrepareStage -->|"No"| CompileListener["Build switch-app and switch-stub"]
    CompileListener --> BuildUi["Build switch-ui"]
    BuildUi --> CheckBinaries

    CheckBinaries{"All EXEs present?"} -->|"No"| AbortCompile["Abort before staging"]
    CheckBinaries -->|"Yes"| CopyExes["Copy to clean stage directory"]
    CopyExes --> Init["Run switch.exe --init"]
    Init --> InitOk{"Exit code zero and config.json created?"}
    InitOk -->|"No"| AbortInit["Stop build and report failure"]
    InitOk -->|"Yes"| CheckWiX{"wix command available?"}
    CheckWiX -->|"No"| ReportTool["Emit dotnet wix install message"]
    CheckWiX -->|"Yes"| Assemble["Run wix build with variables"]
    Assemble --> Output["Print size and staged files"]
```

**Diagram sources**
- [build.ps1:48-120](file://installer/build.ps1#L48-L120)
- [config.rs:173-261](file://crates/core/src/config.rs#L173-L261)
- [main.rs:200-215](file://crates/app/src/main.rs#L200-L215)

#### Configuration Defaults Are Programmed Behavior, Not Documentation Only

The default configuration is part of the installer promise. Tests verify that:

- The default config path resolves next to the executable.
- Reading a missing configuration file creates it deterministically.
- Fresh default content round-trips without errors.
- The initial rule set contains both the primary remapping entry and the double-press rule.
- Expected tray-related defaults have their documented values.
- Only the known cross-keycase warning is reported, preventing a confusing noise cycle on first launch.

These guarantees matter for the installer because packaging a different default behavior or a config writer change could alter startup UX without changing installer components.

**Section sources**
- [product.wxs:96-104](file://installer/product.wxs#L96-L104)
- [build.ps1:1-120](file://installer/build.ps1#L1-L120)
- [Cargo.toml:6-19](file://Cargo.toml#L6-L19)
- [config.rs:41-793](file://crates/core/src/config.rs#L41-L793)
- [main.rs:89-215](file://crates/app/src/main.rs#L89-L215)

## Dependency Analysis

### WiX Dependency Chain

The installation boundary depends on:

```mermaid
graph LR
    Workspace["Cargo workspace"] --> AppCrate["switch-app"]
    Workspace --> StubCrate["switch-stub"]
    Workspace --> UiCrate["switch-ui"]
    AppCrate --> WinCrate["switch-win"]
    AppCrate --> CoreCrate["core"]
    StubCrate --> CoreCrate

    BuildScript["installer/build.ps1"] --> Executables["Release EXEs"]
    Executables --> Init["switch.exe --init"]
    Init --> DefaultConfig["Generated config.json"]

    Wxs["installer/product.wxs"] --> WiXExt["WixToolset.UI.wixext"]
    Wxs --> Variables["Version, Stage, RepoRoot"]
    Variables --> Staging["target\\msi\\stage"]
    Staging --> Executables
    Staging --> DefaultConfig

    WiXExt --> MSI["qexSwitcher-<version>-win-x64.msi"]
```

**Diagram sources**
- [build.ps1:48-120](file://installer/build.ps1#L48-L120)
- [product.wxs:40-181](file://installer/product.wxs#L40-L181)
- [Cargo.toml:1-20](file://Cargo.toml#L1-L20)

### Runtime File and State Dependencies

After installation, the runtime behavior relevant to distribution is simpler than the full application surface:

| Deployment Concern | Owner | Failure Mode |
|---|---|---|
| Binary absence | Build script validation | Build fails before MSI creation |
| Missing config at first run | `config::load` fallback | Creates defaults next to the executable or falls back to current directory |
| Invalid config at runtime | Configuration loader | Reported through logging mechanisms, not installation logic |
| Shortcut missing | `Shortcut` component removal | Uninstall removes the registry-tracking value |
| Per-user scope mismatch | WiX package manifest | Elevated or system-wide intent does not match `perUser` declaration |

### Circular and Coupling Notes

There are no circular dependencies between the installer and the compiled binaries. The strongest coupling is the convention that the config initializer writes `config.json` in the process working directory, which the installer mirrors by launching `--init` from the staging folder. Any future change to that location should update both the launcher convention and the installer build step together.

**Section sources**
- [product.wxs:120-124](file://installer/product.wxs#L120-L124)
- [build.ps1:48-120](file://installer/build.ps1#L48-L120)
- [config.rs:173-261](file://crates/core/src/config.rs#L173-L261)

## Performance Considerations

The installer is small and fast by design:

- Three binaries, one JSON file, one RTF license, and two 8-bit wizard bitmaps (105 270 and 156 118 bytes).
- One embedded CAB.
- Three immediate custom actions (`StopListener`, `StartApp`, `AutostartOff`), each a short-lived call of `switch.exe`; no deferred, elevated, or nested-engine actions.
- No download steps.
- No large embedded images beyond `AppIcon.ico` (ARP metadata) and the two wizard bitmaps.

Replacing the placeholder artwork grew the package from 2 727 936 bytes (0.3.1 before the change) to 2 961 408 bytes — roughly 233 472 bytes of palette BMP data for a wizard the user actually looks at once.

Compilation costs dominate duration, not MSI assembly. Splitting the listener and UI compilations avoids pulling an unnecessary GUI dependency into the listener and makes each cargo phase independently testable. Staging happens once per build, and `wix build` consumes a minimal directory tree.

For repeated developer iteration, `-SkipCompile` avoids rebuilding binaries already produced in the current session. For a controlled release, always build fresh and pass `-Version` explicitly so the MSI, the executable resources, and the release tag stay synchronized.

## Troubleshooting Guide

### Common Build Failures

| Symptom | Likely Cause | Resolution |
|---|---|---|
| `wix не в PATH` | WiX CLI is not installed | Install the global `wix` dotnet tool |
| `Нет ...exe — собери без -SkipCompile` | Required binary missing in `target\release` | Remove `-SkipCompile` or copy the expected EXE before staging |
| `cargo build ... вернул` | Crate build failed | Inspect the cargo log before retrying |
| `switch.exe --init вернул` | Initializer exited with a non-zero code | Run `.\target\msi\stage\switch.exe --init` manually |
| `--init не создал config.json` | Initializer did not write the expected file | Check permissions and working directory |
| MSI installs but config differs | Wrong variable, stale stage, or skipped init | Delete `target\msi`, rebuild without `-SkipCompile`, inspect `target\msi\stage` |
| Old entry remains after update | `UpgradeCode` was changed | Restore the original UUID or add a migration step |
| Per-user install fails in elevated context | Silent system-wide intent conflicts with `Scope="perUser"` | Install under the current user without forcing machine scope |
| `error WIX0005` on a `Control` or `Publish` inside a `DialogRef` | WiX v4 forbids extending a dialog borrowed from the library | Own dialog, or move to a burn-based installer |
| `error WIX0091 Duplicate Dialog` when re-declaring `ExitDialog` | the library dialog is already defined in the same section | same as above |
| `error WIX0177` when scheduling an action `After="ExitDialog"` | `ExitDialog` is a special termination action with a negative sequence number | schedule inside `InstallExecuteSequence`, before `InstallFinalize` |
| `ICE03 invalid format string` on a `[&AppFolder]` target | the validated column rejects that format | use `FileRef` and keep only parameters in `ExeCommand` |
| `error WIX0104` about an invalid character while reading the `.wxs` | a generator wrote a raw 0x08 (from `\b` inside a non-raw Python string) | generate paths with escaped/backslash-safe literals |
| `msiexec /f` or `/x` returns 1603 | the ProductCode is stale — a new build generates a new one | read the live code from ARP or from the install log |

### Validation Checklist Before Publishing

1. Confirm `Cargo.toml` `[workspace.package] version` matches the intended release tag.
2. Verify `target\release\switch.exe`, `switch-ui.exe`, and `stub.exe` exist.
3. Inspect `target\msi\stage` before calling WiX.
4. Confirm `stage\config.json` contains only default values.
5. Confirm the resulting MSI name contains `win-x64`.
6. Perform a clean uninstall and reinstallation to validate both first-run defaults and upgrade behavior.
7. Check “Add/Remove Programs” for correct name, version, and icon.
8. Validate that uninstall removes the shortcut and ARP entry.
9. After installation, confirm that the application locates `config.json` next to `switch.exe`.
10. Decompile the package (`wix msi decompile <msi> -o out.wxs`) and confirm: three `Custom` rows in `InstallExecuteSequence` (`StopListener` before `InstallValidate`, `StartApp` after `InstallFinalize`, `AutostartOff` before `RemoveFiles`), `WIXUI_EXITDIALOGOPTIONALTEXT` present, no `WIXUI_EXITDIALOGOPTIONALCHECKBOX` property, license and bitmap variables resolved.
11. Run `wix msi validate <msi>` and compare the findings with the accepted list (ICE38 ×2, ICE91 ×4).
12. Walk the wizard once in GUI mode; confirm the Russian license text renders and the completion page shows the autostart hint.
13. After a silent install assert that `HKCU\...\Run` has no `qexSwitcher` value, then set it through `switch.exe --autostart on` and uninstall silently to assert `AutostartOff` (`off-mine`) removed it while `config.json` stayed. A foreign path in `Run` (a portable copy) must survive uninstall.
14. Confirm `tools/make-installer-art.py` still reproduces the committed `license-ru.rtf` and bitmaps byte for byte.

### Manual Testing Commands

| Action | Command Shape |
|---|---|
| Install silently for current user | `msiexec /i "<MSI>" /qn` |
| Uninstall silently | `msiexec /x "{ProductCode}" /qn` |
| Full MSI log | `msiexec /i "<MSI>" /l*v "<Log>.log"` |
| Force overwrite of protected files | Include `REINSTALLMODE=vomus` or equivalent property |
| Inspect staging contents | Open `target\msi\stage` after build |
| Install with the full wizard | `msiexec /i "<MSI>"` |
| Repair without rewriting HKCU values | `msiexec /f "{ProductCode}" /qn REINSTALLMODE=pecms` |
| Inspect the built package | `wix msi decompile "<MSI>" -o out.wxs` |
| Run the ICE suite | `wix msi validate "<MSI>"` |
| Read the action order | query `InstallExecuteSequence` through `msi.dll` — `wix msi decompile` omits standard actions |
| Autostart on/off from the program | `switch.exe --autostart on`, `switch.exe --autostart off`, `switch.exe --autostart off-mine` (clear only the package's own entry) |
| Raise the listener detached | `switch.exe --start-listener` |
| Stop the listener and wait for its exit | `switch.exe --stop-listener` |

Replace `<MSI>` with the path produced by the script and `{ProductCode}` with the value from the installed product or log. Silent behavior is governed by standard MSI properties; the product itself declares only per-user scope and does not embed special quiet-action behavior.

Two operational notes from the 2026-12-08 runs. `/l*v` logs are Unicode — read them as UTF-16, otherwise the interesting lines look like noise. And the wizard windows are not standard dialogs: their class is `MsiDialogCloseClass` and their checkbox style is `BS_CHECKBOX` (0x02), which is what a scripted `BM_GETCHECK`/`BM_CLICK` probe has to filter on when driving the wizard without stealing focus.

**Section sources**
- [build.ps1:1-120](file://installer/build.ps1#L1-L120)
- [product.wxs:43-180](file://installer/product.wxs#L43-L180)
- [config.rs:173-261](file://crates/core/src/config.rs#L173-L261)
- [make-installer-art.py:1-135](file://tools/make-installer-art.py#L1-L135)

### 2026-12-08 Audit: Defects Found and Their Closure

The audit ([docs/audit-2026-12-08.md](file://docs/audit-2026-12-08.md), §1, §2 “Installer”, §8) measured a working build of the installer cycle and found defects that changed the contract described above. Critical item 1.1 and all four installer items were closed in the same branch: `fcc28fd` (the `--start-listener` launcher), `41d745a` (`--stop-listener`, `Permanent`, `AllowSameVersionUpgrades`, `off-mine`), `8e7badc` (settings-window checkboxes instead of an MSI-wizard checkbox).

| № | Defect | Measurement / mechanism | Status |
|---|---|---|---|
| 1.1 | the install hangs on `StartApp` with `Return="ignore"` | an exe CustomAction with `Return="ignore"` is type 82, a **synchronous wait for the direct child**; `switch.exe` lives forever, so `/i` and `/qn` never return a code and other MSIs get 1618. Killing pid 25716 completed the transaction instantly. `asyncWait` (type 146) also waits | closed by `fcc28fd`: the action calls the short-lived `--start-listener` launcher with a detached grandchild |
| 2.21 | a full uninstall wiped `config.json` | after `msiexec /x` only `switch.log` / `switch-ui.log` remained: lost hotkeys and a repeated “first run” after reinstall. `NeverOverwrite` does not protect against uninstall. The program detects the first run by the `settings_seen` mark in the config, so a removed config also meant a repeated settings window | closed by `41d745a`: the `Config` component is marked `Permanent="yes"` |
| 2.22 | `ProductCode="*"` without `AllowSameVersionUpgrades` | rebuilding the same version produced **two** ARP registrations (`{CD94B1C2-…}`, `{E21ED2C3-…}`), both removed with code 0 | closed by `41d745a`: `AllowSameVersionUpgrades="yes"` (the attribute is named exactly this, not `AllowSameVersionUpgraded`) |
| 2.23 | uninstall called `--autostart off`, which also removes a `Stale` path | uninstalling the MSI copy switched off the portable copy's autostart; the CLI behavior is deliberate, the call from the MSI was not | closed by `41d745a`: the action calls `--autostart off-mine` |
| 2.24 | the manifest comments contradicted the measurements and themselves | “per-user writes ARP to HKLM”, “ignore = asynchronous” | closed by `41d745a`: the comments were rewritten from measurements; the cycle confirmed a single ARP registration in HKLM |

#### Cycle Measurements (run after reboot, 22:29–22:30)

The `.sandbox/msi-cycle.ps1` cycle (report `.sandbox/msi-cycle.txt`, packages 0.3.900/0.3.901) is green on every invariant:

| Step | Time | Invariants |
|---|---|---|
| fresh install 0.3.900 | 1 081 ms | listener alive, one ARP registration (HKLM), config created |
| reinstall with the same file (repair) | 410 ms | one registration, config md5 `3F97831D…` untouched |
| major upgrade 0.3.900 → 0.3.901 | 852 ms | one registration, listener alive, config intact |
| uninstall after `--autostart on` | 16 334 ms (note) | ARP 0, own Run cleared, config survived uninstall |
| reinstall + a foreign path in Run | 806 ms | the foreign Run retargeted to the portable copy |
| uninstall with a foreign Run | 16 777 ms (note) | the foreign Run survived, ARP 0 |

Before the reboot the same steps took 918 / 365 / 999 ms, and uninstalls alternated between 30–58 s and 1.1–1.3 s. The cycle ceiling was raised to 90 s, a pause >10 s is recorded as a note, and the invariants remain mandatory.

#### The 15–58 s Uninstall Pause: Refuted Candidates and the Verdict

The signature is a silent gap between two `Note: 1: 2727` lines inside `InstallValidate` (`.sandbox/msi-c4.log`: 30 154 ms before the reboot, 15 573 ms after). Refuted by measurement:

- **a live listener** — `--stop-listener` removes it before `InstallValidate`, the pause remains;
- **Restart Manager** — `MSIRESTARTMANAGERCONTROL=Disable` gives 20 101 / 20 819 / 17 302 ms, no better;
- **an unresponsive window** — Nahimic3 did not answer WM_NULL in 38/38 pause measurements, but killing it did not remove the pause (15 624 ms); after it was gone every window answered and the pause stayed (see “Pause measurement traps” below for how the reply must be read);
- **network drives** — root listing and the volume API (`DriveInfo`) across C, D, M, N, Y, Z ≤ 572 ms;
- **a handle scan or CPU work** — the total handle count is stable (~126 thousand), and during the pause msiexec, MsMpEng, SearchIndexer and SearchProtocolHost accrue +0 ms of CPU;
- **network activity of msiexec/MsMpEng themselves** — not a single TCP connection during the pause.

The candidate offered at 22:40–22:43 — **a binary with a hash new to the machine** — was **withdrawn** by the overnight run 23:12–23:16. Three different stub.exe hashes (`RUSTFLAGS="-C metadata=…"`) had given 15 533 / 15 208 / 15 448 ms against 625 / 652 / 655 ms on known bytes, but the same recipe failed to repeat: packages 0.3.905 (switch.exe `480446B4D52123AABF4925766D870934`, stub `879FE9C42578673C5EC74F265B351F76`), 0.3.906 (identical bytes, a new `ProductCode`) and 0.3.907 (switch.exe `FB01B155A46FDC1141DB81E9A713A9C7`, stub `2FE3E58E12F4844E078EEFD0FCCA32C8`) uninstalled in 685 / 803 / 1 318 ms. Hash novelty is not confirmed as the cause: at 22:40–22:43 it merely coincided with a generally “slow” machine mode. A plausible but unproven common denominator of the whole 22:29–22:43 interval is the parallel load the machine was under from these very test runs.

The same run (23:07–23:16, `.sandbox/msi-trace*.txt`) refuted the remaining candidates:

- **a cold installer service** — `Stop-Service msiserver` plus an uninstall against the stopped service: 696 ms against 690 ms with the service already running; `Start-Service msiserver` itself takes 276 ms;
- **a busy environment** — a live stand listener and an open `switch-ui.exe` window: the uninstall took 1 318 ms;
- **re-removing a known package** — 0.3.901 after its first cycle: 764 ms.

The verdict: the 15–58 s pause inside `InstallValidate` remains unfound and no longer reproduces after 23:08 — not on fresh hashes, not on a busy machine, not with a stopped `msiserver`; install, reinstall and upgrade always stay ≤ 1.1 s. What is left is the assumption of a wait inside a system file check (minifilter/reputation) — a hypothesis consistent with the measurements, not a proven cause. The owner of the wait was not caught: the ETL of the slow run was lost to a race between two workers using the same ETW session name. The tracing infrastructure is ready for the next occurrence (`.sandbox/msi-trace5.ps1`, provider selectors `.sandbox/prov-list.txt` and `.sandbox/prov-sec.txt`, parsing `.sandbox/msi-etl-sel.xml`), but capturing it requires UAC, so the trace stays queued for a run with the user present. The mitigation candidate is unchanged — Authenticode signing of the binaries.

##### Pause measurement traps

- `logman create trace` accepts `-p` exactly once: the provider list goes through a `-pf` file, and this build rejects the `-MinBuffers` and `-MaxBuffers` switches.
- “The window is hung” from `SendMessageTimeoutW(WM_NULL, SMTO_ABORTIFHUNG)` is decided by the function's return code, not by the message result: for `WM_NULL` the result is always 0, otherwise the census of “hung windows” turns out to be a parsing artifact.
- An ETL trace at this configuration grows by roughly 16 MB/s, so the session must be time-bounded and uniquely named: two workers with the same name lose the file.

**Section sources**
- [audit-2026-12-08.md §8](file://docs/audit-2026-12-08.md)
- [plan-windows-release.md](file://docs/plan-windows-release.md)
- [product.wxs](file://installer/product.wxs)
- [main.rs](file://crates/app/src/main.rs)

## Conclusion

The installer treats the MSI as an immutable delivery shell around four lightweight assets. Its most important architectural decisions are:

- **Per-user scope.** The product belongs in `%LOCALAPPDATA%\qexSwitcher` and does not require administrative elevation.
- **Explicit constants.** `UpgradeCode` and component GUIDs are stable and deliberate, protecting upgrade detection and avoiding the multi-versioned-component error.
- **Staged initialization.** `config.json` is generated in isolation by the real release binary so the packaged default cannot accidentally become a collaborator’s configuration.
- **Protected user config.** `NeverOverwrite` + `Permanent` protect manual edits during repair, change and full uninstall, and `MajorUpgrade Schedule="afterInstallExecute"` carries them through a major upgrade; the orderings were measured against the same binaries and the cycle is green on its invariants.
- **The listener outside the msiexec tree.** `StopListener` (`--stop-listener`) removes the file holder before `InstallValidate` and returns only when the process is gone; `StartApp` (`--start-listener`) raises a detached grandchild after `InstallFinalize`. `Return="ignore"` waits for the direct child, so both actions call short-lived switches rather than the listener itself.
- **One owner of autostart.** The program (tray, settings window, CLI) writes and clears `HKCU\...\Run\qexSwitcher`; on uninstall the installer clears only its own entry through `AutostartOff` (`off-mine`), so repair cannot undo a user's decision and uninstall does not touch a portable copy.
- **A completion page that tells the truth.** The stock checkbox cannot influence an action that already ran, so the page carries a hint sentence instead, and the real checkboxes live in the tray and the settings window.
- **Separate UI compilation.** The build script preserves listener stability by compiling the hotkey editor separately from the keyboard hook process.

Maintain this contract when changing defaults, file locations, component structure, or upgrade behavior. Each change affects how silently and predictably users can install, update, repair, and remove qexSwitcher.

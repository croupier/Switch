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

The Windows installer produces a per-user, self-contained MSI package for qexSwitcher. It packages three executables and a generated configuration file into `%LOCALAPPDATA%\qexSwitcher`, adds a Start Menu shortcut, embeds the license text and the wizard artwork, removes the autostart registry value when the product is uninstalled, and exposes the application through the standard “Add/Remove Programs” interface without requesting administrator privileges or elevation.

The deliverable is created by a single PowerShell build script that compiles two Cargo crate pairs, stamps assets into a staging folder, initializes `config.json` with defaults using the release executable itself, and calls WiX v4 to assemble the MSIs. The WiX project then maps the staged files to explicit components, marks the configuration file as `NeverOverwrite`, registers a user-scoped Start Menu shortcut, overrides the license and artwork variables inherited from the WiX UI library, and schedules exactly one action: an uninstall-time call that takes the autostart entry out of `HKCU`.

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
| `Config` | Component | `config.json` | `NeverOverwrite = "yes"` |
| `Shortcut` | Component | registry value under `HKCU\Software\QEX\qexSwitcher` | Tied to shortcut presence |

Beside these three components the manifest declares one custom action (`AutostartOff`) and one UI property (`WIXUI_EXITDIALOGOPTIONALTEXT`); it deliberately declares no `Run`-key component. See [Autostart Ownership](#autostart-ownership).

#### Installed File Roles

| Artifact | Location | Role |
|---|---|---|
| `switch.exe` | `%LOCALAPPDATA%\qexSwitcher` | Primary listener; also creates `config.json` through `--init` |
| `switch-ui.exe` | `%LOCALAPPDATA%\qexSwitcher` | Hotkey editing window |
| `stub.exe` | `%LOCALAPPDATA%\qexSwitcher` | Debug program referenced by documentation |
| `config.json` | `%LOCALAPPDATA%\qexSwitcher` | User settings; survives repair and major upgrades (measured 2026-12-08) |

The license RTF and the two bitmaps are not installed files. WiX moves the license into the `RichText` table (it appears in the decompile as the `Text` of the `LicenseText` control) and the artwork into the `Binary` table as `WixUI_Bmp_Banner` and `WixUI_Bmp_Dialog`, so neither reaches `%LOCALAPPDATA%\qexSwitcher`.

#### Upgrade and Overwrite Behavior

| Operation | `switch.exe` / binaries | `config.json` |
|---|---|---|
| Repair | Not overwritten again after first install | Not overwritten again after first install |
| Major update | Replaced | Preserved if present at update time |
| Change option | Binary components may be refreshed according to their `KeyPath` | Protected from replacement by `NeverOverwrite` |
| Uninstall | Removed | Removed |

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

The MSI does not author the autostart entry. `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\qexSwitcher` belongs to the program: the tray checkbox and `switch.exe --autostart on|off` write and clear it. The installer only cleans the value up when the product leaves the machine, through a single scheduled action:

| Action | Command | Schedule | Condition | Return |
|---|---|---|---|---|
| `AutostartOff` | `switch.exe --autostart off` (`FileRef="SwitchExe"`, `Execute="immediate"`) | `InstallExecuteSequence`, `Before="RemoveFiles"` | `REMOVE AND NOT UPGRADINGPRODUCTCODE` | `ignore` |

Three details of that row are measurements rather than assumptions:

1. `msiexec /x` logs `ACTION=INSTALL` and `REMOVE=ALL`, not `ACTION=UNINSTALL`. An `ACTION="UNINSTALL"` test therefore never fired and the `Run` value survived removal; the condition must read `REMOVE`.
2. `Before="RemoveFiles"` is required because the action executes the binary that is about to be deleted.
3. `UPGRADINGPRODUCTCODE` is excluded so that a major update cannot leave autostart switched off. The installation path does not change, so the existing value survives the upgrade on its own.

`Return="ignore"` is deliberate: clearing a convenience key is a wish, not a correctness requirement, and a failure of that process must not roll the uninstall back.

The flip side was measured by the 2026-12-08 audit (item 2.23): `--autostart off` also removes a `Stale` path, so uninstalling the MSI copy switches off the **portable** copy's autostart. The CLI behavior is deliberate (with a comment in `main.rs:693-694`); the call from the MSI is not. The plan is to clear the entry only when it points at the exe being removed. See [2026-12-08 Audit: Installer Measurements and Finish-Up Plan](#2026-12-08-audit-installer-measurements-and-finish-up-plan).

Keeping the value out of the MSI's `Registry` table is what makes repair safe. A repair re-applies the registry values a package authors — that is the `u` bit of `REINSTALLMODE`, documented as “apply all registry keys and values that are written to HKEY_CURRENT_USER” — so an MSI-owned `Run` entry would return after a user switched autostart off in the tray. Measured on 2026-12-08 with `msiexec /f "{ProductCode}" /qn REINSTALLMODE=pecms`: repair left a manually deleted entry absent and a tray-enabled entry intact. With the value owned by the program this outcome does not depend on the mode string at all.

**Section sources**
- [product.wxs:26-38](file://installer/product.wxs#L26-L38)
- [product.wxs:144-164](file://installer/product.wxs#L144-L164)
- [autostart.rs:1-40](file://crates/win/src/autostart.rs#L1-L40)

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

A real checkbox needs an interface of the project's own — a burn-based `.exe` installer or a custom wizard page. That is recorded in the release backlog. Until then the completion page carries a plain sentence instead, through the library's own `OptionalText` control:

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
| Silent uninstall | Use `/x` with the product GUID or product name; removes ARP entries, per-user registry state, and — through `AutostartOff` — the autostart value |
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
| `msiexec /x "{ProductCode}" /qn` | folder, shortcut, ARP entry removed and the `Run` value cleared by `AutostartOff` |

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
- One immediate custom action, executed only during uninstall; no deferred, elevated, or nested-engine actions.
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
10. Decompile the package (`wix msi decompile <msi> -o out.wxs`) and confirm: exactly one `Custom` row in `InstallExecuteSequence`, `WIXUI_EXITDIALOGOPTIONALTEXT` present, no `WIXUI_EXITDIALOGOPTIONALCHECKBOX` property, license and bitmap variables resolved.
11. Run `wix msi validate <msi>` and compare the findings with the accepted list (ICE38 ×2, ICE91 ×4).
12. Walk the wizard once in GUI mode; confirm the Russian license text renders and the completion page shows the autostart hint.
13. After a silent install assert that `HKCU\...\Run` has no `qexSwitcher` value, then set it through `switch.exe --autostart on` and uninstall silently to assert `AutostartOff` removed it.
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
| Autostart on/off from the program | `switch.exe --autostart on`, `switch.exe --autostart off` |

Replace `<MSI>` with the path produced by the script and `{ProductCode}` with the value from the installed product or log. Silent behavior is governed by standard MSI properties; the product itself declares only per-user scope and does not embed special quiet-action behavior.

Two operational notes from the 2026-12-08 runs. `/l*v` logs are Unicode — read them as UTF-16, otherwise the interesting lines look like noise. And the wizard windows are not standard dialogs: their class is `MsiDialogCloseClass` and their checkbox style is `BS_CHECKBOX` (0x02), which is what a scripted `BM_GETCHECK`/`BM_CLICK` probe has to filter on when driving the wizard without stealing focus.

**Section sources**
- [build.ps1:1-120](file://installer/build.ps1#L1-L120)
- [product.wxs:43-180](file://installer/product.wxs#L43-L180)
- [config.rs:173-261](file://crates/core/src/config.rs#L173-L261)
- [make-installer-art.py:1-135](file://tools/make-installer-art.py#L1-L135)

### 2026-12-08 Audit: Installer Measurements and Finish-Up Plan

The audit ([docs/audit-2026-12-08.md](file://docs/audit-2026-12-08.md), §1, §2 “Installer”, §8) measured a working build of the installer cycle and found defects that change the contract described above. The `StartApp` measurements refer to a working build with an application-launch action; the committed manifest at the time of the audit schedules only `AutostartOff`.

| № | Defect | Measurement / mechanism |
|---|---|---|
| 1.1 | the install hangs on `StartApp` with `Return="ignore"` | an exe CustomAction with `Return="ignore"` is type 82, a **synchronous wait for the direct child**; `switch.exe` lives forever, so `/i` and `/qn` never return a code and other MSIs get 1618. Killing pid 25716 completed the transaction instantly. `asyncWait` (type 146) also waits; the only working escapes are `asyncNoWait` or a short-lived launcher |
| 2.21 | `config.json` belongs to a removed component | a full uninstall wipes `config.json` (only `switch.log` / `switch-ui.log` remain): lost hotkeys and a repeated “first run” after reinstall. `NeverOverwrite` does not protect against uninstall. The program detects the first run by the `settings_seen` mark in the config (the settings window is opened by the program, not by the MSI), so a removed config also means a repeated settings window |
| 2.22 | `ProductCode="*"` without `AllowSameVersionUpgraded` | rebuilding the same version produced **two** ARP registrations (`{CD94B1C2-…}`, `{E21ED2C3-…}`), both removed with code 0; the version is taken from `Cargo.toml` without a bump check. The “reinstall the same version” cycle is invalid in this form |
| 2.23 | uninstall calls `--autostart off`, which also removes a `Stale` path | uninstalling the MSI copy switches off the portable copy's autostart; the CLI behavior is deliberate, the call from the MSI is not |
| 2.24 | the manifest comments contradict the measurements and themselves | “per-user writes ARP to HKLM”, “ignore = asynchronous”. Where a per-user install writes ARP (HKCU vs HKLM) and what happens under an elevated msiexec needs a measurement in the cycle. An elevated msiexec pulls the files and HKCU into a foreign context, and `PostMessageW` upward across integrity levels is blocked by UIPI |

Finish-up plan (roadmap queue 1, separate commits in the same branch):

1. `--start-listener` in `switch-app`: check the instance mutex; if a listener is alive — exit 0; otherwise raise a **detached** copy of itself (`DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`, `Stdio::null()` ×3) and exit within ~50 ms. Add it to the mutually exclusive mode list and to `usage()`.
2. `StartApp` in `product.wxs` calls `--start-listener`; correct the “asynchronous ignore” comment to the measured behavior.
3. Acceptance measurement: `msiexec /i … /qn` returns in **< 3 s**, the listener is alive, the journal contains the start line. Separately check whether the MSI kills the detached grandchild after the launcher exits.
4. Move `config.json` out of the removed component (a separate component with `NeverOverwrite` and no uninstall removal) so a reinstall keeps the hotkeys.
5. `AllowSameVersionUpgraded="yes"` + a fixed `ProductCode` per version (or an explicit version-bump check in `build.ps1`) so a rebuild does not multiply registrations.
6. `AutostartOff` on uninstall clears the entry **only if it points at the exe being removed**.
7. Rebuild `.sandbox/msi-cycle.ps1`: each version is built **once**, the file is reused; the scenario install → edit config → reinstall the same version → upgrade to the next one → uninstall, checking config survival and the number of ARP entries.
8. Measure where a per-user install writes ARP (HKCU vs HKLM) and what happens under an elevated msiexec; fix the `product.wxs:9-11` comment accordingly and, if needed, forbid elevated installation (`ALLUSERS`/condition).

Queue 1 acceptance criteria: silent install < 3 s with a live listener; same-version reinstall = one ARP entry; config survives uninstall; the full cycle is green.

**Section sources**
- [audit-2026-12-08.md](file://docs/audit-2026-12-08.md)
- [product.wxs:9-11](file://installer/product.wxs#L9-L11)
- [product.wxs:96-107](file://installer/product.wxs#L96-L107)
- [main.rs:687-698](file://crates/app/src/main.rs#L687-L698)

## Conclusion

The installer treats the MSI as an immutable delivery shell around four lightweight assets. Its most important architectural decisions are:

- **Per-user scope.** The product belongs in `%LOCALAPPDATA%\qexSwitcher` and does not require administrative elevation.
- **Explicit constants.** `UpgradeCode` and component GUIDs are stable and deliberate, protecting upgrade detection and avoiding the multi-versioned-component error.
- **Staged initialization.** `config.json` is generated in isolation by the real release binary so the packaged default cannot accidentally become a collaborator’s configuration.
- **Protected user config.** `NeverOverwrite` protects manual edits during repair and change, and `MajorUpgrade Schedule="afterInstallExecute"` carries them through a major upgrade; both orderings were measured against the same binaries.
- **One owner of autostart.** The program writes and clears `HKCU\...\Run\qexSwitcher`; the installer only clears it on uninstall through `AutostartOff`, so repair cannot undo a user's decision.
- **A completion page that tells the truth.** The stock checkbox cannot influence an action that already ran, so the page carries a hint sentence instead, and the real checkbox lives in the tray.
- **Separate UI compilation.** The build script preserves listener stability by compiling the hotkey editor separately from the keyboard hook process.

Maintain this contract when changing defaults, file locations, component structure, or upgrade behavior. Each change affects how silently and predictably users can install, update, repair, and remove qexSwitcher.

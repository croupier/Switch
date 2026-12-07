# Windows Installer (WiX + MSI)

<cite>
**Referenced Files in This Document**
- [product.wxs](file://installer/product.wxs)
- [build.ps1](file://installer/build.ps1)
- [Cargo.toml](file://Cargo.toml)
- [main.rs](file://crates/app/src/main.rs)
- [config.rs](file://crates/core/src/config.rs)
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

The Windows installer produces a per-user, self-contained MSI package for qexSwitcher. It packages three executables and a generated configuration file into `%LOCALAPPDATA%\qexSwitcher`, adds a Start Menu shortcut, and exposes the application through the standard “Add/Remove Programs” interface without requesting administrator privileges or elevation.

The deliverable is created by a single PowerShell build script that compiles two Cargo crate pairs, stamps assets into a staging folder, initializes `config.json` with defaults using the release executable itself, and calls WiX v4 to assemble the MSIs. The WiX project then maps the staged files to explicit components, marks the configuration file as `NeverOverwrite`, and registers a user-scoped Start Menu shortcut.

This page focuses only on installation behavior and the artifacts directly involved in building and deploying the MSI. Application hotkey handling, clipboard pipeline, and UI behavior are not installer concerns.

## Project Structure

The installer area contains exactly two files:

- `installer/product.wxs` — WiX v4 product definition using `WixToolset.UI.wixext`.
- `installer/build.ps1` — one-command orchestration script used during release builds.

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
- [product.wxs:26-87](file://installer/product.wxs#L26-L87)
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
- [product.wxs:1-89](file://installer/product.wxs#L1-L89)

## Core Components

### Product Definition (`installer/product.wxs`)

The product is per-user and installs under `LocalAppDataFolder`. Its metadata uses an explicit `UpgradeCode`, so older installations are replaced rather than accumulating alongside new ones when the version changes. `ProductCode` is left to automatic generation per build.

The MSI contains three top-level entities:

| Entity | Type | Key Path | Preservation Rule |
|---|---|---|---|
| `Application` | Component | `switch.exe` | Replaced on reinstall unless already present |
| `Config` | Component | `config.json` | `NeverOverwrite = "yes"` |
| `Shortcut` | Component | registry value under `HKCU\Software\QEX\qexSwitcher` | Tied to shortcut presence |

#### Installed File Roles

| Artifact | Location | Role |
|---|---|---|
| `switch.exe` | `%LOCALAPPDATA%\qexSwitcher` | Primary listener; also creates `config.json` through `--init` |
| `switch-ui.exe` | `%LOCALAPPDATA%\qexSwitcher` | Hotkey editing window |
| `stub.exe` | `%LOCALAPPDATA%\qexSwitcher` | Debug program referenced by documentation |
| `config.json` | `%LOCALAPPDATA%\qexSwitcher` | User settings; survives repair and major upgrades if present |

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
- [product.wxs:26-87](file://installer/product.wxs#L26-L87)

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
| Normal GUI install | Shows the WiX `WixUI_InstallDir` dialog pointing at `%LOCALAPPDATA%\qexSwitcher` |
| `ALLUSERS=1` or machine-scope upgrade | The product is declared `Scope="perUser"`, so a system-wide intent is inconsistent with the manifest |
| Silent user install | Use an accepted `msiexec` property list with `/i`; the silent form should not require admin privileges |
| Silent uninstall | Use `/x` with the product GUID or product name; documented behavior removes ARP entries and per-user registry state |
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

#### ARP Integration

The MSI registers application metadata in the Windows Add/Remove Programs table. The relevant properties include display name, version, URL, icon reference, description, and keywords. Although WiX sets most ARP fields automatically, `DisplayIcon` must be set explicitly because the installer does not bind the executable resource directly for this view.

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
- [product.wxs:26-88](file://installer/product.wxs#L26-L88)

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
- [config.rs:173-251](file://crates/core/src/config.rs#L173-L251)
- [main.rs:215-230](file://crates/app/src/main.rs#L215-L230)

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
- [product.wxs:26-88](file://installer/product.wxs#L26-L88)
- [build.ps1:1-120](file://installer/build.ps1#L1-L120)
- [Cargo.toml:6-19](file://Cargo.toml#L6-L19)
- [config.rs:41-771](file://crates/core/src/config.rs#L41-L771)
- [main.rs:100-230](file://crates/app/src/main.rs#L100-L230)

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
- [product.wxs:26-88](file://installer/product.wxs#L26-L88)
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
- [product.wxs:26-88](file://installer/product.wxs#L26-L88)
- [build.ps1:48-120](file://installer/build.ps1#L48-L120)
- [config.rs:173-251](file://crates/core/src/config.rs#L173-L251)

## Performance Considerations

The installer is small and fast by design:

- Three binaries plus one JSON file.
- One embedded CAB.
- No custom install actions.
- No download steps.
- No large embedded images beyond the `AppIcon.ico` referenced by ARP metadata.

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

### Manual Testing Commands

| Action | Command Shape |
|---|---|
| Install silently for current user | `msiexec /i "<MSI>" /qn` |
| Uninstall silently | `msiexec /x "{ProductCode}" /qn` |
| Full MSI log | `msiexec /i "<MSI>" /l*v "<Log>.log"` |
| Force overwrite of protected files | Include `REINSTALLMODE=vomus` or equivalent property |
| Inspect staging contents | Open `target\msi\stage` after build |

Replace `<MSI>` with the path produced by the script and `{ProductCode}` with the value from the installed product or log. Silent behavior is governed by standard MSI properties; the product itself declares only per-user scope and does not embed special quiet-action behavior.

**Section sources**
- [build.ps1:1-120](file://installer/build.ps1#L1-L120)
- [product.wxs:26-88](file://installer/product.wxs#L26-L88)
- [config.rs:173-251](file://crates/core/src/config.rs#L173-L251)

## Conclusion

The installer treats the MSI as an immutable delivery shell around four lightweight assets. Its most important architectural decisions are:

- **Per-user scope.** The product belongs in `%LOCALAPPDATA%\qexSwitcher` and does not require administrative elevation.
- **Explicit constants.** `UpgradeCode` and component GUIDs are stable and deliberate, protecting upgrade detection and avoiding the multi-versioned-component error.
- **Staged initialization.** `config.json` is generated in isolation by the real release binary so the packaged default cannot accidentally become a collaborator’s configuration.
- **Protected user config.** `NeverOverwrite` ensures manual edits survive repair and most upgrades.
- **Separate UI compilation.** The build script preserves listener stability by compiling the hotkey editor separately from the keyboard hook process.

Maintain this contract when changing defaults, file locations, component structure, or upgrade behavior. Each change affects how silently and predictably users can install, update, repair, and remove qexSwitcher.

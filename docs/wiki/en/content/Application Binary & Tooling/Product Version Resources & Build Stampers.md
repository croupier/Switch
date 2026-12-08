# Product Version Resources & Build Stampers

<cite>
**Referenced Files in This Document**
- [assets/version-info-build.rs](file://assets/version-info-build.rs)
- [assets/version-info.rc.in](file://assets/version-info.rc.in)
- [crates/app/build.rs](file://crates/app/build.rs)
- [crates/stub/build.rs](file://crates/stub/build.rs)
- [crates/app/Cargo.toml](file://crates/app/Cargo.toml)
- [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml)
- [Cargo.toml](file://Cargo.toml)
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
This page documents how `switch.exe` and `stub.exe` obtain their Windows product metadata, particularly the `FileVersion`, `ProductName`, and `ProductVersion` strings that Explorer's Properties dialog and Windows Installer/Programs and features display.

Instead of hand-editing resource files or scattering versions through multiple locations, the project keeps one source of truth: the workspace-level `version` field in the root Cargo manifest. Each binary's build script includes a shared generator crate file (`assets/version-info-build.rs`) and invokes it with a human-readable name and description. The generator reads `CARGO_PKG_VERSION`, normalizes the version into the two numeric forms required by the Win32 version resource block, renders the template `assets/version-info.rc.in`, compiles the result with the Windows SDK's `rc.exe`, and links the resulting object into the target executable.

The LTO and single codegen-unit profile change referenced here is documented in the repository's own release profile configuration. It is unrelated to the resource stamping itself, but both affect the final binaries produced alongside the stamped product files.

[No sources needed since this section summarizes without analyzing specific files]

## Project Structure
The resources and stampers for product binaries are split across three concerns:

| Concern | Location | Responsibility |
|---|---|---|
| Resource template | [assets/version-info.rc.in](file://assets/version-info.rc.in) | Defines `VERSIONINFO`, string-table keys (`FileDescription`, `FileVersion`, `ProductName`, `ProductVersion`, etc.), Russian-language locale block `041904B0`, translation record, icon ID 101, and an `RT_MANIFEST` block (`1 24`) carrying the manifest with `asInvoker`, PerMonitorV2 DPI awareness and the Windows 10/11 `supportedOS` declaration. |
| Resource generator | [assets/version-info-build.rs](file://assets/version-info-build.rs) | Reads `CARGO_PKG_VERSION`, converts it to `FILEVERSION` / `PRODUCTVERSION` quadruplets and dotted strings, substitutes template placeholders, writes an output `.rc`, and compiles it via `embed-resource`. |
| Binary build scripts | [crates/app/build.rs](file://crates/app/build.rs), [crates/stub/build.rs](file://crates/stub/build.rs) | Include the shared generator under `#[cfg(windows)]` and call `embed(name, description)` during Cargo build. |
| Dependency wiring | [crates/app/Cargo.toml](file://crates/app/Cargo.toml), [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml) | Add `embed-resource` only when targeting Windows so non-Windows builds remain unaffected by missing `rc.exe`. |
| Release optimization | [Cargo.toml](file://Cargo.toml) | Sets `lto = "fat"` and `codegen-units = 1` in the global `[profile.release]`; also records measured size reductions for the resulting binaries. |

```mermaid
graph TB
    Root["Root Cargo.toml<br/>workspace.package.version"]
    AppBuild["crates/app/build.rs"]
    StubBuild["crates/stub/build.rs"]
    Generator["assets/version-info-build.rs"]
    Template["assets/version-info.rc.in"]
    Icon["crates/ui/icons/icon.ico"]
    Manifest["assets/app.manifest"]
    RCOut["OUT_DIR/name.rc"]
    Executable["switch.exe / stub.exe"]

    Root --> AppBuild
    Root --> StubBuild
    AppBuild --> Generator
    StubBuild --> Generator
    Generator --> Template
    Generator --> Icon
    Generator --> Manifest
    Manifest --> RCOut
    Generator --> RCOut
    RCOut --> Executable
```

**Diagram sources**
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [assets/version-info-build.rs:1-75](file://assets/version-info-build.rs#L1-L75)
- [assets/version-info.rc.in:1-46](file://assets/version-info.rc.in#L1-L46)

**Section sources**
- [assets/version-info-build.rs:1-75](file://assets/version-info-build.rs#L1-L75)
- [assets/version-info.rc.in:1-46](file://assets/version-info.rc.in#L1-L46)
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)
- [Cargo.toml:18-33](file://Cargo.toml#L18-L33)

## Core Components

### Shared generator: `assets/version-info-build.rs`
The generator exposes one public function used by every Windows-targeted executable that needs embedded product metadata. Its responsibilities are:

1. Register rerun triggers so Cargo rebuilds when the generator, the template, or the application icon change.
2. Derive the repository root from `CARGO_MANIFEST_DIR` and resolve both the template and the application icon path.
3. Read `CARGO_PKG_VERSION` and strip pre-release suffixes before converting the base version to four integer components.
4. Render `@VERQUAD@`, `@VERSTR@`, `@NAME@`, `@DESC@`, `@ICON@`, and `@MANIFEST@` placeholders inside `assets/version-info.rc.in`.
5. Write the generated `.rc` file into Cargo's `OUT_DIR`.
6. Compile it through `embed_resource::compile(...).manifest_optional()`, failing loudly if `rc.exe` cannot produce the resource object.

The component intentionally fails fast when environment variables, the template, or the icon are unavailable. This prevents silently shipping executables without the expected resource block.

```mermaid
flowchart TD
    Start(["embed(name, desc) called"]) --> SetRerun["Register rerun-if-changed<br/>build.rs, template, icon"]
    SetRerun --> ResolvePaths["Resolve crate root, template,<br/>and icon paths"]
    ResolvePaths --> ReadTemplate["Read version-info.rc.in"]
    ReadTemplate --> NormalizeVersion["Normalize CARGO_PKG_VERSION<br/>strip '-' suffix, pad to 4 parts"]
    NormalizeVersion --> SubstitutePlaceholders["Replace @VERQUAD@, @VERSTR@,<br/>@NAME@, @DESC@, @ICON@, @MANIFEST@"]
    SubstitutePlaceholders --> WriteRC["Write OUT_DIR/name.rc"]
    WriteRC --> CompileRC["embed-resource::compile<br/>manifest_optional()"]
    CompileRC --> Success(["Resource compiled and linked"])
    NormalizeVersion --> NormalizeFail{"Valid version?"}
    NormalizeFail -->|No| Panic["panic! on missing data"]
    ReadTemplate --> ReadFail{"Template readable?"}
    ReadFail -->|No| Panic
    WriteRC --> WriteFail{"Path writable?"}
    WriteFail -->|No| Panic
    CompileRC --> CompileFail{"rc.exe succeeded?"}
    CompileFail -->|No| Panic
```

**Diagram sources**
- [assets/version-info-build.rs:16-52](file://assets/version-info-build.rs#L16-L52)

**Section sources**
- [assets/version-info-build.rs:1-75](file://assets/version-info-build.rs#L1-L75)

### Version template: `assets/version-info.rc.in`
The template is a Windows resource definition that replaces common-version-string tokens with values supplied by the generator. Important design points:

- The file begins with `#pragma code_page(65001)` so UTF-8 metadata, including localized Russian descriptions, reaches the executable unchanged.
- Rather than relying on `<windows.h>`, it defines the small subset of constants actually consumed by the resource compiler directly, because `%INCLUDE%` and the Windows SDK include directory layout are not guaranteed in the build environment.
- The primary resource is `1 VERSIONINFO` with matching `FILEVERSION` and `PRODUCTVERSION` values sourced from the same normalized quadrant list.
- `StringFileInfo` contains `CompanyName`, `FileDescription`, `FileVersion`, `InternalName`, `LegalCopyright`, `OriginalFilename`, `ProductName`, and `ProductVersion`. Both `FileVersion` and `ProductVersion` receive the same dotted representation, which is what Windows Installer surfaces as the installed version.
- A Russian language block is keyed by `"041904B0"`, with `VarFileInfo` translating to Cyrillic locale `0x0419` and code page `1200`.
- Icon resource ID `101` references the canonicalized absolute path to `icon.ico`. The comment notes that Explorer prefers the lowest numeric icon ID and treats it as the primary icon.
- The template closes with an `RT_MANIFEST` block (`1 24 "@MANIFEST@"`) whose text comes from `assets/app.manifest` through the generator's `render_manifest`, which substitutes `@NAME@` and `@VERSTR@` into the `assemblyIdentity`. It supplies the PerMonitorV2 DPI awareness that keeps the tray menu crisp at high display scale; without it the process is treated as DPI-unaware and Windows bitmap-stretches its menus. The manifest also declares `<compatibility><supportedOS>` with the Windows 10/11 identifier `{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}`: without a `compatibility` element Windows treats the process as a Windows Vista-era application, and `GetVersionEx`, `VerifyVersionInfo` and the `IsWindowsVersionOrGreater` helpers report 6.2 instead of the running system. The declaration changes version reporting only — the DPI behaviour above comes from `dpiAwareness`, not from `compatibility`. Windows 8.1 is deliberately absent because the product is advertised for Windows 10-11 and that release line is not tested.

```mermaid
flowchart TD
    TemplateStart["version-info.rc.in loaded"] --> CodePage["#pragma code_page(65001)"]
    CodePage --> Constants["Define VOS_NT_WINDOWS32,<br/>VFT_APP, VFT2_UNKNOWN"]
    Constants --> VersionInfo["1 VERSIONINFO"]
    VersionInfo --> FileProd["FILEVERSION / PRODUCTVERSION<br/>from @VERQUAD@"]
    FileProd --> StringBlock["StringFileInfo block"]
    StringBlock --> Keys["FileDescription<br/>FileVersion<br/>ProductName<br/>ProductVersion<br/>+ other fields"]
    StringBlock --> RU["BLOCK \"041904B0\""]
    RU --> VarInfo["VarFileInfo Translation"]
    VarInfo --> IconRes["ID 101 ICON"]
    IconRes --> Manifest["1 24 RT_MANIFEST app.manifest<br/>asInvoker + PerMonitorV2 + supportedOS"]
    Manifest --> TemplateEnd["Generated .rc emitted"]
```

**Diagram sources**
- [assets/version-info.rc.in:1-46](file://assets/version-info.rc.in#L1-L46)

**Section sources**
- [assets/version-info.rc.in:1-46](file://assets/version-info.rc.in#L1-L46)

### Binary build scripts: `crates/app/build.rs` and `crates/stub/build.rs`
Both scripts follow the same minimal pattern:

- Include `../../assets/version-info-build.rs` when compiling for `windows`.
- Define `fn main()` that calls the shared `embed` function under the same platform cfg.
- Pass a machine-friendly internal name and a human-facing description.

The difference between the two binaries is purely the identity supplied to the generator:

| Crate | Generated binary | Internal name | Description |
|---|---|---|---|
| `switch-app` | `switch.exe` | `switch` | Application-layer listener and tray process |
| `switch-stub` | `stub.exe` | `stub` | Action stub launched by hotkey rules |

Because both crates use `include!` on the same file rather than duplicating logic, changes to resource generation apply consistently across executables.

```mermaid
sequenceDiagram
    participant Cargo as "Cargo build runner"
    participant AppBuild as "crates/app/build.rs"
    participant StubBuild as "crates/stub/build.rs"
    participant Gen as "assets/version-info-build.rs"
    participant Embed as "embed-resource crate"
    participant Rc as "Windows rc.exe"

    Cargo->>AppBuild: "Run build script (Windows)"
    AppBuild->>Gen: "include!(\"../../assets/version-info-build.rs\")"
    AppBuild->>Gen: "embed(\"switch\", ...)"
    Cargo->>StubBuild: "Run build script (Windows)"
    StubBuild->>Gen: "include!(\"../../assets/version-info-build.rs")
    StubBuild->>Gen: "embed(\"stub\", ...)"
    Gen->>Embed: "compile(out.rc, NONE)"
    Embed->>Rc: "Invoke resource compiler"
    Rc-->>Embed: "Resource object"
    Embed-->>AppBuild: "Embedded resource available"
    Embed-->>StubBuild: "Embedded resource available"
```

**Diagram sources**
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [assets/version-info-build.rs:49-51](file://assets/version-info-build.rs#L49-L51)

**Section sources**
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)

### Conditional dependency wiring
`embed-resource` is added to each crate under `[target.'cfg(windows)'.build-dependencies]`. This isolates the requirement behind the same conditional compilation used for `include!`, so building on Linux does not fail due to a missing resource compiler.

Each crate also declares its binary name explicitly so the generated `OUT_DIR/name.rc` matches the intended output identifier.

| Crate | Manifest path | Conditional build dependency | Declared binary name |
|---|---|---|---|
| `switch-app` | [crates/app/Cargo.toml](file://crates/app/Cargo.toml) | `embed-resource.workspace = true` under Windows | `switch` |
| `switch-stub` | [crates/stub/Cargo.toml](file://crates/stub/Cargo.toml) | `embed-resource.workspace = true` under Windows | `stub` |

**Section sources**
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)

## Architecture Overview
At build time, the relationship between the workspace manifest, the build scripts, the shared generator, and the runtime version information follows a single-direction flow. There is no runtime fallback: the `VERSIONINFO` block becomes part of the compiled executable.

```mermaid
graph LR
    Workspace["Cargo.toml<br/>workspace.package.version"] --> Env["CARGO_PKG_VERSION"]
    AppManifest["crates/app/Cargo.toml"] --> AppBuildScript["crates/app/build.rs"]
    StubManifest["crates/stub/Cargo.toml"] --> StubBuildScript["crates/stub/build.rs"]
    AppBuildScript --> Generator
    StubBuildScript --> Generator
    Env --> Generator
    Template["assets/version-info.rc.in"] --> Generator
    Icon["crates/ui/icons/icon.ico"] --> Generator
    Generator --> GeneratedRC[".rc in OUT_DIR"]
    GeneratedRC --> EmbedLib["embed-resource crate"]
    EmbedLib --> SwitchExe["switch.exe"]
    EmbedLib --> StubExe["stub.exe"]
    SwitchExe --> Explorer["Explorer Properties"]
    SwitchExe --> Programs["Programs and features"]
    StubExe --> Explorer
    StubExe --> Programs
```

**Diagram sources**
- [Cargo.toml:18-20](file://Cargo.toml#L18-L20)
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [assets/version-info-build.rs:16-52](file://assets/version-info-build.rs#L16-L52)
- [assets/version-info.rc.in:1-46](file://assets/version-info.rc.in#L1-L46)

## Detailed Component Analysis

### Version normalization algorithm
The generator derives both the numeric version quad and the dotted string from the same cleaned package version. Pre-release identifiers such as `-rc1` must be discarded because `rc.exe` accepts only numeric version data.

```mermaid
flowchart TD
    Input["CARGO_PKG_VERSION"] --> SplitDash{"Contains '-' ?"}
    SplitDash -->|Yes| Base["base = left side of '-'"]
    SplitDash -->|No| Base
    Base --> SplitDot["Split '.' into parts"]
    SplitDot --> Pad["Pad with '0' until at least 4 parts"]
    Pad --> Quad["quad = first 4 joined with ', '\""]
    Pad --> DotStr["str = first 4 joined with '.'"]
    Quad --> EmitQuad["FILEVERSION / PRODUCTVERSION"]
    DotStr --> EmitStr["FileDescription / ProductVersion / OriginalFilename"]
```

**Diagram sources**
- [assets/version-info-build.rs:27-34](file://assets/version-info-build.rs#L27-L34)

**Section sources**
- [assets/version-info-build.rs:36-45](file://assets/version-info-build.rs#L36-L45)

### Explorer and installer exposure
The template places both `FileVersion` and `ProductVersion` in the `StringFileInfo` block. That means:

- Explorer's Details tab shows a populated `Версия файла` column instead of the bare executable name.
- Windows Installer queries the same resource block; `ProductVersion` is typically the value consumed by installation UI and uninstall listings.
- `ProductName` is `qexSwitcher`, while `InternalName` identifies the individual executable (`switch` or `stub`).

The resource also defines `OriginalFilename` from the substituted name plus `.exe`, which can affect file association and installer behavior.

**Section sources**
- [assets/version-info.rc.in:11-36](file://assets/version-info.rc.in#L11-L36)

### LTO and single codegen-unit profile
The global release profile applies two compiler strategies that directly influence the emitted binaries produced alongside the stamped version resources:

| Setting | Value | Purpose recorded in the manifest |
|---|---|---|
| `lto` | `fat` | Single cross-crate Link Time Optimization pass reduces duplicated cross-crate calls. |
| `codegen-units` | `1` | Forces one code-generation unit so the optimizer can eliminate duplicates across the whole link graph. |

The repository's own comment records the observed outcome: `switch.exe` and `stub.exe` shrink and release-time builds take longer than interactive development builds. Strip and panic-mode changes are deliberately excluded from this profile, with explicit comments explaining why they were rejected.

Note that these settings apply globally to the profile rather than being per-crate overrides, so the same behavior affects all members built under that profile. However, the resource stamping described above remains gated behind `#[cfg(windows)]` and separate build-script dependencies.

```mermaid
flowchart TD
    Profile["[profile.release]"] --> LTO["lto = \"fat\""]
    Profile --> Units["codegen-units = 1"]
    LTO --> Size["Smaller cross-crate binaries"]
    Units --> Size
    LTO --> Time["Longer compile"]
    Units --> Time
    Size --> Binaries["switch.exe, stub.exe + embedded resources"]
    Time --> Binaries
```

**Diagram sources**
- [Cargo.toml:31-33](file://Cargo.toml#L31-L33)

**Section sources**
- [Cargo.toml:31-33](file://Cargo.toml#L31-L33)

### Error handling surface
The generator uses panics rather than returned errors for conditions that indicate an invalid build environment. This is intentional: a failed resource build should prevent producing a partially configured binary.

| Condition | Failure mode | Likely cause |
|---|---|---|
| `CARGO_MANIFEST_DIR` absent | Panic during path resolution | Non-Cargo invocation |
| `CARGO_PKG_VERSION` absent | Panic during version normalization | Missing package version field |
| Template unreadable | Panic with template path | Incorrect relative path resolution |
| Output directory unwritable | Panic with resolved output path | Permission error or read-only OUT_DIR |
| `embed-resource::compile` fails | Panic with binary name and error | `rc.exe` missing, malformed `.rc`, or SDK path issue |

**Section sources**
- [assets/version-info-build.rs:16-52](file://assets/version-info-build.rs#L16-L52)

## Dependency Analysis
The resource stamping chain depends on four distinct layers: Cargo environment variables, workspace manifests, the shared generator module, and the Windows resource toolchain.

```mermaid
graph TB
    subgraph "Workspace layer"
      WVersion["workspace.package.version"]
      WProfile["[profile.release]<br/>lto + codegen-units"]
    end

    subgraph "Crate configuration"
      AppManifest["crates/app/Cargo.toml"]
      StubManifest["crates/stub/Cargo.toml"]
    end

    subgraph "Build scripts"
      AppBuild["crates/app/build.rs"]
      StubBuild["crates/stub/build.rs"]
      Generator["assets/version-info-build.rs"]
    end

    subgraph "Resource assets"
      Template["assets/version-info.rc.in"]
      Icon["crates/ui/icons/icon.ico"]
      Manifest["assets/app.manifest"]
    end

    subgraph "Toolchain"
      EmbedLib["embed-resource crate"]
      RC["Windows rc.exe"]
    end

    WVersion --> AppManifest
    WVersion --> StubManifest
    WProfile --> AppManifest
    WProfile --> StubManifest
    AppManifest --> AppBuild
    StubManifest --> StubBuild
    AppBuild --> Generator
    StubBuild --> Generator
    Generator --> Template
    Generator --> Icon
    Generator --> Manifest
    Generator --> EmbedLib
    EmbedLib --> RC
```

**Diagram sources**
- [Cargo.toml:1-33](file://Cargo.toml#L1-L33)
- [crates/app/Cargo.toml:1-25](file://crates/app/Cargo.toml#L1-L25)
- [crates/stub/Cargo.toml:1-18](file://crates/stub/Cargo.toml#L1-L18)
- [assets/version-info-build.rs:1-75](file://assets/version-info-build.rs#L1-L75)

### Coupling observations
- **High cohesion**: All metadata substitution lives in a single generator module; neither build script duplicates version normalization.
- **Conditional coupling**: Every Windows-specific concern — `include!`, the `embed` call, and the `embed-resource` dependency — is guarded by `#[cfg(windows)]`.
- **External coupling**: `embed-resource::compile` assumes `rc.exe` exists on the current PATH or within the toolchain discovered by the crate. The generator's rerun directives make this failure visible immediately at build time rather than at runtime.
- **Potential circular risk**: None is present. The build scripts include the generator textually; there are no Cargo crate imports between them.

**Section sources**
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)
- [assets/version-info-build.rs:1-75](file://assets/version-info-build.rs#L1-L75)

## Performance Considerations
Two independent performance decisions exist in this subsystem.

### Version resource generation
The generator performs lightweight I/O once per target:

1. Re-read the template once.
2. Split and join version segments.
3. Write exactly one `.rc` file.
4. Invoke the system resource compiler once.

Its rerun directives mean subsequent builds skip work unless `build.rs`, the template, or the icon change. No cache directory or hash comparison is implemented, which is acceptable given the small workload.

### Release optimization
The global release profile increases build time for measurable binary-size benefits. This is a deliberate trade-off for an always-running tray application distributed through Windows Installer. The profile does not touch panic strategy, symbol stripping, or opt-level overrides beyond those defaults implied by `release`.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

### `switch.exe` and `stub.exe` show no version column in Explorer
Check whether the resource block was successfully embedded:

- Confirm that `CARGO_PKG_VERSION` is set by Cargo. In a workspace build driven by the root manifest, this comes from `workspace.package.version`.
- Ensure the build runs against `cfg(windows)`. If the generator is included conditionally but Cargo invoked it without Windows metadata, the version block will not be emitted.
- Verify the template path resolves relative to the crate directory rather than the repository root. The generator computes it via `CARGO_MANIFEST_DIR`, so building from an unexpected working directory should not matter.
- Check that `crates/ui/icons/icon.ico` exists; unreadability causes an early panic rather than a partial resource.

**Section sources**
- [assets/version-info-build.rs:17-23](file://assets/version-info-build.rs#L17-L23)
- [crates/app/build.rs:1-9](file://crates/app/build.rs#L1-L9)
- [crates/stub/build.rs:1-9](file://crates/stub/build.rs#L1-L9)

### `rc.exe` not found or resource compilation fails
The generator calls `embed_resource::compile(...)` with `manifest_optional()`. The following usually indicates a toolchain configuration problem:

- Windows SDK resource compiler not reachable.
- Build environment altered so `PATH` does not contain the expected SDK bin directory.
- Corrupted or empty `.rc` file written under `OUT_DIR`.
- Invalid literal in the resource template causing `rc.exe` to reject the input.

**Section sources**
- [assets/version-info-build.rs:49-51](file://assets/version-info-build.rs#L49-L51)

### Installed version differs from repository version
`FileVersion` and `ProductVersion` both derive from the same dotted conversion of `CARGO_PKG_VERSION`, with any pre-release suffix removed. If versions diverge after an MSI install, verify:

- The workspace-level version has changed.
- The affected executables were rebuilt with the updated workspace metadata.
- Windows Installer cached an older artifact.
- The build command did not select a different crate whose manifest overrides the workspace version.

**Section sources**
- [assets/version-info-build.rs:27-34](file://assets/version-info-build.rs#L27-L34)
- [assets/version-info.rc.in:11-36](file://assets/version-info.rc.in#L11-L36)
- [Cargo.toml:18-20](file://Cargo.toml#L18-L20)

### Long release build time
`lto = "fat"` combined with `codegen-units = 1` is intentionally slower than parallel code generation. Expect longer release builds for `switch.exe` and `stub.exe` compared to incremental development builds.

**Section sources**
- [Cargo.toml:31-33](file://Cargo.toml#L31-L33)

## Conclusion
The project centralizes Windows product metadata in one generator and one template, and exposes that metadata to both `switch.exe` and `stub.exe` through identical build scripts. Because `FileVersion` and `ProductVersion` come from the same normalized package version, Explorer and Windows Installer see consistent, editable strings while keeping a single Cargo workspace field as the authoritative source.

The resource generation is deliberately explicit and fail-fast. When metadata is incomplete or the Windows SDK toolchain is unavailable, the build fails before producing a binary without a version block. The accompanying release profile optimizes the resulting binaries independently from resource stamping, trading longer link time for smaller, deduplicated executables suitable for a tray-based application.

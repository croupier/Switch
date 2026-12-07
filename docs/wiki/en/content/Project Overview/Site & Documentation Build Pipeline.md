# Site & Documentation Build Pipeline

<cite>
**Referenced Files in This Document**
- [.github/workflows/pages.yml](file://.github/workflows/pages.yml)
- [site/package.json](file://site/package.json)
- [site/scripts/build.mjs](file://site/scripts/build.mjs)
- [site/scripts/check.mjs](file://site/scripts/check.mjs)
- [site/scripts/serve.mjs](file://site/scripts/serve.mjs)
- [site/scripts/generate-brand.mjs](file://site/scripts/generate-brand.mjs)
- [site/.htmlvalidate.json](file://site/.htmlvalidate.json)
- [site/src/input.css](file://site/src/input.css)
- [site/index.html](file://site/index.html)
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

`site/` is a Node.js-only static presentation for the QEX switcher project. GitHub Pages publishes its `site/dist` directory through `.github/workflows/pages.yml`. The site does not ship a runtime server; it consists of `index.html`, Tailwind-based CSS, small client JavaScript, font files, and standard web metadata.

Three behaviors deserve attention before anything else:

- The only checked-in stylesheet entry point is `site/src/input.css`; `site/assets/styles.css` exists after build but is ignored by Git.
- The build injects an `?v=` query parameter generated from the stylesheet SHA-256, so editing `input.css` invalidates the cached stylesheet without editing HTML.
- CI runs `npm ci` inside `site/`, then `npm run build` followed by `npm run check`. A failing check step aborts the workflow before deployment.

## Project Structure

```mermaid
graph TB
    Source["Checked-In Site Sources"] --> Index["site/index.html"]
    Source --> Styles["site/src/input.css"]
    Source --> Scripts["Site npm scripts"]
    Source --> Metadata["sitemap.xml / manifest.webmanifest / robots.txt"]
    Source --> ClientJS["site/assets/site.js"]
    Source --> FontLicenses["fonts/*-OFL.txt"]
    GitIgnore["site/.gitignore"] -. ignores .-> Dist["site/dist"]
    GitIgnore -. ignores .-> StylesCSS["assets/styles.css"]
    GitIgnore -. ignores .-> Fonts["assets/fonts/*.woff2"]
    DevServer["scripts/serve.mjs"] -. reads source directly .-> Index
    DevServer -. reads source directly .-> ClientJS
    Build["scripts/build.mjs"] --> Dist
    Check["scripts/check.mjs"] --> Dist
    Check --> HtmlValidate["html-validate config"]
    CIBuild[".github/workflows/pages.yml"] --> NPMInstall["npm ci in site/"]
    CIBuild --> Build
    CIBuild --> Check
    CIBuild --> Pages["actions/upload-pages-artifact → dist/"]
```

**Diagram sources**
- [.github/workflows/pages.yml:1-66](file://.github/workflows/pages.yml#L1-L64)
- [site/scripts/build.mjs:1-75](file://site/scripts/build.mjs#L1-L75)
- [site/scripts/check.mjs:1-84](file://site/scripts/check.mjs#L1-L84)
- [site/scripts/serve.mjs:1-48](file://site/scripts/serve.mjs#L1-L48)
- [site/.gitignore:1-5](file://site/.gitignore#L1-L5)

### Source Layout

| Location | Purpose |
|---|---|
| `site/index.html` | Single-page presentation and all `<link>` / `<script>` references resolved relative to `site/`. |
| `site/src/input.css` | Tailwind v4 entry point importing brand tokens, font faces, base layer, and component styles. |
| `site/assets/site.js` | Browser code running the demo recoder, section reveal behavior, and FAQ expansion logic. |
| `site/assets/fonts/*-OFL.txt` | Required font license files copied into assets during development; the actual woff2 files are build outputs excluded from Git. |
| `site/sitemap.xml` | Declares the published homepage URL and last-modified date. |
| `site/manifest.webmanifest` | Declares PWA metadata, icon entries, scope, theme color, and background color. |
| `site/robots.txt` | Allows all crawlers and points at the sitemap URL. |
| `site/.htmlvalidate.json` | Extends the recommended rule set and adjusts inline-style, boolean attribute, permitted-content, SRI, and heading ordering rules. |
| `site/package.json` | Declares `"type": "module"` and `devDependencies`: Tailwind CLI, html-validate, Sharp, and variable font packages. |
| `site/package-lock.json` | Deterministic install baseline used as the dependency cache key. |
| `site/.gitignore` | Excludes `node_modules/`, `.tmp/`, `dist/`, generated `assets/styles.css`, and copied `assets/fonts/*.woff2`. |

**Section sources**
- [site/package.json:1-19](file://site/package.json#L1-L19)
- [site/.gitignore:1-5](file://site/.gitignore#L1-L5)
- [site/.htmlvalidate.json:1-10](file://site/.htmlvalidate.json#L1-L10)
- [site/sitemap.xml:1-8](file://site/sitemap.xml#L1-L8)
- [site/manifest.webmanifest:1-15](file://site/manifest.webmanifest#L1-L15)
- [site/robots.txt:1-4](file://site/robots.txt#L1-L4)
- [site/src/input.css:1-60](file://site/src/input.css#L1-L60)
- [site/index.html:1-80](file://site/index.html#L1-L80)

## Core Components

The site has five collaborating pieces:

| Component | Role |
|---|---|
| `scripts/serve.mjs` | Local HTTP server reading `site/` directly on loopback; useful while developing unbuild content. |
| `scripts/build.mjs` | Compiles CSS, copies fonts and licenses, hashes output, writes `site/dist/` with injected stylesheet query strings. |
| `scripts/check.mjs` | Verifies prebuilt artifacts, HTML validation, relative links, required fonts, trailing newlines, and forbidden paths. |
| `scripts/generate-brand.mjs` | Produces rasterized PNG icons from the geometric SVG favicon using Sharp. |
| `index.html` plus `site/assets/site.js` | Static markup and lightweight client-side demo behavior only. |

**Section sources**
- [site/scripts/serve.mjs:1-48](file://site/scripts/serve.mjs#L1-L48)
- [site/scripts/build.mjs:1-75](file://site/scripts/build.mjs#L1-L75)
- [site/scripts/check.mjs:1-84](file://site/scripts/check.mjs#L1-L84)
- [site/scripts/generate-brand.mjs:1-24](file://site/scripts/generate-brand.mjs#L1-L24)

## Architecture Overview

```mermaid
sequenceDiagram
    participant Author as "Developer"
    participant NPM as "npm run build"
    participant Build as "scripts/build.mjs"
    participant Tailwind as "@tailwindcss/cli"
    participant FS as "Filesystem"
    participant Check as "scripts/check.mjs"
    participant CI as ".github/workflows/pages.yml"
    participant Pages as "GitHub Pages"

    Author->>NPM: "npm run build"
    NPM->>Build: "node scripts/build.mjs"
    Build->>FS: "Create or clean dist/"
    Build->>Tailwind: "Compile src/input.css to assets/styles.css"
    Tailwind-->>FS: "Write minified CSS"
    Build->>FS: "Copy required woff2 subsets"
    Build->>FS: "Copy OFL license files"
    Build->>FS: "SHA-256 hash styles.css"
    Build->>FS: "Write index.html with ?v= query string"
    Build->>FS: "Copy manifest.webmanifest, robots.txt, sitemap.xml"
    Author->>NPM: "npm run check"
    NPM->>Check: "Validate dist/, links, fonts, newlines"
    Check-->>Author: "Pass or fail exit code"
    CI->>NPM: "npm ci"
    CI->>NPM: "npm run build"
    CI->>NPM: "npm run check"
    CI->>Pages: "Upload pages artifact from site/dist"
```

**Diagram sources**
- [.github/workflows/pages.yml:1-66](file://.github/workflows/pages.yml#L1-L64)
- [site/scripts/build.mjs:20-75](file://site/scripts/build.mjs#L20-L75)
- [site/scripts/check.mjs:24-84](file://site/scripts/check.mjs#L24-L84)

### Build Flow Summary

1. `scripts/build.mjs` resolves package bins through their `package.json`, so it avoids relying on `npx` platform details.
2. Tailwind compiles `src/input.css` to `assets/styles.css` with minification enabled.
3. Cyrillic and Latin variable woff2 files are selected from each font package's `files/` directory; nonmatching variants remain unused.
4. Both `LICENSE` files are copied as `*-OFL.txt`.
5. A 12-character lowercase SHA-256 prefix is appended as `?v=` to the stylesheet `href`.
6. Only `.html` files, selected top-level metadata files, and the entire `assets/` tree enter `dist/`.

**Section sources**
- [site/scripts/build.mjs:10-75](file://site/scripts/build.mjs#L10-L75)
- [site/src/input.css:1-60](file://site/src/input.css#L1-L60)

## Detailed Component Analysis

### GitHub Actions Workflow

`.github/workflows/pages.yml` declares `Deploy presentation site` and defines two jobs, `build` and `deploy`, under one reusable `permissions:` block granting `contents: read`, `pages: write`, and `id-token: write`. A `pages` concurrency group prevents concurrent uploads while allowing in-progress runs to remain active rather than be cancelled.

#### Trigger Policy

| Trigger Kind | When It Fires |
|---|---|
| `push` | On pushes to `master`, to `feat/site-landing`, or to any branch matching `release/**`. |
| `workflow_dispatch` | Any time a maintainer manually runs the workflow from the Actions tab. |

The `on.push.branches` list contains three entries:

- `master` — the default branch; builds and deploys.
- `feat/site-landing` — a staging branch for previewing the site before merge. The build job runs here even though deployment permissions are restricted to the default branch. Its purpose is to validate that staged changes pass `npm ci`, `npm run build`, and `npm run check`, producing a valid artifact without publishing it. Once this branch is merged into `master`, the `feat/site-landing` entry is no longer needed and should be removed from the branches list.
- `release/**` — every release-prefixed branch triggers the same build and validation steps, supporting per-release documentation snapshots.

#### Build Job

The `build` job runs on `ubuntu-latest`, sets `timeout-minutes: 15`, checks out the repository, installs Node.js 22 with npm caching scoped to `site/package-lock.json`, then executes three commands under `working-directory: site`: `npm ci --no-audit --no-fund`, `npm run build`, and `npm run check`. It then configures GitHub Pages and uploads `site/dist` as the upload-pages-artifact. Because every prerequisite command runs sequentially and stops the job on failure, a broken build never results in an outdated artifact being uploaded.

#### Deploy Job

The `deploy` job depends on `build`, targets the `github-pages` environment (whose URL is exposed through `${{ steps.deployment.outputs.page_url }}`), and runs `actions/deploy-pages@v4`. It carries an explicit conditional guard:

```yaml
if: github.ref == 'refs/heads/master' || startsWith(github.ref, 'refs/heads/release/')
```

Without this condition, a push to `feat/site-landing` would reach the `deploy` step, encounter the `github-pages` environment's protection rule restricting publish to the default branch, and fail with a red cross on an otherwise empty step. The `if` expression short-circuits the job entirely for non-deployable refs, so feature-branch workflows still succeed and produce usable artifacts even when deployment is skipped. Combined with `cancel-in-progress: false`, concurrent work items across branches do not cancel one another.

```mermaid
flowchart TD
    Push["Push to master / feat/site-landing / release/**"] --> Dispatch["Or workflow_dispatch"]
    Push --> Build["build job"]
    Dispatch --> Build
    Build --> CI["npm ci in site/"]
    CI --> Bld["npm run build"]
    Bld --> Chk["npm run check"]
    Chk --> Upload["Upload site/dist artifact"]
    Upload --> Deploy["deploy job"]
    Deploy --> BranchCheck{"Ref equals master<br/>or starts with refs/heads/release/?"}
    BranchCheck -->|Yes| Pages["Deploy through actions/deploy-pages@v4"]
    BranchCheck -->|No| Skip["Skip deploy silently; artifact remains available"]
```

**Diagram sources**
- [.github/workflows/pages.yml:1-66](file://.github/workflows/pages.yml#L1-L64)

**Section sources**
- [.github/workflows/pages.yml:1-66](file://.github/workflows/pages.yml#L1-L64)

### Scripts and Entrypoints

`site/package.json` declares four scripts under CommonJS-compatible module semantics because the file sets `"type": "module"`.

| Script | Command | Main responsibility |
|---|---|---|
| `dev` | `node scripts/serve.mjs` | Start a loopback dev server around the repository root. |
| `build` | `node scripts/build.mjs` | Produce a complete publishable `dist/` tree. |
| `check` | `node scripts/check.mjs` | Enforce build presence, link health, font presence, and formatting. |
| `brand` | `node scripts/generate-brand.mjs` | Rasterize `assets/favicon.svg` into the four sizes referenced by the manifest. |

The package defines only `devDependencies`; there are no production dependencies and no PostCSS configuration.

**Section sources**
- [site/package.json:1-19](file://site/package.json#L1-L19)

### Development Server

`scripts/serve.mjs` creates a plain Node.js HTTP server bound to `127.0.0.1`. Its effective behavior:

- Port comes from `PORT` with default `4174`.
- Root-relative requests ending in `/` resolve to `index.html`.
- Requests without extensions receive `.html` before lookup.
- Paths outside the `site/` root return `404`.
- Every response uses `Cache-Control: no-store`.
- MIME types are selected from a fixed extension table that includes `.webmanifest`, `.xml`, `.svg`, `.woff2`, and image extensions.

The server is suitable for editing `index.html`, `site/assets/site.js`, `site/src/input.css`, and asset files. It does not compile CSS automatically, so stylesheet changes require either re-running the build script or viewing the page after `npm run build`.

```mermaid
flowchart TD
    Request["Incoming HTTP request"] --> Parse["Parse URL and normalize path"]
    Parse --> TrailingSlash{"Path ends with '/'?"}
    TrailingSlash -->|Yes| AppendIndex["Append 'index.html'"]
    TrailingSlash -->|No| HasExt{"Has known file extension?"}
    AppendIndex --> HasExt
    HasExt -->|No| AppendHTML["Append '.html'"]
    HasExt -->|Yes| Lookup
    AppendHTML --> Lookup["Resolve absolute path under site/"]
    Lookup --> InsideRoot{"Inside root and regular file?"}
    InsideRoot -->|No| NotFound["Return 404"]
    InsideRoot -->|Yes| Headers["Set MIME type and Cache-Control: no-store"]
    Headers --> Stream["Pipe file stream to response"]
```

**Diagram sources**
- [site/scripts/serve.mjs:1-48](file://site/scripts/serve.mjs#L1-L48)

**Section sources**
- [site/scripts/serve.mjs:1-48](file://site/scripts/serve.mjs#L1-L48)

### Build Script

`scripts/build.mjs` performs six ordered phases.

#### Phase 1 — Resolve Binary Entry Points

Rather than assuming `npx` availability on Windows, the script resolves `${packageName}/package.json` and selects the first bin target from that manifest. This applies to both `@tailwindcss/cli` and `html-validate`.

#### Phase 2 — Tailwind Compilation

Tailwind compiles `site/src/input.css` into `site/assets/styles.css` with minification enabled. The generated file is intentionally excluded from Git; it must be regenerated before publishing.

#### Phase 3 — Font Subsets and Licenses

The script expects `node_modules/@fontsource-variable/onest/files` and `node_modules/@fontsource-variable/unbounded/files` to contain woff2 variants. It copies only filenames matching `cyrillic` or `latin`. Each package's top-level `LICENSE` is then copied alongside the fonts as `onest-OFL.txt` or `unbounded-OFL.txt`.

This matches `site/src/input.css`, which declares four `@font-face` declarations loading exactly those four variant names.

#### Phase 4 – Stylesheet Hash Injection

After ensuring the generated stylesheet ends with a newline, the script computes a full SHA-256 digest and takes its first twelve hexadecimal characters. That value is injected into the compiled HTML as a `?v=` parameter appended to the original `./assets/styles.css` path.

Because the parameter is included verbatim, browsers treat every distinct stylesheet as a separate cache key. Editing the style source regenerates the parameter on the next build without requiring manual HTML edits.

#### Phase 5 – HTML Rewrite

Only files ending in `.html` are transformed. The transformation replaces every `./assets/styles.css` reference with the same path plus the version parameter. All other HTML is written unchanged.

#### Phase 6 – Output Tree Assembly

The published tree contains:

| Path Pattern | Rule |
|---|---|
| `*.html` | Copied with stylesheet query parameter injection. |
| `manifest.webmanifest` | Copied verbatim. |
| `robots.txt` | Copied verbatim. |
| `sitemap.xml` | Copied verbatim. |
| `.nojekyll` | Written empty to disable Jekyll processing. |
| `CNAME` | Copied if present. |
| `assets/*` | Recursively copied from source, including generated `styles.css`, copied fonts, and `site.js`. |

Any future HTML page placed directly in `site/` will automatically participate in this pipeline.

```mermaid
flowchart TD
    Start(["build.mjs"]) --> Clean["Delete styles.css and dist/"]
    Clean --> Tailwind["Run @tailwindcss/cli on src/input.css"]
    Tailwind --> Fonts["Scan @fontsource-*/files for woff2 variants"]
    Fonts --> CopyFonts["Copy cyrillic and latin subsets"]
    CopyFonts --> CopyLicense["Copy LICENSE as *-OFL.txt"]
    CopyLicense --> Hash["SHA-256 of generated styles.css"]
    Hash --> Transform["Rewrite './assets/styles.css' href with ?v="]
    Transform --> WriteDist["Write .html, metadata, and assets to dist/"]
    WriteDist --> End(["Publishable site/dist"])
```

**Diagram sources**
- [site/scripts/build.mjs:20-75](file://site/scripts/build.mjs#L20-L75)

**Section sources**
- [site/scripts/build.mjs:1-75](file://site/scripts/build.mjs#L1-L75)
- [site/src/input.css:1-60](file://site/src/input.css#L1-L60)

### Validation Script

`npm run check` enforces these conditions in sequence:

1. **Page discovery.** Every `.html` in `site/` is collected. If none exist, the process exits with an error.
2. **Prebuilt artifact presence.** For each discovered page plus `dist/assets/styles.css`, the corresponding `dist/` entry must exist.
3. **Forbidden node modules.** If `dist/node_modules` exists, the check fails immediately.
4. **HTML validation.** All discovered `.html` files are passed to html-validate using the configuration in `site/.htmlvalidate.json`.
5. **Relative resource checks.** Every `src="./..."` and `href="./..."` attribute is extracted, stripped of query and fragment parts, and verified against the filesystem. Missing targets are accumulated and reported as failures.
6. **Required fonts.** Exactly four specific woff2 basenames must exist under `assets/fonts/`. Their absence is added to the missing-file list rather than being confused with HTML links.
7. **Trailing newline policy.** The script walks the entire repository root, excluding `node_modules`, `.tmp`, and `dist`. Every file whose extension is `.html`, `.css`, `.js`, `.mjs`, `.json`, `.xml`, `.txt`, `.webmanifest`, or `.svg` must end with a newline unless its content is empty.

The check deliberately verifies the already-built `dist/` contents, which means developers can use `npm run build` once and run additional checks independently during a single workflow invocation.

**Section sources**
- [site/scripts/check.mjs:1-84](file://site/scripts/check.mjs#L1-L84)
- [site/.htmlvalidate.json:1-10](file://site/.htmlvalidate.json#L1-L10)

### Brand Icon Generator

`scripts/generate-brand.mjs` treats `assets/favicon.svg` as the canonical geometry source. For every size in `[96, 180, 192, 512]`, it calls Sharp with `density: 384` and resizes to a square PNG before writing it under `site/assets/`.

The documented intent is that geometric SVG output remains consistent across Windows and CI, while the larger social preview image should instead be created separately from a screenshot of the hero section so typography and layout match the live page.

The manifest requires `icon-192.png` and `icon-512.png`; the generator also emits smaller sizes needed elsewhere.

**Section sources**
- [site/scripts/generate-brand.mjs:1-24](file://site/scripts/generate-brand.mjs#L1-L24)
- [site/manifest.webmanifest:1-15](file://site/manifest.webmanifest#L1-L15)

### Presentation Assets

`index.html` loads:

- `./assets/styles.css`
- `./assets/favicon.svg`
- `./assets/icon-180.png`
- `./manifest.webmanifest`
- `./assets/site.js`

Its Open Graph and Twitter metadata point at `https://switcher.qex.su/` and reference the hosted `og-image.png` located under `assets/`. Schema.org JSON-LD describes the project as a free Windows utility maintained under MIT licensing, referencing the source repository and latest release page.

`site/assets/site.js` implements:

- A bidirectional Latin-to-Cyrillic character pair map mirroring the desktop core's remapping table.
- Selection-aware or last-word text replacement.
- Shift-combo series tracking simulating the program's `LShift + RShift` recognition.
- Visual feedback classes such as `is-recoded` and pressed state toggling.
- Demo wiring for the recode field, status element, button, and both Shift caps.

Because the demo data lives in client JavaScript, adding or changing source pairs affects the presentation independently from the Rust crate.

**Section sources**
- [site/index.html:1-80](file://site/index.html#L1-L80)
- [site/assets/site.js:1-120](file://site/assets/site.js#L1-L120)

## Dependency Analysis

```mermaid
graph LR
    NPMConfig["site/package.json"] --> Tailwind["@tailwindcss/cli"]
    NPMConfig --> HTMLValidate["html-validate"]
    NPMConfig --> OneVar["@fontsource-variable/onest"]
    NPMConfig --> UnboundVar["@fontsource-variable/unbounded"]
    NPMConfig --> Sharp["sharp"]
    BuildScript["scripts/build.mjs"] --> Tailwind
    BuildScript --> OneVar
    BuildScript --> UnboundVar
    CheckScript["scripts/check.mjs"] --> HTMLValidate
    GenerateBrand["scripts/generate-brand.mjs"] --> Sharp
    InputCSS["site/src/input.css"] --> OneFont["onest-*-normal.woff2"]
    InputCSS --> UnboundFont["unbounded-*-normal.woff2"]
    BuildOutput["site/dist"] --> GeneratedCSS["assets/styles.css?v=<hash>"]
    BuildOutput --> Manifest["manifest.webmanifest"]
    BuildOutput --> Robots["robots.txt"]
    BuildOutput --> Sitemap["sitemap.xml"]
    BuildOutput --> SiteJS["assets/site.js"]
```

**Diagram sources**
- [site/package.json:1-19](file://site/package.json#L1-L19)
- [site/scripts/build.mjs:1-75](file://site/scripts/build.mjs#L1-L75)
- [site/scripts/check.mjs:1-84](file://site/scripts/check.mjs#L1-L84)
- [site/scripts/generate-brand.mjs:1-24](file://site/scripts/generate-brand.mjs#L1-L24)
- [site/src/input.css:1-60](file://site/src/input.css#L1-L60)

There are no circular imports among the npm scripts. They share no mutable state except the shared `site/` root folder and the produced `site/dist/` directory. The only direct coupling between scripts is their shared expectation of package locations and the generated `assets/styles.css` path.

CI depends on two higher layers:

- The `site/package-lock.json` lockfile and `cache-dependency-path: site/package-lock.json`.
- The exact npm command order executed by `build` and `check`, both run inside `working-directory: site`.

**Section sources**
- [site/package.json:1-19](file://site/package.json#L1-L19)
- [.github/workflows/pages.yml:1-66](file://.github/workflows/pages.yml#L1-L64)

## Performance Considerations

The pipeline is designed for deterministic, small-site performance rather than incremental rebuild speed.

| Behavior | Implication |
|---|---|
| `rmSync(dist, { recursive: true })` | Every build produces a fresh output directory. Partial stale builds cannot remain in place. |
| Full SHA-256 over generated CSS | The whole stylesheet is hashed regardless of which rules changed. This favors strong cache-busting correctness over partial-hash optimization. |
| `createReadStream` for the dev server | Asset responses stream directly to the socket without buffering the complete file. |
| No template engine | HTML is read as text, replaced once, and written again. |
| Minified CSS | Published size excludes Tailwind comments and whitespace. |
| Preselected woff2 variants | Only Cyrillic and Latin subset files are copied into `assets/fonts/`, avoiding full font packages in the published tree. |
| `commit-in-progress: false` concurrency setting | Cancelled workflow runs do not preempt siblings on other branches, making staged previews on `feat/site-landing` safe to observe. |

If future builds add many HTML pages, `check.mjs` and `build.mjs` both iterate the complete site root. For that case, scanning `.html` files once per script would avoid repeating the directory walk.

[No sources needed since this section provides general guidance]

## Troubleshooting Guide

### `npm run build` reports font package not found

The build script throws when `node_modules/@fontsource-variable/onest/files` or the equivalent unbounded directory does not exist. Install dependencies inside the `site/` directory before building:

```bash
cd site
npm ci
npm run build
```

If one language subset is missing but the package exists, verify that its filename still contains `cyrillic` or `latin`. The filter is case-sensitive.

**Section sources**
- [site/scripts/build.mjs:38-52](file://site/scripts/build.mjs#L38-L52)

### Styles change but the browser still shows old CSS

First ensure `npm run build` ran after editing `site/src/input.css`. Next confirm the built URL includes the version parameter, for example `./assets/styles.css?v=...`. If a browser caches aggressively, clear the origin storage or open an incognito context.

**Section sources**
- [site/scripts/build.mjs:54-68](file://site/scripts/build.mjs#L54-L68)

### `npm run check` exits before reporting detailed problems

Several checks exit immediately:

- No `.html` files were found.
- A required `dist/` entry is missing.
- `dist/node_modules` exists.
- The generated CSS is absent.
- A required font basename is missing.
- A tracked text file lacks a trailing newline.

The HTML-link scan accumulates missing URLs and reports them together, whereas font and newline failures terminate earlier.

**Section sources**
- [site/scripts/check.mjs:14-84](file://site/scripts/check.mjs#L14-L84)

### Link validation passes locally but fails after renaming a resource

The link checker strips both query strings and fragments before checking existence. A reference like `./assets/image.png?v=1` therefore validates `./assets/image.png`. Renaming or moving the underlying asset breaks that form immediately.

**Section sources**
- [site/scripts/check.mjs:38-46](file://site/scripts/check.mjs#L38-L46)

### Tailwind CLI entry cannot be found on Windows

Both build and check scripts locate binaries by resolving the package directory and reading its `bin` field. They do not rely on shell path resolution. If the CLI binary was removed from the installed package, reinstall dependencies and retry.

**Section sources**
- [site/scripts/build.mjs:17-24](file://site/scripts/build.mjs#L17-L24)
- [site/scripts/check.mjs:14-22](file://site/scripts/check.mjs#L14-L22)

### `feat/site-landing` build succeeds but deploy appears skipped

This is expected. The `deploy` job carries an `if: github.ref == 'refs/heads/master' || startsWith(github.ref, 'refs/heads/release/')` guard. Feature branches such as `feat/site-landing` satisfy neither predicate, so the job is skipped before reaching the `github-pages` environment constraint. Without the guard, the step would appear as a red-crossed failure instead of a silent skip. The `build` job still runs fully, so `site/dist` artifacts and logs are available for verification; the deployment branch restriction is what makes the early skip necessary.

**Section sources**
- [.github/workflows/pages.yml:36-66](file://.github/workflows/pages.yml#L36-L64)

### GitHub Pages build fails even though local checks pass

CI installs dependencies in isolation using `npm ci`, then runs build and check inside `site/` on Ubuntu. Verify that `npm ci --no-audit --no-fund` completes successfully there, especially if lockfile drift occurs after manually editing `package-lock.json`. Also confirm that `dist/` is never committed, since CI always rebuilds it.

**Section sources**
- [.github/workflows/pages.yml:12-52](file://.github/workflows/pages.yml#L12-L52)

### Jekyll unexpectedly processes the site

The build script writes an empty `.nojekyll` into `site/dist` before copying assets and HTML. This prevents GitHub Pages from attempting to render the directory as a Jekyll site. Do not remove it, and do not override the configured pages build directory away from `site/dist`.

**Section sources**
- [site/scripts/build.mjs:69-75](file://site/scripts/build.mjs#L69-L75)
- [.github/workflows/pages.yml:39-46](file://.github/workflows/pages.yml#L39-L46)

### `generate-brand.mjs` crashes because Sharp is unavailable

Sharp is declared as a development dependency. Install it explicitly in the `site/` working directory. The generator also requires `site/assets/favicon.svg`; if that file is missing, Sharp will fail while rasterizing the requested sizes.

**Section sources**
- [site/scripts/generate-brand.mjs:1-24](file://site/scripts/generate-brand.mjs#L1-L24)
- [site/package.json:11-18](file://site/package.json#L11-L18)

## Conclusion

The site project separates authoring sources from published outputs deliberately. Author-editable inputs live in `site/` outside `dist/`; `npm run build` generates `assets/styles.css`, font copies, and the final `dist/` tree. `npm run check` guards correctness by enforcing prebuilt artifacts, HTML validity, relative link integrity, required fonts, and consistent trailing newlines across tracked text sources.

CI in `.github/workflows/pages.yml` triggers on pushes to `master`, `feat/site-landing`, and any branch matching `release/**`, plus `workflow_dispatch`. The `build` job installs dependencies under `site/`, compiles the Tailwind site, and validates it. Deployment is delegated to the `deploy` job, which is constrained by the `github-pages` environment and guarded by `if: github.ref == 'refs/heads/master' \|\| startsWith(github.ref, 'refs/heads/release/')`, ensuring that non-default branches cannot reach the protected publish permission. The `feat/site-landing` branch exists specifically so the staged site can be built and validated before merging into `master`, and its `on.push.branches` entry will become unnecessary once the feature stage is integrated there.

The most important design contract is that any new `.html` file placed at the repository site root is automatically picked up by the existing build and check pipelines, and that the stylesheet SHA-256 parameter guarantees cache-busting without manual HTML edits.

# Zero-Config Detection

Runx works **without a `runx.toml`** if standard version files are already present in your project. This page documents exactly what is detected, in what priority order, and what is *not* inferred.

## How it works

When you run `runx dev` and no `runx.toml` is found, runx automatically scans the project directory for well-known ecosystem files and infers the runtime versions from them.

If a `runx.toml` *does* exist it is **always used exclusively** — explicit configuration always wins over auto-detection, with no merging. See [Configuration Precedence](#configuration-precedence) at the bottom of this page.

## Detected files and priority order

### Node.js (first match wins)

| Priority | File | Notes |
|----------|------|-------|
| 1 | `.nvmrc` | Plain text, leading `v` stripped |
| 2 | `.node-version` | Plain text, leading `v` stripped |
| 3 | `package.json` → `engines.node` | JSON, range resolved ([runtime resolution](runtime-resolution.md)) |
| 4 | `.tool-versions` | `nodejs` entry |

### Python (first match wins)

| Priority | File | Notes |
|----------|------|-------|
| 1 | `.python-version` | Plain text, leading `v` stripped |
| 2 | `pyproject.toml` → `[project].requires-python` | TOML, range resolved |
| 3 | `Pipfile` → `[requires].python_full_version` | An exact pin such as `3.11.9` takes precedence over `python_version`. An invalid string blocks the minor-version fallback. The CLI shows the invalid pin and its source only if no runtime is usable. |
| 4 | `Pipfile` → `[requires].python_version` | A bare minor like `3.11` resolves to the newest 3.11.x |
| 5 | `.tool-versions` | `python` entry |

### Bun (first match wins)

| Priority | File | Notes |
|----------|------|-------|
| 1 | `.bun-version` | Plain text, leading `v` stripped |
| 2 | `package.json` → `engines.bun` | JSON, range resolved |
| 3 | `package.json` → `packageManager` | `bun@1.1.0` form; the `+sha512.…` digest is ignored |
| 4 | `bun.lock`, `bun.lockb`, `bunfig.toml` | Authoritative Bun markers with no version — resolves to the newest release |
| 5 | `.tool-versions` | `bun` entry |

For script inference, runx chooses `bun run` when it finds a Bun lockfile, `bunfig.toml`, or a `packageManager` value starting with `bun@`. A runtime pin alone leaves the script runner unchanged.

### Go (first match wins)

| Priority | File | Notes |
|----------|------|-------|
| 1 | `.go-version` | Plain text (mise/asdf convention) |
| 2 | `go.mod` → `go` directive | Plain text; the `toolchain` directive is ignored |
| 3 | `.tool-versions` | `golang` entry |

> **Go toolchain re-execution.** runx installs and launches exactly the Go
> version it reports, but Go 1.21+ may then re-execute itself as a *different*
> toolchain, downloaded into the module cache, when `GOTOOLCHAIN` is set to a
> specific version. That setting can come from the environment, from
> `go env -w` (stored in `$GOENV`, e.g.
> `~/Library/Application Support/go/env` on macOS), or from a `toolchain`
> directive in `go.mod`. When that happens `go version` prints the re-executed
> toolchain, not the one runx installed, while `runx which go` still shows
> runx's binary. This is Go's own behavior and runx does not override it:
> runx isolates `PATH`, not the rest of your environment. Run
> `GOTOOLCHAIN=local go version` (or `go env GOTOOLCHAIN`) to confirm which
> toolchain is in effect, and set `GOTOOLCHAIN=local` if you want runx's pin to
> be authoritative.

### Deno (first match wins)

| Priority | File | Notes |
|----------|------|-------|
| 1 | `.dvmrc` | Plain text |
| 2 | `.deno-version` | Plain text |
| 3 | `.tool-versions` | `deno` entry |

### Java (first match wins)

| Priority | File | Notes |
|----------|------|-------|
| 1 | `.java-version` | jenv/SDKMAN convention; Adoptium build suffixes (`21.0.5+11`) and SDKMAN vendor suffixes (`21.0.5-tem`) are stripped |
| 2 | `.sdkmanrc` → `java=` | Same normalization |
| 3 | `.tool-versions` | `java` entry |

Java 9+ is supported (Eclipse Temurin archives). Java 8's `1.8.0_432` naming scheme is reported as unresolvable rather than guessed.

### Project-local `.tool-versions`

Runx uses the first version token from the first entry for each supported tool. It skips blank lines, unknown tools, entries without a version, and everything after `#`. Versions go through the same validation as other hints.

```text
# Project runtimes
nodejs 20.11.0 18.19.0  # runx picks 20.11.0
python 3.12
```

If `.nvmrc` pins Node 22 in this project, runx uses Node 22 and still reads Python 3.12 from `.tool-versions`. A `runx.toml` replaces detection for all runtimes. Runx ignores the global `~/.tool-versions` file.

### Project-root markers

A detected version file also marks a project root for auto-detection, alongside `runx.toml`: `.nvmrc`, `.node-version`, `.python-version`, `.go-version`, `.bun-version`, `.dvmrc`, `.deno-version`, `.java-version`, `.sdkmanrc`, `package.json`, `pyproject.toml`, `Pipfile`, `go.mod`, `bun.lock`, `bun.lockb` and `bunfig.toml`.

A project-local `.tool-versions` also marks the root when it contains a supported tool with a version.

## Multiple runtimes per project

Detection is a **collection**, not a single winner. A project may require several runtimes at once — say Python for its tooling and Bun for its front end — and runx resolves, installs and caches every one of them, then builds **one isolated environment** containing all of their `bin` directories. Anything the project's command spawns — even `npm run dev` internally calling `bun run …` — finds every runtime on its PATH.

```
No runx.toml found — detected from project files:
  python 3.13 (from .python-version)
  bun (from bun.lock)
Resolved python `3.13` to 3.13.15
Resolved bun `*` to 1.3.14
Installing python 3.13.15
Installing bun 1.3.14
✓ Checksums verified
Running `bun run dev`
```

The same works from `runx.toml` — just list both runtimes:

```toml
[runtimes]
python = "3.13"
bun = "1.3.14"

[run]
dev = "npm run dev"
build = "npm run build"
```

## Run-command inference

Every script in `package.json` becomes a run key: `npm run <script>` for npm-style projects, `bun run <script>` for Bun-managed ones (see the Bun table above). Non-reserved names such as `dev`, `test`, `build`, and `lint` can be run as `runx <key>`. If a script name matches a built-in command, use `runx run <key>` to disambiguate it. When `runx init` writes a `runx.toml` from `package.json` scripts (or when you write one by hand), keys containing characters outside `A-Za-z0-9_-` (such as `:`, `.`, `/`, `@`, or spaces) are quoted as TOML basic strings (for example, `"test:rules" = "npm run test:rules"`). No other commands are guessed: Go, Python and Rust-only projects have no inferable command and get a clear error listing what was detected plus a pointer to `runx init`.

An explicit `[run]` table in `runx.toml` always replaces inference entirely (see [Configuration Precedence](#configuration-precedence)).

## Example output

With only a `.nvmrc` pinning `v20.11.0` and a `package.json` that has a `dev` script:

```
No runx.toml found — detected from project files:
  node 20.11.0 (from .nvmrc)
Installing node 20.11.0
Downloading https://nodejs.org/dist/v20.11.0/node-v20.11.0-linux-x64.tar.xz
✓ Checksum verified
Extracting to /home/user/.runx/runtimes/node/.staging-20.11.0-4127-...
Running `npm run dev`
```

On subsequent runs the cached runtime is reused:

```
No runx.toml found — detected from project files:
  node 20.11.0 (from .nvmrc)
Using cached node 20.11.0 at /home/user/.runx/runtimes/node/20.11.0
Running `npm run dev`
```

When the project declares a **range** — say `"engines": { "node": ">=20" }` — runx reports which concrete release it picked:

```
No runx.toml found — detected from project files:
  node >=20 (from package.json (engines.node))
Resolved node `>=20` to 22.11.0
Installing node 22.11.0
```

Pin the result with `runx lock` if you need that choice to stay fixed ([lockfiles](lockfile.md)).

## Configuration Precedence

- If `runx.toml` exists → it is the sole source of truth. Auto-detection is never consulted, and the file is never modified.
- Auto-detection is the fallback *only* when no `runx.toml` is present.
- Auto-detection **never writes to disk**. To persist a detected configuration, run `runx init` which creates a starter `runx.toml`.

# Lockfiles (`runx.lock`)

Ranges resolve against the current release list, so the same project can pick up a newer runtime next month. When that is not wanted — CI, a team, a release branch — generate a lockfile:

```bash
runx lock
```

This installs the runtimes, then writes `runx.lock` pinning exactly what was resolved. Commit it.

```toml
version = 1

[runtimes.node]
version = "20.11.0"
requirement = ">=20"

[runtimes.node.artifacts.macos-aarch64]
url = "https://nodejs.org/dist/v20.11.0/node-v20.11.0-darwin-arm64.tar.gz"
sha256 = "94e443d007e2882f8e5aecc85d978f7591520dc3b642adc7583b3cb0b3fc37d7"
```

Artifacts are keyed by platform because runtime archives *are* platform-specific: Node 20.11.0 on macOS/arm64 is a different file with a different digest than on Linux/x64. The **version** pin is shared across platforms; the digest is a per-platform integrity check on top. Running `runx lock` on macOS does not discard a teammate's Linux entry.

Runx checks the lock entry's version against its recorded requirement, validates SHA-256 values, and rejects a current-platform URL that differs from the URL Runx derives for that runtime release. The URL in the lockfile is a consistency record; Runx does not download from an arbitrary URL supplied by a lockfile.

## The recorded digest is enforced

When an install uses a lock entry that carries an artifact for the current platform, the **recorded SHA-256 becomes the integrity constraint**: runx verifies the downloaded archive against the digest in `runx.lock` instead of the publisher's live checksum document. A release that was mutated upstream after locking — a force-pushed tag, a compromised CDN account — fails the install instead of flowing into it.

With `--locked`, cache reuse also hashes the retained archive against that digest and compares the installed tree with a fresh extraction. Missing archives/digests or mismatched bytes fail closed; legacy cache entries need reinstalling. This costs additional disk space and verification time. See [locked execution and offline limits](security.md#locked-execution).

The mismatch error names the lockfile, so a vendor-side mutation is distinguishable from an ordinary corrupt download:

```text
SHA-256 mismatch for node-v20.11.0-darwin-arm64.tar.gz: expected 94e4…, got 1b2f…
Caused by:
    the downloaded artifact does not match the SHA-256 recorded in runx.lock for
    node 20.11.0 — the release was mutated upstream or the lockfile is stale
```

## Enforcing the lockfile in CI

```bash
runx run test --locked
```

`--locked` fails rather than resolving anything the lockfile does not already pin, mirroring `cargo build --locked`. It fails when a runtime is missing from the lockfile, or when `runx.toml` asks for a requirement the lockfile does not record.

`--frozen` is `--locked --offline`: it requires the lockfile and refuses every
runx network operation, so a missing cache entry fails instead of being
downloaded. Use it in CI when the cache is pre-populated (for example by the
`setup-runx` action) and the build must not reach the network. Setting
`RUNX_LOCKED=1` makes plain `runx dev`/`runx test` behave as `--locked`, which
is what the GitHub Action uses for its `locked` input.

A missing artifact digest for *your platform* is fatal under `--locked`: the version alone cannot authenticate a runtime. Run `runx lock` once from each platform you use in CI and commit its artifact entry. Without `--locked`, a missing platform artifact still permits the pinned version to be installed using upstream checksum verification where available.

## Precedence

`runx.toml` always wins. If someone bumps a version there without re-running `runx lock`, runx uses the config and warns that the lockfile is stale — a lockfile that silently overrode an explicit version bump would be baffling to debug.

With `--offline`, a matching lock entry supplies the version, current-platform URL, and digest without an online release lookup, including for Python and Go. The runtime must already be cached; the lockfile alone cannot provide archive bytes. If `runx.toml` changes, the stale entry is not used. Run `runx lock` online for the new version, or restore the previous requirement. Use `runx run <key> --locked` in CI to reject stale or incomplete locks instead of falling back to the config.

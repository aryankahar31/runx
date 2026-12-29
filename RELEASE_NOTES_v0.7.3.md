# runx v0.7.3

Maintenance release. It fixes a Java install that never worked on macOS, two
long-red CI workflows, a cache defect that caused redundant re-downloads, and
six dependency advisories.

No new runtimes, commands, or configuration keys. No breaking changes to the
CLI, `runx.toml`, or `runx.lock`.

## Upgrading

```sh
runx self update
```

Or reinstall with your original method (`install.sh`, Homebrew, npm,
`cargo binstall runx-launcher`). No migration steps and no config changes.

Existing caches, lockfiles, and projects keep working. If you previously tried
`java` on macOS and it failed, no cleanup is needed: the failed install never
left a committed cache entry.

## Fixed

### Java now installs on macOS

Eclipse Temurin ships macOS builds as `.jdk` bundles, so once the single
wrapping directory is stripped the executable sits at `Contents/Home/bin/java`.
runx looked for `bin/java`, so every macOS `java` install failed:

```
Error: Downloaded java 26.0.2 but did not find the expected executable at
  ~/.runx/runtimes/java/.staging-26.0.2-.../bin/java
```

Linux and Windows layouts are unchanged. Verified end-to-end on macOS ARM64:
resolve, install, `java -version` reporting `Temurin-26.0.2+10`, and
`runx which java` resolving into `Contents/Home/bin`.

### The Java release cache now persists

`java-release-cache.json` is written into `RUNX_HOME`, which does not exist on
a first run, and `fs::write` does not create parent directories. Every `java`
resolve printed

```
Warning: failed to update Java release cache: No such file or directory (os error 2)
```

and then re-fetched the Adoptium metadata on the next run.

### Reinstalling a runtime no longer blanks its cache entry

`commit_runtime` deleted the destination tree before renaming the new one into
place, so the canonical runtime path stayed absent for as long as a recursive
delete of a multi-hundred-megabyte tree takes. A concurrent `runx` checking the
cache in that window found no runtime and started a redundant download, or
failed outright under `--offline`.

The previous tree is now renamed aside instead, and restored if the final
rename fails, so a late error cannot leave you with no runtime at all.

This narrows the window to a single rename; it does not remove it. POSIX has no
portable atomic directory swap (`RENAME_EXCHANGE` is Linux-only). Concurrent
reinstalls of the *same* version remain wasteful but correct.

### Smaller fixes

- A project declaring several JavaScript package managers can no longer panic
  in the warning path; an unrecognized manager degrades to a generic
  description.

## Security

Six advisories cleared, all patch-level, no manifest changes and no
semver-incompatible bumps:

| Advisory | Crate | Fixed in |
| :-- | :-- | :-- |
| RUSTSEC-2026-0650 | `serde_json` | 1.0.157 |
| RUSTSEC-2026-0649 | `serde_json` | 1.0.157 |
| RUSTSEC-2026-0659 | `serde_json` | 1.0.156 |
| RUSTSEC-2026-0592 | `url` | 2.5.9 |
| RUSTSEC-2026-0486 | `rustix` (unsound) | 1.1.6 |
| yanked crate | `pin-project-lite` | 0.2.19 |

These had failed every Audit workflow run since #50. `cargo audit` now reports
no vulnerabilities.

Supply-chain hardening:

- Release binaries are built with `--locked`, so published and signed artifacts
  come from exactly the audited `Cargo.lock`. CI also runs clippy, test, build,
  and coverage with `--locked`; without it cargo silently updated the lockfile
  and the committed one was never actually verified.
- `ci.yml` declares `permissions: contents: read` rather than inheriting the
  repository default.
- The registry-freshness workflow gained least-privilege permissions and a
  20-minute timeout.

### HTTPS-to-cleartext redirect downgrades are refused

Every production URL runx builds is a hardcoded `https://` constant, but
nothing stopped a server — or anyone controlling DNS or a proxy — from
answering one with a `3xx` redirect to `http://`. `ureq` follows up to five
redirects and had `https_only` unset, so a release index or runtime archive
could be fetched in cleartext.

Checksum and Sigstore verification would still have rejected tampered bytes;
this stops the cleartext fetch from happening at all. `https://` traffic now
goes through an `https_only` agent, which `ureq` enforces per redirect hop, so
a downgrade is refused mid-chain. The permissive agent remains only for the
in-crate tests that serve fixtures from a loopback listener. No environment
variable can re-enable a downgrade.

No other security guarantee was weakened. Archive containment, checksum and
Sigstore verification, `GITHUB_TOKEN` host scoping, and the `resolve_runtime`
validation chokepoint are unchanged.

## Added

- A CI job checking the crate against its declared MSRV (`rust-version =
  "1.88"`). Nothing verified it before, so a stable-only feature could have
  shipped a manifest that misstated the minimum toolchain to crates.io and
  `cargo-binstall` consumers.
- Regression tests for the macOS Java layout, runtime reinstall, Node
  pre-release filtering, and SUID/SGID stripping on the tar extraction path
  (the zip path was already covered).

## Changed

`benchmarks/registry-freshness.sh` now authenticates its Bun and Python
ground-truth lookups and filters Node's index to stable three-part versions.
The workflow had failed every run since #18 for two unrelated reasons:

1. The GitHub API returns 403 once a shared CI runner IP exhausts the 60
   requests/hour unauthenticated budget.
2. Node lists pre-releases (`v27.0.0-alpha.0.5.0`) ahead of stable releases, so
   the ground truth was compared against a version runx is correct never to
   resolve to.

runx's resolution was correct in the second case; the benchmark was wrong.

## Verified

Every runtime resolved, installed, and executed on macOS ARM64:

| Runtime | Version | Result |
| :-- | :-- | :-- |
| node | 26.15.1 | `v26.15.1` |
| python | 3.15.3 | `Python 3.15.3` |
| bun | 1.5.0 | `1.5.0` |
| go | 1.27.5 | `go1.26.4 darwin/arm64` |
| deno | 2.9.10 | `typescript 6.0.3` |
| java | 26.0.2 | `Temurin-26.0.2+10` |

CI covers Linux x86_64, macOS, and Windows x86_64. Linux ARM64 and Windows
ARM64 are built and released but not exercised by an automated install test.

Startup, measured with hyperfine over 100 warm runs on an M-series Mac:
`runx --version` 1.9 ms ± 0.4, `runx list` 2.0 ms ± 0.3. Warm-cache
`runx <key>` is 17.7 ms against 10.8 ms for invoking the node binary directly.
`RUNX_TIMINGS=1` reports ~0.32 ms of pre-child work, consistent with the
~0.25 ms documented in `docs/benchmarks.md`. These are one-machine numbers, not
a guarantee.

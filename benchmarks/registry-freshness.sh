#!/usr/bin/env bash
# Registry freshness: runx resolves ranges directly from each vendor's own
# release index, with only a 6-hour local cache (registry.rs INDEX_TTL_SECS) —
# no third-party sync service in between. This script keeps that claim
# falsifiable:
#
#   1. fetch the latest version from the vendor's canonical source (curl,
#      parsed independently with python3, filtered to stable three-part X.Y.Z)
#   2. let runx resolve a fresh "*" range in an isolated RUNX_HOME, with a
#      fake runtime planted at the expected version — resolution is
#      exercised end-to-end (index fetch -> best_match -> lockfile) with no
#      downloads when the claim holds
#   3. compare the runx.lock pin against the ground truth
#
# A mismatch fails the script (exit 1). Runtimes whose vendor source cannot
# be scripted on this platform are skipped with a message, never faked.
#
# Usage: benchmarks/registry-freshness.sh [path-to-runx-binary | --test]
# Writes benchmarks/registry-results.json (also uploaded as a CI artifact).
set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

# Fast-path for self-test against fixtures
if [ "${1:-}" = "--test" ]; then
    exec "$SCRIPT_DIR/test-registry-freshness.sh"
fi

# Run fixture validation before live vendor index checks
"$SCRIPT_DIR/test-registry-freshness.sh"

# Anchored to the invocation cwd (repo root in CI), because cd below would
# otherwise make the relative target/release/runx unresolvable.
RUNX_BIN="${1:-${RUNX_BIN:-runx}}"
case "$RUNX_BIN" in
    /*) : ;;
    */*) RUNX_BIN="$(pwd)/$RUNX_BIN" ;;
esac

cd "$SCRIPT_DIR"

# ponytail: keeping this file's table in sync with the README is manual.
# When the results change, update the "Latest verified run" table in
# README.md (Registry freshness section) in the same commit.
RESULTS="registry-results.json"

command -v curl >/dev/null 2>&1 || { echo "error: curl is required" >&2; exit 1; }
command -v python3 >/dev/null 2>&1 || { echo "error: python3 is required for parsing" >&2; exit 1; }
command -v "$RUNX_BIN" >/dev/null 2>&1 || {
    echo "error: runx binary not found at '$RUNX_BIN' (pass its path as \$1)" >&2
    exit 1
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# Python asset platform (matches runtime.rs::python_platform).
python_platform() {
    case "$(uname -s)/$(uname -m)" in
        Linux/x86_64) echo "x86_64-unknown-linux-gnu" ;;
        Linux/aarch64) echo "aarch64-unknown-linux-gnu" ;;
        Darwin/x86_64) echo "x86_64-apple-darwin" ;;
        Darwin/arm64) echo "aarch64-apple-darwin" ;;
        *) echo "" ;;
    esac
}

# api.github.com rate-limits unauthenticated requests to 60/hour per IP, and
# shared CI runner IPs exhaust that budget, so the vendor fetch returns 403.
# Authenticate when a token is available; stay anonymous locally without one.
gh_curl() {
    if [ -n "${GITHUB_TOKEN:-}" ]; then
        curl -fsSL --retry 3 --retry-all-errors --retry-delay 2 --max-time 60 \
            -H "Authorization: Bearer $GITHUB_TOKEN" "$@"
    else
        curl -fsSL --retry 3 --retry-all-errors --retry-delay 2 --max-time 60 "$@"
    fi
}

# Ground truth: newest release the vendor advertises (both raw latest and stable X.Y.Z).
# Output is tab-separated: <raw_latest>\t<stable_latest>
latest_node() {
    curl -fsSL --retry 3 --retry-all-errors --retry-delay 2 --max-time 60 https://nodejs.org/dist/index.json | python3 -c '
import json, re, sys
data = json.load(sys.stdin)
if not data:
    raise SystemExit("empty node index")
raw = data[0].get("version", "").lstrip("vV")
best = None
for r in data:
    v = r.get("version", "").lstrip("vV")
    m = re.match(r"^(\d+)\.(\d+)\.(\d+)$", v)
    if m:
        t = tuple(int(m.group(i)) for i in (1, 2, 3))
        best = max(best or t, t)
if best is None:
    raise SystemExit("no stable node X.Y.Z version found")
stable = ".".join(str(p) for p in best)
print(f"{raw}\t{stable}")'
}

latest_go() {
    curl -fsSL --retry 3 --retry-all-errors --retry-delay 2 --max-time 60 "https://go.dev/dl/?mode=json&include=all" | python3 -c '
import json, re, sys
data = json.load(sys.stdin)
if not data:
    raise SystemExit("empty go index")
raw = data[0].get("version", "").lstrip("go")
best = None
for r in data:
    if not r.get("stable"):
        continue
    v = r.get("version", "").lstrip("go")
    m = re.match(r"^(\d+)\.(\d+)\.(\d+)$", v)
    if m:
        t = tuple(int(m.group(i)) for i in (1, 2, 3))
        best = max(best or t, t)
if best is None:
    raise SystemExit("no stable go X.Y.Z version found")
stable = ".".join(str(p) for p in best)
print(f"{raw}\t{stable}")'
}

latest_bun() {
    gh_curl "https://api.github.com/repos/oven-sh/bun/releases?per_page=100" | python3 -c '
import json, re, sys
data = json.load(sys.stdin)
if not data:
    raise SystemExit("empty bun releases")
raw = data[0].get("tag_name", "").replace("bun-v", "").lstrip("v")
best = None
for r in data:
    m = re.match(r"^bun-v(\d+)\.(\d+)\.(\d+)$", r.get("tag_name", ""))
    if m:
        t = tuple(int(m.group(i)) for i in (1, 2, 3))
        best = max(best or t, t)
if best is None:
    raise SystemExit("no stable bun-vX.Y.Z tag found")
stable = ".".join(str(p) for p in best)
print(f"{raw}\t{stable}")'
}

latest_python() {
    local plat
    plat="$(python_platform)"
    if [ -z "$plat" ]; then
        echo "skip: python-build-standalone asset names are platform-specific and $(uname -s)/$(uname -m) is not mapped" >&2
        return 2
    fi
    gh_curl "https://api.github.com/repos/astral-sh/python-build-standalone/releases?per_page=10" | python3 -c '
import json, re, sys
plat = sys.argv[1]
data = json.load(sys.stdin)
pat = re.compile(r"^cpython-(\d+)\.(\d+)\.(\d+)\+.*" + re.escape(plat) + r".*install_only\.tar\.gz$")
raw_pat = re.compile(r"^cpython-([^+]+)\+.*" + re.escape(plat) + r".*install_only\.tar\.gz$")
raw = None
best = None
for r in data:
    for a in r.get("assets", []):
        name = a.get("name", "")
        if raw is None:
            rm = raw_pat.match(name)
            if rm:
                raw = rm.group(1)
        m = pat.match(name)
        if m:
            t = tuple(int(m.group(i)) for i in (1, 2, 3))
            best = max(best or t, t)
if best is None:
    raise SystemExit(f"no install_only cpython asset for {plat}")
stable = ".".join(str(p) for p in best)
print(f"{raw or stable}\t{stable}")' "$plat"
}

# One runtime: ground truth vs runx resolution. Records JSON line to $res.
check() {
    local tool="$1" ground="" resolved="" status="fail" source=""
    local ground_out raw_vendor="" stable_vendor=""
    ground_out="$(latest_$tool 2>&1)" || {
        if [ "$?" -eq 2 ]; then status="skip"; ground=""; else
            echo "  $tool: FAILED to fetch ground truth: $(printf '%s' "$ground_out" | head -1)" >&2
        fi
        printf '%s\t%s\t%s\t%s\n' "$tool" "$status" "$ground" "$resolved" >> "$res"
        echo "$tool: $status"
        return 0
    }
    raw_vendor="$(printf '%s' "$ground_out" | cut -f1)"
    stable_vendor="$(printf '%s' "$ground_out" | cut -f2)"
    [ -n "$stable_vendor" ] || stable_vendor="$raw_vendor"
    ground="$stable_vendor"

    # Vendor index fetches can hit transient network failures (runx's fetch
    # itself has no retry); retry the resolution a few times before failing.
    local attempt
    for attempt in 1 2 3; do
        local proj="$work/proj-$tool-$attempt" cache="$work/cache-$tool-$attempt"
        mkdir -p "$proj" "$cache/runtimes/$tool/$ground/bin"
        printf '#!/bin/sh\nexit 0\n' > "$cache/runtimes/$tool/$ground/bin/$tool"
        chmod +x "$cache/runtimes/$tool/$ground/bin/$tool"
        printf '[runtimes]\n%s = "*"\n\n[run]\nbench = "echo x"\n' "$tool" > "$proj/runx.toml"

        (cd "$proj" && RUNX_HOME="$cache" "$RUNX_BIN" lock >/dev/null 2>&1) &
        pid=$!
        # macOS has no `timeout`; wait up to 90s, then kill. Python's index
        # (10 pages of python-build-standalone releases) is ~150MB cold, so a
        # slow network legitimately exceeds this on the first attempt.
        ok=0
        for _ in $(seq 1 90); do
            if ! kill -0 "$pid" 2>/dev/null; then ok=1; break; fi
            sleep 1
        done
        [ "$ok" -eq 1 ] || kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true

        if [ -f "$proj/runx.lock" ]; then
            resolved="$(grep -A2 "^\[runtimes\.$tool\]" "$proj/runx.lock" | grep '^version' | cut -d'"' -f2)"
            break
        fi
        resolved=""
    done

    if [ "$resolved" = "$ground" ]; then
        status="pass"
        if [ -n "$raw_vendor" ] && [ "$raw_vendor" != "$ground" ]; then
            echo "$tool: pass (vendor stable: ${ground:-n/a}, raw: ${raw_vendor}, runx resolved: ${resolved:-n/a})"
        else
            echo "$tool: pass (vendor latest: ${ground:-n/a}, runx resolved: ${resolved:-n/a})"
        fi
    else
        status="fail"
        echo "$tool: fail (vendor raw: ${raw_vendor:-n/a}, vendor stable: ${ground:-n/a}, runx resolved: ${resolved:-n/a})"
    fi
    printf '%s\t%s\t%s\t%s\n' "$tool" "$status" "$ground" "$resolved" >> "$res"
}

res="$work/results"
: > "$res"
echo "Checking registry freshness against vendor indexes..."
check node
check go
check bun
check python

# Collate results.json and derive the exit code.
status="pass"
{
    echo "{"
    first=1
    while IFS=$'\t' read -r tool st ground resolved; do
        [ "$first" -eq 0 ] && echo ","
        first=0
        printf '  "%s": {"status": "%s", "vendor_latest": "%s", "runx_resolved": "%s"}' \
            "$tool" "$st" "${ground:-}" "${resolved:-}"
        [ "$st" != "pass" ] && [ "$st" != "skip" ] && status="fail"
    done < "$res"
    echo
    echo "}"
} > "$RESULTS"

echo
echo "Results written to benchmarks/registry-results.json"
[ "$status" = "pass" ] || { echo "registry freshness check FAILED" >&2; exit 1; }
echo "registry freshness check passed"

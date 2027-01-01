//! Release index lookups: what versions of a runtime actually exist upstream.
//!
//! Needed to resolve a *range* the way nvm, volta and mise do — to the newest
//! release that satisfies it. Resolving `>=20` to `20.0.0` (the old behaviour)
//! hands the user a runtime with a year of known CVEs.
//!
//! # Cost control
//!
//! Enumerating releases costs a network request, so it is avoided wherever
//! possible:
//!
//! * An **exact pin** (`20.11.0`, the overwhelmingly common case) never reaches
//!   this module. Resolution stays offline and instant.
//! * Results are cached on disk for [`INDEX_TTL_SECS`], so repeated runs in a
//!   day cost nothing.
//! * A lookup failure is **not fatal**. Callers fall back to the lowest
//!   satisfying version, so an offline or air-gapped machine keeps working
//!   rather than being unable to resolve a range at all.

use crate::cache;
use crate::error::UserError;
use crate::version::Version;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// How long a cached release index stays fresh (6 hours).
///
/// Shorter than the 24h asset cache: a stale list here means silently *not*
/// picking up a release that already exists, which is the whole point of
/// latest-matching resolution.
pub const INDEX_TTL_SECS: u64 = 6 * 60 * 60;

/// Node publishes a complete release index as a single small JSON document.
const NODE_INDEX_URL: &str = "https://nodejs.org/dist/index.json";

/// Number of python-build-standalone release pages to scan when enumerating
/// versions. Ten pages of ten releases covers well over a year of releases.
const PYTHON_PAGES: u32 = 10;

/// Go publishes every stable release, with digests, in one JSON document.
///
/// `include=all` is required: without it go.dev only lists the latest couple
/// of minor versions, so an older `go.mod` directive (e.g. `go 1.22`) would
/// resolve to nothing.
pub const GO_INDEX_URL: &str = "https://go.dev/dl/?mode=json&include=all";

/// How many pages of Bun releases to scan. `per_page=100` and a page that
/// comes back empty stops the scan, so this is a generous ceiling rather than
/// a fixed cost.
const BUN_PAGES: u32 = 5;

/// How many pages of Deno releases to scan, mirroring [`BUN_PAGES`].
const DENO_PAGES: u32 = 5;

/// On-disk cache envelope.
#[derive(Debug, Deserialize, serde::Serialize)]
struct CachedIndex {
    fetched_at_secs: u64,
    versions: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct NodeRelease {
    version: String,
}

#[derive(Debug, Deserialize)]
struct PythonRelease {
    #[serde(default)]
    assets: Vec<PythonAssetName>,
}

#[derive(Debug, Deserialize)]
struct PythonAssetName {
    name: String,
}

/// One entry of Go's `dl/?mode=json` release index.
///
/// Shared with [`crate::runtime`], which reads the per-file digests from the
/// same document to verify Go downloads.
#[derive(Debug, Deserialize)]
pub struct GoRelease {
    pub version: String,
    pub stable: bool,
    #[serde(default)]
    pub files: Vec<GoFile>,
}

#[derive(Debug, Deserialize)]
pub struct GoFile {
    pub filename: String,
    #[serde(default)]
    pub sha256: String,
}

#[derive(Debug, Deserialize)]
struct BunRelease {
    tag_name: String,
}

/// One entry of the GitHub Releases API for Deno (`denoland/deno`).
#[derive(Debug, Deserialize)]
struct DenoRelease {
    tag_name: String,
}

/// Adoptium's `/v3/info/release_names` response.
#[derive(Debug, Default, Deserialize)]
struct AdoptiumReleaseNames {
    #[serde(default)]
    releases: Vec<String>,
}

/// How a version *range* is turned into a concrete release.
///
/// Exact pins are unaffected by this setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Resolution {
    /// Newest release satisfying the range — what nvm, volta and mise do, and
    /// the default. Resolving `>=20` to `20.0.0` would hand the user a runtime
    /// with a year of known CVEs.
    #[default]
    Latest,
    /// Lowest release satisfying the range. Fully offline and time-independent,
    /// which is why it remains available as a strict mode.
    Minimum,
}

impl Resolution {
    /// Read the mode from `RUNX_RESOLUTION`.
    ///
    /// An unrecognised value falls back to the default rather than failing: a
    /// typo in an environment variable should not make runx unusable.
    pub fn from_env() -> Self {
        match std::env::var("RUNX_RESOLUTION") {
            Ok(value) => Self::parse(&value).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    /// Parse a mode name, case-insensitively.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "latest" => Some(Self::Latest),
            "minimum" | "min" | "lowest" => Some(Self::Minimum),
            _ => None,
        }
    }
}

/// The outcome of resolving one requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    /// The concrete `MAJOR.MINOR.PATCH` version to install.
    pub version: String,
    /// True when the requirement was a range rather than an exact pin.
    pub was_range: bool,
    /// Set when resolution did not go as intended, e.g. the release list could
    /// not be fetched and a lower bound was used instead.
    pub note: Option<String>,
}

/// Pick a concrete version for `requirement`.
///
/// Pure policy, separated from the network so it can be tested exhaustively:
/// `available` is `None` when no release list could be obtained.
///
/// Falling back to the lowest satisfying version on a failed lookup is
/// deliberate. An offline or air-gapped machine, or a GitHub API rate limit,
/// should degrade to the old behaviour with a warning rather than refuse to
/// resolve a range at all.
pub fn choose_version(
    requirement: &str,
    mode: Resolution,
    available: Option<&[Version]>,
) -> Result<Chosen> {
    let req = crate::version::Req::parse(requirement).ok_or_else(|| {
        anyhow::anyhow!(
            "`{requirement}` is not a recognised version or range \
             (aliases like `lts/*` are not supported)"
        )
    })?;

    // An exact pin needs no release list, so this path stays offline.
    if req.exact {
        let version = req
            .minimum()
            .ok_or_else(|| anyhow::anyhow!("Could not determine a version from `{requirement}`"))?;
        return Ok(Chosen {
            version: version.to_three_parts(),
            was_range: false,
            note: None,
        });
    }

    let minimum = req.minimum();

    if mode == Resolution::Minimum {
        let version = minimum.ok_or_else(|| {
            anyhow::anyhow!(
                "`{requirement}` has no lowest satisfying version; \
                 use the default `latest` resolution to pick from published releases"
            )
        })?;
        return Ok(Chosen {
            version: version.to_three_parts(),
            was_range: true,
            note: None,
        });
    }

    match available {
        Some(versions) => match req.best_match(versions) {
            Some(best) => Ok(Chosen {
                version: best.to_three_parts(),
                was_range: true,
                note: None,
            }),
            // The list was fetched but nothing in it satisfies the range.
            None => Err(anyhow::anyhow!(
                "No published release satisfies `{requirement}`"
            )),
        },
        None => {
            let version = minimum.ok_or_else(|| {
                anyhow::anyhow!(
                    "Could not fetch the release list, and `{requirement}` has no \
                     lowest satisfying version to fall back to"
                )
            })?;

            // An open-ended requirement such as `*` or `>=0` has a nominal floor
            // of 0.0.0, which no runtime publishes. Falling back to it would
            // produce a baffling 404 rather than an explanation.
            if version.to_three_parts() == "0.0.0" {
                anyhow::bail!(
                    "Could not fetch the release list, and `{requirement}` is too \
                     open-ended to resolve offline. Pin a version or a bounded \
                     range (e.g. `^20`)."
                );
            }

            Ok(Chosen {
                version: version.to_three_parts(),
                was_range: true,
                note: Some(format!(
                    "could not fetch the release list; using the lowest version \
                     satisfying `{requirement}`"
                )),
            })
        }
    }
}

/// Resolve `requirement` for `tool`, fetching the release list when needed.
pub fn resolve_requirement(tool: &str, requirement: &str, mode: Resolution) -> Result<Chosen> {
    // Avoid the network entirely for exact pins and for strict mode.
    if mode == Resolution::Minimum || is_exact(requirement) {
        return choose_version(requirement, mode, None);
    }

    // A range normally degrades to its lowest bound when the release list
    // cannot be fetched. Under --offline that degradation would silently
    // install an older runtime than "newest satisfying" promises, so it is
    // refused instead: pin an exact version or commit runx.lock.
    if crate::flags::offline() {
        return Err(UserError::new(format!(
            "--offline was given but `{requirement}` is a range: choosing a \
             version from it needs the {tool} release list.\n\
             Hint: pin an exact version in runx.toml, commit runx.lock, and \
             use `runx run <key> --locked`."
        ))
        .into());
    }

    let platform = crate::runtime::registry_platform(tool)?;
    // Route through the runtime table so a new runtime only needs a `RuntimeDef`
    // entry (plus, for python-style requirement-aware tools, a special case here).
    let Some(def) = crate::runtime::find(tool) else {
        return Err(
            UserError::new(format!("No release index available for runtime `{tool}`")).into(),
        );
    };

    // Python's release metadata is heavy (~15MB per page of release assets),
    // so its fetch is requirement-aware and stops at the first page that can
    // satisfy the range (see `python_available_versions`). The other tools'
    // indexes are small enough to fetch wholesale.
    let available = if tool == "python" {
        python_available_versions(requirement, &platform).ok()
    } else {
        def.index.and_then(|fetch| fetch().ok())
    };
    choose_version(requirement, mode, available.as_deref())
}

/// True when `requirement` pins a single version, needing no release list.
fn is_exact(requirement: &str) -> bool {
    crate::version::Req::parse(requirement).is_some_and(|req| req.exact)
}

/// Every version of `tool` available upstream, newest last.
///
/// Consults the on-disk cache first. A network failure propagates so the caller
/// can decide whether to degrade gracefully.
pub fn available_versions(tool: &str, platform: &str) -> Result<Vec<Version>> {
    let path = index_cache_path(tool, platform)?;

    if let Some(versions) = read_cache(&path, now_secs()) {
        return Ok(versions);
    }

    crate::flags::ensure_network(&format!(
        "fetch the {tool} release index (a cached or pinned version needs none)"
    ))?;

    let Some(def) = crate::runtime::find(tool) else {
        return Err(
            UserError::new(format!("No release index available for runtime `{tool}`")).into(),
        );
    };
    // Python resolution is requirement-aware and short-circuits on the first
    // satisfying page; going through this generic path would pull the full
    // ~150MB index even for a trivial range.
    let fetch = def.index.ok_or_else(|| {
        anyhow::anyhow!("python resolution is requirement-aware; not supported here")
    })?;
    let versions = fetch()?;

    write_cache(&path, &versions);
    Ok(versions)
}

/// Python's release index for a *specific requirement*, fetched lazily.
///
/// Each page of python-build-standalone release metadata is ~15MB (every
/// release carries assets for a dozen platform/build combinations), so a full
/// ten-page scan is ~150MB. Pages are newest-first and python-build-standalone
/// ships the newest patch of every maintained line in each release, so the
/// first page containing any satisfying version already contains the newest
/// satisfying version — scanning stops there and the rest of the index is
/// never downloaded. Ranges only satisfiable by older releases fall through to
/// the full scan, and only a full scan is written to the disk cache (a partial
/// list would poison later resolutions of old ranges).
///
/// ponytail: correctness of the short-circuit rests on the vendor's documented
/// release practice (every release ships every maintained line at its newest
/// patch). If that ever changes, the worst case is a satisfying-but-not-newest
/// resolution for ranges that page 1 can satisfy — never a wrong answer for a
/// range it cannot.
pub fn python_available_versions(requirement: &str, platform: &str) -> Result<Vec<Version>> {
    let path = index_cache_path("python", platform)?;
    if let Some(versions) = read_cache(&path, now_secs()) {
        return Ok(versions);
    }

    crate::flags::ensure_network(
        "fetch the python-build-standalone release index (a pinned version needs none)",
    )?;

    let req = crate::version::Req::parse(requirement)
        .ok_or_else(|| anyhow::anyhow!("`{requirement}` is not a recognised version or range"))?;

    let base =
        "https://api.github.com/repos/astral-sh/python-build-standalone/releases?per_page=10&page="
            .to_string();
    let (versions, complete) = fetch_python_versions_from(&base, platform, &req)?;
    if complete {
        write_cache(&path, &versions);
    }
    Ok(versions)
}

/// Fetch pages from `base_url` (which must end in `page=`) until the
/// requirement is satisfiable or the index is exhausted.
///
/// Returns the versions found plus whether the scan covered every page (a
/// short-circuited scan returns `false` and must not be cached).
fn fetch_python_versions_from(
    base_url: &str,
    platform: &str,
    req: &crate::version::Req,
) -> Result<(Vec<Version>, bool)> {
    let mut found: Vec<Version> = Vec::new();

    for page in 1..=PYTHON_PAGES {
        let url = format!("{base_url}{page}");
        let body = fetch_with_retry(&url)
            .with_context(|| format!("Failed to fetch python-build-standalone releases: {url}"))?;

        let releases: Vec<PythonRelease> = serde_json::from_str(&body)
            .context("Failed to decode python-build-standalone release metadata")?;

        found.extend(collect_python_versions(&releases, platform));

        // Newest-first pages under the vendor's every-line-per-release
        // practice: the first page with a satisfying version has the newest
        // satisfying version, so the remaining pages are unnecessary.
        if found.iter().any(|version| req.matches(version)) {
            return Ok((sorted_unique(found.into_iter()), false));
        }
        if releases.is_empty() {
            break;
        }
    }

    Ok((sorted_unique(found.into_iter()), true))
}

/// GET `url` and return the body, retrying transient failures like
/// [`crate::downloader`] does: up to [`crate::http::MAX_ATTEMPTS`] attempts
/// with exponential backoff, only for errors that are retryable.
fn fetch_with_retry(url: &str) -> Result<String> {
    let mut last_error: Option<anyhow::Error> = None;

    for attempt in 0..crate::http::MAX_ATTEMPTS {
        if attempt > 0 {
            let delay = crate::http::backoff_delay(attempt - 1);
            eprintln!(
                "  Fetching {url} failed; retrying in {:.1}s (attempt {}/{})",
                delay.as_secs_f64(),
                attempt + 1,
                crate::http::MAX_ATTEMPTS
            );
            std::thread::sleep(delay);
        }

        match crate::http::get(url).call() {
            Ok(response) => {
                // `into_reader` rather than `into_string`: ureq 2.x caps
                // `into_string` at a hardcoded 10 MiB, and a single
                // python-build-standalone page (ten releases with every asset)
                // is ~18 MiB — the fetch could never succeed otherwise.
                let mut body = String::new();
                match response.into_reader().read_to_string(&mut body) {
                    Ok(_) => return Ok(body),
                    Err(err) => {
                        // A body cut short mid-transfer is worth another attempt.
                        last_error = Some(err.into());
                    }
                }
            }
            Err(err) => {
                let retryable = crate::http::is_retryable(&err);
                last_error = Some(err.into());
                if !retryable {
                    break;
                }
            }
        }
    }

    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("Request to {url} failed")))
}

/// Path of the cached index for `tool`.
///
/// Python asset availability varies by platform (a version may be published for
/// linux before macOS), so the platform is part of the key. Node ships every
/// platform in one release, but keying uniformly keeps the layout simple.
fn index_cache_path(tool: &str, platform: &str) -> Result<PathBuf> {
    Ok(cache::runx_home()?
        .join("registry")
        .join(format!("{tool}-{platform}.json")))
}

pub fn fetch_node_versions() -> Result<Vec<Version>> {
    let body = crate::http::get(NODE_INDEX_URL)
        .call()
        .with_context(|| format!("Failed to fetch the Node release index from {NODE_INDEX_URL}"))?
        .into_string()
        .context("Failed to read the Node release index")?;

    Ok(parse_node_index(&body))
}

/// Extract versions from Node's `index.json`.
///
/// Unparseable entries are skipped rather than failing the whole lookup: one odd
/// record should not make every range unresolvable.
fn parse_node_index(body: &str) -> Vec<Version> {
    let releases: Vec<NodeRelease> = match serde_json::from_str(body) {
        Ok(releases) => releases,
        Err(_) => return Vec::new(),
    };

    sorted_unique(
        releases
            .iter()
            .filter_map(|release| Version::parse(release.version.trim_start_matches(['v', 'V']))),
    )
}

/// Pull versions out of python-build-standalone asset names.
///
/// Only `install_only` archives for `platform` count: those are the builds runx
/// installs, and a version present for another platform or build flavour would
/// resolve to a download that does not exist.
fn collect_python_versions(releases: &[PythonRelease], platform: &str) -> Vec<Version> {
    let mut versions = Vec::new();
    for release in releases {
        for asset in &release.assets {
            let name = &asset.name;
            if !name.contains(platform)
                || !name.contains("install_only")
                || !name.ends_with(".tar.gz")
            {
                continue;
            }
            if let Some(version) = python_version_from_asset(name) {
                versions.push(version);
            }
        }
    }
    versions
}

/// `cpython-3.11.7+20240107-x86_64-...` -> `3.11.7`
fn python_version_from_asset(name: &str) -> Option<Version> {
    let rest = name.strip_prefix("cpython-")?;
    let version = rest.split(['+', '-']).next()?;
    Version::parse(version)
}

/// Pull versions out of Bun's GitHub release tags (`bun-v1.3.14`).
///
/// Bun publishes every supported platform for every release, so the platform
/// does not need to filter the list. Canary and pre-release tags
/// (`bun-v1.3.14-canary.x`) fail to parse as versions and are skipped.
pub fn fetch_bun_versions() -> Result<Vec<Version>> {
    let mut found: Vec<Version> = Vec::new();

    for page in 1..=BUN_PAGES {
        let url =
            format!("https://api.github.com/repos/oven-sh/bun/releases?per_page=100&page={page}");
        let body = crate::http::get(&url)
            .call()
            .with_context(|| format!("Failed to fetch Bun releases: {url}"))?
            .into_string()
            .context("Failed to read Bun release metadata")?;

        let releases: Vec<BunRelease> =
            serde_json::from_str(&body).context("Failed to decode Bun release metadata")?;
        if releases.is_empty() {
            break;
        }

        for release in releases {
            if let Some(version) = version_from_bun_tag(&release.tag_name) {
                found.push(version);
            }
        }
    }

    Ok(sorted_unique(found.into_iter()))
}

/// Pull versions out of Deno's GitHub release tags (`v2.9.6`).
///
/// Deno publishes every supported platform for every release, so the platform
/// does not need to filter the list. RC and canary tags fail to parse as
/// exact three-part versions and are skipped.
pub fn fetch_deno_versions() -> Result<Vec<Version>> {
    let mut found: Vec<Version> = Vec::new();

    for page in 1..=DENO_PAGES {
        let url =
            format!("https://api.github.com/repos/denoland/deno/releases?per_page=100&page={page}");
        let body = crate::http::get(&url)
            .call()
            .with_context(|| format!("Failed to fetch Deno releases: {url}"))?
            .into_string()
            .context("Failed to read Deno release metadata")?;

        let releases: Vec<DenoRelease> =
            serde_json::from_str(&body).context("Failed to decode Deno release metadata")?;
        if releases.is_empty() {
            break;
        }

        for release in releases {
            if let Some(version) = version_from_deno_tag(&release.tag_name) {
                found.push(version);
            }
        }
    }

    Ok(sorted_unique(found.into_iter()))
}

/// `bun-v1.3.14` -> `1.3.14`; `None` for canary, pre-release and malformed tags.
fn version_from_bun_tag(tag: &str) -> Option<Version> {
    let version = tag.strip_prefix("bun-v")?;
    Version::parse(version).filter(|parsed| parsed.to_three_parts() == version)
}

/// `v2.9.6` -> `2.9.6`; `None` for rc and canary tags (`v2.0.0-rc.4`,
/// `v2.9.6-canary.0`) and malformed tags.
fn version_from_deno_tag(tag: &str) -> Option<Version> {
    let version = tag.strip_prefix('v')?;
    Version::parse(version).filter(|parsed| parsed.to_three_parts() == version)
}

/// Pull versions out of Go's `dl/?mode=json` release index.
///
/// Only plain `goMAJOR.MINOR.PATCH` stable releases count: pre-releases
/// (`go1.27rc1`) and the two-part aliases Go lists alongside full releases
/// (`go1.25`) are not installable downloads runx resolves to.
/// Fetch stable Eclipse Temurin JDK versions for range resolution.
///
/// The release list is small (one JSON array), but Java 8 and some update
/// builds use names that do not fit runx's `MAJOR.MINOR.PATCH` model; those
/// are skipped, matching [`crate::runtime::java_platform`]'s Java 9+ scope.
pub fn fetch_java_versions() -> Result<Vec<Version>> {
    let (os, arch) = crate::runtime::java_release_platform()?;
    let url = format!(
        "https://api.adoptium.net/v3/info/release_names\
         ?architecture={arch}&image_type=jdk&jvm_impl=hotspot&os={os}\
         &project=jdk&release_type=ga&vendor=eclipse&version=%5B9%2C%29"
    );
    let body = fetch_with_retry(&url)?;
    Ok(parse_java_release_names(&body))
}

/// Parse Adoptium release names (`jdk-21.0.5+11`) into three-part versions.
fn parse_java_release_names(body: &str) -> Vec<Version> {
    let names: AdoptiumReleaseNames = serde_json::from_str(body).unwrap_or_default();
    sorted_unique(
        names
            .releases
            .iter()
            .filter_map(|name| java_version_from_release_name(name)),
    )
}

fn java_version_from_release_name(name: &str) -> Option<Version> {
    let rest = name.strip_prefix("jdk-")?;
    let (version, _build) = rest.split_once('+')?;
    if version.split('.').count() != 3 {
        return None;
    }
    Version::parse(version)
}

pub fn fetch_go_versions() -> Result<Vec<Version>> {
    let body = crate::http::get(GO_INDEX_URL)
        .call()
        .with_context(|| format!("Failed to fetch the Go release index from {GO_INDEX_URL}"))?
        .into_string()
        .context("Failed to read the Go release index")?;

    let releases: Vec<GoRelease> =
        serde_json::from_str(&body).context("Failed to decode the Go release index")?;

    Ok(go_versions_from_index(&releases))
}

/// Extract the stable, full `MAJOR.MINOR.PATCH` versions from a parsed index.
fn go_versions_from_index(releases: &[GoRelease]) -> Vec<Version> {
    sorted_unique(releases.iter().filter_map(|release| {
        if !release.stable {
            return None;
        }
        let version = release.version.strip_prefix("go")?;
        Version::parse(version).filter(|parsed| parsed.to_three_parts() == version)
    }))
}

/// Sort ascending and drop duplicates.
fn sorted_unique(versions: impl Iterator<Item = Version>) -> Vec<Version> {
    let unique: BTreeSet<Version> = versions.collect();
    unique.into_iter().collect()
}

/// Read a still-fresh cached index.
fn read_cache(path: &Path, now: u64) -> Option<Vec<Version>> {
    let raw = fs::read_to_string(path).ok()?;
    let cached: CachedIndex = serde_json::from_str(&raw).ok()?;

    if now.saturating_sub(cached.fetched_at_secs) >= INDEX_TTL_SECS {
        return None;
    }

    let versions: Vec<Version> = cached
        .versions
        .iter()
        .filter_map(|raw| Version::parse(raw))
        .collect();

    // An entry that parsed to nothing is treated as a miss rather than as
    // "no versions exist", which would make every range unresolvable.
    (!versions.is_empty()).then_some(versions)
}

/// Persist an index. Failures are non-fatal: the cache is an optimisation.
fn write_cache(path: &Path, versions: &[Version]) {
    let payload = CachedIndex {
        fetched_at_secs: now_secs(),
        versions: versions.iter().map(Version::to_string).collect(),
    };

    let Ok(serialized) = serde_json::to_string(&payload) else {
        return;
    };
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let _ = fs::write(path, serialized);
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    fn v(raw: &str) -> Version {
        Version::parse(raw).expect("valid version")
    }

    // ── Node index parsing ───────────────────────────────────────────────────

    #[test]
    fn parses_node_index_and_sorts_ascending() {
        let body = r#"[
            {"version":"v22.1.0","lts":false},
            {"version":"v20.11.0","lts":"Iron"},
            {"version":"v18.20.3","lts":"Hydrogen"}
        ]"#;

        let versions = parse_node_index(body);
        assert_eq!(versions, vec![v("18.20.3"), v("20.11.0"), v("22.1.0")]);
    }

    #[test]
    fn node_index_skips_unparseable_entries() {
        let body = r#"[
            {"version":"v20.11.0"},
            {"version":"nightly"},
            {"version":"v22.1.0"}
        ]"#;

        let versions = parse_node_index(body);
        assert_eq!(
            versions,
            vec![v("20.11.0"), v("22.1.0")],
            "one bad record must not discard the rest"
        );
    }

    /// Node publishes pre-releases at the head of `index.json`
    /// (`v27.0.0-alpha.0.5.0`). They are not installable stable downloads, so
    /// resolution must skip them and pick the newest three-part release.
    #[test]
    fn node_index_skips_prereleases() {
        let body = r#"[
            {"version":"v27.0.0-alpha.0.5.0"},
            {"version":"v27.0.0-alpha.0.4.0"},
            {"version":"v26.15.1"},
            {"version":"v26.15.0-rc.1"}
        ]"#;

        let versions = parse_node_index(body);
        assert_eq!(
            versions,
            vec![v("26.15.1")],
            "alpha and rc tags must not be resolvable targets"
        );
    }

    #[test]
    fn node_index_handles_garbage_without_panicking() {
        assert!(parse_node_index("<html>503</html>").is_empty());
        assert!(parse_node_index("").is_empty());
    }

    /// Node's index contains very old 0.x releases; ordering must stay numeric.
    #[test]
    fn node_index_orders_numerically_not_lexicographically() {
        let body = r#"[{"version":"v0.10.48"},{"version":"v9.11.2"},{"version":"v10.0.0"}]"#;
        let versions = parse_node_index(body);
        assert_eq!(versions, vec![v("0.10.48"), v("9.11.2"), v("10.0.0")]);
    }

    // ── Python asset parsing ─────────────────────────────────────────────────

    #[test]
    fn extracts_python_version_from_asset_name() {
        assert_eq!(
            python_version_from_asset(
                "cpython-3.11.7+20240107-x86_64-unknown-linux-gnu-install_only.tar.gz"
            ),
            Some(v("3.11.7"))
        );
    }

    #[test]
    fn ignores_non_cpython_asset_names() {
        assert_eq!(python_version_from_asset("README.md"), None);
        assert_eq!(python_version_from_asset("cpython-nightly+x.tar.gz"), None);
    }

    #[test]
    fn collects_only_matching_platform_and_install_only_builds() {
        let json = r#"[{"assets":[
            {"name":"cpython-3.11.7+2024-x86_64-unknown-linux-gnu-install_only.tar.gz"},
            {"name":"cpython-3.12.1+2024-x86_64-unknown-linux-gnu-install_only.tar.gz"},
            {"name":"cpython-3.13.0+2024-aarch64-apple-darwin-install_only.tar.gz"},
            {"name":"cpython-3.9.1+2024-x86_64-unknown-linux-gnu-debug-full.tar.zst"}
        ]}]"#;
        let releases: Vec<PythonRelease> = serde_json::from_str(json).expect("fixture parses");

        let versions = collect_python_versions(&releases, "x86_64-unknown-linux-gnu");
        let versions = sorted_unique(versions.into_iter());

        assert_eq!(
            versions,
            vec![v("3.11.7"), v("3.12.1")],
            "only install_only builds for the requested platform should count"
        );
    }

    #[test]
    fn deduplicates_versions_across_releases() {
        let json = r#"[
            {"assets":[{"name":"cpython-3.11.7+a-x86_64-unknown-linux-gnu-install_only.tar.gz"}]},
            {"assets":[{"name":"cpython-3.11.7+b-x86_64-unknown-linux-gnu-install_only.tar.gz"}]}
        ]"#;
        let releases: Vec<PythonRelease> = serde_json::from_str(json).expect("fixture parses");

        let versions = sorted_unique(
            collect_python_versions(&releases, "x86_64-unknown-linux-gnu").into_iter(),
        );
        assert_eq!(versions, vec![v("3.11.7")]);
    }

    // ── Requirement-aware python index fetch ─────────────────────────────────

    /// Serve `respond` (called with the request index) to each accepted
    /// connection, closing after every response so each request opens a fresh
    /// connection. Returns the base URL and a counter of accepted connections.
    fn scripted_server(
        respond: impl Fn(usize) -> (u16, &'static str) + Send + 'static,
    ) -> (String, Arc<AtomicUsize>) {
        use std::io::Write;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test listener");
        let addr = listener.local_addr().expect("addr");
        let seen = Arc::new(AtomicUsize::new(0));
        let seen_for_thread = Arc::clone(&seen);
        thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer);
                let (status, body) = respond(seen_for_thread.fetch_add(1, Ordering::SeqCst));
                let head = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
            }
        });
        (format!("http://{addr}/"), seen)
    }

    fn page(versions: &[&str]) -> &'static str {
        Box::leak(
            format!(
                "[{}]",
                versions
                    .iter()
                    .map(|version| {
                        format!(
                            "{{\"assets\":[{{\"name\":\"cpython-{version}+2024-aarch64-apple-darwin-install_only.tar.gz\"}}]}}"
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            )
            .into_boxed_str(),
        )
    }

    /// The whole point of the lazy fetch: a range page 1 can satisfy must not
    /// download the remaining ~135MB of the index.
    #[test]
    fn python_fetch_stops_at_the_first_satisfying_page() {
        let pages = [page(&["3.14.2"]), page(&["3.13.9", "3.12.5"])];
        let (base, seen) = scripted_server(move |i| (200, pages[i]));
        let req = crate::version::Req::parse(">=3.14").expect("valid range");

        let (found, complete) =
            fetch_python_versions_from(&base, "aarch64-apple-darwin", &req).expect("fetch");

        assert_eq!(found, vec![v("3.14.2")]);
        assert_eq!(
            seen.load(Ordering::SeqCst),
            1,
            "a satisfying page 1 must skip the rest of the index"
        );
        assert!(
            !complete,
            "a short-circuited scan must not be cached as complete"
        );
    }

    /// Ranges only older pages can satisfy must keep scanning, and the result
    /// must keep every version found so far, not just the satisfying ones.
    #[test]
    fn python_fetch_scans_further_pages_when_needed() {
        let pages = [
            page(&["3.14.2", "3.13.9"]),
            page(&["3.12.5"]),
            page(&["3.11.7"]),
            page(&["3.10.3"]),
            page(&["3.9.9"]),
        ];
        let (base, seen) = scripted_server(move |i| (200, pages[i]));
        let req = crate::version::Req::parse("<3.10").expect("valid range");

        let (found, complete) =
            fetch_python_versions_from(&base, "aarch64-apple-darwin", &req).expect("fetch");

        assert_eq!(
            found,
            vec![
                v("3.9.9"),
                v("3.10.3"),
                v("3.11.7"),
                v("3.12.5"),
                v("3.13.9"),
                v("3.14.2")
            ]
        );
        assert_eq!(
            seen.load(Ordering::SeqCst),
            5,
            "scan stopped at the first satisfying page"
        );
        assert!(!complete);
    }

    /// Regression test for the Phase-2 finding: a transient failure mid-scan
    /// must be retried (with backoff) rather than aborting the whole lookup.
    #[test]
    fn python_page_fetch_retries_transient_failures() {
        let (base, seen) = scripted_server(|i| {
            if i == 0 {
                (500, "boom")
            } else {
                (200, page(&["3.14.2"]))
            }
        });
        let req = crate::version::Req::parse(">=3.14").expect("valid range");

        let (found, complete) =
            fetch_python_versions_from(&base, "aarch64-apple-darwin", &req).expect("fetch");

        assert_eq!(found, vec![v("3.14.2")]);
        assert_eq!(
            seen.load(Ordering::SeqCst),
            2,
            "a 500 on the first page must be retried"
        );
        assert!(!complete);
    }

    /// Regression test for the 10 MiB ceiling in `ureq::Response::into_string`
    /// (a hardcoded constant, not configurable in ureq 2.x): a python page is
    /// ~18 MiB in production, so the body must be read unbounded. The fixture
    /// is padded past the old limit; before the `into_reader` fix this test
    /// failed with "response too big for into_string".
    #[test]
    fn python_fetch_handles_pages_bigger_than_ten_mebibytes() {
        let padded_asset = format!(
            "{{\"name\":\"cpython-3.14.2+{}-aarch64-apple-darwin-install_only.tar.gz\"}}",
            "j".repeat(11 * 1024 * 1024)
        );
        let body: &'static str = Box::leak(
            format!(
                "[{{\"assets\":[{{\"name\":\"cpython-3.14.2+2024-aarch64-apple-darwin-install_only.tar.gz\"}},{padded_asset}]}}]"
            )
            .into_boxed_str(),
        );
        let (base, _seen) = scripted_server(move |_| (200, body));
        let req = crate::version::Req::parse(">=3.14").expect("valid range");

        let (found, _complete) =
            fetch_python_versions_from(&base, "aarch64-apple-darwin", &req).expect("fetch");

        assert_eq!(found, vec![v("3.14.2")]);
    }

    // ── Bun index parsing ────────────────────────────────────────────────────

    #[test]
    fn parses_bun_release_tags() {
        assert_eq!(
            version_from_bun_tag("bun-v1.3.14").expect("stable tag parses"),
            v("1.3.14")
        );
        assert_eq!(
            version_from_bun_tag("bun-v1.0.0").expect("oldest stable parses"),
            v("1.0.0")
        );
    }

    // ── Deno index parsing ───────────────────────────────────────────────────

    /// Deno tags releases `v2.9.6` (a plain `v` prefix, unlike bun's `bun-v`).
    #[test]
    fn parses_only_three_part_temurin_release_names() {
        let body = r#"{"releases":[
            "jdk-21.0.5+11",
            "jdk-21.0.12.1+1",
            "jdk8u432-b06",
            "jdk-17.0.13+11"
        ]}"#;
        let versions = parse_java_release_names(body);
        assert_eq!(
            versions,
            vec![
                Version::parse("17.0.13").unwrap(),
                Version::parse("21.0.5").unwrap()
            ]
        );
    }

    #[test]
    fn java_release_name_parser_rejects_garbage_without_panicking() {
        for name in ["", "jdk-", "jdk-21", "jdk-21.0.5", "jdkx-21.0.5+1"] {
            assert!(java_version_from_release_name(name).is_none(), "{name}");
        }
    }

    #[test]
    fn parses_deno_release_tags() {
        assert_eq!(
            version_from_deno_tag("v2.9.6").expect("stable tag parses"),
            v("2.9.6")
        );
        assert_eq!(
            version_from_deno_tag("v1.46.3").expect("1.x line parses"),
            v("1.46.3")
        );
    }

    /// RC and canary tags must never become installable versions.
    #[test]
    fn ignores_non_stable_deno_tags() {
        for tag in [
            "v2.0.0-rc.4",
            "v2.9.6-canary.0",
            "bun-v1.3.14",
            "2.9.6",
            "v2.9",
        ] {
            assert_eq!(
                version_from_deno_tag(tag),
                None,
                "{tag} must not parse as a stable Deno version"
            );
        }
    }

    /// Canary, pre-release and unrelated tags must never become installable
    /// versions: a canary build is not what a stable range should resolve to.
    #[test]
    fn ignores_non_stable_bun_tags() {
        for tag in [
            "bun-v1.3.14-canary.123",
            "bun-v1.3.14-rc.1",
            "v1.3.14",
            "bun-v1.3",
            "nightly",
        ] {
            assert_eq!(
                version_from_bun_tag(tag),
                None,
                "{tag} must not count as a stable release"
            );
        }
    }

    #[test]
    fn bun_versions_are_deduplicated_and_sorted() {
        let releases = [
            BunRelease {
                tag_name: "bun-v1.3.14".to_string(),
            },
            BunRelease {
                tag_name: "bun-v1.3.14".to_string(),
            },
            BunRelease {
                tag_name: "bun-v1.2.0".to_string(),
            },
        ];

        let versions = sorted_unique(
            releases
                .iter()
                .filter_map(|release| version_from_bun_tag(&release.tag_name)),
        );
        assert_eq!(versions, vec![v("1.2.0"), v("1.3.14")]);
    }

    // ── Go index parsing ──────────────────────────────────────────────────────

    #[test]
    fn keeps_only_stable_full_versions_from_the_go_index() {
        let releases = vec![
            GoRelease {
                version: "go1.26.5".to_string(),
                stable: true,
                files: vec![],
            },
            GoRelease {
                version: "go1.26.5".to_string(),
                stable: true,
                files: vec![],
            },
            GoRelease {
                version: "go1.27rc1".to_string(),
                stable: false,
                files: vec![],
            },
            // The two-part alias Go lists beside the full release.
            GoRelease {
                version: "go1.25".to_string(),
                stable: true,
                files: vec![],
            },
            GoRelease {
                version: "go1.22.5".to_string(),
                stable: true,
                files: vec![],
            },
        ];

        assert_eq!(
            go_versions_from_index(&releases),
            vec![v("1.22.5"), v("1.26.5")],
            "pre-releases and two-part aliases must not be installable versions"
        );
    }

    // ── Disk cache ───────────────────────────────────────────────────────────

    #[test]
    fn cache_round_trips_within_the_ttl() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("node.json");

        write_cache(&path, &[v("20.11.0"), v("22.1.0")]);
        let loaded = read_cache(&path, now_secs()).expect("fresh cache should hit");

        assert_eq!(loaded, vec![v("20.11.0"), v("22.1.0")]);
    }

    #[test]
    fn expired_cache_is_a_miss() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("node.json");
        write_cache(&path, &[v("20.11.0")]);

        let long_after = now_secs() + INDEX_TTL_SECS + 1;
        assert!(
            read_cache(&path, long_after).is_none(),
            "a stale index must be refetched, or new releases are never seen"
        );
    }

    #[test]
    fn corrupt_or_missing_cache_is_a_miss() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("node.json");

        assert!(read_cache(&path, now_secs()).is_none(), "missing file");

        fs::write(&path, b"{not json").unwrap();
        assert!(read_cache(&path, now_secs()).is_none(), "corrupt file");
    }

    /// A cache whose entries all fail to parse must be treated as a miss, not as
    /// "this runtime has no releases".
    #[test]
    fn cache_with_no_usable_entries_is_a_miss() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("node.json");
        fs::write(
            &path,
            serde_json::to_string(&CachedIndex {
                fetched_at_secs: now_secs(),
                versions: vec!["nightly".to_string()],
            })
            .unwrap(),
        )
        .unwrap();

        assert!(read_cache(&path, now_secs()).is_none());
    }

    #[test]
    fn unknown_runtime_has_no_index() {
        assert!(available_versions("ruby", "x86_64").is_err());
    }

    // ── Resolution policy ────────────────────────────────────────────────────

    fn releases(list: &[&str]) -> Vec<Version> {
        list.iter().map(|raw| v(raw)).collect()
    }

    /// An exact pin must behave identically in both modes and never need a
    /// release list, so the common case stays offline and instant.
    #[test]
    fn exact_pins_are_unaffected_by_mode() {
        for mode in [Resolution::Latest, Resolution::Minimum] {
            let chosen = choose_version("20.11.0", mode, None).expect("exact pin resolves");
            assert_eq!(chosen.version, "20.11.0");
            assert!(!chosen.was_range);
            assert!(chosen.note.is_none());
        }
        assert!(is_exact("20.11.0"));
        assert!(is_exact("==3.11.7"));
        assert!(!is_exact(">=20"));
    }

    /// The flip: a range now resolves to the newest satisfying release, matching
    /// nvm/volta/mise, instead of the lowest.
    #[test]
    fn latest_mode_picks_the_newest_satisfying_release() {
        let available = releases(&["18.20.3", "20.11.0", "20.12.1", "22.1.0"]);

        let chosen =
            choose_version(">=20", Resolution::Latest, Some(&available)).expect("resolves");
        assert_eq!(chosen.version, "22.1.0");
        assert!(chosen.was_range);
        assert!(chosen.note.is_none(), "a clean resolution needs no note");
    }

    #[test]
    fn latest_mode_respects_upper_bounds() {
        let available = releases(&["18.20.3", "20.11.0", "20.12.1", "22.1.0"]);

        let chosen = choose_version("^20", Resolution::Latest, Some(&available)).expect("resolves");
        assert_eq!(chosen.version, "20.12.1", "^20 must not cross into 22");
    }

    #[test]
    fn minimum_mode_still_picks_the_lowest() {
        let available = releases(&["20.11.0", "22.1.0"]);

        let chosen =
            choose_version(">=20", Resolution::Minimum, Some(&available)).expect("resolves");
        assert_eq!(chosen.version, "20.0.0");
        assert!(chosen.was_range);
    }

    /// An offline machine or a rate-limited API must degrade to the old
    /// behaviour with a warning, not refuse to resolve.
    #[test]
    fn failed_lookup_falls_back_to_the_lower_bound_with_a_note() {
        let chosen = choose_version(">=3.11", Resolution::Latest, None).expect("should degrade");

        assert_eq!(chosen.version, "3.11.0");
        let note = chosen.note.as_deref().unwrap_or_default();
        assert!(
            note.contains("release list"),
            "the user must be told resolution was degraded, got: {note}"
        );
    }

    /// Ranges with no lower bound were previously unresolvable; with a real
    /// release list they now resolve correctly.
    #[test]
    fn upper_bound_only_range_resolves_against_a_release_list() {
        let available = releases(&["18.20.3", "19.9.0", "20.11.0"]);

        let chosen = choose_version("<20", Resolution::Latest, Some(&available)).expect("resolves");
        assert_eq!(
            chosen.version, "19.9.0",
            "<20 should pick the newest release below 20"
        );
    }

    /// ...but in strict mode there is genuinely no defensible answer, so it must
    /// error rather than invent one (the old code returned 20.0.0 here).
    #[test]
    fn upper_bound_only_range_errors_in_minimum_mode() {
        assert!(choose_version("<20", Resolution::Minimum, None).is_err());
    }

    #[test]
    fn errors_when_no_release_satisfies_the_range() {
        let available = releases(&["18.20.3", "20.11.0"]);
        let err = choose_version(">=24", Resolution::Latest, Some(&available))
            .expect_err("nothing satisfies >=24");
        assert!(format!("{err:#}").contains(">=24"));
    }

    #[test]
    fn unparseable_requirements_error_clearly() {
        for bad in ["lts/iron", "nightly", "", "garbage"] {
            let err =
                choose_version(bad, Resolution::Latest, None).expect_err("should not resolve");
            assert!(
                format!("{err:#}").contains("not a recognised version"),
                "unexpected message for {bad:?}"
            );
        }
    }

    #[test]
    fn alternation_picks_the_newest_across_alternatives() {
        let available = releases(&["16.0.0", "18.20.3", "20.11.0", "22.1.0"]);
        let chosen =
            choose_version("18 || >=20", Resolution::Latest, Some(&available)).expect("resolves");
        assert_eq!(chosen.version, "22.1.0");
    }

    #[test]
    fn python_style_requirements_resolve_to_latest() {
        let available = releases(&["3.10.13", "3.11.7", "3.12.1", "3.13.0"]);

        let chosen =
            choose_version(">=3.11", Resolution::Latest, Some(&available)).expect("resolves");
        assert_eq!(chosen.version, "3.13.0");

        // PEP 440 compatible-release caps the major version.
        let capped =
            choose_version("~=3.11", Resolution::Latest, Some(&available)).expect("resolves");
        assert_eq!(capped.version, "3.13.0");
    }

    // ── Mode parsing ─────────────────────────────────────────────────────────

    #[test]
    fn latest_is_the_default_mode() {
        assert_eq!(Resolution::default(), Resolution::Latest);
    }

    #[test]
    fn parses_mode_names_case_insensitively() {
        assert_eq!(Resolution::parse("latest"), Some(Resolution::Latest));
        assert_eq!(Resolution::parse("LATEST"), Some(Resolution::Latest));
        assert_eq!(Resolution::parse("minimum"), Some(Resolution::Minimum));
        assert_eq!(Resolution::parse(" min "), Some(Resolution::Minimum));
        assert_eq!(Resolution::parse("lowest"), Some(Resolution::Minimum));
    }

    /// A typo in an environment variable must not make runx unusable.
    #[test]
    fn unknown_mode_names_are_rejected_by_parse() {
        assert_eq!(Resolution::parse("newest"), None);
        assert_eq!(Resolution::parse(""), None);
    }
}

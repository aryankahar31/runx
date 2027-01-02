use crate::cache;
use crate::error::UserError;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Number of seconds a cached Python release lookup remains valid (24 hours).
const PYTHON_CACHE_TTL_SECS: u64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    TarGz,
    TarXz,
}

#[derive(Debug, Clone)]
pub struct RuntimeSpec {
    pub tool: String,
    pub version: String,
    pub url: String,
    /// URL of the checksum document used to verify the downloaded archive
    /// (Node `SHASUMS256.txt` or a python-build-standalone `.sha256` sidecar).
    ///
    /// Empty when the expected digest is carried directly in
    /// [`expected_sha256`](Self::expected_sha256) instead.
    pub checksum_url: String,
    /// The verified digest, when the publisher publishes it in the same
    /// document as the release metadata (Go's `go.dev/dl` JSON) rather than
    /// as a standalone checksum file. Takes precedence over `checksum_url`.
    pub expected_sha256: Option<String>,
    pub archive_kind: ArchiveKind,
    pub executable: String,
    pub bin_dirs: Vec<PathBuf>,
}

impl RuntimeSpec {
    /// Make `digest` the sole integrity constraint for this install.
    ///
    /// Used when a lockfile recorded the artifact's SHA-256: the recorded
    /// digest replaces the vendor's live checksum document, so verification
    /// fails unless the downloaded bytes are exactly the ones the lock was
    /// created from.
    pub fn pin_digest(&mut self, digest: &str) {
        self.checksum_url.clear();
        self.expected_sha256 = Some(digest.to_ascii_lowercase());
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeLayout {
    pub tool: String,
    pub version: String,
    pub executable: String,
    pub bin_dirs: Vec<PathBuf>,
}

/// Resolve a runtime's local cache layout without any network access.
///
/// Validates `version` through the same chokepoint as [`resolve_runtime`] so
/// diagnostic commands (`runx which`, `runx env`) stay instant, offline, and
/// safe against path traversal.
pub fn resolve_layout(tool: &str, version: &str) -> Result<RuntimeLayout> {
    let tool = tool.trim().to_ascii_lowercase();
    crate::version::validate_concrete(&tool, version).map_err(UserError::new)?;
    let bin_dirs = match tool.as_str() {
        "node" => node_bin_dirs(),
        "python" => python_bin_dirs(),
        "bun" | "deno" => vec![PathBuf::from(".")],
        "go" => vec![PathBuf::from("bin")],
        "java" => vec![java_bin_dir()],
        _ => {
            return Err(UserError::new(format!(
                "Unsupported runtime `{tool}`. Supported runtimes: {}.",
                supported_list()
            ))
            .into());
        }
    };
    let executable = executable_name(&tool);
    Ok(RuntimeLayout {
        tool,
        version: version.to_string(),
        executable,
        bin_dirs,
    })
}

pub fn resolve_runtime(tool: &str, version: &str) -> Result<RuntimeSpec> {
    resolve_runtime_inner(tool, version, None)
}

/// Resolve a lockfile artifact without consulting a release index. The URL is
/// accepted only when it names the expected vendor and host-platform archive;
/// the lockfile digest then authenticates the bytes on download.
pub fn resolve_locked_runtime(
    tool: &str,
    version: &str,
    url: &str,
    sha256: &str,
) -> Result<RuntimeSpec> {
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(UserError::new("Invalid SHA-256 in runx.lock.").into());
    }
    resolve_runtime_inner(tool, version, Some((url, sha256)))
}

fn resolve_runtime_inner(
    tool: &str,
    version: &str,
    locked: Option<(&str, &str)>,
) -> Result<RuntimeSpec> {
    // Single security chokepoint. Every install path — explicit `runx.toml` and
    // auto-detection and lockfile alike — reaches the filesystem and network through here,
    // so the version string is validated once, at the point where it is about
    // to be interpolated into `~/.runx/runtimes/<tool>/<version>` (which gets
    // `remove_dir_all`'d on reinstall) and into the release download URL.
    //
    // Validating in the callers instead would leave every future caller free to
    // reintroduce the traversal.
    crate::version::validate_concrete(tool, version).map_err(UserError::new)?;

    let def = find(tool).ok_or_else(|| {
        UserError::new(format!(
            "Unsupported runtime `{tool}`. Supported runtimes: {}.",
            supported_list()
        ))
    })?;
    let mut spec = match locked {
        Some((url, _)) if tool == "python" => resolve_locked_python(version, url)?,
        Some((url, _)) if tool == "go" => resolve_locked_go(version, url)?,
        Some((url, _)) if tool == "java" => resolve_locked_java(version, url)?,
        Some((url, _)) => {
            let spec = (def.spec)(version)?;
            if spec.url != url {
                return Err(UserError::new(format!(
                    "runx.lock records a different artifact URL for {tool} {version} on this platform. \
                     Run `runx lock` to regenerate it."
                ))
                .into());
            }
            spec
        }
        None => (def.spec)(version)?,
    };
    if let Some((_, sha256)) = locked {
        spec.pin_digest(sha256);
    }
    Ok(spec)
}

fn resolve_locked_python(version: &str, url: &str) -> Result<RuntimeSpec> {
    let platform = python_platform()?;
    let prefix = "https://github.com/astral-sh/python-build-standalone/releases/download/";
    let valid = url.strip_prefix(prefix).is_some_and(|path| {
        let Some((tag, filename)) = path.split_once('/') else {
            return false;
        };
        let filename = filename.replace("%2B", "+").replace("%2b", "+");
        !tag.is_empty()
            && tag
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
            && filename
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-_+".contains(&byte))
            && filename.starts_with(&format!("cpython-{version}+"))
            && filename.ends_with(&format!("-{platform}-install_only.tar.gz"))
    });
    if !valid {
        return Err(UserError::new(format!(
            "runx.lock records an unexpected Python artifact URL for {version} on {platform}."
        ))
        .into());
    }
    Ok(RuntimeSpec {
        tool: "python".to_string(),
        version: version.to_string(),
        url: url.to_string(),
        checksum_url: String::new(),
        expected_sha256: None,
        archive_kind: ArchiveKind::TarGz,
        executable: executable_name("python"),
        bin_dirs: python_bin_dirs(),
    })
}

fn resolve_locked_java(version: &str, url: &str) -> Result<RuntimeSpec> {
    let (_, _, archive_kind) = java_platform()?;
    let platform = java_platform_token()?;
    let major = version.split('.').next().unwrap_or("");
    let prefix = format!("https://github.com/adoptium/temurin{major}-binaries/releases/download/");
    let ext = match archive_kind {
        ArchiveKind::TarGz => ".tar.gz",
        ArchiveKind::TarXz => ".tar.xz",
        ArchiveKind::Zip => ".zip",
    };
    let expected_prefix = format!("OpenJDK{major}U-jdk_{platform}_hotspot_{}_", version);
    let valid = !major.is_empty()
        && major.bytes().all(|b| b.is_ascii_digit())
        && url.strip_prefix(&prefix).is_some_and(|path| {
            let Some((tag, filename)) = path.split_once('/') else {
                return false;
            };
            let filename = filename.replace("%2B", "+").replace("%2b", "+");
            !tag.is_empty()
                && tag
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".-_+%".contains(&byte))
                && filename
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".-_+".contains(&byte))
                && filename.starts_with(&expected_prefix)
                && filename.ends_with(ext)
        });
    if !valid {
        return Err(UserError::new(format!(
            "runx.lock records an unexpected Java artifact URL for {version} on {platform}."
        ))
        .into());
    }
    Ok(RuntimeSpec {
        tool: "java".to_string(),
        version: version.to_string(),
        url: url.to_string(),
        checksum_url: String::new(),
        expected_sha256: None,
        archive_kind,
        executable: executable_name("java"),
        bin_dirs: vec![java_bin_dir()],
    })
}

fn resolve_locked_go(version: &str, url: &str) -> Result<RuntimeSpec> {
    let (platform, kind) = go_platform()?;
    let extension = match kind {
        ArchiveKind::Zip => "zip",
        ArchiveKind::TarGz => "tar.gz",
        ArchiveKind::TarXz => unreachable!(),
    };
    let expected = format!("https://go.dev/dl/go{version}.{platform}.{extension}");
    if url != expected {
        return Err(UserError::new(format!(
            "runx.lock records an unexpected Go artifact URL for {version} on {platform}."
        ))
        .into());
    }
    Ok(RuntimeSpec {
        tool: "go".to_string(),
        version: version.to_string(),
        url: url.to_string(),
        checksum_url: String::new(),
        expected_sha256: None,
        archive_kind: kind,
        executable: executable_name("go"),
        bin_dirs: vec![PathBuf::from("bin")],
    })
}

/// One entry of the static runtime registry: everything that varies per
/// runtime, in one place.
///
/// Adding a runtime means adding a `RuntimeDef` here plus its platform/spec
/// functions and — for range resolution — a release-index fetcher in
/// `registry.rs`. No other dispatch site needs to change.
pub struct RuntimeDef {
    /// Canonical id (`node`, `python`, ...). Also the cache directory name.
    pub id: &'static str,
    /// Platform token used for registry cache keys.
    pub platform: fn() -> Result<String>,
    /// Build the download/verification spec for one concrete version.
    pub spec: fn(&str) -> Result<RuntimeSpec>,
    /// Fetch every published stable version for range resolution. `None` for
    /// runtimes whose index is requirement-aware or otherwise special-cased
    /// in [`crate::registry`] (currently python).
    pub index: Option<fn() -> Result<Vec<crate::version::Version>>>,
}

const RUNTIMES: &[RuntimeDef] = &[
    RuntimeDef {
        id: "node",
        platform: node_platform_token,
        spec: resolve_node,
        index: Some(crate::registry::fetch_node_versions),
    },
    RuntimeDef {
        id: "python",
        platform: python_platform_string,
        spec: resolve_python,
        index: None,
    },
    RuntimeDef {
        id: "bun",
        platform: bun_platform_token,
        spec: resolve_bun,
        index: Some(crate::registry::fetch_bun_versions),
    },
    RuntimeDef {
        id: "go",
        platform: go_platform_token,
        spec: resolve_go,
        index: Some(crate::registry::fetch_go_versions),
    },
    RuntimeDef {
        id: "deno",
        platform: deno_platform_string,
        spec: resolve_deno,
        index: Some(crate::registry::fetch_deno_versions),
    },
    RuntimeDef {
        id: "java",
        platform: java_platform_token,
        spec: resolve_java,
        index: Some(crate::registry::fetch_java_versions),
    },
];

/// Look up a runtime definition by (normalized) id.
pub fn find(tool: &str) -> Option<&'static RuntimeDef> {
    let tool = tool.trim().to_ascii_lowercase();
    RUNTIMES.iter().find(|def| def.id == tool)
}

/// The supported runtime ids, for error messages and derived tool lists.
pub const RUNTIME_IDS: &[&str] = &["node", "python", "bun", "go", "deno", "java"];

/// The supported runtime ids, sorted for display.
pub fn supported_list() -> String {
    let mut ids: Vec<&'static str> = RUNTIME_IDS.to_vec();
    ids.sort_unstable();
    ids.join(", ")
}

// ── Platform adapters for the registry table ─────────────────────────────────

fn node_platform_token() -> Result<String> {
    Ok(node_platform()?.0.to_string())
}

fn python_platform_string() -> Result<String> {
    Ok(python_platform()?.to_string())
}

fn bun_platform_token() -> Result<String> {
    Ok(bun_platform()?.0.to_string())
}

fn go_platform_token() -> Result<String> {
    Ok(go_platform()?.0.to_string())
}

fn deno_platform_string() -> Result<String> {
    Ok(deno_platform()?.to_string())
}

fn java_platform_token() -> Result<String> {
    let (os, arch, _) = java_platform()?;
    Ok(format!("{os}-{arch}"))
}

/// Node's platform token and archive format for the current host.
fn node_platform() -> Result<(&'static str, ArchiveKind)> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Ok(("linux-x64", ArchiveKind::TarXz)),
        ("linux", "aarch64") => Ok(("linux-arm64", ArchiveKind::TarXz)),
        ("macos", "x86_64") => Ok(("darwin-x64", ArchiveKind::TarGz)),
        ("macos", "aarch64") => Ok(("darwin-arm64", ArchiveKind::TarGz)),
        ("windows", "x86_64") => Ok(("win-x64", ArchiveKind::Zip)),
        ("windows", "aarch64") => Ok(("win-arm64", ArchiveKind::Zip)),
        (os, arch) => {
            Err(UserError::new(format!("Node runtime is not supported on {os}/{arch}.")).into())
        }
    }
}

/// python-build-standalone's target triple for the current host.
fn python_platform() -> Result<&'static str> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc"),
        ("windows", "aarch64") => Ok("aarch64-pc-windows-msvc"),
        (os, arch) => {
            Err(UserError::new(format!("Python runtime is not supported on {os}/{arch}.")).into())
        }
    }
}

/// Bun's platform token for the current host.
///
/// The token doubles as the name of the directory inside Bun's zip archive
/// (`bun-darwin-aarch64/bun`), so [`resolve_bun`] uses it for both the URL and
/// the bin directory.
fn bun_platform() -> Result<(&'static str, ArchiveKind)> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Ok(("linux-x64", ArchiveKind::Zip)),
        ("linux", "aarch64") => Ok(("linux-aarch64", ArchiveKind::Zip)),
        ("macos", "x86_64") => Ok(("darwin-x64", ArchiveKind::Zip)),
        ("macos", "aarch64") => Ok(("darwin-aarch64", ArchiveKind::Zip)),
        ("windows", "x86_64") => Ok(("windows-x64", ArchiveKind::Zip)),
        ("windows", "aarch64") => Ok(("windows-aarch64", ArchiveKind::Zip)),
        (os, arch) => {
            Err(UserError::new(format!("Bun runtime is not supported on {os}/{arch}.")).into())
        }
    }
}

/// Go's platform token and archive format for the current host.
fn go_platform() -> Result<(&'static str, ArchiveKind)> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Ok(("linux-amd64", ArchiveKind::TarGz)),
        ("linux", "aarch64") => Ok(("linux-arm64", ArchiveKind::TarGz)),
        ("macos", "x86_64") => Ok(("darwin-amd64", ArchiveKind::TarGz)),
        ("macos", "aarch64") => Ok(("darwin-arm64", ArchiveKind::TarGz)),
        ("windows", "x86_64") => Ok(("windows-amd64", ArchiveKind::Zip)),
        ("windows", "aarch64") => Ok(("windows-arm64", ArchiveKind::Zip)),
        (os, arch) => {
            Err(UserError::new(format!("Go runtime is not supported on {os}/{arch}.")).into())
        }
    }
}

/// Platform key used when querying and caching a release index.
pub fn registry_platform(tool: &str) -> Result<String> {
    let def = find(tool).ok_or_else(|| UserError::new(format!("Unsupported runtime `{tool}`.")))?;
    (def.platform)()
}

fn resolve_node(version: &str) -> Result<RuntimeSpec> {
    let platform = node_platform()?;

    let ext = match platform.1 {
        ArchiveKind::Zip => "zip",
        ArchiveKind::TarGz => "tar.gz",
        ArchiveKind::TarXz => "tar.xz",
    };
    let url = format!(
        "https://nodejs.org/dist/v{version}/node-v{version}-{}.{}",
        platform.0, ext
    );
    // Node publishes SHASUMS256.txt alongside every release.
    let checksum_url = format!("https://nodejs.org/dist/v{version}/SHASUMS256.txt");

    Ok(RuntimeSpec {
        tool: "node".to_string(),
        version: version.to_string(),
        url,
        checksum_url,
        expected_sha256: None,
        archive_kind: platform.1,
        executable: executable_name("node"),
        bin_dirs: node_bin_dirs(),
    })
}

fn resolve_python(version: &str) -> Result<RuntimeSpec> {
    let platform = python_platform()?;
    let asset = find_python_asset(version, platform)?;
    Ok(RuntimeSpec {
        tool: "python".to_string(),
        version: version.to_string(),
        url: asset.url,
        checksum_url: asset.checksum_url,
        expected_sha256: None,
        archive_kind: ArchiveKind::TarGz,
        executable: executable_name("python"),
        bin_dirs: python_bin_dirs(),
    })
}

fn resolve_bun(version: &str) -> Result<RuntimeSpec> {
    let platform = bun_platform()?;
    let token = platform.0;

    Ok(RuntimeSpec {
        tool: "bun".to_string(),
        version: version.to_string(),
        url: format!(
            "https://github.com/oven-sh/bun/releases/download/bun-v{version}/bun-{token}.zip"
        ),
        // Bun publishes a Node-style `hash  name` manifest per release.
        checksum_url: format!(
            "https://github.com/oven-sh/bun/releases/download/bun-v{version}/SHASUMS256.txt"
        ),
        expected_sha256: None,
        archive_kind: platform.1,
        executable: executable_name("bun"),
        // The zip wraps the binary in a directory named after the platform
        // (`bun-darwin-aarch64/bun`), but the extractor strips that single
        // wrapping directory, so the binary lands at the runtime root.
        bin_dirs: vec![PathBuf::from(".")],
    })
}

fn resolve_go(version: &str) -> Result<RuntimeSpec> {
    let platform = go_platform()?;
    let asset = find_go_asset(version, platform.0)?;

    Ok(RuntimeSpec {
        tool: "go".to_string(),
        version: version.to_string(),
        url: asset.url,
        // Go publishes the digest in the release metadata itself, not as a
        // sidecar, so it is carried as an expected hash instead of a document.
        checksum_url: String::new(),
        expected_sha256: Some(asset.sha256),
        archive_kind: platform.1,
        executable: executable_name("go"),
        bin_dirs: vec![PathBuf::from("bin")],
    })
}

/// Number of seconds a cached Go release lookup remains valid (24 hours).
const GO_CACHE_TTL_SECS: u64 = 86_400;

/// The download URL and verified digest for one Go release file.
#[derive(Debug, Clone)]
struct GoAsset {
    url: String,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedGoAsset {
    url: String,
    sha256: String,
    cached_at_secs: u64,
}

/// Cache layout: `version -> platform -> CachedGoAsset`.
type GoReleaseCache = BTreeMap<String, BTreeMap<String, CachedGoAsset>>;

/// Resolve the download URL and SHA-256 for a Go release file.
///
/// Go publishes the digest in the same document as the release metadata
/// (`go.dev/dl/?mode=json`), so resolving it means one request. The result is
/// cached in `~/.runx/go-release-cache.json` for [`GO_CACHE_TTL_SECS`] so a
/// runtime that is already installed costs no network on later runs — the same
/// pattern as the Python release cache.
fn find_go_asset(version: &str, platform: &str) -> Result<GoAsset> {
    let cache_path = cache::runx_home()?.join("go-release-cache.json");

    if let Some(asset) = read_go_cache(&cache_path, version, platform) {
        return Ok(asset);
    }

    crate::flags::ensure_network("fetch the Go release index")?;

    let body = crate::http::get(crate::registry::GO_INDEX_URL)
        .call()
        .with_context(|| {
            format!(
                "Failed to fetch the Go release index from {}",
                crate::registry::GO_INDEX_URL
            )
        })?
        .into_string()
        .context("Failed to read the Go release index")?;

    let releases: Vec<crate::registry::GoRelease> =
        serde_json::from_str(&body).context("Failed to decode the Go release index")?;

    let prefix = format!("go{version}.{platform}.");
    let mut found: Option<GoAsset> = None;
    for release in releases {
        if release.version != format!("go{version}") {
            continue;
        }
        for file in &release.files {
            if !file.filename.starts_with(&prefix) {
                continue;
            }
            // The archive itself — not the .pkg installer or .msi, and not the
            // source tarball, which is what `go1.26.5.src.tar.gz` would match.
            if file.filename.contains(".src.") || file.sha256.is_empty() {
                continue;
            }
            found = Some(GoAsset {
                url: format!("https://go.dev/dl/{}", file.filename),
                sha256: file.sha256.to_ascii_lowercase(),
            });
            break;
        }
        if found.is_some() {
            break;
        }
    }

    let asset = found.ok_or_else(|| {
        UserError::new(format!(
            "No Go {version} archive found for {platform} in the go.dev release index."
        ))
    })?;

    write_go_cache(&cache_path, version, platform, &asset);
    Ok(asset)
}

/// Return a still-fresh cached Go asset for `(version, platform)`, if any.
fn read_go_cache(path: &Path, version: &str, platform: &str) -> Option<GoAsset> {
    let raw = fs::read_to_string(path).ok()?;
    let cache: GoReleaseCache = serde_json::from_str(&raw).ok()?;
    let entry = cache.get(version)?.get(platform)?;
    if now_secs().saturating_sub(entry.cached_at_secs) < GO_CACHE_TTL_SECS {
        Some(GoAsset {
            url: entry.url.clone(),
            sha256: entry.sha256.clone(),
        })
    } else {
        None
    }
}

/// Merge a resolved Go asset into the on-disk cache, preserving entries for
/// other versions/platforms. Any failure is reported as a warning and ignored
/// so a cache problem never aborts an install.
fn write_go_cache(path: &Path, version: &str, platform: &str, asset: &GoAsset) {
    if let Err(err) = try_write_go_cache(path, version, platform, asset) {
        eprintln!("Warning: failed to update Go release cache: {err}");
    }
}

/// Fallible core of [`write_go_cache`].
fn try_write_go_cache(path: &Path, version: &str, platform: &str, asset: &GoAsset) -> Result<()> {
    let mut cache: GoReleaseCache = match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => GoReleaseCache::new(),
    };

    cache.entry(version.to_string()).or_default().insert(
        platform.to_string(),
        CachedGoAsset {
            url: asset.url.clone(),
            sha256: asset.sha256.clone(),
            cached_at_secs: now_secs(),
        },
    );

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let serialized = serde_json::to_string_pretty(&cache)?;
    fs::write(path, serialized)?;
    Ok(())
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// A resolved Python archive together with the URL of its checksum document.
#[derive(Debug, Clone)]
struct PythonAsset {
    url: String,
    checksum_url: String,
}

/// The checksum document URL for `archive_name` within `release`: the
/// per-archive `.sha256` sidecar when published, else the combined
/// `SHA256SUMS` manifest newer releases ship instead.
fn checksum_url_for(release: &GithubRelease, archive_name: &str) -> Option<String> {
    release
        .assets
        .iter()
        .find(|asset| asset.name == format!("{archive_name}.sha256"))
        .or_else(|| {
            release
                .assets
                .iter()
                .find(|asset| asset.name == "SHA256SUMS")
        })
        .map(|asset| asset.browser_download_url.clone())
}

/// On-disk cache entry for a resolved Python asset.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedPythonAsset {
    url: String,
    checksum_url: String,
    cached_at_secs: u64,
}

/// Cache layout: `version -> platform -> CachedPythonAsset`.
type PythonReleaseCache = BTreeMap<String, BTreeMap<String, CachedPythonAsset>>;

/// Resolve the download URL and checksum sidecar for a portable Python build.
///
/// Results are cached in `~/.runx/python-release-cache.json` for
/// [`PYTHON_CACHE_TTL_SECS`] to avoid exhausting GitHub's unauthenticated API
/// rate limit (60 requests/hour). A fresh cache hit returns without any network
/// request; otherwise the GitHub API is paginated and the resolved asset is
/// merged back into the cache.
fn find_python_asset(version: &str, platform: &str) -> Result<PythonAsset> {
    let cache_path = cache::runx_home()?.join("python-release-cache.json");

    // 1. Fresh cache hit — no API call.
    if let Some(asset) = read_python_cache(&cache_path, version, platform) {
        return Ok(asset);
    }

    crate::flags::ensure_network("fetch the python-build-standalone release metadata")?;

    // 2. Paginate GitHub API, stopping as soon as a match is found.
    let prefix = format!("cpython-{version}+");
    for page in 1..=20 {
        let url = format!(
            "https://api.github.com/repos/astral-sh/python-build-standalone/releases?per_page=10&page={page}"
        );
        let releases = fetch_python_release_page(&url)?;

        if releases.is_empty() {
            break;
        }

        for release in releases {
            let Some(archive) = release.assets.iter().find(|asset| {
                asset.name.starts_with(&prefix)
                    && asset.name.contains(platform)
                    && asset.name.contains("install_only")
                    && asset.name.ends_with(".tar.gz")
            }) else {
                continue;
            };

            // Locate the checksum document for the archive in the same release.
            // Historically every archive had a `.sha256` sidecar; newer
            // releases dropped those for a single combined `SHA256SUMS`
            // manifest, which the checksum verifier already parses.
            let checksum_url = checksum_url_for(&release, &archive.name).ok_or_else(|| {
                let sidecar_name = format!("{}.sha256", archive.name);
                UserError::new(format!(
                    "Found Python {version} archive for {platform} but neither the \
                     `{sidecar_name}` sidecar nor a `SHA256SUMS` manifest in the release."
                ))
            })?;

            let asset = PythonAsset {
                url: archive.browser_download_url.clone(),
                checksum_url,
            };

            // 3. Persist to cache. Failure here must not abort the install.
            write_python_cache(&cache_path, version, platform, &asset);

            return Ok(asset);
        }
    }

    Err(UserError::new(format!(
        "No portable Python {version} archive found for {platform} in python-build-standalone releases."
    ))
    .into())
}

/// Return a still-fresh cached Python asset for `(version, platform)`, if any.
fn read_python_cache(path: &Path, version: &str, platform: &str) -> Option<PythonAsset> {
    let raw = fs::read_to_string(path).ok()?;
    let cache: PythonReleaseCache = serde_json::from_str(&raw).ok()?;
    let entry = cache.get(version)?.get(platform)?;
    if now_secs().saturating_sub(entry.cached_at_secs) < PYTHON_CACHE_TTL_SECS {
        Some(PythonAsset {
            url: entry.url.clone(),
            checksum_url: entry.checksum_url.clone(),
        })
    } else {
        None
    }
}

/// Merge a resolved Python asset into the on-disk cache, preserving entries for
/// other versions/platforms. Any failure is reported as a warning and ignored
/// so a cache problem never aborts an install.
fn write_python_cache(path: &Path, version: &str, platform: &str, asset: &PythonAsset) {
    if let Err(err) = try_write_python_cache(path, version, platform, asset) {
        eprintln!("Warning: failed to update Python release cache: {err}");
    }
}

/// Fallible core of [`write_python_cache`].
fn try_write_python_cache(
    path: &Path,
    version: &str,
    platform: &str,
    asset: &PythonAsset,
) -> Result<()> {
    let mut cache: PythonReleaseCache = match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => PythonReleaseCache::new(),
    };

    cache.entry(version.to_string()).or_default().insert(
        platform.to_string(),
        CachedPythonAsset {
            url: asset.url.clone(),
            checksum_url: asset.checksum_url.clone(),
            cached_at_secs: now_secs(),
        },
    );

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let serialized = serde_json::to_string_pretty(&cache)?;
    fs::write(path, serialized)?;
    Ok(())
}

/// Current Unix timestamp in seconds (saturating to 0 before the epoch).
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn fetch_python_release_page(url: &str) -> Result<Vec<GithubRelease>> {
    let mut last_error: Option<anyhow::Error> = None;
    for attempt in 1..=3 {
        match crate::http::get(url).call() {
            Ok(response) => {
                // Read the body via into_reader, not into_string: ureq's
                // into_string caps the body at a hardcoded 10 MiB (each page
                // here is ~18 MiB), panics through into_json on a body that
                // fails mid-transfer (see ureq's own "TODO: This expect can
                // actually panic" in response.rs), and a server that closes
                // early is exactly the transient failure the retry loop exists
                // for.
                let parse = (|| -> Result<Vec<GithubRelease>> {
                    let mut raw = String::new();
                    response
                        .into_reader()
                        .read_to_string(&mut raw)
                        .with_context(|| {
                            "Failed to read python-build-standalone release metadata"
                        })?;
                    serde_json::from_str(&raw).context("Failed to decode release metadata")
                })();
                match parse {
                    Ok(releases) => return Ok(releases),
                    Err(err) => {
                        last_error = Some(err);
                        if attempt < 3 {
                            thread::sleep(Duration::from_secs(attempt));
                        }
                    }
                }
            }
            Err(err) => {
                last_error = Some(err.into());
                if attempt < 3 {
                    thread::sleep(Duration::from_secs(attempt));
                }
            }
        }
    }

    let err = last_error
        .map(|err| err.to_string())
        .unwrap_or_else(|| "unknown error".to_string());
    Err(anyhow::anyhow!(
        "Failed to query python-build-standalone releases at {url}: {err}"
    ))
}

fn executable_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Adoptium/Eclipse Temurin's OS/architecture names and the archive format
/// for the current host.
///
/// Java 8 uses a different release-name scheme (`jdk8u432-b06`), so runx
/// supports Java 9 and newer. `shortcut: Java 8 is unsupported, map the
/// jdk8u*-b* naming scheme when Java 8 demand justifies it.`
pub(crate) fn java_platform() -> Result<(&'static str, &'static str, ArchiveKind)> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Ok(("linux", "x64", ArchiveKind::TarGz)),
        ("linux", "aarch64") => Ok(("linux", "aarch64", ArchiveKind::TarGz)),
        ("macos", "x86_64") => Ok(("mac", "x64", ArchiveKind::TarGz)),
        ("macos", "aarch64") => Ok(("mac", "aarch64", ArchiveKind::TarGz)),
        ("windows", "x86_64") => Ok(("windows", "x64", ArchiveKind::Zip)),
        ("windows", "aarch64") => Ok(("windows", "aarch64", ArchiveKind::Zip)),
        (os, arch) => {
            Err(UserError::new(format!("Java runtime is not supported on {os}/{arch}.")).into())
        }
    }
}

pub(crate) fn java_release_platform() -> Result<(&'static str, &'static str)> {
    let (os, arch, _) = java_platform()?;
    Ok((os, arch))
}

/// Number of seconds a cached Temurin asset lookup remains valid (24 hours).
const JAVA_CACHE_TTL_SECS: u64 = 86_400;

#[derive(Debug, Deserialize)]
struct AdoptiumRelease {
    #[serde(default)]
    release_name: String,
    #[serde(default)]
    binaries: Vec<AdoptiumBinary>,
}

#[derive(Debug, Deserialize)]
struct AdoptiumBinary {
    #[serde(default)]
    architecture: String,
    #[serde(default)]
    image_type: String,
    #[serde(default)]
    jvm_impl: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    package: AdoptiumPackage,
}

#[derive(Debug, Default, Deserialize)]
struct AdoptiumPackage {
    #[serde(default)]
    link: String,
    #[serde(default)]
    checksum: String,
}

#[derive(Debug, Clone)]
struct JavaAsset {
    url: String,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedJavaAsset {
    url: String,
    sha256: String,
    cached_at_secs: u64,
}

type JavaReleaseCache = BTreeMap<String, BTreeMap<String, CachedJavaAsset>>;

fn resolve_java(version: &str) -> Result<RuntimeSpec> {
    let (_, _, archive_kind) = java_platform()?;
    let platform = java_platform_token()?;
    let asset = find_java_asset(version, &platform)?;
    Ok(RuntimeSpec {
        tool: "java".to_string(),
        version: version.to_string(),
        url: asset.url,
        checksum_url: String::new(),
        expected_sha256: Some(asset.sha256),
        archive_kind,
        executable: executable_name("java"),
        bin_dirs: vec![java_bin_dir()],
    })
}

/// Relative `bin` directory inside an extracted Temurin JDK.
///
/// macOS builds ship as a `.jdk` bundle: after the single wrapping directory is
/// stripped, the layout is `Contents/Home/bin/java`, not `bin/java`. Linux and
/// Windows builds put `bin` at the root. Verified against
/// `OpenJDK26U-jdk_aarch64_mac_hotspot_26.0.2_10.tar.gz`, whose entries are all
/// under `jdk-26.0.2+10/Contents/Home/`.
fn java_bin_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from("Contents").join("Home").join("bin")
    } else {
        PathBuf::from("bin")
    }
}

/// Resolve the Temurin JDK archive and SHA-256 for one exact version.
///
/// Adoptium's `/v3/assets/version/{range}` returns a release list for a Maven
/// version range, so the query asks for `[version, next_patch)` and then keeps
/// only releases named exactly `jdk-<version>+<build>`. Results are cached for
/// [`JAVA_CACHE_TTL_SECS`] so an installed pin needs no network on later runs.
fn find_java_asset(version: &str, platform: &str) -> Result<JavaAsset> {
    let cache_path = cache::runx_home()?.join("java-release-cache.json");
    if let Some(asset) = read_java_cache(&cache_path, version, platform) {
        return Ok(asset);
    }

    crate::flags::ensure_network("fetch the Eclipse Temurin release metadata")?;
    let (os, arch) = java_release_platform()?;
    let parsed = crate::version::Version::parse(version)
        .ok_or_else(|| UserError::new(format!("Invalid Java version `{version}`.")))?;
    let current = parsed.to_three_parts();
    let parts: Vec<&str> = current.split('.').collect();
    let patch = parts[2].parse::<u64>().unwrap_or(0).saturating_add(1);
    let upper = format!("{}.{}.{}", parts[0], parts[1], patch);
    let url = format!(
        "https://api.adoptium.net/v3/assets/version/%5B{version}%2C{upper}%29\
         ?architecture={arch}&image_type=jdk&jvm_impl=hotspot&os={os}&project=jdk&vendor=eclipse"
    );

    let body = crate::http::get(&url)
        .call()
        .with_context(|| format!("Failed to fetch Temurin release metadata from {url}"))?
        .into_string()
        .context("Failed to read Temurin release metadata")?;

    let asset = select_java_asset(&body, version, os, arch)?;
    write_java_cache(&cache_path, version, platform, &asset);
    Ok(asset)
}

/// Pick the newest build for exactly `version` from Adoptium's asset JSON.
///
/// Kept pure so the release-name and binary selection rules are testable
/// without the network.
fn select_java_asset(body: &str, version: &str, os: &str, arch: &str) -> Result<JavaAsset> {
    let releases: Vec<AdoptiumRelease> = serde_json::from_str(body)
        .context("Failed to decode the Eclipse Temurin release metadata")?;

    let prefix = format!("jdk-{version}+");
    let mut best: Option<(u64, JavaAsset)> = None;
    for release in releases {
        let Some(build) = release
            .release_name
            .strip_prefix(&prefix)
            .and_then(|build| build.parse::<u64>().ok())
        else {
            continue;
        };
        for binary in release.binaries {
            if binary.image_type != "jdk"
                || binary.jvm_impl != "hotspot"
                || binary.os != os
                || binary.architecture != arch
            {
                continue;
            }
            if !crate::downloader::is_sha256_hex(&binary.package.checksum)
                || binary.package.link.is_empty()
            {
                continue;
            }
            if best
                .as_ref()
                .is_none_or(|(best_build, _)| build > *best_build)
            {
                best = Some((
                    build,
                    JavaAsset {
                        url: binary.package.link,
                        sha256: binary.package.checksum.to_ascii_lowercase(),
                    },
                ));
            }
        }
    }

    best.map(|(_, asset)| asset).ok_or_else(|| {
        UserError::new(format!(
            "No Eclipse Temurin JDK {version} archive found for {os}/{arch}.\n\
             Hint: check the release list at https://adoptium.net/temurin/releases/. \
             runx supports Java 9+ (the jdk-<major>.<minor>.<patch>+<build> scheme)."
        ))
        .into()
    })
}

fn read_java_cache(path: &Path, version: &str, platform: &str) -> Option<JavaAsset> {
    let raw = fs::read_to_string(path).ok()?;
    let cache: JavaReleaseCache = serde_json::from_str(&raw).ok()?;
    let entry = cache.get(version)?.get(platform)?;
    if now_secs().saturating_sub(entry.cached_at_secs) < JAVA_CACHE_TTL_SECS {
        Some(JavaAsset {
            url: entry.url.clone(),
            sha256: entry.sha256.clone(),
        })
    } else {
        None
    }
}

fn write_java_cache(path: &Path, version: &str, platform: &str, asset: &JavaAsset) {
    if let Err(err) = try_write_java_cache(path, version, platform, asset) {
        eprintln!("Warning: failed to update Java release cache: {err}");
    }
}

fn try_write_java_cache(
    path: &Path,
    version: &str,
    platform: &str,
    asset: &JavaAsset,
) -> Result<()> {
    let mut cache: JavaReleaseCache = match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => JavaReleaseCache::new(),
    };
    cache.entry(version.to_string()).or_default().insert(
        platform.to_string(),
        CachedJavaAsset {
            url: asset.url.clone(),
            sha256: asset.sha256.clone(),
            cached_at_secs: now_secs(),
        },
    );
    // RUNX_HOME may not exist yet on a first run, and `fs::write` does not
    // create parents: without this the first `java` resolve always warned
    // "failed to update Java release cache: No such file or directory" and
    // then re-fetched the Adoptium metadata on every later run.
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, serde_json::to_string_pretty(&cache)?)?;
    Ok(())
}

/// Deno's platform token for the current host — the same target triples
/// python-build-standalone uses, which Deno also publishes.
fn deno_platform() -> Result<&'static str> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc"),
        ("windows", "aarch64") => Ok("aarch64-pc-windows-msvc"),
        (os, arch) => {
            Err(UserError::new(format!("Deno runtime is not supported on {os}/{arch}.")).into())
        }
    }
}

/// Deno publishes one zip per platform on GitHub Releases (`v2.9.6` tags),
/// each containing a single executable at the archive root, plus a per-asset
/// `.sha256sum` sidecar whose single `hash  filename` line the downloader
/// already matches exactly.
///
/// The sidecar exists only from v2.0.1: the 1.x line and v2.0.0 ship no
/// archive checksum (v2.0.0 carries a bare-binary hash, which cannot verify
/// the zip pre-extraction), so those versions install TLS-only, with a
/// warning from the downloader. Verified against the live release assets of
/// 1.46.0, 2.0.0, 2.0.1 and 2.9.5.
fn resolve_deno(version: &str) -> Result<RuntimeSpec> {
    let platform = deno_platform()?;
    let url = format!(
        "https://github.com/denoland/deno/releases/download/v{version}/deno-{platform}.zip"
    );
    let has_sidecar = crate::version::Version::parse(version)
        .is_some_and(|v| v >= crate::version::Version::parse("2.0.1").expect("static min"));
    let checksum_url = if has_sidecar {
        format!("{url}.sha256sum")
    } else {
        String::new()
    };
    Ok(RuntimeSpec {
        tool: "deno".to_string(),
        version: version.to_string(),
        url,
        checksum_url,
        expected_sha256: None,
        archive_kind: ArchiveKind::Zip,
        executable: executable_name("deno"),
        bin_dirs: vec![PathBuf::from(".")],
    })
}

fn node_bin_dirs() -> Vec<PathBuf> {
    if cfg!(windows) {
        vec![PathBuf::from(".")]
    } else {
        vec![PathBuf::from("bin")]
    }
}

fn python_bin_dirs() -> Vec<PathBuf> {
    if cfg!(windows) {
        vec![PathBuf::from("."), PathBuf::from("Scripts")]
    } else {
        vec![PathBuf::from("bin")]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn locked_python_and_go_resolve_without_release_metadata() {
        let digest = "a".repeat(64);
        let python_url = format!(
            "https://github.com/astral-sh/python-build-standalone/releases/download/20240107/\
             cpython-3.12.3+20240107-{}-install_only.tar.gz",
            python_platform().unwrap()
        );
        let python = resolve_locked_runtime("python", "3.12.3", &python_url, &digest).unwrap();
        assert_eq!(python.url, python_url);
        assert_eq!(python.expected_sha256.as_deref(), Some(digest.as_str()));
        assert!(python.checksum_url.is_empty());

        let (platform, kind) = go_platform().unwrap();
        let extension = if kind == ArchiveKind::Zip {
            "zip"
        } else {
            "tar.gz"
        };
        let go_url = format!("https://go.dev/dl/go1.22.5.{platform}.{extension}");
        let go = resolve_locked_runtime("go", "1.22.5", &go_url, &digest).unwrap();
        assert_eq!(go.url, go_url);
        assert_eq!(go.expected_sha256.as_deref(), Some(digest.as_str()));
    }

    #[test]
    fn locked_resolution_rejects_foreign_urls_and_traversal_versions() {
        let digest = "a".repeat(64);
        for tool in ["python", "go", "node"] {
            assert!(
                resolve_locked_runtime(tool, "../../../tmp", "https://go.dev/dl/x", &digest)
                    .is_err()
            );
            assert!(
                resolve_locked_runtime(tool, "20.11.0", "https://example.invalid/x", &digest)
                    .is_err()
            );
        }
        assert!(resolve_locked_runtime("node", "20.11.0", "https://nodejs.org", "bad").is_err());
    }

    // ── Runtime registry table ───────────────────────────────────────────────

    /// The public id list and the table must agree — a runtime registered in
    /// one but not the other would be silently unreachable or undiscoverable.
    /// (Order is free: the table is declaration order, RUNTIME_IDS feeds
    /// sorted display lists.)
    #[test]
    fn registry_table_and_id_list_agree() {
        let mut table_ids: Vec<&str> = RUNTIMES.iter().map(|def| def.id).collect();
        table_ids.sort_unstable();
        let mut listed = RUNTIME_IDS.to_vec();
        listed.sort_unstable();
        assert_eq!(table_ids, listed);
    }

    /// Every registered platform key must resolve offline and stay
    /// filename-safe — a broken fn-pointer registration would otherwise
    /// surface only at install time.
    #[test]
    fn every_registered_runtime_has_a_host_platform() {
        for def in RUNTIMES {
            let platform = (def.platform)()
                .unwrap_or_else(|err| panic!("{} platform failed on host: {err}", def.id));
            assert!(
                !platform.is_empty() && !platform.contains('/') && !platform.contains(".."),
                "{} produced an unusable platform key {platform:?}",
                def.id
            );
            // Spec functions for network-backed runtimes (python, go, java)
            // are covered by their own parser tests; calling them here would
            // make this test depend on a vendor API.
        }
    }

    /// Node, Bun and Deno build their specs from version templates alone: no
    /// cache, no network. A regression there breaks the common pin-and-run
    /// path, which must stay instant and offline.
    #[test]
    fn template_runtimes_resolve_specs_without_network() {
        for id in ["node", "bun", "deno"] {
            let def = find(id).expect("registered");
            let spec = (def.spec)("1.2.3")
                .unwrap_or_else(|err| panic!("{id} spec should be offline: {err}"));
            assert!(spec.url.starts_with("https://"));
            assert!(
                spec.url.contains("1.2.3"),
                "{id} url must embed the version: {}",
                spec.url
            );
        }
    }

    #[test]
    fn unknown_runtimes_list_the_supported_set() {
        let err = format!("{:#}", resolve_runtime("ruby", "3.2.1").unwrap_err());
        assert!(err.contains("ruby"), "{err}");
        for id in ["bun", "deno", "go", "node", "python"] {
            assert!(err.contains(id), "error should list {id}: {err}");
        }
    }

    /// `find` must be case/space tolerant the way `resolve_runtime` always was.
    #[test]
    fn find_normalizes_the_tool_name() {
        assert!(find("  NODE ").is_some());
        assert!(find("Bun").is_some());
        assert!(find("rust").is_none());
    }

    // ── Locked-digest pinning ────────────────────────────────────────────────

    const LOCK_DIGEST: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    /// A locked install must verify against the recorded digest *instead of*
    /// the vendor's live checksum document: a mutated upstream archive plus
    /// its refreshed checksum file must not slip through.
    #[test]
    fn pin_digest_replaces_the_live_checksum_source() {
        let mut spec = resolve_runtime("node", "20.11.0").expect("node resolves");
        assert!(!spec.checksum_url.is_empty());
        assert!(spec.expected_sha256.is_none());

        spec.pin_digest(LOCK_DIGEST);
        assert!(
            spec.checksum_url.is_empty(),
            "the live checksum document must be dropped, or it would race the pinned digest"
        );
        assert_eq!(spec.expected_sha256.as_deref(), Some(LOCK_DIGEST));
    }

    // ── Java spec resolution ─────────────────────────────────────────────────

    #[test]
    fn java_platform_maps_the_host_to_adoptium_names() {
        let (os, arch, kind) = java_platform().expect("java platform on host");
        assert!(matches!(os, "linux" | "mac" | "windows"));
        assert!(matches!(arch, "x64" | "aarch64"));
        match os {
            "linux" | "mac" => assert_eq!(kind, ArchiveKind::TarGz),
            "windows" => assert_eq!(kind, ArchiveKind::Zip),
            _ => unreachable!(),
        }
        let token = java_platform_token().expect("token");
        assert!(token.contains('-') && !token.contains('/') && !token.contains(".."));
    }

    const JAVA_FIXTURE: &str = r#"[
      {"release_name":"jdk-21.0.5+11","binaries":[
        {"architecture":"x64","image_type":"jdk","jvm_impl":"hotspot","os":"linux",
         "package":{"link":"https://example.invalid/jdk11.tar.gz","checksum":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},
        {"architecture":"x64","image_type":"jre","jvm_impl":"hotspot","os":"linux",
         "package":{"link":"https://example.invalid/jre.tar.gz","checksum":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}
      ]},
      {"release_name":"jdk-21.0.5+12","binaries":[
        {"architecture":"x64","image_type":"jdk","jvm_impl":"hotspot","os":"linux",
         "package":{"link":"https://example.invalid/jdk12.tar.gz","checksum":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"}}
      ]}
    ]"#;

    /// macOS Temurin archives are `.jdk` bundles: the executable sits at
    /// `Contents/Home/bin/java` once the wrapping directory is stripped, while
    /// Linux and Windows put `bin` at the root. Hardcoding `bin` made every
    /// macOS `java` install fail with "did not find the expected executable".
    #[test]
    fn java_bin_dir_matches_the_platform_archive_layout() {
        let bin = java_bin_dir();
        if cfg!(target_os = "macos") {
            assert_eq!(
                bin,
                PathBuf::from("Contents").join("Home").join("bin"),
                "macOS JDK bundles nest the runtime under Contents/Home"
            );
        } else {
            assert_eq!(bin, PathBuf::from("bin"));
        }
    }

    #[test]
    fn java_asset_selection_picks_the_newest_jdk_build() {
        let asset = select_java_asset(JAVA_FIXTURE, "21.0.5", "linux", "x64")
            .expect("a matching JDK exists");
        assert_eq!(asset.url, "https://example.invalid/jdk12.tar.gz");
        assert_eq!(asset.sha256, "c".repeat(64));
    }

    #[test]
    fn java_asset_selection_requires_an_exact_three_part_release() {
        let fixture = r#"[
          {"release_name":"jdk-21.0.5.0.1+1","binaries":[]},
          {"release_name":"jdk8u432-b06","binaries":[]}
        ]"#;
        let err = select_java_asset(fixture, "21.0.5", "linux", "x64").unwrap_err();
        assert!(
            format!("{err:#}").contains("No Eclipse Temurin JDK 21.0.5"),
            "{err:#}"
        );
    }

    #[test]
    fn java_asset_selection_rejects_a_missing_checksum() {
        let fixture = r#"[
          {"release_name":"jdk-21.0.5+11","binaries":[
            {"architecture":"x64","image_type":"jdk","jvm_impl":"hotspot","os":"linux",
             "package":{"link":"https://example.invalid/jdk.tar.gz","checksum":""}}
          ]}
        ]"#;
        assert!(select_java_asset(fixture, "21.0.5", "linux", "x64").is_err());
    }

    // ── Bun spec resolution ───────────────────────────────────────────────────

    #[test]
    fn bun_spec_uses_github_release_urls_and_zip_kind() {
        let spec = resolve_runtime("bun", "1.3.14").expect("bun resolves");

        assert_eq!(spec.tool, "bun");
        assert_eq!(spec.version, "1.3.14");
        assert_eq!(spec.archive_kind, ArchiveKind::Zip);
        assert!(
            spec.expected_sha256.is_none(),
            "bun verifies via SHASUMS256.txt"
        );
        assert!(
            spec.url.ends_with("/bun-v1.3.14/bun-darwin-aarch64.zip")
                || spec.url.ends_with("/bun-v1.3.14/bun-darwin-x64.zip")
                || spec.url.ends_with("/bun-v1.3.14/bun-linux-x64.zip")
                || spec.url.ends_with("/bun-v1.3.14/bun-windows-x64.zip"),
            "unexpected bun url: {}",
            spec.url
        );
        assert!(
            spec.checksum_url.ends_with("/bun-v1.3.14/SHASUMS256.txt"),
            "unexpected bun checksum url: {}",
            spec.checksum_url
        );
        assert!(
            spec.executable.starts_with("bun"),
            "executable should be bun, got {}",
            spec.executable
        );
        assert_eq!(spec.bin_dirs, vec![PathBuf::from(".")]);
        assert_eq!(spec.executable, executable_name("bun"));
    }

    // ── Deno spec resolution ─────────────────────────────────────────────────

    #[test]
    fn deno_spec_uses_denoland_github_release_urls_and_zip_kind() {
        let spec = resolve_runtime("deno", "2.9.6").expect("deno resolves");

        assert_eq!(spec.tool, "deno");
        assert_eq!(spec.version, "2.9.6");
        assert_eq!(spec.archive_kind, ArchiveKind::Zip);
        assert!(
            spec.expected_sha256.is_none(),
            "deno verifies via a .sha256sum sidecar"
        );
        let platform = deno_platform().expect("deno platform");
        assert_eq!(
            spec.url,
            format!(
                "https://github.com/denoland/deno/releases/download/v2.9.6/deno-{platform}.zip"
            )
        );
        assert_eq!(
            spec.checksum_url,
            format!("{}.sha256sum", spec.url),
            "deno publishes one hash  name sidecar per asset"
        );
        assert_eq!(spec.executable, executable_name("deno"));
        assert_eq!(spec.bin_dirs, vec![PathBuf::from(".")]);
    }

    /// Deno release tags are prefixed `v`; the version must not leak into
    /// the URL unvalidated, and must be a full three-part pin.
    #[test]
    fn deno_spec_rejects_unvalidated_versions() {
        for bad in ["../../etc", "2.9.6 && rm -rf /", "v2.9.6", "2.9"] {
            assert!(
                resolve_runtime("deno", bad).is_err(),
                "{bad:?} must not resolve to a deno spec"
            );
        }
    }

    /// The per-asset sidecar exists only from v2.0.1; older releases must not
    /// reference a sidecar that 404s (the v1.46.0 regression) and must fall
    /// back to TLS-only instead.
    #[test]
    fn deno_legacy_versions_fall_back_to_tls_only() {
        for legacy in ["1.46.0", "1.48.0", "2.0.0"] {
            let spec = resolve_runtime("deno", legacy).expect("legacy deno resolves");
            assert_eq!(
                spec.checksum_url, "",
                "{legacy} publishes no archive checksum and must not fetch one"
            );
        }
        for modern in ["2.0.1", "2.9.6"] {
            let spec = resolve_runtime("deno", modern).expect("modern deno resolves");
            assert!(
                spec.checksum_url.ends_with(".zip.sha256sum"),
                "{modern} should verify against the sidecar, got {}",
                spec.checksum_url
            );
        }
    }

    /// Bun release tags are prefixed `bun-v`; the version must not leak into
    /// the URL unvalidated.
    #[test]
    fn bun_spec_rejects_unvalidated_versions() {
        for bad in ["../../etc", "1.3.14 && rm -rf /", "v1.3.14", "1.3"] {
            assert!(
                resolve_runtime("bun", bad).is_err(),
                "{bad:?} must not resolve to a bun spec"
            );
        }
    }

    // ── Go spec resolution ────────────────────────────────────────────────────

    #[test]
    fn go_spec_uses_golang_org_urls_and_bin_dir() {
        let spec = resolve_runtime("go", "1.26.5").expect("go resolves");

        assert_eq!(spec.tool, "go");
        assert_eq!(spec.version, "1.26.5");
        assert_eq!(spec.executable, executable_name("go"));
        assert_eq!(spec.bin_dirs, vec![PathBuf::from("bin")]);
        // The URL names the platform file, whichever host we run on.
        let filename = spec.url.rsplit('/').next().expect("url has a filename");
        assert!(
            filename.starts_with("go1.26.5."),
            "unexpected go url: {}",
            spec.url
        );
        match env::consts::OS {
            "linux" => assert!(filename.contains(".linux-"), "got {filename}"),
            "macos" => assert!(filename.contains(".darwin-"), "got {filename}"),
            "windows" => assert!(filename.contains(".windows-"), "got {filename}"),
            _ => {}
        }
        assert!(
            spec.checksum_url.is_empty(),
            "go has no checksum document; the digest is carried directly"
        );
        // The digest is resolved from the network; a pure spec check must not
        // assert on it, only that the field exists for a fetched asset.
        let _ = spec.expected_sha256;
    }

    // ── Go release cache ──────────────────────────────────────────────────────

    #[test]
    fn go_cache_round_trips_and_respects_the_ttl() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("go-release-cache.json");
        let asset = GoAsset {
            url: "https://go.dev/dl/go1.26.5.darwin-arm64.tar.gz".to_string(),
            sha256: "abcd".repeat(16),
        };

        write_go_cache(&path, "1.26.5", "darwin-arm64", &asset);
        let loaded =
            read_go_cache(&path, "1.26.5", "darwin-arm64").expect("fresh cache entry should hit");
        assert_eq!(loaded.url, asset.url);
        assert_eq!(loaded.sha256, asset.sha256);

        // Other platforms are preserved and a stale entry is a miss.
        assert!(read_go_cache(&path, "1.26.5", "linux-amd64").is_none());
        let mut cache: GoReleaseCache =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).expect("cache parses");
        cache
            .get_mut("1.26.5")
            .unwrap()
            .get_mut("darwin-arm64")
            .unwrap()
            .cached_at_secs = now_secs() - GO_CACHE_TTL_SECS - 1;
        fs::write(&path, serde_json::to_string(&cache).unwrap()).unwrap();
        assert!(read_go_cache(&path, "1.26.5", "darwin-arm64").is_none());
    }

    // ── Python checksum lookup ────────────────────────────────────────────────

    fn release(assets: &[(&str, &str)]) -> GithubRelease {
        GithubRelease {
            assets: assets
                .iter()
                .map(|(name, url)| GithubAsset {
                    name: name.to_string(),
                    browser_download_url: url.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn prefers_the_per_archive_sidecar_over_the_combined_manifest() {
        let rel = release(&[
            (
                "cpython-3.14.6+20260728-aarch64-apple-darwin-install_only.tar.gz",
                "https://example.invalid/a.tar.gz",
            ),
            (
                "cpython-3.14.6+20260728-aarch64-apple-darwin-install_only.tar.gz.sha256",
                "https://example.invalid/a.sha256",
            ),
            ("SHA256SUMS", "https://example.invalid/SHA256SUMS"),
        ]);

        assert_eq!(
            checksum_url_for(
                &rel,
                "cpython-3.14.6+20260728-aarch64-apple-darwin-install_only.tar.gz"
            )
            .as_deref(),
            Some("https://example.invalid/a.sha256")
        );
    }

    /// Newer python-build-standalone releases dropped the sidecars; the
    /// combined manifest must be picked up instead, or installs of current
    /// releases fail with "no matching checksum".
    #[test]
    fn falls_back_to_the_combined_sha256sums_manifest() {
        let rel = release(&[
            (
                "cpython-3.14.6+20260728-aarch64-apple-darwin-install_only.tar.gz",
                "https://example.invalid/a.tar.gz",
            ),
            ("SHA256SUMS", "https://example.invalid/SHA256SUMS"),
        ]);

        assert_eq!(
            checksum_url_for(
                &rel,
                "cpython-3.14.6+20260728-aarch64-apple-darwin-install_only.tar.gz"
            )
            .as_deref(),
            Some("https://example.invalid/SHA256SUMS")
        );

        let bare = release(&[(
            "cpython-3.14.6+20260728-aarch64-apple-darwin-install_only.tar.gz",
            "https://example.invalid/a.tar.gz",
        )]);
        assert_eq!(
            checksum_url_for(
                &bare,
                "cpython-3.14.6+20260728-aarch64-apple-darwin-install_only.tar.gz"
            ),
            None
        );
    }

    #[test]
    fn retries_on_decode_failure_before_succeeding() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test listener");
        listener
            .set_nonblocking(true)
            .expect("configure nonblocking listener");
        let addr = listener.local_addr().expect("listener address");
        let request_count = Arc::new(AtomicUsize::new(0));
        let request_count_for_server = Arc::clone(&request_count);

        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut served = 0usize;

            while served < 2 && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        served += 1;
                        request_count_for_server.fetch_add(1, Ordering::SeqCst);

                        let mut request = [0u8; 1024];
                        let _ = stream.read(&mut request);

                        let body = if served == 1 {
                            r#"[{"assets":[{"name":"cpython-3.11.7+"#
                        } else {
                            r#"[{"assets":[{"name":"cpython-3.11.7+x86_64-unknown-linux-gnu-install_only.tar.gz","browser_download_url":"https://example.invalid/python.tar.gz"}]}]"#
                        };
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        stream
                            .write_all(response.as_bytes())
                            .expect("write test response");
                        stream.flush().expect("flush test response");

                        // Keep the socket open until the client closes it:
                        // dropping it here can race ureq's body read, which
                        // panics on macOS instead of surfacing an error.
                        let mut drain = [0u8; 64];
                        while stream.read(&mut drain).is_ok_and(|read| read > 0) {}
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(err) => panic!("listener accept failed: {err}"),
                }
            }

            assert_eq!(served, 2, "expected two requests to reach the test server");
        });

        let url = format!("http://{addr}/releases");
        let releases = fetch_python_release_page(&url).expect("request should retry and succeed");

        server.join().expect("server thread should exit cleanly");
        assert_eq!(request_count.load(Ordering::SeqCst), 2);
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].assets.len(), 1);
    }
}

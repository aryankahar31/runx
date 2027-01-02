//! CLI routing and exit-code behaviour.
//!
//! runx dispatches `[run]` keys through clap's `external_subcommand`, so a bare
//! `runx dev` and a built-in `runx init` share one argument parser. That
//! arrangement is easy to break by accident — adding a subcommand silently
//! steals any `[run]` key with the same name — so the routing rules are pinned
//! here rather than left to manual checking.
//!
//! These tests use only `echo`-style commands and no `[runtimes]` section, so
//! nothing here touches the network.

use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

fn tmp() -> TempDir {
    tempfile::tempdir().expect("create temp dir")
}

/// Run the built binary in `dir` with an isolated cache.
///
/// `RUNX_HOME` is redirected so a test can never read or write the developer's
/// real `~/.runx`.
fn runx(dir: &Path, args: &[&str]) -> std::process::Output {
    let cache_home = dir.join(".runx-test-home");
    Command::new(env!("CARGO_BIN_EXE_runx"))
        .args(args)
        .current_dir(dir)
        .env("RUNX_HOME", &cache_home)
        .output()
        .expect("failed to run the runx binary")
}

fn config_path(dir: &Path) -> std::path::PathBuf {
    dir.join("runx.toml")
}

/// Write a `runx.toml` with the given `[run]` body and no runtimes.
fn write_config(dir: &Path, run_body: &str) {
    fs::write(config_path(dir), format!("[run]\n{run_body}")).expect("write runx.toml");
}

fn stdout_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

// ── Bare key dispatch ────────────────────────────────────────────────────────

/// The headline ergonomic: `runx dev` with no subcommand keyword. Breaking this
/// would break every documented example.
#[test]
fn bare_key_runs_the_matching_command() {
    let dir = tmp();
    write_config(dir.path(), "hello = \"echo MARKER_BARE\"\n");

    let output = runx(dir.path(), &["hello"]);
    assert!(
        stdout_of(&output).contains("MARKER_BARE"),
        "bare key should run the command, got:\n{}\n{}",
        stdout_of(&output),
        stderr_of(&output)
    );
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn explicit_run_subcommand_runs_the_command() {
    let dir = tmp();
    write_config(dir.path(), "hello = \"echo MARKER_EXPLICIT\"\n");

    let output = runx(dir.path(), &["run", "hello"]);
    assert!(stdout_of(&output).contains("MARKER_EXPLICIT"));
    assert_eq!(output.status.code(), Some(0));
}

/// A key colliding with a built-in subcommand must stay reachable via
/// `runx run <key>`, so adding subcommands never strands an existing project.
#[test]
fn reserved_name_key_is_reachable_through_run() {
    let dir = tmp();
    write_config(dir.path(), "init = \"echo MARKER_RESERVED\"\n");

    let output = runx(dir.path(), &["run", "init"]);
    assert!(
        stdout_of(&output).contains("MARKER_RESERVED"),
        "a shadowed key must remain runnable, got:\n{}",
        stdout_of(&output)
    );

    // And the user is told about the collision rather than left guessing.
    assert!(
        stderr_of(&output).contains("reserved"),
        "should warn about the reserved key, got:\n{}",
        stderr_of(&output)
    );
}

/// For the *bare* form the built-in subcommand wins, even when a `[run]` key
/// shares its name. `runx init` must behave as `init`, not run the script.
#[test]
fn builtin_wins_over_a_same_named_run_key() {
    let dir = tmp();
    write_config(dir.path(), "init = \"echo MARKER_SHOULD_NOT_RUN\"\n");

    let output = runx(dir.path(), &["init"]);

    assert!(
        !stdout_of(&output).contains("MARKER_SHOULD_NOT_RUN"),
        "the built-in must win for the bare form, got:\n{}",
        stdout_of(&output)
    );
    // `init` refuses to clobber the config that already exists here.
    assert!(
        stderr_of(&output).contains("already exists"),
        "expected the built-in init behaviour, got:\n{}",
        stderr_of(&output)
    );
}

// ── Argument handling ────────────────────────────────────────────────────────

/// Everything after `--` is passed through to the run command verbatim.
#[test]
fn passthrough_args_after_double_dash_reach_the_command() {
    let dir = tmp();
    write_config(dir.path(), "hello = \"echo MARKER\"\n");

    let output = runx(dir.path(), &["hello", "--", "--port", "3000"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(stdout.contains("MARKER"), "{stdout}");
    for fragment in ["--port", "3000"] {
        assert!(
            stdout.contains(fragment),
            "passthrough args must reach the command, missing {fragment:?}, got:\n{stdout}"
        );
    }
}

/// Passthrough appends to arguments the run command already carries, rather
/// than replacing them.
#[test]
fn passthrough_appends_to_arguments_already_in_the_command() {
    let dir = tmp();
    write_config(dir.path(), "dev = \"echo pre\"\n");

    let output = runx(dir.path(), &["dev", "--", "--port", "3000", "-o", "out"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    // Per-token containment: `cmd`'s echo prints the double-quoted form.
    for fragment in ["pre", "--port", "3000", "-o", "out"] {
        assert!(
            stdout.contains(fragment),
            "missing {fragment:?}, got:\n{stdout}"
        );
    }
}

/// Arguments with spaces, quotes and other shell specials survive the trip
/// intact. The assert uses containment because `cmd` on Windows echoes the
/// double-quoted form, but the characters themselves must be unmodified.
#[test]
fn passthrough_preserves_spaces_and_quotes() {
    let dir = tmp();
    write_config(dir.path(), "dev = \"echo MARKER\"\n");

    let output = runx(
        dir.path(),
        &["dev", "--", "a b", "it's", "$HOME", "*not-a-glob*"],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    for fragment in ["MARKER", "a b", "it's", "$HOME", "*not-a-glob*"] {
        assert!(
            stdout.contains(fragment),
            "missing {fragment:?}, got:\n{stdout}"
        );
    }
}

/// The explicit `runx run <key>` form passes arguments through identically.
#[test]
fn passthrough_works_with_explicit_run_subcommand() {
    let dir = tmp();
    write_config(dir.path(), "hello = \"echo MARKER\"\n");

    let output = runx(dir.path(), &["run", "hello", "--", "--port", "3000"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(stdout.contains("MARKER"), "{stdout}");
    for fragment in ["--port", "3000"] {
        assert!(
            stdout.contains(fragment),
            "missing {fragment:?}, got:\n{stdout}"
        );
    }
}

/// `npm run <script>` eats its own flag-style args (`--port` is a real npm
/// config key), so runx inserts npm's `--` separator before passthrough args.
/// A fake `npm` planted next to the fake node prints its argv: the separator
/// must sit between the script name and the forwarded args.
#[cfg(unix)]
#[test]
fn npm_run_gets_the_double_dash_separator_before_passthrough_args() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_reporting_node(&home);
    let spec = runx::runtime::resolve_runtime("node", "0.0.0").expect("offline spec");
    let npm = home
        .join("runtimes")
        .join("node")
        .join("0.0.0")
        .join(&spec.bin_dirs[0])
        .join("npm");
    fs::write(&npm, "#!/bin/sh\necho \"NPM_FAKE|$@\"\n").expect("write fake npm");
    fs::set_permissions(&npm, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("make fake npm executable");
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"npm run dev\"\n",
    )
    .expect("write runx.toml");

    let output = runx_with_home(
        dir.path(),
        &home,
        &["dev", "--", "--port", "4999", "-o", "out"],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("NPM_FAKE|run dev -- --port 4999 -o out"),
        "npm must receive the `--` separator before passthrough args:\n{stdout}"
    );
}

/// Without `--`, extra arguments are still rejected rather than silently
/// dropped, with a hint pointing at the passthrough syntax.
#[test]
fn extra_arguments_without_double_dash_are_rejected_with_a_hint() {
    let dir = tmp();
    write_config(dir.path(), "hello = \"echo MARKER\"\n");

    let output = runx(dir.path(), &["hello", "--port", "3000"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "bare extra args should fail rather than run the command"
    );

    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("--port 3000"),
        "error should quote the rejected args, got:\n{stderr}"
    );
    assert!(
        stderr.contains("--"),
        "error should hint at the `--` passthrough syntax, got:\n{stderr}"
    );
    assert!(
        !stdout_of(&output).contains("MARKER"),
        "the command must not run when arguments are rejected"
    );
}

// ── Errors and exit codes ────────────────────────────────────────────────────

#[test]
fn unknown_key_lists_available_commands_and_exits_one() {
    let dir = tmp();
    write_config(dir.path(), "build = \"echo b\"\ndev = \"echo d\"\n");

    let output = runx(dir.path(), &["nosuchkey"]);
    assert_eq!(output.status.code(), Some(1));

    let stderr = stderr_of(&output);
    assert!(stderr.contains("nosuchkey"), "should name the bad key");
    assert!(
        stderr.contains("build") && stderr.contains("dev"),
        "should list the available keys, got:\n{stderr}"
    );
}

/// The exit status of the underlying command must propagate, or `runx test` in
/// CI would report success for a failing suite.
#[test]
fn command_exit_status_propagates() {
    let dir = tmp();
    write_config(dir.path(), "fail = \"exit 42\"\n");

    let output = runx(dir.path(), &["fail"]);
    assert_eq!(
        output.status.code(),
        Some(42),
        "runx must exit with the command's own status"
    );
}

#[test]
fn missing_project_config_exits_one_with_a_hint() {
    let dir = tmp();
    // Deliberately no runx.toml and no version files anywhere in the tree.
    let output = runx(dir.path(), &["dev"]);

    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr_of(&output).contains("runx init"),
        "error should suggest `runx init`, got:\n{}",
        stderr_of(&output)
    );
}

// ── Built-ins ────────────────────────────────────────────────────────────────

#[test]
fn version_flag_reports_the_crate_version() {
    let dir = tmp();
    let output = runx(dir.path(), &["--version"]);

    assert_eq!(output.status.code(), Some(0));
    assert!(
        stdout_of(&output).contains(env!("CARGO_PKG_VERSION")),
        "--version should print the crate version, got:\n{}",
        stdout_of(&output)
    );
}

#[test]
fn no_arguments_prints_help_and_succeeds() {
    let dir = tmp();
    let output = runx(dir.path(), &[]);

    assert_eq!(output.status.code(), Some(0));
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("runx") && stdout.contains("init"),
        "help should mention the binary and its subcommands, got:\n{stdout}"
    );
}

// ── Completions ──────────────────────────────────────────────────────────────

/// Completion scripts are generated offline for every shell clap knows; the
/// script must reference the binary name so shells can find the right command.
#[test]
fn completions_generate_a_script_for_known_shells() {
    let dir = tmp();
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        let output = runx(dir.path(), &["completions", shell]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "completions {shell} should succeed"
        );
        assert!(
            stdout_of(&output).contains("runx"),
            "completions {shell} should reference runx, got:\n{}",
            stdout_of(&output)
        );
    }

    let unknown = runx(dir.path(), &["completions", "csh"]);
    assert_ne!(
        unknown.status.code(),
        Some(0),
        "unknown shells are rejected"
    );
}

#[test]
fn init_refuses_to_overwrite_an_existing_config() {
    let dir = tmp();
    write_config(dir.path(), "dev = \"echo original\"\n");

    let output = runx(dir.path(), &["init"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr_of(&output).contains("already exists"),
        "should refuse rather than clobber, got:\n{}",
        stderr_of(&output)
    );

    let contents = fs::read_to_string(config_path(dir.path())).unwrap();
    assert!(
        contents.contains("echo original"),
        "the existing config must be left untouched"
    );
}

/// `runx init` output must itself be valid and immediately runnable.
#[test]
fn generated_starter_config_is_usable() {
    let dir = tmp();
    let init = runx(dir.path(), &["init"]);
    assert_eq!(init.status.code(), Some(0));

    let contents = fs::read_to_string(config_path(dir.path())).expect("config written");
    assert!(contents.contains("[run]"), "starter config needs a [run]");
    assert!(
        contents.contains("[runtimes]"),
        "starter config should show a [runtimes] example"
    );
}

// ── Isolation guarantees ─────────────────────────────────────────────────────

/// runx must never touch shell startup files or the ambient environment. This
/// is the stated differentiator against nvm/asdf, so it is worth asserting.
#[test]
fn running_a_command_writes_nothing_outside_the_cache() {
    let dir = tmp();
    write_config(dir.path(), "hello = \"echo MARKER\"\n");

    let before: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|entry| entry.ok().map(|e| e.file_name()))
        .collect();

    let output = runx(dir.path(), &["hello"]);
    assert!(stdout_of(&output).contains("MARKER"));

    let after: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|entry| entry.ok().map(|e| e.file_name()))
        .filter(|name| name != ".runx-test-home")
        .collect();

    assert_eq!(
        before.len(),
        after.len(),
        "running a command must not create files in the project directory"
    );
}

/// The command runs with the project directory as its working directory, so
/// relative paths in scripts behave as the user expects.
#[test]
fn command_runs_in_the_project_directory() {
    let dir = tmp();
    write_config(dir.path(), "pwd = \"echo MARKER > produced.txt\"\n");

    let output = runx(dir.path(), &["pwd"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(
        dir.path().join("produced.txt").is_file(),
        "the command should run with the project dir as cwd"
    );
}

/// Config in a parent directory is found from a subdirectory, matching how
/// cargo, npm and git locate their config.
#[test]
fn finds_config_in_a_parent_directory() {
    let dir = tmp();
    write_config(dir.path(), "hello = \"echo MARKER_PARENT\"\n");

    let nested = dir.path().join("src").join("deep");
    fs::create_dir_all(&nested).unwrap();

    let output = runx(&nested, &["hello"]);
    assert!(
        stdout_of(&output).contains("MARKER_PARENT"),
        "should walk up to find runx.toml, got:\n{}\n{}",
        stdout_of(&output),
        stderr_of(&output)
    );
}

// ── Multi-runtime projects ────────────────────────────────────────────────────
//
// These plant *executable* fake runtimes (shell scripts) at the exact cache
// layout `resolve_runtime` produces, so provisioning finds them cached and the
// child process actually executes them. Everything stays offline: node and
// bun specs are built purely from strings, and the fake versions (`0.0.0`)
// are never resolved against a release index.

/// Plant an executable fake runtime for `tool` at `home`, returning its root.
///
/// The body is a shell fragment run when the fake executable is invoked.
#[cfg(unix)]
fn plant_executable(home: &Path, tool: &str, version: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let spec = runx::runtime::resolve_runtime(tool, version).expect("spec is offline");
    let root = home.join("runtimes").join(tool).join(version);
    // A "." bin dir (bun, deno) is the root itself; join() would keep the
    // trailing dot, which create_dir_all rejects on macOS.
    let bin = if spec.bin_dirs[0] == std::path::Path::new(".") {
        root.clone()
    } else {
        root.join(&spec.bin_dirs[0])
    };
    fs::create_dir_all(&bin).expect("create bin dir");

    let exe = bin.join(&spec.executable);
    fs::write(&exe, format!("#!/bin/sh\n{body}\n")).expect("write fake executable");
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).expect("make executable");

    let receipt = format!(
        r#"{{"tool":"{tool}","version":"{version}","installed_at_secs":0,
            "runx_version":"test","source_url":"https://example.invalid","sha256":null}}"#
    );
    fs::write(root.join(".runx-complete.json"), receipt).expect("write receipt");
    root
}

/// Plant a fake Python runtime without hitting the network.
///
/// `plant_executable` calls `resolve_runtime` which queries the GitHub API
/// for Python. This helper manually creates the same directory structure.
#[cfg(unix)]
fn plant_python(home: &Path, version: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let root = home.join("runtimes").join("python").join(version);
    let bin = root.join("bin");
    fs::create_dir_all(&bin).expect("create bin dir");

    let exe = bin.join("python");
    fs::write(&exe, format!("#!/bin/sh\n{body}\n")).expect("write fake executable");
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).expect("make executable");

    let receipt = format!(
        r#"{{"tool":"python","version":"{version}","installed_at_secs":0,
            "runx_version":"test","source_url":"https://example.invalid","sha256":null}}"#
    );
    fs::write(root.join(".runx-complete.json"), receipt).expect("write receipt");
    root
}

/// Plant a Python release cache so `resolve_runtime` doesn't hit the network.
/// Cache format: version -> platform -> {url, checksum_url, cached_at_secs}.
#[cfg(unix)]
fn plant_python_release_cache(home: &Path, version: &str) {
    let platforms = [
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "x86_64-apple-darwin",
        "aarch64-apple-darwin",
        "x86_64-pc-windows-msvc",
        "aarch64-pc-windows-msvc",
    ];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let platform_entries: Vec<String> = platforms
        .iter()
        .map(|p| {
            format!(
                r#""{p}": {{"url": "https://example.invalid/cpython.tgz",
                    "checksum_url": "https://example.invalid/cpython.tgz.sha256",
                    "cached_at_secs": {now}}}"#
            )
        })
        .collect();
    let json = format!(r#"{{"{version}": {{{}}}}}"#, platform_entries.join(", "));
    fs::write(home.join("python-release-cache.json"), json).expect("write python release cache");
}

/// Plant a Go release cache so `resolve_runtime` doesn't hit the network.
/// Cache format: version -> platform -> {url, sha256, cached_at_secs}.
#[cfg(unix)]
fn plant_go_release_cache(home: &Path, version: &str) {
    fs::create_dir_all(home).expect("create home dir");
    let platforms = [
        "linux-amd64",
        "linux-arm64",
        "darwin-amd64",
        "darwin-arm64",
        "windows-amd64",
        "windows-arm64",
    ];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let platform_entries: Vec<String> = platforms
        .iter()
        .map(|p| {
            format!(
                r#""{p}": {{"url": "https://example.invalid/go.tgz",
                    "sha256": "abcdef0123456789",
                    "cached_at_secs": {now}}}"#
            )
        })
        .collect();
    let json = format!(r#"{{"{version}": {{{}}}}}"#, platform_entries.join(", "));
    fs::write(home.join("go-release-cache.json"), json).expect("write go release cache");
}

/// The `npm run dev` failure mode, generalised: the run command invokes one
/// runtime (node, standing in for npm) while a second runtime (bun) is only
/// reached through the child's PATH. Both must be found.
#[cfg(unix)]
#[test]
fn multi_runtime_command_reaches_every_runtime_on_the_child_path() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_executable(&home, "node", "0.0.0", "echo FAKE_NODE");
    plant_executable(&home, "bun", "0.0.0", "echo FAKE_BUN");
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\nbun = \"0.0.0\"\n\n\
         [run]\ndev = \"node --version && bun --version\"\n",
    )
    .expect("write runx.toml");

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("FAKE_NODE"),
        "node must be on the child PATH:\n{stdout}"
    );
    assert!(
        stdout.contains("FAKE_BUN"),
        "bun must be on the child PATH even though the command only mentions node:\n{stdout}"
    );
}

/// The combined PATH is prepended to, never replacing, the user's system
/// PATH: system tools like git and make must keep working inside the child.
#[cfg(unix)]
#[test]
fn child_path_prepends_runtime_bins_and_keeps_the_system_path() {
    let dir = tmp();
    let home = dir.path().join("home");
    let node_root = plant_executable(&home, "node", "0.0.0", "echo x");
    let bun_root = plant_executable(&home, "bun", "0.0.0", "echo x");
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\nbun = \"0.0.0\"\n\n\
         [run]\ndev = \"echo \\\"$PATH\\\"\"\n",
    )
    .expect("write runx.toml");

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);

    let spec = runx::runtime::resolve_runtime("node", "0.0.0").expect("offline spec");
    let node_bin = node_root.join(&spec.bin_dirs[0]);
    assert!(
        stdout.contains(&node_bin.display().to_string()),
        "node bin dir must be on the child PATH:\n{stdout}"
    );
    let spec = runx::runtime::resolve_runtime("bun", "0.0.0").expect("offline spec");
    let bun_bin = bun_root.join(&spec.bin_dirs[0]);
    assert!(
        stdout.contains(&bun_bin.display().to_string()),
        "bun bin dir must be on the child PATH:\n{stdout}"
    );
    assert!(
        stdout.contains("/usr/bin") || stdout.contains("/bin"),
        "the system PATH must survive intact:\n{stdout}"
    );
}

// ── Auto-detection diagnostics ────────────────────────────────────────────────

/// A modern Bun project (bun.lock, no other metadata) is detected and
/// reported by doctor without touching the network.
#[test]
fn doctor_reports_auto_detected_project_runtimes() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts": {"dev": "next dev"}}"#,
    )
    .unwrap();

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(stdout.contains("Project runtimes detected"), "{stdout}");
    assert!(stdout.contains("bun"), "{stdout}");
    assert!(stdout.contains("bun.lock"), "{stdout}");
}

/// A modern Bun project (.bun-version + bun.lock + package.json with scripts, no node_modules)
/// auto-detected: the run command fails, and the hint is printed.
/// Uses .bun-version for offline resolution, bun.lock for PM detection in hint.
#[cfg(unix)]
#[test]
fn auto_detected_bun_missing_deps_prints_hint() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_executable(&home, "bun", "0.0.0", "exit 1");
    fs::write(dir.path().join(".bun-version"), "0.0.0\n").unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    // No runx.toml - auto-detection infers dev = "bun run dev"

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("bun install"),
        "auto-detected bun should hint at bun install, got:\n{stderr}"
    );
}

/// A mixed Python + Bun project is reported with both requirements and their
/// sources, plus a note that the open-ended Bun requirement resolves later.
#[test]
fn doctor_reports_multi_runtime_projects_with_sources() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(dir.path().join(".python-version"), "3.13\n").unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts": {"dev": "bun run spec"}}"#,
    )
    .unwrap();

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(stdout.contains("Project runtimes detected"), "{stdout}");
    assert!(stdout.contains("python"), "{stdout}");
    assert!(stdout.contains(".python-version"), "{stdout}");
    assert!(stdout.contains("bun"), "{stdout}");
    assert!(stdout.contains("bun.lock"), "{stdout}");
    assert!(
        stdout.contains("resolves to a concrete version"),
        "{stdout}"
    );
}

/// Detection and command inference are separate: a Go project has a valid
/// runtime requirement but no inferable command, and the error must say
/// exactly that instead of complaining about a package.json.
#[test]
fn go_project_without_inferable_command_errors_clearly() {
    let dir = tmp();
    fs::write(dir.path().join("go.mod"), "module m\n\ngo 1.22.5\n").unwrap();

    let output = runx(dir.path(), &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("go 1.22.5"),
        "should name the detection:\n{stderr}"
    );
    assert!(
        stderr.contains("Could not infer any run command"),
        "should separate detection from inference:\n{stderr}"
    );
    assert!(
        stderr.contains("runx init"),
        "should point at init:\n{stderr}"
    );
}

// ── Project working directory ────────────────────────────────────────────────
//
// Commands must execute in the directory the user invoked runx from. A
// directory with no project files that happens to sit under a configured
// ancestor must not silently run the ancestor's project — the regression
// these tests pin: every `runx dev` in a nested static directory ran the
// parent project's Vite app instead of staying put.
//
// The fake node binary doubles as the managed-runtime check: only runx's
// cached runtime prints NODE_FAKE, so the output proves both the runtime
// selection and the working directory.

/// Canonicalize a tempdir path so `$PWD` comparisons survive macOS's
/// `/var` → `/private/var` resolution.
#[cfg(unix)]
fn real_path(dir: &Path) -> String {
    fs::canonicalize(dir)
        .expect("canonicalize")
        .display()
        .to_string()
}

/// `dev = "node -e <anything>"`: the fake node prints its runtime marker, its
/// working directory and its arguments.
#[cfg(unix)]
const FAKE_NODE_DEV: &str = "dev = \"node -e x\"\n";

/// A cached fake node whose script reports `NODE_FAKE|<cwd>|<args>`.
#[cfg(unix)]
fn plant_reporting_node(home: &Path) {
    plant_executable(home, "node", "0.0.0", "echo \"NODE_FAKE|$PWD|$@\"");
}

/// Test A — running from a project executes the child in that project.
#[cfg(unix)]
#[test]
fn child_runs_in_the_project_directory() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_reporting_node(&home);
    fs::write(
        config_path(dir.path()),
        format!("[runtimes]\nnode = \"0.0.0\"\n\n[run]\n{FAKE_NODE_DEV}"),
    )
    .expect("write runx.toml");

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("NODE_FAKE"),
        "the managed runtime must run, not a system node:\n{stdout}"
    );
    assert!(
        stdout.contains(&real_path(dir.path())),
        "child must run in the project directory:\n{stdout}"
    );
}

/// Test B — sibling projects each run their own command in their own
/// directory; the second execution never reuses the first project.
#[cfg(unix)]
#[test]
fn sibling_projects_run_in_their_own_directories() {
    let root = tmp();
    let home = root.path().join("home");
    plant_reporting_node(&home);
    let projects = root.path().join("projects");
    for name in ["project-a", "project-b"] {
        let project = projects.join(name);
        fs::create_dir_all(&project).expect("create project");
        fs::write(
            project.join("runx.toml"),
            format!("[runtimes]\nnode = \"0.0.0\"\n\n[run]\n{FAKE_NODE_DEV}"),
        )
        .expect("write runx.toml");
    }

    for name in ["project-a", "project-b"] {
        let project = projects.join(name);
        let output = runx_with_home(&project, &home, &["dev"]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{name} stderr: {}",
            stderr_of(&output)
        );
        assert!(
            stdout_of(&output).contains(&real_path(&project)),
            "{name} must run in its own directory:\n{}",
            stdout_of(&output)
        );
    }
}

/// The core regression — a nested directory with no project files must not
/// silently adopt the configured ancestor: the child stays in the nested
/// directory and the ancestor sourcing is made explicit.
#[cfg(unix)]
#[test]
fn nested_directory_without_project_files_runs_in_place() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_reporting_node(&home);
    fs::write(
        config_path(dir.path()),
        format!("[runtimes]\nnode = \"0.0.0\"\n\n[run]\n{FAKE_NODE_DEV}"),
    )
    .expect("write runx.toml");
    let nested = dir.path().join("nested");
    fs::create_dir_all(&nested).expect("create nested dir");

    let output = runx_with_home(&nested, &home, &["dev"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains(&format!("|{}|", real_path(&nested))),
        "child must run in the invocation directory, not the ancestor:\n{stdout}"
    );
    assert!(
        !stdout.contains(&format!("|{}|", real_path(dir.path()))),
        "must not run the ancestor's project:\n{stdout}"
    );
    assert!(
        stderr_of(&output).contains("Note: using runtimes and commands from"),
        "ancestor sourcing must be explicit:\n{}",
        stderr_of(&output)
    );
}

/// Test C — `runx dev -- --port 4000` forwards the arguments after the
/// working-directory fix.
#[cfg(unix)]
#[test]
fn passthrough_arguments_reach_the_child_in_the_project_directory() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_reporting_node(&home);
    fs::write(
        config_path(dir.path()),
        format!("[runtimes]\nnode = \"0.0.0\"\n\n[run]\n{FAKE_NODE_DEV}"),
    )
    .expect("write runx.toml");

    let output = runx_with_home(dir.path(), &home, &["dev", "--", "--port", "4000"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    for fragment in ["--port", "4000"] {
        assert!(
            stdout.contains(fragment),
            "passthrough arg {fragment:?} must reach the child:\n{stdout}"
        );
    }
    assert!(
        stdout.contains(&real_path(dir.path())),
        "child must still run in the project directory:\n{stdout}"
    );
}

// ── Cache subcommands ────────────────────────────────────────────────────────
//
// These build a fake cache directly on disk rather than installing a real
// runtime, so they stay offline and fast. `runx cache` only reads directory
// structure and receipts, so a synthetic tree exercises the same code paths.

/// Create a plausible cached runtime under `home`, optionally marked complete.
fn plant_runtime(home: &Path, tool: &str, version: &str, complete: bool) -> std::path::PathBuf {
    let root = home.join("runtimes").join(tool).join(version);
    let bin = root.join(if cfg!(windows) { "." } else { "bin" });
    fs::create_dir_all(&bin).expect("create runtime dirs");

    let exe = if cfg!(windows) {
        format!("{tool}.exe")
    } else {
        tool.to_string()
    };
    // Enough bytes that the size report is non-zero.
    fs::write(bin.join(exe), vec![0u8; 4096]).expect("write fake executable");

    if complete {
        let receipt = format!(
            r#"{{"tool":"{tool}","version":"{version}","installed_at_secs":0,
                "runx_version":"test","source_url":"https://example.invalid","sha256":null}}"#
        );
        fs::write(root.join(".runx-complete.json"), receipt).expect("write receipt");
    }
    root
}

/// Run runx with an explicit cache home, outside any project.
fn runx_with_home(dir: &Path, home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_runx"))
        .args(args)
        .current_dir(dir)
        .env("RUNX_HOME", home)
        .output()
        .expect("failed to run the runx binary")
}

fn copy_runx_binary(dir: &Path) -> std::path::PathBuf {
    fs::create_dir_all(dir).expect("create PATH directory");
    let name = if cfg!(windows) { "runx.exe" } else { "runx" };
    let executable = dir.join(name);
    fs::copy(env!("CARGO_BIN_EXE_runx"), &executable).expect("copy runx binary");
    executable
}

fn runx_with_path(
    dir: &Path,
    home: &Path,
    args: &[&str],
    executable: &Path,
    path_dirs: &[std::path::PathBuf],
    mut launch: impl FnMut(&mut Command) -> std::io::Result<std::process::Output>,
) -> std::process::Output {
    let mut command = Command::new(executable);
    command
        .args(args)
        .current_dir(dir)
        .env("RUNX_HOME", home)
        .env(
            "PATH",
            std::env::join_paths(path_dirs).expect("join test PATH"),
        );

    // A concurrent fork can briefly inherit fs::copy's writable descriptor on Linux.
    let mut output = launch(&mut command);
    for delay in [5, 10, 20, 40, 80, 160] {
        if !matches!(&output, Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(delay));
        output = launch(&mut command);
    }
    output.expect("failed to run the copied runx binary")
}

#[test]
fn cache_list_reports_an_empty_cache_clearly() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();

    let output = runx_with_home(dir.path(), &home, &["cache", "list"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(
        stdout_of(&output).contains("No cached runtimes"),
        "got:\n{}",
        stdout_of(&output)
    );
}

#[test]
fn cache_list_shows_installed_runtimes_with_size() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_runtime(&home, "node", "20.11.0", true);
    plant_runtime(&home, "python", "3.11.7", true);

    let output = runx_with_home(dir.path(), &home, &["cache", "list"]);
    let stdout = stdout_of(&output);

    assert_eq!(output.status.code(), Some(0));
    assert!(
        stdout.contains("node") && stdout.contains("20.11.0"),
        "{stdout}"
    );
    assert!(
        stdout.contains("python") && stdout.contains("3.11.7"),
        "{stdout}"
    );
    assert!(stdout.contains("KiB"), "should report a size: {stdout}");
}

/// A runtime with no receipt is legacy or damaged; it must be listed and
/// flagged, not hidden, or the user cannot account for their disk usage.
#[test]
fn cache_list_flags_incomplete_runtimes() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_runtime(&home, "node", "18.0.0", false);

    let output = runx_with_home(dir.path(), &home, &["cache", "list"]);
    assert!(
        stdout_of(&output).contains("incomplete"),
        "an unreceipted runtime should be flagged: {}",
        stdout_of(&output)
    );
}

#[test]
fn list_is_an_alias_for_cache_list() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_runtime(&home, "node", "20.11.0", true);

    let output = runx_with_home(dir.path(), &home, &["list"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("node") && stdout.contains("20.11.0"),
        "{stdout}"
    );
}

#[test]
fn cache_dir_prints_the_runtimes_directory() {
    let dir = tmp();
    let home = dir.path().join("home");

    let output = runx_with_home(dir.path(), &home, &["cache", "dir"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        stdout_of(&output).trim(),
        home.join("runtimes").display().to_string()
    );

    let json = runx_with_home(dir.path(), &home, &["--json", "cache", "dir"]);
    let value: serde_json::Value = serde_json::from_str(&stdout_of(&json)).expect("json output");
    assert_eq!(value["path"], home.join("runtimes").display().to_string());
}

#[test]
fn cache_prune_dry_run_never_deletes() {
    let dir = tmp();
    let home = dir.path().join("home");
    let root = plant_runtime(&home, "node", "20.11.0", true);

    let output = runx_with_home(
        dir.path(),
        &home,
        &["cache", "prune", "--older-than", "1", "--dry-run"],
    );
    assert_eq!(output.status.code(), Some(0));
    assert!(
        stdout_of(&output).contains("Would remove"),
        "{}",
        stdout_of(&output)
    );
    assert!(root.is_dir(), "--dry-run must not delete the runtime");
}

#[test]
fn which_finds_the_cached_runtime_a_project_uses() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"20.11.0\"\n\n[run]\ndev = \"echo hi\"\n",
    )
    .expect("write runx.toml");
    let root = plant_runtime(&home, "node", "20.11.0", true);

    let output = runx_with_home(dir.path(), &home, &["which", "node"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let stdout = stdout_of(&output);
    let expected_executable = root
        .join(if cfg!(windows) { "." } else { "bin" })
        .join(if cfg!(windows) { "node.exe" } else { "node" });
    assert!(
        stdout.contains(&expected_executable.display().to_string()),
        "expected the cached executable {} in {stdout}",
        expected_executable.display()
    );
}

#[test]
fn which_selects_the_newest_complete_version_in_range() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::write(config_path(dir.path()), "[runtimes]\nnode = \"20\"\n").unwrap();
    plant_runtime(&home, "node", "20.9.0", true);
    plant_runtime(&home, "node", "20.10.0", true);
    plant_runtime(&home, "node", "20.11.0", false);
    plant_runtime(&home, "node", ".staging-20.12.0", true);
    plant_runtime(&home, "node", "21.0.0", true);
    plant_runtime(&home, "python", "20.13.0", true);

    let lookup = || {
        let output = runx_with_home(dir.path(), &home, &["--json", "which", "node"]);
        assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        json["version"].as_str().unwrap().to_owned()
    };
    assert_eq!(lookup(), "20.10.0");

    fs::write(
        dir.path().join("runx.lock"),
        "version = 1\n[runtimes.node]\nrequirement = \"20\"\nversion = \"20.9.0\"\n",
    )
    .unwrap();
    assert_eq!(lookup(), "20.9.0");

    // Changing the requirement invalidates the pin.
    fs::write(config_path(dir.path()), "[runtimes]\nnode = \"19\"\n").unwrap();
    let miss = runx_with_home(dir.path(), &home, &["which", "node"]);
    assert_eq!(miss.status.code(), Some(1));
    assert!(stderr_of(&miss).contains("No cached runtime satisfies node `19`"));
}

#[test]
fn which_explains_a_missing_runtime() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"20.11.0\"\n\n[run]\ndev = \"echo hi\"\n",
    )
    .expect("write runx.toml");

    let output = runx_with_home(dir.path(), &home, &["which", "node"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(stderr.contains("is not installed"), "{stderr}");
    assert!(stderr.contains("runx"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn exec_passes_arguments_as_argv_without_a_shell() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::write(config_path(dir.path()), "[runtimes]\nnode = \"0.0.0\"\n").expect("write runx.toml");
    plant_executable(&home, "node", "0.0.0", "printf 'ARG:%s\\n' \"$@\"");

    let output = runx_with_home(
        dir.path(),
        &home,
        &["exec", "--", "node", "hello", "$(whoami)"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let stdout = stdout_of(&output);
    assert!(stdout.contains("ARG:hello"), "{stdout}");
    assert!(
        stdout.contains("ARG:$(whoami)"),
        "arguments must not be shell-expanded: {stdout}"
    );
}

#[test]
fn upgrade_is_an_alias_for_self_update() {
    let dir = tmp();
    let output = runx(dir.path(), &["--offline", "upgrade"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr_of(&output).contains("--offline"),
        "{}",
        stderr_of(&output)
    );
}

#[test]
fn cache_size_totals_the_cache() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_runtime(&home, "node", "20.11.0", true);

    let output = runx_with_home(dir.path(), &home, &["cache", "size"]);
    let stdout = stdout_of(&output);

    assert_eq!(output.status.code(), Some(0));
    assert!(stdout.contains("1 runtime"), "{stdout}");
    assert!(stdout.contains("Total:"), "{stdout}");
}

/// Deleting every cached runtime is destructive and easy to mistype, so it must
/// be a dry run until explicitly confirmed.
#[test]
fn cache_clean_without_yes_deletes_nothing() {
    let dir = tmp();
    let home = dir.path().join("home");
    let root = plant_runtime(&home, "node", "20.11.0", true);

    let output = runx_with_home(dir.path(), &home, &["cache", "clean"]);
    let stdout = stdout_of(&output);

    assert_eq!(output.status.code(), Some(0));
    assert!(stdout.contains("Would remove"), "{stdout}");
    assert!(
        stdout.contains("--yes"),
        "should say how to confirm: {stdout}"
    );
    assert!(
        root.is_dir(),
        "the runtime must survive a run without --yes"
    );
}

#[test]
fn cache_clean_with_yes_removes_runtimes() {
    let dir = tmp();
    let home = dir.path().join("home");
    let root = plant_runtime(&home, "node", "20.11.0", true);

    let output = runx_with_home(dir.path(), &home, &["cache", "clean", "--yes"]);

    assert_eq!(output.status.code(), Some(0));
    assert!(!root.exists(), "the runtime should be deleted");
}

/// Age is measured from last use; a freshly planted runtime has an install
/// timestamp of 0 (the epoch) and so is prunable, but only with --yes.
#[test]
fn cache_prune_without_yes_deletes_nothing() {
    let dir = tmp();
    let home = dir.path().join("home");
    let root = plant_runtime(&home, "node", "20.11.0", true);

    let output = runx_with_home(dir.path(), &home, &["cache", "prune", "--older-than", "0"]);

    assert_eq!(output.status.code(), Some(0));
    assert!(
        stdout_of(&output).contains("Would remove"),
        "{}",
        stdout_of(&output)
    );
    assert!(root.is_dir(), "prune must not delete without --yes");
}

#[test]
fn cache_prune_spares_recently_used_runtimes() {
    let dir = tmp();
    let home = dir.path().join("home");
    let root = plant_runtime(&home, "node", "20.11.0", true);
    // Mark it as used right now.
    fs::write(
        root.join(".runx-last-used"),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .to_string(),
    )
    .unwrap();

    let output = runx_with_home(dir.path(), &home, &["cache", "prune", "--older-than", "30"]);

    assert_eq!(output.status.code(), Some(0));
    assert!(
        root.is_dir(),
        "a runtime used today must not be pruned at a 30-day threshold"
    );
    assert!(
        stdout_of(&output).contains("No runtimes unused"),
        "got:\n{}",
        stdout_of(&output)
    );
}

#[test]
fn cache_prune_with_yes_removes_stale_runtimes() {
    let dir = tmp();
    let home = dir.path().join("home");
    let root = plant_runtime(&home, "node", "20.11.0", true);

    let output = runx_with_home(
        dir.path(),
        &home,
        &["cache", "prune", "--older-than", "0", "--yes"],
    );

    assert_eq!(output.status.code(), Some(0));
    assert!(!root.exists(), "a stale runtime should be removed");
}

/// Cache commands must work anywhere, with no project config present.
#[test]
fn cache_commands_work_outside_a_project() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_runtime(&home, "node", "20.11.0", true);

    for args in [
        vec!["cache", "list"],
        vec!["cache", "size"],
        vec!["cache", "clean"],
        vec!["cache", "prune"],
        vec!["doctor"],
    ] {
        let output = runx_with_home(dir.path(), &home, &args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "`runx {}` should not require a project, stderr:\n{}",
            args.join(" "),
            stderr_of(&output)
        );
    }
}

// ── runx doctor ──────────────────────────────────────────────────────────────

/// A directory that looks like a runtime but holds no executable: the
/// fingerprint of a truncated install.
fn plant_broken_runtime(home: &Path, tool: &str, version: &str) -> std::path::PathBuf {
    let root = home.join("runtimes").join(tool).join(version);
    fs::create_dir_all(&root).expect("create runtime dirs");
    fs::write(root.join("partial-file"), vec![0u8; 8]).expect("write partial content");
    root
}

#[test]
fn doctor_reports_no_cache_as_healthy() {
    let dir = tmp();
    let home = dir.path().join("home");

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    assert!(stdout_of(&output).contains("no cache yet"));
}

#[test]
fn doctor_json_without_a_cache_keeps_stderr_empty() {
    let dir = tmp();
    let home = dir.path().join("home");

    let output = runx_with_home(dir.path(), &home, &["--json", "doctor"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout must be valid JSON");
    assert_eq!(report["healthy"], serde_json::json!(true));
    assert_eq!(report["runtimes"], serde_json::json!([]));
    assert!(output.stderr.is_empty(), "stderr: {}", stderr_of(&output));
}

#[test]
fn doctor_warns_only_for_a_singular_top_level_runtime_table() {
    let dir = tmp();
    let home = dir.path().join("home");
    let config = dir.path().join("runx.toml");
    let singular = "[runtime]\nnode = \"20.11.0\"\n[run]\ndev = \"echo OK\"\n";
    for (raw, expected) in [
        (singular, true),
        ("[runtimes]\nnode = \"20.11.0\"\n", false),
        ("[runtime]\nnode = \"20.11.0\"\n[runtimes]\n", false),
        ("# [runtime]\n[run]\nruntime = \"echo OK\"\n", false),
        ("runtime = \"node\"\n[run]\ndev = \"echo OK\"\n", false),
    ] {
        fs::write(&config, raw).unwrap();
        let human = runx_with_home(dir.path(), &home, &["doctor"]);
        assert_eq!(human.status.code(), Some(0), "{raw}: {}", stderr_of(&human));
        let advice = "Did you mean [runtimes] instead of [runtime]?";
        assert_eq!(stdout_of(&human).contains(advice), expected, "{raw}");

        let json = runx_with_home(dir.path(), &home, &["--json", "doctor"]);
        assert_eq!(json.status.code(), Some(0), "{raw}: {}", stderr_of(&json));
        let report: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
        assert_eq!(report["healthy"], true);
        let notes = report["notes"].as_array().unwrap();
        assert_eq!(
            notes
                .iter()
                .any(|note| note.as_str().is_some_and(|s| s.contains(advice))),
            expected,
            "{raw}"
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), raw);
    }
    fs::write(&config, singular).unwrap();
    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stdout_of(&output).lines().last(), Some("OK"));
    assert!(!stdout_of(&output).contains("Did you mean [runtimes]"));
}

#[test]
fn doctor_healthy_cache_exits_zero() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_runtime(&home, "node", "20.11.0", true);

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(stdout.contains("node 20.11.0"), "{stdout}");
    assert!(stdout.contains("everything looks healthy"), "{stdout}");
}

#[test]
fn doctor_warns_when_multiple_runx_binaries_are_on_path() {
    let dir = tmp();
    let home = dir.path().join("home");
    let current_dir = dir.path().join("current-bin");
    let other_dir = dir.path().join("other-bin");
    let current = copy_runx_binary(&current_dir);
    let other = copy_runx_binary(&other_dir);

    let output = runx_with_path(
        dir.path(),
        &home,
        &["doctor"],
        &current,
        &[current_dir, other_dir],
        Command::output,
    );
    let stdout = stdout_of(&output);

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    assert!(
        stdout.contains("Warning: Multiple `runx` binaries found on PATH:"),
        "missing duplicate warning:\n{stdout}"
    );
    // Windows temp paths can use short names while doctor prints canonical paths.
    let current = fs::canonicalize(current).unwrap();
    let other = fs::canonicalize(other).unwrap();
    assert!(
        stdout.contains(&format!("{} (currently running)", current.display())),
        "current executable was not identified:\n{stdout}"
    );
    assert!(
        stdout.contains(&other.display().to_string()),
        "second executable was not listed:\n{stdout}"
    );
    assert!(
        stdout
            .contains("This can cause version mismatches. Consider removing unused installations."),
        "missing cleanup advice:\n{stdout}"
    );
    assert!(stdout.contains("everything looks healthy"), "{stdout}");
}

// On Linux, a writer inherited by a concurrent child can outlive fs::copy.
#[cfg(target_os = "linux")]
#[test]
fn doctor_runs_a_copied_binary_after_a_transient_open_writer() {
    let dir = tmp();
    let bin_dir = dir.path().join("bin");
    let executable = copy_runx_binary(&bin_dir);
    let mut writer = Some(
        fs::OpenOptions::new()
            .write(true)
            .open(&executable)
            .unwrap(),
    );
    let mut attempts = 0;
    let output = runx_with_path(
        dir.path(),
        &dir.path().join("home"),
        &["doctor"],
        &executable,
        &[bin_dir],
        |command| {
            attempts += 1;
            let result = command.output();
            if attempts == 1 {
                // Release only after this helper's first launch really returned ETXTBSY.
                assert_eq!(
                    result.as_ref().unwrap_err().kind(),
                    std::io::ErrorKind::ExecutableFileBusy
                );
                drop(writer.take());
            }
            result
        },
    );
    assert!(attempts >= 2, "expected a retry after the busy launch");
    assert!(output.status.success(), "{}", stderr_of(&output));
}

#[test]
fn doctor_does_not_warn_when_only_one_runx_binary_is_on_path() {
    let dir = tmp();
    let home = dir.path().join("home");
    let bin_dir = dir.path().join("bin");
    let executable = copy_runx_binary(&bin_dir);

    let output = runx_with_path(
        dir.path(),
        &home,
        &["doctor"],
        &executable,
        &[bin_dir],
        Command::output,
    );
    let stdout = stdout_of(&output);

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    assert!(
        !stdout.contains("Multiple `runx` binaries found on PATH"),
        "a single binary should not trigger the warning:\n{stdout}"
    );
}

/// Doctor must show the exact PATH it would prepend for the current project's
/// runtimes, answering "why is the wrong version running" directly.
#[test]
fn doctor_shows_resolved_path_for_project_runtimes() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_runtime(&home, "node", "20.11.0", true);
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"20.11.0\"\n\n[run]\nbench = \"echo x\"\n",
    )
    .expect("write runx.toml");

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    // Derive the expected bin dir from the same source of truth the binary
    // uses: node's Windows layout has no `bin` subdirectory (the exe sits at
    // the install root), so hardcoding `.../bin` fails on Windows.
    let spec = runx::runtime::resolve_runtime("node", "20.11.0").expect("node resolves");
    // Reuse the library's root builder, joining components one at a time: a
    // single `join("node/20.11.0")` would keep the forward slashes on Windows
    // while the binary's construction yields backslashes.
    let root = runx::cache::runtime_root_in(&home, &spec.tool, &spec.version);
    let expected = format!(
        "Resolved PATH for `node`: {}",
        root.join(&spec.bin_dirs[0]).display()
    );
    assert!(
        stdout.contains(&expected),
        "expected:\n{expected}\nstdout:\n{stdout}"
    );
}

/// A runtime the project asks for but that is not cached is not fabricated:
/// doctor is diagnostic and must not resolve ranges or hint at downloads.
#[test]
fn doctor_skips_resolved_path_for_missing_runtimes() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_runtime(&home, "node", "20.11.0", true);
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"20.11.0\"\npython = \"3.11.7\"\n\n[run]\nbench = \"echo x\"\n",
    )
    .expect("write runx.toml");

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = stdout_of(&output);
    assert!(stdout.contains("Resolved PATH for `node`"), "{stdout}");
    assert!(
        !stdout.contains("Resolved PATH for `python`"),
        "an uncached runtime must not be reported as resolved:\n{stdout}"
    );
}

/// runtimes installed before the completion marker existed have a working
/// executable but no receipt; doctor must not scream at them, since they are
/// adopted automatically on next use.
#[test]
fn doctor_accepts_a_legacy_runtime_without_a_receipt() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_runtime(&home, "python", "3.11.7", false);

    // Python resolution normally consults the GitHub API to learn the asset
    // URLs. Plant a fresh release cache so this test stays offline, exactly
    // like the node tests: doctor only inspects the cache layout. The
    // `cached_at_secs` must be recent — the cache treats entries older than
    // 24h as stale and falls back to the network.
    let cache_file = home.join("python-release-cache.json");
    let platforms = [
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "x86_64-apple-darwin",
        "aarch64-apple-darwin",
        "x86_64-pc-windows-msvc",
        "aarch64-pc-windows-msvc",
    ];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after 1970")
        .as_secs();
    let entries = platforms
        .iter()
        .map(|platform| {
            format!(
                r#""{platform}": {{"url": "https://example.invalid/cpython.tgz",
                    "checksum_url": "https://example.invalid/cpython.tgz.sha256",
                    "cached_at_secs": {now}}}"#
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    fs::write(cache_file, format!(r#"{{"3.11.7": {{{entries}}}}}"#))
        .expect("write python release cache");

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    assert!(stdout_of(&output).contains("legacy install"));
}

#[test]
fn doctor_flags_a_truncated_runtime() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_broken_runtime(&home, "node", "20.11.0");

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        stderr_of(&output)
    );
    assert!(
        stderr_of(&output).contains("1 issue"),
        "stderr:\n{}",
        stderr_of(&output)
    );
}

#[test]
fn doctor_flags_empty_orphan_directories() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(home.join("runtimes").join("node").join("0.0.0")).unwrap();

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        stderr_of(&output)
    );
    assert!(
        stdout_of(&output).contains("empty orphan"),
        "stdout:\n{}",
        stdout_of(&output)
    );
}

/// Downloads abandoned for over the 1-hour grace period (a killed process, a
/// crash) must surface so `runx cache prune --yes` can reclaim the space.
#[cfg(unix)]
#[test]
fn doctor_flags_abandoned_staging_downloads() {
    let dir = tmp();
    let home = dir.path().join("home");
    let staging = home
        .join("runtimes")
        .join("node")
        .join(".staging-20.11.0-1-1-1");
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("fragment"), vec![0u8; 8]).unwrap();

    let older = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600);
    fs::File::open(&staging)
        .unwrap()
        .set_modified(older)
        .unwrap();

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        stderr_of(&output)
    );
    assert!(
        stdout_of(&output).contains("abandoned download"),
        "stdout:\n{}",
        stdout_of(&output)
    );
}

// ── doctor --verify ──────────────────────────────────────────────────────────

/// A runtime whose executable matches the digest recorded in its receipt must
/// pass `doctor --verify` explicitly, not just the presence check.
#[test]
fn doctor_verify_confirms_untouched_runtimes() {
    let dir = tmp();
    let home = tmp();
    let root = plant_runtime(home.path(), "node", "20.11.0", true);

    // Rewrite the receipt with a digest of the actual planted bytes.
    use sha2::{Digest as _, Sha256};
    let exe_path = if cfg!(windows) {
        root.join("node.exe")
    } else {
        root.join("bin/node")
    };
    let digest = {
        let bytes = fs::read(&exe_path).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        format!("{:x}", hasher.finalize())
    };
    fs::write(
        root.join(".runx-complete.json"),
        format!(
            r#"{{"tool":"node","version":"20.11.0","installed_at_secs":0,
                "runx_version":"test","source_url":"","sha256":null,
                "executable_sha256":"{digest}"}}"#
        ),
    )
    .unwrap();

    let output = runx_with_home(dir.path(), home.path(), &["doctor", "--verify"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(stdout.contains("(verified)"), "stdout:\n{stdout}");
}

/// Bytes replaced after install must fail `doctor --verify` — this is the
/// corruption case the fast check cannot see.
#[test]
fn doctor_verify_catches_tampered_executables() {
    let dir = tmp();
    let home = tmp();
    let root = plant_runtime(home.path(), "node", "20.11.0", true);

    // Record the digest of the original 4096 zero bytes…
    use sha2::{Digest as _, Sha256};
    let exe_path = if cfg!(windows) {
        root.join("node.exe")
    } else {
        root.join("bin/node")
    };
    let original = {
        let bytes = fs::read(&exe_path).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        format!("{:x}", hasher.finalize())
    };
    fs::write(
        root.join(".runx-complete.json"),
        format!(
            r#"{{"tool":"node","version":"20.11.0","installed_at_secs":0,
                "runx_version":"test","source_url":"","sha256":null,
                "executable_sha256":"{original}"}}"#
        ),
    )
    .unwrap();

    // …then swap the bytes.
    fs::write(&exe_path, b"tampered").unwrap();

    let output = runx_with_home(dir.path(), home.path(), &["doctor", "--verify"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "a tampered runtime must fail doctor --verify; stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("does not match the digest"),
        "stdout:\n{stdout}"
    );
}

/// Legacy receipts without an executable digest are reported as unverifiable
/// (a note), never as corruption.
#[test]
fn doctor_verify_reports_legacy_receipts_without_failing() {
    let dir = tmp();
    let home = tmp();
    plant_runtime(home.path(), "node", "20.11.0", true); // receipt has no digest field

    let output = runx_with_home(dir.path(), home.path(), &["doctor", "--verify"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("no recorded executable digest"),
        "stdout:\n{stdout}"
    );
}

/// Plain `doctor` stays fast and does NOT hash anything: a tampered runtime
/// with a valid marker still passes the default check (that is exactly why
/// `--verify` exists).
#[test]
fn plain_doctor_does_not_hash_executables() {
    let dir = tmp();
    let home = tmp();
    let root = plant_runtime(home.path(), "node", "20.11.0", true);

    use sha2::{Digest as _, Sha256};
    let exe_path = if cfg!(windows) {
        root.join("node.exe")
    } else {
        root.join("bin/node")
    };
    let original = {
        let bytes = fs::read(&exe_path).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        format!("{:x}", hasher.finalize())
    };
    fs::write(
        root.join(".runx-complete.json"),
        format!(
            r#"{{"tool":"node","version":"20.11.0","installed_at_secs":0,
                "runx_version":"test","source_url":"","sha256":null,
                "executable_sha256":"{original}"}}"#
        ),
    )
    .unwrap();
    fs::write(&exe_path, b"tampered").unwrap();

    let output = runx_with_home(dir.path(), home.path(), &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "plain doctor checks structure only; stderr: {}",
        stderr_of(&output)
    );
}

// ── --json / --quiet / --offline ─────────────────────────────────────────────

/// `--json` errors must be a single JSON object on stderr with an "error"
/// field, so CI can detect failure without parsing prose.
#[test]
fn json_mode_emits_machine_readable_errors() {
    let dir = tmp();
    fs::write(config_path(dir.path()), "[run]\ndev = \"echo hi\"\n").unwrap();
    let output = runx_with_home(dir.path(), dir.path(), &["--json", "nosuchkey"]);
    assert_eq!(output.status.code(), Some(1));

    let stderr = stderr_of(&output);
    let parsed: serde_json::Value = serde_json::from_str(&stderr)
        .unwrap_or_else(|err| panic!("stderr must be one JSON object ({err}):\n{stderr}"));
    let message = parsed["error"].as_str().expect("error must be a string");
    assert!(
        message.contains("nosuchkey"),
        "the error should name the bad key, got: {message}"
    );
}

/// `cache list --json` must emit valid JSON on stdout even when runx prints
/// informational lines elsewhere.
#[test]
fn json_cache_list_reports_runtimes() {
    let dir = tmp();
    let home = tmp();
    plant_runtime(home.path(), "node", "20.11.0", true);

    let output = runx_with_home(dir.path(), home.path(), &["--json", "cache", "list"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );

    let stdout = stdout_of(&output);
    let parsed: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|err| panic!("stdout must be JSON ({err}):\n{stdout}"));
    let runtimes = parsed["runtimes"].as_array().expect("runtimes array");
    assert_eq!(runtimes.len(), 1);
    assert_eq!(runtimes[0]["tool"], "node");
    assert_eq!(runtimes[0]["version"], "20.11.0");
    assert_eq!(runtimes[0]["complete"], true);
}

/// `doctor --json --verify` must report per-runtime verification status as
/// structured data, and stay healthy for untouched installs.
#[test]
fn json_doctor_verify_reports_statuses() {
    let dir = tmp();
    let home = tmp();
    let root = plant_runtime(home.path(), "node", "20.11.0", true);

    use sha2::{Digest as _, Sha256};
    let exe_path = if cfg!(windows) {
        root.join("node.exe")
    } else {
        root.join("bin/node")
    };
    let digest = {
        let bytes = fs::read(&exe_path).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        format!("{:x}", hasher.finalize())
    };
    fs::write(
        root.join(".runx-complete.json"),
        format!(
            r#"{{"tool":"node","version":"20.11.0","installed_at_secs":0,
                "runx_version":"test","source_url":"","sha256":null,
                "executable_sha256":"{digest}"}}"#
        ),
    )
    .unwrap();

    let output = runx_with_home(dir.path(), home.path(), &["--json", "doctor", "--verify"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );

    let stdout = stdout_of(&output);
    let parsed: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|err| panic!("stdout must be JSON ({err}):\n{stdout}"));
    assert_eq!(parsed["healthy"], true);
    assert_eq!(parsed["runtimes"][0]["status"], "verified");
}

/// A corrupted runtime must surface in `doctor --json --verify` both as
/// status "corrupt" and as a non-zero exit with a JSON error on stderr.
#[test]
fn json_doctor_verify_flags_corruption_and_fails() {
    let dir = tmp();
    let home = tmp();
    let root = plant_runtime(home.path(), "node", "20.11.0", true);

    use sha2::{Digest as _, Sha256};
    let exe_path = if cfg!(windows) {
        root.join("node.exe")
    } else {
        root.join("bin/node")
    };
    let original = {
        let bytes = fs::read(&exe_path).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        format!("{:x}", hasher.finalize())
    };
    fs::write(
        root.join(".runx-complete.json"),
        format!(
            r#"{{"tool":"node","version":"20.11.0","installed_at_secs":0,
                "runx_version":"test","source_url":"","sha256":null,
                "executable_sha256":"{original}"}}"#
        ),
    )
    .unwrap();
    fs::write(&exe_path, b"tampered").unwrap();

    let output = runx_with_home(dir.path(), home.path(), &["--json", "doctor", "--verify"]);
    assert_eq!(output.status.code(), Some(1));

    let body = serde_json::Value::Object(
        [(
            "body".to_string(),
            serde_json::Value::String(stdout_of(&output)),
        )]
        .into_iter()
        .collect(),
    );
    drop(body);
    let stdout_parsed: serde_json::Value = serde_json::from_str(&stdout_of(&output))
        .unwrap_or_else(|err| panic!("stdout must be JSON ({err})"));
    assert_eq!(stdout_parsed["healthy"], false);
    assert_eq!(stdout_parsed["runtimes"][0]["status"], "corrupt");

    let stderr = stderr_of(&output);
    let stderr_parsed: serde_json::Value = serde_json::from_str(&stderr)
        .unwrap_or_else(|err| panic!("stderr must be JSON ({err}):\n{stderr}"));
    assert!(
        stderr_parsed["error"]
            .as_str()
            .is_some_and(|m| m.contains("1 issue")),
        "stderr error should summarize the failure: {stderr}"
    );
}

/// `--quiet` suppresses runx's own lines but not the command's output or
/// exit code.
#[test]
fn quiet_mode_silences_banners_but_not_the_command() {
    let dir = tmp();
    let home = tmp();
    plant_runtime(home.path(), "node", "20.11.0", true);
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"20.11.0\"\n\n[run]\ndev = \"echo CHILD_OUTPUT\"\n",
    )
    .unwrap();

    let loud = runx_with_home(dir.path(), home.path(), &["run", "dev"]);
    assert!(
        stdout_of(&loud).contains("Using cached"),
        "human mode keeps the banner:\n{}",
        stdout_of(&loud)
    );

    let quiet = runx_with_home(dir.path(), home.path(), &["--quiet", "run", "dev"]);
    assert_eq!(quiet.status.code(), Some(0));
    let stdout = stdout_of(&quiet);
    assert!(
        !stdout.contains("Using cached") && !stdout.contains("Running"),
        "quiet mode must drop banners:\n{stdout}"
    );
    assert!(
        stdout.contains("CHILD_OUTPUT"),
        "quiet mode keeps child output:\n{stdout}"
    );
}

/// `--offline` must allow cached exact pins to run untouched.
#[test]
fn offline_mode_runs_cached_exact_pins() {
    let dir = tmp();
    let home = tmp();
    plant_runtime(home.path(), "node", "20.11.0", true);
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"20.11.0\"\n\n[run]\ndev = \"echo OFFLINE_OK\"\n",
    )
    .unwrap();

    let output = runx_with_home(dir.path(), home.path(), &["--offline", "run", "dev"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    assert!(stdout_of(&output).contains("OFFLINE_OK"));
}

/// `--offline` must fail fast and clearly for anything that would need the
/// network — here, an uncached runtime whose download is refused before any
/// HTTP happens.
#[test]
fn offline_mode_refuses_downloads() {
    let dir = tmp();
    let home = tmp();
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"20.11.0\"\n\n[run]\ndev = \"echo unreachable\"\n",
    )
    .unwrap();

    let output = runx_with_home(dir.path(), home.path(), &["--offline", "run", "dev"]);
    assert_eq!(output.status.code(), Some(1));
    let combined = format!("{}{}", stderr_of(&output), stdout_of(&output));
    assert!(
        combined.contains("--offline"),
        "the error must name the flag that caused it:\n{combined}"
    );
    // The refusal must happen before any download attempt.
    assert!(!combined.contains("Downloading"));
}

/// A tiny Node-shaped vendor archive, using the host's real archive/layout.
fn locked_node_fixture() -> (
    TempDir,
    TempDir,
    std::path::PathBuf,
    runx::runtime::RuntimeSpec,
) {
    use runx::{cache, downloader, extractor, lock, runtime};
    use std::io::Write;

    let project = tmp();
    let home = tmp();
    let spec = runtime::resolve_runtime("node", "20.11.0").unwrap();
    let relative_exe = spec.bin_dirs[0].join(&spec.executable);
    let archive_path = format!("node/{}", relative_exe.to_string_lossy().replace('\\', "/"));
    let bytes = b"fixture executable";
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(&mut header, &archive_path, &bytes[..])
        .unwrap();
    tar.append_data(&mut header, "node/support", &bytes[..])
        .unwrap();
    let tar = tar.into_inner().unwrap();
    let archive = match spec.archive_kind {
        runtime::ArchiveKind::TarGz => {
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(&tar).unwrap();
            encoder.finish().unwrap()
        }
        runtime::ArchiveKind::TarXz => {
            let mut encoder = xz2::write::XzEncoder::new(Vec::new(), 1);
            encoder.write_all(&tar).unwrap();
            encoder.finish().unwrap()
        }
        runtime::ArchiveKind::Zip => {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            zip.start_file(archive_path, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
            zip.start_file("node/support", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
            zip.finish().unwrap().into_inner()
        }
    };
    let download = home.path().join("download");
    fs::write(&download, archive).unwrap();
    let digest = downloader::sha256_file(&download).unwrap();
    let staging = cache::staging_dir(home.path(), &spec).unwrap();
    extractor::extract_archive(&download, &staging, spec.archive_kind).unwrap();
    fs::rename(download, staging.join(cache::CACHED_ARCHIVE)).unwrap();
    let root = cache::commit_runtime(home.path(), &staging, &spec, Some(digest.clone()), false)
        .unwrap()
        .root;
    let mut lockfile = lock::Lockfile::new();
    lockfile.record("node", "20.11.0", "20.11.0", &spec.url, Some(&digest));
    lockfile.save(project.path()).unwrap();
    fs::write(
        config_path(project.path()),
        "[runtimes]\nnode = \"20.11.0\"\n[run]\ncheck = \"echo LOCKED_CHILD_RAN\"\n",
    )
    .unwrap();
    (project, home, root, spec)
}

#[test]
fn matching_lock_runs_offline_but_inconsistent_url_fails() {
    use runx::lock;

    let (project, home, _, _) = locked_node_fixture();
    let matching = runx_with_home(project.path(), home.path(), &["--offline", "run", "check"]);
    assert_eq!(matching.status.code(), Some(0), "{}", stderr_of(&matching));
    assert!(stdout_of(&matching).contains("LOCKED_CHILD_RAN"));

    let mut lockfile = lock::Lockfile::load(project.path()).unwrap().unwrap();
    lockfile
        .runtimes
        .get_mut("node")
        .unwrap()
        .artifacts
        .get_mut(&lock::current_platform())
        .unwrap()
        .url = "https://example.invalid/different.tar.gz".into();
    lockfile.save(project.path()).unwrap();

    let mismatched = runx_with_home(project.path(), home.path(), &["--offline", "run", "check"]);
    assert_eq!(mismatched.status.code(), Some(1));
    assert!(stderr_of(&mismatched).contains("different artifact URL"));
    assert!(!stdout_of(&mismatched).contains("LOCKED_CHILD_RAN"));
}

#[cfg(unix)]
#[test]
fn matching_python_lock_runs_offline_without_release_cache() {
    use runx::lock;

    let project = tmp();
    let home = tmp();
    plant_python(home.path(), "3.12.3", "echo PYTHON_LOCKED");
    fs::write(
        config_path(project.path()),
        "[runtimes]\npython = \"3.12.3\"\n[run]\ncheck = \"python --version\"\n",
    )
    .unwrap();
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        other => panic!("unsupported test host: {other:?}"),
    };
    let url = format!(
        "https://github.com/astral-sh/python-build-standalone/releases/download/20240107/\
         cpython-3.12.3+20240107-{platform}-install_only.tar.gz"
    );
    let mut locked = lock::Lockfile::new();
    locked.record("python", "3.12.3", "3.12.3", &url, Some(&"a".repeat(64)));
    locked.save(project.path()).unwrap();

    let output = runx_with_home(project.path(), home.path(), &["--offline", "check"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    assert!(stdout_of(&output).contains("PYTHON_LOCKED"));
    assert!(!home.path().join("python-release-cache.json").exists());

    fs::write(
        config_path(project.path()),
        "[runtimes]\npython = \"3.11.9\"\n[run]\ncheck = \"python --version\"\n",
    )
    .unwrap();
    let stale = runx_with_home(project.path(), home.path(), &["--offline", "check"]);
    assert_ne!(stale.status.code(), Some(0));
    assert!(stderr_of(&stale).contains("using runx.toml"));
    assert!(!stdout_of(&stale).contains("PYTHON_LOCKED"));
}

#[test]
fn locked_cache_requires_authenticated_bytes_and_metadata() {
    use runx::{cache, downloader, lock};

    for case in [
        "valid",
        "hardlinked_usage_executable",
        "hardlinked_usage_lock",
        "zero_lock",
        "empty_lock",
        "wrong_lock",
        "unsupported_digest",
        "missing_platform",
        "tampered_archive",
        "tampered_executable",
        "tampered_support_file",
        "forged_receipt",
        "extra_file",
        "missing_digest",
        "missing_executable_digest",
        "missing_receipt",
        "invalid_receipt",
        "missing_archive",
        "unreadable_archive",
        "wrong_receipt",
    ] {
        let (project, home, root, spec) = locked_node_fixture();
        let marker = root.join(cache::COMPLETION_MARKER);
        let mut receipt = cache::read_receipt(&root).unwrap();
        let mut lockfile = lock::Lockfile::load(project.path()).unwrap().unwrap();
        let entry = lockfile.runtimes.get_mut("node").unwrap();
        let artifact = entry.artifacts.get_mut(&lock::current_platform()).unwrap();
        let executable = root.join(&spec.bin_dirs[0]).join(&spec.executable);
        let valid = matches!(
            case,
            "valid" | "hardlinked_usage_executable" | "hardlinked_usage_lock"
        );
        match case {
            "valid" => {}
            "hardlinked_usage_executable" => {
                fs::hard_link(&executable, root.join(cache::LAST_USED_MARKER)).unwrap()
            }
            "hardlinked_usage_lock" => fs::hard_link(
                lock::lock_path(project.path()),
                root.join(cache::LAST_USED_MARKER),
            )
            .unwrap(),
            "zero_lock" => artifact.sha256 = "0".repeat(64),
            "empty_lock" => artifact.sha256.clear(),
            "wrong_lock" => artifact.sha256 = "a".repeat(64),
            "unsupported_digest" => artifact.sha256 = "sha512:unsupported".into(),
            "missing_platform" => entry.artifacts.clear(),
            "tampered_archive" => fs::write(root.join(cache::CACHED_ARCHIVE), b"tampered").unwrap(),
            "tampered_executable" => fs::write(&executable, b"tampered").unwrap(),
            "tampered_support_file" => fs::write(root.join("support"), b"tampered").unwrap(),
            "forged_receipt" => {
                fs::write(&executable, b"tampered").unwrap();
                receipt.executable_sha256 = downloader::sha256_file(&executable);
            }
            "extra_file" => fs::write(root.join("injected-library"), b"tampered").unwrap(),
            "missing_digest" => receipt.sha256 = None,
            "missing_executable_digest" => receipt.executable_sha256 = None,
            "wrong_receipt" => receipt.sha256 = Some("b".repeat(64)),
            "missing_archive" => fs::remove_file(root.join(cache::CACHED_ARCHIVE)).unwrap(),
            "unreadable_archive" => {
                fs::remove_file(root.join(cache::CACHED_ARCHIVE)).unwrap();
                fs::create_dir(root.join(cache::CACHED_ARCHIVE)).unwrap();
            }
            "missing_receipt" | "invalid_receipt" => {}
            _ => unreachable!(),
        }
        lockfile.save(project.path()).unwrap();
        fs::write(&marker, serde_json::to_vec(&receipt).unwrap()).unwrap();
        if case == "missing_receipt" {
            fs::remove_file(&marker).unwrap();
        } else if case == "invalid_receipt" {
            fs::write(&marker, b"invalid JSON").unwrap();
        }
        for args in [
            ["--offline", "run", "check", "--locked"],
            ["--offline", "run", "--locked", "check"],
        ] {
            let output = runx_with_home(project.path(), home.path(), &args);
            assert_eq!(
                output.status.success(),
                valid,
                "{case} {args:?}: {}",
                stderr_of(&output)
            );
            assert_eq!(
                stdout_of(&output).contains("LOCKED_CHILD_RAN"),
                valid,
                "{case}"
            );
            assert!(!stdout_of(&output).contains("Downloading"), "{case}");
            if !valid {
                assert!(
                    !stderr_of(&output).contains("will not download"),
                    "must fail verification, not fall back to downloading: {case}"
                );
            }
        }
        if valid {
            assert_eq!(
                downloader::sha256_file(&executable),
                receipt.executable_sha256
            );
            assert_eq!(
                lock::Lockfile::load(project.path()).unwrap().unwrap(),
                lockfile
            );
        }
        if matches!(case, "valid" | "zero_lock" | "wrong_lock") {
            let output = runx_with_home(project.path(), home.path(), &["run", "check", "--locked"]);
            assert_eq!(
                output.status.success(),
                case == "valid",
                "{case}: {}",
                stderr_of(&output)
            );
            assert_eq!(
                stdout_of(&output).contains("LOCKED_CHILD_RAN"),
                case == "valid"
            );
        }
    }
}

#[test]
fn locked_install_is_verified_before_cache_publication() {
    use runx::{cache, lock};

    let (project, home, root, mut spec) = locked_node_fixture();
    let lockfile = lock::Lockfile::load(project.path()).unwrap().unwrap();
    let digest = &lockfile.runtimes["node"].artifacts[&lock::current_platform()].sha256;
    let staging = cache::staging_dir(home.path(), &spec).unwrap();
    fs::remove_dir(&staging).unwrap();
    fs::rename(&root, &staging).unwrap();
    spec.pin_digest(&"a".repeat(64));
    // Even a receipt claiming the locked digest cannot authorize other bytes.
    let err = cache::commit_runtime(home.path(), &staging, &spec, Some("a".repeat(64)), true)
        .unwrap_err();
    assert!(err.to_string().contains("SHA-256 mismatch"), "{err:#}");
    assert!(!root.exists(), "invalid artifact must never be published");
    spec.pin_digest(digest);
    fs::write(staging.join("support"), b"tampered").unwrap();
    let err = cache::commit_runtime(home.path(), &staging, &spec, Some(digest.clone()), true)
        .unwrap_err();
    assert!(err.to_string().contains("file digest mismatch"), "{err:#}");
    assert!(
        !root.exists(),
        "tampered extraction must never be published"
    );
    fs::write(staging.join("support"), b"fixture executable").unwrap();
    let cached =
        cache::commit_runtime(home.path(), &staging, &spec, Some(digest.clone()), true).unwrap();
    cache::verify_locked_artifact(&cached.root, &spec).unwrap();
}

#[cfg(unix)]
#[test]
fn locked_cache_rejects_link_mode_and_unreadable_file_changes() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    for case in ["symlink", "mode", "unreadable"] {
        let (project, home, root, _) = locked_node_fixture();
        let path = root.join("support");
        match case {
            "symlink" => {
                let copy = home.path().join("identical-bytes");
                fs::copy(&path, &copy).unwrap();
                fs::remove_file(&path).unwrap();
                symlink(copy, &path).unwrap();
            }
            "mode" => fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap(),
            "unreadable" => fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap(),
            _ => unreachable!(),
        }
        let output = runx_with_home(
            project.path(),
            home.path(),
            &["--offline", "run", "check", "--locked"],
        );
        assert!(!output.status.success(), "{case}: {}", stderr_of(&output));
        assert!(!stdout_of(&output).contains("LOCKED_CHILD_RAN"));
    }
}

// ── Missing-dependencies hint ────────────────────────────────────────────────

/// When a command fails and the project has package.json + a lockfile but no
/// node_modules, stderr must hint at `bun install`.
#[cfg(unix)]
#[test]
fn failed_command_with_missing_node_modules_suggests_bun_install() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_executable(&home, "node", "0.0.0", "exit 1");
    // Package with bun.lock but no node_modules.
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"exit 1\"\n",
    )
    .unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("bun install"),
        "should hint at bun install, got:\n{stderr}"
    );
}

/// Auto-detected bun: the run command is `bun run dev`, which fails because
/// the script's executable (e.g., tsx) is missing from node_modules.
/// The fake bun simulates this by exiting with 127.
/// Uses .bun-version for offline resolution, bun.lock for PM detection in hint.
#[cfg(unix)]
#[test]
fn auto_detected_bun_missing_deps_nested_failure_prints_hint() {
    let dir = tmp();
    let home = dir.path().join("home");
    // Fake bun that exits 127 to simulate "command not found" from nested script.
    plant_executable(&home, "bun", "0.0.0", "exit 127");
    fs::write(dir.path().join(".bun-version"), "0.0.0\n").unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"tsx server.ts"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    // No runx.toml - auto-detection infers dev = "bun run dev"

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(127));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("bun install"),
        "nested failure should hint at bun install, got:\n{stderr}"
    );
}

/// Same for npm: package-lock.json → `npm install`.
#[cfg(unix)]
#[test]
fn failed_command_with_missing_node_modules_suggests_npm_install() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_executable(&home, "node", "0.0.0", "exit 1");
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("package-lock.json"), "{}").unwrap();
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"exit 1\"\n",
    )
    .unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("npm install"),
        "should hint at npm install, got:\n{stderr}"
    );
}

/// Legacy bun.lockb also suggests bun install.
#[cfg(unix)]
#[test]
fn failed_command_with_missing_node_modules_suggests_bun_install_from_lockb() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_executable(&home, "node", "0.0.0", "exit 1");
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("bun.lockb"), "{}\n").unwrap();
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"exit 1\"\n",
    )
    .unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("bun install"),
        "should hint at bun install from bun.lockb, got:\n{stderr}"
    );
}

/// yarn.lock → yarn install.
#[cfg(unix)]
#[test]
fn failed_command_with_missing_node_modules_suggests_yarn_install() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_executable(&home, "node", "0.0.0", "exit 1");
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("yarn.lock"), "# yarn lockfile\n").unwrap();
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"exit 1\"\n",
    )
    .unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("yarn install"),
        "should hint at yarn install, got:\n{stderr}"
    );
}

/// pnpm-lock.yaml → pnpm install.
#[cfg(unix)]
#[test]
fn failed_command_with_missing_node_modules_suggests_pnpm_install() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_executable(&home, "node", "0.0.0", "exit 1");
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '6.0'\n",
    )
    .unwrap();
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"exit 1\"\n",
    )
    .unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("pnpm install"),
        "should hint at pnpm install, got:\n{stderr}"
    );
}

/// package.json without a recognized lockfile falls back to npm install.
#[cfg(unix)]
#[test]
fn failed_command_with_missing_node_modules_fallbacks_to_npm() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_executable(&home, "node", "0.0.0", "exit 1");
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"exit 1\"\n",
    )
    .unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("npm install"),
        "should fallback to npm install, got:\n{stderr}"
    );
}

/// No hint when node_modules already exists — dependencies are installed.
#[test]
fn failed_command_with_node_modules_does_not_hint() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::create_dir_all(dir.path().join("node_modules")).unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("dependencies are not installed"),
        "should not hint when node_modules exists:\n{stderr}"
    );
}

/// No hint when there's no package.json — not a JS project.
#[test]
fn failed_command_without_package_json_does_not_hint() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"exit 1\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("dependencies are not installed"),
        "should not hint for non-JS projects:\n{stderr}"
    );
}

// ── Proactive dependency hint (pre-execution check) ──────────────────────────

/// Real-world scenario: bun.lock + package.json + no node_modules, command
/// invokes a locally-installed binary that won't exist.  The hint must appear
/// in stderr, and the original exit code must be preserved.
#[test]
fn missing_deps_bun_lock_shows_hint_before_execution() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"exit 1\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("bun install"),
        "should hint at bun install, got:\n{stderr}"
    );
    assert!(
        stderr.contains("project dependencies are not installed"),
        "should show the dependency hint, got:\n{stderr}"
    );
}

/// npm lockfile variant.
#[test]
fn missing_deps_npm_lock_shows_hint_before_execution() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("package-lock.json"), "{}").unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"exit 1\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("npm install"),
        "should hint at npm install, got:\n{stderr}"
    );
}

/// pnpm lockfile variant.
#[test]
fn missing_deps_pnpm_lock_shows_hint_before_execution() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '6.0'\n",
    )
    .unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"exit 1\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("pnpm install"),
        "should hint at pnpm install, got:\n{stderr}"
    );
}

/// yarn lockfile variant.
#[test]
fn missing_deps_yarn_lock_shows_hint_before_execution() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("yarn.lock"), "# yarn lockfile\n").unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"exit 1\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("yarn install"),
        "should hint at yarn install, got:\n{stderr}"
    );
}

/// No lockfile at all falls back to npm.
#[test]
fn missing_deps_no_lockfile_falls_back_to_npm() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"exit 1\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("npm install"),
        "should fallback to npm install, got:\n{stderr}"
    );
}

#[test]
fn locked_hints_keep_the_command_key_as_one_argument() {
    let dir = tmp();
    write_config(
        dir.path(),
        r#"dev = "echo MARKER_DEV"
"two words" = "echo MARKER_SPACE"
'say "hi"' = "echo MARKER_QUOTE"
"don't" = "echo MARKER_APOSTROPHE"
"#,
    );

    for (key, shown, marker) in [
        ("dev", "dev", "MARKER_DEV"),
        ("two words", r#""two words""#, "MARKER_SPACE"),
        (r#"say "hi""#, r#""say \"hi\"""#, "MARKER_QUOTE"),
        ("don't", r#""don't""#, "MARKER_APOSTROPHE"),
    ] {
        let hint = format!("`runx run {shown} --locked`");
        for (args, code) in [(["--locked", key], 2), ([key, "--locked"], 1)] {
            let output = runx(dir.path(), &args);
            let stderr = stderr_of(&output);
            assert_eq!(output.status.code(), Some(code), "{args:?}: {stderr}");
            assert!(output.stdout.is_empty(), "{args:?}");
            assert!(!stderr.contains(marker), "{args:?}: {stderr}");
            assert!(stderr.contains(&hint), "{args:?}: {stderr}");
        }

        let output = runx(dir.path(), &["run", key, "--locked"]);
        assert!(output.status.success(), "{}", stderr_of(&output));
        assert!(stdout_of(&output).contains(marker), "{key}");
    }
}

#[test]
fn locked_before_the_key_suggests_the_explicit_run_form() {
    let dir = tmp();
    write_config(dir.path(), "dev = \"echo should-not-run\"\n");

    for args in [
        &["--locked", "dev"][..],
        &["--offline", "--locked", "dev"],
        &["--locked", "--quiet", "dev"],
    ] {
        let output = runx(dir.path(), args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty());
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("unexpected argument '--locked'"),
            "{stderr}"
        );
        assert!(stderr.contains("runx run dev --locked"), "{stderr}");
    }

    for args in [
        &["--locked"][..],
        &["--locked", "cache"],
        &["--unrelated", "--locked", "dev"],
        &["cache", "--locked", "dev"],
    ] {
        let output = runx(dir.path(), args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(!stderr_of(&output).contains("runx run "), "{args:?}");
    }
}

/// A runx flag placed after the command key must be named as such. The generic
/// "pass it after `--`" advice told users to forward `--install` to the child,
/// where it silently does nothing — found by using the released v0.6.1 binary.
#[test]
fn a_runx_flag_after_the_key_is_not_sent_to_the_child() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"exit 0\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev", "--install"]);
    assert!(!output.status.success());
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("runx --install dev"),
        "must give the working form, got:\n{stderr}"
    );
    assert!(
        !stderr.contains("-- --install"),
        "must not advise forwarding a runx flag to the child:\n{stderr}"
    );

    // `--locked` belongs to `run`, not the top level, so it needs the other
    // form. Pinned because advising `runx --locked dev` would not parse.
    let output = runx_with_home(dir.path(), &home, &["dev", "--locked"]);
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("runx run dev --locked"),
        "--locked needs the explicit run form, got:\n{stderr}"
    );

    // A genuine child argument still gets the passthrough advice.
    let output = runx_with_home(dir.path(), &home, &["dev", "--port"]);
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("runx dev -- --port"),
        "child arguments keep the passthrough hint, got:\n{stderr}"
    );
}

/// When node_modules exists but the command fails, the hint must NOT appear —
/// the failure is unrelated to missing dependencies.
#[test]
fn deps_present_command_fails_does_not_hint() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(dir.path().join("node_modules")).unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"exit 1"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"exit 1\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("dependencies are not installed"),
        "should not hint when node_modules exists:\n{stderr}"
    );
}

/// Exit code is preserved when deps are missing — the hint is diagnostic only,
/// it must not mask the original failure.
#[test]
fn missing_deps_preserves_exit_code() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"exit 42\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(
        output.status.code(),
        Some(42),
        "exit code must be preserved, stderr:\n{}",
        stderr_of(&output)
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("bun install"),
        "should still show hint, got:\n{stderr}"
    );
}

/// When the command succeeds despite missing deps, the hint still fires —
/// a real JS runtime (e.g. bun) can exit 0 even when the inner command
/// fails, so exit-code gating is unreliable.  Showing the hint when deps
/// are missing is always correct.
#[test]
fn missing_deps_command_succeeds_still_hints() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"echo ok\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(0));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("dependencies are not installed"),
        "should hint when deps are missing even if command succeeds:\n{stderr}"
    );
}

/// Regression: real bun can exit 0 even when the inner command fails (exit-code
/// re-mapping). The hint must fire regardless of the exit code when deps are
/// missing, because exit-code gating is unreliable for JS runtimes.
#[cfg(unix)]
#[test]
fn missing_deps_bun_exits_zero_still_hints() {
    let dir = tmp();
    let home = dir.path().join("home");
    // Fake bun that exits 0 — simulates real bun re-mapping a child's non-zero exit.
    plant_executable(&home, "bun", "0.0.0", "exit 0");
    fs::write(dir.path().join(".bun-version"), "0.0.0\n").unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"dev":"tsx server.ts"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(0));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("bun install"),
        "should hint at bun install even when bun exits 0, got:\n{stderr}"
    );
    assert!(
        stderr.contains("dependencies are not installed"),
        "should show the dependency hint, got:\n{stderr}"
    );
}

// ── `runx install` (Phase 1: npm only) ───────────────────────────────────────

/// Install detects npm from package-lock.json and skips when node_modules is
/// already up to date.
#[cfg(unix)]
#[test]
fn install_skips_when_deps_already_present() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(project.join("package-lock.json"), "{}").unwrap();
    // node_modules is newer than lockfile → skip.
    fs::create_dir(project.join("node_modules")).unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed (skip), stderr:\n{}",
        stderr_of(&output)
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("already installed"),
        "should report already installed, got:\n{stderr}"
    );
}

/// Install fails clearly when no lockfile is present.
#[test]
fn install_fails_without_lockfile() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        !output.status.success(),
        "install should fail without lockfile"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("No supported dependency manager"),
        "should give clear error, got:\n{stderr}"
    );
}

/// `runx dev` is completely unaffected by the install feature: same command,
/// same exit code, same output. This is the mandatory regression test.
#[test]
fn runx_dev_unchanged_by_install_feature() {
    let dir = tmp();
    write_config(dir.path(), "hello = \"echo RUNX_DEV_MARKER\"\n");

    let output = runx(dir.path(), &["hello"]);
    assert!(output.status.success());
    assert!(stdout_of(&output).contains("RUNX_DEV_MARKER"));
}

/// Install with a fake npm that creates node_modules when called with `ci`.
/// Verifies the install command actually invokes the package manager.
#[cfg(unix)]
#[test]
fn install_runs_npm_ci_via_managed_node() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(project.join("package-lock.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    // Plant a fake Node runtime with a fake `npm` that touches node_modules.
    let node_root = plant_executable(&home, "node", "0.0.0", "echo fake-node");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_npm = bin.join("npm");
    fs::write(
        &fake_npm,
        "#!/bin/sh\nif [ \"$1\" = \"ci\" ]; then\n  mkdir -p \"$PWD/node_modules\"\n  echo installed > \"$PWD/node_modules/.marker\"\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_npm, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join("node_modules/.marker").is_file(),
        "fake npm should have created node_modules/.marker"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress, got:\n{stderr}"
    );
    assert!(
        stderr.contains("Dependencies installed successfully"),
        "should show success, got:\n{stderr}"
    );
}

// ── `runx dev --install` (Phase 2) ───────────────────────────────────────────

/// The most important regression test: `runx dev` with no --install flag,
/// on a project with missing dependencies, must fail exactly the way it does
/// today — the child command fails with its own error. It must NOT silently
/// start installing dependencies.
#[cfg(unix)]
#[test]
fn runx_dev_without_install_flag_does_not_install_deps() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("package.json"),
        r#"{"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(project.join("package-lock.json"), "{}").unwrap();
    // No node_modules → deps are missing.
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo RUNX_NO_INSTALL_MARKER\"\n",
    )
    .unwrap();

    // Plant a fake Node.
    plant_executable(&home, "node", "0.0.0", "echo fake-node");

    let output = runx_with_home(&project, &home, &["dev"]);
    // Command succeeds (echo always exits 0) — but deps are still missing.
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("RUNX_NO_INSTALL_MARKER"),
        "command should run, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("Installing project dependencies"),
        "must NOT install when --install is not given:\n{stderr}"
    );
    // The hint should fire because deps are missing.
    assert!(
        stderr.contains("dependencies are not installed"),
        "should still hint about missing deps:\n{stderr}"
    );
}

/// `runx dev --install` on a clean Node project: installs deps, then runs
/// the command end to end.
#[cfg(unix)]
#[test]
fn runx_dev_with_install_flag_installs_and_runs() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(project.join("package-lock.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo RUNX_INSTALL_MARKER\"\n",
    )
    .unwrap();

    // Plant a fake Node with a fake npm that creates node_modules.
    let node_root = plant_executable(&home, "node", "0.0.0", "echo fake-node");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_npm = bin.join("npm");
    fs::write(
        &fake_npm,
        "#!/bin/sh\nif [ \"$1\" = \"ci\" ]; then\n  mkdir -p \"$PWD/node_modules\"\n  echo ok > \"$PWD/node_modules/.npm-done\"\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_npm, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        output.status.success(),
        "should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("RUNX_INSTALL_MARKER"),
        "command should run after install, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        project.join("node_modules/.npm-done").is_file(),
        "fake npm should have run and created node_modules"
    );
}

/// `runx dev --install` when deps are already installed skips install
/// and goes straight to running the command.
#[cfg(unix)]
#[test]
fn runx_dev_with_install_flag_skips_when_deps_present() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(project.join("package-lock.json"), "{}").unwrap();
    // node_modules exists and is newer → already installed.
    fs::create_dir(project.join("node_modules")).unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo RUNX_SKIP_INSTALL_MARKER\"\n",
    )
    .unwrap();

    plant_executable(&home, "node", "0.0.0", "echo fake-node");

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("RUNX_SKIP_INSTALL_MARKER"),
        "command should run, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("Installing project dependencies"),
        "should skip install when deps are present:\n{stderr}"
    );
}

/// `runx run dev --install` works via the explicit Run subcommand path.
#[cfg(unix)]
#[test]
fn runx_run_dev_with_install_flag() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(project.join("package-lock.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo RUNX_RUN_INSTALL_MARKER\"\n",
    )
    .unwrap();

    let node_root = plant_executable(&home, "node", "0.0.0", "echo fake-node");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_npm = bin.join("npm");
    fs::write(
        &fake_npm,
        "#!/bin/sh\nif [ \"$1\" = \"ci\" ]; then\n  mkdir -p \"$PWD/node_modules\"\n  echo ok > \"$PWD/node_modules/.npm-done\"\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_npm, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "run", "dev"]);
    assert!(
        output.status.success(),
        "should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("RUNX_RUN_INSTALL_MARKER"),
        "command should run, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
}

/// --install on a non-run command is rejected with a clear error.
#[test]
fn install_flag_rejected_on_non_run_command() {
    let dir = tmp();
    let output = runx(dir.path(), &["--install", "doctor"]);
    assert!(!output.status.success(), "--install on doctor should fail");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("--install can only be used with a run command key"),
        "should give clear error, got:\n{stderr}"
    );
}

// ── Python dependency support (Phase 3) ──────────────────────────────────────

/// Detects pyproject.toml and reports correct label.
#[cfg(unix)]
#[test]
fn install_detects_pyproject_toml() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("pyproject.toml"),
        "[project]\nname = \"demo\"\n",
    )
    .unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\npython = \"3.11.7\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();
    // Plant a fake Python so provision succeeds without hitting the network.
    plant_python(&home, "3.11.7", "exit 1");
    plant_python_release_cache(&home, "3.11.7");

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(!output.status.success(), "should fail (fake pip exits 1)");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("pip (pyproject.toml)"),
        "should detect pyproject.toml, got:\n{stderr}"
    );
}

/// Detects requirements.txt and reports correct label.
#[cfg(unix)]
#[test]
fn install_detects_requirements_txt() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("requirements.txt"), "flask\n").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\npython = \"3.11.7\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();
    plant_python(&home, "3.11.7", "exit 1");
    plant_python_release_cache(&home, "3.11.7");

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(!output.status.success());
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("pip (requirements.txt)"),
        "should detect requirements.txt, got:\n{stderr}"
    );
}

/// pyproject.toml wins over requirements.txt when both exist.
#[cfg(unix)]
#[test]
fn install_prefers_pyproject_over_requirements() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("pyproject.toml"), "[project]\n").unwrap();
    fs::write(project.join("requirements.txt"), "flask\n").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\npython = \"3.11.7\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();
    plant_python(&home, "3.11.7", "exit 1");
    plant_python_release_cache(&home, "3.11.7");

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(!output.status.success());
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("pip (pyproject.toml)"),
        "should prefer pyproject.toml, got:\n{stderr}"
    );
}

/// Skip install when .venv exists (Python deps already installed).
#[cfg(unix)]
#[test]
fn install_skips_python_when_dot_venv_exists() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("pyproject.toml"), "[project]\n").unwrap();
    fs::create_dir(project.join(".venv")).unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\npython = \"3.11.7\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();
    plant_python(&home, "3.11.7", "exit 0");
    plant_python_release_cache(&home, "3.11.7");

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "should succeed (skip), stderr:\n{}",
        stderr_of(&output)
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("already installed"),
        "should report already installed, got:\n{stderr}"
    );
}

/// The confirmed real-world scenario: a Python project with fastapi + uvicorn
/// as dependencies. Without installing, the command fails with "No module
/// named uvicorn". With --install, pip installs the deps first.
#[cfg(unix)]
#[test]
fn python_uvicorn_fastapi_scenario() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("pyproject.toml"),
        "[project]\nname = \"demo\"\nrequires-python = \">=3.11\"\n\n\
         [project.dependencies]\nfastapi = \">=0.100\"\nuvicorn = \">=0.23\"\n",
    )
    .unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\npython = \"3.11.7\"\n\n[run]\ndev = \"echo UVICORN_OK\"\n",
    )
    .unwrap();

    // Plant a fake Python that handles `python -m venv .venv` by creating a
    // venv directory structure with a fake pip that records install invocations.
    let py_root = plant_python(&home, "3.11.7", "");
    let bin = py_root.join("bin");
    fs::create_dir_all(&bin).unwrap();

    let fake_python = bin.join("python");
    fs::write(
        &fake_python,
        "#!/bin/sh\n\
         if [ \"$1\" = \"-m\" ] && [ \"$2\" = \"venv\" ]; then\n\
           venv_dir=\"$3\"\n\
           mkdir -p \"$venv_dir/bin\"\n\
           printf '#!/bin/sh\n\
if [ \"$1\" = \"install\" ]; then\n\
  mkdir -p \"$PWD/.venv\"\n\
  echo installed > \"$PWD/.venv/.deps\"\n\
fi\n' > \"$venv_dir/bin/pip\"\n\
           chmod +x \"$venv_dir/bin/pip\"\n\
           exit 0\n\
         fi\n\
         exit 0\n",
    )
    .unwrap();
    fs::set_permissions(&fake_python, fs::Permissions::from_mode(0o755)).unwrap();

    // Plant a Python release cache so resolve_runtime doesn't hit the network.
    plant_python_release_cache(&home, "3.11.7");

    // Without --install: hint fires because .venv doesn't exist.
    let output = runx_with_home(&project, &home, &["dev"]);
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("dependencies are not installed"),
        "should hint about missing deps, got:\n{stderr}"
    );

    // With --install: venv is created, deps installed, then command runs.
    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        output.status.success(),
        "should succeed with --install, stderr:\n{}",
        stderr_of(&output)
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        project.join(".venv/.deps").is_file(),
        "fake pip should have created .venv/.deps"
    );
}

/// Two projects sharing the same Python runtime version must have isolated
/// dependencies: installing into project A's .venv must not affect project B.
#[cfg(unix)]
#[test]
fn python_install_isolation_between_projects() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");

    // Project A: fastapi + uvicorn
    let proj_a = dir.path().join("proj_a");
    fs::create_dir_all(&proj_a).unwrap();
    fs::write(proj_a.join("requirements.txt"), "fastapi\nuvicorn\n").unwrap();
    fs::write(
        config_path(&proj_a),
        "[runtimes]\npython = \"3.11.7\"\n\n[run]\ncheck = \"echo A_OK\"\n",
    )
    .unwrap();

    // Project B: flask only
    let proj_b = dir.path().join("proj_b");
    fs::create_dir_all(&proj_b).unwrap();
    fs::write(proj_b.join("requirements.txt"), "flask\n").unwrap();
    fs::write(
        config_path(&proj_b),
        "[runtimes]\npython = \"3.11.7\"\n\n[run]\ncheck = \"echo B_OK\"\n",
    )
    .unwrap();

    // Fake Python: `python -m venv .venv` creates a venv with a fake pip
    // that writes installed package names into .venv/.deps.
    let py_root = plant_python(&home, "3.11.7", "");
    let bin = py_root.join("bin");
    fs::create_dir_all(&bin).unwrap();

    let fake_python = bin.join("python");
    fs::write(
        &fake_python,
        "#!/bin/sh\n\
         if [ \"$1\" = \"-m\" ] && [ \"$2\" = \"venv\" ]; then\n\
           venv_dir=\"$3\"\n\
           mkdir -p \"$venv_dir/bin\"\n\
           printf '#!/bin/sh\n\
if [ \"$1\" = \"install\" ] && [ \"$2\" = \"-r\" ]; then\n\
  mkdir -p \"$PWD/.venv\"\n\
  cat \"$3\" > \"$PWD/.venv/.deps\"\n\
elif [ \"$1\" = \"install\" ]; then\n\
  mkdir -p \"$PWD/.venv\"\n\
  shift\n\
  echo \"$@\" > \"$PWD/.venv/.deps\"\n\
fi\n' > \"$venv_dir/bin/pip\"\n\
           chmod +x \"$venv_dir/bin/pip\"\n\
           exit 0\n\
         fi\n\
         exit 0\n",
    )
    .unwrap();
    fs::set_permissions(&fake_python, fs::Permissions::from_mode(0o755)).unwrap();

    plant_python_release_cache(&home, "3.11.7");

    // Install deps for project A.
    let output = runx_with_home(&proj_a, &home, &["--install", "check"]);
    assert!(
        output.status.success(),
        "project A install should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(proj_a.join(".venv/.deps").is_file());

    // Install deps for project B.
    let output = runx_with_home(&proj_b, &home, &["--install", "check"]);
    assert!(
        output.status.success(),
        "project B install should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(proj_b.join(".venv/.deps").is_file());

    // Verify isolation: .deps files contain different content.
    let deps_a = fs::read_to_string(proj_a.join(".venv/.deps")).unwrap();
    let deps_b = fs::read_to_string(proj_b.join(".venv/.deps")).unwrap();
    assert_ne!(deps_a, deps_b, "projects must have isolated dependencies");
    assert!(
        deps_a.contains("fastapi"),
        "project A should have fastapi, got: {deps_a}"
    );
    assert!(
        deps_b.contains("flask"),
        "project B should have flask, got: {deps_b}"
    );

    // Both commands still run successfully.
    let out_a = runx_with_home(&proj_a, &home, &["check"]);
    assert!(
        stdout_of(&out_a).contains("A_OK"),
        "project A should output A_OK, got:\n{}",
        stdout_of(&out_a)
    );
    let out_b = runx_with_home(&proj_b, &home, &["check"]);
    assert!(
        stdout_of(&out_b).contains("B_OK"),
        "project B should output B_OK, got:\n{}",
        stdout_of(&out_b)
    );
}

/// Config-only pyproject.toml (no [build-system]): deps are extracted from
/// [project.dependencies] and installed individually — no `pip install -e .`.
#[cfg(unix)]
#[test]
fn python_config_only_pyproject_installs_deps() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    // pyproject.toml with dependencies but NO [build-system].
    fs::write(
        project.join("pyproject.toml"),
        "[project]\nname = \"mylib\"\n\n\
         [project.dependencies]\nrequests = \">=2.28\"\nclick = \">=8.0\"\n",
    )
    .unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\npython = \"3.11.7\"\n\n[run]\ncheck = \"echo OK\"\n",
    )
    .unwrap();

    let py_root = plant_python(&home, "3.11.7", "");
    let bin = py_root.join("bin");
    fs::create_dir_all(&bin).unwrap();

    let fake_python = bin.join("python");
    fs::write(
        &fake_python,
        "#!/bin/sh\n\
         if [ \"$1\" = \"-m\" ] && [ \"$2\" = \"venv\" ]; then\n\
           venv_dir=\"$3\"\n\
           mkdir -p \"$venv_dir/bin\"\n\
           printf '#!/bin/sh\n\
if [ \"$1\" = \"install\" ]; then\n\
  mkdir -p \"$PWD/.venv\"\n\
  shift\n\
  echo \"$@\" > \"$PWD/.venv/.deps\"\n\
fi\n' > \"$venv_dir/bin/pip\"\n\
           chmod +x \"$venv_dir/bin/pip\"\n\
           exit 0\n\
         fi\n\
         exit 0\n",
    )
    .unwrap();
    fs::set_permissions(&fake_python, fs::Permissions::from_mode(0o755)).unwrap();

    plant_python_release_cache(&home, "3.11.7");

    // Install should succeed: deps are extracted from pyproject.toml and pip
    // installs them as individual packages (not `pip install -e .`).
    let output = runx_with_home(&project, &home, &["--install", "check"]);
    assert!(
        output.status.success(),
        "should install deps from config-only pyproject.toml, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join(".venv/.deps").is_file(),
        "fake pip should have created .venv/.deps"
    );
    // Verify the correct deps were extracted and passed to pip.
    let deps = fs::read_to_string(project.join(".venv/.deps")).unwrap();
    assert!(
        deps.contains("requests"),
        "should install requests, got: {deps}"
    );
    assert!(deps.contains("click"), "should install click, got: {deps}");
    assert!(
        !deps.contains("-e"),
        "should NOT use -e flag for config-only pyproject.toml, got: {deps}"
    );
}

// ── Phase 4: Bun + Go dependency bootstrap ───────────────────────────────────

/// `runx --install dev` on a Bun project: fake bun creates node_modules,
/// then the command runs.
#[cfg(unix)]
#[test]
fn bun_install_scenario() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("bun.lock"), "{}\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nbun = \"0.0.0\"\n\n[run]\ndev = \"echo BUN_INSTALL_MARKER\"\n",
    )
    .unwrap();

    // Plant a fake bun that creates node_modules when invoked with "install".
    let bun_root = plant_executable(&home, "bun", "0.0.0", "");
    let fake_bun = bun_root.join("bun");
    fs::write(
        &fake_bun,
        "#!/bin/sh\n\
         if [ \"$1\" = \"install\" ]; then\n\
           mkdir -p \"$PWD/node_modules\"\n\
           echo ok > \"$PWD/node_modules/.bun-done\"\n\
         fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_bun, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        output.status.success(),
        "should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("BUN_INSTALL_MARKER"),
        "command should run after install, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        project.join("node_modules/.bun-done").is_file(),
        "fake bun should have created node_modules"
    );
}

/// Bun deps already installed (node_modules exists) → --install skips.
#[cfg(unix)]
#[test]
fn bun_deps_already_installed_skips() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("bun.lock"), "{}\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    // node_modules exists → deps are present.
    fs::create_dir(project.join("node_modules")).unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nbun = \"0.0.0\"\n\n[run]\ndev = \"echo BUN_SKIP_MARKER\"\n",
    )
    .unwrap();

    plant_executable(&home, "bun", "0.0.0", "echo fake-bun");

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("BUN_SKIP_MARKER"),
        "command should run, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("Installing project dependencies"),
        "should skip install when deps are present:\n{stderr}"
    );
}

/// Bun install fails → clear error message.
#[cfg(unix)]
#[test]
fn bun_install_failure_clear_error() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("bun.lock"), "{}\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nbun = \"0.0.0\"\n\n[run]\ndev = \"echo never\"\n",
    )
    .unwrap();

    let bun_root = plant_executable(&home, "bun", "0.0.0", "");
    let fake_bun = bun_root.join("bun");
    fs::write(
        &fake_bun,
        "#!/bin/sh\nif [ \"$1\" = \"install\" ]; then exit 1; fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_bun, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        !output.status.success(),
        "install failure should produce non-zero exit"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("bun install"),
        "should mention bun install in error:\n{stderr}"
    );
    assert!(stderr.contains("failed"), "should say failed:\n{stderr}");
}

/// `runx --install dev` on a Go project: fake go creates go.sum, then
/// the command runs.
#[cfg(unix)]
#[test]
fn go_mod_download_scenario() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("go.mod"), "module m\n\ngo 1.22.5\n").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\ngo = \"1.22.5\"\n\n[run]\ndev = \"echo GO_INSTALL_MARKER\"\n",
    )
    .unwrap();

    plant_go_release_cache(&home, "1.22.5");

    // Plant a fake go binary that creates go.sum on "mod download".
    let go_root = plant_executable(&home, "go", "1.22.5", "");
    let fake_go = go_root.join("bin").join("go");
    fs::write(
        &fake_go,
        "#!/bin/sh\n\
         if [ \"$1\" = \"mod\" ] && [ \"$2\" = \"download\" ]; then\n\
           touch \"$PWD/go.sum\"\n\
         fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_go, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        output.status.success(),
        "should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("GO_INSTALL_MARKER"),
        "command should run after install, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        project.join("go.sum").is_file(),
        "fake go should have created go.sum"
    );
}

/// Go deps already installed (go.sum exists) → --install skips.
#[cfg(unix)]
#[test]
fn go_deps_already_installed_skips() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("go.mod"), "module m\n\ngo 1.22.5\n").unwrap();
    // go.sum exists → deps are present.
    fs::write(project.join("go.sum"), "").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\ngo = \"1.22.5\"\n\n[run]\ndev = \"echo GO_SKIP_MARKER\"\n",
    )
    .unwrap();

    plant_go_release_cache(&home, "1.22.5");
    plant_executable(&home, "go", "1.22.5", "echo fake-go");

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("GO_SKIP_MARKER"),
        "command should run, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("Installing project dependencies"),
        "should skip install when deps are present:\n{stderr}"
    );
}

/// Go install fails → clear error message.
#[cfg(unix)]
#[test]
fn go_install_failure_clear_error() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("go.mod"), "module m\n\ngo 1.22.5\n").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\ngo = \"1.22.5\"\n\n[run]\ndev = \"echo never\"\n",
    )
    .unwrap();

    plant_go_release_cache(&home, "1.22.5");

    let go_root = plant_executable(&home, "go", "1.22.5", "");
    let fake_go = go_root.join("bin").join("go");
    fs::write(
        &fake_go,
        "#!/bin/sh\n\
         if [ \"$1\" = \"mod\" ] && [ \"$2\" = \"download\" ]; then\n\
           exit 1\n\
         fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_go, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        !output.status.success(),
        "install failure should produce non-zero exit"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("go mod download"),
        "should mention go mod download in error:\n{stderr}"
    );
    assert!(stderr.contains("failed"), "should say failed:\n{stderr}");
}

/// `runx --install dev` on a Deno project: fake deno creates a marker,
/// then the command runs.
#[cfg(unix)]
#[test]
fn deno_install_scenario() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("deno.lock"), "{}\n").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\ndeno = \"2.0.0\"\n\n[run]\ndev = \"echo DENO_INSTALL_MARKER\"\n",
    )
    .unwrap();

    let deno_root = plant_executable(&home, "deno", "2.0.0", "");
    let fake_deno = deno_root.join("deno");
    fs::write(
        &fake_deno,
        "#!/bin/sh\n\
         if [ \"$1\" = \"install\" ]; then\n\
           echo installed > \"$PWD/deno.lock\"\n\
         fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_deno, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        output.status.success(),
        "should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("DENO_INSTALL_MARKER"),
        "command should run after install, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        project.join("deno.lock").is_file(),
        "fake deno should have updated deno.lock"
    );
}

/// Deno deps already installed (deno.lock has content) -> --install skips.
#[cfg(unix)]
#[test]
fn deno_deps_already_installed_skips() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    // A lockfile with actual dependency entries means deps are installed.
    fs::write(
        project.join("deno.lock"),
        r#"{"https://deno.land/std@0.200.0/http/server.ts": "sha256-abc123"}"#,
    )
    .unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\ndeno = \"2.0.0\"\n\n[run]\ndev = \"echo DENO_SKIP_MARKER\"\n",
    )
    .unwrap();

    plant_executable(&home, "deno", "2.0.0", "echo fake-deno");

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("DENO_SKIP_MARKER"),
        "command should run, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("Installing project dependencies"),
        "should skip install when deps are present:\n{stderr}"
    );
}

/// Deno install fails -> clear error message.
#[cfg(unix)]
#[test]
fn deno_install_failure_clear_error() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("deno.lock"), "{}\n").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\ndeno = \"2.0.0\"\n\n[run]\ndev = \"echo never\"\n",
    )
    .unwrap();

    let deno_root = plant_executable(&home, "deno", "2.0.0", "");
    let fake_deno = deno_root.join("deno");
    fs::write(
        &fake_deno,
        "#!/bin/sh\nif [ \"$1\" = \"install\" ]; then exit 1; fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_deno, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        !output.status.success(),
        "install failure should produce non-zero exit"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("deno install"),
        "should mention deno install in error:\n{stderr}"
    );
    assert!(stderr.contains("failed"), "should say failed:\n{stderr}");
}

/// `runx dev` with no --install flag on a Deno project must NOT auto-install.
#[cfg(unix)]
#[test]
fn runx_dev_without_install_flag_does_not_install_deno_deps() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("deno.lock"), "{}\n").unwrap();
    // Empty deno.lock -> deps are missing.
    fs::write(
        config_path(&project),
        "[runtimes]\ndeno = \"2.0.0\"\n\n[run]\ndev = \"echo DENO_NO_INSTALL_MARKER\"\n",
    )
    .unwrap();

    plant_executable(&home, "deno", "2.0.0", "echo fake-deno");

    let output = runx_with_home(&project, &home, &["dev"]);
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("DENO_NO_INSTALL_MARKER"),
        "command should run, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("Installing project dependencies"),
        "must NOT install when --install is not given:\n{stderr}"
    );
    assert!(
        stderr.contains("dependencies are not installed"),
        "should still hint about missing deps:\n{stderr}"
    );
}

/// `runx dev` with no --install flag on a Bun project must NOT auto-install.
/// `runx dev` with no --install flag on a Go project must NOT auto-install.
#[cfg(unix)]
#[test]
fn runx_dev_without_install_flag_does_not_install_go_deps() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("go.mod"), "module m\n\ngo 1.22.5\n").unwrap();
    // No go.sum → deps are missing.
    fs::write(
        config_path(&project),
        "[runtimes]\ngo = \"1.22.5\"\n\n[run]\ndev = \"echo GO_NO_INSTALL_MARKER\"\n",
    )
    .unwrap();

    plant_go_release_cache(&home, "1.22.5");
    plant_executable(&home, "go", "1.22.5", "echo fake-go");

    let output = runx_with_home(&project, &home, &["dev"]);
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("GO_NO_INSTALL_MARKER"),
        "command should run, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("Installing project dependencies"),
        "must NOT install when --install is not given:\n{stderr}"
    );
    assert!(
        stderr.contains("dependencies are not installed"),
        "should still hint about missing deps:\n{stderr}"
    );
}

/// Bun lockfile shows "bun install" hint when deps are missing.
#[test]
fn missing_deps_bun_lockfile_shows_bun_install_hint() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(dir.path().join("bun.lock"), "{}\n").unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"echo hi\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("bun install"),
        "should hint at bun install, got:\n{stderr}"
    );
}

/// Go project shows "go mod download" hint when deps are missing.
#[test]
fn missing_deps_go_mod_shows_go_mod_download_hint() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(dir.path().join("go.mod"), "module m\n\ngo 1.22.5\n").unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"echo hi\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("go mod download"),
        "should hint at go mod download, got:\n{stderr}"
    );
}

/// Deno lockfile shows "deno install" hint when deps are missing.
#[test]
fn missing_deps_deno_lockfile_shows_deno_install_hint() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(dir.path().join("deno.lock"), "{}\n").unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"echo hi\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("deno install"),
        "should hint at deno install, got:\n{stderr}"
    );
}

/// Existing Node behavior unchanged: --install + package-lock.json still
/// installs via npm ci.
#[cfg(unix)]
#[test]
fn node_install_unchanged_by_phase4() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(project.join("package-lock.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo NODE_UNCHANGED_MARKER\"\n",
    )
    .unwrap();

    let node_root = plant_executable(&home, "node", "0.0.0", "echo fake-node");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_npm = bin.join("npm");
    fs::write(
        &fake_npm,
        "#!/bin/sh\nif [ \"$1\" = \"ci\" ]; then\n  mkdir -p \"$PWD/node_modules\"\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_npm, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        output.status.success(),
        "should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join("node_modules").is_dir(),
        "npm ci should have created node_modules"
    );
}

// ── Phase 5: pnpm dependency bootstrap ───────────────────────────────────────

/// `runx --install dev` on a pnpm project: fake pnpm creates node_modules,
/// then the command runs.
#[cfg(unix)]
#[test]
fn pnpm_install_scenario() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo PNPM_INSTALL_MARKER\"\n",
    )
    .unwrap();

    // Plant a fake Node with a fake pnpm that creates node_modules.
    let node_root = plant_executable(&home, "node", "0.0.0", "");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_pnpm = bin.join("pnpm");
    fs::write(
        &fake_pnpm,
        "#!/bin/sh\n\
         if [ \"$1\" = \"install\" ]; then\n\
           mkdir -p \"$PWD/node_modules\"\n\
           echo ok > \"$PWD/node_modules/.pnpm-done\"\n\
         fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_pnpm, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        output.status.success(),
        "should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("PNPM_INSTALL_MARKER"),
        "command should run after install, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        project.join("node_modules/.pnpm-done").is_file(),
        "fake pnpm should have created node_modules"
    );
}

/// pnpm deps already installed (node_modules exists) -> --install skips.
#[cfg(unix)]
#[test]
fn pnpm_deps_already_installed_skips() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    // node_modules exists -> deps are present.
    fs::create_dir(project.join("node_modules")).unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo PNPM_SKIP_MARKER\"\n",
    )
    .unwrap();

    plant_executable(&home, "node", "0.0.0", "echo fake-node");

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("PNPM_SKIP_MARKER"),
        "command should run, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("Installing project dependencies"),
        "should skip install when deps are present:\n{stderr}"
    );
}

/// pnpm install fails -> clear error message.
#[cfg(unix)]
#[test]
fn pnpm_install_failure_clear_error() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo never\"\n",
    )
    .unwrap();

    let node_root = plant_executable(&home, "node", "0.0.0", "");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_pnpm = bin.join("pnpm");
    fs::write(
        &fake_pnpm,
        "#!/bin/sh\nif [ \"$1\" = \"install\" ]; then exit 1; fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_pnpm, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        !output.status.success(),
        "install failure should produce non-zero exit"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("pnpm install"),
        "should mention pnpm install in error:\n{stderr}"
    );
    assert!(stderr.contains("failed"), "should say failed:\n{stderr}");
}

// ── Phase 6: yarn dependency bootstrap ────────────────────────────────

/// `runx --install dev` on a yarn project: fake yarn creates node_modules,
/// then the command runs.
#[cfg(unix)]
#[test]
fn yarn_install_scenario() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("yarn.lock"), "# yarn lockfile\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo YARN_INSTALL_MARKER\"\n",
    )
    .unwrap();

    let node_root = plant_executable(&home, "node", "0.0.0", "");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_yarn = bin.join("yarn");
    fs::write(
        &fake_yarn,
        "#!/bin/sh\n\
         if [ \"$1\" = \"install\" ]; then\n\
           mkdir -p \"$PWD/node_modules\"\n\
           echo ok > \"$PWD/node_modules/.yarn-done\"\n\
         fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_yarn, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        output.status.success(),
        "should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("YARN_INSTALL_MARKER"),
        "command should run after install, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        project.join("node_modules/.yarn-done").is_file(),
        "fake yarn should have created node_modules"
    );
}

/// yarn deps already installed (node_modules exists) -> --install skips.
#[cfg(unix)]
#[test]
fn yarn_deps_already_installed_skips() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("yarn.lock"), "# yarn lockfile\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::create_dir(project.join("node_modules")).unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo YARN_SKIP_MARKER\"\n",
    )
    .unwrap();

    plant_executable(&home, "node", "0.0.0", "echo fake-node");

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("YARN_SKIP_MARKER"),
        "command should run, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("Installing project dependencies"),
        "should skip install when deps are present:\n{stderr}"
    );
}

/// yarn install fails -> clear error message.
#[cfg(unix)]
#[test]
fn yarn_install_failure_clear_error() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("yarn.lock"), "# yarn lockfile\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo never\"\n",
    )
    .unwrap();

    let node_root = plant_executable(&home, "node", "0.0.0", "");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_yarn = bin.join("yarn");
    fs::write(
        &fake_yarn,
        "#!/bin/sh\nif [ \"$1\" = \"install\" ]; then exit 1; fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_yarn, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        !output.status.success(),
        "install failure should produce non-zero exit"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("yarn install"),
        "should mention yarn install in error:\n{stderr}"
    );
    assert!(stderr.contains("failed"), "should say failed:\n{stderr}");
}

/// `runx install` with yarn.lock: runs `yarn install` via the managed Node
/// runtime, creating node_modules.
#[cfg(unix)]
#[test]
fn install_runs_yarn_install_via_managed_node() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("yarn.lock"), "# yarn lockfile\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    let node_root = plant_executable(&home, "node", "0.0.0", "echo fake-node");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_yarn = bin.join("yarn");
    fs::write(
        &fake_yarn,
        "#!/bin/sh\nif [ \"$1\" = \"install\" ]; then\n  mkdir -p \"$PWD/node_modules\"\n  echo installed > \"$PWD/node_modules/.marker\"\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_yarn, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join("node_modules/.marker").is_file(),
        "fake yarn should have created node_modules/.marker"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        stderr.contains("Dependencies installed successfully"),
        "should show success, got:\n{stderr}"
    );
}

/// `runx install` with yarn.lock and existing node_modules -> skips install.
#[cfg(unix)]
#[test]
fn install_skips_yarn_when_deps_already_present() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("yarn.lock"), "# yarn lockfile\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    // node_modules is newer than lockfile -> skip.
    fs::create_dir(project.join("node_modules")).unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed (skip), stderr:\n{}",
        stderr_of(&output)
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("already installed"),
        "should report already installed, got:\n{stderr}"
    );
}

/// `runx dev` with no --install flag on a pnpm project must NOT auto-install.
#[cfg(unix)]
#[test]
fn runx_dev_without_install_flag_does_not_install_pnpm_deps() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
    fs::write(
        project.join("package.json"),
        r#"{"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    // No node_modules -> deps are missing.
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo PNPM_NO_INSTALL_MARKER\"\n",
    )
    .unwrap();

    plant_executable(&home, "node", "0.0.0", "echo fake-node");

    let output = runx_with_home(&project, &home, &["dev"]);
    assert!(output.status.success());
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("PNPM_NO_INSTALL_MARKER"),
        "command should run, got stdout:\n{stdout}"
    );
    let stderr = stderr_of(&output);
    assert!(
        !stderr.contains("Installing project dependencies"),
        "must NOT install when --install is not given:\n{stderr}"
    );
    assert!(
        stderr.contains("dependencies are not installed"),
        "should still hint about missing deps:\n{stderr}"
    );
}

/// pnpm lockfile shows "pnpm install" hint when deps are missing.
#[test]
fn missing_deps_pnpm_lockfile_shows_pnpm_install_hint() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        dir.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .unwrap();
    fs::write(config_path(dir.path()), "[run]\ndev = \"echo hi\"\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    let stderr = stderr_of(&output);

    assert!(
        stderr.contains("pnpm install"),
        "should hint at pnpm install, got:\n{stderr}"
    );
}

/// `runx install` with pnpm-lock.yaml: runs `pnpm install` via the managed Node
/// runtime, creating node_modules.
#[cfg(unix)]
#[test]
fn install_runs_pnpm_install_via_managed_node() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    let node_root = plant_executable(&home, "node", "0.0.0", "echo fake-node");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_pnpm = bin.join("pnpm");
    fs::write(
        &fake_pnpm,
        "#!/bin/sh\nif [ \"$1\" = \"install\" ]; then\n  mkdir -p \"$PWD/node_modules\"\n  echo installed > \"$PWD/node_modules/.marker\"\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_pnpm, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join("node_modules/.marker").is_file(),
        "fake pnpm should have created node_modules/.marker"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        stderr.contains("Dependencies installed successfully"),
        "should show success, got:\n{stderr}"
    );
}

/// `runx install` with pnpm-lock.yaml and existing node_modules -> skips install.
#[cfg(unix)]
#[test]
fn install_skips_pnpm_when_deps_already_present() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    // node_modules is newer than lockfile -> skip.
    fs::create_dir(project.join("node_modules")).unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed (skip), stderr:\n{}",
        stderr_of(&output)
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("already installed"),
        "should report already installed, got:\n{stderr}"
    );
}

/// `runx install` on a Bun project: fake bun creates node_modules.
#[cfg(unix)]
#[test]
fn install_runs_bun_install_via_managed_bun() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("bun.lock"), "{}\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nbun = \"0.0.0\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    let bun_root = plant_executable(&home, "bun", "0.0.0", "");
    let fake_bun = bun_root.join("bun");
    fs::write(
        &fake_bun,
        "#!/bin/sh\nif [ \"$1\" = \"install\" ]; then\n  mkdir -p \"$PWD/node_modules\"\n  echo installed > \"$PWD/node_modules/.marker\"\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_bun, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join("node_modules/.marker").is_file(),
        "fake bun should have created node_modules/.marker"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        stderr.contains("Dependencies installed successfully"),
        "should show success, got:\n{stderr}"
    );
}

/// `runx install` on a Bun project with existing node_modules -> skips install.
#[cfg(unix)]
#[test]
fn install_skips_bun_when_deps_already_present() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("bun.lock"), "{}\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    // node_modules is newer than lockfile -> skip.
    fs::create_dir(project.join("node_modules")).unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nbun = \"0.0.0\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed (skip), stderr:\n{}",
        stderr_of(&output)
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("already installed"),
        "should report already installed, got:\n{stderr}"
    );
}

/// `runx install` on a Go project: fake go creates go.sum.
#[cfg(unix)]
#[test]
fn install_runs_go_mod_download_via_managed_go() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("go.mod"), "module m\n\ngo 1.22.5\n").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\ngo = \"1.22.5\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    plant_go_release_cache(&home, "1.22.5");

    let go_root = plant_executable(&home, "go", "1.22.5", "");
    let fake_go = go_root.join("bin").join("go");
    fs::write(
        &fake_go,
        "#!/bin/sh\nif [ \"$1\" = \"mod\" ] && [ \"$2\" = \"download\" ]; then\n  touch \"$PWD/go.sum\"\n  echo installed > \"$PWD/go.sum\"\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_go, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join("go.sum").is_file(),
        "fake go should have created go.sum"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        stderr.contains("Dependencies installed successfully"),
        "should show success, got:\n{stderr}"
    );
}

/// `runx install` on a Go project with existing go.sum -> skips install.
#[cfg(unix)]
#[test]
fn install_skips_go_when_deps_already_present() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("go.mod"), "module m\n\ngo 1.22.5\n").unwrap();
    // go.sum exists -> deps are present.
    fs::write(project.join("go.sum"), "").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\ngo = \"1.22.5\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    plant_go_release_cache(&home, "1.22.5");
    plant_executable(&home, "go", "1.22.5", "echo fake-go");

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed (skip), stderr:\n{}",
        stderr_of(&output)
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("already installed"),
        "should report already installed, got:\n{stderr}"
    );
}

/// `runx install` on a Deno project: fake deno updates deno.lock.
#[cfg(unix)]
#[test]
fn install_runs_deno_install_via_managed_deno() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("deno.lock"), "{}\n").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\ndeno = \"2.0.0\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    let deno_root = plant_executable(&home, "deno", "2.0.0", "");
    let fake_deno = deno_root.join("deno");
    fs::write(
        &fake_deno,
        "#!/bin/sh\nif [ \"$1\" = \"install\" ]; then\n  echo installed > \"$PWD/deno.lock\"\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_deno, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join("deno.lock").is_file(),
        "fake deno should have updated deno.lock"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        stderr.contains("Dependencies installed successfully"),
        "should show success, got:\n{stderr}"
    );
}

/// `runx install` on a Deno project with existing deno.lock -> skips install.
#[cfg(unix)]
#[test]
fn install_skips_deno_when_deps_already_present() {
    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    // A lockfile with actual dependency entries means deps are installed.
    fs::write(
        project.join("deno.lock"),
        r#"{"https://deno.land/std@0.200.0/http/server.ts": "sha256-abc123"}"#,
    )
    .unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\ndeno = \"2.0.0\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    plant_executable(&home, "deno", "2.0.0", "echo fake-deno");

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed (skip), stderr:\n{}",
        stderr_of(&output)
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("already installed"),
        "should report already installed, got:\n{stderr}"
    );
}

/// `runx install` on a Python project: fake pip creates .venv and installs deps.
#[cfg(unix)]
#[test]
fn install_runs_pip_install_via_managed_python() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("pyproject.toml"),
        "[project]\nname = \"demo\"\n\n[project.dependencies]\nrequests = \">=2.28\"\n",
    )
    .unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\npython = \"3.11.7\"\n\n[run]\nhello = \"echo hi\"\n",
    )
    .unwrap();

    let py_root = plant_python(&home, "3.11.7", "");
    let bin = py_root.join("bin");
    fs::create_dir_all(&bin).unwrap();

    let fake_python = bin.join("python");
    fs::write(
        &fake_python,
        "#!/bin/sh\n\
         if [ \"$1\" = \"-m\" ] && [ \"$2\" = \"venv\" ]; then\n\
           venv_dir=\"$3\"\n\
           mkdir -p \"$venv_dir/bin\"\n\
           printf '#!/bin/sh\n\
if [ \"$1\" = \"install\" ]; then\n\
  mkdir -p \"$PWD/.venv\"\n\
  echo installed > \"$PWD/.venv/.deps\"\n\
fi\n' > \"$venv_dir/bin/pip\"\n\
           chmod +x \"$venv_dir/bin/pip\"\n\
           exit 0\n\
         fi\n\
         exit 0\n",
    )
    .unwrap();
    fs::set_permissions(&fake_python, fs::Permissions::from_mode(0o755)).unwrap();

    plant_python_release_cache(&home, "3.11.7");

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join(".venv/.deps").is_file(),
        "fake pip should have created .venv/.deps"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Installing project dependencies"),
        "should show install progress:\n{stderr}"
    );
    assert!(
        stderr.contains("Dependencies installed successfully"),
        "should show success, got:\n{stderr}"
    );
}

/// Existing Node/Python/Bun/Go behavior unchanged by pnpm addition.
#[cfg(unix)]
#[test]
fn node_install_unchanged_by_phase5() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(project.join("package-lock.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo NODE_PHASE5_UNCHANGED\"\n",
    )
    .unwrap();

    let node_root = plant_executable(&home, "node", "0.0.0", "echo fake-node");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_npm = bin.join("npm");
    fs::write(
        &fake_npm,
        "#!/bin/sh\nif [ \"$1\" = \"ci\" ]; then\n  mkdir -p \"$PWD/node_modules\"\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_npm, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        output.status.success(),
        "should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join("node_modules").is_dir(),
        "npm ci should have created node_modules"
    );
}

// ── Projects with no [run] commands ─────────────────────────────────────────
//
// `runx install` and `runx init` are supposed to work on a project that has
// runtimes but no inferable command — a Go or Python directory with no
// package.json scripts. These pin that: install no longer demands a command,
// and init writes the project it lands in rather than a node/npm default.

/// A Go project with no runx.toml and no package.json: `runx install` must
/// work from detection alone, without a command to infer.
#[cfg(unix)]
#[test]
fn install_works_without_run_commands() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("go.mod"), "module m\n\ngo 1.22.5\n").unwrap();

    plant_go_release_cache(&home, "1.22.5");
    let go_root = plant_executable(&home, "go", "1.22.5", "");
    let fake_go = go_root.join("bin").join("go");
    fs::write(
        &fake_go,
        "#!/bin/sh\nif [ \"$1\" = \"mod\" ] && [ \"$2\" = \"download\" ]; then\n  echo installed > \"$PWD/go.sum\"\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_go, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install must not require a run command, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join("go.sum").is_file(),
        "fake go should have created go.sum"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("Dependencies installed successfully"),
        "should show success, got:\n{stderr}"
    );
}

/// `runx init` in a Python-only project writes Python, then `runx install`
/// succeeds on what it wrote. Before, init wrote node/bun/npm defaults and
/// install failed with "Python runtime not provisioned".
#[cfg(unix)]
#[test]
fn init_then_install_on_python_only_project() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join(".python-version"), "3.11.7\n").unwrap();
    fs::write(
        project.join("pyproject.toml"),
        "[project]\nname = \"demo\"\n\n[project.dependencies]\nrequests = \">=2.28\"\n",
    )
    .unwrap();

    let init = runx_with_home(&project, &home, &["init"]);
    assert!(
        init.status.success(),
        "init should succeed, stderr:\n{}",
        stderr_of(&init)
    );
    let starter = fs::read_to_string(config_path(&project)).expect("runx.toml written");
    assert!(
        starter.contains("python = \"3.11.7\""),
        "init should write the detected runtime:\n{starter}"
    );
    assert!(
        !starter.contains("npm run"),
        "a Python project must not get npm commands:\n{starter}"
    );

    let py_root = plant_python(&home, "3.11.7", "");
    let bin = py_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_python = bin.join("python");
    fs::write(
        &fake_python,
        "#!/bin/sh\n\
         if [ \"$1\" = \"-m\" ] && [ \"$2\" = \"venv\" ]; then\n\
           venv_dir=\"$3\"\n\
           mkdir -p \"$venv_dir/bin\"\n\
           printf '#!/bin/sh\n\
if [ \"$1\" = \"install\" ]; then\n\
  mkdir -p \"$PWD/.venv\"\n\
  echo installed > \"$PWD/.venv/.deps\"\n\
fi\n' > \"$venv_dir/bin/pip\"\n\
           chmod +x \"$venv_dir/bin/pip\"\n\
         fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_python, fs::Permissions::from_mode(0o755)).unwrap();
    plant_python_release_cache(&home, "3.11.7");

    let output = runx_with_home(&project, &home, &["install"]);
    assert!(
        output.status.success(),
        "install should work on the config init wrote, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join(".venv/.deps").is_file(),
        "fake pip should have created .venv/.deps"
    );
}

/// pnpm is not bundled with Node. When it is missing from PATH, the install
/// falls back to npx — which the managed Node does ship — instead of exit 127.
#[cfg(unix)]
#[test]
fn install_falls_back_to_npx_when_pnpm_is_missing() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
    fs::write(project.join("package.json"), "{}").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo NPX_FALLBACK_MARKER\"\n",
    )
    .unwrap();

    // Managed Node with npx but no pnpm anywhere on PATH.
    let node_root = plant_executable(&home, "node", "0.0.0", "echo fake-node");
    let bin = node_root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fake_npx = bin.join("npx");
    fs::write(
        &fake_npx,
        "#!/bin/sh\n\
         if [ \"$1\" = \"--yes\" ] && [ \"$2\" = \"pnpm\" ] && [ \"$3\" = \"install\" ]; then\n\
           mkdir -p \"$PWD/node_modules\"\n\
           echo ok > \"$PWD/node_modules/.npx-done\"\n\
         fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_npx, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "dev"]);
    assert!(
        output.status.success(),
        "install should succeed through npx, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join("node_modules/.npx-done").is_file(),
        "the npx fallback should have installed dependencies"
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("NPX_FALLBACK_MARKER"),
        "the command should still run, got:\n{stdout}"
    );
}

/// Deno 1 has no bare `deno install` for project deps — it needs a command.
/// The install must cache the project entrypoints instead, and Deno 2 keeps
/// using `deno install`.
#[cfg(unix)]
#[test]
fn deno_one_install_caches_entrypoints() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tmp();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("deno.lock"), "{}\n").unwrap();
    fs::write(project.join("main.ts"), "export {};\n").unwrap();
    fs::write(
        config_path(&project),
        "[runtimes]\ndeno = \"1.40.0\"\n\n[run]\nhello = \"echo DENO1_MARKER\"\n",
    )
    .unwrap();

    let deno_root = plant_executable(&home, "deno", "1.40.0", "");
    let fake_deno = deno_root.join("deno");
    fs::write(
        &fake_deno,
        "#!/bin/sh\n\
         if [ \"$1\" = \"cache\" ] && [ \"$2\" = \"main.ts\" ]; then\n\
           echo ok > \"$PWD/.deno-cached\"\n\
         fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_deno, fs::Permissions::from_mode(0o755)).unwrap();

    let output = runx_with_home(&project, &home, &["--install", "hello"]);
    assert!(
        output.status.success(),
        "deno 1 install should succeed, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(
        project.join(".deno-cached").is_file(),
        "should have run `deno cache main.ts`, stderr:\n{}",
        stderr_of(&output)
    );
    assert!(stdout_of(&output).contains("DENO1_MARKER"));
}

/// A runx.toml with `[runtimes]` but no `[run]` is valid for install; running
/// a key names the missing section instead of showing an empty command list.
#[test]
fn run_key_on_config_without_run_section_says_so() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::write(config_path(dir.path()), "[runtimes]\n").unwrap();

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("[run]"),
        "should name the missing section:\n{stderr}"
    );
    assert!(
        stderr.contains("runx init"),
        "should point at init:\n{stderr}"
    );
}

// ── UX report: T-01..T-12 and RX-UX-01..08 ───────────────────────────────────
//
// Automated cases from section 5 of the testing/UX review. Each test names the
// case it pins. T-01/T-02 (fresh vs warm cache) need a real download and stay
// manual; everything else runs offline against planted fixtures.

/// A project with an npm lockfile and a `dev` command, plus a planted runtime.
///
/// Returns `(project_dir, home)`. The runtime is a real executable on unix so
/// the command can run; on Windows the fake is a `.cmd`-free stub that is only
/// inspected, never executed, by the tests that use it.
fn ux_project(dir: &Path, command: &str) -> std::path::PathBuf {
    let home = dir.join("home");
    fs::write(
        dir.join("package.json"),
        r#"{"name":"p","version":"1.0.0","scripts":{"dev":"echo hi"}}"#,
    )
    .expect("write package.json");
    fs::write(dir.join("package-lock.json"), r#"{"lockfileVersion":3}"#)
        .expect("write package-lock.json");
    fs::write(
        config_path(dir),
        format!("[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"{command}\"\n"),
    )
    .expect("write runx.toml");
    home
}

/// Mark dependencies installed by making `node_modules` newer than the lock.
fn mark_deps_installed(dir: &Path) {
    let nm = dir.join("node_modules");
    fs::create_dir_all(&nm).expect("create node_modules");
    // mtime resolution is coarse on some filesystems; rewrite the lockfile
    // first so node_modules is unambiguously newer.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    fs::write(nm.join(".marker"), "x").expect("touch node_modules");
    let _ = fs::File::open(&nm);
}

/// T-03: a missing dependency tree is reported as such, with a recovery
/// command, rather than as a generic failure.
#[test]
fn t03_missing_dependencies_are_named_with_a_recovery_command() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");

    let output = runx_with_home(dir.path(), &home, &["--offline", "dev"]);
    let combined = format!("{}{}", stderr_of(&output), stdout_of(&output));
    assert!(
        combined.contains("dependencies (npm)"),
        "the dependency state must be named:\n{combined}"
    );
    assert!(
        combined.contains("not installed"),
        "the exact condition must be stated:\n{combined}"
    );
    assert!(
        combined.contains("runx install"),
        "a recovery command must be offered:\n{combined}"
    );
}

/// T-04 / RX-UX-01: an out-of-sync lockfile is distinguished from a missing
/// one, and recommends `npm install` — `npm ci`, which runx runs, is the
/// command that refuses this state.
///
/// Staleness is evidence-based: the lockfile requires `left-pad`, which
/// `node_modules/.package-lock.json` (npm's record of what it installed) does
/// not list. mtime order is deliberately not involved.
#[cfg(unix)]
#[test]
fn t04_out_of_sync_lockfile_is_distinguished_from_missing_deps() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");
    plant_executable(&home, "node", "0.0.0", "echo x");

    fs::write(
        dir.path().join("package-lock.json"),
        r#"{"lockfileVersion":3,"packages":{"":{"name":"p"},
            "node_modules/is-odd":{"version":"3.0.1"},
            "node_modules/left-pad":{"version":"1.3.0"}}}"#,
    )
    .expect("write lockfile");
    fs::create_dir_all(dir.path().join("node_modules")).expect("create node_modules");
    fs::write(
        dir.path().join("node_modules").join(".package-lock.json"),
        r#"{"packages":{"node_modules/is-odd":{"version":"3.0.1"}}}"#,
    )
    .expect("write installed manifest");

    let output = runx_with_home(dir.path(), &home, &["--offline", "dev"]);
    let combined = format!("{}{}", stderr_of(&output), stdout_of(&output));
    assert!(
        combined.contains("not in node_modules"),
        "an out-of-sync tree must say so, not just 'not installed':\n{combined}"
    );
    assert!(
        combined.contains("npm install"),
        "npm ci refuses this state; npm install is the repair:\n{combined}"
    );
}

/// Issue #3: a project copied with `cp -R` must not be reported out of sync.
/// The copy leaves the lockfile microseconds newer than `node_modules`, which
/// the old mtime heuristic read as an edit since the last install.
#[cfg(unix)]
#[test]
fn a_copied_project_is_not_reported_out_of_sync() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");
    plant_executable(&home, "node", "0.0.0", "echo x");

    let node_modules = dir.path().join("node_modules");
    fs::create_dir_all(&node_modules).expect("create node_modules");
    fs::write(
        node_modules.join(".package-lock.json"),
        r#"{"packages":{}}"#,
    )
    .expect("write installed manifest");
    // Rewrite the lockfile last so it is strictly newer than node_modules —
    // the mtime ordering `cp -R` produces. Asserted rather than assumed,
    // because writing a file inside node_modules bumps the directory's own
    // mtime and would otherwise mask the condition under test.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    fs::write(
        dir.path().join("package-lock.json"),
        r#"{"lockfileVersion":3,"packages":{"":{"name":"p"}}}"#,
    )
    .expect("rewrite lockfile");
    let nm_mtime = fs::metadata(&node_modules)
        .and_then(|meta| meta.modified())
        .expect("node_modules mtime");
    let lock_mtime = fs::metadata(dir.path().join("package-lock.json"))
        .and_then(|meta| meta.modified())
        .expect("lockfile mtime");
    assert!(
        lock_mtime > nm_mtime,
        "fixture must leave the lockfile newer than node_modules, \
         or it does not exercise the mtime trap"
    );

    // `doctor` reports every check unconditionally; a run would stop at the
    // first blocker and might never reach the dependency line.
    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    let combined = format!("{}{}", stdout_of(&output), stderr_of(&output));
    assert!(
        combined.contains("dependencies (npm): installed and up to date"),
        "a newer lockfile alone must not warn:\n{combined}"
    );
    assert!(
        !combined.contains("not in node_modules"),
        "no staleness warning is warranted here:\n{combined}"
    );
}

/// T-05 / RX-UX-03: with every prerequisite present, an offline run executes
/// the command and makes no network request.
#[cfg(unix)]
#[test]
fn t05_offline_run_with_prerequisites_ready_needs_no_network() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_OFFLINE_RAN");
    plant_executable(&home, "node", "0.0.0", "echo x");
    mark_deps_installed(dir.path());

    let output = runx_with_home(dir.path(), &home, &["--offline", "dev"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let combined = format!("{}{}", stderr_of(&output), stdout_of(&output));
    assert!(
        stdout_of(&output).contains("MARKER_OFFLINE_RAN"),
        "the command must run:\n{combined}"
    );
    // The pre-flight must state the policy, and nothing may be downloaded.
    assert!(
        combined.contains("disabled by --offline"),
        "the network policy must be reported:\n{combined}"
    );
    assert!(
        !combined.contains("Downloading"),
        "an offline run must not download:\n{combined}"
    );
    assert!(
        !combined.contains("https://"),
        "no URL should be fetched or named:\n{combined}"
    );
}

/// T-06 / RX-UX-03: offline with an empty cache fails fast, names the runtime
/// as the missing prerequisite, and does not print a download URL.
#[test]
fn t06_offline_with_a_missing_runtime_fails_fast_with_guidance() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");
    mark_deps_installed(dir.path());

    let output = runx_with_home(dir.path(), &home, &["--offline", "dev"]);
    assert_eq!(output.status.code(), Some(1), "an offline miss must fail");
    let combined = format!("{}{}", stderr_of(&output), stdout_of(&output));
    assert!(
        combined.contains("runtime node 0.0.0"),
        "the missing runtime must be named:\n{combined}"
    );
    assert!(
        combined.contains("not in the runtime cache"),
        "the exact condition must be stated:\n{combined}"
    );
    assert!(
        !stdout_of(&output).contains("MARKER_RAN"),
        "the command must not run:\n{combined}"
    );
    assert!(
        !combined.contains("Downloading"),
        "it must fail before any download attempt:\n{combined}"
    );
}

/// T-07 / RX-UX-03: offline with a cached runtime but no dependencies explains
/// the dependency prerequisite rather than blaming the runtime.
#[cfg(unix)]
#[test]
fn t07_offline_with_missing_dependencies_explains_the_prerequisite() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");
    plant_executable(&home, "node", "0.0.0", "echo x");

    let output = runx_with_home(dir.path(), &home, &["--offline", "dev"]);
    let combined = format!("{}{}", stderr_of(&output), stdout_of(&output));
    assert!(
        combined.contains("runtime node 0.0.0: cached and ready"),
        "the runtime must be reported ready, so the user looks elsewhere:\n{combined}"
    );
    assert!(
        combined.contains("dependencies (npm)") && combined.contains("not installed"),
        "the dependency prerequisite must be identified:\n{combined}"
    );
}

/// T-08 / RX-UX-04: `--locked` without a lockfile is a clear error and creates
/// nothing. Silent creation would defeat the point of the flag.
#[test]
fn t08_locked_without_a_lockfile_errors_and_creates_nothing() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");

    let output = runx_with_home(dir.path(), &home, &["run", "dev", "--locked"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("no runx.lock is present"),
        "the error must name the missing file:\n{stderr}"
    );
    assert!(
        stderr.contains("runx lock"),
        "it must say how to create one:\n{stderr}"
    );
    assert!(
        !dir.path().join("runx.lock").exists(),
        "locked mode must never create the lockfile"
    );
}

/// `RUNX_LOCKED=1` enforces the lockfile without changing the invocation.
#[test]
fn runx_locked_env_behaves_like_the_flag() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");

    let output = Command::new(env!("CARGO_BIN_EXE_runx"))
        .args(["run", "dev"])
        .current_dir(dir.path())
        .env("RUNX_HOME", &home)
        .env("RUNX_LOCKED", "1")
        .output()
        .expect("run runx");
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(stderr.contains("no runx.lock is present"), "{stderr}");
    assert!(stderr.contains("runx lock"), "{stderr}");
}

/// `--frozen` is `--locked --offline`: with the runtime cached but no
/// lockfile, it fails on the missing lock (not a network error or a download).
#[cfg(unix)]
#[test]
fn frozen_requires_a_lockfile_even_with_a_cached_runtime() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo MARKER_RAN\"\n",
    )
    .expect("write runx.toml");
    plant_executable(&home, "node", "0.0.0", "echo node-ok");

    let output = runx_with_home(dir.path(), &home, &["--frozen", "dev"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(stderr.contains("no runx.lock is present"), "{stderr}");
    assert!(!dir.path().join("runx.lock").exists());
}

/// T-09 / RX-UX-04: a malformed lockfile gives a deterministic runx-level
/// error, identically with and without `--locked`, and is never rewritten.
#[test]
fn t09_malformed_lockfile_is_deterministic_and_never_rewritten() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");
    let lock = dir.path().join("runx.lock");
    let corrupt = "this is not toml {{{\n";
    fs::write(&lock, corrupt).expect("write corrupt lockfile");

    for args in [
        vec!["run", "dev", "--locked"],
        vec!["dev"],
        vec!["run", "dev", "--locked"],
    ] {
        let output = runx_with_home(dir.path(), &home, &args);
        assert_eq!(output.status.code(), Some(1), "args: {args:?}");
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("is not a valid runx lockfile"),
            "args {args:?} must give the runx-level error:\n{stderr}"
        );
        assert!(
            stderr.contains("runx lock"),
            "args {args:?} must state the recovery:\n{stderr}"
        );
        assert_eq!(
            fs::read_to_string(&lock).expect("lockfile still readable"),
            corrupt,
            "args {args:?} must leave the lockfile byte-identical"
        );
    }
}

/// T-09 / RX-UX-04: a lockfile that pins a different version than runx.toml is
/// rejected under `--locked`, names both versions, and is not rewritten.
#[test]
fn t09_stale_lockfile_names_both_versions_and_is_not_rewritten() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");
    let lock = dir.path().join("runx.lock");
    let stale = "version = 1\n\n[runtimes.node]\nversion = \"0.0.1\"\nrequirement = \"0.0.1\"\n";
    fs::write(&lock, stale).expect("write stale lockfile");

    let output = runx_with_home(dir.path(), &home, &["run", "dev", "--locked"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("0.0.1") && stderr.contains("0.0.0"),
        "both the locked and requested versions must appear:\n{stderr}"
    );
    assert!(
        stderr.contains("runx lock"),
        "the fix must be stated:\n{stderr}"
    );
    assert_eq!(
        fs::read_to_string(&lock).expect("lockfile still readable"),
        stale,
        "locked mode must not rewrite a stale lockfile"
    );
}

/// T-10 / RX-UX-07: the parent process environment is unchanged by a runx run,
/// while the child receives the selected runtime on its PATH.
///
/// The report's evidence was one-sided: the child used a cached Node, but the
/// parent's PATH was never compared before and after. This runs on all three
/// CI runners, so the guarantee is pinned on every supported platform.
#[test]
fn t10_parent_path_is_unchanged_while_the_child_gets_the_runtime() {
    let dir = tmp();
    // No package.json here: this test is about PATH, so the project declares
    // no runtimes and no dependencies and runs on every platform.
    let home = dir.path().join("home");

    // A known PATH passed explicitly, so the comparison is exact rather than
    // dependent on the developer's ambient environment.
    let sentinel_dir = dir.path().join("sentinel-bin");
    fs::create_dir_all(&sentinel_dir).expect("create sentinel dir");
    let parent_path = std::env::join_paths([
        sentinel_dir.clone(),
        std::path::PathBuf::from(if cfg!(windows) {
            "C:\\Windows\\System32"
        } else {
            "/usr/bin"
        }),
    ])
    .expect("join sentinel PATH");

    // Read PATH the way a parent shell would, from a probe process, before and
    // after the runx run. Comparing two in-test clones of the same String
    // could never fail; this compares what a *subsequent* process actually
    // inherits, which is the guarantee the report asked to see evidenced.
    let probe = |label: &str| -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_runx"))
            .args(["--offline", "echopath"])
            .current_dir(dir.path())
            .env("RUNX_HOME", &home)
            .env("PATH", &parent_path)
            .output()
            .unwrap_or_else(|err| panic!("{label} probe failed: {err}"));
        stdout_of(&out)
    };

    // `echopath` is served by a second config key so the probe never depends
    // on a runtime being present. The command is a shell builtin, run by the
    // same shell runx already uses, so no interpreter has to be findable on
    // the restricted PATH this test installs.
    fs::write(
        config_path(dir.path()),
        format!(
            "[run]\ndev = \"echo ran\"\nechopath = \"{}\"\n",
            if cfg!(windows) {
                "echo %PATH%"
            } else {
                "echo \\\"$PATH\\\""
            }
        ),
    )
    .expect("write probe config");

    let before = probe("before");
    let run = Command::new(env!("CARGO_BIN_EXE_runx"))
        .args(["--offline", "dev"])
        .current_dir(dir.path())
        .env("RUNX_HOME", &home)
        .env("PATH", &parent_path)
        .output()
        .expect("failed to run the runx binary");
    assert_eq!(
        run.status.code(),
        Some(0),
        "the run must succeed: {}",
        stderr_of(&run)
    );
    let after = probe("after");

    // Guard first: if the probe failed to echo a PATH at all, the equality
    // assertion below would compare two empty strings and prove nothing.
    let sentinel_str = sentinel_dir.display().to_string();
    assert!(
        before.contains(&sentinel_str),
        "the probe must actually observe the PATH it was given, \
         or this test proves nothing. Got:\n{before}"
    );
    assert_eq!(
        before, after,
        "the PATH a later process inherits must be identical before and after a runx run"
    );
    assert!(
        !after.contains(&home.display().to_string()),
        "no runx cache path may leak into the ambient PATH:\n{after}"
    );
}

/// T-10 / RX-UX-07: the child's PATH starts with the selected runtime's bin
/// directory, and the parent's entries survive after it.
#[cfg(unix)]
#[test]
fn t10_child_path_starts_with_the_selected_runtime() {
    let dir = tmp();
    let home = dir.path().join("home");
    let node_root = plant_executable(&home, "node", "0.0.0", "echo x");
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\nshowpath = \"echo \\\"$PATH\\\"\"\n",
    )
    .expect("write runx.toml");

    let sentinel = dir.path().join("sentinel-bin");
    fs::create_dir_all(&sentinel).expect("create sentinel dir");
    let parent_path =
        std::env::join_paths([sentinel.clone(), std::path::PathBuf::from("/usr/bin")])
            .expect("join PATH");

    let output = Command::new(env!("CARGO_BIN_EXE_runx"))
        .args(["--offline", "showpath"])
        .current_dir(dir.path())
        .env("RUNX_HOME", &home)
        .env("PATH", &parent_path)
        .output()
        .expect("failed to run the runx binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );

    let child_path = stdout_of(&output);
    let spec = runx::runtime::resolve_runtime("node", "0.0.0").expect("offline spec");
    let node_bin = node_root.join(&spec.bin_dirs[0]);
    assert!(
        child_path.contains(&node_bin.display().to_string()),
        "the child must receive the selected runtime:\n{child_path}"
    );
    assert!(
        child_path.contains(&sentinel.display().to_string()),
        "the parent's PATH entries must survive in the child:\n{child_path}"
    );
    // Prepended, not appended: the managed runtime must win over a system one.
    let node_at = child_path
        .find(&node_bin.display().to_string())
        .expect("runtime present");
    let sentinel_at = child_path
        .find(&sentinel.display().to_string())
        .expect("sentinel present");
    assert!(
        node_at < sentinel_at,
        "the runtime must come before inherited entries:\n{child_path}"
    );
}

/// T-11 / RX-UX-08: init on a project that already has a config refuses to
/// overwrite and explains what is there.
#[test]
fn t11_init_with_an_existing_config_does_not_overwrite() {
    let dir = tmp();
    write_config(dir.path(), "dev = \"echo original\"\n");

    let output = runx(dir.path(), &["init"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("already exists"),
        "the refusal must say why:\n{stderr}"
    );
    let contents = fs::read_to_string(config_path(dir.path())).expect("config still readable");
    assert!(
        contents.contains("echo original"),
        "the existing config must be byte-identical"
    );
}

/// RX-UX-08: init in an empty directory says nothing was detected and still
/// points at a next command.
#[test]
fn init_in_an_empty_directory_summarises_and_suggests_a_next_step() {
    let dir = tmp();

    let output = runx(dir.path(), &["init"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(stdout.contains("Created"), "{stdout}");
    assert!(
        stdout.contains("Detected:"),
        "a summary must be printed:\n{stdout}"
    );
    assert!(
        stdout.contains("none"),
        "an empty directory must say nothing was detected:\n{stdout}"
    );
    assert!(
        stdout.contains("Next:"),
        "a next command must be recommended:\n{stdout}"
    );
}

/// RX-UX-08: init on an existing Node project reports the runtime it found,
/// the source file it came from, the package manager, and the scripts.
#[test]
fn init_on_a_node_project_reports_what_it_detected() {
    let dir = tmp();
    fs::write(dir.path().join(".nvmrc"), "20.11.0\n").expect("write .nvmrc");
    fs::write(
        dir.path().join("package.json"),
        r#"{"name":"n","scripts":{"dev":"vite","test":"jest"}}"#,
    )
    .expect("write package.json");
    fs::write(
        dir.path().join("package-lock.json"),
        r#"{"lockfileVersion":3}"#,
    )
    .expect("write package-lock.json");

    let output = runx(dir.path(), &["init"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("node 20.11.0") && stdout.contains(".nvmrc"),
        "the runtime and its source must be named:\n{stdout}"
    );
    assert!(
        stdout.contains("package manager: npm"),
        "the package manager must be reported:\n{stdout}"
    );
    assert!(
        stdout.contains("dev") && stdout.contains("test"),
        "the inferred commands must be listed:\n{stdout}"
    );
    assert!(
        stdout.contains("runx install"),
        "a project with dependencies must be told to install them:\n{stdout}"
    );
}

/// RX-UX-05: the cache actions are discoverable from top-level help, without
/// having to guess that `runx cache --help` exists.
#[test]
fn cache_actions_are_discoverable_from_top_level_help() {
    let dir = tmp();
    let output = runx(dir.path(), &["--help"]);
    let stdout = stdout_of(&output);
    for action in ["list", "size", "prune", "clean"] {
        assert!(
            stdout.contains(action),
            "`{action}` must be discoverable from `runx --help`:\n{stdout}"
        );
    }
}

/// RX-UX-06: doctor states what it checked, including dependencies and the
/// lockfile, and does not claim health while a prerequisite is missing.
#[cfg(unix)]
#[test]
fn doctor_reports_project_readiness_and_withholds_a_healthy_verdict() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");
    plant_executable(&home, "node", "0.0.0", "echo x");

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("Project readiness"),
        "doctor must report project readiness:\n{stdout}"
    );
    assert!(
        stdout.contains("dependencies (npm)"),
        "dependencies must be among the checks:\n{stdout}"
    );
    assert!(
        stdout.contains("lockfile runx.lock"),
        "the lockfile must be among the checks:\n{stdout}"
    );
    assert!(
        !stdout.contains("everything looks healthy"),
        "a missing dependency must withhold the healthy verdict:\n{stdout}"
    );
}

/// RX-UX-05: doctor reports cache size, so versions, verification state and
/// disk usage come from one command.
#[cfg(unix)]
#[test]
fn doctor_reports_cache_size_alongside_versions() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");
    plant_executable(&home, "node", "0.0.0", "echo x");
    mark_deps_installed(dir.path());

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("Cache:"),
        "the cache total must be reported:\n{stdout}"
    );
    assert!(
        stdout.contains("runx cache list"),
        "the managing commands must be named:\n{stdout}"
    );
}

/// RX-UX-01: `runx dev` without `--install` must still only hint, never
/// install. This is the byte-for-byte behaviour the report relied on.
#[cfg(unix)]
#[test]
fn plain_run_still_only_hints_and_never_installs() {
    let dir = tmp();
    let home = ux_project(dir.path(), "echo MARKER_RAN");
    plant_executable(&home, "node", "0.0.0", "echo x");
    // The hint only fires when the manifest declares dependencies.
    fs::write(
        dir.path().join("package.json"),
        r#"{"name":"p","version":"1.0.0","scripts":{"dev":"echo hi"},"devDependencies":{"tsx":"1.0.0"}}"#,
    )
    .expect("write package.json");

    let output = runx_with_home(dir.path(), &home, &["dev"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    assert!(
        stdout_of(&output).contains("MARKER_RAN"),
        "the command must still run"
    );
    let stderr = stderr_of(&output);
    // Printed before the child, so it reads as a warning about what is about
    // to run rather than a hint about what already failed. A Node
    // MODULE_NOT_FOUND dump is ~20 lines, which pushed the old trailing hint
    // off the visible screen.
    assert!(
        stderr.contains("project dependencies are not installed"),
        "the dependency warning must still appear:\n{stderr}"
    );
    assert!(
        !dir.path().join("node_modules").exists(),
        "a plain run must never install dependencies"
    );
}

/// A `package.json` with no lockfile must get the same answer from the
/// readiness summary and the post-run hint. They used to disagree: readiness
/// keyed off lockfiles and said "none declared" while the hint said
/// dependencies were missing.
#[cfg(unix)]
#[test]
fn readiness_and_hint_agree_without_a_lockfile() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_executable(&home, "node", "0.0.0", "echo x");
    fs::write(
        dir.path().join("package.json"),
        r#"{"name":"p","dependencies":{"x":"1"},"scripts":{"dev":"echo hi"}}"#,
    )
    .expect("write package.json");
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo MARKER_RAN\"\n",
    )
    .expect("write runx.toml");

    let output = runx_with_home(dir.path(), &home, &["--offline", "dev"]);
    let combined = format!("{}{}", stderr_of(&output), stdout_of(&output));
    assert!(
        combined.contains("no lockfile"),
        "the readiness summary must notice a lockfile-less project:\n{combined}"
    );
    assert!(
        !combined.contains("dependencies: none declared"),
        "it must not claim no dependencies while hinting they are missing:\n{combined}"
    );
    // A lockfile-less project may legitimately have nothing installed, so this
    // is a warning: the run must still proceed.
    assert_eq!(
        output.status.code(),
        Some(0),
        "a missing lockfile must not block the run: {combined}"
    );
    assert!(
        stdout_of(&output).contains("MARKER_RAN"),
        "the command must still run:\n{combined}"
    );
}

// ── Verification round 2: issues found on the branch ──────────────────────────

/// Issue #1: a runtime cached before archive retention cannot be verified under
/// `--locked`. The error must name the runtime, explain why, give the exact
/// recovery, and not leak a raw OS error.
#[test]
fn locked_run_without_a_retained_archive_explains_the_recovery() {
    use runx::cache;

    let (project, home, root, _spec) = locked_node_fixture();
    // Simulate a pre-retention cache entry: everything present but the archive.
    fs::remove_file(root.join(cache::CACHED_ARCHIVE)).expect("remove archive");

    let output = runx_with_home(project.path(), home.path(), &["run", "check", "--locked"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);

    assert!(
        stderr.contains("node 20.11.0"),
        "the runtime must be named:\n{stderr}"
    );
    assert!(
        stderr.contains(".runx-archive"),
        "the missing file must be named:\n{stderr}"
    );
    assert!(
        stderr.contains("before runx retained release archives"),
        "the cause must be explained:\n{stderr}"
    );
    assert!(
        stderr.contains("rm -rf") && stderr.contains(&root.display().to_string()),
        "the exact recovery command must be given:\n{stderr}"
    );
    // A raw io::Error reads like a crash and restates the message.
    assert!(
        !stderr.contains("os error"),
        "no raw OS error may be shown:\n{stderr}"
    );
    assert!(
        !stderr.contains("No such file or directory"),
        "no raw OS error text may be shown:\n{stderr}"
    );
    // runx must not delete a cached runtime on the user's behalf.
    assert!(
        root.join(cache::COMPLETION_MARKER).is_file(),
        "the cache entry must be left intact"
    );
}

/// Issue #1: `runx doctor` warns about a cache entry with no retained archive,
/// names the `--locked` impact, and offers the fix.
#[test]
fn doctor_warns_about_a_runtime_without_a_retained_archive() {
    use runx::cache;

    let (project, home, root, _spec) = locked_node_fixture();
    fs::remove_file(root.join(cache::CACHED_ARCHIVE)).expect("remove archive");

    let output = runx_with_home(project.path(), home.path(), &["doctor"]);
    let stdout = stdout_of(&output);
    assert!(
        stdout.contains("no retained release archive"),
        "doctor must warn about the missing archive:\n{stdout}"
    );
    assert!(
        stdout.contains("--locked"),
        "the warning must name the --locked impact:\n{stdout}"
    );
    assert!(
        stdout.contains("reinstall"),
        "the warning must offer the fix:\n{stdout}"
    );
    // A missing archive does not stop ordinary runs, so it is a note and the
    // cache is not called broken.
    assert_eq!(
        output.status.code(),
        Some(0),
        "a missing archive is a warning, not a failure: {}",
        stderr_of(&output)
    );
}

/// Issue #4: a `--locked` run re-extracts the archive into a temp directory to
/// compare trees. That is internal bookkeeping and must stay silent.
#[test]
fn locked_run_does_not_announce_internal_extraction() {
    let (project, home, _root, _spec) = locked_node_fixture();

    let output = runx_with_home(project.path(), home.path(), &["run", "check", "--locked"]);
    assert!(
        output.status.success(),
        "the locked run must succeed: {}",
        stderr_of(&output)
    );
    let combined = format!("{}{}", stdout_of(&output), stderr_of(&output));
    assert!(
        combined.contains("LOCKED_CHILD_RAN"),
        "the command must run:\n{combined}"
    );
    assert!(
        !combined.contains("Extracting to"),
        "verification must not announce its temp directory:\n{combined}"
    );
}

/// Issue #5: cache-wide findings belong under the cache heading, not under
/// "Project readiness", and readiness lists only the runtimes the project uses.
#[cfg(unix)]
#[test]
fn doctor_separates_cache_findings_from_project_readiness() {
    let dir = tmp();
    let home = dir.path().join("home");
    // The project uses node; bun is cached but unrelated to it. Bun gets no
    // retained archive, so it produces a cache-wide note — the kind that used
    // to print under "Project readiness" for a project that never touches bun.
    plant_executable(&home, "node", "0.0.0", "echo x");
    let bun_root = plant_executable(&home, "bun", "0.0.0", "echo x");
    fs::write(
        home.join("runtimes")
            .join("node")
            .join("0.0.0")
            .join(runx::cache::CACHED_ARCHIVE),
        b"archive",
    )
    .expect("give node a retained archive");
    assert!(
        !bun_root.join(runx::cache::CACHED_ARCHIVE).exists(),
        "bun must lack an archive for this test to mean anything"
    );
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"0.0.0\"\n\n[run]\ndev = \"echo MARKER_RAN\"\n",
    )
    .expect("write runx.toml");

    let output = runx_with_home(dir.path(), &home, &["doctor"]);
    let stdout = stdout_of(&output);

    let readiness_at = stdout
        .find("Project readiness")
        .unwrap_or_else(|| panic!("no readiness section:\n{stdout}"));
    let cache_at = stdout
        .find("Cache:")
        .unwrap_or_else(|| panic!("no cache section:\n{stdout}"));
    assert!(
        readiness_at < cache_at,
        "readiness must come before the cache section:\n{stdout}"
    );

    // Only the project's own runtime is listed as a readiness check, and the
    // unrelated bun finding sits after the cache heading.
    let readiness = &stdout[readiness_at..cache_at];
    assert!(
        readiness.contains("runtime node 0.0.0"),
        "the project's runtime must be checked:\n{readiness}"
    );
    assert!(
        !readiness.contains("bun"),
        "a cached runtime the project does not use must not appear under \
         project readiness:\n{readiness}"
    );
    let cache_section = &stdout[cache_at..];
    assert!(
        cache_section.contains("bun 0.0.0") && cache_section.contains("no retained release"),
        "the cache-wide finding must appear under the cache heading:\n{cache_section}"
    );
}

/// Issue #73: `runx init` on a project whose `package.json` has script names
/// containing `:`, `.`, spaces, quotes, and unicode must generate valid TOML
/// that `runx install`, `runx doctor`, `runx test:rules`, and
/// `runx run test:rules` all accept and execute.
#[cfg(unix)]
#[test]
fn init_and_run_work_end_to_end_with_colon_and_special_script_keys() {
    let dir = tmp();
    let home = dir.path().join("home");
    plant_reporting_node(&home);
    let spec = runx::runtime::resolve_runtime("node", "0.0.0").expect("offline spec");
    let npm = home
        .join("runtimes")
        .join("node")
        .join("0.0.0")
        .join(&spec.bin_dirs[0])
        .join("npm");
    fs::write(
        &npm,
        "#!/bin/sh\nif [ \"$1\" = \"ci\" ]; then mkdir -p node_modules; echo \"NPM_CI_OK\"; exit 0; fi\necho \"NPM_RUN|$@\"\n",
    )
    .expect("write fake npm");
    fs::set_permissions(&npm, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("make fake npm executable");

    fs::write(dir.path().join(".nvmrc"), "0.0.0\n").unwrap();
    fs::write(
        dir.path().join("package-lock.json"),
        r#"{"name":"t","lockfileVersion":3,"packages":{"":{}}}"#,
    )
    .unwrap();
    let pkg = serde_json::json!({
        "name": "t",
        "scripts": {
            "test:rules": "vitest rules",
            "test:watch": "vitest --watch",
            "worker:typecheck": "tsc -p tsconfig.worker.json",
            "a.b": "echo dotted",
            "pkg/build": "echo slash",
            "@scope/check": "echo at-slash",
            "has space": "echo spaced",
            "we\"ird": "echo quoted",
            "ünï": "echo unicode"
        }
    });
    fs::write(
        dir.path().join("package.json"),
        serde_json::to_string_pretty(&pkg).unwrap(),
    )
    .unwrap();

    // 1. Zero-config detection (before `runx init`) works for colon script keys.
    let zero_cfg = runx_with_home(dir.path(), &home, &["test:rules"]);
    assert_eq!(
        zero_cfg.status.code(),
        Some(0),
        "zero-config `runx test:rules` failed:\n{}",
        stderr_of(&zero_cfg)
    );
    assert!(
        stdout_of(&zero_cfg).contains("NPM_RUN|run test:rules"),
        "expected npm run test:rules, got:\n{}",
        stdout_of(&zero_cfg)
    );

    // 2. `runx init` generates a valid `runx.toml` with quoted keys.
    let init = runx_with_home(dir.path(), &home, &["init"]);
    assert_eq!(
        init.status.code(),
        Some(0),
        "runx init failed:\n{}",
        stderr_of(&init)
    );
    let toml_text = fs::read_to_string(config_path(dir.path())).expect("read runx.toml");
    assert!(
        toml_text.contains("\"test:rules\""),
        "expected quoted key in runx.toml:\n{toml_text}"
    );

    // 3. `runx install` parses the generated `runx.toml` and succeeds.
    let install = runx_with_home(dir.path(), &home, &["install"]);
    assert_eq!(
        install.status.code(),
        Some(0),
        "runx install failed after init:\n{}",
        stderr_of(&install)
    );

    // 4. `runx doctor` parses the generated `runx.toml` and exits 0.
    let doctor = runx_with_home(dir.path(), &home, &["doctor"]);
    assert_eq!(
        doctor.status.code(),
        Some(0),
        "runx doctor failed after init:\n{}",
        stderr_of(&doctor)
    );

    // 5. Both `runx test:rules` and `runx run test:rules` (and special keys) run.
    for args in [
        &["test:rules"][..],
        &["run", "test:rules"][..],
        &["a.b"][..],
        &["pkg/build"][..],
        &["@scope/check"][..],
        &["run", "has space"][..],
        &["run", "we\"ird"][..],
        &["run", "ünï"][..],
    ] {
        let out = runx_with_home(dir.path(), &home, args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "runx {:?} failed:\n{}",
            args,
            stderr_of(&out)
        );
        assert!(
            stdout_of(&out).contains("NPM_RUN|run "),
            "expected fake npm to run for {:?}, got:\n{}",
            args,
            stdout_of(&out)
        );
    }
}

/// Issue #73: a hand-written `runx.toml` with an unquoted colon key produces a
/// hint showing how to quote it.
#[test]
fn unquoted_colon_key_in_hand_written_toml_shows_quoting_hint() {
    let dir = tmp();
    write_config(dir.path(), "test:rules = \"echo hi\"\n");

    let output = runx(dir.path(), &["test:rules"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("keys containing ':' or '.' must be quoted")
            && stderr.contains("\"test:rules\""),
        "expected quoting hint in stderr, got:\n{stderr}"
    );
}

#[test]
fn env_previews_multiple_tools_and_venv_order_matching_child_path() {
    let dir = tmp();
    let home = dir.path().join("home");
    let venv_bin = dir
        .path()
        .join(".venv")
        .join(if cfg!(windows) { "Scripts" } else { "bin" });
    fs::create_dir_all(&venv_bin).expect("create venv bin");

    let print_path_cmd = if cfg!(windows) {
        "echo %PATH%"
    } else {
        "printf '%s\\n' \"$PATH\""
    };
    fs::write(
        config_path(dir.path()),
        format!(
            "[runtimes]\nbun = \"1.1.0\"\nnode = \"20.11.0\"\n\n[run]\nprint_path = '{print_path_cmd}'\n"
        ),
    )
    .expect("write runx.toml");
    // `bun` lives directly in the runtime root on every platform.
    let bun_root = home.join("runtimes").join("bun").join("1.1.0");
    fs::create_dir_all(&bun_root).expect("create bun root");
    let bun_exe = if cfg!(windows) { "bun.exe" } else { "bun" };
    fs::write(bun_root.join(bun_exe), vec![0u8; 4096]).expect("write fake bun");
    fs::write(
        bun_root.join(".runx-complete.json"),
        r#"{"tool":"bun","version":"1.1.0","installed_at_secs":0,"runx_version":"test","source_url":"https://example.invalid","sha256":null}"#,
    )
    .expect("write bun receipt");
    plant_runtime(&home, "node", "20.11.0", true);

    let json_out = runx_with_home(dir.path(), &home, &["--json", "env"]);
    assert_eq!(json_out.status.code(), Some(0), "{}", stderr_of(&json_out));
    let json: serde_json::Value = serde_json::from_slice(&json_out.stdout).expect("parse json");

    let runtimes = json["runtimes"].as_array().expect("runtimes array");
    assert_eq!(runtimes.len(), 2);
    assert_eq!(runtimes[0]["tool"], "bun");
    assert_eq!(runtimes[0]["version"], "1.1.0");
    assert_eq!(runtimes[1]["tool"], "node");
    assert_eq!(runtimes[1]["version"], "20.11.0");

    let managed_path: Vec<std::path::PathBuf> = json["managed_path"]
        .as_array()
        .expect("managed_path array")
        .iter()
        .map(|entry| std::path::PathBuf::from(entry.as_str().expect("string path")))
        .collect();
    assert_eq!(managed_path.first(), Some(&venv_bin));

    // Compare against the actual child PATH prefix from running a command offline.
    let child_out = runx_with_home(
        dir.path(),
        &home,
        &["--offline", "--quiet", "run", "print_path"],
    );
    assert_eq!(
        child_out.status.code(),
        Some(0),
        "{}",
        stderr_of(&child_out)
    );
    let child_path_str = stdout_of(&child_out);
    let child_path_line = child_path_str.lines().last().unwrap_or("").trim();
    let child_entries: Vec<std::path::PathBuf> = std::env::split_paths(child_path_line).collect();
    assert!(
        child_entries.len() >= managed_path.len(),
        "child PATH shorter than managed PATH: {child_entries:?}"
    );
    assert_eq!(
        &child_entries[..managed_path.len()],
        managed_path.as_slice()
    );

    let human_out = runx_with_home(dir.path(), &home, &["env"]);
    assert_eq!(
        human_out.status.code(),
        Some(0),
        "{}",
        stderr_of(&human_out)
    );
    let human = stdout_of(&human_out);
    assert!(human.contains("bun 1.1.0"), "{human}");
    assert!(human.contains("node 20.11.0"), "{human}");
    assert!(human.contains(&venv_bin.display().to_string()), "{human}");
    assert!(!human.contains("export "), "{human}");

    // Also verify cached python resolves offline without hitting api.github.com.
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"20.11.0\"\npython = \"3.11.7\"\n",
    )
    .expect("write python runx.toml");
    plant_runtime(&home, "python", "3.11.7", true);
    let py_out = runx_with_home(dir.path(), &home, &["--offline", "--json", "env"]);
    assert_eq!(py_out.status.code(), Some(0), "{}", stderr_of(&py_out));
    let py_json: serde_json::Value = serde_json::from_slice(&py_out.stdout).expect("parse json");
    assert_eq!(py_json["runtimes"][1]["tool"], "python");
    assert_eq!(py_json["runtimes"][1]["version"], "3.11.7");
}

#[test]
fn env_preserves_paths_with_spaces_and_platform_separators() {
    let dir = tmp();
    let project = dir.path().join("my project");
    let home = dir.path().join("my cache");
    let venv_bin = project
        .join("venv")
        .join(if cfg!(windows) { "Scripts" } else { "bin" });
    fs::create_dir_all(&venv_bin).expect("create venv bin");
    fs::write(config_path(&project), "[runtimes]\nnode = \"20.11.0\"\n").expect("write runx.toml");
    plant_runtime(&home, "node", "20.11.0", true);

    let output = runx_with_home(&project, &home, &["--json", "env"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("parse json");

    let expected_sep = if cfg!(windows) { ";" } else { ":" };
    assert_eq!(json["path_separator"], expected_sep);

    let managed_path: Vec<std::path::PathBuf> = json["managed_path"]
        .as_array()
        .expect("managed_path array")
        .iter()
        .map(|entry| std::path::PathBuf::from(entry.as_str().expect("string path")))
        .collect();
    assert!(
        managed_path
            .iter()
            .all(|entry| entry.display().to_string().contains(' ')),
        "expected spaces preserved in {managed_path:?}"
    );

    let path_prefix = json["path_prefix"].as_str().expect("path_prefix string");
    assert!(path_prefix.contains(expected_sep), "{path_prefix}");
    let round_tripped: Vec<std::path::PathBuf> = std::env::split_paths(path_prefix).collect();
    assert_eq!(round_tripped, managed_path);
}

#[test]
fn env_reports_missing_cache_with_actionable_diagnostics() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"20.11.0\"\npython = \"3.11.7\"\n",
    )
    .expect("write runx.toml");

    let output = runx_with_home(dir.path(), &home, &["env"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(stderr.contains("node 20.11.0 is not installed"), "{stderr}");
    assert!(
        stderr.contains("python 3.11.7 is not installed"),
        "{stderr}"
    );
    assert!(
        stderr.contains("runx dev") || stderr.contains("runx install"),
        "{stderr}"
    );
    assert!(!home.join("runtimes").exists(), "env must not create cache");
    assert!(
        !dir.path().join("runx.lock").exists(),
        "env must not write lockfile"
    );

    let json_output = runx_with_home(dir.path(), &home, &["--json", "env"]);
    assert_eq!(json_output.status.code(), Some(1));
    let err_json: serde_json::Value =
        serde_json::from_slice(&json_output.stderr).expect("parse error json");
    let msg = err_json["error"].as_str().expect("error string");
    assert!(msg.contains("node 20.11.0"), "{msg}");
    assert!(msg.contains("python 3.11.7"), "{msg}");
}

#[test]
fn env_collides_with_preexisting_env_key_and_preserves_run_escape_hatch() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"20.11.0\"\n\n[run]\nenv = \"echo MARKER_ENV_SCRIPT_RAN\"\n",
    )
    .expect("write runx.toml");
    plant_runtime(&home, "node", "20.11.0", true);

    let builtin = runx_with_home(dir.path(), &home, &["env"]);
    assert_eq!(builtin.status.code(), Some(0), "{}", stderr_of(&builtin));
    assert!(
        !stdout_of(&builtin).contains("MARKER_ENV_SCRIPT_RAN"),
        "bare `runx env` must run built-in preview, got:\n{}",
        stdout_of(&builtin)
    );
    assert!(stdout_of(&builtin).contains("node 20.11.0"));

    let escaped = runx_with_home(dir.path(), &home, &["run", "env"]);
    assert_eq!(escaped.status.code(), Some(0), "{}", stderr_of(&escaped));
    assert!(stdout_of(&escaped).contains("MARKER_ENV_SCRIPT_RAN"));
    assert!(stderr_of(&escaped).contains("reserved"));
}

#[test]
fn env_never_leaks_unrelated_sentinel_env_var_and_leaves_project_untouched() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::write(
        config_path(dir.path()),
        "[runtimes]\nnode = \"20.11.0\"\n\n[run]\ndev = \"echo SHOULD_NOT_RUN\"\n",
    )
    .expect("write runx.toml");
    plant_runtime(&home, "node", "20.11.0", true);

    let before_entries: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();

    for args in [&["env"][..], &["--json", "env"][..]] {
        let output = Command::new(env!("CARGO_BIN_EXE_runx"))
            .args(args)
            .current_dir(dir.path())
            .env("RUNX_HOME", &home)
            .env("RUNX_UNRELATED_SENTINEL", "SECRET_SHOULD_NOT_LEAK_42")
            .output()
            .expect("run runx env");
        assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
        let combined = format!("{}\n{}", stdout_of(&output), stderr_of(&output));
        assert!(!combined.contains("RUNX_UNRELATED_SENTINEL"), "{combined}");
        assert!(
            !combined.contains("SECRET_SHOULD_NOT_LEAK_42"),
            "{combined}"
        );
        assert!(!combined.contains("SHOULD_NOT_RUN"), "{combined}");
        assert!(!combined.contains("export "), "{combined}");
    }

    let after_entries: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        before_entries, after_entries,
        "project files must stay untouched"
    );
    assert!(!dir.path().join("runx.lock").exists());
}

#[test]
fn env_resolves_range_and_lockfile_pin_offline() {
    let dir = tmp();
    let home = dir.path().join("home");
    fs::write(config_path(dir.path()), "[runtimes]\nnode = \"20\"\n").unwrap();
    plant_runtime(&home, "node", "20.9.0", true);
    plant_runtime(&home, "node", "20.10.0", true);
    plant_runtime(&home, "node", "20.11.0", false);
    plant_runtime(&home, "node", "21.0.0", true);

    let lookup = || {
        let output = runx_with_home(dir.path(), &home, &["--json", "env"]);
        assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        json["runtimes"][0]["version"].as_str().unwrap().to_owned()
    };
    assert_eq!(lookup(), "20.10.0");

    fs::write(
        dir.path().join("runx.lock"),
        "version = 1\n[runtimes.node]\nrequirement = \"20\"\nversion = \"20.9.0\"\n",
    )
    .unwrap();
    assert_eq!(lookup(), "20.9.0");

    fs::write(config_path(dir.path()), "[runtimes]\nnode = \"19\"\n").unwrap();
    let miss = runx_with_home(dir.path(), &home, &["env"]);
    assert_eq!(miss.status.code(), Some(1));
    assert!(stderr_of(&miss).contains("No cached runtime satisfies node `19`"));
}

use crate::cache::CachedRuntime;
use anyhow::{Context, Result};
use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
};

pub fn execute(
    command: &str,
    runtimes: &[CachedRuntime],
    run_dir: &Path,
    project_dir: &Path,
    passthrough: &[String],
) -> Result<ExitStatus> {
    // RUNX_TIMINGS=1 mirrors mise's MISE_TIMINGS=1: an opt-in breakdown of the
    // pre-child work, so shell-overhead claims are measurable, not asserted.
    let timings = env::var_os("RUNX_TIMINGS").is_some();
    let start = std::time::Instant::now();
    let path = child_path(runtimes, project_dir)?;
    let command = append_passthrough(command, passthrough);
    crate::flags::info(&format!("Running `{command}`"));

    let mut child = shell_command(&command);
    child
        .current_dir(run_dir)
        .env("PATH", path)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    // `spawn` + `wait` instead of `status` so the timing covers only runx's own
    // work up to the child starting, not the child's execution time.
    let mut child = child
        .spawn()
        .with_context(|| format!("Failed to start command `{command}`"))?;
    if timings {
        eprintln!("runx timing: path+spawn: {:?}", start.elapsed());
    }
    child
        .wait()
        .with_context(|| format!("Failed to wait for command `{command}`"))
}

/// Run an argv vector directly (no shell) with the same isolated PATH as
/// `[run]` commands. Used by `runx exec`.
pub fn execute_argv(
    argv: &[String],
    runtimes: &[CachedRuntime],
    run_dir: &Path,
    project_dir: &Path,
) -> Result<ExitStatus> {
    let Some(program) = argv.first() else {
        anyhow::bail!("`runx exec` needs a program after `--`");
    };
    let path = child_path(runtimes, project_dir)?;
    crate::flags::info(&format!("Running `{}`", argv.join(" ")));

    let mut child = Command::new(program);
    child
        .args(&argv[1..])
        .current_dir(run_dir)
        .env("PATH", path)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let mut child = child
        .spawn()
        .with_context(|| format!("Failed to start program `{program}`"))?;
    child
        .wait()
        .with_context(|| format!("Failed to wait for program `{program}`"))
}

/// Managed PATH entries prepended ahead of the system PATH: project venv
/// (when present), followed by each runtime's bin directories in order.
pub fn managed_path_entries(runtimes: &[CachedRuntime], project_dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    // Prepend the project's .venv/bin (or venv/bin) to PATH so that commands
    // use the project-local Python and its installed packages — mirroring how
    // Node's node_modules/.bin is implicitly on PATH.
    if let Some(venv_bin) = venv_bin_dir(project_dir) {
        paths.push(venv_bin);
    }
    for runtime in runtimes {
        for dir in &runtime.bin_dirs {
            paths.push(dir.clone());
        }
    }
    paths
}

/// PATH a child gets: project venv, runtime bins, then the system.
pub fn child_path(runtimes: &[CachedRuntime], project_dir: &Path) -> Result<OsString> {
    let mut paths = managed_path_entries(runtimes, project_dir);
    if let Some(system_path) = env::var_os("PATH") {
        for entry in env::split_paths(&system_path) {
            paths.push(entry);
        }
    }
    env::join_paths(paths).context("Failed to build child PATH")
}

fn shell_command(command: &str) -> Command {
    if cfg!(windows) {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(command);
        cmd
    } else {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(command);
        cmd
    }
}

/// Append passthrough arguments to the shell command line.
///
/// Each argument is shell-quoted so spaces and special characters arrive at
/// the spawned process as the exact token the user typed — never
/// string-concatenated raw (which would let `-- port $(rm -rf ~)` execute in
/// the user's own project shell).
fn append_passthrough(command: &str, passthrough: &[String]) -> String {
    if passthrough.is_empty() {
        return command.to_string();
    }
    let mut full = command.to_string();
    // npm eats its own flag-style args (`--port` is a real npm config key),
    // so script args need npm's `--` separator to survive. Only the `npm run`
    // form runx itself generates is handled; other package managers forward
    // args directly. ponytail: prefix match on `npm run `, not a parser.
    if command.starts_with("npm run ") {
        full.push_str(" --");
    }
    for arg in passthrough {
        full.push(' ');
        full.push_str(&shell_quote(arg));
    }
    full
}

/// Quote one argument for the shell that runs `[run]` commands.
///
/// POSIX sh: single quotes with `'\''` for embedded quotes — airtight.
/// Windows cmd has no airtight escaping scheme (`/C` re-parses with its own
/// rules); double quotes with `\"` and `%%` is the best-effort standard.
fn shell_quote(arg: &str) -> String {
    if cfg!(windows) {
        format!("\"{}\"", arg.replace('"', "\\\"").replace('%', "%%"))
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// Return the `bin` directory of a Python venv in `project_dir`, if it exists.
///
/// Checks both `.venv` and `venv` (the two standard venv directory names).
pub fn venv_bin_dir(project_dir: &Path) -> Option<PathBuf> {
    for venv_name in &[".venv", "venv"] {
        let bin = project_dir
            .join(venv_name)
            .join(if cfg!(windows) { "Scripts" } else { "bin" });
        if bin.is_dir() {
            return Some(bin);
        }
    }
    None
}

/// Build a PATH that prepends runtime bin directories to the existing system
/// PATH. Runtime dirs come first so cached versions take priority, while all
/// system tools (git, make, curl, Homebrew, etc.) remain accessible.
#[cfg(test)]
fn isolated_path(runtimes: &[CachedRuntime]) -> Result<OsString> {
    let mut paths: Vec<PathBuf> = Vec::new();

    // Runtime bin dirs first — take priority over system installs.
    for runtime in runtimes {
        for dir in &runtime.bin_dirs {
            paths.push(dir.clone());
        }
    }

    // Append existing system PATH so git, make, curl, etc. still work.
    if let Some(system_path) = env::var_os("PATH") {
        for entry in env::split_paths(&system_path) {
            paths.push(entry);
        }
    }

    env::join_paths(paths).context("Failed to build isolated PATH")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RX-UX-07: PATH construction never consumes or rewrites the parent's
    /// PATH — it builds a new value for the child only. Platform-independent,
    /// so the guarantee is pinned on Windows too, where the integration test
    /// relies on an unmodified inherited PATH reaching `cmd /C`.
    #[test]
    fn isolated_path_leaves_the_process_path_untouched() {
        let before = env::var_os("PATH").expect("a PATH to inherit");

        let built = isolated_path(&[]).expect("build PATH with no runtimes");
        assert_eq!(
            built, before,
            "with no runtimes the child PATH is exactly the inherited one"
        );

        let fake = CachedRuntime {
            root: PathBuf::from("/tmp/runx-test-root"),
            bin_dirs: vec![PathBuf::from("/tmp/runx-test-root/bin")],
        };
        let built = isolated_path(std::slice::from_ref(&fake)).expect("build PATH");
        let entries: Vec<PathBuf> = env::split_paths(&built).collect();
        assert_eq!(
            entries.first(),
            Some(&fake.bin_dirs[0]),
            "the runtime bin dir must be prepended"
        );
        assert!(
            entries.len() > 1,
            "the inherited entries must be kept after it"
        );
        assert_eq!(
            env::var_os("PATH").expect("PATH still set"),
            before,
            "building a child PATH must not mutate the process environment"
        );
    }

    #[test]
    fn shell_quote_preserves_special_characters() {
        if cfg!(windows) {
            assert_eq!(shell_quote("a b\"c%d"), "\"a b\\\"c%%d\"");
        } else {
            assert_eq!(shell_quote("it's"), "'it'\\''s'");
            assert_eq!(shell_quote("--port 3000"), "'--port 3000'");
        }
    }

    #[test]
    fn append_passthrough_leaves_command_untouched_when_empty() {
        assert_eq!(append_passthrough("echo hi", &[]), "echo hi");
        let quoted = if cfg!(windows) { "\"a\"" } else { "'a'" };
        assert_eq!(
            append_passthrough("echo hi", &["a".into()]),
            format!("echo hi {quoted}")
        );
    }

    #[test]
    fn append_passthrough_inserts_npm_separator_for_npm_run() {
        let (q_flag, q_val) = if cfg!(windows) {
            ("\"--port\"", "\"3000\"")
        } else {
            ("'--port'", "'3000'")
        };
        assert_eq!(
            append_passthrough("npm run dev", &["--port".into(), "3000".into()]),
            format!("npm run dev -- {q_flag} {q_val}")
        );
        assert_eq!(
            append_passthrough("npm run dev", &["foo".into(), "bar".into()]),
            if cfg!(windows) {
                "npm run dev -- \"foo\" \"bar\""
            } else {
                "npm run dev -- 'foo' 'bar'"
            }
        );
        assert_eq!(
            append_passthrough("npm run build", &["--port".into(), "3000".into()]),
            format!("npm run build -- {q_flag} {q_val}")
        );
        assert_eq!(
            append_passthrough("npm run dev", &[]),
            "npm run dev",
            "no passthrough args means no separator"
        );
    }

    #[test]
    fn append_passthrough_does_not_insert_separator_for_other_commands() {
        let (q_flag, q_val) = if cfg!(windows) {
            ("\"--port\"", "\"3000\"")
        } else {
            ("'--port'", "'3000'")
        };
        assert_eq!(
            append_passthrough("node serve.js 8085", &["--port".into(), "3000".into()]),
            format!("node serve.js 8085 {q_flag} {q_val}")
        );
        assert_eq!(
            append_passthrough("bun run dev", &["--port".into(), "3000".into()]),
            format!("bun run dev {q_flag} {q_val}")
        );
    }

    #[test]
    fn managed_path_entries_orders_venv_before_runtimes_and_matches_child_path_prefix() {
        let dir = tempfile::tempdir().expect("create temp dir");
        let project = dir.path();
        let venv_bin = project
            .join(".venv")
            .join(if cfg!(windows) { "Scripts" } else { "bin" });
        std::fs::create_dir_all(&venv_bin).expect("create venv bin dir");

        let node = CachedRuntime {
            root: project.join("node"),
            bin_dirs: vec![project.join("node").join("bin")],
        };
        let python = CachedRuntime {
            root: project.join("python"),
            bin_dirs: vec![
                project.join("python").join("bin"),
                project.join("python").join("Scripts"),
            ],
        };
        let runtimes = vec![node.clone(), python.clone()];

        let managed = managed_path_entries(&runtimes, project);
        assert_eq!(
            managed,
            vec![
                venv_bin,
                node.bin_dirs[0].clone(),
                python.bin_dirs[0].clone(),
                python.bin_dirs[1].clone(),
            ]
        );

        let full = child_path(&runtimes, project).expect("build child PATH");
        let full_entries: Vec<PathBuf> = env::split_paths(&full).collect();
        assert_eq!(&full_entries[..managed.len()], managed.as_slice());
    }

    #[test]
    fn managed_path_entries_handles_spaces_and_platform_separators() {
        let dir = tempfile::tempdir().expect("create temp dir");
        let project = dir.path().join("my project");
        let venv_bin = project
            .join("venv")
            .join(if cfg!(windows) { "Scripts" } else { "bin" });
        std::fs::create_dir_all(&venv_bin).expect("create venv bin dir");

        let runtime_dir = project.join("my tools").join("node 20").join("bin");
        let runtimes = vec![CachedRuntime {
            root: project.join("my tools").join("node 20"),
            bin_dirs: vec![runtime_dir.clone()],
        }];

        let managed = managed_path_entries(&runtimes, &project);
        assert_eq!(managed, vec![venv_bin, runtime_dir]);

        let joined = env::join_paths(&managed).expect("join paths with spaces");
        let expected_sep = if cfg!(windows) { ';' } else { ':' };
        assert!(joined.to_string_lossy().contains(expected_sep));
        let round_tripped: Vec<PathBuf> = env::split_paths(&joined).collect();
        assert_eq!(round_tripped, managed);
    }
}

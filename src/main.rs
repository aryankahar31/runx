// The library crate (lib.rs) owns all modules.  The binary just imports them.
use runx::cache;
use runx::cli_cache;
use runx::config;
use runx::dep;
use runx::detect;
use runx::downloader;
use runx::error;
use runx::executor;
use runx::extractor;
use runx::flags;
use runx::lock;
use runx::readiness;
use runx::registry;
use runx::runtime;
use runx::self_update;
use runx::version;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process,
};

/// Subcommand names that cannot be used as `[run]` keys, because clap resolves
/// them to built-in commands first.
///
/// A project that already defines one of these as a run command keeps working
/// via the explicit `runx run <key>` form, and [`warn_about_shadowed_keys`]
/// points that out rather than leaving the user to guess why `runx cache`
/// stopped running their script.
/// runx's global flags, which clap cannot see after an external subcommand key.
///
/// `runx dev --install` reaches [`dispatch_external`] as junk, where the
/// generic "pass it after `--`" hint would send a runx flag to the child.
/// `--locked` is deliberately absent: it belongs to `run`, not the top level,
/// so it needs the `runx run <key> --locked` form instead.
const GLOBAL_FLAGS: &[&str] = &["--install", "--offline", "--json", "--quiet", "--frozen"];

const RESERVED_COMMANDS: &[&str] = &[
    "init",
    "run",
    "lock",
    "cache",
    "doctor",
    "completions",
    "self",
    "install",
    "list",
    "which",
    "upgrade",
    "exec",
];

#[derive(Debug, Parser)]
#[command(
    name = "runx",
    version,
    about = "Universal project launcher with portable runtimes",
    after_help = "Any other argument is treated as a command key from [run] in runx.toml,\n\
                  e.g. `runx dev`. If runx.toml is missing, runx auto-detects runtimes\n\
                  from standard project files (.nvmrc, .node-version, package.json,\n\
                  .python-version, pyproject.toml).\n\n\
                  Pass arguments through to the command after `--`, e.g. `runx dev -- --port 3000`.\n\
                  Use `runx run <key>` if a command key collides with a built-in\n\
                  subcommand name."
)]
struct Cli {
    /// Emit machine-readable output: command results as JSON on stdout,
    /// errors as one JSON object on stderr. runx's own progress lines move to
    /// stderr so stdout stays parseable.
    #[arg(long, global = true)]
    json: bool,

    /// Suppress informational output and progress bars; warnings and errors
    /// still print.
    #[arg(long, global = true)]
    quiet: bool,

    /// Refuse runx's network operations, not child-process networking.
    /// Cached runtimes work only when required asset metadata is also cached;
    /// downloads and online resolution fail with an explicit error.
    #[arg(long, global = true)]
    offline: bool,

    /// Install project dependencies before running the command.
    #[arg(long, global = true)]
    install: bool,

    /// Require `runx.lock` and refuse network operations (equivalent to
    /// `--locked --offline`). Fails clearly when the lockfile is missing or
    /// does not pin the current requirement.
    #[arg(long, global = true)]
    frozen: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create a starter runx.toml in the current directory.
    Init,

    /// Run a command from [run] in runx.toml by its key.
    ///
    /// Use this when a key collides with a built-in subcommand name.
    Run {
        /// The command key to run.
        key: String,

        /// Fail instead of resolving anything runx.lock does not already pin.
        #[arg(long)]
        locked: bool,

        /// Arguments passed through to the run command, after `--`.
        #[arg(last = true)]
        passthrough: Vec<String>,
    },

    /// Write runx.lock, pinning the exact runtimes this project resolves to.
    Lock,

    /// Inspect and maintain the runtime cache: list, size, prune, clean.
    ///
    /// RX-UX-05: the four actions were only visible from `runx cache --help`,
    /// so naming them here makes them discoverable from the top level.
    Cache {
        #[command(subcommand)]
        action: CacheAction,
    },

    /// Diagnose the cache, PATH, and project readiness.
    ///
    /// Checks the runtime cache (completeness, and with --verify the recorded
    /// digests), stale shims on PATH, and - when run inside a project - its
    /// runtimes, dependencies and lockfile, with a reason for every result.
    Doctor {
        /// Also verify each runtime's executable against the digest recorded
        /// at install time. Slower (hashes every entry-point binary) but
        /// detects at-rest corruption that the fast check cannot see.
        #[arg(long)]
        verify: bool,
    },

    /// Print a shell completion script for the given shell.
    Completions {
        /// One of bash, zsh, fish, powershell, elvish.
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },

    /// Install project dependencies (e.g. `npm ci`) using the runx-managed
    /// runtime. Does not start any command.
    Install,

    /// List cached runtimes (alias for `runx cache list`).
    List,

    /// Print the executable runx would use for a runtime in this project.
    Which {
        /// Runtime id, e.g. `node`, `python`, `java`.
        tool: String,
    },

    /// Run a program with this project's runtimes on PATH.
    ///
    /// Unlike `run`, the program does not have to be declared in `[run]`.
    Exec {
        /// The program and arguments, after `--`.
        #[arg(last = true, required = true, value_name = "COMMAND")]
        command: Vec<String>,
    },

    /// Update runx itself (alias for `runx self update`).
    Upgrade,

    /// Manage runx itself.
    Self_ {
        #[command(subcommand)]
        action: SelfAction,
    },

    /// Any other word is treated as a [run] command key, so `runx dev` works.
    #[command(external_subcommand)]
    External(Vec<String>),
}

#[derive(Debug, Subcommand)]
enum SelfAction {
    /// Download and install the newest runx release, verifying its checksum.
    Update,
}

#[derive(Debug, Subcommand)]
enum CacheAction {
    /// List every cached runtime with its size and age.
    List,

    /// Report total cache size on disk.
    Size,

    /// Remove every cached runtime.
    Clean {
        /// Actually delete. Without this, the runtimes that would be removed
        /// are only listed.
        #[arg(long)]
        yes: bool,
    },

    /// Remove runtimes that have not been used recently.
    Prune {
        /// Age threshold in days, measured from last use (or install).
        #[arg(long, default_value_t = 30)]
        older_than: u64,

        /// List what would be removed without deleting anything.
        #[arg(long, conflicts_with = "yes")]
        dry_run: bool,

        /// Actually delete. Without this, the runtimes that would be removed
        /// are only listed.
        #[arg(long)]
        yes: bool,
    },

    /// Print the cache directory.
    Dir,
}

/// True when `key` matches `[A-Za-z0-9._:/@-]+` and contains no shell
/// metacharacters that require quoting in a suggested command.
fn is_safe_bare_key(key: &str) -> bool {
    !key.is_empty()
        && key.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'@' | b'-')
        })
}

/// Format a `[run]` key for POSIX shells (`sh`, `bash`, `zsh`).
///
/// Safe bare keys remain unquoted; everything else is wrapped in single quotes
/// with embedded `'` escaped as `'\''`, leaving `$`, backticks, `\`, `;`, `|`,
/// `&`, whitespace, and `"` completely inert.
#[cfg(any(not(windows), test))]
fn quote_hint_key_posix(key: &str) -> String {
    if is_safe_bare_key(key) {
        key.to_string()
    } else {
        format!("'{}'", key.replace('\'', "'\\''"))
    }
}

/// True for every code point in PowerShell's `single-quote-character` lexical
/// production (`'`, U+2018, U+2019, U+201A, U+201B).
///
/// PowerShell treats all five as closing delimiters inside a single-quoted
/// verbatim string, so each must be doubled with itself to remain literal.
#[cfg(any(windows, test))]
fn is_powershell_single_quote(ch: char) -> bool {
    matches!(ch, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}')
}

/// Format a `[run]` key for Windows PowerShell (`pwsh` / `powershell`).
///
/// Safe bare keys remain unquoted unless they start with `@` (PowerShell's
/// splatting operator). Everything else uses PowerShell verbatim single-quoted
/// strings (`'...'` with every embedded PowerShell single-quote character —
/// ASCII `'` plus Unicode U+2018..=U+201B — doubled with itself), matching
/// `install.ps1` and `runx completions powershell`, so `$`, `$(...)`,
/// backticks, `;`, `|`, `&`, `\`, `%`, whitespace, smart quotes, and `"` are
/// all inert when pasted into PowerShell.
///
/// Platform notes:
/// - `cmd.exe` does not treat `'` as a quote delimiter; `cmd.exe` requires
///   double-quote syntax (`"..."` with `""` for embedded `"`).
/// - Legacy Windows PowerShell 5.1 strips unescaped `"` when serializing
///   arguments for native executables unless `PSNativeCommandArgumentPassing`
///   (the default since PowerShell 7.3) is enabled.
#[cfg(any(windows, test))]
fn quote_hint_key_windows(key: &str) -> String {
    if is_safe_bare_key(key) && !key.starts_with('@') {
        key.to_string()
    } else {
        let mut out = String::with_capacity(key.len() + 2);
        out.push('\'');
        for ch in key.chars() {
            if is_powershell_single_quote(ch) {
                out.push(ch);
            }
            out.push(ch);
        }
        out.push('\'');
        out
    }
}

#[cfg(not(windows))]
fn quote_hint_key(key: &str) -> String {
    quote_hint_key_posix(key)
}

#[cfg(windows)]
fn quote_hint_key(key: &str) -> String {
    quote_hint_key_windows(key)
}

fn locked_hint(key: &str) -> String {
    format!(
        "`--locked` needs the explicit form: `runx run {} --locked`",
        quote_hint_key(key)
    )
}

// Clap rejects a leading --locked before dispatch_external can see the key.
fn misplaced_locked_key() -> Option<String> {
    let mut args = env::args_os()
        .skip(1)
        .filter(|arg| !arg.to_str().is_some_and(|s| GLOBAL_FLAGS.contains(&s)));
    if args.next()? != "--locked" {
        return None;
    }
    let key = args.next()?.into_string().ok()?;
    if key.is_empty()
        || key.starts_with('-')
        || key == "help"
        || RESERVED_COMMANDS.contains(&key.as_str())
    {
        return None;
    }
    Some(key)
}

fn main() {
    let cli = Cli::try_parse().unwrap_or_else(|mut err| {
        use clap::error::{ContextKind, ContextValue, ErrorKind};

        if err.kind() == ErrorKind::UnknownArgument {
            if let Some(key) = misplaced_locked_key() {
                err.insert(
                    ContextKind::Suggested,
                    ContextValue::StyledStrs(vec![locked_hint(&key).into()]),
                );
            }
        }
        err.exit()
    });
    flags::init_with_frozen(cli.json, cli.quiet, cli.offline, cli.frozen);

    if let Err(err) = run(cli) {
        if flags::json() {
            // One JSON object on stderr: the top-level message plus the full
            // context chain (root cause first), so scripts can match either.
            let chain: Vec<String> = err.chain().map(|cause| cause.to_string()).collect();
            let payload = serde_json::json!({
                "error": chain[0],
                "chain": chain,
            });
            eprintln!("{payload}");
        } else {
            eprintln!("Error: {err:#}");
        }
        process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    let install = cli.install;

    // --install only makes sense on run keys; reject it everywhere else.
    if install {
        let applies = matches!(
            cli.command,
            Some(Command::Run { .. }) | Some(Command::External(_))
        );
        if !applies {
            anyhow::bail!(
                "--install can only be used with a run command key (e.g. `runx --install dev`)."
            );
        }
    }

    match cli.command {
        Some(Command::Init) => init_config(),
        Some(Command::Install) => install_command(),
        Some(Command::List) => cli_cache::cache_list(),
        Some(Command::Which { tool }) => which_command(&tool),
        Some(Command::Exec { command }) => exec_command(&command),
        Some(Command::Upgrade) => self_update::update(),
        Some(Command::Run {
            key,
            locked,
            passthrough,
        }) => run_command(&key, locked, install, &passthrough),
        Some(Command::Lock) => lock_command(),
        Some(Command::Cache { action }) => match action {
            CacheAction::List => cli_cache::cache_list(),
            CacheAction::Size => cli_cache::cache_size(),
            CacheAction::Clean { yes } => cli_cache::cache_clean(yes),
            CacheAction::Prune {
                older_than,
                dry_run,
                yes,
            } => cli_cache::cache_prune(older_than, yes && !dry_run),
            CacheAction::Dir => cli_cache::cache_dir(),
        },
        Some(Command::Doctor { verify }) => doctor_command(verify),
        Some(Command::Completions { shell }) => completions_command(shell),
        Some(Command::Self_ { action }) => match action {
            SelfAction::Update => self_update::update(),
        },
        Some(Command::External(args)) => dispatch_external(args, install),
        None => print_help(),
    }
}

fn print_help() -> Result<()> {
    use clap::CommandFactory;
    Cli::command().print_help()?;
    println!();
    Ok(())
}

/// Print a shell completion script to stdout.
///
/// Source the output from your shell profile, e.g. for bash:
/// `runx completions bash >> ~/.bashrc`.
fn completions_command(shell: clap_complete::Shell) -> Result<()> {
    use clap::CommandFactory;
    clap_complete::generate(shell, &mut Cli::command(), "runx", &mut std::io::stdout());
    Ok(())
}

/// Handle a bare `runx <word>` invocation.
///
/// Clap routes anything that is not a known subcommand here, keeping the `--`
/// marker in the argument list. Everything after `--` is passed through to the
/// run command; anything else after the key is rejected explicitly rather than
/// silently ignored, so a user who tries `runx dev --port 3000` gets told to
/// use `--` instead of watching `--port 3000` disappear.
fn dispatch_external(args: Vec<String>, install: bool) -> Result<()> {
    let mut args = args.into_iter();
    let Some(key) = args.next() else {
        return print_help();
    };

    let extra: Vec<String> = args.collect();
    let passthrough_start = extra.iter().position(|arg| arg == "--");
    let (junk, passthrough) = match passthrough_start {
        Some(i) => (&extra[..i], &extra[i + 1..]),
        None => (&extra[..], &extra[..0]),
    };

    if !junk.is_empty() {
        // A global flag placed after the key reads as a runx flag the user
        // expects runx to act on, so `-- --install` is the wrong advice: it
        // forwards the flag to the child, which silently does nothing.
        let hint = if let Some(flag) = junk.iter().find(|arg| GLOBAL_FLAGS.contains(&arg.as_str()))
        {
            format!(
                "Hint: `{flag}` is a runx flag, so it goes before the command: `runx {flag} {key}`"
            )
        } else if junk.iter().any(|arg| arg == "--locked") {
            format!("Hint: {}", locked_hint(&key))
        } else {
            format!(
                "Hint: pass arguments after `--`: `runx {key} -- {junk}`",
                junk = junk.join(" ")
            )
        };
        return Err(error::UserError::new(format!(
            "Unexpected argument{plural} after `{key}`: {junk}\n{hint}",
            plural = if junk.len() == 1 { "" } else { "s" },
            junk = junk.join(" ")
        ))
        .into());
    }

    run_command(&key, false, install, passthrough)
}

fn init_config() -> Result<()> {
    let cwd = env::current_dir().context("Failed to determine current directory")?;
    let path = cwd.join(config::CONFIG_FILE);
    if path.exists() {
        anyhow::bail!(
            "{} already exists; refusing to overwrite it.",
            path.display()
        );
    }
    let contents = config::starter_config_for(&cwd);
    config::RunxConfig::parse_toml(&contents).with_context(|| {
        format!(
            "Internal error: generated starter config for {} is invalid TOML; refusing to write a broken {}",
            cwd.display(),
            config::CONFIG_FILE
        )
    })?;
    fs::write(&path, &contents).with_context(|| format!("Failed to write {}", path.display()))?;
    if let Err(err) = config::RunxConfig::load_from_dir(&cwd) {
        let _ = fs::remove_file(&path);
        return Err(err.context(format!(
            "Generated {} failed validation after writing; removed broken file",
            path.display()
        )));
    }
    println!("Created {}", path.display());

    // RX-UX-08: `Created <path>` alone left a beginner with no idea what was
    // detected, what the file contains, or what to run next.
    let detected = detect::detect_runtimes(&cwd);
    let runtimes = detect::detected_runtimes_map(&detected);
    let manager = dep::detect(&cwd);
    let commands: Vec<&String> = detected.inferred_commands.keys().collect();

    println!("\nDetected:");
    if runtimes.is_empty() {
        println!("  runtimes: none; the generated [runtimes] section is an example");
    } else {
        for (tool, requirement) in &runtimes {
            match detected_source(&detected, tool) {
                Some(source) => println!("  {tool} {requirement} (from {source})"),
                None => println!("  {tool} {requirement}"),
            }
        }
    }
    match &manager {
        Some(detection) => println!("  package manager: {}", detection.label),
        None => println!("  package manager: none found"),
    }
    if commands.is_empty() {
        // `starter_config_for` omits `[run]` entirely when it infers nothing,
        // so promising an example section sent users looking for one that the
        // file does not contain.
        println!("  commands: none inferred; add a [run] section to define some");
    } else {
        println!(
            "  commands: {}",
            commands
                .iter()
                .map(|key| key.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    // The next command depends on what the project actually needs: deps first
    // if it has any, otherwise straight to running something.
    let next = if manager.is_some() {
        "runx install    # install project dependencies"
    } else if commands.is_empty() {
        "runx dev        # after editing [run] in runx.toml"
    } else {
        "runx dev        # run the dev command"
    };
    println!("\nNext: {next}");
    Ok(())
}

/// The project file a detected runtime requirement came from, e.g. `.nvmrc`,
/// for the init summary.
fn detected_source<'a>(result: &'a detect::DetectionResult, tool: &str) -> Option<&'a str> {
    let entry = match tool {
        "node" => result.node.as_ref(),
        "python" => result.python.as_ref(),
        "bun" => result.bun.as_ref(),
        "go" => result.go.as_ref(),
        "deno" => result.deno.as_ref(),
        "java" => result.java.as_ref(),
        _ => None,
    };
    entry
        .and_then(|detected| detected.found())
        .map(|runtime| runtime.source.as_str())
}
/// `runx which <tool>`: the exact executable a project run would use.
///
/// Prefers an exact requirement or a lockfile pin; a range without a lock is
/// answered from the cache (newest installed match) rather than resolving over
/// the network. `which` is a diagnostic and should stay instant and offline.
fn which_command(tool: &str) -> Result<()> {
    let tool = tool.trim().to_ascii_lowercase();
    let home = cache::runx_home()?;
    let cwd = env::current_dir().context("Failed to determine current directory")?;
    let project_dir = config::find_project_dir(&cwd);

    let (requirement, lockfile) = match &project_dir {
        Some(dir) => {
            let resolved = config::load_or_detect_runtimes_only(dir)?;
            let requirement = resolved.inner.runtimes.get(&tool).cloned();
            (requirement, lock::Lockfile::load(dir)?)
        }
        None => (None, None),
    };

    let locked = lockfile
        .as_ref()
        .and_then(|lockfile| lockfile.runtimes.get(&tool))
        .filter(|entry| {
            requirement
                .as_deref()
                .is_none_or(|req| entry.requirement.is_empty() || entry.requirement == req)
        })
        .map(|entry| entry.version.clone());

    let version = match &requirement {
        Some(req) if version::validate_concrete(&tool, req).is_ok() => req.clone(),
        _ => locked
            .or_else(|| newest_cached_matching(&home, &tool, requirement.as_deref()))
            .ok_or_else(|| {
                let what = requirement
                    .as_deref()
                    .map(|req| format!("{tool} `{req}`"))
                    .unwrap_or_else(|| tool.clone());
                error::UserError::new(format!(
                    "No cached runtime satisfies {what}.\n\
                 Hint: run the project command (e.g. `runx dev`) to install it, \
                 or `runx cache list` to see what is available."
                ))
            })?,
    };

    let spec = runtime::resolve_runtime(&tool, &version)
        .with_context(|| format!("Failed to resolve runtime {tool} {version}"))?;
    let cached = cache::cached_runtime(&spec)?.ok_or_else(|| {
        error::UserError::new(format!(
            "{tool} {version} is not installed.\n\
             Hint: run the project command (e.g. `runx dev`) or `runx install` to install it."
        ))
    })?;
    let executable = cached
        .bin_dirs
        .first()
        .map(|dir| dir.join(&spec.executable))
        .ok_or_else(|| error::UserError::new(format!("{tool} {version} has no bin directory.")))?;

    if flags::json() {
        println!(
            "{}",
            serde_json::json!({
                "tool": tool,
                "version": version,
                "path": executable.display().to_string(),
                "source": project_dir.as_ref().map(|dir| dir.display().to_string()),
            })
        );
    } else {
        println!("{}", executable.display());
    }
    Ok(())
}

/// Newest cached version of `tool` matching `requirement` (open-ended if none).
fn newest_cached_matching(home: &Path, tool: &str, requirement: Option<&str>) -> Option<String> {
    let req = match requirement {
        Some(raw) => version::Req::parse(raw)?,
        None => version::Req::parse("*")?,
    };
    cache::complete_versions(home, tool)
        .filter_map(|name| version::Version::parse(&name))
        .filter(|parsed| req.matches(parsed))
        .max()
        .map(|version| version.to_three_parts())
}

/// `runx exec -- <program> ...`: run a program with this project's isolated
/// runtime PATH. Arguments are passed as an argv vector, never through a shell.
fn exec_command(argv: &[String]) -> Result<()> {
    let (run_dir, project_dir, config) = load_project_runtimes_only()?;
    let provisioned = provision(&project_dir, &config, false)?;
    for entry in &provisioned {
        cache::touch_last_used(&entry.cached.root);
    }
    let runtimes: Vec<cache::CachedRuntime> =
        provisioned.into_iter().map(|entry| entry.cached).collect();

    let status = executor::execute_argv(argv, &runtimes, &run_dir, &project_dir)?;
    std::io::stderr().flush().ok();
    process::exit(status.code().unwrap_or(1));
}

fn install_command() -> Result<()> {
    let (_, project_dir, cfg) = load_project_runtimes_only()?;
    let detections = dep::detect_all(&project_dir);
    if detections.is_empty() {
        // A package.json with no lockfile is the common case here, and it has
        // a one-command fix. The generic "ensure a lockfile exists" told the
        // user what was missing but not how to produce it.
        let hint = if project_dir.join("package.json").is_file() {
            "Hint: package.json is present but no lockfile is. Run `npm install` \
             to create package-lock.json, then `runx install` works."
                .to_string()
        } else {
            "Hint: ensure a package-lock.json (Node), yarn.lock (Yarn), pnpm-lock.yaml (pnpm), \
             bun.lock (Bun), pyproject.toml (Python), \
             go.mod (Go), deno.lock (Deno), or equivalent lockfile exists."
                .to_string()
        };
        return Err(error::UserError::new(format!(
            "No supported dependency manager found in {}.\n{hint}",
            project_dir.display()
        ))
        .into());
    }

    // Resolve JS manager conflicts: if npm is present, skip other JS managers.
    let has_npm = detections
        .iter()
        .any(|d| matches!(d.manager, dep::DepManager::Npm { .. }));
    let mut skipped_js = Vec::new();

    // Determine which managers actually need installation (not already installed).
    let mut to_install = Vec::new();
    for detection in &detections {
        let is_js_manager = matches!(
            detection.manager,
            dep::DepManager::Npm { .. }
                | dep::DepManager::Pnpm { .. }
                | dep::DepManager::Yarn { .. }
                | dep::DepManager::Bun { .. }
        );

        if is_js_manager && has_npm && !matches!(detection.manager, dep::DepManager::Npm { .. }) {
            skipped_js.push(detection.label);
            eprintln!(
                "Warning: multiple JavaScript package managers detected:\n\
                 \n\
                 * npm (package-lock.json)\n\
                 * {} ({})\n\
                 \n\
                 Using npm because package-lock.json has higher priority.\n\
                 Skipping {}.",
                detection.label,
                // Only the non-npm JS managers from `is_js_manager` reach here.
                // A new JS manager added there but not here must degrade to a
                // vaguer warning, never panic on a diagnostic path.
                match &detection.manager {
                    dep::DepManager::Pnpm { .. } => "pnpm-lock.yaml",
                    dep::DepManager::Yarn { .. } => "yarn.lock",
                    dep::DepManager::Bun { .. } => "bun.lock / bun.lockb / bunfig.toml",
                    _ => "its lockfile",
                },
                detection.label
            );
            continue;
        }

        match readiness::dep_state(&project_dir, &detection.manager) {
            readiness::DepState::Installed => {
                eprintln!("\nDependencies already installed ({})", detection.label);
                continue;
            }
            // RX-UX-01: the state the report hit. `npm ci` is about to refuse
            // this tree, so name the condition before the manager's own error
            // scrolls past, and say that nothing has been written yet.
            readiness::DepState::OutOfSync => {
                // "changed after the last install" was an mtime-era claim runx
                // no longer measures, and it named the wrong file for the
                // commoner cause: package.json declaring a dependency the
                // lockfile never recorded. `install_failure_context` prints the
                // precise condition after the attempt; this line only has to be
                // true before it.
                eprintln!(
                    "\nLockfile out of sync ({}): {} and the installed tree disagree.\n\
                     No files have been modified yet.",
                    detection.label,
                    readiness::manifest_path(&detection.manager).display()
                );
                to_install.push(detection);
            }
            readiness::DepState::Missing => to_install.push(detection),
        }
    }

    if to_install.is_empty() {
        if !skipped_js.is_empty() {
            eprintln!(
                "\nDependencies already installed ({})",
                skipped_js.join(", ")
            );
        }
        return Ok(());
    }

    // Provision runtimes only for managers that need installation.
    let provisioned = provision(&project_dir, &cfg, false)?;
    let runtimes: Vec<cache::CachedRuntime> = provisioned.into_iter().map(|e| e.cached).collect();

    let mut installed_any = false;
    for detection in &to_install {
        let before = readiness::dep_state(&project_dir, &detection.manager);
        eprintln!("\nInstalling project dependencies ({})...", detection.label);
        // RX-UX-01: on failure the manager's own error is the only thing the
        // user saw, which for npm is a raw EUSAGE dump. Add what runx knows:
        // which state was detected, whether anything changed, and the exact
        // recovery command.
        if let Err(err) = dep::install(&project_dir, detection, &runtimes) {
            let after = readiness::dep_state(&project_dir, &detection.manager);
            // Printed rather than attached as context: anyhow renders a chain
            // as `a: b`, which would fold this multi-line explanation onto one
            // line and bury the manager's own error at the end of it.
            eprintln!(
                "\n{}",
                readiness::install_failure_context(detection, before, after, &project_dir)
            );
            return Err(err);
        }
        eprintln!("Dependencies installed successfully.");
        installed_any = true;
    }

    if !skipped_js.is_empty() && !installed_any {
        eprintln!(
            "\nDependencies already installed ({})",
            skipped_js.join(", ")
        );
    }

    Ok(())
}

/// Warn when a config defines run keys that a built-in subcommand shadows.
fn warn_about_shadowed_keys(config: &config::RunxConfig) {
    let shadowed: Vec<&str> = config
        .run
        .keys()
        .map(String::as_str)
        .filter(|key| RESERVED_COMMANDS.contains(key))
        .collect();

    if !shadowed.is_empty() {
        eprintln!(
            "Note: the [run] key{plural} {keys} {is} reserved for runx built-in \
             subcommands.\n\
             Use `runx run <key>` to invoke {them} reliably.",
            is = if shadowed.len() == 1 { "is" } else { "are" },
            plural = if shadowed.len() == 1 { "" } else { "s" },
            keys = shadowed
                .iter()
                .map(|key| format!("`{key}`"))
                .collect::<Vec<_>>()
                .join(", "),
            them = if shadowed.len() == 1 { "it" } else { "them" }
        );
    }
}

/// A runtime that is present in the cache and ready to use.
struct Provisioned {
    spec: runtime::RuntimeSpec,
    cached: cache::CachedRuntime,
    /// The requirement in `runx.toml` (or detected) that produced this version.
    requirement: String,
}

/// Locate the project root and load its configuration.
///
/// Shared by `run` and `lock` so both agree on which directory is the project
/// and how auto-detection is reported. Returns the invocation directory, the
/// resolved project root, and the config: the invocation directory is where
/// project commands execute, while the root owns config, detection and the
/// lockfile.
fn load_project() -> Result<(PathBuf, PathBuf, config::RunxConfig)> {
    load_project_impl(true)
}

/// Load a project for a command that needs runtimes but no `[run]` entry:
/// `runx install` and `runx lock` work on projects with no inferable command.
fn load_project_runtimes_only() -> Result<(PathBuf, PathBuf, config::RunxConfig)> {
    load_project_impl(false)
}

fn load_project_impl(require_commands: bool) -> Result<(PathBuf, PathBuf, config::RunxConfig)> {
    let cwd = env::current_dir().context("Failed to determine current directory")?;

    // Walk up parent directories to find the project root.
    let project_dir = config::find_project_dir(&cwd).ok_or_else(|| {
        error::UserError::new(format!(
            "No runx.toml found in {} or any parent directory.\n\
             Hint: run `runx init` to create a starter config.",
            cwd.display()
        ))
    })?;

    // Commands execute in the invocation directory, never in an ancestor that
    // the walk-up happened to find: a nested directory without project files
    // must not silently run its parent's project. The ancestor still supplies
    // runtimes and commands, which is made explicit here rather than assumed.
    if project_dir != cwd {
        eprintln!(
            "Note: using runtimes and commands from {} (no project files in {}).",
            project_dir.display(),
            cwd.display()
        );
    }

    // Load config from runx.toml, or fall back to auto-detection.
    let resolved = if require_commands {
        config::load_or_detect(&project_dir)?
    } else {
        config::load_or_detect_runtimes_only(&project_dir)?
    };

    // Print the transparency banner when auto-detection was used.
    if !resolved.detection_lines.is_empty() {
        flags::info("No runx.toml found — detected from project files:");
        for line in &resolved.detection_lines {
            flags::info(line);
        }
    }

    Ok((cwd, project_dir, resolved.inner))
}

/// Ensure every runtime the config asks for is installed, and return them.
///
/// Consults `runx.lock` first: a pinned version for an unchanged requirement is
/// used verbatim. Missing runtimes are downloaded in parallel, each into its own
/// staging directory, and renamed into place only after verification — so an
/// interrupted install can never leave a partial tree that looks cached, and a
/// failed install never destroys a runtime that already worked.
fn provision(
    project_dir: &Path,
    config: &config::RunxConfig,
    locked: bool,
) -> Result<Vec<Provisioned>> {
    let lockfile = lock::Lockfile::load(project_dir)?;
    let plan = lock::plan(&config.runtimes, lockfile.as_ref(), locked)?;

    for entry in &plan {
        if let Some(note) = &entry.note {
            eprintln!("Note: {note}");
        }
    }

    // Turn each requirement into a concrete version, then into a spec.
    //
    // A lockfile pin is already concrete and is used verbatim — that is what
    // makes a locked install reproducible. Anything else may be a range, which
    // resolves to the newest published release satisfying it.
    let mode = registry::Resolution::from_env();
    let mut specs: Vec<(runtime::RuntimeSpec, String)> = Vec::new();
    for entry in &plan {
        let requirement = config
            .runtimes
            .get(&entry.tool)
            .cloned()
            .unwrap_or_else(|| entry.version.clone());

        let version = if entry.from_lock {
            entry.version.clone()
        } else {
            let chosen = registry::resolve_requirement(&entry.tool, &entry.version, mode)
                .with_context(|| format!("Failed to resolve {} `{}`", entry.tool, entry.version))?;

            if let Some(note) = &chosen.note {
                eprintln!("Note: {}: {note}", entry.tool);
            }
            if chosen.was_range {
                flags::info(&format!(
                    "Resolved {} `{}` to {}",
                    entry.tool, entry.version, chosen.version
                ));
            }
            chosen.version
        };

        let spec = if let Some(digest) = &entry.pinned_sha256 {
            let url = lockfile
                .as_ref()
                .and_then(|lock| lock.get(&entry.tool))
                .and_then(|runtime| runtime.artifacts.get(&lock::current_platform()))
                .map(|artifact| artifact.url.as_str())
                .expect("planned digest came from a current-platform lock artifact");
            runtime::resolve_locked_runtime(&entry.tool, &version, url, digest)
        } else {
            runtime::resolve_runtime(&entry.tool, &version)
        }
        .with_context(|| format!("Failed to resolve runtime {} {version}", entry.tool))?;
        specs.push((spec, requirement));
    }

    // Split into already-cached and needs-download.
    let mut provisioned: Vec<Provisioned> = Vec::new();
    let mut to_download: Vec<(runtime::RuntimeSpec, String)> = Vec::new();
    for (spec, requirement) in specs {
        if locked {
            let root = cache::runtime_root(&spec)?;
            match fs::symlink_metadata(&root) {
                Ok(_) => cache::verify_locked_artifact(&root, &spec)?,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err).context("Cannot inspect locked runtime cache"),
            }
        }
        match cache::cached_runtime(&spec)? {
            Some(cached) => {
                flags::info(&format!(
                    "Using cached {} {} at {}",
                    spec.tool,
                    spec.version,
                    cached.root.display()
                ));
                provisioned.push(Provisioned {
                    spec,
                    cached,
                    requirement,
                });
            }
            None => to_download.push((spec, requirement)),
        }
    }

    let home = cache::runx_home()?;
    let handles: Vec<_> = to_download
        .into_iter()
        .map(|(spec, requirement)| {
            let home = home.clone();
            std::thread::spawn(move || -> Result<Provisioned> {
                flags::info(&format!("Installing {} {}", spec.tool, spec.version));
                let download = downloader::download_to_temp(
                    &spec.url,
                    &spec.checksum_url,
                    spec.expected_sha256.as_deref(),
                )
                .map_err(|err| {
                    // Distinguish "the bytes differ from what was locked"
                    // from every other download failure, so a vendor-side
                    // mutation reads as the lockfile conflict it is.
                    let mismatch = format!("{err:#}").contains("SHA-256 mismatch");
                    if mismatch && spec.checksum_url.is_empty() {
                        err.context(format!(
                            "the downloaded artifact does not match the SHA-256 \
                             recorded in runx.lock for {} {} — the release was \
                             mutated upstream or the lockfile is stale",
                            spec.tool, spec.version
                        ))
                    } else if format!("{err:#}").contains("status code 404") {
                        // A 404 on a release archive means the version does not
                        // exist upstream, which a raw "status code 404" leaves
                        // the user to infer from a URL. Named here because this
                        // is the only layer that knows the tool and version.
                        err.context(format!(
                            "{} {} does not exist upstream (the release archive returned 404).\n\
                             Check the version in your project files against the vendor's \
                             release list.",
                            spec.tool, spec.version
                        ))
                    } else {
                        err.context(format!("Failed to install {} {}", spec.tool, spec.version))
                    }
                })?;
                let staging = cache::staging_dir(&home, &spec)?;

                // Record the digest that was actually verified, so `runx.lock`
                // reflects the installed bytes rather than a second fetch.
                let sha256 = download.sha256.clone();
                let result = (|| {
                    extractor::extract_archive(download.path(), &staging, spec.archive_kind)?;
                    let mut archive = fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(staging.join(cache::CACHED_ARCHIVE))?;
                    std::io::copy(&mut fs::File::open(download.path())?, &mut archive)?;
                    drop(archive);
                    cache::commit_runtime(&home, &staging, &spec, Some(sha256), locked)
                })();

                // Dropping the download deletes the temp archive even on the
                // error path, so a failed install leaks nothing.
                drop(download);

                match result {
                    Ok(cached) => Ok(Provisioned {
                        spec,
                        cached,
                        requirement,
                    }),
                    Err(err) => {
                        cache::discard_staging(&staging);
                        Err(err)
                    }
                }
            })
        })
        .collect();

    for handle in handles {
        let entry = handle
            .join()
            .map_err(|_| anyhow::anyhow!("A runtime install thread panicked"))??;
        provisioned.push(entry);
    }

    Ok(provisioned)
}

fn run_command(
    command_key: &str,
    locked: bool,
    install: bool,
    passthrough: &[String],
) -> Result<()> {
    // `--frozen` is `--locked` with networking refused. RUNX_LOCKED lets CI
    // actions (and shells) enforce the lockfile without changing every
    // invocation.
    let locked = locked || flags::frozen() || flags::locked_from_env();

    // RUNX_TIMINGS=1 mirrors mise's MISE_TIMINGS=1: opt-in per-phase timings
    // printed to stderr, used by benchmarks/shell-overhead.sh.
    let timings = env::var_os("RUNX_TIMINGS").is_some();
    let t0 = std::time::Instant::now();

    let (run_dir, project_dir, config) = load_project()?;
    warn_about_shadowed_keys(&config);

    // Resolve the command before installing anything, so a typo fails fast
    // rather than after a long download.
    if config.run.is_empty() {
        return Err(error::UserError::new(format!(
            "{} in {} defines no commands under [run].\n\
             Hint: add one (e.g. `dev = \"npm run dev\"`), or run `runx init` to create one.",
            config::CONFIG_FILE,
            project_dir.display()
        ))
        .into());
    }
    let command = config.command(command_key)?.to_string();
    let t1 = std::time::Instant::now();

    // RX-UX-03: under --offline, state the prerequisites before doing any work.
    // Without this the first sign of an uncached runtime was a refused download
    // URL, which reads like a network error rather than a cache miss, and gave
    // no way to tell a missing runtime from a missing dependency.
    //
    // Only under --offline: an online run can fix a cache miss by downloading,
    // so there is nothing to warn about, and printing a summary on every
    // healthy run would change long-standing output.
    if flags::offline() {
        let report = readiness::Report::collect(&project_dir, &config, true);
        eprint!("{}", report.render_preflight());
        if let Some(blocker) = report.blockers().first() {
            if let Ok(Some(lockfile)) = lock::Lockfile::load(&project_dir) {
                if let Ok(planned) = lock::plan(&config.runtimes, Some(&lockfile), false) {
                    for entry in &planned {
                        if let Some(note) = &entry.note {
                            eprintln!("  ~ {note}");
                        }
                    }
                }
            }
            // Name the subject as well as the condition: "not installed" alone
            // does not say whether a runtime or a dependency is missing, which
            // is the confusion RX-UX-03 reported.
            return Err(error::UserError::new(format!(
                "Cannot run `{command_key}` offline: {} is {}.{}",
                blocker.subject,
                blocker.detail,
                blocker
                    .fix
                    .as_deref()
                    .map(|fix| format!("\nFix: {fix}"))
                    .unwrap_or_default()
            ))
            .into());
        }
    }

    let provisioned = provision(&project_dir, &config, locked)?;
    let t2 = std::time::Instant::now();

    // Record use before running, so `runx cache prune` measures real activity.
    // Without this, age falls back to the install date and a runtime used every
    // day for a year would look untouched since installation — and get pruned.
    for entry in &provisioned {
        cache::touch_last_used(&entry.cached.root);
    }

    let runtimes: Vec<cache::CachedRuntime> =
        provisioned.into_iter().map(|entry| entry.cached).collect();

    if timings {
        eprintln!("runx timing: config: {:?}", t1.duration_since(t0));
        eprintln!("runx timing: cache: {:?}", t2.duration_since(t1));
    }

    // --install: detect dependency managers and install deps before execution.
    if install {
        let detections = dep::detect_all(&project_dir);
        let has_npm = detections
            .iter()
            .any(|d| matches!(d.manager, dep::DepManager::Npm { .. }));

        for detection in &detections {
            let is_js_manager = matches!(
                detection.manager,
                dep::DepManager::Npm { .. }
                    | dep::DepManager::Pnpm { .. }
                    | dep::DepManager::Yarn { .. }
                    | dep::DepManager::Bun { .. }
            );

            if is_js_manager && has_npm && !matches!(detection.manager, dep::DepManager::Npm { .. })
            {
                continue;
            }

            if !dep::deps_installed(&project_dir, &detection.manager) {
                eprintln!("\nInstalling project dependencies ({})...", detection.label);
                dep::install(&project_dir, detection, &runtimes)?;
                eprintln!("Dependencies installed successfully.");
            }
        }

        // If we skipped JS managers but npm was one of them, that's fine — npm was handled.
        // If nothing was installed but deps were already present, that's also fine.
    }

    // Determine dependency state before execution.  The hint fires
    // unconditionally when deps are missing — a real JS runtime can exit 0
    // even when the inner command fails, so exit-code gating is unreliable.
    let deps_missing = deps_are_missing(&project_dir, &run_dir);
    // Printed before the child starts, not after it fails. A Node
    // MODULE_NOT_FOUND dump is ~20 lines, which pushed the one actionable line
    // off the visible screen; the state is already known here.
    if deps_missing {
        let install_cmds = detect_install_commands(&project_dir);
        if install_cmds.len() == 1 {
            eprintln!(
                "Warning: project dependencies are not installed.\n\
                 Run `{install_cmd}` in {dir} if the command below fails.",
                install_cmd = install_cmds[0],
                dir = project_dir.display(),
            );
        } else if !install_cmds.is_empty() {
            eprintln!(
                "Warning: project dependencies are not installed.\n\
                 Run one of the following in {dir} if the command below fails:\n  {cmds}",
                dir = project_dir.display(),
                cmds = install_cmds.join("\n  ")
            );
        }
    }

    let status = executor::execute(&command, &runtimes, &run_dir, &project_dir, passthrough)?;
    // process::exit doesn't flush stdio; ensure the hint (eprintln!) is visible.
    std::io::stderr().flush().ok();
    process::exit(status.code().unwrap_or(1));
}

/// Detect the dependency install commands from project files.
/// Returns all detected managers in priority order, applying JS conflict resolution.
fn detect_install_commands(project_dir: &Path) -> Vec<&'static str> {
    let mut commands = Vec::new();
    let detections = dep::detect_all(project_dir);
    let has_npm = detections
        .iter()
        .any(|d| matches!(d.manager, dep::DepManager::Npm { .. }));

    for detection in &detections {
        let is_js_manager = matches!(
            detection.manager,
            dep::DepManager::Npm { .. }
                | dep::DepManager::Pnpm { .. }
                | dep::DepManager::Yarn { .. }
                | dep::DepManager::Bun { .. }
        );

        if is_js_manager && has_npm && !matches!(detection.manager, dep::DepManager::Npm { .. }) {
            continue;
        }

        let cmd = match &detection.manager {
            dep::DepManager::Npm { .. } => "npm install",
            dep::DepManager::Yarn { .. } => "yarn install",
            dep::DepManager::Pnpm { .. } => "pnpm install",
            dep::DepManager::Bun { .. } => "bun install",
            dep::DepManager::PythonPyproject { .. } => {
                if dep::has_build_system(&project_dir.join("pyproject.toml")) {
                    "pip install -e ."
                } else {
                    "pip install (see [project.dependencies] in pyproject.toml)"
                }
            }
            dep::DepManager::PythonRequirements { .. } => "pip install -r requirements.txt",
            dep::DepManager::Uv { .. } => "uv sync --frozen",
            dep::DepManager::Poetry { .. } => "poetry install",
            dep::DepManager::Go { .. } => "go mod download",
            dep::DepManager::Deno { .. } => "deno install",
        };
        commands.push(cmd);
    }

    // Fallback: if no lockfile-based managers detected but package.json exists,
    // fall back to npm install (matching legacy behavior).
    if commands.is_empty() && project_dir.join("package.json").is_file() {
        commands.push("npm install");
    }
    commands
}

/// True when a project has a dependency manifest but no installed deps.
///
/// Checks all detected managers, applying JS conflict resolution (npm wins).
/// For the hint, we only care if the dependency directory/file is MISSING entirely,
/// not whether it's outdated (mtime check). The mtime heuristic is used by `runx install`
/// to decide whether to run the install command, but the hint should be conservative.
fn deps_are_missing(project_dir: &Path, run_dir: &Path) -> bool {
    let detections = dep::detect_all(project_dir);
    // Apply JS conflict resolution: if npm is detected, it's the primary JS manager.
    let has_npm = detections
        .iter()
        .any(|d| matches!(d.manager, dep::DepManager::Npm { .. }));
    let primary_js_manager = if has_npm {
        detections
            .iter()
            .find(|d| matches!(d.manager, dep::DepManager::Npm { .. }))
    } else {
        detections.iter().find(|d| {
            matches!(
                d.manager,
                dep::DepManager::Pnpm { .. }
                    | dep::DepManager::Yarn { .. }
                    | dep::DepManager::Bun { .. }
            )
        })
    };

    let mut any_missing = false;
    for detection in &detections {
        let is_js_manager = matches!(
            detection.manager,
            dep::DepManager::Npm { .. }
                | dep::DepManager::Pnpm { .. }
                | dep::DepManager::Yarn { .. }
                | dep::DepManager::Bun { .. }
        );

        // Skip non-primary JS managers
        if is_js_manager {
            if let Some(primary) = primary_js_manager {
                if detection.label != primary.label {
                    continue;
                }
            }
        }

        // For the hint, check if the dependency directory/file is MISSING entirely.
        // We don't use mtime here — the hint should fire only when deps are clearly absent.
        let missing = match &detection.manager {
            dep::DepManager::Npm { .. }
            | dep::DepManager::Yarn { .. }
            | dep::DepManager::Pnpm { .. } => {
                dep::has_js_dependencies(project_dir)
                    && !(run_dir.join("node_modules").is_dir()
                        || project_dir.join("node_modules").is_dir())
            }
            dep::DepManager::PythonPyproject { .. }
            | dep::DepManager::PythonRequirements { .. }
            | dep::DepManager::Uv { .. }
            | dep::DepManager::Poetry { .. } => {
                !(run_dir.join(".venv").is_dir()
                    || run_dir.join("venv").is_dir()
                    || project_dir.join(".venv").is_dir()
                    || project_dir.join("venv").is_dir())
            }
            dep::DepManager::Bun { .. } => {
                dep::has_js_dependencies(project_dir)
                    && !(run_dir.join("node_modules").is_dir()
                        || project_dir.join("node_modules").is_dir())
            }
            dep::DepManager::Go { .. } => !project_dir.join("go.sum").is_file(),
            dep::DepManager::Deno { lockfile } => match std::fs::read_to_string(lockfile) {
                Ok(content) => {
                    let trimmed = content.trim();
                    trimmed.is_empty() || trimmed == "{}" || trimmed == "[]"
                }
                Err(_) => true,
            },
        };
        if missing {
            any_missing = true;
        }
    }

    // Fallback: if no lockfile-based managers detected but package.json exists,
    // consider deps missing (matching legacy fallback to npm).
    if !any_missing
        && detections.is_empty()
        && project_dir.join("package.json").is_file()
        // An empty package.json has no node_modules even after a successful
        // install, so absence alone must not imply missing dependencies.
        && dep::has_js_dependencies(project_dir)
    {
        // Check if node_modules is missing
        any_missing =
            !(run_dir.join("node_modules").is_dir() || project_dir.join("node_modules").is_dir());
    }

    any_missing
}

/// Diagnose the cache and PATH.
///
/// Checks each cached runtime directory for a valid completion receipt or a
/// missing executable (truncated install), plus empty orphan directories,
/// abandoned staging directories, and stray files; and checks PATH for stale
/// shims pointing into the runx cache.
///
/// With `verify`, each complete runtime's entry-point binary is additionally
/// hashed against the digest recorded at install time, so replaced or
/// corrupted bytes are caught. Exits non-zero when something needs fixing.
fn doctor_command(verify: bool) -> Result<()> {
    let home = cache::runx_home()?;
    let runtimes = cache::runtimes_dir(&home);
    let stale = cache::stale_staging(&home)?;
    let mut broken: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let runx_paths = runx_binaries_on_path();
    let current_exe = env::current_exe()
        .ok()
        .map(|path| fs::canonicalize(&path).unwrap_or(path));
    let duplicate_runx_warning = if runx_paths.len() > 1 {
        let paths = runx_paths
            .iter()
            .map(|path| {
                let current = current_exe
                    .as_ref()
                    .is_some_and(|current| same_executable_path(path, current));
                format!(
                    "  - {}{}",
                    path.display(),
                    if current { " (currently running)" } else { "" }
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        Some(format!(
            "Warning: Multiple `runx` binaries found on PATH:\n{paths}\n\
             This can cause version mismatches. Consider removing unused installations."
        ))
    } else {
        None
    };
    if flags::json() {
        if let Some(warning) = &duplicate_runx_warning {
            notes.push(warning.clone());
        }
    }
    // Structured results for `--json`; ignored in human mode.
    let mut entries_json: Vec<serde_json::Value> = Vec::new();
    let mut entry = |tool: &str, version: &str, status: &str| {
        entries_json.push(serde_json::json!({
            "tool": tool,
            "version": version,
            "status": status,
        }));
    };

    if !flags::json() {
        println!("runx doctor — checking {}", runtimes.display());
        if let Some(warning) = &duplicate_runx_warning {
            println!("{warning}");
        }
    }

    if !runtimes.exists() {
        if !flags::json() {
            flags::info("  ✓ no cache yet — nothing to diagnose");
        }
    } else {
        for tool_dir in read_dir_sorted(&runtimes)? {
            let tool = file_name_of(&tool_dir);
            if !tool_dir.is_dir() {
                broken.push(format!("stray file {}", tool_dir.display()));
                continue;
            }

            let versions = read_dir_sorted(&tool_dir)?;
            let mut saw_runtime = false;
            for version_dir in versions {
                let name = file_name_of(&version_dir);
                if cache::is_staging_name(&name) {
                    if stale.contains(&version_dir) {
                        broken.push(format!(
                            "abandoned download {tool}/{name} (interrupted install)"
                        ));
                    } else {
                        notes.push(format!(
                            "download in progress or recently interrupted: {tool}/{name}"
                        ));
                    }
                    continue;
                }
                saw_runtime = true;

                // A runtime installed before archive retention has no
                // `.runx-archive`, so `--locked` cannot re-verify it and fails
                // with an error that otherwise only appears at run time. Warn
                // here, where the user is already looking for cache problems.
                if cache::is_complete(&version_dir)
                    && !version_dir.join(cache::CACHED_ARCHIVE).is_file()
                {
                    notes.push(format!(
                        "{tool} {name}: no retained release archive, so `--locked` runs \
                         cannot verify it (ordinary runs are unaffected) — delete {} \
                         and re-run to reinstall it",
                        version_dir.display()
                    ));
                }

                let spec = runtime::resolve_runtime(&tool, &name).ok();
                if cache::is_complete(&version_dir) {
                    if verify {
                        match spec
                            .as_ref()
                            .map(|s| cache::verify_integrity(&version_dir, s))
                        {
                            Some(cache::Integrity::Verified) => {
                                entry(&tool, &name, "verified");
                                if !flags::json() {
                                    println!("  ✓ {tool} {name} (verified)");
                                }
                            }
                            Some(cache::Integrity::Corrupt { expected, actual }) => {
                                broken.push(format!(
                                    "{tool} {name}: executable does not match the digest \
                                     recorded at install time (expected {expected}, got {actual}) \
                                     — reinstall by running its project command again"
                                ));
                                entry(&tool, &name, "corrupt");
                            }
                            // No recorded digest: pre-dating integrity
                            // recording. Reported, not failed.
                            _ => {
                                notes.push(format!(
                                    "{tool} {name}: complete but has no recorded \
                                     executable digest to verify against"
                                ));
                                entry(&tool, &name, "unverifiable");
                                if !flags::json() {
                                    println!("  ✓ {tool} {name}");
                                }
                            }
                        }
                    } else {
                        entry(&tool, &name, "ok");
                        if !flags::json() {
                            println!("  ✓ {tool} {name}");
                        }
                    }
                } else if spec
                    .as_ref()
                    .is_some_and(|s| cache::has_expected_executable(&version_dir, s))
                {
                    // Pre-marker install; healed on next use.
                    notes.push(format!(
                        "{tool} {name}: legacy install without a receipt; will be adopted on next use"
                    ));
                    entry(&tool, &name, "legacy");
                } else if read_dir_sorted(&version_dir)?.is_empty() {
                    broken.push(format!("empty orphan directory {tool}/{name}"));
                    entry(&tool, &name, "orphan");
                } else {
                    broken.push(format!(
                        "{tool} {name}: incomplete — missing the expected executable"
                    ));
                    entry(&tool, &name, "incomplete");
                }
            }
            if !saw_runtime {
                notes.push(format!("no runtimes installed for {tool}"));
            }
        }
    }

    let home_canonical = fs::canonicalize(&home).unwrap_or_else(|_| home.clone());
    for (tool, shim) in runx_shims_on_path(&home_canonical) {
        broken.push(format!(
            "`{tool}` on PATH points into the runx cache ({}) — stale shim, remove it",
            shim.display()
        ));
    }

    // RX-UX-05: versions and verification state are above; disk usage needed a
    // separate `runx cache size`. Report it here so one command answers all
    // three questions, and point at the commands that manage it.
    let cache_total = cache::directory_size(&runtimes);

    let project_dir = env::current_dir()
        .ok()
        .and_then(|cwd| config::find_project_dir(&cwd));
    let runtime_advice = project_dir.as_deref().and_then(runtime_table_advice);
    if flags::json() {
        if let Some(advice) = runtime_advice {
            notes.push(advice.to_owned());
        }
        // Structured report on stdout; a failing doctor still exits non-zero
        // with its summary as a JSON error on stderr (via the top-level
        // handler), so scripts can detect failure without parsing this body.
        let payload = serde_json::json!({
            "healthy": broken.is_empty(),
            "cache_dir": runtimes.display().to_string(),
            "cache_bytes": cache_total,
            "runtimes": entries_json,
            "notes": notes,
            "broken": broken,
        });
        println!("{payload}");
        if broken.is_empty() {
            return Ok(());
        }
        return Err(error::UserError::new(format!(
            "runx doctor found {} issue{}.",
            broken.len(),
            if broken.len() == 1 { "" } else { "s" }
        ))
        .into());
    }

    // Show the exact PATH runx would prepend for the current project, if run
    // from one — the direct answer to "why is the wrong version running".
    //
    // `not_ready` counts project-readiness failures separately from `broken`:
    // a missing dependency is not a damaged cache, and `broken` drives both the
    // exit code and the cache-repair advice. Keeping them apart preserves
    // doctor's exit-code contract for anyone running it as a health gate.
    let mut not_ready = Vec::new();
    // Project-scoped notes are collected separately from the cache-wide ones
    // gathered above. Printing both under one heading put cache findings — a
    // Python with no recorded digest, say — inside "Project readiness" for a
    // project that uses neither Python nor that runtime.
    let mut project_notes = Vec::new();
    if let Some(project_dir) = project_dir {
        if let Some(advice) = runtime_advice {
            project_notes.push(advice.to_owned());
        }
        print_project_detection(&project_dir, &mut project_notes)?;
        let resolved = config::load_or_detect_runtimes_only(&project_dir)?;
        print_resolved_paths(&project_dir, &resolved.inner)?;

        // RX-UX-06: the session could not tell whether doctor looked at
        // dependencies, the lockfile or offline readiness. It did not.
        // Every check carries its own pass/warn/fail reason.
        let report = readiness::Report::collect(&project_dir, &resolved.inner, flags::offline());
        println!("Project readiness in {}:", project_dir.display());
        for line in readiness::render_section(&report) {
            println!("{line}");
        }
        for note in &project_notes {
            println!("  ~ {note}");
        }
        // Warnings count here, not just blockers: a warn means a
        // prerequisite is unmet, and printing "everything looks healthy"
        // under a ✗ or ~ made `runx doctor` useless as a health gate —
        // `runx dev` exited 1 on a project doctor had just called healthy.
        // The exit code still reflects cache health only, so anyone using
        // doctor as a gate keeps the contract they have.
        not_ready = report
            .checks()
            .filter(|check| check.status != readiness::Status::Pass)
            .map(|check| format!("{}: {}", check.subject, check.detail))
            .collect();
    }

    println!(
        "Cache: {} in {}",
        cache::format_size(cache_total),
        runtimes.display()
    );
    // Cache-wide findings belong here, under the cache heading, whether or not
    // the current directory is a project at all.
    for note in &notes {
        println!("  ~ {note}");
    }
    println!(
        "  Manage it with `runx cache list`, `runx cache size`, \
         `runx cache prune`, `runx cache clean`."
    );

    if broken.is_empty() {
        // Don't claim health while a readiness check above printed a ✗ or ~.
        if not_ready.is_empty() {
            println!("✓ everything looks healthy");
        } else {
            // "unresolved checks", not "cannot run": a warn may be an absent
            // runx.lock, which pins nothing but stops nothing. The ✗/~ marks
            // in the section above already say which are fatal.
            println!(
                "✓ the runtime cache is healthy\n\
                 ~ this project has unresolved checks: {}\n\
                   See the project readiness section above for each fix.",
                not_ready.join("; ")
            );
        }
        return Ok(());
    }

    for issue in &broken {
        println!("  ✗ {issue}");
    }
    Err(error::UserError::new(format!(
        "runx doctor found {} issue{}.\n\
         Fixes: `runx cache clean --yes` removes everything (recommended when\n\
         truncation is suspected), `runx cache prune --yes` clears abandoned\n\
         downloads, or reinstall a runtime by simply running its project command\n\
         again — a broken cache entry is replaced automatically.",
        broken.len(),
        if broken.len() == 1 { "" } else { "s" }
    ))
    .into())
}

/// Check the original keys before deserialization discards unknown tables.
/// An unreadable or invalid file should not change JSON doctor's cache verdict.
fn runtime_table_advice(project_dir: &Path) -> Option<&'static str> {
    let raw = fs::read_to_string(project_dir.join(config::CONFIG_FILE)).ok()?;
    let table = raw.parse::<toml::Table>().ok()?;
    if table.get("runtime").is_some_and(toml::Value::is_table) && !table.contains_key("runtimes") {
        Some("runx.toml: Did you mean [runtimes] instead of [runtime]? The singular table is ignored.")
    } else {
        None
    }
}

/// Report what auto-detection would find in the current project, so a
/// multi-runtime project's requirements are visible at a glance.
///
/// Fully offline: presence is checked directly against the cache layout
/// (`runtimes/<tool>/<version>`), never through `resolve_runtime`, which can
/// fetch a release index. Ranges and open-ended requirements are noted as
/// resolving on the next run rather than resolved here.
fn print_project_detection(project_dir: &Path, notes: &mut Vec<String>) -> Result<()> {
    let detected = detect::detect_runtimes(project_dir);
    let found: Vec<(&str, &detect::DetectedRuntime)> = detected
        .slots()
        .into_iter()
        .filter_map(|(tool, slot)| {
            slot.and_then(detect::Detected::found)
                .map(|runtime| (tool, runtime))
        })
        .collect();

    if found.is_empty() {
        return Ok(());
    }

    println!("Project runtimes detected in {}:", project_dir.display());
    let home = cache::runx_home()?;
    for (tool, runtime) in &found {
        let requirement = if runtime.requirement == "*" {
            "latest".to_string()
        } else {
            runtime.requirement.clone()
        };
        println!("  {tool} {requirement} ({})", runtime.source);

        if version::validate_concrete(tool, &runtime.requirement).is_err() {
            notes.push(format!(
                "{tool} {requirement}: requirement resolves to a concrete version on the next run"
            ));
        } else if !cache::is_complete(&cache::runtime_root_in(&home, tool, &runtime.requirement)) {
            notes.push(format!(
                "{tool} {requirement}: detected but not cached — installed on the next `runx dev`"
            ));
        }
    }

    if detected.inferred_commands.is_empty() {
        notes.push(
            "no inferable run commands (no scripts in package.json); \
             define some in runx.toml"
                .to_string(),
        );
    }
    Ok(())
}

/// Print the exact PATH runx would prepend for the current project's runtimes.
///
/// Only runtimes that are already cached are shown: doctor is diagnostic and
/// never triggers a download or a release-list lookup, so ranges without a
/// lockfile pin are skipped rather than resolved over the network.
fn print_resolved_paths(project_dir: &Path, config: &config::RunxConfig) -> Result<()> {
    let lockfile = lock::Lockfile::load(project_dir)?;
    let plan = lock::plan(&config.runtimes, lockfile.as_ref(), false)?;

    for entry in &plan {
        let requirement = config
            .runtimes
            .get(&entry.tool)
            .cloned()
            .unwrap_or_else(|| entry.version.clone());
        let version = if entry.from_lock {
            entry.version.clone()
        } else {
            requirement
        };
        if version::validate_concrete(&entry.tool, &version).is_err() {
            continue;
        }
        let Ok(spec) = runtime::resolve_runtime(&entry.tool, &version) else {
            continue;
        };
        if let Some(cached) = cache::cached_runtime(&spec)? {
            if let Some(bin) = cached.bin_dirs.first() {
                println!("Resolved PATH for `{}`: {}", entry.tool, bin.display());
            }
        }
    }
    Ok(())
}

/// Directory entries sorted by name, so doctor output is stable across runs.
fn read_dir_sorted(path: &Path) -> Result<Vec<PathBuf>> {
    let mut entries: Vec<PathBuf> = fs::read_dir(path)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    Ok(entries)
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string()
}

/// Managed tool names that could be shimmed on the user's PATH.
///
/// Derived from the runtime table plus `python3` (which python-build-standalone
/// installs alongside `python`), so a new runtime is checked automatically.
fn managed_tools() -> Vec<&'static str> {
    let mut ids: Vec<&'static str> = runtime::RUNTIME_IDS.to_vec();
    ids.push("python3");
    ids.sort_unstable();
    ids
}

/// Find distinct executable `runx` files in PATH order.
fn runx_binaries_on_path() -> Vec<PathBuf> {
    #[cfg(windows)]
    let executable = "runx.exe";
    #[cfg(not(windows))]
    let executable = "runx";

    let mut found: Vec<PathBuf> = Vec::new();
    for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(executable);
        if !is_executable_file(&candidate) {
            continue;
        }
        let resolved = fs::canonicalize(&candidate).unwrap_or(candidate);
        if !found
            .iter()
            .any(|existing| same_executable_path(existing, &resolved))
        {
            found.push(resolved);
        }
    }
    found
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

fn same_executable_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

/// Find PATH entries resolving to one of the managed tools *inside* the runx
/// cache. Such a shim survives `runx cache clean` and then silently runs
/// nothing, so doctor flags it.
fn runx_shims_on_path(home: &Path) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
        if dir == Path::new("") {
            continue;
        }
        for tool in managed_tools() {
            let candidate = dir.join(tool);
            if candidate.is_file() {
                let real = fs::canonicalize(&candidate).unwrap_or(candidate);
                if real.starts_with(home) {
                    found.push(((*tool).to_string(), real));
                }
            }
        }
    }
    found
}

/// Write `runx.lock` pinning what this project currently resolves to.
///
/// Runtimes are installed as part of locking. A digest can only be recorded if
/// it was actually verified, so locking without installing would mean writing
/// hashes runx never checked.
fn lock_command() -> Result<()> {
    let (_run_dir, project_dir, config) = load_project_runtimes_only()?;

    if config.runtimes.is_empty() {
        return Err(
            error::UserError::new("Nothing to lock: this project declares no [runtimes].").into(),
        );
    }

    let provisioned = provision(&project_dir, &config, false)?;

    // Preserve entries for other platforms recorded by teammates.
    let mut lockfile = lock::Lockfile::load(&project_dir)?.unwrap_or_else(lock::Lockfile::new);
    lockfile.version = lock::SCHEMA_VERSION;

    for entry in &provisioned {
        // The digest comes from the install receipt, so it reflects the bytes on
        // disk. A runtime adopted from a pre-receipt install has none; the
        // version is still pinned.
        let sha256 = cache::read_receipt(&entry.cached.root).and_then(|receipt| receipt.sha256);

        lockfile.record(
            &entry.spec.tool,
            &entry.requirement,
            &entry.spec.version,
            &entry.spec.url,
            sha256.as_deref(),
        );

        match &sha256 {
            Some(_) => flags::info(&format!(
                "Locked {} {}",
                entry.spec.tool, entry.spec.version
            )),
            None => flags::info(&format!(
                "Locked {} {} (version only — no recorded checksum for this install)",
                entry.spec.tool, entry.spec.version
            )),
        }
    }

    lockfile.save(&project_dir)?;
    flags::info(&format!(
        "Wrote {}",
        lock::lock_path(&project_dir).display()
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_bare_key_allowlist_accepts_normal_keys_and_rejects_metacharacters() {
        for safe in [
            "dev",
            "test",
            "build:prod",
            "lint_all",
            "ci/linux",
            "release-1.0.0",
            "pkg@1.0",
            "@scope/build",
        ] {
            assert!(
                is_safe_bare_key(safe),
                "expected {safe:?} to be allowlisted"
            );
        }

        for unsafe_key in [
            "",
            "two words",
            "tab\tkey",
            "semi;echo_PWN",
            "dollar$HOME",
            "sub$(echo_HI)",
            "tick`id`",
            r"back\slash",
            "pipe|cmd",
            "amp&cmd",
            r#"say "hi""#,
            "don't",
            "glob*",
            "quest?",
            "env%TEMP%",
            "bang!key",
            "tilde~key",
            "unicode_é",
        ] {
            assert!(
                !is_safe_bare_key(unsafe_key),
                "expected {unsafe_key:?} to require quoting"
            );
        }
    }

    #[test]
    fn posix_hint_quoting_uses_single_quotes_and_escapes_embedded_apostrophes() {
        for bare in ["dev", "test", "build:prod", "lint_all", "@scope/build"] {
            assert_eq!(quote_hint_key_posix(bare), bare);
        }

        for (key, expected) in [
            ("", "''"),
            ("two words", "'two words'"),
            ("semi;echo_PWN", "'semi;echo_PWN'"),
            ("dollar$HOME", "'dollar$HOME'"),
            ("sub$(echo_HI)", "'sub$(echo_HI)'"),
            ("tick`id`", "'tick`id`'"),
            (r"back\slash", r"'back\slash'"),
            ("pipe|cmd", "'pipe|cmd'"),
            ("amp&cmd", "'amp&cmd'"),
            (r#"say "hi""#, r#"'say "hi"'"#),
            ("don't", r"'don'\''t'"),
            (r"don't\build", r"'don'\''t\build'"),
            ("team\u{2018}s build", "'team\u{2018}s build'"),
            ("team\u{2019}s build", "'team\u{2019}s build'"),
            ("low\u{201A}quote", "'low\u{201A}quote'"),
            ("rev\u{201B}quote", "'rev\u{201B}quote'"),
        ] {
            assert_eq!(quote_hint_key_posix(key), expected, "key: {key:?}");
        }
    }

    #[test]
    fn windows_hint_quoting_uses_powershell_verbatim_single_quotes() {
        for bare in ["dev", "test", "build:prod", "lint_all", "pkg@1.0"] {
            assert_eq!(quote_hint_key_windows(bare), bare);
        }

        // Leading `@` triggers variable splatting in PowerShell and must be quoted.
        assert_eq!(quote_hint_key_windows("@scope/build"), "'@scope/build'");

        for (key, expected) in [
            ("", "''"),
            ("two words", "'two words'"),
            ("semi;echo_PWN", "'semi;echo_PWN'"),
            ("dollar$HOME", "'dollar$HOME'"),
            ("sub$(echo_HI)", "'sub$(echo_HI)'"),
            ("tick`id`", "'tick`id`'"),
            (r"back\slash", r"'back\slash'"),
            ("pipe|cmd", "'pipe|cmd'"),
            ("amp&cmd", "'amp&cmd'"),
            (r#"say "hi""#, r#"'say "hi"'"#),
            ("don't", "'don''t'"),
            (r"don't\build", r"'don''t\build'"),
            ("team\u{2018}s build", "'team\u{2018}\u{2018}s build'"),
            ("team\u{2019}s build", "'team\u{2019}\u{2019}s build'"),
            ("low\u{201A}quote", "'low\u{201A}\u{201A}quote'"),
            ("rev\u{201B}quote", "'rev\u{201B}\u{201B}quote'"),
            (
                "x\u{2019}; Write-Output PWNED; \u{2019}",
                "'x\u{2019}\u{2019}; Write-Output PWNED; \u{2019}\u{2019}'",
            ),
        ] {
            assert_eq!(quote_hint_key_windows(key), expected, "key: {key:?}");
        }
    }

    #[test]
    fn locked_hint_formats_expected_command_for_target_platform() {
        assert_eq!(
            locked_hint("build:prod"),
            "`--locked` needs the explicit form: `runx run build:prod --locked`"
        );
        assert_eq!(
            locked_hint("sub$(echo_HI)"),
            "`--locked` needs the explicit form: `runx run 'sub$(echo_HI)' --locked`"
        );

        let expected_apostrophe = if cfg!(windows) {
            "`--locked` needs the explicit form: `runx run 'don''t' --locked`"
        } else {
            r"`--locked` needs the explicit form: `runx run 'don'\''t' --locked`"
        };
        assert_eq!(locked_hint("don't"), expected_apostrophe);
    }
}

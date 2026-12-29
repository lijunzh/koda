//! CLI argument parsing and application entry point.
//!
//! Consumed by [`crate::run()`] which is the single `pub` surface
//! the binary calls into.

use crate::pipes::eprintln;
use crate::*;
use koda_tui::tui_app;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};

const ABOUT: &str = "Koda, an AI coding agent for your terminal.

Run `koda` to start an interactive thread, or `koda exec` to run one prompt and exit.";

const USAGE: &str = "koda [OPTIONS] [PROMPT]
       koda [OPTIONS] <COMMAND> [ARGS]";

const AFTER_HELP: &str = "Examples:
  koda                               Start an interactive thread
  koda \"fix the failing test\"        Start one with a first prompt
  koda resume --last                 Continue the most recent thread
  koda exec \"explain this codebase\"  Run one prompt and print the reply
  git diff | koda exec \"review it\"   Send what is piped in with the prompt

Documentation: https://lijunzh.github.io/koda/";

/// The command line: `koda`, its subcommands, and their flags.
#[derive(Parser, Debug)]
#[command(
    name = "koda",
    version,
    about = ABOUT,
    override_usage = USAGE,
    after_help = AFTER_HELP,
    max_term_width = 100,
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Removed in 0.7.0 (`koda -p`): `koda exec` runs a prompt.
    #[arg(
        short,
        long,
        value_name = "PROMPT",
        hide = true,
        allow_hyphen_values = true
    )]
    prompt: Option<String>,

    /// Prompt to start the interactive thread with.
    #[arg(value_name = "PROMPT")]
    positional_prompt: Option<String>,

    /// Removed in 0.7.0, with `koda -p`.
    #[arg(long, value_name = "FORMAT", hide = true)]
    output_format: Option<String>,

    #[command(flatten)]
    thread: ThreadFlags,

    #[command(flatten)]
    flags: ConfigFlags,

    /// Attach images to the first prompt (repeatable, or comma-separated).
    #[arg(short = 'i', long = "image", value_name = "FILE", value_delimiter = ',', action = clap::ArgAction::Append, display_order = 8)]
    images: Vec<PathBuf>,

    /// Set a config.toml value for this run.
    ///
    /// Use a dotted key for a nested value, for example
    /// `-c model_providers.lm-studio.base_url=http://localhost:1234/v1`. The
    /// value is read as TOML, or as plain text if it isn't valid TOML.
    /// Repeatable; nothing is saved. A flag that sets the same value, such as
    /// --model, wins.
    #[arg(
        display_order = 11,
        short = 'c',
        long = "config",
        value_name = "KEY=VALUE",
        value_parser = koda_config::parse_override,
        action = clap::ArgAction::Append,
        global = true
    )]
    config: Vec<koda_config::Override>,
}

/// The flags that pick a thread: which one, and its model. `koda` and
/// `koda exec` take them; `koda serve`'s client sends them in
/// `thread/start` instead.
#[derive(clap::Args, Debug, Default, Clone)]
struct ThreadFlags {
    /// Resume a saved thread by id (as `koda resume <id>` does).
    #[arg(
        display_order = 15,
        short = 's',
        long = "resume",
        value_name = "THREAD"
    )]
    resume: Option<String>,

    /// Provider endpoint, for a local server or a gateway.
    #[arg(long, value_name = "URL", display_order = 3)]
    base_url: Option<String>,

    /// Model to use: an alias such as `claude-opus`, which also picks its
    /// provider, or an id, which goes to the provider in use (add
    /// `--provider`).
    #[arg(short = 'm', long, display_order = 1)]
    model: Option<String>,

    /// Provider, such as anthropic, openai, gemini, lm-studio or llama-cpp (an unknown one lists them all).
    #[arg(long, display_order = 2)]
    provider: Option<String>,

    /// Run on a local model that Koda starts with llama.cpp.
    ///
    /// The model is Qwen3.8-Flash-Next on a Mac with 128 GB of memory, and
    /// LFM3-1.7B (a 1 GB download, for a quick try) elsewhere; set
    /// `oss_model` in config.toml to choose another. Koda stops the model
    /// server when it exits.
    #[arg(long, display_order = 4)]
    oss: bool,

    /// Local provider for --oss: llama-cpp (the default; Koda starts it), lm-studio or ollama.
    ///
    /// lm-studio and ollama must already be running.
    #[arg(
        long = "local-provider",
        value_name = "PROVIDER",
        requires = "oss",
        display_order = 5
    )]
    local_provider: Option<String>,

    /// Work in a new Git worktree of the project.
    ///
    /// The worktree is a detached checkout of HEAD, outside the repository,
    /// under ~/.config/koda/worktrees/. It stays after Koda exits; remove it
    /// with `git worktree remove <path>`. With `koda fork <id>`, the copy
    /// opens in a new worktree of the repository that thread worked in.
    #[arg(long, display_order = 10)]
    worktree: bool,

    /// Run in this process instead of on the background server.
    ///
    /// By default an interactive thread runs on `koda serve`, which Koda
    /// starts when needed, so a thread goes on after its window closes.
    #[arg(long, conflicts_with = "remote", display_order = 16)]
    no_daemon: bool,

    /// Connect to a background server at this address (unix://PATH).
    ///
    /// Koda doesn't start or replace a server given this way.
    #[arg(long, value_name = "ADDR", display_order = 17)]
    remote: Option<String>,
}

impl ThreadFlags {
    /// Take what `koda` was given before the subcommand where the
    /// subcommand wasn't: `koda --model x exec` is `koda exec --model x`.
    fn inherit(&mut self, root: &Self) {
        inherit(&mut self.resume, &root.resume);
        inherit(&mut self.base_url, &root.base_url);
        inherit(&mut self.model, &root.model);
        inherit(&mut self.provider, &root.provider);
        self.oss |= root.oss;
        inherit(&mut self.local_provider, &root.local_provider);
        self.worktree |= root.worktree;
        self.no_daemon |= root.no_daemon;
        inherit(&mut self.remote, &root.remote);
    }

    /// The flags given, by name.
    fn given(&self) -> Vec<&'static str> {
        [
            ("--resume", self.resume.is_some()),
            ("--base-url", self.base_url.is_some()),
            ("--model", self.model.is_some()),
            ("--provider", self.provider.is_some()),
            ("--oss", self.oss),
            ("--local-provider", self.local_provider.is_some()),
            ("--worktree", self.worktree),
            ("--no-daemon", self.no_daemon),
            ("--remote", self.remote.is_some()),
        ]
        .into_iter()
        .filter_map(|(name, given)| given.then_some(name))
        .collect()
    }
}

/// The flags that are config values for this run: `koda`, `koda exec` and
/// `koda serve` take them.
#[derive(clap::Args, Debug, Default, Clone)]
struct ConfigFlags {
    /// Agent to run: a built-in one, or a JSON file in .koda/agents/ or ~/.config/koda/agents/.
    ///
    /// The default is config.toml's `agent`, else `default`.
    #[arg(short, long, display_order = 13)]
    agent: Option<String>,

    /// Directory to work in (default: the current directory).
    #[arg(
        short = 'C',
        long = "cd",
        visible_alias = "project-root",
        value_name = "DIR",
        display_order = 9
    )]
    project_root: Option<PathBuf>,

    /// Context window size in tokens, for a server that doesn't report one.
    ///
    /// Overrides the agent file, the server's report and Koda's model table.
    #[arg(
        long,
        value_name = "TOKENS",
        value_parser = parse_context_window,
        display_order = 14
    )]
    max_context_tokens: Option<u64>,

    /// How much the model reasons: low, medium, high, xhigh or max.
    ///
    /// Claude models take these levels, and each has its own default. For an
    /// OpenAI-compatible server the value is sent as `reasoning_effort`.
    #[arg(
        long,
        visible_alias = "effort",
        value_name = "LEVEL",
        display_order = 6
    )]
    reasoning_effort: Option<String>,

    /// What Koda may do without asking: auto (the default) or plan.
    ///
    /// auto: edits and commands run without asking, inside the sandbox. A
    /// command that needs to leave the sandbox and a dangerous one (such as rm
    /// -rf or git push --force) ask first. With no sandbox on this machine,
    /// every edit and command asks.
    ///
    /// plan: read only. Commands run in a read-only sandbox; Koda looks
    /// around, proposes a plan, and asks before carrying it out.
    ///
    /// config.toml's `mode` sets the default.
    #[arg(long, value_parser = ["auto", "plan"], display_order = 7)]
    mode: Option<String>,

    /// Add MCP servers for this run only, from a JSON file or inline JSON.
    ///
    /// Use the `{"mcpServers": {...}}` format of `.mcp.json` files.
    /// Repeatable; a later server wins a name clash, and these win over
    /// servers added with `koda mcp add`. Nothing is saved.
    #[arg(
        long,
        value_name = "FILE|JSON",
        action = clap::ArgAction::Append,
        display_order = 12
    )]
    mcp_config: Vec<String>,
}

impl ConfigFlags {
    /// As [`ThreadFlags::inherit`]; MCP servers given before the
    /// subcommand come first, so the subcommand's win a name clash.
    fn inherit(&mut self, root: &Self) {
        inherit(&mut self.agent, &root.agent);
        inherit(&mut self.project_root, &root.project_root);
        inherit(&mut self.max_context_tokens, &root.max_context_tokens);
        inherit(&mut self.reasoning_effort, &root.reasoning_effort);
        inherit(&mut self.mode, &root.mode);
        let mine = std::mem::take(&mut self.mcp_config);
        self.mcp_config = root.mcp_config.iter().cloned().chain(mine).collect();
    }

    /// The flags given other than `--project-root`, by name: what
    /// `koda mcp` refuses.
    fn given_beyond_project_root(&self) -> Vec<&'static str> {
        [
            ("--agent", self.agent.is_some()),
            ("--max-context-tokens", self.max_context_tokens.is_some()),
            ("--reasoning-effort", self.reasoning_effort.is_some()),
            ("--mode", self.mode.is_some()),
            ("--mcp-config", !self.mcp_config.is_empty()),
        ]
        .into_iter()
        .filter_map(|(name, given)| given.then_some(name))
        .collect()
    }
}

fn inherit<T: Clone>(mine: &mut Option<T>, root: &Option<T>) {
    if mine.is_none() {
        mine.clone_from(root);
    }
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run one prompt without an interactive thread, then exit.
    ///
    /// The reply goes to stdout and progress to stderr. Koda answers its own
    /// approval requests: it allows what --mode allows, refuses destructive
    /// commands and anything outside the sandbox, and leaves a question
    /// unanswered. With --json, stdout carries one JSON-RPC message per line
    /// instead of the reply.
    Exec(Box<ExecArgs>),
    /// Resume a saved thread (pick from a list, or --last for the most recent).
    ///
    /// Give a thread's id, or its first characters. A prompt after the id is
    /// sent once the thread opens.
    Resume(ResumeArgs),
    /// Copy a saved thread and continue in the copy (pick from a list, or --last).
    ///
    /// The original thread is left unchanged. With --worktree and an id, the
    /// copy opens in a new Git worktree.
    Fork(ResumeArgs),
    /// Archive a saved thread by id.
    ///
    /// An archived thread stays saved, but `koda resume` no longer lists
    /// or opens it until `koda unarchive` brings it back. If it is open,
    /// it is closed first, and a turn running in it stops.
    Archive(ThreadArchiveArgs),
    /// Unarchive a saved thread by id.
    Unarchive(ThreadArchiveArgs),
    /// Manage the MCP servers every thread starts.
    ///
    /// Threads already open pick up a change after `/mcp reconnect`.
    Mcp(crate::mcp_cmd::McpCli),
    /// Run the background server that interactive threads use.
    ///
    /// By default it listens on a Unix socket, ~/.config/koda/serve/koda.sock,
    /// and serves several clients at once; `koda` starts it when needed. With
    /// --stdio it serves one client on stdin and stdout. Either way the
    /// client speaks JSON-RPC, one message per line.
    ///
    /// The client chooses each thread's model, so --model, --provider,
    /// --base-url and --resume aren't accepted here; -c and the other config
    /// flags are.
    Serve(ServeArgs),
    /// Open Koda's desktop app (macOS).
    ///
    /// The one installed beside this koda (Homebrew puts it in koda's
    /// prefix), else /Applications/Koda.app or ~/Applications/Koda.app. It
    /// works on the same background server as koda, so a thread is in both.
    App,
    // Without this, `server` would be read as a prompt and sent to the model.
    /// Removed: Koda no longer has a server mode
    #[command(hide = true)]
    Server {
        #[arg(hide = true, trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

/// `koda archive` and `koda unarchive`: which thread, and where Koda's
/// host is, as Codex's `codex archive <SESSION>` takes its remote options.
#[derive(clap::Args, Debug)]
struct ThreadArchiveArgs {
    /// Thread id, or its first characters.
    ///
    /// A full id names any thread. A shorter one is looked for among the
    /// threads of the current directory, or of the one `koda -C <DIR>`
    /// names before the command.
    #[arg(value_name = "THREAD")]
    target: String,

    /// Run in this process instead of on the background server.
    #[arg(long, conflicts_with = "remote")]
    no_daemon: bool,

    /// Connect to a background server at this address (unix://PATH).
    #[arg(long, value_name = "ADDR")]
    remote: Option<String>,
}

/// `koda resume`'s flags: which thread, a prompt, and `koda`'s own.
#[derive(clap::Args, Debug)]
struct ResumeArgs {
    #[command(flatten)]
    which: WhichThread,

    #[command(flatten)]
    thread: ThreadFlags,

    #[command(flatten)]
    flags: ConfigFlags,

    /// Attach images to the prompt (repeatable, or comma-separated).
    #[arg(short = 'i', long = "image", value_name = "FILE", value_delimiter = ',', action = clap::ArgAction::Append, display_order = 8)]
    images: Vec<PathBuf>,
}

/// The thread `koda resume` and `koda exec resume` open, and the prompt.
#[derive(clap::Args, Debug, Default)]
struct WhichThread {
    /// Thread id, or its first characters. Without one (or --last), pick from a list.
    #[arg(value_name = "THREAD")]
    id: Option<String>,

    /// The most recent thread in this project.
    ///
    /// With --last, a single argument is the prompt.
    #[arg(long)]
    last: bool,

    /// Prompt to send once the thread opens.
    #[arg(value_name = "PROMPT")]
    prompt: Option<String>,
}

impl WhichThread {
    /// The thread to open, and the prompt. With `--last`, a lone
    /// argument is the prompt: `koda resume --last "…"`.
    fn resolve(mut self) -> Result<(Option<koda_tui::thread_id::Resume>, Option<String>)> {
        use koda_tui::thread_id::Resume;
        if self.last {
            if self.prompt.is_some() {
                anyhow::bail!("give a thread id or --last, not both");
            }
            return Ok((Some(Resume::Last), self.id.take()));
        }
        Ok((self.id.map(Resume::Id), self.prompt))
    }
}

/// `koda serve`'s own flags.
#[derive(clap::Args, Debug)]
struct ServeArgs {
    /// Serve one client on stdin and stdout.
    #[arg(long, conflicts_with = "listen")]
    stdio: bool,

    /// Where to listen: unix:// (the default socket), unix://PATH, or stdio://.
    ///
    /// The default socket is ~/.config/koda/serve/koda.sock. stdio:// is the
    /// same as --stdio.
    #[arg(long, value_name = "URL")]
    listen: Option<String>,

    /// Stop the background server at the default socket, or the one --listen names.
    ///
    /// Its open threads close; they stay saved.
    #[arg(long, conflicts_with = "stdio")]
    stop: bool,

    /// Make sure the background server is running at this koda's version, then exit.
    ///
    /// Starts one when none answers, and replaces an older one when no turn
    /// runs in it. Prints one JSON object: `status` is `alreadyRunning`,
    /// `started` or `restarted` (exit 0), or why it isn't ready (exit 1).
    /// For other clients, such as the desktop app; `koda` does the same.
    #[arg(long, conflicts_with_all = ["stdio", "stop"])]
    start: bool,

    /// With --start: what to do with turns running in an older server,
    /// `wait` for them or `stop` them, before replacing it.
    #[arg(long, value_name = "WAIT|STOP", requires = "start", value_parser = ["wait", "stop"])]
    running_turns: Option<String>,

    /// Stop once idle (no client, no work) this many seconds. The TUI
    /// starts its server this way.
    #[arg(long, hide = true, value_name = "SECS", conflicts_with = "stdio")]
    idle_exit_secs: Option<u64>,

    /// Run as a service that launchd, or another service manager, keeps running.
    ///
    /// Exits with 0 when it is stopped, and with 75 when it made way for a
    /// newer koda: the service manager starts it again after any exit but 0,
    /// and koda waits for that instead of starting a server of its own.
    #[arg(long, conflicts_with_all = ["stdio", "stop", "start", "idle_exit_secs"])]
    managed: bool,

    /// Install the server as a macOS service: always running, from login on.
    ///
    /// launchd starts it at login, after a crash and after an update. It
    /// keeps this shell's PATH, and reads API keys saved with /key.
    #[arg(long, conflicts_with_all = ["stdio", "stop", "start", "managed", "idle_exit_secs"])]
    install: bool,

    /// Stop the service that --install made, and remove it.
    ///
    /// Running turns end, as with --stop; the threads stay saved.
    #[arg(long, conflicts_with_all = ["stdio", "stop", "start", "managed", "idle_exit_secs", "install", "listen"])]
    uninstall: bool,

    #[command(flatten)]
    flags: ConfigFlags,
}

/// The exit code of a `koda serve --managed` that made way for a newer Koda:
/// not 0, so its service manager starts it again (`EX_TEMPFAIL`).
const UPDATED_EXIT: i32 = 75;

/// `koda exec`'s flags: its own, and the same thread and config flags as
/// `koda`'s.
#[derive(clap::Args, Debug)]
#[command(args_conflicts_with_subcommands = true)]
struct ExecArgs {
    #[command(subcommand)]
    command: Option<ExecCommand>,

    #[command(flatten)]
    thread: ThreadFlags,

    #[command(flatten)]
    flags: ConfigFlags,

    /// Prompt to run; `-` or none reads it from stdin.
    ///
    /// Beside a prompt, what is piped in goes with it as a `<stdin>` block.
    /// Close the pipe to start the turn.
    #[arg(value_name = "PROMPT")]
    prompt: Option<String>,

    /// Print one JSON-RPC message per line on stdout instead of the reply.
    ///
    /// The messages are the thread, the turn and its items, the requests
    /// Koda answered and how, and `exec/summary` last.
    #[arg(long)]
    json: bool,

    /// With --json, also print text and command output as it streams.
    #[arg(long, requires = "json")]
    json_deltas: bool,

    #[command(flatten)]
    output: ExecOutput,
}

/// `koda exec`'s subcommands.
#[derive(Subcommand, Debug)]
enum ExecCommand {
    /// Run a prompt in a saved thread (by id, or --last for the most recent).
    Resume(ExecResumeArgs),
    /// Copy a saved thread and run a prompt in the copy.
    ///
    /// Without a prompt, only copy it and print the copy's id. With
    /// --worktree, the copy runs in a new worktree of the repository the
    /// thread worked in.
    Fork(ExecForkArgs),
}

/// `koda exec fork`'s arguments: the thread, the prompt, and `koda exec
/// resume`'s flags.
#[derive(clap::Args, Debug)]
struct ExecForkArgs {
    /// Thread id, or its first characters.
    #[arg(value_name = "THREAD_ID")]
    thread_id: String,

    /// Prompt to run in the copy; `-` reads it from stdin, and none only copies.
    ///
    /// Beside a prompt, what is piped in goes with it as a `<stdin>` block.
    /// Close the pipe to start the turn.
    #[arg(value_name = "PROMPT")]
    prompt: Option<String>,

    #[command(flatten)]
    thread: ThreadFlags,

    #[command(flatten)]
    flags: ConfigFlags,

    /// Print one JSON-RPC message per line on stdout instead of the reply.
    #[arg(long)]
    json: bool,

    /// With --json, also print text and command output as it streams.
    #[arg(long, requires = "json")]
    json_deltas: bool,

    #[command(flatten)]
    output: ExecOutput,
}

/// `koda exec resume`'s flags: `koda exec`'s, and which thread.
#[derive(clap::Args, Debug)]
struct ExecResumeArgs {
    #[command(flatten)]
    which: WhichThread,

    #[command(flatten)]
    thread: ThreadFlags,

    #[command(flatten)]
    flags: ConfigFlags,

    /// Print one JSON-RPC message per line on stdout instead of the reply.
    #[arg(long)]
    json: bool,

    /// With --json, also print text and command output as it streams.
    #[arg(long, requires = "json")]
    json_deltas: bool,

    #[command(flatten)]
    output: ExecOutput,
}

/// What `koda exec` and `koda exec resume` both take besides the prompt.
#[derive(clap::Args, Debug, Default)]
struct ExecOutput {
    /// Write the last reply to this file.
    #[arg(short = 'o', long = "output-last-message", value_name = "FILE")]
    output_last_message: Option<PathBuf>,

    /// A JSON Schema file the last reply must match; the run exits 1 if it
    /// doesn't.
    #[arg(long = "output-schema", value_name = "FILE")]
    output_schema: Option<PathBuf>,

    /// Attach images to the prompt (repeatable, or comma-separated).
    #[arg(short = 'i', long = "image", value_name = "FILE", value_delimiter = ',', action = clap::ArgAction::Append, display_order = 8)]
    images: Vec<PathBuf>,
}

const ONE_SHOT_REMOVED: &str = "`koda -p` and `--output-format` were removed in 0.7.0.
Run a prompt with `koda exec \"<prompt>\"`, or `koda exec --json` for the client \
protocol's notifications, one JSON-RPC message per line (`exec/summary` last).
See https://lijunzh.github.io/koda/headless.html";

const STDIN_NOT_A_TERMINAL: &str = "stdin is not a terminal. To run a piped prompt, use \
`koda exec`, as in `git diff | koda exec`.";

const SERVER_REMOVED: &str = "`koda server` has been removed. Koda no longer speaks ACP, \
so editors can't connect to it.
Run `koda` in a terminal, `koda exec --json <prompt>` from a script, or
`koda serve --stdio` to drive Koda from a program.
See https://lijunzh.github.io/koda/serve.html";

pub(crate) async fn run() -> Result<()> {
    let mut cli = Cli::parse();

    if matches!(cli.command, Some(Command::App)) {
        match open_desktop_app() {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    }
    if matches!(cli.command, Some(Command::Server { .. })) {
        eprintln!("{SERVER_REMOVED}");
        std::process::exit(1);
    }

    let mut inv = parse_invocation(&mut cli)?;
    refuse_host_flags(&inv);
    // Read before anything starts, so a bad path stops the run first.
    let tui_images = koda_tui::input::load_images(&inv.tui_images)?;
    let (run_overrides, oss_plan) = apply_config_overrides(&mut cli, &inv)?;

    // Resolve project root
    let project_root_given = inv.flags.project_root.is_some();
    let project_root = resolve_project_root(&mut inv.flags)?;

    // A first run is one with no config directory yet. Ask before anything
    // below creates it: the log database and the thread database both live
    // there, so asking after them (as Koda did since #693) never found a
    // first run and onboarding never opened.
    let first_run = onboarding::is_first_run();

    // The config file, with this run's `-c` values and flags: a broken
    // file, or a `-c` value for an unknown key or provider, stops the start
    // here, before anything is written or started.
    let user_config = koda_client::load_config(&koda_tui::user_config::file()?)
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    // Logs go to the log database, and to `<log_dir>/koda.log` when the
    // config file sets `log_dir`, as Codex's do (see `logging`).
    let config_dir = koda_config::config_dir()?;
    let log_dir = user_config
        .config
        .log_dir
        .as_deref()
        .map(|dir| crate::logging::resolve_log_dir(dir, &config_dir));
    let _logging = crate::logging::init(&config_dir, log_dir).await?;
    // A panic in `koda serve` or `koda exec` goes into the log, as one in
    // the TUI does: a release build aborts on it, and a server the TUI
    // started has nowhere to print it.
    if inv.serving.is_some() || inv.headless_run.is_some() {
        koda_tui::panic_log::install();
    }

    let worktree = open_worktree(
        &mut inv,
        &project_root,
        project_root_given,
        run_overrides,
        &config_dir,
    )
    .await?;
    let project_root = match &worktree {
        Some(worktree) => worktree.checkout.cwd.clone(),
        None => project_root,
    };

    tracing::info!("Koda starting. Project root: {:?}", project_root);

    // `koda mcp`: the stored servers, through a host, then exit.
    if let Some(mcp) = inv.mcp_cli {
        return mcp.run(project_root).await;
    }

    // `koda archive` and `koda unarchive`: one request to the host the TUI
    // would use, then exit.
    if let Some((target, unarchive)) = inv.archiving {
        let backend = tui_backend(&inv.thread, run_overrides, &config_dir)?;
        return archive_thread(&backend, &project_root, &config_dir, &target, unarchive).await;
    }

    // `koda serve`: on stdio, stdout is the protocol, so warnings go to
    // stderr, as `koda exec --json`'s do; on a socket, clients come and go
    // until a signal stops it.
    if let Some(serve) = inv.serving.take() {
        return serve_command(serve, project_root, config_dir, _logging).await;
    }

    let oss_server = start_oss_server(&oss_plan, &mut inv.thread, &config_dir).await?;

    // The model choice goes to `thread/start`, as Codex's TUI passes its
    // model to `thread/start`; the host resolves an alias (`claude-haiku`
    // picks Anthropic) and fills in the rest from the saved choice.
    let named = tui_app::Named {
        provider: inv.thread.provider.take(),
        base_url: inv.thread.base_url.take(),
        model: inv.thread.model.take(),
        mode: user_config
            .flag_value("mode")
            .and_then(|mode| mode.clone().try_into().ok()),
    };

    let launch = Launch {
        project_root,
        project_root_given,
        resume: inv.resume.take(),
        fork: inv.fork,
        pick_thread: inv.pick_thread,
        worktree,
        oss_server,
        named,
    };
    if let Some(run) = inv.headless_run.take() {
        return run_exec(launch, run, _logging).await;
    }

    // Interactive mode: full REPL experience
    let version_check = koda_tui::updates::spawn_version_check();

    // Onboarding asks which provider to use, so a start that already chose
    // one skips it, as Codex shows only the screens its resolved setup still
    // needs: `--provider`, `--base-url` (the host takes the provider from
    // the address) or `-c model_provider`; a model alias picks one too,
    // which the TUI learns once the thread opens. A model id alone doesn't
    // say which provider.
    let first_run = first_run
        && launch.named.provider.is_none()
        && launch.named.base_url.is_none()
        && user_config.flag_value("model_provider").is_none();

    // The TUI needs a terminal; a piped prompt is `koda exec`'s. Checked
    // after the flags, so a bad one is reported first, and before a thread
    // is created for nothing.
    if !atty_is_terminal() {
        eprintln!("{STDIN_NOT_A_TERMINAL}");
        drop(launch);
        std::process::exit(1);
    }

    let backend = tui_backend(&inv.thread, run_overrides, &config_dir)?;
    run_tui(
        launch,
        inv.tui_prompt.take(),
        tui_images,
        backend,
        first_run,
        version_check,
    )
    .await
}

/// What the command line asks for, once each subcommand has taken the flags
/// that apply to it.
struct Invocation {
    thread: ThreadFlags,
    flags: ConfigFlags,
    resume: Option<koda_tui::thread_id::Resume>,
    fork: bool,
    pick_thread: bool,
    /// The TUI's start: its first prompt and images.
    tui_prompt: Option<String>,
    tui_images: Vec<PathBuf>,
    mcp_cli: Option<crate::mcp_cmd::McpCli>,
    serving: Option<ServeArgs>,
    /// `koda archive` or `koda unarchive`: the thread, and which of the two.
    archiving: Option<(String, bool)>,
    headless_run: Option<headless::Run>,
}

impl Invocation {
    fn exec(&mut self, args: ExecArgs, root_images: Vec<PathBuf>) -> Result<headless::Run> {
        let name = match &args.command {
            Some(ExecCommand::Resume(_)) => "koda exec resume",
            Some(ExecCommand::Fork(_)) => "koda exec fork",
            None => "koda exec",
        };
        if let Some(error) = exec_prompt_refusal(name, self.tui_prompt.is_some()) {
            eprintln!("error: {error}");
            std::process::exit(2);
        }
        match args {
            ExecArgs {
                command: Some(ExecCommand::Resume(r)),
                ..
            } => self.exec_resume(r, root_images),
            ExecArgs {
                command: Some(ExecCommand::Fork(f)),
                ..
            } => self.exec_fork(f, root_images),
            args => self.exec_plain(args, root_images),
        }
    }

    fn exec_resume(
        &mut self,
        mut r: ExecResumeArgs,
        root_images: Vec<PathBuf>,
    ) -> Result<headless::Run> {
        let Self {
            thread,
            flags,
            resume,
            ..
        } = self;
        r.thread.inherit(thread);
        r.flags.inherit(flags);
        refuse_resume_flag(&r.thread, "koda exec resume");
        let (which, prompt) = r.which.resolve()?;
        let Some(which) = which else {
            anyhow::bail!("koda exec resume needs a thread id, or --last");
        };
        *resume = Some(which);
        *thread = std::mem::take(&mut r.thread);
        *flags = std::mem::take(&mut r.flags);
        let mut output = r.output;
        if output.images.is_empty() {
            output.images = root_images;
        }
        exec_run(prompt, r.json, r.json_deltas, output)
    }

    fn exec_fork(
        &mut self,
        mut f: ExecForkArgs,
        root_images: Vec<PathBuf>,
    ) -> Result<headless::Run> {
        let Self {
            thread,
            flags,
            resume,
            fork,
            ..
        } = self;
        f.thread.inherit(thread);
        f.flags.inherit(flags);
        refuse_resume_flag(&f.thread, "koda exec fork");
        *fork = true;
        *resume = Some(koda_tui::thread_id::Resume::Id(f.thread_id));
        *thread = std::mem::take(&mut f.thread);
        *flags = std::mem::take(&mut f.flags);
        let mut output = f.output;
        if output.images.is_empty() {
            output.images = root_images;
        }
        match f.prompt {
            // Only the fork, as `codex exec fork` without a prompt.
            None => {
                if !output.images.is_empty() || output.output_last_message.is_some() {
                    anyhow::bail!("koda exec fork takes --image and -o only with a prompt");
                }
                Ok(exec_fork_only(f.json))
            }
            prompt => exec_run(prompt, f.json, f.json_deltas, output),
        }
    }

    fn exec_plain(
        &mut self,
        mut args: ExecArgs,
        root_images: Vec<PathBuf>,
    ) -> Result<headless::Run> {
        let Self {
            thread,
            flags,
            resume,
            ..
        } = self;
        args.thread.inherit(thread);
        args.flags.inherit(flags);
        *thread = std::mem::take(&mut args.thread);
        *flags = std::mem::take(&mut args.flags);
        *resume = thread.resume.take().map(koda_tui::thread_id::Resume::Id);
        let mut output = args.output;
        if output.images.is_empty() {
            output.images = root_images;
        }
        exec_run(args.prompt, args.json, args.json_deltas, output)
    }

    fn tui_thread(&mut self, command: Command, root_images: Vec<PathBuf>) -> Result<()> {
        let Self {
            thread,
            flags,
            resume,
            fork,
            pick_thread,
            tui_prompt,
            tui_images,
            ..
        } = self;
        let mut r = match command {
            Command::Resume(r) => r,
            Command::Fork(r) => {
                *fork = true;
                r
            }
            _ => unreachable!("matched above"),
        };
        r.thread.inherit(thread);
        r.flags.inherit(flags);
        refuse_resume_flag(&r.thread, if *fork { "koda fork" } else { "koda resume" });
        let (which, prompt) = r.which.resolve()?;
        *pick_thread = which.is_none();
        *resume = which;
        *tui_prompt = prompt.or(tui_prompt.take());
        *thread = std::mem::take(&mut r.thread);
        *flags = std::mem::take(&mut r.flags);
        *tui_images = if r.images.is_empty() {
            root_images
        } else {
            r.images
        };
        Ok(())
    }

    fn serve(&mut self, mut args: ServeArgs) {
        let Self {
            thread,
            flags,
            serving,
            tui_prompt,
            ..
        } = self;
        if let Some(error) = serve_refusal(&args, thread, tui_prompt.is_some()) {
            eprintln!("error: {error}");
            std::process::exit(2);
        }
        args.flags.inherit(flags);
        if args.install && args.flags.project_root.is_some() {
            eprintln!(
                "error: koda serve --install runs one server for all your projects; leave out \
                 --project-root"
            );
            std::process::exit(2);
        }
        *flags = std::mem::take(&mut args.flags);
        *serving = Some(args);
    }

    fn mcp(&mut self, mcp: crate::mcp_cmd::McpCli) {
        let Self {
            thread,
            flags,
            mcp_cli,
            tui_prompt,
            ..
        } = self;
        if let Some(error) = mcp_refusal(thread, flags, tui_prompt.is_some()) {
            eprintln!("error: {error}");
            std::process::exit(2);
        }
        *mcp_cli = Some(mcp);
    }

    fn archive(&mut self, command: Command) {
        let Self {
            thread,
            flags,
            archiving,
            tui_prompt,
            ..
        } = self;
        let (args, unarchive) = match command {
            Command::Archive(args) => (args, false),
            Command::Unarchive(args) => (args, true),
            _ => unreachable!("matched above"),
        };
        let name = if unarchive { "unarchive" } else { "archive" };
        if let Some(error) = archive_refusal(name, thread, flags, tui_prompt.is_some()) {
            eprintln!("error: {error}");
            std::process::exit(2);
        }
        // Where the host is, given before the subcommand or after it.
        thread.no_daemon |= args.no_daemon;
        if args.remote.is_some() {
            thread.remote = args.remote;
        }
        if thread.no_daemon && thread.remote.is_some() {
            eprintln!("error: give --no-daemon or --remote, not both");
            std::process::exit(2);
        }
        *archiving = Some((args.target, unarchive));
    }

    fn plain(&mut self, cli: &Cli, root_images: Vec<PathBuf>) {
        let Self {
            thread,
            resume,
            tui_images,
            ..
        } = self;
        if cli.prompt.is_some() || cli.output_format.is_some() {
            eprintln!("{ONE_SHOT_REMOVED}");
            std::process::exit(2);
        }
        *resume = thread.resume.take().map(koda_tui::thread_id::Resume::Id);
        *tui_images = root_images;
    }
}

/// Which command the line names, and what each takes from the flags given
/// before it.
fn parse_invocation(cli: &mut Cli) -> Result<Invocation> {
    let mut inv = Invocation {
        thread: std::mem::take(&mut cli.thread),
        flags: std::mem::take(&mut cli.flags),
        resume: None,
        fork: false,
        pick_thread: false,
        tui_prompt: cli.positional_prompt.take(),
        tui_images: Vec::new(),
        mcp_cli: None,
        serving: None,
        archiving: None,
        headless_run: None,
    };
    let root_images = std::mem::take(&mut cli.images);
    if matches!(
        cli.command,
        Some(Command::Serve(_) | Command::Mcp(_) | Command::Archive(_) | Command::Unarchive(_))
    ) && !root_images.is_empty()
    {
        eprintln!("error: --image goes with a prompt: koda, koda resume or koda exec");
        std::process::exit(2);
    }
    match cli.command.take() {
        Some(Command::Exec(args)) => inv.headless_run = Some(inv.exec(*args, root_images)?),
        Some(command @ (Command::Resume(_) | Command::Fork(_))) => {
            inv.tui_thread(command, root_images)?
        }
        Some(Command::Serve(args)) => inv.serve(args),
        Some(Command::Mcp(mcp)) => inv.mcp(mcp),
        Some(command @ (Command::Archive(_) | Command::Unarchive(_))) => inv.archive(command),
        _ => inv.plain(cli, root_images),
    }
    Ok(inv)
}

/// Refuse the host flags a `koda exec` can't use, and a `--remote` that
/// isn't a socket.
fn refuse_host_flags(inv: &Invocation) {
    let thread = &inv.thread;
    let headless_run = &inv.headless_run;
    // `koda exec` keeps its host in its own process, as Codex's does.
    if headless_run.is_some() && (thread.no_daemon || thread.remote.is_some()) {
        eprintln!(
            "error: koda exec runs its host in its own process; --no-daemon and --remote \
             are for the TUI"
        );
        std::process::exit(2);
    }
    if let Some(remote) = &thread.remote
        && remote.strip_prefix("unix://").is_none_or(str::is_empty)
    {
        eprintln!("error: --remote {remote}: expected unix://PATH");
        std::process::exit(2);
    }
}

/// The `-c` values and flags of this run, set for the config loader; whether
/// there were any; and the `--oss` plan, if asked for.
fn apply_config_overrides(
    cli: &mut Cli,
    inv: &Invocation,
) -> Result<(bool, Option<(koda_oss::Plan, bool)>)> {
    let (flags, thread) = (&inv.flags, &inv.thread);
    // Every flag but the model choice is a config value for this run, as
    // Codex's flags are: after `-c`, so a flag wins over a `-c` value.
    let mut overrides = std::mem::take(&mut cli.config);
    for arg in &flags.mcp_config {
        overrides.extend(koda_config::mcp_config_overrides(arg).map_err(anyhow::Error::msg)?);
    }
    overrides.extend(flag_overrides(flags));

    // `--oss`: pick the local provider and model now, so the model's effort
    // joins this run's config values before they're fixed.
    let oss_plan = if thread.oss {
        if thread.provider.is_some() || thread.base_url.is_some() {
            eprintln!(
                "error: --oss picks the provider and its address; leave out --provider \
                 and --base-url (use --local-provider to choose llama-cpp, lm-studio or \
                 ollama)"
            );
            std::process::exit(2);
        }
        let config = koda_config::ConfigFile::in_dir(&koda_config::config_dir()?)
            .with_overrides(overrides.clone())
            .load()
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .config;
        let plan = koda_oss::plan(
            thread.local_provider.as_deref(),
            config.oss_provider.as_deref(),
            thread.model.as_deref(),
            config.oss_model.as_deref(),
            koda_oss::unified_memory(),
        )?;
        if let Some(effort) = plan.model.as_ref().and_then(|m| m.effort)
            && config.model_reasoning_effort.is_none()
        {
            overrides.push(
                koda_config::parse_override(&format!("model_reasoning_effort={effort}"))
                    .map_err(anyhow::Error::msg)?,
            );
        }
        Some((plan, config.oss_check_gpu.unwrap_or(true)))
    } else {
        None
    };
    // A run with `-c` values (or flags that are ones) keeps its host in this
    // process, as Codex's TUI does: the shared server's config is its own.
    let run_overrides = !overrides.is_empty();
    let started_elsewhere = inv.serving.as_ref().and_then(|serve| {
        (serve.start.then_some("--start")).or(serve.install.then_some("--install"))
    });
    if let Some(flag) = started_elsewhere
        && run_overrides
    {
        eprintln!(
            "error: koda serve {flag} starts the shared server with the config file, as koda \
             does; -c and the config flags don't reach it"
        );
        std::process::exit(2);
    }
    koda_tui::user_config::set_overrides(overrides);
    Ok((run_overrides, oss_plan))
}

/// The project root: `--project-root` or the working directory, made absolute.
fn resolve_project_root(flags: &mut ConfigFlags) -> Result<PathBuf> {
    let project_root = match flags.project_root.take() {
        Some(dir) => dir,
        None => std::env::current_dir().with_context(|| {
            // A deleted folder has no path any more; the shell still knows it.
            match std::env::var_os("PWD").map(PathBuf::from) {
                Some(dir) if !dir.exists() => {
                    format!("can't open the current folder, {}", dir.display())
                }
                _ => "can't open the current folder".to_string(),
            }
        })?,
    };
    std::fs::canonicalize(&project_root)
        .with_context(|| format!("can't open the folder {}", project_root.display()))
}

/// The `--worktree` checkout this run works in, if it asked for one.
async fn open_worktree(
    inv: &mut Invocation,
    project_root: &Path,
    project_root_given: bool,
    run_overrides: bool,
    config_dir: &Path,
) -> Result<Option<WorktreeThread>> {
    let thread = &inv.thread;
    let resume = &mut inv.resume;
    let (pick_thread, fork) = (inv.pick_thread, inv.fork);
    // `--worktree`: a new thread, or a fork of one (`koda fork <id>
    // --worktree`), in a new checkout, as Codex's flag is for new threads
    // and explicit forks only.
    let worktree = if thread.worktree {
        if (resume.is_some() || pick_thread) && !fork {
            eprintln!(
                "error: --worktree can't resume a thread; to carry one into a new worktree, \
                 fork it: koda fork <id> --worktree, or koda exec fork <id> --worktree"
            );
            std::process::exit(2);
        }
        // A fork's checkout is of the repository the thread worked in,
        // as Codex takes a forked thread's cwd, unless --project-root
        // names another.
        let source = if fork {
            let Some(koda_tui::thread_id::Resume::Id(typed)) = &resume else {
                eprintln!("error: koda fork --worktree needs a thread id");
                std::process::exit(2);
            };
            // `koda exec` runs without the shared server.
            let backend = match inv.headless_run {
                Some(_) => koda_tui::backend::Backend::InProcess,
                None => tui_backend(thread, run_overrides, config_dir)?,
            };
            let (id, root) = fork_source(&backend, config_dir, typed, project_root).await?;
            *resume = Some(koda_tui::thread_id::Resume::Id(id));
            if project_root_given {
                project_root.to_path_buf()
            } else {
                root
            }
        } else {
            project_root.to_path_buf()
        };
        let checkout = koda_git::worktree::create(&config_dir.join("worktrees"), &source)
            .map_err(|e| anyhow::anyhow!("--worktree: {e}"))?;
        eprintln!(
            "Working in a new worktree: {} (a detached checkout of {} at {})",
            checkout.cwd.display(),
            checkout.source_root.display(),
            checkout.head_sha.get(..10).unwrap_or(&checkout.head_sha)
        );
        Some(WorktreeThread::new(checkout))
    } else {
        None
    };
    Ok(worktree)
}

/// `koda serve`: on stdio, stdout is the protocol, so warnings go to
/// stderr, as `koda exec --json`'s do; on a socket, clients come and go
/// until a signal stops it.
async fn serve_command(
    serve: ServeArgs,
    project_root: PathBuf,
    config_dir: PathBuf,
    logging: crate::logging::Logging,
) -> Result<()> {
    use koda_client::socket::{Ended, Lifetime, ServeError};
    let args = koda_client::stdio::ServeArgs {
        config_file: koda_tui::user_config::file()?,
        project_root,
        home: config_dir.clone(),
    };
    let served = match listen_at(&serve, &config_dir).map_err(anyhow::Error::msg)? {
        Listen::Stdio => {
            koda_client::stdio::serve(args, tokio::io::stdin(), tokio::io::stdout(), stop_signal())
                .await
                .map(|()| Ended::Stopped)
                .map_err(|e| e.to_string())
        }
        Listen::Unix(socket) if serve.stop => stop_server(&socket).await.map(|()| Ended::Stopped),
        Listen::Unix(socket) if serve.install => install_server(&socket, &args.project_root)
            .await
            .map(|()| Ended::Stopped),
        _ if serve.uninstall => uninstall_server().await.map(|()| Ended::Stopped),
        Listen::Unix(socket) if serve.start => {
            let ready = start_server(&socket, &args.project_root, &serve).await;
            crate::logging::flush().await;
            drop(logging);
            std::process::exit(if ready { 0 } else { 1 });
        }
        Listen::Unix(socket) => {
            eprintln!("Koda is listening at {}", socket.display());
            let mut stop = std::pin::pin!(stop_signal());
            let served = koda_client::socket::serve(
                args,
                socket.clone(),
                match serve.idle_exit_secs {
                    _ if serve.managed => Lifetime::Managed,
                    Some(secs) => Lifetime::UntilIdle(std::time::Duration::from_secs(secs)),
                    None => Lifetime::UntilStopped,
                },
                &mut stop,
            )
            .await;
            match served {
                Err(ServeError::InUse(_)) if serve.managed => {
                    Ok(wait_for_our_turn(&socket, stop).await)
                }
                served => served.map_err(|e| e.to_string()),
            }
        }
    };
    crate::logging::flush().await;
    drop(logging);
    // `exit`, since a client may hold stdin open after a signal, and
    // Tokio's stdin reader would keep the process waiting for it.
    match served {
        Ok(Ended::ForUpdate) if serve.managed => std::process::exit(UPDATED_EXIT),
        Ok(_) => std::process::exit(0),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}

/// `--oss`: start the model's server on llama.cpp (or join the one
/// running) before the thread opens, and point the thread at it. It
/// is stopped when Koda exits, unless another `koda --oss` still uses it.
async fn start_oss_server(
    oss_plan: &Option<(koda_oss::Plan, bool)>,
    thread: &mut ThreadFlags,
    config_dir: &Path,
) -> Result<Option<koda_oss::Server>> {
    let mut oss_server: Option<koda_oss::Server> = None;
    if let Some((plan, check_gpu)) = &oss_plan {
        if let Some(model) = &plan.model {
            for line in koda_oss::start_notice(model, koda_oss::unified_memory()) {
                eprintln!("{line}");
            }
            let home = std::env::var_os("HOME").map(PathBuf::from);
            if let Some(line) = koda_oss::download_notice(model, home.as_deref()) {
                eprintln!("{line}");
            }
            let server = koda_oss::Server::start(
                model,
                config_dir,
                *check_gpu,
                !crate::signals::hangup_ignored(),
            )
            .await?;
            thread.base_url = Some(server.base_url());
            // The llama-cpp provider sends `KODA_API_KEY` to the server.
            koda_config::runtime_env::set("KODA_API_KEY", server.api_key());
            // The server serves one model; Koda reads its id from it.
            thread.model = None;
            // A signal ends the TUI with an exit that runs no destructors;
            // the server is left first.
            koda_tui::set_signal_hooks(koda_tui::SignalHooks {
                taken: koda_oss::signals_taken,
                exit: koda_oss::leave_active,
            });
            oss_server = Some(server);
        }
        thread.provider = Some(plan.provider.provider_id().to_string());
    }
    Ok(oss_server)
}

/// What a run needs once its flags are resolved, whichever way it ends.
struct Launch {
    project_root: PathBuf,
    project_root_given: bool,
    resume: Option<koda_tui::thread_id::Resume>,
    fork: bool,
    pick_thread: bool,
    worktree: Option<WorktreeThread>,
    /// Held until the run ends: dropping it stops the server.
    oss_server: Option<koda_oss::Server>,
    named: tui_app::Named,
}

/// `koda exec`: skip onboarding, banner and version check, run the prompt,
/// and exit with its code.
async fn run_exec(
    launch: Launch,
    mut run: headless::Run,
    logging: crate::logging::Logging,
) -> Result<()> {
    let Launch {
        project_root,
        project_root_given,
        resume,
        fork,
        worktree,
        mut oss_server,
        named,
        ..
    } = launch;
    run.named = headless::Named {
        provider: named.provider,
        base_url: named.base_url,
        model: named.model,
        mode: named.mode,
    };
    // An unknown id stops the run before its turn (`thread_id`). A new
    // thread is the host's to create.
    let on_thread = worktree.as_ref().map(WorktreeThread::binder);
    // A fork opens in its source's folder unless the run names one: its
    // new checkout (`--worktree`), or `--project-root`.
    let fork_cwd =
        (fork && (worktree.is_some() || project_root_given)).then(|| project_root.clone());
    let ran = headless::run_headless(project_root, resume, fork, fork_cwd, run, on_thread).await;
    // Before `exit`, which runs no destructors.
    if let Some(worktree) = worktree {
        worktree.leave().await;
    }
    let exit_code = ran?;
    // `exit` below runs no destructors, so leave the --oss server here.
    if let Some(server) = oss_server.take() {
        server.release();
    }
    // `exit` runs no destructors: store the queued lines first, the last
    // of which say how the run ended, and write out the file's.
    crate::logging::flush().await;
    drop(logging);
    std::process::exit(exit_code);
}

/// The interactive thread: the full REPL experience.
async fn run_tui(
    launch: Launch,
    tui_prompt: Option<String>,
    tui_images: Vec<koda_tui::input::ImageData>,
    backend: koda_tui::backend::Backend,
    first_run: bool,
    version_check: tokio::task::JoinHandle<Option<String>>,
) -> Result<()> {
    // Run the main event loop
    let ran = tui_app::run(
        launch.project_root,
        launch.named,
        koda_tui::tui_app::Start {
            resume: launch.resume,
            prompt: tui_prompt,
            images: tui_images,
            pick_thread: launch.pick_thread,
            fork: launch.fork,
            on_thread: launch.worktree.as_ref().map(WorktreeThread::binder),
            backend,
        },
        version_check,
        first_run,
    )
    .await;
    if let Some(worktree) = launch.worktree {
        worktree.leave().await;
    }
    ran
}

/// The thread `typed` names for `koda fork <id> --worktree`, by its full
/// id, and the folder it worked in, asked of the host before the checkout
/// is made, as Codex's TUI reads a thread with `thread/read`. A shorter id
/// is matched against `project_root`'s threads, as `koda fork` matches
/// one; a full id may be any project's.
async fn fork_source(
    backend: &koda_tui::backend::Backend,
    home: &Path,
    typed: &str,
    project_root: &Path,
) -> anyhow::Result<(String, PathBuf)> {
    use koda_client::protocol::methods;
    use koda_client::protocol::thread::ThreadReadParams;
    let client = one_off_client(backend, project_root, home, "koda-fork").await?;
    let found = async {
        let resume = koda_tui::thread_id::Resume::Id(typed.to_string());
        let id = koda_tui::thread_id::resolve_target(&client, &resume).await?;
        let read = client
            .request::<methods::ThreadRead>(ThreadReadParams {
                thread_id: id.clone(),
                include_turns: false,
            })
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "no thread '{}'. Run `koda resume` to pick one.",
                    typed.trim()
                )
            })?;
        anyhow::Ok((id, read.thread.cwd))
    }
    .await;
    client.shutdown().await;
    let (id, cwd) = found?;
    let root = cwd
        .map(PathBuf::from)
        .unwrap_or_else(|| project_root.to_path_buf());
    anyhow::ensure!(
        root.is_dir(),
        "thread {id} worked in {}, which is gone; give -C (--cd) to fork it into a \
         worktree of another checkout",
        root.display()
    );
    Ok((id, root))
}

/// A `--worktree` thread's checkout, and what Koda says about it.
struct WorktreeThread {
    checkout: koda_git::worktree::ManagedWorktree,
    /// Whether a thread has opened in it.
    used: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl WorktreeThread {
    fn new(checkout: koda_git::worktree::ManagedWorktree) -> Self {
        Self {
            checkout,
            used: Default::default(),
        }
    }

    /// Record the thread that opens in the checkout, as Codex binds its
    /// thread to the worktree.
    fn binder(&self) -> koda_tui::tui_app::ThreadHook {
        let root = self.checkout.root.clone();
        let used = std::sync::Arc::clone(&self.used);
        Box::new(move |thread_id| {
            used.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Err(e) = koda_git::worktree::bind_thread(&root, thread_id) {
                tracing::warn!(
                    "Couldn't record thread {thread_id} for {}: {e}",
                    root.display()
                );
            }
        })
    }

    /// The run is over. A checkout with a thread in it stays, also one stored as
    /// the run was stopped, before it was told of: that thread needs its folder.
    async fn leave(self) {
        use koda_state::thread_store::ThreadStore;
        if !self.is_used()
            && let Ok(home) = koda_config::config_dir()
            && let Ok(db) = koda_state::db::Database::init(&home).await
        {
            let folder = self.checkout.root.to_string_lossy();
            // One that can't be looked up counts as there.
            match db.threads_in_folder(&folder).await {
                Ok(threads) if threads.is_empty() => {}
                Ok(threads) => self.binder()(&threads[0].id),
                Err(_) => self.used.store(true, std::sync::atomic::Ordering::SeqCst),
            }
        }
    }

    fn is_used(&self) -> bool {
        self.used.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Where the checkout stays, and how it goes. Leaving keeps it, as
    /// Codex's CLI does: the work in it is the user's. Archiving the thread
    /// removes it, as Claude Code's desktop app does.
    fn kept_notice(&self) {
        let archiving = match self.is_used() {
            true => {
                "Archiving the thread (koda archive) removes it, once its changes are \
                 committed; or: "
            }
            false => "To remove it: ",
        };
        eprintln!(
            "The worktree stays at {}. {archiving}git -C {} worktree remove {}",
            self.checkout.root.display(),
            self.checkout.source_root.display(),
            self.checkout.root.display()
        );
    }
}

/// A checkout that no thread opened in, since the run was refused, goes again;
/// git keeps one with changes in it.
impl Drop for WorktreeThread {
    fn drop(&mut self) {
        if self.is_used() || koda_git::worktree::remove(&self.checkout, false).is_err() {
            self.kept_notice();
        }
    }
}

/// Where `koda serve` listens.
#[derive(Debug, PartialEq, Eq)]
enum Listen {
    /// One client on stdin and stdout.
    Stdio,
    /// The shared server, at this socket.
    Unix(PathBuf),
}

/// What `--stdio` and `--listen` ask for; Koda's socket in `home` when
/// neither says.
fn listen_at(args: &ServeArgs, home: &Path) -> Result<Listen, String> {
    if args.stdio {
        return Ok(Listen::Stdio);
    }
    match args.listen.as_deref() {
        None | Some("unix://") => Ok(Listen::Unix(home.join("serve").join("koda.sock"))),
        Some("stdio://") | Some("stdio") => Ok(Listen::Stdio),
        Some(url) => match url.strip_prefix("unix://") {
            Some(path) => {
                let path = PathBuf::from(path);
                Ok(Listen::Unix(if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir().unwrap_or_default().join(path)
                }))
            }
            None => Err(format!(
                "koda serve --listen {url}: expected `unix://`, `unix://PATH` or `stdio://`"
            )),
        },
    }
}

/// Why `koda serve` can't run as asked: an unknown `--listen`, or a flag
/// that names a thread's model or prompt, which the client sends in
/// `thread/start` and `turn/start`.
fn serve_refusal(args: &ServeArgs, thread: &ThreadFlags, prompt: bool) -> Option<String> {
    match listen_at(args, Path::new("")) {
        Err(error) => return Some(error),
        Ok(Listen::Stdio) if args.start || args.install || args.managed => {
            let flag = match (args.start, args.install) {
                (true, _) => "--start",
                (_, true) => "--install",
                _ => "--managed",
            };
            return Some(format!(
                "koda serve {flag} is for the shared server on a socket, not stdio"
            ));
        }
        Ok(_) => {}
    }
    let mut given = thread.given();
    if prompt {
        given.push("a prompt");
    }
    given.first().map(|flag| {
        format!(
            "koda serve doesn't take {flag}: the client sends it in thread/start or \
             turn/start. Set a default with -c (as in -c model=...)."
        )
    })
}

/// Why `koda mcp` refuses a flag given before it: only `--project-root`
/// and `-c` apply to the stored servers.
fn mcp_refusal(thread: &ThreadFlags, flags: &ConfigFlags, prompt: bool) -> Option<String> {
    let mut given = thread.given();
    given.extend(flags.given_beyond_project_root());
    if prompt {
        given.push("a prompt");
    }
    given.first().map(|flag| {
        format!(
            "koda mcp doesn't take {flag}; it manages the stored servers. \
             Only -C (--cd) and -c apply."
        )
    })
}

/// Why `koda exec`, `exec resume` or `exec fork` refuses a prompt given
/// before it: the headless run takes its prompt after `exec`, so the one
/// before would be dropped.
fn exec_prompt_refusal(command: &str, prompt: bool) -> Option<String> {
    prompt.then(|| {
        format!("{command} doesn't take a prompt given before it; give the prompt after exec.")
    })
}

/// Why `koda archive` or `koda unarchive` refuses a flag given before it:
/// it opens no thread, so only where the host is and `-C` apply.
fn archive_refusal(
    command: &str,
    thread: &ThreadFlags,
    flags: &ConfigFlags,
    prompt: bool,
) -> Option<String> {
    let mut given: Vec<&str> = thread
        .given()
        .into_iter()
        .filter(|flag| !matches!(*flag, "--no-daemon" | "--remote"))
        .collect();
    given.extend(flags.given_beyond_project_root());
    if prompt {
        given.push("a prompt");
    }
    given.first().map(|flag| {
        format!(
            "koda {command} doesn't take {flag}; it takes a thread id. \
             Only -C (--cd), -c, --no-daemon and --remote apply."
        )
    })
}

/// `koda archive <THREAD>` and `koda unarchive <THREAD>`, as Codex's
/// `codex archive` and `codex unarchive`: find the thread, ask the host
/// (`thread/archive`, `thread/unarchive`) and say what was done. The
/// host is the one the TUI would use: the shared server, started when
/// nothing answers, so a thread open there is closed there and its
/// clients hear of it; or this process, with `--no-daemon`.
async fn archive_thread(
    backend: &koda_tui::backend::Backend,
    project_root: &Path,
    home: &Path,
    target: &str,
    unarchive: bool,
) -> Result<()> {
    use koda_client::protocol::methods;
    use koda_client::protocol::thread::{ThreadArchiveParams, ThreadUnarchiveParams};
    let name = if unarchive {
        "koda-unarchive"
    } else {
        "koda-archive"
    };
    let client = one_off_client(backend, project_root, home, name).await?;
    // The host's own words say what went wrong.
    let host_error = |e: koda_client::RequestError| match e {
        koda_client::RequestError::Server { error, .. } => anyhow::anyhow!(error.message),
        other => anyhow::anyhow!(other),
    };
    let done = async {
        let thread_id =
            koda_tui::thread_id::resolve_for_archive(&client, target, unarchive).await?;
        if unarchive {
            let restored = client
                .request::<methods::ThreadUnarchive>(ThreadUnarchiveParams {
                    thread_id: thread_id.clone(),
                })
                .await
                .map_err(host_error)?;
            anyhow::Ok(match restored.thread.name {
                Some(name) => format!("Unarchived thread {name} ({thread_id})."),
                None => format!("Unarchived thread {thread_id}."),
            })
        } else {
            client
                .request::<methods::ThreadArchive>(ThreadArchiveParams {
                    thread_id: thread_id.clone(),
                    discard_worktree_changes: None,
                })
                .await
                .map_err(host_error)?;
            anyhow::Ok(format!("Archived thread {thread_id}."))
        }
    }
    .await;
    client.shutdown().await;
    println!("{}", done?);
    Ok(())
}

/// A client of the host the TUI would use, for one request and then exit:
/// `koda archive`, `koda unarchive`, and the thread lookup of `koda fork
/// --worktree`. On the shared server it starts the server if it isn't up,
/// as the TUI would.
async fn one_off_client(
    backend: &koda_tui::backend::Backend,
    project_root: &Path,
    home: &Path,
    name: &str,
) -> Result<koda_client::InProcessClient> {
    let client_info = koda_client::protocol::initialize::ClientInfo {
        name: name.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        title: None,
    };
    Ok(match backend {
        koda_tui::backend::Backend::InProcess => {
            koda_client::InProcessClient::start(koda_client::StartArgs {
                config_file: koda_tui::user_config::file()?,
                home: home.to_path_buf(),
                project_root: project_root.to_path_buf(),
                client_info,
            })
            .await?
        }
        koda_tui::backend::Backend::Shared { socket, start } => {
            let how = koda_client::ensure::Ensure {
                socket,
                project_root,
                koda: std::env::current_exe().context("couldn't find koda to start koda serve")?,
                manage: *start,
                running_turns: None,
                client_info,
            };
            match koda_client::ensure::ensure(&how).await {
                Ok((client, _)) => client,
                Err(not_ready) => {
                    anyhow::bail!("{}", not_ready.message(env!("CARGO_PKG_VERSION"), socket))
                }
            }
        }
    })
}

/// Where the TUI's host is, as Codex's TUI picks: Koda's shared server by
/// default; one named with `--remote`; or this process with `--no-daemon`,
/// for `--oss` (its model server and key live in this process) and for a
/// run with `-c` values (the shared server's config is its own).
fn tui_backend(
    thread: &ThreadFlags,
    run_overrides: bool,
    home: &Path,
) -> anyhow::Result<koda_tui::backend::Backend> {
    use koda_tui::backend::Backend;
    if let Some(remote) = &thread.remote {
        let Some(path) = remote.strip_prefix("unix://").filter(|p| !p.is_empty()) else {
            anyhow::bail!("--remote {remote}: expected unix://PATH");
        };
        if thread.oss || run_overrides {
            anyhow::bail!(
                "--remote uses that server's config; leave out --oss, -c and the flags \
                 that set config"
            );
        }
        return Ok(Backend::Shared {
            socket: PathBuf::from(path),
            start: false,
        });
    }
    if thread.no_daemon || thread.oss || run_overrides || cfg!(not(unix)) {
        return Ok(Backend::InProcess);
    }
    Ok(Backend::Shared {
        socket: koda_client::socket::default_socket_path(home),
        start: true,
    })
}

/// `koda serve --stop`: ask the server at `socket` to stop, and wait until
/// it has gone, as `codex app-server daemon stop` waits for the process it
/// stopped. A client that lost the server may start the next one at the
/// same socket at once (the TUI and the desktop app do); that one isn't
/// waited for, or asked anything.
async fn stop_server(socket: &Path) -> Result<(), String> {
    // Which process listens there, before it is asked to go.
    let server = koda_client::ensure::server_pid(socket).await;
    let is_service = koda_client::launchd::Service::at(socket).await.is_some();
    let client = koda_client::InProcessClient::connect(
        socket,
        std::env::current_dir().unwrap_or_default(),
        koda_client::protocol::initialize::ClientInfo {
            name: "koda-serve-stop".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            title: None,
        },
    )
    .await
    .map_err(|_| format!("no koda serve is listening at {}", socket.display()))?;
    let answer = client
        .request::<koda_client::protocol::methods::ServeStop>(
            koda_client::protocol::serve::ServeStopParams {
                if_idle: false,
                ..Default::default()
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    client.shutdown().await;
    if !answer.stopped {
        return Err(answer.reason.unwrap_or_else(|| "it didn't stop".into()));
    }
    let limit = std::time::Duration::from_secs(15);
    if !koda_client::ensure::wait_until_gone(socket, server, Some(limit)).await {
        return Err(format!(
            "koda serve at {} is still stopping",
            socket.display()
        ));
    }
    eprintln!("Stopped koda serve at {}", socket.display());
    if is_service {
        eprintln!(
            "Koda's server is installed as a service: it starts again at login or when a koda \
             needs it, and now if it was waiting for this one to stop. To remove it: koda serve \
             --uninstall"
        );
    }
    Ok(())
}

/// `koda serve --managed` where another server has the socket, as one a
/// `koda` started before the service was installed: wait until it has gone,
/// rather than fail and be started again every ten seconds. Then this ends
/// as after an update, so the service manager starts the `koda` that is
/// installed by then, which may be newer than this one.
async fn wait_for_our_turn(
    socket: &Path,
    stop: impl std::future::Future<Output = ()>,
) -> koda_client::socket::Ended {
    use koda_client::socket::{Ended, wait_until_free};
    eprintln!("Another koda serve has the socket: waiting for it to stop");
    tokio::select! {
        biased;
        () = stop => Ended::Stopped,
        () = wait_until_free(socket) => Ended::ForUpdate,
    }
}

/// The `koda` a service should run: this one, by a path that stays the same
/// across updates. Homebrew keeps each version in a folder of its own under
/// `Cellar` and links the current one from its `bin`.
fn lasting_path(exe: &Path) -> PathBuf {
    let linked = exe
        .ancestors()
        .find(|folder| folder.file_name().is_some_and(|name| name == "Cellar"))
        .and_then(Path::parent)
        .zip(exe.file_name())
        .map(|(prefix, name)| prefix.join("bin").join(name));
    match linked {
        Some(linked) if linked.exists() => linked,
        _ => exe.to_path_buf(),
    }
}

/// The home folder, for a command that manages the macOS service.
fn service_home(flag: &str) -> Result<PathBuf, String> {
    if !cfg!(target_os = "macos") {
        return Err(format!(
            "koda serve {flag} is for macOS; elsewhere, have your service manager run koda \
             serve --managed"
        ));
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME isn't set".to_string())
}

/// `koda serve --install`: have launchd run the server at `socket`, and
/// wait until it answers. A server already there isn't stopped: it may be
/// working, and the service takes over once it goes.
async fn install_server(socket: &Path, project_root: &Path) -> Result<(), String> {
    use koda_client::{ensure, launchd};
    let home = service_home("--install")?;
    let exe = std::env::current_exe().map_err(|e| format!("couldn't find koda: {e}"))?;
    let environment = ["PATH", "XDG_CONFIG_HOME", "LANG", "LC_ALL", "LC_CTYPE"]
        .into_iter()
        .filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?)))
        .collect();
    let program = lasting_path(&exe);
    let running = ensure::server_pid(socket).await.is_some();
    let installed = launchd::install(&launchd::Install {
        home: &home,
        program: &program,
        socket,
        environment,
    })
    .await?;
    let plist = launchd::plist_path(&home);
    if installed == launchd::Installed::Already {
        eprintln!("Koda's server is a service already ({})", plist.display());
    } else {
        eprintln!(
            "Installed Koda's server as a service, which runs {} from login on ({})",
            program.display(),
            plist.display()
        );
    }
    if running {
        if installed == launchd::Installed::New {
            eprintln!(
                "The server running now goes on, and the service takes over once it stops. To \
                 switch now: koda serve --stop, which ends running turns."
            );
        }
        return Ok(());
    }
    let ours = env!("CARGO_PKG_VERSION");
    let how = ensure::Ensure {
        socket,
        project_root,
        koda: exe,
        manage: true,
        running_turns: None,
        client_info: koda_client::protocol::initialize::ClientInfo {
            name: "koda-serve-install".to_string(),
            version: ours.to_string(),
            title: None,
        },
    };
    match ensure::ensure(&how).await {
        Ok((client, _)) => {
            client.shutdown().await;
            Ok(())
        }
        Err(not_ready) => {
            let why = not_ready.message(ours, socket);
            // launchd would go on trying, now and at every login.
            if installed == launchd::Installed::Already {
                return Err(why);
            }
            Err(match launchd::uninstall(&home).await {
                Ok(_) => format!("{why} The service was removed again."),
                Err(e) => format!(
                    "{why} The service is still installed ({e}); to remove it: koda serve \
                     --uninstall"
                ),
            })
        }
    }
}

/// `koda serve --uninstall`: stop the service's server and remove it.
async fn uninstall_server() -> Result<(), String> {
    let home = service_home("--uninstall")?;
    if koda_client::launchd::uninstall(&home).await? {
        eprintln!("Removed Koda's service; koda starts its server when it needs one");
        Ok(())
    } else {
        Err("Koda's server isn't installed as a service".into())
    }
}

/// The desktop app `koda app` keeps up to date: `~/Applications/Koda.app`.
fn managed_desktop_app(home: &Path) -> PathBuf {
    home.join("Applications").join("Koda.app")
}

/// The zipped app Homebrew installs beside this koda
/// (`<prefix>/share/koda/Koda.app.zip`). It ships zipped because Homebrew
/// rewrites the library IDs of the Mach-O files a formula installs, which
/// breaks the app's signature, and leaves an archive alone.
fn desktop_app_archive(exe: &Path) -> Option<PathBuf> {
    let prefix = exe.parent()?.parent()?;
    Some(prefix.join("share").join("koda").join("Koda.app.zip"))
}

/// The version in an app's `Info.plist`, if it has one.
fn desktop_app_version(app: &Path) -> Option<String> {
    let out = std::process::Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
        .arg(app.join("Contents").join("Info.plist"))
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Put the app from `archive` at `app` unless one of `version` is there:
/// unzipped beside it first, then swapped in, so a failed unzip leaves the
/// old app. Whether it installed one. Files koda writes aren't marked as
/// downloaded, so macOS opens the app, which is signed ad hoc.
fn install_desktop_app(archive: &Path, app: &Path, version: &str) -> Result<bool, String> {
    if desktop_app_version(app).as_deref() == Some(version) {
        return Ok(false);
    }
    let folder = app
        .parent()
        .ok_or_else(|| format!("{} has no folder", app.display()))?;
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let staging = folder.join(format!(".Koda.app.new-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    let unzipped = std::process::Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(archive)
        .arg(&staging)
        .status()
        .map_err(|e| format!("couldn't run ditto: {e}"))?;
    let fresh = staging.join("Koda.app");
    if !unzipped.success() || !fresh.is_dir() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("couldn't unzip {}", archive.display()));
    }
    if app.exists() {
        std::fs::remove_dir_all(app).map_err(|e| format!("{}: {e}", app.display()))?;
    }
    let moved = std::fs::rename(&fresh, app).map_err(|e| format!("{}: {e}", app.display()));
    let _ = std::fs::remove_dir_all(&staging);
    moved.map(|()| true)
}

/// `koda app`: open the desktop app. With the app Homebrew installs beside
/// koda, it first puts that version in `~/Applications`; otherwise it opens
/// one already in /Applications or ~/Applications (a local build, say).
/// Codex opens its app with `codex app` too.
fn open_desktop_app() -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("Koda's desktop app is for macOS".into());
    }
    let exe = std::env::current_exe()
        .and_then(|exe| exe.canonicalize())
        .map_err(|e| format!("couldn't find koda: {e}"))?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("HOME isn't set")?;
    let managed = managed_desktop_app(&home);
    let app = match desktop_app_archive(&exe).filter(|archive| archive.is_file()) {
        Some(archive) => {
            if install_desktop_app(&archive, &managed, env!("CARGO_PKG_VERSION"))? {
                eprintln!(
                    "Put Koda {} in {}",
                    env!("CARGO_PKG_VERSION"),
                    managed.display()
                );
            }
            managed
        }
        None => [PathBuf::from("/Applications/Koda.app"), managed]
            .into_iter()
            .find(|app| app.is_dir())
            .ok_or(
                "Koda's desktop app isn't installed: Homebrew installs it with koda on an Apple \
                 Silicon Mac, and `koda app` then puts it in ~/Applications",
            )?,
    };
    let mut open = std::process::Command::new("/usr/bin/open");
    // `open` hands its environment to the app, which keeps it for as long
    // as it runs, in reach of the user's other programs. So the app gets
    // what it does from the Finder and what it and a server it starts can
    // use, and no key; a proxy goes along if its address holds no login.
    koda_sandbox::env::scrub_std(&mut open, "");
    let settings = [
        "XDG_CONFIG_HOME",
        "KODA_SOCKET",
        "KODA_BIN",
        "KODA_ACCEPT_INVALID_CERTS",
        "RUST_LOG",
    ];
    for name in settings {
        if let Some(value) = std::env::var_os(name) {
            open.env(name, value);
        }
    }
    for name in koda_sandbox::env::PROXY_VARS {
        if let Some(value) = std::env::var_os(name)
            && !value.to_string_lossy().contains('@')
        {
            open.env(name, value);
        }
    }
    let opened = open
        .arg(&app)
        .status()
        .map_err(|e| format!("couldn't run open: {e}"))?;
    if opened.success() {
        Ok(())
    } else {
        Err(format!("open {} failed", app.display()))
    }
}

/// `koda serve --start`: make sure the server at `socket` runs this koda's
/// version, as Codex's `codex app-server daemon start` does, and print one
/// JSON object saying how it stands. Whether it is ready.
async fn start_server(socket: &Path, project_root: &Path, serve: &ServeArgs) -> bool {
    use koda_client::ensure::{self, Ensure, RunningTurns};
    let ours = env!("CARGO_PKG_VERSION");
    let koda = match std::env::current_exe() {
        Ok(koda) => koda,
        Err(e) => {
            println!(
                "{}",
                serde_json::json!({
                    "status": "failed",
                    "socketPath": socket,
                    "cliVersion": ours,
                    "message": format!("couldn't find koda to start koda serve: {e}"),
                })
            );
            return false;
        }
    };
    let how = Ensure {
        socket,
        project_root,
        koda,
        manage: true,
        running_turns: serve.running_turns.as_deref().map(|turns| match turns {
            "stop" => RunningTurns::Stop,
            _ => RunningTurns::Wait,
        }),
        client_info: koda_client::protocol::initialize::ClientInfo {
            name: "koda-serve-start".to_string(),
            version: ours.to_string(),
            title: None,
        },
    };
    let (answer, ready) = match ensure::ensure(&how).await {
        Ok((client, status)) => {
            let version = client.server().server_info.version.clone();
            client.shutdown().await;
            (
                serde_json::json!({
                    "status": status.as_str(),
                    "socketPath": socket,
                    "cliVersion": ours,
                    "serverVersion": version,
                }),
                true,
            )
        }
        Err(not_ready) => {
            let mut answer = serde_json::json!({
                "status": not_ready.status(),
                "socketPath": socket,
                "cliVersion": ours,
                "message": not_ready.message(ours, socket),
            });
            if let Some(version) = not_ready.server_version() {
                answer["serverVersion"] = version.into();
            }
            if let koda_client::ensure::NotReady::Busy {
                working, draining, ..
            } = not_ready
            {
                answer["working"] = working.into();
                answer["draining"] = draining.into();
            }
            (answer, false)
        }
    };
    println!("{answer}");
    ready
}

/// Ctrl+C, SIGTERM or a closed terminal: what stops `koda serve`, and its
/// threads' commands with it.
fn stop_signal() -> impl std::future::Future<Output = ()> + Send {
    // The handlers go in now, not when the future is first polled: a signal
    // that comes once the socket is up but before the server waits would
    // otherwise kill the process.
    let signals = crate::signals::Signals::listen();
    async move {
        match signals {
            Ok(mut signals) => {
                signals.recv().await;
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
}

/// The flags that set a config value, as `-c` values:
/// `--reasoning-effort` is `model_reasoning_effort`, `--max-context-tokens`
/// is `model_context_window`, and so on. The host reads them with the file,
/// and checks an effort or a thinking budget against the thread's model.
fn flag_overrides(cli: &ConfigFlags) -> Vec<koda_config::Override> {
    use koda_config::Override;
    let mut overrides = Vec::new();
    if let Some(agent) = &cli.agent {
        overrides.push(Override::new("agent", agent.as_str()));
    }
    if let Some(tokens) = cli.max_context_tokens {
        // At most i64::MAX: TOML's integers are signed.
        let tokens = i64::try_from(tokens).unwrap_or(i64::MAX);
        overrides.push(Override::new("model_context_window", tokens));
    }
    if let Some(effort) = &cli.reasoning_effort {
        overrides.push(Override::new("model_reasoning_effort", effort.as_str()));
    }
    if let Some(mode) = &cli.mode {
        overrides.push(Override::new("mode", mode.as_str()));
    }
    overrides
}

/// Parse `--max-context-tokens`: a positive whole number, `_` allowed.
/// Anything else is an error, never a silent fallback to the provider's
/// answer or the model table, since a mistyped pin would otherwise go
/// unnoticed.
fn parse_context_window(raw: &str) -> std::result::Result<u64, String> {
    match raw.trim().replace('_', "").parse::<u64>() {
        Ok(0) => Err(format!(
            "context window (--max-context-tokens) must be a positive \
             number of tokens, got '{raw}'"
        )),
        Ok(n) => Ok(n),
        Err(_) => Err(format!(
            "context window (--max-context-tokens) must be a positive \
             whole number of tokens, got '{raw}'"
        )),
    }
}

/// `koda exec`'s run: its prompt, from the argument or stdin or both, its
/// images, and output.
fn exec_run(
    prompt: Option<String>,
    json: bool,
    json_deltas: bool,
    output: ExecOutput,
) -> Result<headless::Run> {
    // Before stdin, so a mistake in a flag doesn't wait for a pipe to close.
    let images = koda_tui::input::load_images(&output.images)?;
    let output_schema = output
        .output_schema
        .as_deref()
        .map(crate::output_schema::load)
        .transpose()?;
    let typed = !matches!(prompt.as_deref(), None | Some("-"));
    let (prompt, piped) = match prompt.as_deref() {
        Some("-") => (read_stdin()?, None),
        Some(prompt) if !prompt.trim().is_empty() => (prompt.to_string(), read_piped()?),
        Some(_) => (String::new(), None),
        None if !atty_is_terminal() => (read_stdin()?, None),
        None => (String::new(), None),
    };
    if prompt.trim().is_empty() {
        anyhow::bail!("koda exec needs a prompt: as an argument, or on stdin");
    }
    Ok(headless::Run {
        prompt,
        typed,
        piped,
        images,
        output: if json {
            headless::Output::Events {
                deltas: json_deltas,
            }
        } else {
            headless::Output::Text
        },
        last_message: output.output_last_message,
        output_schema,
        // Set once the flags are read.
        named: headless::Named::default(),
    })
}

/// `koda exec fork` without a prompt: the fork only, as `codex exec fork`
/// makes one. The copy's id goes to stdout, or `thread/started` with
/// --json.
fn exec_fork_only(json: bool) -> headless::Run {
    headless::Run {
        prompt: String::new(),
        typed: false,
        piped: None,
        images: Vec::new(),
        output: if json {
            headless::Output::Events { deltas: false }
        } else {
            headless::Output::Text
        },
        last_message: None,
        output_schema: None,
        named: headless::Named::default(),
    }
}

/// `koda resume` and `koda exec resume` name the thread themselves.
fn refuse_resume_flag(thread: &ThreadFlags, command: &str) {
    if thread.resume.is_some() {
        eprintln!("error: {command} takes the thread as its argument, not --resume");
        std::process::exit(2);
    }
}

fn read_stdin() -> Result<String> {
    use std::io::Read;
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .context("Failed to read from stdin")?;
    Ok(input.trim().to_string())
}

/// What is piped in beside a prompt on the command line, to go with it, as
/// `codex exec` takes it (its `OptionalAppend`); `None` on a terminal, or when
/// nothing comes. It is read to its end, however long that takes, since
/// starting without it would drop it: whoever started Koda with a pipe and
/// left it open reads why it waits.
fn read_piped() -> Result<Option<String>> {
    use std::io::Read;
    if atty_is_terminal() {
        return Ok(None);
    }
    eprintln!("Reading additional input from stdin. Close stdin to start the turn.");
    let mut piped = String::new();
    std::io::stdin()
        .read_to_string(&mut piped)
        .context("Failed to read from stdin")?;
    Ok(Some(piped).filter(|piped| !piped.trim().is_empty()))
}

/// Check if stdin is a terminal (not piped).
fn atty_is_terminal() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

#[cfg(test)]
mod tests {

    /// The zipped app is where Homebrew puts it beside koda
    /// (`Cellar/koda/<v>/bin/koda`, `Cellar/koda/<v>/share/koda/`), and
    /// `koda app` keeps its copy in ~/Applications.
    #[test]
    fn the_desktop_app_comes_from_beside_koda() {
        assert_eq!(
            desktop_app_archive(Path::new("/opt/homebrew/Cellar/koda/0.9.0/bin/koda")),
            Some(PathBuf::from(
                "/opt/homebrew/Cellar/koda/0.9.0/share/koda/Koda.app.zip"
            ))
        );
        assert_eq!(
            managed_desktop_app(Path::new("/Users/me")),
            PathBuf::from("/Users/me/Applications/Koda.app")
        );
    }

    /// `koda app` puts the zipped app in place, leaves it when it is
    /// already this version, and replaces an older one.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_desktop_app_is_installed_and_updated_from_its_archive() {
        let dir = tempfile::tempdir().unwrap();
        let archive_of = |version: &str| {
            let built = dir.path().join(format!("build-{version}"));
            let contents = built.join("Koda.app").join("Contents");
            std::fs::create_dir_all(&contents).unwrap();
            std::fs::write(
                contents.join("Info.plist"),
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>\n"
                ),
            )
            .unwrap();
            let zip = dir.path().join(format!("Koda-{version}.app.zip"));
            let status = std::process::Command::new("/usr/bin/ditto")
                .args(["-c", "-k", "--keepParent"])
                .arg(built.join("Koda.app"))
                .arg(&zip)
                .status()
                .unwrap();
            assert!(status.success());
            zip
        };
        let app = dir.path().join("Applications").join("Koda.app");
        assert!(install_desktop_app(&archive_of("0.9.0"), &app, "0.9.0").unwrap());
        assert_eq!(desktop_app_version(&app).as_deref(), Some("0.9.0"));
        assert!(!install_desktop_app(&archive_of("0.9.0"), &app, "0.9.0").unwrap());
        assert!(install_desktop_app(&archive_of("0.9.1"), &app, "0.9.1").unwrap());
        assert_eq!(desktop_app_version(&app).as_deref(), Some("0.9.1"));
        let left: Vec<_> = std::fs::read_dir(app.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("Koda.app")]);
    }
    use super::*;

    /// A flag given before `exec` carries over to it; one given after wins.
    #[test]
    fn exec_takes_the_flags_given_before_it() {
        let cli = Cli::try_parse_from([
            "koda",
            "--model",
            "root-model",
            "--mode",
            "plan",
            "--mcp-config",
            "a.json",
            "exec",
            "--model",
            "own-model",
            "--mcp-config",
            "b.json",
            "hi",
        ])
        .unwrap();
        let Some(Command::Exec(mut args)) = cli.command else {
            panic!("not exec");
        };
        args.thread.inherit(&cli.thread);
        args.flags.inherit(&cli.flags);
        assert_eq!(args.thread.model.as_deref(), Some("own-model"));
        assert_eq!(args.flags.mode.as_deref(), Some("plan"));
        assert_eq!(args.flags.mcp_config, ["a.json", "b.json"]);
    }

    /// `koda mcp` takes no thread or model flag: after it, clap refuses
    /// one; before it, Koda does, rather than ignoring it.
    #[test]
    fn mcp_refuses_flags_it_cannot_use() {
        assert!(Cli::try_parse_from(["koda", "mcp", "list", "--effort", "high"]).is_err());
        assert!(Cli::try_parse_from(["koda", "mcp", "list", "--model", "x"]).is_err());
        let cli = Cli::try_parse_from(["koda", "--model", "x", "mcp", "list"]).unwrap();
        let error = mcp_refusal(&cli.thread, &cli.flags, false).unwrap();
        assert!(error.contains("--model"), "{error}");
        let cli =
            Cli::try_parse_from(["koda", "--project-root", "/tmp", "-c", "a=1", "mcp", "list"])
                .unwrap();
        assert_eq!(mcp_refusal(&cli.thread, &cli.flags, false), None);
    }

    /// `koda serve` takes the config flags, but not the ones its client
    /// sends in `thread/start`, before or after `serve`.
    #[test]
    fn serve_takes_config_flags_but_not_the_thread_s() {
        assert!(Cli::try_parse_from(["koda", "serve", "--stdio", "--model", "x"]).is_err());
        let cli = Cli::try_parse_from(["koda", "serve", "--stdio", "--mode", "plan"]).unwrap();
        let Some(Command::Serve(args)) = &cli.command else {
            panic!("not serve");
        };
        assert_eq!(args.flags.mode.as_deref(), Some("plan"));
        assert_eq!(serve_refusal(args, &cli.thread, false), None);
        let cli = Cli::try_parse_from(["koda", "--resume", "abc", "serve", "--stdio"]).unwrap();
        let Some(Command::Serve(args)) = &cli.command else {
            panic!("not serve");
        };
        let error = serve_refusal(args, &cli.thread, false).unwrap();
        assert!(error.contains("--resume"), "{error}");
    }

    /// A service runs `koda` by Homebrew's link to the current version, not
    /// from the folder of the version that installed it, which an update
    /// removes.
    #[test]
    fn a_service_runs_koda_by_a_path_that_outlives_an_update() {
        let prefix = tempfile::tempdir().unwrap();
        let version = prefix.path().join("Cellar/koda/0.9.5/bin");
        std::fs::create_dir_all(&version).unwrap();
        let exe = version.join("koda");
        assert_eq!(lasting_path(&exe), exe, "nothing links it");
        let linked = prefix.path().join("bin/koda");
        std::fs::create_dir_all(linked.parent().unwrap()).unwrap();
        std::fs::write(&linked, "").unwrap();
        assert_eq!(lasting_path(&exe), linked);
        assert_eq!(lasting_path(&linked), linked);
    }

    /// `koda resume` and `koda exec resume` read their arguments as Codex's
    /// do: an id and a prompt, or `--last` and a prompt.
    #[test]
    fn fork_reads_its_thread_as_resume_does() {
        let cli = Cli::try_parse_from(["koda", "fork", "--last", "go on"]).unwrap();
        let Some(Command::Fork(r)) = cli.command else {
            panic!("not a fork");
        };
        let (which, prompt) = r.which.resolve().unwrap();
        assert!(matches!(which, Some(koda_tui::thread_id::Resume::Last)));
        assert_eq!(prompt.as_deref(), Some("go on"));

        let cli = Cli::try_parse_from(["koda", "fork", "abc", "--model", "m"]).unwrap();
        let Some(Command::Fork(r)) = cli.command else {
            panic!("not a fork");
        };
        assert_eq!(r.thread.model.as_deref(), Some("m"));
    }

    #[test]
    fn resume_reads_an_id_or_last_then_a_prompt() {
        use koda_tui::thread_id::Resume;
        let which = |args: &[&str]| -> (Option<Resume>, Option<String>) {
            match Cli::try_parse_from(args).unwrap().command {
                Some(Command::Resume(r)) => r.which.resolve().unwrap(),
                Some(Command::Exec(args)) => match *args {
                    ExecArgs {
                        command: Some(ExecCommand::Resume(r)),
                        ..
                    } => r.which.resolve().unwrap(),
                    other => panic!("{other:?}"),
                },
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(which(&["koda", "resume"]), (None, None));
        assert_eq!(
            which(&["koda", "resume", "abc", "go on"]),
            (Some(Resume::Id("abc".into())), Some("go on".into()))
        );
        assert_eq!(
            which(&["koda", "resume", "--last", "go on"]),
            (Some(Resume::Last), Some("go on".into()))
        );
        assert_eq!(
            which(&["koda", "exec", "resume", "--last", "go on", "--json"]),
            (Some(Resume::Last), Some("go on".into()))
        );
        // A prompt that starts with the word is still a prompt.
        let cli = Cli::try_parse_from(["koda", "exec", "resume the work"]).unwrap();
        let Some(Command::Exec(args)) = cli.command else {
            panic!("not exec");
        };
        assert!(args.command.is_none());
    }

    /// `-i` takes a path or several, comma-separated, and repeats.
    #[test]
    fn image_flag_takes_paths_and_lists() {
        let cli =
            Cli::try_parse_from(["koda", "-i", "a.png,b.png", "-i", "c.png", "look"]).unwrap();
        assert_eq!(cli.images.len(), 3);
        assert_eq!(cli.positional_prompt.as_deref(), Some("look"));
        let cli = Cli::try_parse_from(["koda", "exec", "-i", "a.png", "look"]).unwrap();
        let Some(Command::Exec(args)) = cli.command else {
            panic!("not exec");
        };
        assert_eq!(args.output.images.len(), 1);
        assert_eq!(args.prompt.as_deref(), Some("look"));
    }

    /// The flags deprecated in 0.7 are gone: their `-c` keys replace them.
    #[test]
    fn the_flags_deprecated_in_0_7_are_gone() {
        for flag in ["--max-tokens", "--temperature", "--thinking-budget"] {
            assert!(Cli::try_parse_from(["koda", flag, "1"]).is_err(), "{flag}");
        }
        assert!(
            Cli::try_parse_from(["koda", "--effort", "high"])
                .unwrap()
                .flags
                .reasoning_effort
                .is_some()
        );
    }

    /// The config the flags give, over an empty file.
    fn config_of(args: &[&str]) -> koda_config::ConfigToml {
        let mut cli = Cli::try_parse_from(args).unwrap();
        let mut overrides = std::mem::take(&mut cli.config);
        overrides.extend(flag_overrides(&cli.flags));
        let dir = tempfile::tempdir().unwrap();
        koda_config::ConfigFile::in_dir(dir.path())
            .with_overrides(overrides)
            .load()
            .unwrap()
            .config
    }

    #[test]
    fn each_flag_is_its_config_key() {
        let config = config_of(&[
            "koda",
            "--agent",
            "reviewer",
            "--max-context-tokens",
            "65_536",
            "--effort",
            "high",
            "--mode",
            "plan",
        ]);
        assert_eq!(config.agent.as_deref(), Some("reviewer"));
        assert_eq!(config.model_context_window, Some(65_536));
        assert_eq!(config.model_reasoning_effort.as_deref(), Some("high"));
        assert_eq!(config.mode, Some(koda_config::TrustMode::Plan));
        // Unset flags set nothing.
        assert_eq!(config_of(&["koda"]), koda_config::ConfigToml::default());
    }

    #[test]
    fn a_flag_wins_over_a_c_value() {
        let config = config_of(&[
            "koda",
            "-c",
            "model_reasoning_effort=low",
            "--effort",
            "high",
        ]);
        assert_eq!(config.model_reasoning_effort.as_deref(), Some("high"));
    }

    #[test]
    fn the_context_window_flag_takes_positive_whole_numbers() {
        assert_eq!(parse_context_window("65536"), Ok(65_536));
        assert_eq!(parse_context_window(" 65_536 "), Ok(65_536));
        for bad in [
            "0",
            "",
            "abc",
            "64k",
            "-5",
            "1.5",
            "99999999999999999999999",
        ] {
            let err = parse_context_window(bad).expect_err(bad);
            assert!(err.contains("context window"), "{bad}: {err}");
            assert!(err.contains(&format!("'{bad}'")), "{bad}: {err}");
        }
    }
}

use std::path::PathBuf;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};

use crate::env::Shell;
use crate::fs::{Order, SortKey};

/// ls with previews, a file manager, and the small tools around them: a
/// Finder-like grid for terminals that speak the kitty graphics protocol.
#[derive(Debug, Parser)]
#[command(
    name = "eyo",
    version,
    about,
    args_conflicts_with_subcommands = true,
    disable_help_flag = true
)]
pub struct Cli {
    /// Print help (`-h` means human-readable sizes, as in `ls -lh`).
    #[arg(long, action = clap::ArgAction::Help)]
    help: Option<bool>,

    #[command(subcommand)]
    pub command: Option<Command>,

    #[command(flatten)]
    pub ls: Ls,

    #[command(flatten)]
    pub display: Display,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Quick Look: a big preview of each path with a Get Info panel.
    Look {
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
    },

    /// The interactive file manager.
    Open {
        dir: Option<PathBuf>,
        /// Show entries starting with a dot.
        #[arg(short, long)]
        all: bool,
        /// Write the last folder here on quit, for cd-on-exit.
        #[arg(long, value_name = "FILE")]
        cwd_file: Option<PathBuf>,
    },

    /// Tree view with git state and sizes, skipping what git ignores.
    Tree {
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
        /// How many levels deep.
        #[arg(short = 'L', long, value_name = "N")]
        depth: Option<usize>,
        /// Include what git ignores, and dotfiles.
        #[arg(short, long)]
        all: bool,
    },

    /// Disk usage of everything in a folder, largest first, like du and dust.
    Du {
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
    },

    /// Lines of code per language, like tokei, skipping what git ignores.
    Stats {
        #[arg(default_value = ".")]
        paths: Vec<PathBuf>,
        /// Include what git ignores, and dotfiles.
        #[arg(short, long)]
        all: bool,
    },

    /// Hex dump, like hexyl.
    Hex {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },

    /// What is listening on each port, live like btop: inspect, stop or kill it.
    Ports(Ports),

    /// Jump to a folder you use often, like zoxide: the best match for the keywords.
    #[command(args_conflicts_with_subcommands = true)]
    Jump(Jump),

    /// Search your shell history, like fzf's Ctrl+R: where each command ran, if it worked, when.
    #[command(args_conflicts_with_subcommands = true)]
    History(History),

    /// Load .envrc files on cd, like direnv and nix-direnv.
    #[command(subcommand)]
    Env(Env),

    /// The one line for your shell rc: env loading, jumping, cd-on-exit and Ctrl+R history.
    Init(Init),

    /// Print shell completions.
    Completions { shell: clap_complete::Shell },

    /// Describe every command, flag, exit code and JSON field as JSON.
    Schema,
}

/// The default command: list folders and print files.
#[derive(Debug, Args)]
pub struct Ls {
    /// Files or folders to show; `-` (or nothing, with data piped in) is stdin.
    pub paths: Vec<PathBuf>,

    /// Include entries starting with a dot (`-A` too).
    #[arg(short, long, short_alias = 'A')]
    pub all: bool,

    /// List view: small icons with size, kind and date columns.
    #[arg(short = 'l', long = "list")]
    pub list: bool,

    /// Grid of real thumbnails, like Finder's icon view (images, so heavier
    /// than the default tree).
    #[arg(short = 'g', long, conflicts_with = "list")]
    pub grid: bool,

    /// Names side by side in columns, like plain `ls`, instead of the tree.
    #[arg(short = 'C', long, conflicts_with_all = ["list", "grid"])]
    pub columns: bool,

    /// One entry per line (the default); overrides `-C`.
    #[arg(short = '1', overrides_with = "columns")]
    pub one: bool,

    /// Every level: the whole tree, or with `-l` a listing per folder, like `ls -R`.
    #[arg(short = 'R', long)]
    pub recursive: bool,

    /// List folders themselves, not what is inside them.
    #[arg(short = 'd', long, conflicts_with = "recursive")]
    pub directory: bool,

    /// Levels the default tree goes down.
    #[arg(short = 'L', long, value_name = "N", default_value_t = 1)]
    pub level: usize,

    /// Print files highlighted, like bat (the default when every path is a file).
    #[arg(short, long, conflicts_with = "list")]
    pub cat: bool,

    /// When to page printed files.
    #[arg(long, value_enum, default_value_t = Paging::Auto)]
    pub paging: Paging,

    /// Group entries by kind, like Finder's "Use Groups".
    #[arg(short = 'G', long)]
    pub group: bool,

    /// Thumbnail size, for the grid.
    #[arg(short, long, value_enum, default_value_t = Size::Medium)]
    pub size: Size,

    /// Sort order (folders always come first).
    #[arg(long, value_enum, default_value_t = SortKey::Name)]
    pub sort: SortKey,

    /// Sort by modification time, newest first.
    #[arg(short = 't', conflicts_with = "sort")]
    pub by_time: bool,

    /// Sort by size, largest first.
    #[arg(short = 'S', conflicts_with_all = ["sort", "by_time"])]
    pub by_size: bool,

    /// Sort by extension.
    #[arg(short = 'X', conflicts_with_all = ["sort", "by_time", "by_size"])]
    pub by_ext: bool,

    /// Accepted for `ls -lh` habits: sizes are always human-readable.
    #[arg(short = 'h', long = "human-readable")]
    pub human: bool,

    /// Accepted for `ls -F` habits: icons already show what each entry is.
    #[arg(short = 'F', long, hide = true)]
    pub classify: bool,

    /// Reverse the sort order.
    #[arg(short, long)]
    pub reverse: bool,

    /// Plain text listing, no graphics.
    #[arg(long)]
    pub plain: bool,

    /// One JSON object per entry (NDJSON), for scripts and agents.
    #[arg(long, conflicts_with_all = ["cat", "list", "group"])]
    pub json: bool,
}

/// How things are drawn, for every command.
#[derive(Debug, Args)]
pub struct Display {
    /// Colour scheme; `auto` asks the terminal for its background.
    #[arg(long, global = true, value_enum, default_value_t = ThemeArg::Auto)]
    pub theme: ThemeArg,

    /// Whether to draw images.
    #[arg(long, global = true, value_enum, default_value_t = When::Auto)]
    pub graphics: When,

    /// Nerd Font icons in text listings; `auto` shows them on a terminal.
    #[arg(long, global = true, value_enum, default_value_t = When::Auto)]
    pub icons: When,

    /// How pixels reach the terminal.
    #[arg(long, global = true, value_enum, default_value_t = Transfer::Auto)]
    pub transfer: Transfer,

    /// Skip the thumbnail cache.
    #[arg(long, global = true)]
    pub no_cache: bool,
}

#[derive(Debug, Args)]
pub struct Ports {
    /// Only these ports.
    pub ports: Vec<u16>,

    /// Print a table and exit (the default when output is piped).
    #[arg(short, long)]
    pub list: bool,

    /// One JSON object per port (NDJSON).
    #[arg(long, conflicts_with = "list")]
    pub json: bool,

    /// Stop (SIGTERM) whatever listens on the given ports.
    #[arg(short, long, requires = "ports", conflicts_with_all = ["list", "json"])]
    pub kill: bool,

    /// With --kill: SIGKILL, for a program that ignores being asked.
    #[arg(short, long, requires = "kill")]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct History {
    #[command(subcommand)]
    pub command: Option<HistoryCommand>,

    /// Start with this search.
    #[arg(short, long, default_value = "")]
    pub query: String,

    /// Print the matches, newest first, instead of picking (the default when piped).
    #[arg(short, long)]
    pub list: bool,

    /// One JSON object per command (NDJSON), newest first.
    #[arg(long, conflicts_with = "list")]
    pub json: bool,

    /// At most this many with --list or --json.
    #[arg(short = 'n', long, default_value_t = 100)]
    pub limit: usize,

    /// This shell, for the Session scope (set by `eyo init`).
    #[arg(long, hide = true, default_value = "")]
    pub session: String,

    /// For the shell widget: say `run` or `edit` on the line before the command.
    #[arg(long, hide = true)]
    pub widget: bool,
}

#[derive(Debug, Subcommand)]
pub enum HistoryCommand {
    /// Note one command; the shell hook from `eyo init` calls this.
    Add {
        #[arg(long, allow_hyphen_values = true)]
        exit: Option<i32>,
        /// How long it ran, in milliseconds.
        #[arg(long)]
        took: Option<u64>,
        #[arg(long, default_value = "")]
        session: String,
        #[arg(long, default_value = "")]
        dir: String,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
}

#[derive(Debug, Args)]
pub struct Jump {
    #[command(subcommand)]
    pub command: Option<JumpCommand>,

    /// Words that appear in order in the path; the last one in the folder's name.
    #[arg(allow_hyphen_values = false)]
    pub keywords: Vec<String>,

    /// Pick from the matches interactively.
    #[arg(short, long)]
    pub interactive: bool,

    /// Print every match with its score, best first.
    #[arg(short, long, conflicts_with = "interactive")]
    pub list: bool,

    /// Every match as one JSON object per line, best first.
    #[arg(long, conflicts_with_all = ["interactive", "list"])]
    pub json: bool,
}

#[derive(Debug, Subcommand)]
pub enum JumpCommand {
    /// Count a visit to each folder (the shell hook does this on every cd).
    Add {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Forget folders.
    Forget {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum Env {
    /// Print only the env hook: eval "$(eyo env hook zsh)". `eyo init` includes it.
    Hook { shell: Shell },
    /// Approve the .envrc for PATH (with only a flake.nix, write `use flake` first).
    Allow {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Revoke approval of the .envrc for PATH.
    Deny {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Rebuild cached Nix shells for PATH and reload its .envrc.
    Reload {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// The statements that bring the shell to the right environment.
    #[command(hide = true)]
    Diff {
        shell: Shell,
        /// Also count a visit to $PWD.
        #[arg(long)]
        visit: bool,
    },
    #[command(hide = true)]
    Dump,
    #[command(hide = true)]
    UseFlake { reference: String },
    #[command(hide = true)]
    UseNix { file: PathBuf },
}

#[derive(Debug, Args)]
pub struct Init {
    pub shell: Shell,

    /// Name of the jump command; `<NAME>i` picks interactively. `none` to skip.
    #[arg(long, value_name = "NAME", default_value = "z")]
    pub cmd: String,

    /// Name of the command that opens the file manager and cds to where you quit. `none` to skip.
    #[arg(long, value_name = "NAME", default_value = "l")]
    pub open: String,

    /// Leave out .envrc loading.
    #[arg(long)]
    pub no_env: bool,

    /// Leave out history: no recording and no Ctrl+R picker.
    #[arg(long)]
    pub no_history: bool,
}

impl Cli {
    /// Parse the command line. Plain `eyo` takes `-h` for human-readable sizes, as `ls -lh` does;
    /// the subcommands keep `-h` for help.
    pub fn parse() -> Self {
        fn help(cmd: clap::Command) -> clap::Command {
            cmd.mut_subcommands(|sub| {
                let flag = clap::Arg::new("help")
                    .short('h')
                    .long("help")
                    .help("Print help")
                    .action(clap::ArgAction::Help);
                help(sub.arg(flag))
            })
        }
        let mut matches = help(Self::command()).get_matches();
        <Self as clap::FromArgMatches>::from_arg_matches_mut(&mut matches)
            .unwrap_or_else(|e| e.exit())
    }

    pub fn wants_cat(&self) -> bool {
        let ls = &self.ls;
        ls.cat || (!ls.list && !ls.group && !ls.json && ls.paths.iter().all(|p| p.is_file()))
    }
}

impl Ls {
    pub fn order(&self) -> Order {
        let key = match (self.by_time, self.by_size, self.by_ext) {
            (true, ..) => SortKey::Time,
            (_, true, _) => SortKey::Size,
            (.., true) => SortKey::Ext,
            _ => self.sort,
        };
        Order { key, reverse: self.reverse }
    }
}

/// Everything an agent needs to drive eyo, from `eyo schema`.
pub fn schema() -> Value {
    let cmd = Cli::command();
    let flags = |c: &clap::Command| -> Vec<Value> {
        c.get_arguments()
            .filter(|a| !a.is_hide_set() && a.get_id() != "help" && a.get_id() != "version")
            .map(|a| {
                json!({
                    "name": a.get_id().as_str(),
                    "long": a.get_long().map(|l| format!("--{l}")),
                    "short": a.get_short().map(|s| format!("-{s}")),
                    "positional": a.is_positional(),
                    "help": a.get_help().map(ToString::to_string),
                    "takes_value": a.get_action().takes_values(),
                    "values": a.get_possible_values().iter().map(|v| v.get_name()).collect::<Vec<_>>(),
                    "default": a.get_default_values().iter().map(|v| v.to_string_lossy()).collect::<Vec<_>>(),
                })
            })
            .collect()
    };
    fn walk(
        c: &clap::Command,
        prefix: &str,
        flags: &dyn Fn(&clap::Command) -> Vec<Value>,
    ) -> Vec<Value> {
        c.get_subcommands()
            .filter(|s| !s.is_hide_set())
            .flat_map(|s| {
                let name = format!("{prefix}{}", s.get_name());
                let me = json!({
                    "command": name,
                    "about": s.get_about().map(ToString::to_string),
                    "flags": flags(s),
                });
                std::iter::once(me).chain(walk(s, &format!("{name} "), flags))
            })
            .collect()
    }
    json!({
        "name": cmd.get_name(),
        "version": cmd.get_version(),
        "about": cmd.get_about().map(ToString::to_string),
        "usage": "eyo [FLAGS] [PATHS] lists folders and prints files; `cmd | eyo` or `-` shows stdin the same way (pictures, PDFs and videos too); in a pipe, files pass through unchanged; eyo <COMMAND> runs a tool",
        "flags": flags(&cmd),
        "commands": walk(&cmd, "", &flags),
        "exit_codes": {
            "0": "success",
            "1": "some paths could not be read (each one is reported on stderr), or nothing matched",
            "2": "usage error or failure",
        },
        "json_fields": {
            "path": "path as given or joined to the listed folder",
            "name": "file name",
            "kind": "folder | image | vector | code | text | pdf | video | audio | archive | executable | binary | empty | broken-link",
            "type": "Finder-style description, e.g. \"Rust source\"",
            "size": "bytes (files only)",
            "items": "entries inside (folders only)",
            "modified": "RFC 3339, UTC",
            "hidden": "name starts with a dot",
            "symlink": "present and true for symbolic links",
            "executable": "present and true for executables",
            "lines": "line count (text files up to 8 MiB)",
            "width": "pixels (raster images)",
            "height": "pixels (raster images)",
            "git": "clean | modified | added | deleted | renamed | untracked | ignored | conflicted (inside a repository)",
            "tags": "freedesktop tags (user.xdg.tags)",
        },
        "ports_json_fields": {
            "port": "port number",
            "proto": "tcp | udp",
            "addresses": "local addresses it is bound to (0.0.0.0 and :: mean every interface)",
            "public": "reachable from other machines, not only this one",
            "pid": "owning process; null when it belongs to another user",
            "program": "program name",
            "command": "full command line, as an array",
            "user": "owner",
            "cwd": "the program's working folder",
            "branch": "git branch checked out in that folder",
            "memory": "resident memory, bytes",
            "threads": "thread count",
            "clients": "connections accepted on this port",
            "uptime": "seconds since the program started",
            "url": "http://host:port for tcp ports",
        },
        "jump_json_fields": {
            "path": "absolute folder path",
            "score": "rank weighted by how recently it was visited",
            "rank": "visits, aged",
            "visited": "RFC 3339, UTC",
        },
        "history_json_fields": {
            "command": "the command line, newlines kept",
            "exit": "exit status of its last run (null if unknown, e.g. imported)",
            "took_ms": "how long its last run took (null if unknown)",
            "dir": "where it last ran (empty if unknown)",
            "runs": "how many times it ran",
            "time": "RFC 3339, UTC, of its last run (null if unknown)",
        },
        "environment": {
            "EYO_GRAPHICS": "auto | always | never: default for --graphics",
            "EYO_ICONS": "auto | always | never: default for --icons (Nerd Font glyphs in text listings)",
            "TERM=dumb, CI": "skip the terminal probe; text only",
            "OSC7577_TOKEN": "set by the terminal: eyo open registers how to resume after a restart",
            "EYO_ENV": "set by the shell hook: what .envrc is loaded",
            "EYO_JUMP_EXCLUDE": "colon-separated folders never counted by jump; `dir/*` excludes a subtree (default: $HOME)",
            "EYO_DATA_DIR": "where the jump database, history and .envrc approvals live (default: $XDG_DATA_HOME/eyo)",
            "EYO_HISTFILE": "the shell history file the Ctrl+R picker reads new commands from (default: $HISTFILE, else the newest of the usual places)",
            "EYO_DND_LOG": "eyo open: append every drag-and-drop message to this file, to debug a terminal",
        },
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Size {
    Small,
    Medium,
    Large,
    Huge,
}

impl Size {
    /// Tile width in terminal cells.
    pub fn columns(self) -> u16 {
        match self {
            Self::Small => 8,
            Self::Medium => 11,
            Self::Large => 16,
            Self::Huge => 24,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Transfer {
    /// Probe the terminal and pick the fastest working medium.
    Auto,
    /// Hand the terminal a file path (local sessions; zero-copy from cache).
    File,
    /// Stream base64 PNG over the tty (works over SSH).
    Direct,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ThemeArg {
    Auto,
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum When {
    /// Probe the terminal.
    Auto,
    /// Emit graphics without asking (tmux passthrough, recordings).
    Always,
    /// Text only.
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Paging {
    Auto,
    Always,
    Never,
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};

    use super::{Cli, Command};

    /// Catches clashing flags, which clap only checks in debug builds.
    #[test]
    fn cli_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn subcommands_and_paths() {
        let parse =
            |a: &[&str]| Cli::try_parse_from(std::iter::once("eyo").chain(a.iter().copied()));
        assert!(matches!(parse(&["tree", "-L", "2"]).unwrap().command, Some(Command::Tree { .. })));
        assert!(parse(&["-l", "src"]).unwrap().command.is_none());
        let grid = parse(&["-g", "-L", "3"]).unwrap();
        assert!(grid.ls.grid && grid.ls.level == 3);
        assert_eq!(parse(&[]).unwrap().ls.level, 1);
        assert!(parse(&["-C"]).unwrap().ls.columns);
        assert!(parse(&["-C", "-g"]).is_err());
        assert!(parse(&["-g", "-l"]).is_err());
        assert!(matches!(parse(&["jump", "foo", "bar"]).unwrap().command, Some(Command::Jump(_))));
        assert!(matches!(
            parse(&["du", "--theme", "dark"]).unwrap().command,
            Some(Command::Du { .. })
        ));
        assert!(
            parse(&["-l", "tree"]).is_err() || parse(&["-l", "tree"]).unwrap().command.is_none()
        );
    }

    /// `ls` habits: `-lah`, `-ltrh`, `-A`, `-1`, `-R`, `-d`, `-X`, `-F`.
    #[test]
    fn ls_flags() {
        let parse = |a: &[&str]| {
            Cli::try_parse_from(std::iter::once("eyo").chain(a.iter().copied())).unwrap().ls
        };
        let lah = parse(&["-lah"]);
        assert!(lah.list && lah.all && lah.human);
        let ltrh = parse(&["-ltrh"]);
        assert!(ltrh.by_time && ltrh.reverse);
        assert!(parse(&["-A"]).all);
        assert!(!parse(&["-C", "-1"]).columns);
        assert!(parse(&["-lR"]).recursive && parse(&["-ld", "src"]).directory);
        assert_eq!(parse(&["-X"]).order().key, crate::fs::SortKey::Ext);
        assert!(parse(&["-alF"]).classify);
    }
}

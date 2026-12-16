//! linch.exe entry point: thin CLI over the daemon, plus the `daemon` mode itself.
use std::io::Write;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use linch::config::{self, Marking, NamingMode};
use linch::ipc::{Request, Response};
use linch::state::{GitInfo, Shell};
use linch::workspace::AttachRequest;
use linch::wincontext::{self, RealGit, WinEnv};
use linch::{client, daemon, hook, list, palette, paths, winsys};

#[derive(Parser)]
#[command(name = "linch", about = "Turns Windows Terminal windows into named virtual desktops")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Bind a terminal window (default: the foreground one) to a named desktop.
    Attach(AttachArgs),
    /// Print the foreground window's handle as a decimal integer.
    Fg,
    /// Show workspaces.
    List,
    /// Run the daemon (with the palette and hotkey) in the foreground.
    Daemon,
    /// Stop the running daemon.
    Shutdown,
    /// Check the daemon answers (starting it if needed).
    Ping,
    /// Switch to the first workspace or desktop matching all query words.
    Go {
        #[arg(required = true, allow_hyphen_values = true, trailing_var_arg = true)]
        query: Vec<String>,
    },
    /// Open URLs in the Chrome window of this terminal's workspace (opening one if needed).
    Browser {
        /// Terminal window instead of the foreground window (as printed by `fg`).
        #[arg(long)]
        hwnd: Option<i64>,
        #[arg(required = true)]
        urls: Vec<String>,
    },
    /// Close a workspace's Chrome window and desktop, leaving its terminal
    /// (detached: hooks ignore it). Default: this terminal's workspace.
    Close {
        /// Terminal window instead of the foreground window (as printed by `fg`).
        #[arg(long)]
        hwnd: Option<i64>,
        /// Also close the terminal window.
        #[arg(long)]
        all: bool,
        /// Close the first live workspace matching all these words instead.
        #[arg(allow_hyphen_values = true, trailing_var_arg = true)]
        query: Vec<String>,
    },
    /// Show or change settings (written directly; the daemon rereads them per request).
    Config {
        #[command(subcommand)]
        set: Option<ConfigSet>,
    },
    /// Show the daemon's pid, hotkey state and state file.
    Status,
    /// Print `#RRGGBB <family> <name>` for the workspace running Claude session `--session`,
    /// or, without `--session`, the one on the current desktop.
    Color {
        #[arg(long)]
        session: Option<String>,
    },
    /// Claude Code session hook (reads the hook JSON on stdin; always exits 0).
    Hook {
        #[arg(value_enum)]
        event: hook::Event,
    },
    /// Rename the live workspace running a Claude session; prints its new name.
    Rename {
        #[arg(long)]
        claude_session_id: String,
        #[arg(long)]
        session: String,
    },
}

#[derive(Subcommand)]
enum ConfigSet {
    /// How the Claude hook's session name competes with other names.
    Naming { mode: NamingMode },
    /// How a workspace's colour is shown.
    Marking { mode: Marking },
}

#[derive(Args)]
struct AttachArgs {
    /// Window to attach instead of the foreground window (as printed by `fg`).
    #[arg(long)]
    hwnd: Option<i64>,
    /// Required with `--cwd`.
    #[arg(long)]
    project: Option<String>,
    #[arg(long)]
    session: Option<String>,
    /// Supplied by the Bash front end. Without it, the context is gathered from the Windows
    /// shell this runs in.
    #[arg(long)]
    cwd: Option<String>,
    #[arg(long, default_value = "", requires = "cwd")]
    distro: String,
    /// Windows Terminal profile GUID: the terminal is a Windows shell, not WSL.
    #[arg(long, requires = "cwd")]
    wt_profile: Option<String>,
    #[arg(long, requires = "cwd")]
    git_remote: Option<String>,
    #[arg(long, requires = "cwd")]
    git_branch: Option<String>,
    #[arg(long, requires = "cwd")]
    pr_number: Option<u32>,
    #[arg(long, requires = "cwd")]
    pr_url: Option<String>,
    #[arg(long, requires = "cwd")]
    wt_session: Option<String>,
    #[arg(long, requires = "cwd")]
    claude_session_id: Option<String>,
    /// Called by the Claude hook: ignored for a terminal left by `linch close`.
    #[arg(long)]
    from_hook: bool,
    /// The project or session was typed by the user, so the name is theirs.
    #[arg(long)]
    named: bool,
}

impl AttachArgs {
    /// `foreground` is used unless `--hwnd` was given.
    fn into_request(self, foreground: i64) -> Result<AttachRequest, String> {
        let hwnd = self.hwnd.unwrap_or(foreground);
        let Some(cwd) = self.cwd else {
            let cwd = std::env::current_dir().map_err(|e| format!("current directory: {e}"))?;
            let mut r = wincontext::attach_request(
                hwnd,
                &cwd,
                self.project,
                self.session,
                &WinEnv::from_env(),
                &RealGit,
            )
            .map_err(|e| format!("{e:#}"))?;
            r.from_hook = self.from_hook;
            r.named = r.named || self.named;
            return Ok(r);
        };
        let project = self.project.ok_or("--project is required with --cwd")?;
        let git = (self.git_remote.is_some()
            || self.git_branch.is_some()
            || self.pr_number.is_some()
            || self.pr_url.is_some())
        .then(|| GitInfo {
            remote: self.git_remote,
            branch: self.git_branch,
            pr_number: self.pr_number,
            pr_url: self.pr_url,
        });
        Ok(AttachRequest {
            hwnd,
            project,
            session_name: self.session,
            cwd,
            distro: self.distro,
            shell: self.wt_profile.map_or(Shell::Wsl, |guid| Shell::Profile { guid }),
            git,
            claude_session_id: self.claude_session_id,
            wt_session: self.wt_session,
            from_hook: self.from_hook,
            named: self.named,
        })
    }
}

fn main() -> ExitCode {
    // Read before anything slow, while the invoking terminal still has focus.
    let hwnd = winsys::real::foreground_window();
    let cli = Cli::parse();
    let result = match cli.cmd {
        Cmd::Daemon => {
            let ui: daemon::Ui = Box::new(palette::win32::run);
            return match daemon::run_with(
                winsys::RealWinSys,
                paths::linch_home(),
                paths::pipe_name(),
                Some(ui),
            ) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(&format!("{e:#}")),
            };
        }
        Cmd::Config { set } => return config_cmd(set),
        Cmd::Hook { event } => return hook_cmd(event, hwnd),
        Cmd::Fg => {
            println!("{hwnd}");
            return ExitCode::SUCCESS;
        }
        Cmd::Attach(a) => match a.into_request(hwnd) {
            Ok(r) => client::send(&Request::Attach(r)),
            Err(e) => return fail(&e),
        },
        Cmd::List => client::send(&Request::List),
        Cmd::Ping => client::send(&Request::Ping),
        Cmd::Go { query } => client::send(&Request::Go { query: query.join(" ") }),
        Cmd::Status => client::send(&Request::Status),
        Cmd::Browser { hwnd: h, urls } => {
            client::send(&Request::Browser { hwnd: h.unwrap_or(hwnd), urls })
        }
        Cmd::Close { hwnd: h, all, query } => client::send(&Request::Close {
            hwnd: Some(h.unwrap_or(hwnd)),
            query: (!query.is_empty()).then(|| query.join(" ")),
            all,
            id: None,
        }),
        Cmd::Color { session } => client::send(&Request::Color { claude_session_id: session }),
        Cmd::Rename { claude_session_id, session } => {
            client::send(&Request::Rename { claude_session_id, session_name: session })
        }
        // Never starts a daemon just to stop it.
        Cmd::Shutdown => client::send_with(&Request::Shutdown, &paths::pipe_name(), &|| {
            anyhow::bail!("linch daemon is not running")
        }),
    };
    match result {
        Ok(Response { ok: true, message, state, .. }) => {
            match state {
                Some(s) => print!("{}", list::render(&s)),
                None if message.is_empty() => {}
                None => println!("{message}"),
            }
            ExitCode::SUCCESS
        }
        Ok(Response { message, .. }) => fail(&message),
        Err(e) => fail(&format!("{e:#}")),
    }
}

/// Loads the config, applies `set` and saves it. Returns the resulting config
/// and the load warning; with a warning, a setter is refused (the file would be
/// overwritten with defaults) and nothing is saved.
fn config_update(
    home: &std::path::Path,
    set: Option<ConfigSet>,
) -> Result<(config::Config, Option<String>), String> {
    let (mut c, warning) = config::load_checked(home);
    if let Some(set) = set {
        if let Some(w) = warning {
            return Err(format!("{w}\nnot saving; fix or delete config.json first"));
        }
        match set {
            ConfigSet::Naming { mode } => c.naming = mode,
            ConfigSet::Marking { mode } => c.marking = mode,
        }
        config::save(home, &c).map_err(|e| format!("{e:#}"))?;
    }
    Ok((c, warning))
}

fn config_cmd(set: Option<ConfigSet>) -> ExitCode {
    let (c, warning) = match config_update(&paths::linch_home(), set) {
        Ok(r) => r,
        Err(e) => return fail(&e),
    };
    if let Some(w) = warning {
        eprintln!("{w}");
    }
    println!("naming: {}", c.naming.as_str());
    println!("marking: {}", c.marking.as_str());
    println!("closed_ttl_days: {}", c.closed_ttl_days);
    ExitCode::SUCCESS
}

/// Runs the Claude hook. Exits 0 on every path, including a panic; stdout carries only the
/// optional systemMessage.
fn hook_cmd(event: hook::Event, hwnd: i64) -> ExitCode {
    guarded_hook(|| {
        let input = hook::read_input(std::io::stdin(), 1 << 20, std::time::Duration::from_secs(2));
        let env = hook::HookEnv::from_env(hwnd);
        let out = hook::run(event, &input, &env, &RealGit, &mut |r| client::send(r));
        hook::log(&env.cache_dir, event, &hook::session_id(&input), &out.log);
        if let Some(line) = out.stdout {
            let _ = writeln!(std::io::stdout(), "{line}");
        }
    })
}

/// Runs `body`, swallowing a panic; always `ExitCode::SUCCESS`.
fn guarded_hook(body: impl FnOnce() + std::panic::UnwindSafe) -> ExitCode {
    if let Err(p) = std::panic::catch_unwind(body) {
        let msg = p
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join("linch");
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("hook.log")) {
            let _ = writeln!(f, "panic: {msg}");
        }
    }
    ExitCode::SUCCESS
}

fn fail(msg: &str) -> ExitCode {
    eprintln!("{msg}");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attach_args(args: &[&str]) -> AttachArgs {
        let argv = ["linch", "attach"].iter().chain(args);
        match Cli::try_parse_from(argv).unwrap().cmd {
            Cmd::Attach(a) => a,
            _ => panic!("not attach"),
        }
    }

    #[test]
    fn cwd_only_flags_require_cwd() {
        for flag in [
            "--distro=D",
            "--git-remote=r",
            "--git-branch=b",
            "--pr-number=1",
            "--pr-url=u",
            "--wt-session=s",
            "--claude-session-id=x",
            "--wt-profile={g}",
        ] {
            assert!(Cli::try_parse_from(["linch", "attach", flag]).is_err(), "{flag}");
            let with_cwd = ["linch", "attach", "--project=p", "--cwd=/c", flag];
            assert!(Cli::try_parse_from(with_cwd).is_ok(), "{flag} with --cwd");
        }
    }

    #[test]
    fn hook_guard_exits_zero_on_panic() {
        std::panic::set_hook(Box::new(|_| {}));
        let code = guarded_hook(|| panic!("boom"));
        let _ = std::panic::take_hook();
        assert_eq!(format!("{code:?}"), format!("{:?}", ExitCode::SUCCESS));
    }

    #[test]
    fn wt_profile_sets_the_shell() {
        let a = attach_args(&["--project=p", "--cwd=/c", "--wt-profile={g}"]);
        assert_eq!(a.into_request(7).unwrap().shell, Shell::Profile { guid: "{g}".into() });
        let b = attach_args(&["--project=p", "--cwd=/c"]);
        assert_eq!(b.into_request(7).unwrap().shell, Shell::Wsl);
    }

    #[test]
    fn cwd_requires_project() {
        let e = attach_args(&["--cwd=/c"]).into_request(7).unwrap_err();
        assert!(e.contains("--project"));
    }

    #[test]
    fn distro_is_optional() {
        let r = attach_args(&["--project=p", "--cwd=/c"]).into_request(7).unwrap();
        assert_eq!(r.distro, "");
    }

    #[test]
    fn values_may_start_with_a_dash() {
        let r = attach_args(&["--project=-p", "--session=-s", "--cwd=/c"]).into_request(7).unwrap();
        assert_eq!(r.project, "-p");
        assert_eq!(r.session_name.as_deref(), Some("-s"));
    }

    #[test]
    fn hwnd_flag_overrides_foreground_window() {
        assert_eq!(attach_args(&["--project=p", "--cwd=/c"]).into_request(7).unwrap().hwnd, 7);
        let r = attach_args(&["--project=p", "--cwd=/c", "--hwnd=42"]).into_request(7).unwrap();
        assert_eq!(r.hwnd, 42);
    }

    #[test]
    fn go_joins_query_words() {
        match Cli::try_parse_from(["linch", "go", "proj", "-x", "223"]).unwrap().cmd {
            Cmd::Go { query } => assert_eq!(query.join(" "), "proj -x 223"),
            _ => panic!("not go"),
        }
        assert!(Cli::try_parse_from(["linch", "go"]).is_err());
        assert!(matches!(Cli::try_parse_from(["linch", "status"]).unwrap().cmd, Cmd::Status));
    }

    #[test]
    fn color_takes_optional_session() {
        match Cli::try_parse_from(["linch", "color", "--session", "abc"]).unwrap().cmd {
            Cmd::Color { session } => assert_eq!(session.as_deref(), Some("abc")),
            _ => panic!("not color"),
        }
        assert!(matches!(
            Cli::try_parse_from(["linch", "color"]).unwrap().cmd,
            Cmd::Color { session: None }
        ));
    }

    #[test]
    fn rename_takes_session_id_and_name() {
        let argv = ["linch", "rename", "--claude-session-id=-id", "--session=-new name"];
        match Cli::try_parse_from(argv).unwrap().cmd {
            Cmd::Rename { claude_session_id, session } => {
                assert_eq!((claude_session_id.as_str(), session.as_str()), ("-id", "-new name"));
            }
            _ => panic!("not rename"),
        }
    }

    #[test]
    fn browser_takes_urls_and_optional_hwnd() {
        let argv = ["linch", "browser", "--hwnd=42", "--", "http://a", "-b"];
        match Cli::try_parse_from(argv).unwrap().cmd {
            Cmd::Browser { hwnd, urls } => {
                assert_eq!(hwnd, Some(42));
                assert_eq!(urls, ["http://a", "-b"]);
            }
            _ => panic!("not browser"),
        }
        match Cli::try_parse_from(["linch", "browser", "http://a"]).unwrap().cmd {
            Cmd::Browser { hwnd, .. } => assert_eq!(hwnd, None),
            _ => panic!("not browser"),
        }
        assert!(Cli::try_parse_from(["linch", "browser"]).is_err());
    }

    #[test]
    fn config_naming_takes_only_known_modes() {
        match Cli::try_parse_from(["linch", "config", "naming", "latest"]).unwrap().cmd {
            Cmd::Config { set: Some(ConfigSet::Naming { mode }) } => assert_eq!(mode, NamingMode::Latest),
            _ => panic!("not config naming"),
        }
        assert!(Cli::try_parse_from(["linch", "config", "naming", "bogus"]).is_err());
        match Cli::try_parse_from(["linch", "config", "marking", "none"]).unwrap().cmd {
            Cmd::Config { set: Some(ConfigSet::Marking { mode }) } => assert_eq!(mode, Marking::None),
            _ => panic!("not config marking"),
        }
        assert!(Cli::try_parse_from(["linch", "config", "marking", "bogus"]).is_err());
        assert!(matches!(Cli::try_parse_from(["linch", "config"]).unwrap().cmd, Cmd::Config { set: None }));
    }

    #[test]
    fn from_hook_flag() {
        assert!(!attach_args(&["--project=p", "--cwd=/c"]).into_request(7).unwrap().from_hook);
        assert!(attach_args(&["--project=p", "--cwd=/c", "--from-hook"]).into_request(7).unwrap().from_hook);
    }

    #[test]
    fn named_flag() {
        assert!(!attach_args(&["--project=p", "--cwd=/c"]).into_request(7).unwrap().named);
        assert!(attach_args(&["--project=p", "--cwd=/c", "--named"]).into_request(7).unwrap().named);
    }

    #[test]
    fn close_takes_hwnd_all_and_query() {
        let parse = |argv: &[&str]| match Cli::try_parse_from(argv).unwrap().cmd {
            Cmd::Close { hwnd, all, query } => (hwnd, all, query),
            _ => panic!("not close"),
        };
        assert_eq!(parse(&["linch", "close"]), (None, false, vec![]));
        assert_eq!(
            parse(&["linch", "close", "--hwnd=42", "--all", "--", "foo", "-x"]),
            (Some(42), true, vec!["foo".to_string(), "-x".to_string()])
        );
    }

    #[test]
    fn fg_is_a_subcommand() {
        assert!(matches!(Cli::try_parse_from(["linch", "fg"]).unwrap().cmd, Cmd::Fg));
    }

    #[test]
    fn config_update_warns_on_bad_file_and_refuses_to_overwrite_it() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("config.json");
        std::fs::write(&path, r#"{"closed_ttl_days": "14"}"#).unwrap();
        let (_, warning) = config_update(d.path(), None).unwrap();
        assert!(warning.unwrap().contains("config.json ignored"));
        let set = Some(ConfigSet::Naming { mode: NamingMode::Latest });
        assert!(config_update(d.path(), set).unwrap_err().contains("config.json ignored"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"{"closed_ttl_days": "14"}"#);
    }

    #[test]
    fn config_update_saves_a_setter_on_a_good_or_missing_file() {
        let d = tempfile::tempdir().unwrap();
        let set = Some(ConfigSet::Naming { mode: NamingMode::Latest });
        let (c, warning) = config_update(d.path(), set).unwrap();
        assert_eq!((c.naming, warning), (NamingMode::Latest, None));
        assert_eq!(config::load(d.path()).naming, NamingMode::Latest);
    }
}

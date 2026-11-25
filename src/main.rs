//! linch.exe entry point: thin CLI over the daemon, plus the `daemon` mode itself.
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use linch::ipc::{Request, Response};
use linch::state::GitInfo;
use linch::workspace::AttachRequest;
use linch::{client, daemon, list, paths, winsys};

#[derive(Parser)]
#[command(name = "linch", about = "Turns Windows Terminal windows into named virtual desktops")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Bind the foreground terminal window to a named desktop.
    Attach(AttachArgs),
    /// Show workspaces.
    List,
    /// Run the daemon in the foreground.
    Daemon,
    /// Stop the running daemon.
    Shutdown,
    /// Check the daemon answers (starting it if needed).
    Ping,
}

#[derive(Args)]
struct AttachArgs {
    #[arg(long)]
    project: String,
    #[arg(long)]
    session: Option<String>,
    #[arg(long)]
    cwd: String,
    #[arg(long)]
    distro: String,
    #[arg(long)]
    git_remote: Option<String>,
    #[arg(long)]
    git_branch: Option<String>,
    #[arg(long)]
    pr_number: Option<u32>,
    #[arg(long)]
    pr_url: Option<String>,
    #[arg(long)]
    wt_session: Option<String>,
    #[arg(long)]
    claude_session_id: Option<String>,
}

impl AttachArgs {
    fn into_request(self, hwnd: i64) -> AttachRequest {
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
        AttachRequest {
            hwnd,
            project: self.project,
            session_name: self.session,
            cwd: self.cwd,
            distro: self.distro,
            git,
            claude_session_id: self.claude_session_id,
            wt_session: self.wt_session,
        }
    }
}

fn main() -> ExitCode {
    // Read before anything slow, while the invoking terminal still has focus.
    let hwnd = winsys::real::foreground_window();
    let cli = Cli::parse();
    let result = match cli.cmd {
        Cmd::Daemon => {
            return match daemon::run(winsys::RealWinSys, paths::linch_home(), paths::pipe_name()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(&format!("{e:#}")),
            };
        }
        Cmd::Attach(a) => client::send(&Request::Attach(a.into_request(hwnd))),
        Cmd::List => client::send(&Request::List),
        Cmd::Ping => client::send(&Request::Ping),
        // Never starts a daemon just to stop it.
        Cmd::Shutdown => client::send_with(&Request::Shutdown, &paths::pipe_name(), &|| {
            anyhow::bail!("linch daemon is not running")
        }),
    };
    match result {
        Ok(Response { ok: true, message, state }) => {
            match state {
                Some(s) => print!("{}", list::render(&s)),
                None => println!("{message}"),
            }
            ExitCode::SUCCESS
        }
        Ok(Response { message, .. }) => fail(&message),
        Err(e) => fail(&format!("{e:#}")),
    }
}

fn fail(msg: &str) -> ExitCode {
    eprintln!("{msg}");
    ExitCode::FAILURE
}

//! Wire format between `linch.exe` clients and the daemon: one JSON object
//! per line each way, one request per connection.
use std::io::{BufRead, Write};

use anyhow::{bail, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::palette::{Entry, Target};
use crate::state::State;
use crate::workspace::AttachRequest;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Attach(AttachRequest),
    List,
    Shutdown,
    /// Palette entries, in palette order.
    Entries,
    Activate(Target),
    /// Activates the first entry matching `query`.
    Go { query: String },
    Status,
    /// Renames the live workspace running Claude session `claude_session_id`.
    Rename { claude_session_id: String, session_name: String },
    /// The colour of the live workspace running Claude session `claude_session_id`; with no
    /// session, of the one on the current desktop; the reply message is `#RRGGBB <family> <name>`.
    Color { claude_session_id: Option<String> },
    /// Manually renames workspace `id` (live or closed); the reply message is its new name.
    RenameWorkspace { id: String, name: String },
    /// Restores a closed workspace: its desktop, a terminal and its Chrome URLs.
    Restore { id: String },
    /// Opens `urls` in the Chrome window of the workspace whose terminal is `hwnd`.
    Browser { hwnd: i64, urls: Vec<String> },
    /// Closes live workspace `id`, else the one best matching `query`, else
    /// the one whose terminal is `hwnd`; `all` closes its terminal too.
    Close {
        hwnd: Option<i64>,
        query: Option<String>,
        all: bool,
        #[serde(default)]
        id: Option<String>,
    },
    /// Moves window `hwnd` to the desktop of live workspace `id` and switches there.
    MoveWindow { hwnd: i64, id: String },
    /// Moves window `hwnd` to Windows' first desktop and switches there.
    MoveToFirstDesktop { hwnd: i64 },
    /// Opens a link: in the Chrome window of the workspace on the current
    /// desktop, else plainly in Chrome.
    Open { url: String },
    /// Makes window `hwnd` a new workspace: its own desktop, named from its
    /// title, plus a terminal unless it is one.
    NewWorkspace { hwnd: i64 },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Response {
    pub ok: bool,
    pub message: String,
    pub state: Option<State>,
    #[serde(default)]
    pub entries: Option<Vec<Entry>>,
    /// Name of the desktop this request switched to, if it switched.
    #[serde(default)]
    pub switched_to: Option<String>,
    /// The window to focus after a switch; `None` means the desktop itself.
    #[serde(default)]
    pub focus_hwnd: Option<i64>,
}

impl Response {
    pub fn ok(message: impl Into<String>) -> Self {
        Response { ok: true, ..Response::err(message) }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Response {
            ok: false,
            message: message.into(),
            state: None,
            entries: None,
            switched_to: None,
            focus_hwnd: None,
        }
    }
}

/// Writes `msg` as one JSON line and flushes.
pub fn write_line<T: Serialize>(w: &mut impl Write, msg: &T) -> Result<()> {
    let mut line = serde_json::to_vec(msg)?;
    line.push(b'\n');
    w.write_all(&line)?;
    w.flush()?;
    Ok(())
}

/// Reads one JSON line; errors if the peer closed without sending one.
pub fn read_line<T: DeserializeOwned>(r: &mut impl BufRead) -> Result<T> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        bail!("connection closed before a message arrived");
    }
    serde_json::from_str(&line).with_context(|| format!("bad message: {}", line.trim_end()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_uses_cmd_tag() {
        assert_eq!(serde_json::to_string(&Request::Ping).unwrap(), r#"{"cmd":"ping"}"#);
        let r: Request = serde_json::from_str(
            r#"{"cmd":"attach","hwnd":5,"project":"p","session_name":null,"cwd":"/c","distro":"D","git":null,"claude_session_id":null,"wt_session":null}"#,
        )
        .unwrap();
        assert!(matches!(r, Request::Attach(a) if a.hwnd == 5 && a.project == "p"));
    }

    #[test]
    fn close_without_id_still_parses() {
        let r: Request =
            serde_json::from_str(r#"{"cmd":"close","hwnd":null,"query":null,"all":false}"#).unwrap();
        assert!(matches!(r, Request::Close { hwnd: None, query: None, all: false, id: None }));
    }

    #[test]
    fn line_round_trip() {
        let mut buf = Vec::new();
        write_line(&mut buf, &Response::ok("pong")).unwrap();
        assert_eq!(buf.last(), Some(&b'\n'));
        let back: Response = read_line(&mut buf.as_slice()).unwrap();
        assert_eq!(back, Response::ok("pong"));
        assert!(read_line::<Response>(&mut &b""[..]).is_err());
    }

    #[test]
    fn response_without_switch_fields_parses() {
        let old = r#"{"ok":true,"message":"m","state":null}"#;
        let r: Response = serde_json::from_str(old).unwrap();
        assert_eq!(r, Response::ok("m"));
        assert_eq!((r.switched_to, r.focus_hwnd), (None, None));
    }
}

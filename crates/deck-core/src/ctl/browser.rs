//! The live view of the pages omp's browser tool has open (`assets/ompdeck-browser.ts`): which
//! pages there are comes with the control snapshot, their pictures and the user's input travel on
//! connections of their own ([`BrowserLink`]), so neither waits for the other or for the
//! session's other commands.

use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{MAX_LINE, PROTOCOL_VERSION, WireMsg, default_key_file, os};

/// What the extension's hello lists when the running omp has the live view.
const FEATURE: &str = "browser";
/// Longest wait for an answer that is due at once.
const ANSWER: Duration = Duration::from_secs(10);

/// One page omp's browser tool has open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserPage {
    /// The name the agent gave it, unique among the open ones.
    pub name: String,
    /// This opened page: one opened later under the same name has another.
    pub id: u64,
    /// omp's name of the kind of browser: `webkit`, `headless`, `relay`, `connected`, …
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    /// The subagent that opened it; `None` for the main agent.
    #[serde(default)]
    pub agent: Option<String>,
    /// It can be shown and driven here. Pages of the user's own browser cannot.
    #[serde(default)]
    pub live: bool,
}

/// A question the page stopped at (`confirm`, `prompt`, …). No picture is drawn meanwhile.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserDialog {
    pub kind: String,
    #[serde(default)]
    pub message: String,
    /// What a `prompt` suggests.
    #[serde(default)]
    pub default: String,
}

/// A window the page wanted to open. omp's browsers show none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserPopup {
    /// Grows with every one.
    pub n: u64,
    pub url: String,
}

/// The open list of a field in the page, when the pictures do not have it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BrowserList {
    /// The field, in the pixels of the page's input.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// None for a picker of another kind (a date, a color), which nobody but the page knows.
    #[serde(default)]
    pub options: Vec<BrowserOption>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserOption {
    /// Its number in the field, for [`BrowserAct::Choose`].
    pub n: u32,
    pub text: String,
    /// The heading it is under, if any.
    pub group: String,
    pub disabled: bool,
    pub selected: bool,
}

/// What a page shows now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserFrame {
    pub id: u64,
    /// Grows with every change, `shot` with those of the picture; 0 while there is none.
    pub seq: u64,
    pub shot: u64,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub back: bool,
    pub forward: bool,
    /// The page's size in the pixels its input is in; 0 while unknown.
    pub width: f32,
    pub height: f32,
    /// The agent works on the page.
    pub busy: bool,
    /// Why there is nothing newer.
    pub error: String,
    pub dialog: Option<BrowserDialog>,
    pub popup: Option<BrowserPopup>,
    pub list: Option<BrowserList>,
    /// JPEG as base64, when it is not the one the viewer has.
    pub picture: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserButton {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserMod {
    Shift,
    Ctrl,
    Alt,
    Meta,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseAction {
    Move,
    Down,
    Up,
}

/// One thing the user did to the page. Positions are in the page's own pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum BrowserStep {
    Mouse {
        action: MouseAction,
        x: f32,
        y: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        button: Option<BrowserButton>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clicks: Option<u32>,
        #[serde(default)]
        mods: Vec<BrowserMod>,
    },
    Wheel {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        #[serde(default)]
        mods: Vec<BrowserMod>,
    },
    /// A key pressed and released.
    Key {
        /// Its DOM `key`.
        key: String,
        /// Its DOM `code`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        /// Its Windows virtual key code.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vk: Option<u32>,
        /// The text it types.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default)]
        mods: Vec<BrowserMod>,
    },
    /// Text no key types: pasted, or from an input method.
    Text { text: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserGo {
    Back,
    Forward,
    Reload,
    Stop,
}

/// What the user does with a page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t")]
pub enum BrowserAct {
    #[serde(rename = "browser_input")]
    Input { steps: Vec<BrowserStep> },
    #[serde(rename = "browser_go")]
    Go { go: BrowserGo },
    /// Opens an address in the page.
    #[serde(rename = "browser_open")]
    Open { url: String },
    /// Answers the page's [`BrowserDialog`].
    #[serde(rename = "browser_answer")]
    Answer {
        accept: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// Picks an option of the open [`BrowserList`].
    #[serde(rename = "browser_choose")]
    Choose { n: u32 },
    /// Answers with the selected text; `cut` also deletes it from its field.
    #[serde(rename = "browser_copy")]
    Copy { cut: bool },
}

#[derive(Serialize)]
struct Command<'a, T> {
    rid: u64,
    page: &'a str,
    id: u64,
    #[serde(flatten)]
    what: T,
}

#[derive(Serialize)]
struct Look {
    t: &'static str,
    after: u64,
    shot: u64,
    wait: u64,
}

/// A reply to one of our own lines; other lines have another `t`.
#[derive(Deserialize)]
struct Reply<T> {
    t: String,
    #[serde(default)]
    rid: Option<u64>,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default = "Option::default")]
    value: Option<T>,
}

#[derive(Deserialize)]
struct WireFrame {
    #[serde(default)]
    gone: bool,
    #[serde(flatten)]
    frame: BrowserFrame,
}

/// One connection to a session's control endpoint for its browser pages. Calls block; an error
/// ends the connection.
pub struct BrowserLink {
    stream: os::Conn,
    line: Vec<u8>,
    rid: u64,
}

impl BrowserLink {
    /// Connects to the endpoint `dir`. [`io::ErrorKind::Unsupported`]: the session's extension
    /// has no live view.
    pub fn connect(dir: &Path) -> io::Result<Self> {
        let mut link = Self {
            stream: os::connect(dir, &default_key_file())?,
            line: Vec::new(),
            rid: 0,
        };
        let features = link.read(ANSWER, &|| false, |line| {
            match serde_json::from_slice(line) {
                Ok(WireMsg::Hello(hello)) if hello.v == PROTOCOL_VERSION => Some(hello.features),
                Ok(WireMsg::Hello(_)) => Some(Vec::new()),
                _ => None,
            }
        })?;
        if !features.iter().any(|f| f == FEATURE) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        link.stream
            .write_all(b"{\"t\":\"subscribe\",\"snapshots\":false,\"tools\":false}\n")?;
        Ok(link)
    }

    /// What `page` shows, as soon as it differs from `seen`, at the latest after `wait`; `None`
    /// when no such page is open. `stop` ends the wait with [`io::ErrorKind::Interrupted`].
    pub fn look(
        &mut self,
        page: &str,
        seen: &BrowserFrame,
        wait: Duration,
        stop: &dyn Fn() -> bool,
    ) -> io::Result<Option<BrowserFrame>> {
        let look = Look {
            t: "browser_frame",
            after: seen.seq,
            shot: seen.shot,
            wait: wait.as_millis() as u64,
        };
        let reply: Reply<WireFrame> = self.ask(page, seen.id, look, wait + ANSWER, stop)?;
        match reply.value {
            Some(value) if reply.ok => Ok((!value.gone).then_some(value.frame)),
            _ => Err(io::Error::other(reply.error.unwrap_or_default())),
        }
    }

    /// Does `act` with the page `id`. The inner error is the page's or omp's own.
    pub fn act(
        &mut self,
        page: &str,
        id: u64,
        act: &BrowserAct,
    ) -> io::Result<Result<Option<String>, String>> {
        let reply: Reply<String> = self.ask(page, id, act, ANSWER, &|| false)?;
        Ok(if reply.ok {
            Ok(reply.value)
        } else {
            Err(reply.error.unwrap_or_else(|| "omp refused".into()))
        })
    }

    fn ask<T: for<'de> Deserialize<'de>>(
        &mut self,
        page: &str,
        id: u64,
        what: impl Serialize,
        wait: Duration,
        stop: &dyn Fn() -> bool,
    ) -> io::Result<Reply<T>> {
        self.rid += 1;
        let rid = self.rid;
        let command = Command {
            rid,
            page,
            id,
            what,
        };
        let mut line = serde_json::to_vec(&command)?;
        line.push(b'\n');
        self.stream.write_all(&line)?;
        self.read(wait, stop, |line| {
            serde_json::from_slice::<Reply<T>>(line)
                .ok()
                .filter(|r| r.t == "reply" && r.rid == Some(rid))
        })
    }

    /// Reads lines until `take` accepts one.
    fn read<T>(
        &mut self,
        wait: Duration,
        stop: &dyn Fn() -> bool,
        take: impl Fn(&[u8]) -> Option<T>,
    ) -> io::Result<T> {
        let deadline = Instant::now() + wait;
        let mut chunk = [0; 64 * 1024];
        let mut searched = 0;
        loop {
            while let Some(end) = memchr::memchr(b'\n', &self.line[searched..]) {
                let end = searched + end;
                let taken = take(&self.line[..end]);
                self.line.drain(..=end);
                searched = 0;
                if let Some(taken) = taken {
                    return Ok(taken);
                }
            }
            searched = self.line.len();
            if searched > MAX_LINE {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if stop() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.line.extend_from_slice(&chunk[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_reaches_the_extension_in_the_shape_it_reads() {
        let act = BrowserAct::Input {
            steps: vec![
                BrowserStep::Mouse {
                    action: MouseAction::Down,
                    x: 1.5,
                    y: 2.,
                    button: Some(BrowserButton::Left),
                    clicks: Some(2),
                    mods: vec![BrowserMod::Ctrl],
                },
                BrowserStep::Key {
                    key: "Enter".into(),
                    code: Some("Enter".into()),
                    vk: Some(13),
                    text: Some("\r".into()),
                    mods: vec![],
                },
            ],
        };
        let line = serde_json::to_value(Command {
            rid: 7,
            page: "main",
            id: 3,
            what: &act,
        })
        .unwrap();
        assert_eq!(
            line,
            serde_json::json!({
                "t": "browser_input", "rid": 7, "page": "main", "id": 3,
                "steps": [
                    {"type": "mouse", "action": "down", "x": 1.5, "y": 2.0, "button": "left", "clicks": 2, "mods": ["ctrl"]},
                    {"type": "key", "key": "Enter", "code": "Enter", "vk": 13, "text": "\r", "mods": []},
                ],
            })
        );
    }

    #[test]
    fn a_closed_page_is_not_an_empty_picture() {
        let gone: Reply<WireFrame> =
            serde_json::from_str(r#"{"t":"reply","rid":1,"ok":true,"value":{"gone":true}}"#)
                .unwrap();
        assert!(gone.value.unwrap().gone);
        let shown: Reply<WireFrame> = serde_json::from_str(
            r#"{"t":"reply","rid":2,"ok":true,"value":{"id":4,"seq":9,"shot":2,"url":"u","title":"t",
                "loading":false,"back":true,"forward":false,"width":1280,"height":800,"busy":true,"error":"",
                "dialog":{"kind":"confirm","message":"Sure?","default":""},"popup":null,"picture":"AAAA"}}"#,
        )
        .unwrap();
        let shown = shown.value.unwrap();
        assert!(!shown.gone);
        assert_eq!((shown.frame.id, shown.frame.width), (4, 1280.));
        assert_eq!(shown.frame.dialog.unwrap().kind, "confirm");
        assert_eq!(shown.frame.picture.as_deref(), Some("AAAA"));
    }
}

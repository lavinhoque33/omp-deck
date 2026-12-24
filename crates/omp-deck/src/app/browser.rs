//! App-side glue for the browser panel: the pages the active session's browser tool has open, the
//! one shown, and what the user does with it. The pictures and the input pass through the gateway
//! to the session's own control extension.

use std::collections::{HashMap, VecDeque};

use deck_core::ctl::browser::{BrowserAct, BrowserFrame, BrowserPage, BrowserStep, MouseAction};
use deck_service::controller::SessionKey;
use deck_service::gateway::protocol::{BrowserView, Topic, TopicValue};

use super::App;
use super::changes::Follow;

const OFFLINE: &str = "The OmpDeck gateway is not reachable. This is the last picture received.";
/// Steps sent with one request; the extension takes 512.
const STEPS: usize = 256;

#[derive(Default)]
pub(super) struct BrowserUi {
    pub(super) open: bool,
    /// The window is not on screen: no pictures are wanted.
    hidden: bool,
    /// The page picked in a session with several.
    picked: HashMap<SessionKey, String>,
    pages: Vec<BrowserPage>,
    /// The page shown, also while `hidden`; the state below is about it.
    page: Option<Topic>,
    /// Counts the pages shown.
    turn: u64,
    follow: Follow,
    view: Option<BrowserView>,
    /// Its newest picture (JPEG as base64), until the window takes it.
    picture: Option<String>,
    /// The page id and number of the newest picture.
    pictured: (u64, u64),
    queue: Queue,
    problem: Option<String>,
    /// The last window offer the user has dealt with.
    popup_seen: (u64, u64),
}

/// What the browser panel shows.
pub struct BrowserPanel<'a> {
    /// Changes with the page shown: its earlier pictures are of another one.
    pub turn: u64,
    pub pages: &'a [BrowserPage],
    /// Index into `pages`.
    pub shown: Option<usize>,
    /// What the shown page looks like; `None` until the gateway said something.
    pub view: Option<&'a BrowserView>,
    pub problem: Option<&'a str>,
    /// The address of a window the page wanted to open, until the user dealt with it.
    pub popup: Option<&'a str>,
}

impl BrowserPanel<'_> {
    pub fn frame(&self) -> Option<&BrowserFrame> {
        match self.view {
            Some(BrowserView::Shown(frame)) => Some(frame),
            _ => None,
        }
    }
}

/// The user's input on its way, in order, one request at a time.
#[derive(Default)]
struct Queue {
    waiting: VecDeque<BrowserAct>,
    /// For which page (its topic and id) `waiting` is meant.
    page: Option<(SessionKey, String, u64)>,
    sent: bool,
    /// Counts the pages, so a late answer for an earlier one is ignored.
    turn: u64,
}

impl Queue {
    fn point(&mut self, page: Option<(SessionKey, String, u64)>) {
        if self.page != page {
            *self = Queue {
                page,
                turn: self.turn + 1,
                ..Queue::default()
            };
        }
    }

    fn push(&mut self, act: BrowserAct) {
        match (self.waiting.back_mut(), act) {
            (Some(BrowserAct::Input { steps: waiting }), BrowserAct::Input { steps })
                if waiting.len() + steps.len() <= STEPS =>
            {
                for step in steps {
                    push_step(waiting, step);
                }
            }
            (_, act) => self.waiting.push_back(act),
        }
    }

    fn next(&mut self) -> Option<BrowserAct> {
        if self.sent {
            return None;
        }
        let act = self.waiting.pop_front()?;
        self.sent = true;
        Some(act)
    }
}

/// A run of moves is its last one, a run of wheel turns their sum.
fn push_step(steps: &mut Vec<BrowserStep>, step: BrowserStep) {
    match (steps.last_mut(), &step) {
        (
            Some(
                last @ BrowserStep::Mouse {
                    action: MouseAction::Move,
                    ..
                },
            ),
            BrowserStep::Mouse {
                action: MouseAction::Move,
                ..
            },
        ) => *last = step,
        (
            Some(BrowserStep::Wheel { x, y, dx, dy, mods }),
            BrowserStep::Wheel {
                x: x2,
                y: y2,
                dx: dx2,
                dy: dy2,
                mods: mods2,
            },
        ) if mods == mods2 => {
            (*x, *y) = (*x2, *y2);
            *dx += dx2;
            *dy += dy2;
        }
        _ => steps.push(step),
    }
}

/// The address the user means by `text`; `None` when it is none.
pub fn address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if ["http://", "https://", "file://"].iter().any(|scheme| {
        lower
            .strip_prefix(scheme)
            .is_some_and(|rest| !rest.is_empty())
    }) || lower == "about:blank"
    {
        return Some(text.to_owned());
    }
    let host = lower.split(['/', '?', '#']).next().unwrap_or_default();
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !host.ends_with(']') => (name, Some(port)),
        _ => (host, None),
    };
    // `javascript:…`, `chrome:…`: a scheme, not a host with a port.
    if port.is_some_and(|port| port.parse::<u16>().is_err()) || lower.contains("://") {
        return None;
    }
    let local = name == "localhost"
        || name.ends_with(".localhost")
        || name.starts_with('[')
        || name.parse::<std::net::Ipv4Addr>().is_ok();
    match (local, name.contains('.') || port.is_some()) {
        _ if name.is_empty() => None,
        (true, _) => Some(format!("http://{text}")),
        (false, true) => Some(format!("https://{text}")),
        (false, false) => None,
    }
}

impl App {
    /// The chip, the shortcut and the palette: show or hide the panel.
    pub(super) fn toggle_browser_panel(&mut self) {
        // The dashboard covers an open panel: then it is wanted back.
        if self.browser.open && !self.dash.open {
            self.browser.open = false;
        } else if self.cfg.browser_view {
            self.browser.open = true;
            // One panel beside the conversation at a time, and none under the dashboard.
            self.changes.open = false;
            self.files.open = false;
            self.close_dashboard();
        }
        self.ctx.request_repaint();
    }

    /// The pages of the active session's browser.
    pub(super) fn browser_pages(&self) -> &[BrowserPage] {
        self.tabs
            .get(self.active)
            .filter(|_| self.cfg.browser_view)
            .and_then(|t| t.info())
            .map_or(&[], |info| &info.browser_pages)
    }

    /// The panel can follow the active tab.
    fn browser_target(&self) -> Option<SessionKey> {
        let tab = self.tabs.get(self.active)?;
        (self.browser.open && self.cfg.browser_view && !self.dash.open)
            .then(|| tab.target().key.clone())
    }

    /// Per frame: follow the page shown and send what the user did.
    pub(super) fn drive_browser(&mut self) {
        let session = self.browser_target();
        if session.is_none() && self.browser.page.is_none() {
            return;
        }
        let pages = session.as_ref().map_or(&[][..], |_| self.browser_pages());
        if self.browser.pages != pages {
            self.browser.pages = pages.to_vec();
        }
        let up = self.gw.is_up();
        let ui = &mut self.browser;
        let page = session
            .as_ref()
            .and_then(|s| shown(&ui.pages, ui.picked.get(s)))
            .map(|i| &ui.pages[i])
            .filter(|p| p.live);
        let topic = session.zip(page).map(|(session, page)| Topic::Browser {
            session,
            page: page.name.clone(),
        });
        if ui.page != topic {
            ui.page = topic.clone();
            ui.turn += 1;
            ui.view = None;
            ui.picture = None;
            ui.pictured = (0, 0);
            ui.problem = None;
        }
        ui.follow.point(&self.gw, topic.filter(|_| !ui.hidden));
        if let Some(TopicValue::Browser(mut view)) = ui.follow.news(&self.gw) {
            if let BrowserView::Shown(frame) = &mut view
                && let Some(picture) = frame.picture.take()
                && ui.pictured != (frame.id, frame.shot)
            {
                ui.pictured = (frame.id, frame.shot);
                ui.picture = Some(picture);
            }
            ui.view = Some(view);
        }
        let target = match (&ui.page, &ui.view) {
            (Some(Topic::Browser { session, page }), Some(BrowserView::Shown(frame))) if up => {
                Some((session.clone(), page.clone(), frame.id))
            }
            _ => None,
        };
        ui.queue.point(target);
        self.send_browser_act();
    }

    fn send_browser_act(&mut self) {
        let queue = &mut self.browser.queue;
        let Some((session, page, id)) = queue.page.clone() else {
            return;
        };
        let Some(act) = queue.next() else {
            return;
        };
        let turn = queue.turn;
        self.gw.browser(session, page, id, act, move |app, result| {
            if app.browser.queue.turn != turn {
                return;
            }
            app.browser.queue.sent = false;
            match result {
                Ok(copied) => {
                    app.browser.problem = None;
                    if let Some(text) = copied.filter(|t| !t.is_empty()) {
                        app.ctx.copy_text(text);
                    }
                }
                Err(e) => app.browser.problem = Some(e),
            }
            app.send_browser_act();
        });
    }

    pub(super) fn browser_panel(&self) -> Option<BrowserPanel<'_>> {
        let session = self.browser_target()?;
        let ui = &self.browser;
        let popup = match &ui.view {
            Some(BrowserView::Shown(frame)) => frame
                .popup
                .as_ref()
                .filter(|p| (frame.id, p.n) > ui.popup_seen),
            _ => None,
        };
        Some(BrowserPanel {
            turn: ui.turn,
            pages: &ui.pages,
            shown: shown(&ui.pages, ui.picked.get(&session)),
            view: ui.view.as_ref(),
            problem: if self.gw.is_up() {
                ui.problem.as_deref()
            } else {
                Some(OFFLINE)
            },
            popup: popup.map(|p| p.url.as_str()),
        })
    }

    pub(super) fn browser_hidden(&mut self, hidden: bool) {
        self.browser.hidden = hidden;
    }

    pub(super) fn browser_picture(&mut self) -> Option<String> {
        self.browser.picture.take()
    }

    pub(super) fn browser_pick(&mut self, page: String) {
        if let Some(session) = self.browser_target() {
            self.browser.picked.insert(session, page);
            self.ctx.request_repaint();
        }
    }

    /// Does `act` with the page on screen; dropped when there is none.
    pub(super) fn browser_act(&mut self, act: BrowserAct) {
        if self.browser.queue.page.is_some() {
            self.browser.queue.push(act);
            self.send_browser_act();
        }
    }

    /// False when `text` is no address.
    pub(super) fn browser_open(&mut self, text: &str) -> bool {
        let Some(url) = address(text) else {
            return false;
        };
        self.browser_act(BrowserAct::Open { url });
        true
    }

    /// Opens the window the page wanted in this page (`here`) or the user's own browser, or
    /// neither (`None`).
    pub(super) fn browser_popup(&mut self, here: Option<bool>) {
        let Some(BrowserView::Shown(frame)) = &self.browser.view else {
            return;
        };
        let Some(popup) = &frame.popup else {
            return;
        };
        self.browser.popup_seen = (frame.id, popup.n);
        let url = popup.url.clone();
        match here {
            Some(true) => self.browser_act(BrowserAct::Open { url }),
            Some(false) => self.open_external(url),
            None => {}
        }
        self.ctx.request_repaint();
    }

    /// Opens the shown page's address in the user's own browser.
    pub(super) fn browser_external(&self) {
        if let Some(url) = self.browser_url() {
            self.open_external(url.to_owned());
        }
    }

    pub(super) fn browser_copy_url(&mut self) {
        if let Some(url) = self.browser_url().map(str::to_owned) {
            self.copy_text(&url, "address");
        }
    }

    fn browser_url(&self) -> Option<&str> {
        let panel = self.browser_panel()?;
        let url = match panel.view {
            Some(BrowserView::Shown(frame)) => &frame.url,
            _ => &panel.pages[panel.shown?].url,
        };
        (!url.is_empty()).then_some(url)
    }
}

/// The page to show: the picked one, else the newest that can be shown, else the newest.
fn shown(pages: &[BrowserPage], picked: Option<&String>) -> Option<usize> {
    picked
        .and_then(|name| pages.iter().position(|p| p.name == *name))
        .or_else(|| pages.iter().rposition(|p| p.live))
        .or_else(|| pages.len().checked_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::ctl::browser::{BrowserButton, BrowserGo};

    fn mouse(action: MouseAction, x: f32) -> BrowserStep {
        BrowserStep::Mouse {
            action,
            x,
            y: 0.,
            button: (action != MouseAction::Move).then_some(BrowserButton::Left),
            clicks: None,
            mods: Vec::new(),
        }
    }

    fn wheel(dy: f32) -> BrowserStep {
        BrowserStep::Wheel {
            x: 1.,
            y: 1.,
            dx: 0.,
            dy,
            mods: Vec::new(),
        }
    }

    fn input(step: BrowserStep) -> BrowserAct {
        BrowserAct::Input { steps: vec![step] }
    }

    #[test]
    fn waiting_moves_and_wheel_turns_merge_without_crossing_a_press() {
        use MouseAction::*;
        let mut queue = Queue::default();
        queue.push(input(mouse(Move, 1.)));
        assert_eq!(queue.next(), Some(input(mouse(Move, 1.))));
        // One request at a time: what follows waits and merges.
        for step in [
            mouse(Move, 2.),
            mouse(Move, 3.),
            mouse(Down, 3.),
            mouse(Move, 4.),
            mouse(Move, 5.),
            mouse(Up, 5.),
            wheel(10.),
            wheel(15.),
        ] {
            queue.push(input(step));
        }
        queue.push(BrowserAct::Go {
            go: BrowserGo::Reload,
        });
        queue.push(input(mouse(Move, 6.)));
        assert_eq!(queue.next(), None);
        queue.sent = false;
        assert_eq!(
            queue.next(),
            Some(BrowserAct::Input {
                steps: vec![
                    mouse(Move, 3.),
                    mouse(Down, 3.),
                    mouse(Move, 5.),
                    mouse(Up, 5.),
                    wheel(25.),
                ]
            })
        );
        queue.sent = false;
        assert!(matches!(queue.next(), Some(BrowserAct::Go { .. })));
        queue.sent = false;
        assert_eq!(queue.next(), Some(input(mouse(Move, 6.))));
    }

    #[test]
    fn input_for_a_page_that_was_replaced_is_dropped() {
        let page = |id| Some((SessionKey::tmux("s", "x"), "main".to_owned(), id));
        let mut queue = Queue::default();
        queue.point(page(1));
        queue.push(input(wheel(1.)));
        assert!(queue.next().is_some());
        queue.push(input(wheel(2.)));
        let turn = queue.turn;
        queue.point(page(1));
        assert_eq!((queue.turn, queue.waiting.len()), (turn, 1));
        queue.point(page(2));
        assert_ne!(queue.turn, turn);
        assert_eq!(queue.next(), None);
        assert!(!queue.sent);
    }

    #[test]
    fn typed_addresses_become_urls_and_scripts_do_not() {
        for (typed, url) in [
            ("https://a.example/x?y#z", Some("https://a.example/x?y#z")),
            ("  a.example/x ", Some("https://a.example/x")),
            ("localhost:3000/a", Some("http://localhost:3000/a")),
            ("127.0.0.1", Some("http://127.0.0.1")),
            ("[::1]:8080/x", Some("http://[::1]:8080/x")),
            ("devbox:8080", Some("https://devbox:8080")),
            ("a.example/b:c", Some("https://a.example/b:c")),
            ("file:///tmp/a.html", Some("file:///tmp/a.html")),
            ("about:blank", Some("about:blank")),
            ("javascript:alert(1)", None),
            ("chrome://settings", None),
            ("two words", None),
            ("https://", None),
            ("word", None),
            ("", None),
        ] {
            assert_eq!(address(typed).as_deref(), url, "{typed}");
        }
    }

    #[test]
    fn a_picked_page_stays_and_a_closed_one_gives_way_to_the_newest_live_one() {
        let page = |name: &str, live| BrowserPage {
            name: name.into(),
            id: 1,
            kind: String::new(),
            url: String::new(),
            title: String::new(),
            agent: None,
            live,
        };
        let pages = [page("a", true), page("b", true), page("own", false)];
        assert_eq!(shown(&pages, None), Some(1));
        assert_eq!(shown(&pages, Some(&"own".into())), Some(2));
        assert_eq!(shown(&pages, Some(&"gone".into())), Some(1));
        assert_eq!(shown(&pages[2..], None), Some(0));
        assert_eq!(shown(&[], None), None);
    }
}

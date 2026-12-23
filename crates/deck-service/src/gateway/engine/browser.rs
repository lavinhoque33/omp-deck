//! [`Topic::Browser`]: what one page of a session's browser shows, while someone looks at it, and
//! what that person does with it. Pictures and input travel on two connections to the session's
//! control extension, each with its own thread, so neither delays the other.

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use deck_core::ctl::browser::{BrowserAct, BrowserFrame, BrowserLink, BrowserPage};
use deck_core::ctl::ctl_dir;

use super::{Engine, Fin, Msg, lock};
use crate::controller::SessionKey;
use crate::gateway::protocol::{Answer, BrowserView, GatewayError, Reply, Topic};

/// Longest wait for the next picture; it only bounds how long a dead session goes unnoticed.
const WAIT: Duration = Duration::from_secs(2);
/// A closed page is looked for, and a lost session called, again after this long.
const RETRY: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct Watches(HashMap<Key, Watch>);

type Key = (SessionKey, String);

struct Watch {
    dir: PathBuf,
    shared: Arc<Shared>,
    seen: u64,
    /// To the thread that does what the user does; started by the first thing.
    acts: Option<Sender<Doing>>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

struct Shared {
    stop: AtomicBool,
    /// With a count of its changes.
    view: Mutex<(u64, BrowserView)>,
}

/// One [`BrowserAct`] and who gets the answer.
struct Doing {
    conn: u64,
    id: u64,
    page: u64,
    act: BrowserAct,
}

impl Watches {
    pub(super) fn value(&self, session: &SessionKey, page: &str) -> BrowserView {
        self.0
            .get(&(session.clone(), page.to_owned()))
            .map_or(BrowserView::Closed, |w| lock(&w.shared.view).1.clone())
    }
}

impl Engine {
    /// The open pages of a session as clients may see them.
    pub(super) fn browser_pages<'a>(
        &self,
        snapshot: Option<&'a deck_core::ctl::LiveSnapshot>,
    ) -> &'a [BrowserPage] {
        snapshot
            .filter(|_| self.cfg.browser_view)
            .map_or(&[], |s| &s.browser_pages)
    }

    pub(super) fn step_browser(&mut self, wanted: &BTreeSet<Topic>) {
        let mut needed: HashMap<Key, PathBuf> = HashMap::new();
        for topic in wanted {
            let Topic::Browser { session, page } = topic else {
                continue;
            };
            let key = self
                .sess
                .managed
                .iter()
                .find(|m| m.ctl.target().key == *session && !m.exited())
                .and_then(|m| m.ctl_key.as_deref())
                .filter(|_| self.cfg.browser_view);
            if let Some(key) = key {
                needed.insert((session.clone(), page.clone()), ctl_dir(&self.ctl_ns, key));
            }
        }
        let mut changed = Vec::new();
        self.interest.browser.0.retain(|key, watch| {
            let keep = needed.get(key) == Some(&watch.dir);
            if !keep {
                changed.push(key.clone());
            }
            keep
        });
        for (key, dir) in needed {
            let watch = self
                .interest
                .browser
                .0
                .entry(key.clone())
                .or_insert_with(|| {
                    let shared = Arc::new(Shared {
                        stop: AtomicBool::new(false),
                        view: Mutex::new((0, BrowserView::Connecting)),
                    });
                    let (at, page, to) = (dir.clone(), key.1.clone(), shared.clone());
                    let wake = self.waker.callback();
                    spawn("browser", move || follow(&at, &page, &to, &*wake));
                    Watch {
                        dir,
                        shared,
                        seen: 0,
                        acts: None,
                    }
                });
            let count = lock(&watch.shared.view).0;
            if count != watch.seen {
                watch.seen = count;
                changed.push(key);
            }
        }
        for (session, page) in changed {
            self.changed(Topic::Browser { session, page });
        }
    }

    /// Does `act` for a client that looks at the page; the answer goes to it when it is done.
    pub(super) fn browser_act(&mut self, conn: u64, id: u64, key: Key, page: u64, act: BrowserAct) {
        let topic = Topic::Browser {
            session: key.0.clone(),
            page: key.1.clone(),
        };
        let looks = self
            .conns
            .get(&conn)
            .is_some_and(|c| c.subs.contains(&topic));
        let watch = self
            .interest
            .browser
            .0
            .get_mut(&key)
            .filter(|_| looks && self.cfg.browser_view);
        let Some(watch) = watch else {
            let why = "this page is not shown any more";
            self.reply(conn, id, Err(GatewayError::Refused(why.to_owned())));
            return;
        };
        let acts = watch.acts.get_or_insert_with(|| {
            let (acts, doing) = mpsc::channel();
            let (dir, tx) = (watch.dir.clone(), self.tx.clone());
            spawn("browser-input", move || carry_out(dir, key.1, doing, tx));
            acts
        });
        let doing = Doing {
            conn,
            id,
            page,
            act,
        };
        if acts.send(doing).is_err() {
            watch.acts = None;
            let why = "the page's connection could not be started";
            self.reply(conn, id, Err(GatewayError::Failed(why.to_owned())));
        }
    }
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name(format!("gateway-{name}"))
        .spawn(f);
    if let Err(e) = spawned {
        log::error!("cannot start a gateway worker ({name}): {e}");
    }
}

/// Keeps `shared` at what `page` shows until nobody looks any more.
fn follow(dir: &std::path::Path, page: &str, shared: &Shared, wake: &(dyn Fn() + Send + Sync)) {
    let stop = || shared.stop.load(Ordering::Relaxed);
    let pause = || {
        let until = Instant::now() + RETRY;
        while !stop() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let publish = |change: &mut dyn FnMut(&mut BrowserView) -> bool| {
        let mut view = lock(&shared.view);
        if change(&mut view.1) {
            view.0 += 1;
            drop(view);
            wake();
        }
    };
    let set = |to: &BrowserView| {
        publish(&mut |view| {
            // Only states without a picture are set here.
            let same = std::mem::discriminant(view) == std::mem::discriminant(to);
            if !same {
                *view = to.clone();
            }
            !same
        });
    };
    while !stop() {
        let mut link = match BrowserLink::connect(dir) {
            Ok(link) => link,
            Err(e) => {
                set(&if e.kind() == io::ErrorKind::Unsupported {
                    BrowserView::Unavailable(
                        "Restart this session to see its browser here.".to_owned(),
                    )
                } else {
                    BrowserView::Connecting
                });
                pause();
                continue;
            }
        };
        // Without its picture, which is in `shared`.
        let mut seen = BrowserFrame::default();
        loop {
            match link.look(page, &seen, WAIT, &stop) {
                Ok(Some(mut frame)) => {
                    if (frame.id, frame.seq) == (seen.id, seen.seq) {
                        continue;
                    }
                    let picture = frame.picture.take();
                    seen = frame.clone();
                    frame.picture = picture;
                    let mut next = Some(frame);
                    publish(&mut |view| {
                        let Some(mut frame) = next.take() else {
                            return false;
                        };
                        if let BrowserView::Shown(old) = view
                            && frame.picture.is_none()
                            && (old.id, old.shot) == (frame.id, frame.shot)
                        {
                            frame.picture = old.picture.take();
                        }
                        *view = BrowserView::Shown(Box::new(frame));
                        true
                    });
                }
                Ok(None) => {
                    seen = BrowserFrame::default();
                    set(&BrowserView::Closed);
                    pause();
                }
                Err(_) => break,
            }
        }
        if !stop() {
            set(&BrowserView::Connecting);
            pause();
        }
    }
}

/// Does what the user does with `page`, one thing after the other, until the watch ends.
fn carry_out(dir: PathBuf, page: String, doing: Receiver<Doing>, tx: Sender<Msg>) {
    let mut link: Option<BrowserLink> = None;
    let mut act = |page_id: u64, act: &BrowserAct| -> Reply {
        let lost = |e: io::Error| GatewayError::Failed(format!("the session does not answer: {e}"));
        let open = match link.take() {
            Some(open) => open,
            None => BrowserLink::connect(&dir).map_err(lost)?,
        };
        let open = link.insert(open);
        match open.act(&page, page_id, act) {
            Ok(done) => done.map(Answer::Browser).map_err(GatewayError::Failed),
            Err(e) => {
                link = None;
                Err(lost(e))
            }
        }
    };
    while let Ok(d) = doing.recv() {
        let reply = act(d.page, &d.act);
        let fin = Fin::Query {
            conn: d.conn,
            id: d.id,
            reply,
        };
        if tx.send(Msg::Fin(Box::new(fin))).is_err() {
            return;
        }
    }
}

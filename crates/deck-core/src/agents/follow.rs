//! Following a changing set of transcripts on a thread of its own: what the dashboard's Activity
//! and Timeline tabs share. A [`Feed`] reads the files, [`Follower`] polls it and publishes.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::status::lock;

pub trait Feed: Default + Send + 'static {
    /// What the readers get.
    type View: Default + PartialEq + Send + Sync + 'static;
    const THREAD: &'static str;
    const POLL: Duration = Duration::from_millis(500);
    /// Follow exactly these `(id, transcript)`; `true` when the set changed.
    fn follow(&mut self, agents: Vec<(String, PathBuf)>) -> bool;
    /// Reads whatever was appended; `true` when something changed. Gives up between two pieces
    /// of a file once `stop` is set: nobody looks at the result then.
    fn refresh(&mut self, stop: &AtomicBool) -> io::Result<bool>;
    fn view(&self) -> Self::View;
}

struct Orders {
    agents: Vec<(String, PathBuf)>,
    /// `agents` was replaced since the thread last looked.
    replaced: bool,
}

struct Shared<V> {
    latest: Mutex<Arc<V>>,
    /// 0 until the followed transcripts were read once.
    revision: AtomicU64,
    /// Held while `on_update` runs and while `stop` is set, so no update follows a drop.
    orders: Mutex<Orders>,
    stop: AtomicBool,
    wake: Condvar,
}

/// Follows a set of transcripts every 500 ms. `set_agents` replaces the set. Drop returns at
/// once, whatever the thread is reading; it ends by itself without another update. Does no work
/// when no agents are set.
pub struct Follower<F: Feed> {
    shared: Arc<Shared<F::View>>,
}

impl<F: Feed> Follower<F> {
    pub fn spawn(agents: Vec<(String, PathBuf)>, on_update: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            latest: Mutex::default(),
            revision: AtomicU64::new(0),
            orders: Mutex::new(Orders {
                agents,
                replaced: false,
            }),
            stop: AtomicBool::new(false),
            wake: Condvar::new(),
        });
        let worker = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name(F::THREAD.into())
            .spawn(move || run::<F>(&worker, &on_update));
        if let Err(e) = spawned {
            log::error!("cannot spawn the {} thread: {e}", F::THREAD);
        }
        Follower { shared }
    }

    /// Replaces the followed `(id, transcript)` set.
    pub fn set_agents(&self, agents: Vec<(String, PathBuf)>) {
        *lock(&self.shared.orders) = Orders {
            agents,
            replaced: true,
        };
        self.shared.wake.notify_all();
    }

    pub fn latest(&self) -> Arc<F::View> {
        lock(&self.shared.latest).clone()
    }

    /// 0 until everything was read once, then bumps on every change.
    pub fn revision(&self) -> u64 {
        self.shared.revision.load(Ordering::Acquire)
    }
}

impl<F: Feed> Drop for Follower<F> {
    fn drop(&mut self) {
        // Seen by a long read right away, whoever holds the lock.
        self.shared.stop.store(true, Ordering::Release);
        drop(lock(&self.shared.orders));
        self.shared.wake.notify_all();
    }
}

fn run<F: Feed>(shared: &Shared<F::View>, on_update: &dyn Fn()) {
    let stopped = || shared.stop.load(Ordering::Acquire);
    let mut feed = F::default();
    let mut warned = false;
    let mut first = true;
    loop {
        let agents = {
            let mut orders = lock(&shared.orders);
            orders.replaced = false;
            orders.agents.clone()
        };
        let replaced = feed.follow(agents);
        let read = feed.refresh(&shared.stop);
        if stopped() {
            return;
        }
        match read {
            Ok(read) => {
                warned = false;
                if read || replaced || first {
                    let view = feed.view();
                    let orders = lock(&shared.orders);
                    if stopped() {
                        return;
                    }
                    let mut latest = lock(&shared.latest);
                    if first || **latest != view {
                        *latest = Arc::new(view);
                        shared.revision.fetch_add(1, Ordering::Release);
                        drop(latest);
                        on_update();
                    }
                    drop(orders);
                    first = false;
                }
            }
            Err(e) => {
                if !warned {
                    log::debug!("agents: cannot read followed transcripts: {e}");
                    warned = true;
                }
            }
        }
        let mut orders = lock(&shared.orders);
        let deadline = Instant::now() + F::POLL;
        while !stopped() && !orders.replaced {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            orders = shared
                .wake
                .wait_timeout(orders, left)
                .map_or_else(|e| e.into_inner().0, |(g, _)| g);
        }
        if stopped() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender, channel};

    const PATIENCE: Duration = Duration::from_secs(20);

    /// A read of the agent of this name: tells the test that it began, and waits for its word.
    type Gate = (String, Sender<()>, Receiver<()>);
    static READS: Mutex<Vec<Gate>> = Mutex::new(Vec::new());

    /// Reads only when the test lets it, and never looks again by itself.
    #[derive(Default)]
    struct Slow(Vec<String>);

    impl Feed for Slow {
        type View = Vec<String>;
        const THREAD: &'static str = "test-slow";
        const POLL: Duration = Duration::from_secs(3600);

        fn follow(&mut self, agents: Vec<(String, PathBuf)>) -> bool {
            self.0 = agents.into_iter().map(|(id, _)| id).collect();
            true
        }

        fn refresh(&mut self, _: &AtomicBool) -> io::Result<bool> {
            let at = |r: &[Gate]| r.iter().position(|(id, ..)| self.0.contains(id));
            let gate = {
                let mut reads = lock(&READS);
                at(&reads).map(|i| reads.remove(i))
            };
            if let Some((_, begun, go)) = gate {
                let _ = begun.send(());
                let _ = go.recv_timeout(PATIENCE);
            }
            Ok(false)
        }

        fn view(&self) -> Vec<String> {
            self.0.clone()
        }
    }

    fn agents(id: &str) -> Vec<(String, PathBuf)> {
        vec![(id.to_owned(), PathBuf::new())]
    }

    #[test]
    fn a_drop_does_not_wait_for_a_long_read_and_nothing_is_reported_after_it() {
        let (begun, reading) = channel();
        let (go, gate) = channel();
        lock(&READS).push(("long".to_owned(), begun, gate));
        let (report, reports) = channel();
        let follower = Follower::<Slow>::spawn(agents("long"), move || {
            let _ = report.send(());
        });
        reading.recv_timeout(PATIENCE).expect("the read began");
        // Would hang until the gate opens if it waited for the thread.
        let before = Instant::now();
        drop(follower);
        assert!(before.elapsed() < PATIENCE / 2);
        go.send(()).unwrap();
        // The thread ends and lets go of the reporter without having used it.
        assert_eq!(
            reports.recv_timeout(PATIENCE),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn a_new_set_is_read_at_once_and_an_empty_first_view_counts_as_read() {
        let (report, reports) = channel();
        let follower = Follower::<Slow>::spawn(Vec::new(), move || {
            let _ = report.send(());
        });
        reports.recv_timeout(PATIENCE).expect("the first read");
        assert_eq!(follower.revision(), 1);
        assert!(follower.latest().is_empty());
        follower.set_agents(agents("next"));
        reports
            .recv_timeout(PATIENCE)
            .expect("the next read does not wait for the next poll");
        assert_eq!(*follower.latest(), ["next"]);
    }
}

//! Linux: idle input from the compositor (`ext_idle_notifier_v1`), else from GNOME's idle
//! monitor, else from the X server; the lock screen from the session bus.

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_lite::StreamExt as _;
use wayland_client::globals::{BindError, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use x11rb::connection::Connection as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use zbus::message::Type;
use zbus::{MatchRule, MessageStream};

use super::{Input, Shared, THRESHOLD, spawn};
use crate::gateway::login_env;

/// A login that ended, or none yet: looked for again after this long.
const RETRY: Duration = Duration::from_secs(15);
const METHOD_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn start(shared: &Arc<Shared>) {
    let input = shared.clone();
    spawn("input", move || {
        loop {
            watch_input(&input);
            input.input(Input::Unknown);
            std::thread::sleep(RETRY);
        }
    });
    let lock = shared.clone();
    spawn("lock", move || {
        loop {
            if let Err(e) = zbus::block_on(watch_lock(&lock)) {
                log::debug!("cannot watch the lock screen: {e}");
            }
            lock.locked(false);
            std::thread::sleep(RETRY);
        }
    });
}

/// Follows the current graphical login's input until it ends.
fn watch_input(shared: &Arc<Shared>) {
    // The gateway outlives logins: never its own, possibly older, environment.
    let login = login_env::current_login();
    let var = |key: &str| {
        login
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    if let Some(display) = var("WAYLAND_DISPLAY") {
        match wayland(display, THRESHOLD, shared) {
            Ok(()) => {}
            Err(Wayland::NoNotifier) => gnome(shared),
            Err(Wayland::Failed(e)) => log::debug!("cannot watch the input on {display}: {e}"),
        }
    } else if let Some(display) = var("DISPLAY") {
        x11(display, shared);
    }
}

#[derive(Debug)]
enum Wayland {
    /// The compositor cannot say when the input is still.
    NoNotifier,
    Failed(String),
}

struct Watch(Arc<Shared>, Duration);

impl Dispatch<ExtIdleNotificationV1, ()> for Watch {
    fn event(
        state: &mut Watch,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Watch>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.0.idle_for(state.1),
            ext_idle_notification_v1::Event::Resumed => state.0.input(Input::Active),
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Watch {
    fn event(
        _: &mut Watch,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Watch>,
    ) {
    }
}

delegate_noop!(Watch: ExtIdleNotifierV1);
delegate_noop!(Watch: ignore wl_seat::WlSeat);

/// Follows the compositor of `display` until its connection ends (`Ok`: it did after a while).
fn wayland(display: &str, threshold: Duration, shared: &Arc<Shared>) -> Result<(), Wayland> {
    let failed = |e: &dyn std::fmt::Display| Wayland::Failed(e.to_string());
    // An absolute `WAYLAND_DISPLAY` replaces the whole path.
    let path = std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(PathBuf::new, PathBuf::from)
        .join(display);
    let socket = UnixStream::connect(&path).map_err(|e| failed(&e))?;
    let conn = Connection::from_socket(socket).map_err(|e| failed(&e))?;
    let (globals, mut queue) = registry_queue_init::<Watch>(&conn).map_err(|e| failed(&e))?;
    let handle = queue.handle();
    let notifier: ExtIdleNotifierV1 = match globals.bind(&handle, 1..=2, ()) {
        Ok(n) => n,
        Err(BindError::NotPresent) => return Err(Wayland::NoNotifier),
        Err(e) => return Err(failed(&e)),
    };
    let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=1, ()).map_err(|e| failed(&e))?;
    let ms = u32::try_from(threshold.as_millis()).unwrap_or(u32::MAX);
    // Version 1 counts a playing video as presence; version 2 can ask for the input alone.
    if wayland_client::Proxy::version(&notifier) >= 2 {
        notifier.get_input_idle_notification(ms, &seat, &handle, ());
    } else {
        notifier.get_idle_notification(ms, &seat, &handle, ());
    }
    let mut watch = Watch(shared.clone(), threshold);
    queue.roundtrip(&mut watch).map_err(|e| failed(&e))?;
    shared.input(Input::Active);
    while queue.blocking_dispatch(&mut watch).is_ok() {}
    Ok(())
}

fn bus() -> zbus::Result<zbus::Connection> {
    zbus::block_on(async {
        zbus::connection::Builder::session()?
            .method_timeout(METHOD_TIMEOUT)
            .build()
            .await
    })
}

fn gnome(shared: &Shared) {
    const IFACE: &str = "org.gnome.Mutter.IdleMonitor";
    let Ok(conn) = bus() else {
        return;
    };
    shared.follow(|| {
        let reply = zbus::block_on(conn.call_method(
            Some(IFACE),
            "/org/gnome/Mutter/IdleMonitor/Core",
            Some(IFACE),
            "GetIdletime",
            &(),
        ))
        .ok()?;
        let ms: u64 = reply.body().deserialize().ok()?;
        Some(Duration::from_millis(ms))
    });
}

fn x11(display: &str, shared: &Shared) {
    let Ok((conn, screen)) = x11rb::connect(Some(display)) else {
        return;
    };
    let Some(root) = conn.setup().roots.get(screen).map(|s| s.root) else {
        return;
    };
    shared.follow(|| {
        let info = conn.screensaver_query_info(root).ok()?.reply().ok()?;
        Some(Duration::from_millis(info.ms_since_user_input.into()))
    });
}

/// The lock screens' interfaces: KDE and most others implement the first, GNOME the second.
const LOCKS: [(&str, &str); 2] = [
    (
        "org.freedesktop.ScreenSaver",
        "/org/freedesktop/ScreenSaver",
    ),
    ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
];

async fn watch_lock(shared: &Shared) -> zbus::Result<()> {
    let conn = zbus::connection::Builder::session()?
        .method_timeout(METHOD_TIMEOUT)
        .build()
        .await?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .member("ActiveChanged")?
        .build();
    let mut signals = MessageStream::for_match_rule(rule, &conn, None).await?;
    for (service, path) in LOCKS {
        let Ok(reply) = conn
            .call_method(Some(service), path, Some(service), "GetActive", &())
            .await
        else {
            continue;
        };
        if reply.body().deserialize::<bool>().unwrap_or(false) {
            shared.locked(true);
        }
    }
    while let Some(message) = signals.next().await {
        let message = message?;
        let from_lock = message
            .header()
            .interface()
            .is_some_and(|i| LOCKS.iter().any(|(service, _)| i.as_str() == *service));
        if from_lock && let Ok(active) = message.body().deserialize::<bool>() {
            log::debug!(
                "the screen is {}",
                if active { "locked" } else { "unlocked" }
            );
            shared.locked(active);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::gateway::presence::State;

    /// Reads this desktop's real compositor (a passive client, no input is made or read):
    /// `cargo test -p deck-service --lib presence -- --ignored --nocapture`, then leave the
    /// keyboard alone for two seconds.
    #[test]
    #[ignore = "needs a Wayland login"]
    fn the_running_compositor_reports_still_input() {
        let shared = Shared::new(Arc::new(|| {}));
        let display = std::env::var("WAYLAND_DISPLAY").unwrap();
        let watched = shared.clone();
        std::thread::spawn(move || wayland(&display, Duration::from_secs(2), &watched));
        let started = Instant::now();
        let mut last = State::Unknown;
        while started.elapsed() < Duration::from_secs(20) {
            let state = shared.state();
            if state != last {
                println!("{:?} {state:?}", started.elapsed());
                last = state;
                if matches!(state, State::Away { .. }) {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("no idle report: {last:?}");
    }
}

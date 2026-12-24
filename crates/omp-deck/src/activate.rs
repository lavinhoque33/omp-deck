//! Opening a session link: this start of the app only tells the gateway which session to show and
//! exits, without a window of its own. The gateway passes it to the window that is open or starts
//! one.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use deck_service::gateway::Profile;
use deck_service::gateway::client::{GatewayClient, GatewayOptions, Link};
use deck_service::gateway::protocol::{Mutation, Role};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(25);

/// Has the session with this id shown.
pub fn open_session(session: String, profile: Profile) -> anyhow::Result<()> {
    let token = std::env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .filter(|t| (1..=256).contains(&t.len()));
    // Not a window: as one, the gateway would hand the session to this process.
    let mut options = GatewayOptions::new(profile, Role::Cli, Arc::new(|| {}));
    options.autostart = true;
    let client = GatewayClient::start(options);
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match client.link() {
            Link::Up(_) => break,
            Link::Refused(r) => bail!("the gateway refused this client: {r}"),
            Link::Maintenance(_) => bail!("OmpDeck is being updated or removed"),
            Link::Connecting | Link::Down { .. } => {}
        }
        if Instant::now() >= deadline {
            bail!("could not reach the OmpDeck gateway");
        }
        std::thread::sleep(POLL);
    }
    let sent = client.mutate(Mutation::OpenSessionLink { session, token });
    let deadline = Instant::now() + ACCEPT_TIMEOUT;
    loop {
        if let Some(r) = sent.accepted.try_take() {
            r.map_err(|e| anyhow!("{e}"))?;
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("the gateway did not answer");
        }
        std::thread::sleep(POLL);
    }
}

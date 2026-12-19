//! Output-driven wakeups for terminal drivers.

use std::sync::Arc;
use std::time::Duration;

/// Request a poll now (`Duration::ZERO`) or no later than the given delay. The driver
/// owns its timer; the callback must not block the terminal's output thread.
pub type Wake = Arc<dyn Fn(Duration) + Send + Sync>;

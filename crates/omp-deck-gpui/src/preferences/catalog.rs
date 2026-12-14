//! The searchable table of every preference the native panel draws, in nav order. Rows share
//! their title and explanation between the section view and the search results.

use deck_core::config::{AgentTools, AppConfig, MemoryProfile};
use desktop::PreferencePage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Section {
    General,
    Appearance,
    Notifications,
    AgentTools,
    Memory,
    Mobile,
    Updates,
    FullSettings,
}

impl Section {
    pub(super) const ALL: [Section; 8] = [
        Section::General,
        Section::Appearance,
        Section::Notifications,
        Section::AgentTools,
        Section::Memory,
        Section::Mobile,
        Section::Updates,
        Section::FullSettings,
    ];

    pub(super) fn title(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Appearance => "Appearance",
            Section::Notifications => "Notifications",
            Section::AgentTools => "Agent tools",
            Section::Memory => "Device memory",
            Section::Mobile => "Mobile access",
            Section::Updates => "Updates",
            Section::FullSettings => "Full settings",
        }
    }

    pub(super) fn blurb(self) -> &'static str {
        match self {
            Section::General => "Where sessions run and how the window behaves",
            Section::Appearance => "Theme, style, fonts, scale and density of this app",
            Section::Notifications => "What the bell and desktop pop-ups tell you about sessions",
            Section::AgentTools => {
                "What agents of OmpDeck's sessions can call, and what OmpDeck does around their work"
            }
            Section::Memory => "How much memory this device spends on idle sessions and agents",
            Section::Mobile => "Keep the gateway running so the phone app reaches your sessions",
            Section::Updates => "Keep OmpDeck and omp up to date",
            Section::FullSettings => "Health, backups, project sync, agents and omp configuration",
        }
    }

    /// Lucide glyph of the nav entry.
    pub(super) fn glyph(self) -> &'static str {
        match self {
            Section::General => "\u{e29a}",
            Section::Appearance => "\u{e1dd}",
            Section::Notifications => "\u{e059}",
            Section::AgentTools => "\u{e425}",
            Section::Memory => "\u{e0a9}",
            Section::Mobile => "\u{e088}",
            Section::Updates => "\u{e07b}",
            Section::FullSettings => "\u{e154}",
        }
    }
}

/// A row that only names a page of the full settings workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Link {
    Pairing,
    UpdateDetails,
    Health,
    Backup,
    Sync,
    Agents,
    Plugins,
    Advisor,
    OmpSettings,
}

impl Link {
    pub(super) fn page(self) -> PreferencePage {
        match self {
            Link::Pairing => PreferencePage::General,
            Link::UpdateDetails => PreferencePage::Updates,
            Link::Health => PreferencePage::Health,
            Link::Backup => PreferencePage::Backup,
            Link::Sync => PreferencePage::Sync,
            Link::Agents => PreferencePage::Agents,
            Link::Plugins => PreferencePage::Plugins,
            Link::Advisor => PreferencePage::Advisor,
            Link::OmpSettings => PreferencePage::OmpSettings,
        }
    }

    pub(super) fn target(self) -> &'static str {
        match self {
            Link::Pairing => "Full settings · General",
            Link::UpdateDetails => "Full settings · Updates",
            Link::Health => "Full settings · Health",
            Link::Backup => "Full settings · Backup",
            Link::Sync => "Full settings · Sync",
            Link::Agents => "Full settings · Agents",
            Link::Plugins => "Full settings · Plugins",
            Link::Advisor => "Full settings · Advisor",
            Link::OmpSettings => "Full settings · omp",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Id {
    SessionView,
    SessionBackend,
    NativeDecorations,
    Theme,
    AppScale,
    TerminalFont,
    UiFont,
    Density,
    SeparatedPanels,
    NotifyTurnFinished,
    NotifyAttention,
    NotifyExited,
    NotifyAgentMessages,
    NotifyWhileViewing,
    NotifyDesktop,
    NotifyOnlyUnfocused,
    NotifySound,
    NotifyTest,
    /// Index into [`TOOLS`].
    Tool(usize),
    FollowWorktree,
    Checkpoints,
    MemoryProfile,
    MemoryInheritParking,
    MemoryAgentIdle,
    MemoryAgentCap,
    MemoryDetached,
    MemoryCache,
    MemoryTrim,
    MemoryPressure,
    MemoryFacts,
    GatewayAllow,
    GatewayLifetime,
    CheckApp,
    AppVersion,
    CheckOmp,
    OmpVersion,
    Link(Link),
}

pub(super) struct Item {
    pub(super) id: Id,
    pub(super) section: Section,
    pub(super) group: &'static str,
    pub(super) title: &'static str,
    pub(super) detail: &'static str,
    /// Extra words the search also matches.
    pub(super) keys: &'static str,
}

impl Id {
    /// The control needs the whole row width, under the text.
    pub(super) fn stacked(self) -> bool {
        matches!(self, Id::Theme | Id::UiFont | Id::MemoryFacts)
    }
}

/// An agent-facing tool: the name the agent calls it by, and how its toggle reads and writes the
/// group.
pub(super) struct Tool {
    pub(super) name: &'static str,
    pub(super) get: fn(&AgentTools) -> bool,
    pub(super) set: fn(&mut AgentTools, bool),
}

macro_rules! tool {
    ($name:literal, $field:ident) => {
        Tool {
            name: concat!("ompdeck_", $name),
            get: |t| t.$field,
            set: |t, v| t.$field = v,
        }
    };
}

pub(super) static TOOLS: &[Tool] = &[
    tool!("open_session", open_session),
    tool!("notify", notify),
    tool!("show_changes", show_changes),
    tool!("request_review", request_review),
    tool!("sessions", sessions),
    tool!("send_prompt", send_prompt),
    tool!("wait_session", wait_session),
    tool!("answer_question", answer_question),
    tool!("finish_worktree", finish_worktree),
    tool!("report", report),
    tool!("fan_out", fan_out),
    tool!("child_changes", child_changes),
    tool!("watch_session", watch_session),
    tool!("message_session", message_session),
];

/// The tool the guessed-worktree row hangs off.
pub(super) const FOLLOW_TOOL: &str = "ompdeck_follow_worktree";

macro_rules! item {
    ($id:expr, $section:ident, $group:literal, $title:literal, $detail:literal) => {
        item!($id, $section, $group, $title, $detail, "")
    };
    ($id:expr, $section:ident, $group:literal, $title:literal, $detail:literal, $keys:literal) => {
        Item {
            id: $id,
            section: Section::$section,
            group: $group,
            title: $title,
            detail: $detail,
            keys: $keys,
        }
    };
}

pub(super) static ITEMS: &[Item] = &[
    item!(
        Id::SessionView,
        General,
        "Sessions",
        "Open sessions in",
        "Chat view runs sessions on the OmpDeck session host; Terminal shows omp's own screen.",
        "chat terminal tsp view"
    ),
    item!(
        Id::SessionBackend,
        General,
        "Sessions",
        "Session backend",
        "Where new sessions run. Running sessions keep their backend.",
        "tmux host auto"
    ),
    item!(
        Id::NativeDecorations,
        General,
        "Window",
        "Native title bar",
        "Use the window manager's frame instead of OmpDeck's own. Applies after restarting OmpDeck.",
        "decorations window frame"
    ),
    item!(
        Id::Theme,
        Appearance,
        "Colors",
        "Theme",
        "Applies to the workspace, chat and terminal. AMOLED themes use a true-black canvas.",
        "carbon ultraviolet blueprint copper porcelain amoled dark light mode style colors palette"
    ),
    item!(
        Id::AppScale,
        Appearance,
        "Fonts and scale",
        "App font size",
        "Scales the whole app: menus, tabs, sidebar and dialogs. The terminal has its own size.",
        "zoom scale ui size percent"
    ),
    item!(
        Id::TerminalFont,
        Appearance,
        "Fonts and scale",
        "Terminal font size",
        "Size of the terminal grid, independent of the app scale.",
        "font size terminal points"
    ),
    item!(
        Id::UiFont,
        Appearance,
        "Fonts and scale",
        "UI font",
        "Menus, tabs, sidebar and dialogs (not the terminal).",
        "typeface family"
    ),
    item!(
        Id::Density,
        Appearance,
        "Layout",
        "Density",
        "Spacing of the sidebar, tabs, menus and lists.",
        "compact comfortable spacing"
    ),
    item!(
        Id::SeparatedPanels,
        Appearance,
        "Layout",
        "Separated panels",
        "Sidebar and main area as separate rounded, bordered panels. Graphite Islands and Two-Tone Frame keep their own layout.",
        "islands rounded"
    ),
    item!(
        Id::NotifyTurnFinished,
        Notifications,
        "Notify me about",
        "A turn finished",
        "…or stopped with an error (after working for at least 3 seconds).",
        "done idle"
    ),
    item!(
        Id::NotifyAttention,
        Notifications,
        "Notify me about",
        "Needs attention",
        "omp asks a question or waits for an approval.",
        "question approval dialog"
    ),
    item!(
        Id::NotifyExited,
        Notifications,
        "Notify me about",
        "Session ended",
        "The omp process of a tab exited.",
        "process exit"
    ),
    item!(
        Id::NotifyAgentMessages,
        Notifications,
        "Notify me about",
        "Agent messages",
        "A session's agent tells you something with its OmpDeck notify tool.",
        "ompdeck_notify"
    ),
    item!(
        Id::NotifyWhileViewing,
        Notifications,
        "Bell",
        "Also when I'm looking at the tab",
        "Adds the bell entry for the tab in view in a focused window. Its desktop pop-up follows \"Only when OmpDeck is not focused\".",
        "bell focused inbox"
    ),
    item!(
        Id::NotifyDesktop,
        Notifications,
        "Desktop pop-ups",
        "Show desktop pop-ups",
        "Besides the bell, tell me even while OmpDeck is in the background.",
        "toast popup"
    ),
    item!(
        Id::NotifyOnlyUnfocused,
        Notifications,
        "Desktop pop-ups",
        "Only when OmpDeck is not focused",
        "Off: tabs also pop up while the window has focus, including the tab you are looking at.",
        "focus background"
    ),
    item!(
        Id::NotifySound,
        Notifications,
        "Desktop pop-ups",
        "Play a sound",
        "Asks the notification server for a sound from your sound theme (Linux).",
        "audio"
    ),
    item!(
        Id::NotifyTest,
        Notifications,
        "Desktop pop-ups",
        "Test notification",
        "Clicking the notification brings the tab to the front.",
        "send"
    ),
    item!(
        Id::Tool(0),
        AgentTools,
        "Tools",
        "Open sessions",
        "Lets the agent start a parallel omp session in a new tab or split, optionally with a prompt.",
        "ompdeck_open_session"
    ),
    item!(
        Id::Tool(1),
        AgentTools,
        "Tools",
        "Notifications",
        "Lets the agent post a message to the bell (and a desktop pop-up) when it needs you.",
        "ompdeck_notify"
    ),
    item!(
        Id::Tool(2),
        AgentTools,
        "Tools",
        "Show changes",
        "Lets the agent open the Changes panel on its session, optionally at one file.",
        "ompdeck_show_changes diff"
    ),
    item!(
        Id::Tool(3),
        AgentTools,
        "Tools",
        "Request review",
        "Lets the agent ask you to review its changes in the Changes panel and wait for your comments.",
        "ompdeck_request_review"
    ),
    item!(
        Id::Tool(4),
        AgentTools,
        "Tools",
        "List sessions",
        "Lets the agent see the open sessions: title, folder, status, model, last reply and the short ref other tools take.",
        "ompdeck_sessions"
    ),
    item!(
        Id::Tool(5),
        AgentTools,
        "Tools",
        "Send prompts to sessions it opened",
        "Lets the agent send follow-up prompts to parallel sessions it started.",
        "ompdeck_send_prompt"
    ),
    item!(
        Id::Tool(6),
        AgentTools,
        "Tools",
        "Wait for a session's reply",
        "Lets the agent wait for a parallel session's turn and read its final reply.",
        "ompdeck_wait_session"
    ),
    item!(
        Id::Tool(7),
        AgentTools,
        "Tools",
        "Answer questions of sessions it opened",
        "Lets the agent answer questions and approve-once/deny prompts of sessions it opened, when you ask it to.",
        "ompdeck_answer_question approval"
    ),
    item!(
        Id::Tool(8),
        AgentTools,
        "Tools",
        "Finish worktrees of sessions it opened",
        "Lets the agent ask a session it opened in a worktree to commit and merge, then remove the worktree.",
        "ompdeck_finish_worktree merge"
    ),
    item!(
        Id::Tool(9),
        AgentTools,
        "Tools",
        "Sessions it opened can report back",
        "Lets sessions opened by the agent send it progress, blocked or done reports.",
        "ompdeck_report"
    ),
    item!(
        Id::Tool(10),
        AgentTools,
        "Tools",
        "Let agents fan out parallel sessions",
        "Lets the agent start up to 8 parallel sessions at once (each in its own worktree by default) and collect their results. Agents → Orchestration shows the plan.",
        "ompdeck_fan_out orchestration"
    ),
    item!(
        Id::Tool(11),
        AgentTools,
        "Tools",
        "Inspect changes of sessions it opened",
        "Lets the agent read which files a session it opened changed in its worktree, which of them other sessions change too and which likely conflict on merge; read-only.",
        "ompdeck_child_changes conflict"
    ),
    item!(
        Id::Tool(12),
        AgentTools,
        "Tools",
        "Let agents watch any session",
        "Lets the agent wait for any session's turn to end and read its reply; read-only, it never types into or changes that session.",
        "ompdeck_watch_session"
    ),
    item!(
        Id::Tool(13),
        AgentTools,
        "Tools",
        "Let sessions message each other",
        "Lets one session's agent start turns in another by sending it a message (never touches its composer). Off also keeps OmpDeck's sessions out of omp's own messaging between omp instances (task.crossInstance).",
        "ompdeck_message_session irc peer"
    ),
    item!(
        Id::FollowWorktree,
        AgentTools,
        "Worktree",
        "Let agents choose which worktree the git chip shows",
        "The agent names the worktree it works in; the git chip and Changes panel show it. Display only: the session stays in its folder. Also guesses it from the agent's \"cd <dir> && …\" commands.",
        "ompdeck_follow_worktree git chip"
    ),
    item!(
        Id::Checkpoints,
        AgentTools,
        "Checkpoints",
        "Checkpoint the repo before agent edits",
        "Snapshot the working tree before each turn's first edit, so the Changes panel can roll back to it.",
        "rollback snapshot"
    ),
    item!(
        Id::MemoryProfile,
        Memory,
        "Memory management",
        "Profile",
        "How OmpDeck parks idle subagents and detached sessions on this device.",
        "ram performance balanced saver custom inherit"
    ),
    item!(
        Id::MemoryInheritParking,
        Memory,
        "Memory management",
        "Park idle detached sessions",
        "Park idle saved sessions that stay detached; any doing live work are skipped.",
        "parking inherit"
    ),
    item!(
        Id::MemoryAgentIdle,
        Memory,
        "Custom limits",
        "Idle subagent timer",
        "Park after this much idle time. Off: no timer.",
        "subagent idle seconds"
    ),
    item!(
        Id::MemoryAgentCap,
        Memory,
        "Custom limits",
        "Idle agent target",
        "omp skips active agents and pending messages. Bursts can exceed this until the timer fires. Off: unlimited.",
        "subagent count"
    ),
    item!(
        Id::MemoryDetached,
        Memory,
        "Custom limits",
        "Park detached sessions",
        "Park an idle session detached this long. Parking ends its process; reopening restores the conversation. Off: never.",
        "detached park"
    ),
    item!(
        Id::MemoryCache,
        Memory,
        "Custom limits",
        "Release hidden chat caches",
        "Free the layout caches of chats off screen this long.",
        "cache chat"
    ),
    item!(
        Id::MemoryTrim,
        Memory,
        "Custom limits",
        "Trim idle omp runtime",
        "After this much quiet time, omp frees unused memory and compiled code; its next turn starts slightly slower. Off: never.",
        "trim gc"
    ),
    item!(
        Id::MemoryPressure,
        Memory,
        "Custom limits",
        "Tighten under low memory",
        "Only shorten enabled limits when available RAM is low.",
        "pressure"
    ),
    item!(
        Id::MemoryFacts,
        Memory,
        "What applies now",
        "Effective limits",
        "What the profile does at the moment, including tightening under low memory.",
        "summary ram"
    ),
    item!(
        Id::GatewayAllow,
        Mobile,
        "Gateway",
        "Allow mobile access",
        "Keep the OmpDeck gateway running so sessions stay reachable without this window.",
        "phone android relay"
    ),
    item!(
        Id::GatewayLifetime,
        Mobile,
        "Gateway",
        "Gateway lifetime",
        "Always on survives logins and crashes; While open stops with the last window.",
        "background daemon always on supervised"
    ),
    item!(
        Id::Link(Link::Pairing),
        Mobile,
        "Phone",
        "Pairing and devices",
        "Pair a phone, scan the QR code, see and revoke paired devices, and manage the relay.",
        "qr pair relay devices"
    ),
    item!(
        Id::CheckApp,
        Updates,
        "OmpDeck",
        "Check for OmpDeck updates automatically",
        "Looks for a new release at startup and every 6 hours. Nothing is installed until you choose to.",
        "release self update"
    ),
    item!(
        Id::AppVersion,
        Updates,
        "OmpDeck",
        "OmpDeck version",
        "",
        "install restart check now"
    ),
    item!(
        Id::CheckOmp,
        Updates,
        "omp",
        "Check for omp updates automatically",
        "Runs `omp update --check` at startup and every 6 hours.",
        "omp update check"
    ),
    item!(
        Id::OmpVersion,
        Updates,
        "omp",
        "omp version",
        "",
        "check now"
    ),
    item!(
        Id::Link(Link::UpdateDetails),
        Updates,
        "More",
        "Update details and relay",
        "Install progress, the manual install command and the relay's version.",
        "relay manual"
    ),
    item!(
        Id::Link(Link::Health),
        FullSettings,
        "Opens in the full settings",
        "Health",
        "Version compatibility, session controls and mobile connectivity checks.",
        "compatibility diagnose"
    ),
    item!(
        Id::Link(Link::Backup),
        FullSettings,
        "Opens in the full settings",
        "Backup",
        "Back up your omp configuration to Google Drive or your own server, with a schedule.",
        "google drive server restore"
    ),
    item!(
        Id::Link(Link::Sync),
        FullSettings,
        "Opens in the full settings",
        "Project sync",
        "Keep project folders on your backup destination.",
        "projects folders"
    ),
    item!(
        Id::Link(Link::Agents),
        FullSettings,
        "Opens in the full settings",
        "Agents",
        "Create and edit the custom agents of your user folder and projects.",
        "subagents definitions"
    ),
    item!(
        Id::Link(Link::Plugins),
        FullSettings,
        "Opens in the full settings",
        "Plugins",
        "The plugins omp reports as installed, their features and configuration.",
        "installed extensions"
    ),
    item!(
        Id::Link(Link::Advisor),
        FullSettings,
        "Opens in the full settings",
        "Advisor",
        "Configure the watchdog file of an advisor session.",
        "watchdog"
    ),
    item!(
        Id::Link(Link::OmpSettings),
        FullSettings,
        "Opens in the full settings",
        "omp settings",
        "omp's own settings catalog (model, interaction, context, tools, providers and more).",
        "catalog model provider interaction"
    ),
];

/// Whether `id` applies with the current settings (rows of another memory profile or of a
/// switched-off gateway are hidden, like the legacy page does).
pub(super) fn applies(id: Id, cfg: &AppConfig, gateway_on: bool) -> bool {
    match id {
        Id::MemoryInheritParking => cfg.memory.profile == MemoryProfile::Inherit,
        Id::MemoryAgentIdle
        | Id::MemoryAgentCap
        | Id::MemoryDetached
        | Id::MemoryCache
        | Id::MemoryTrim
        | Id::MemoryPressure => cfg.memory.profile == MemoryProfile::Custom,
        Id::GatewayLifetime => gateway_on,
        Id::NotifySound => cfg!(target_os = "linux"),
        _ => true,
    }
}

/// `hay` contains the lowercase, non-empty `needle`, ignoring ASCII case.
fn contains_fold(hay: &str, needle: &str) -> bool {
    let n = needle.as_bytes();
    hay.as_bytes()
        .windows(n.len())
        .any(|w| w.eq_ignore_ascii_case(n))
}

impl Item {
    /// Every whitespace-separated term occurs in the title, explanation, group, section or
    /// keywords (`terms` are lowercase).
    pub(super) fn matches(&self, terms: &[&str]) -> bool {
        terms.iter().all(|t| {
            contains_fold(self.title, t)
                || contains_fold(self.detail, t)
                || contains_fold(self.group, t)
                || contains_fold(self.section.title(), t)
                || contains_fold(self.keys, t)
        })
    }
}

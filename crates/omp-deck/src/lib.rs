//! OmpDeck: desktop wrapper for the omp coding-agent TUI.

mod activate;
mod advisor_page;
mod agent_config;
mod agent_ctl;
mod agent_manage;
mod agent_model;
mod agent_output;
mod agent_popup;
mod app;
mod app_update;
mod backup_chip;
mod backup_view;
mod badge;
mod changes_view;
mod chat_view;
pub use crate::{
    app::native_host::{inventory, trails},
    changes_view::{
        ChangesAction, Commits, Compare, DiffModel, DiffPane, FileKey, LoadState as ChangesLoad,
        Row as DiffModelRow, RowKind, Section, ShownDiff, ViewState as ChangesView,
        letter as change_letter,
    },
    checkpoints_view::Preview as CheckpointPreview,
    review::{About, Loc, Place, Saved},
};
pub use app::browser::BrowserPanel;
pub use app::files;
pub use app::native_host::fleet;
pub use app::native_host::usage;
pub use app::native_host::{DestinationField, SaveSlot};
pub use app::native_host::{advanced, backups, extensions};
pub use app::phone;
pub use app::shell::{ShellPanel, ShellState, ShellTab, ShellWish, is_shell_view};
pub use app_update::{Phase as UpdatePhase, SettingsCard as UpdateCard, UpdateAction};
pub use deck_core::changes::ChangedFile;
pub use deck_core::ctl::browser;
pub use deck_core::source;
pub use deck_service::gateway::protocol::BrowserView;
pub use deck_service::review::saved::marks::Standing;
pub mod updates {
    pub use crate::app_update::{
        CheckState, cannot_update, is_package, mib, percent, relay_busy, relay_state_text,
    };
}
pub use chat_view::redirect::{Latch, Surface as RedirectSurface, catch_layer, catch_page};
pub use chat_view::{
    ChatToast, DiffKind, ansi_runs, chat_glyph, classify_diff, counts_left_out, fold_preview,
    irc_tool, markdown_document, merge_toasts, opaque_tool_body, parse_diff_hunk,
    partial_tool_data, prose_tool, read_document, thinking_level, toast_of, url_ranges,
};
pub use chat_view::{
    ComposerSel, Hl, Source, SourceLines, SyntaxCache, Tok, caret_edit, clean,
    events as chat_events, line_at, node_plain, snap, span_text, utf16_to_char, word_at,
};
pub use chat_view::{PickerEntry, PickerItems, ordered, prop, prop_value, refresh_items};
pub use panes::Dir;
pub use quote::{DiffLine, Quote, Quoted};
pub use sidebar::resume_command;
pub use toast::{Notice, ToastKind};
pub use worktree_ui::layout as project_families;
mod checkpoints_view;
mod cli;
mod confirm;
mod cost_tip;
mod ctx_tip;
mod runtime;
pub use ctx_tip::{Compaction, SegKind};
mod dashboard;
mod dashboard_model;

mod folder_scope;
mod gw;
mod icons;
mod login_view;
mod mobile_view;
mod model_picker;
pub use model_picker::{
    Limit, LimitState, LoadState, PickerAction, Row as ModelRow, build_rows_with_roles,
    compaction_text, level_options, limit_text, model_facts, parse_tokens,
};
mod needs_you;
pub mod needs_you_model;
mod notify;
mod notify_panel;
mod notify_view;
mod omp_settings;
mod palette;
mod panes;
mod plugins_page;
mod progress_view;
mod quote;
pub mod recorded;
mod resume_model;
mod review;
mod running_model;
mod sessions_model;
mod sessions_view;
mod settings_page;
mod sidebar;
mod statusbar;
mod summary;
mod sync_view;
mod tabs;
mod titlebar;
mod toast;
mod transcript_view;
mod transfer;
mod tree_layout;
mod tree_view;
mod ui_fonts;
mod update;
mod usage_fmt;
mod usage_resets;
mod usage_state;
mod usage_view;
mod worktree_dialog;
mod worktree_ui;

use deck_core::config::{AppConfig, config_dir};

pub use crate::app::native_host::{
    Desktop, DockSession, InboxGroup, InboxId, InboxRow, InboxTone, NativeAction, NativePalette,
    NativeTab, PalettePreview, PaletteRow, PaletteRun, SessionRuns, WindowEffect,
};
pub use crate::app::native_host::{
    NotifyToggle, PreferenceChange, PreferencePage, PreferenceStatus,
};
pub use crate::app::{AppInit, ci};
pub use crate::{panes::Side, sidebar::SidebarAction, transfer::TransferKind};

pub fn bundled_fonts() -> impl Iterator<Item = &'static [u8]> {
    let faces = ui_fonts::FACES
        .iter()
        .map(|(_, _, data)| *data)
        .chain(std::iter::once(ui_fonts::NERD_SYMBOLS));
    #[cfg(target_os = "linux")]
    let faces = faces.chain(std::iter::once(ui_fonts::EMOJI));
    faces
}
use crate::cli::Parsed;

/// Logging. A Windows release build is a GUI-subsystem process without a console, so it logs to
/// `<cache>/omp-deck/omp-deck.log`; everything else logs to stderr.
fn init_logging() {
    #[cfg(all(windows, not(debug_assertions)))]
    if let Some(file) = log_file() {
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
            .target(env_logger::Target::Pipe(Box::new(file)))
            .init();
        return;
    }
    env_logger::init();
}

#[cfg(all(windows, not(debug_assertions)))]
fn log_file() -> Option<std::fs::File> {
    let dir = dirs::cache_dir()?.join("omp-deck");
    std::fs::create_dir_all(&dir).ok()?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("omp-deck.log"))
        .ok()
}

/// A failure before or while opening the window: stderr, the log, and (Windows release, no
/// console) a message box.
pub fn report_fatal(err: &anyhow::Error) {
    eprintln!("omp-deck: {err:#}");
    log::error!("fatal: {err:#}");
    #[cfg(all(windows, not(debug_assertions)))]
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("OmpDeck")
        .set_description(format!("{err:#}"))
        .show();
}

/// Prepare the same CLI, gateway profile and device preferences for GPUI.
pub fn startup() -> anyhow::Result<Option<AppInit>> {
    init_logging();
    #[cfg(windows)]
    notify::init_process();
    let cli = match cli::parse(std::env::args().skip(1)) {
        Ok(Parsed::Run(cli)) => cli,
        Ok(Parsed::Link(session)) => {
            activate::open_session(session, deck_service::gateway::Profile::default_for_user())?;
            return Ok(None);
        }
        Ok(Parsed::Help) => {
            print!("{}", cli::HELP);
            return Ok(None);
        }
        Err(msg) => {
            eprintln!("omp-deck: {msg}\n\n{}", cli::HELP);
            std::process::exit(2);
        }
    };

    // The profile this window is a client of. `--sessions-root` selects another sessions store;
    // the gateway serving that profile owns the scans and backends for it.
    let mut profile = deck_service::gateway::Profile::default_for_user();
    if let Some(root) = &cli.sessions_root {
        profile.sessions_root.clone_from(root);
    }
    // Only the own, valid, private ticket file is read, once. Its session carries the identity of
    // the gateway that wrote it; under another one the window opens without it.
    let notified = match &cli.activate {
        Some(ticket) => Some(deck_service::gateway::activation::consume(ticket, &profile)?.target),
        None => None,
    };

    // Native window geometry and appearance are read once, read-only, before the window exists.
    // Every later setting goes through the gateway's settings service (the single writer).
    let cfg = AppConfig::load();
    log::debug!("config dir: {}", config_dir().display());

    // Blocking filesystem checks are fine here: the window does not exist yet.
    let start_dir = std::env::current_dir().unwrap_or_default();
    let folder = cli.folder.as_ref().map(|f| {
        folder_scope::resolve(
            &f.to_string_lossy(),
            dirs::home_dir().as_deref(),
            &start_dir,
        )
    });
    Ok(Some(AppInit {
        cli,
        cfg,
        profile,
        folder,
        start_dir,
        notified,
    }))
}

pub fn finish() {
    // Terminal drops hand tmux detaches to background threads; let them finish before exiting.
    deck_term::wait_detached(std::time::Duration::from_secs(2));
    // A self-update restart: the old process is gone (state flushed, sessions detached).
    app_update::spawn_successor();
}

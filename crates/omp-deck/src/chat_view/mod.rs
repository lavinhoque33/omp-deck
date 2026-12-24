//! Shared TSP chat models for the desktop host and its renderer.

mod ansi;
mod code;
mod ctx;
pub mod events;
mod glyphs;
mod highlight;
mod layer;
mod md;
#[cfg(all(test, unix))]
mod native_canary;
pub(crate) mod redirect;
mod select;
pub mod snap;
mod text;
mod tools;

pub use ansi::{ansi_runs, fold_preview};
pub use code::{Kind as DiffKind, classify as classify_diff, parse_hunk as parse_diff_hunk};
pub(crate) use ctx::AgentMeta;
pub use ctx::Toast as ChatToast;
pub use glyphs::lucide as chat_glyph;
pub use highlight::{Cache as SyntaxCache, Hl, Lines as SourceLines, Source, Tok};
pub use layer::{
    Entry as PickerEntry, PickerItems, merge_toasts, ordered, refresh_items, toast_of,
};
pub use md::url_ranges;
pub use redirect::Redirect;
pub use select::{ComposerSel, caret_edit, line_at, utf16_to_char, word_at};
pub use text::{clean, node_plain, prop, prop_value, span_text};
pub use tools::{
    counts_left_out, irc_tool, markdown_document, opaque_tool_body, partial_tool_data, prose_tool,
    read_document, thinking_level,
};
pub(crate) use tools::{named_agent, tile_agent};

use deck_term::TspRefused;

/// How asking omp to view a subagent ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusOutcome {
    /// omp was asked, or already views that agent: nothing more to do.
    Done,
    /// omp cannot be asked (read-only, exited, disconnected): give up.
    Refused(TspRefused),
}

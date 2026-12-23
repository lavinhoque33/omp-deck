//! Review comments of the Changes panel. The gateway keeps them per repository
//! (`Topic::Review`), moves them with their lines and builds the prompt they become
//! (`deck_service::review`).

pub use deck_service::review::saved::Saved;
pub use deck_service::review::{About, Loc, MAX_QUOTE_LINES, Place, Side, Span};

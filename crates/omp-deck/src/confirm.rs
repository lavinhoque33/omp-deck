//! The text and severity of a yes/no confirmation.

/// What to ask. `danger` paints the confirm button red and gives the header an alert tile.
pub struct Confirm {
    pub title: String,
    pub body: String,
    pub confirm_label: String,
    pub danger: bool,
}

//! Where to open an agent transcript from an activity event.

/// Where an opened transcript starts: the Activity tab opens an agent at the row it showed.
#[derive(Clone, Debug, PartialEq)]
pub enum Anchor {
    /// The tool call with this id.
    Tool(String),
    /// The assistant message written at this time.
    Response(std::time::SystemTime),
    /// The end (a lifecycle or IRC event, or a row that is not in the list any more).
    End,
}

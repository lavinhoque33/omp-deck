//! Tinted value badges: one fixed hue per meaning (cost green, time amber, requests blue, tools
//! orange, tokens teal, model violet, thinking rose), so numbers that used to be one grey run of
//! text read as separate facts. Hues are fixed rather than taken from the style's accent: most
//! styles have a single accent, and two neighbouring badges in the same colour would blur again.

/// What a badge stands for; see the module docs for the assignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hue {
    Blue,
    Green,
    Amber,
    Violet,
    Teal,
    Rose,
    Orange,
}

impl Hue {}

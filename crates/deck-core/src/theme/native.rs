//! The native gallery projects existing wire settings onto five complete color schemes.
//! Reading a legacy style never mutates it. A selection stores the closest compatible
//! style so a stable desktop or older gateway can still open the same profile.
use super::{Palette, tokens};
use crate::config::{Theme, UiStyle};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeTheme {
    Carbon,
    Ultraviolet,
    Blueprint,
    Copper,
    Porcelain,
}

impl NativeTheme {
    pub const ALL: [Self; 5] = [
        Self::Carbon,
        Self::Ultraviolet,
        Self::Blueprint,
        Self::Copper,
        Self::Porcelain,
    ];

    pub fn resolve(style: UiStyle, mode: Theme) -> Self {
        use UiStyle::*;
        match style {
            Neutral | Neon if mode == Theme::Light => Self::Porcelain,
            Blueprint | SlateInk | LayeredDepth | TwoToneFrame => Self::Blueprint,
            Neon | Aurora | ObsidianGlass | IndigoNight | Spotlight => Self::Ultraviolet,
            Ember | RoseNoir | NeoBrutal => Self::Copper,
            Neutral | TealSignal | ZincContrast | Phosphor | GraphiteIslands | MonoWire => {
                Self::Carbon
            }
        }
    }

    pub fn settings(self) -> (UiStyle, Theme) {
        match self {
            Self::Carbon => (UiStyle::TealSignal, Theme::Dark),
            Self::Ultraviolet => (UiStyle::ObsidianGlass, Theme::Dark),
            Self::Blueprint => (UiStyle::Blueprint, Theme::Dark),
            Self::Copper => (UiStyle::Ember, Theme::Dark),
            Self::Porcelain => (UiStyle::Neutral, Theme::Light),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Carbon => "Carbon",
            Self::Ultraviolet => "Ultraviolet",
            Self::Blueprint => "Blueprint",
            Self::Copper => "Copper",
            Self::Porcelain => "Porcelain",
        }
    }

    pub fn kind(self) -> &'static str {
        match self {
            Self::Carbon | Self::Ultraviolet => "AMOLED",
            Self::Blueprint | Self::Copper => "Dark",
            Self::Porcelain => "Light",
        }
    }

    pub fn palette(self) -> &'static Palette {
        match self {
            Self::Carbon => &CARBON,
            Self::Ultraviolet => &ULTRAVIOLET,
            Self::Blueprint => &BLUEPRINT,
            Self::Copper => &COPPER,
            Self::Porcelain => &PORCELAIN,
        }
    }
}

// Canvas, panel, surface, selection, outline, accent, success, warning, error, text, muted.
const fn scheme(
    [
        bg,
        panel,
        card,
        selected,
        edge,
        accent,
        ok,
        warn,
        danger,
        text,
        muted,
    ]: [u32; 11],
) -> Palette {
    tokens([
        bg, panel, panel, bg, card, card, selected, edge, edge, accent, selected, card, edge, text,
        text, muted, accent, accent, ok, ok, warn, danger,
    ])
}
const CARBON: Palette = scheme([
    0x000000, 0x080a0c, 0x101416, 0x0a302d, 0x304447, 0x40ead0, 0x9ae674, 0xffcd70, 0xff758e,
    0xedfffc, 0x9bb4b2,
]);
const ULTRAVIOLET: Palette = scheme([
    0x000000, 0x09080d, 0x15121e, 0x2e214c, 0x46385e, 0xbc9aff, 0x54dfcc, 0xffbd7a, 0xff789e,
    0xf7f3ff, 0xb7aaca,
]);
const BLUEPRINT: Palette = scheme([
    0x0b111b, 0x101a29, 0x162439, 0x1a3556, 0x385170, 0x6db6ff, 0x55dbb3, 0xffbd69, 0xff8297,
    0xeff5ff, 0xa0b4cd,
]);
const COPPER: Palette = scheme([
    0x171413, 0x201c1b, 0x292321, 0x412d22, 0x5e4840, 0xffab70, 0x96d6ae, 0xffd577, 0xff8681,
    0xfff4eb, 0xc5afa5,
]);
const PORCELAIN: Palette = scheme([
    0xf5f7fb, 0xffffff, 0xf0f4fa, 0xdeebff, 0xb4c4d9, 0x175ec5, 0x007960, 0x8c5300, 0xbe3146,
    0x142034, 0x536780,
]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_choices_survive_legacy_settings_and_respect_dark_only_styles() {
        for choice in NativeTheme::ALL {
            let (style, theme) = choice.settings();
            assert_eq!(NativeTheme::resolve(style, theme), choice);
        }
        for style in UiStyle::ALL {
            assert_eq!(
                NativeTheme::resolve(style, Theme::Light) == NativeTheme::Porcelain,
                !style.dark_only()
            );
        }
        for choice in [NativeTheme::Carbon, NativeTheme::Ultraviolet] {
            let p = choice.palette();
            assert_eq!(p.bg.to_rgb(), [0; 3]);
            assert_eq!(p.window, p.bg);
            assert_ne!(p.panel, p.bg);
        }
    }
}

//! Local clipboard and link actions in the desktop's standard floating popup.

use gpui::{AnyElement, Context, Window};

use super::openable;
use crate::{
    Deck,
    context_menu::{Item, Popup},
};

#[derive(Clone, Copy)]
pub(super) enum Pick {
    Copy,
    Paste,
    SelectAll,
    ReturnToLive,
    OpenLink,
    CopyLink,
}

pub(super) struct Menu {
    pub popup: Popup,
    pub link: Option<String>,
}

impl Menu {
    pub fn render(
        &self,
        copy: bool,
        paste: bool,
        in_history: bool,
        window: &Window,
        cx: &Context<Deck>,
    ) -> AnyElement {
        let mut items =
            Vec::with_capacity(3 + usize::from(in_history) + 2 * usize::from(self.link.is_some()));
        items.push(
            Item::new(Pick::Copy, "Copy", "copy")
                .keys("Ctrl+Shift+C")
                .enabled(copy),
        );
        items.push(
            Item::new(Pick::Paste, "Paste", "clipboard")
                .keys("Ctrl+Shift+V")
                .enabled(paste),
        );
        items.push(Item::new(Pick::SelectAll, "Select all", "text"));
        if in_history {
            items.push(Item::new(
                Pick::ReturnToLive,
                "Return to live",
                "arrow-down",
            ));
        }
        if let Some(link) = &self.link {
            items.push(
                Item::new(Pick::OpenLink, "Open link", "external-link")
                    .keys("Ctrl+Click")
                    .enabled(openable(link))
                    .separate(),
            );
            items.push(Item::new(Pick::CopyLink, "Copy link", "link"));
        }
        self.popup
            .render("Terminal", items, window, cx, Deck::pick_terminal_menu)
    }
}

//! Modal dialogs: the shared chrome ([`show_dialog`]) and the yes/no confirmation built on it.
//! Both are gradient-rule cards ([`crate::card`]) with Drafted buttons.

use egui::{Color32, Context, Id, Key, Modifiers, RichText, Ui};

use crate::card;
use crate::icons::{ICON_INFO, ICON_TRIANGLE_ALERT, Icon};
use crate::theme::Palette;
use crate::widgets::{DraftButton, DraftKind};

/// What to ask. `danger` paints the confirm button red and gives the header an alert tile.
pub struct Confirm {
    pub title: String,
    pub body: String,
    pub confirm_label: String,
    pub danger: bool,
}

/// Chrome of a form dialog: header, body supplied by the caller, Cancel / confirm footer.
#[derive(Default)]
pub struct Dialog<'a> {
    /// Stable per dialog kind (text fields inside need a stable widget id).
    pub id: &'a str,
    pub title: &'a str,
    pub width: f32,
    pub confirm_label: &'a str,
    pub confirm_enabled: bool,
    pub danger: bool,
    /// Pressing Enter confirms (leave off when the body has a multiline editor).
    pub enter_confirms: bool,
    /// Pressing Ctrl+Enter confirms (dialogs with a multiline editor, where Enter adds a line).
    pub ctrl_enter_confirms: bool,
    /// Header glyph; `None` = an alert for danger / toned dialogs, else info. A danger dialog's
    /// confirm button carries the same glyph.
    pub icon: Option<Icon>,
    /// Weak line under the title.
    pub subtitle: Option<&'a str>,
    /// Header tone (icon tile, wash, rule), e.g. `pal.warn`; `None` = `pal.danger` when
    /// `danger`, else the accent pair.
    pub tone: Option<Color32>,
    /// What the footer's Esc hint says Esc does; `None` = "cancels" (a dialog that hides
    /// itself on Esc says "hides").
    pub esc_hint: Option<&'a str>,
}

impl Dialog<'_> {
    fn tone(&self, pal: &Palette) -> Color32 {
        self.tone.unwrap_or(if self.danger {
            pal.danger
        } else {
            Color32::TRANSPARENT
        })
    }

    fn icon(&self) -> Icon {
        self.icon.unwrap_or(if self.danger || self.tone.is_some() {
            ICON_TRIANGLE_ALERT
        } else {
            ICON_INFO
        })
    }
}

/// Shows the modal; `Some(true)` = confirmed, `Some(false)` = cancelled / dismissed.
pub fn show_dialog(ctx: &Context, d: &Dialog<'_>, body: impl FnOnce(&mut Ui)) -> Option<bool> {
    show_dialog_labeled(ctx, d, "Cancel", body)
}

/// [`show_dialog`] with a custom dismiss-button label (e.g. "Close" when nothing can be confirmed).
pub fn show_dialog_labeled(
    ctx: &Context,
    d: &Dialog<'_>,
    cancel_label: &str,
    body: impl FnOnce(&mut Ui),
) -> Option<bool> {
    match show_dialog_reply(ctx, d, cancel_label, body)? {
        Reply::Confirmed => Some(true),
        Reply::Cancelled | Reply::Dismissed => Some(false),
    }
}

/// How a dialog was answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// The confirm button, Enter or Ctrl+Enter.
    Confirmed,
    /// The cancel button.
    Cancelled,
    /// Esc or a click outside the card: for dialogs whose cancel button has a real effect, the
    /// caller can put the dialog away instead of acting.
    Dismissed,
}

/// [`show_dialog_labeled`] telling the cancel button apart from a dismissal.
pub fn show_dialog_reply(
    ctx: &Context,
    d: &Dialog<'_>,
    cancel_label: &str,
    body: impl FnOnce(&mut Ui),
) -> Option<Reply> {
    let pal = Palette::of_ctx(ctx);
    let icon = d.icon();
    let mut head = card::Header::new(icon, d.title).tone(d.tone(pal));
    if let Some(s) = d.subtitle {
        head = head.subtitle(s);
    }
    let esc = d.esc_hint.unwrap_or("cancels");
    let hints: &[(&str, &str)] = if !d.confirm_enabled {
        &[("Esc", esc)]
    } else if d.enter_confirms {
        &[("Enter", "confirms")]
    } else if d.ctrl_enter_confirms {
        &[("Ctrl+Enter", "confirms")]
    } else {
        &[("Esc", esc)]
    };
    // Taken before the body runs, so the dialog's text editor never sees the chord.
    let ctrl_enter = d.ctrl_enter_confirms
        && d.confirm_enabled
        && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
    let mut result = None;
    let dismissed = card::modal(
        ctx,
        Id::unique(("omp-deck-dialog", d.id)),
        d.width,
        &head,
        |ui| {
            body(ui);
            card::footer(ui, hints, |ui| {
                let kind = if d.danger {
                    DraftKind::Danger
                } else {
                    DraftKind::Primary
                };
                let mut confirm = DraftButton::new(d.confirm_label)
                    .kind(kind)
                    .enabled(d.confirm_enabled)
                    .min_width(96.0);
                if d.danger {
                    confirm = confirm.icon(icon);
                }
                let confirm = confirm.show(ui);
                if confirm.clicked() {
                    result = Some(Reply::Confirmed);
                }
                if DraftButton::new(cancel_label)
                    .min_width(84.0)
                    .show(ui)
                    .clicked()
                {
                    result = Some(Reply::Cancelled);
                }
            });
        },
    );
    if result.is_none()
        && d.enter_confirms
        && d.confirm_enabled
        && ctx.input(|i| i.key_pressed(Key::Enter))
    {
        result = Some(Reply::Confirmed);
    }
    if result.is_none() && ctrl_enter {
        result = Some(Reply::Confirmed);
    }
    if result.is_none() && dismissed {
        result = Some(Reply::Dismissed);
    }
    result
}

/// Shows the confirmation; `Some(true)` = confirmed, `Some(false)` = cancelled / dismissed.
pub fn show(ctx: &Context, id: &str, confirm: &Confirm) -> Option<bool> {
    let pal = Palette::of_ctx(ctx);
    show_dialog(
        ctx,
        &Dialog {
            id,
            title: &confirm.title,
            width: 420.0,
            confirm_label: &confirm.confirm_label,
            confirm_enabled: true,
            danger: confirm.danger,
            ..Dialog::default()
        },
        |ui| {
            ui.add(
                egui::Label::new(RichText::new(&confirm.body).color(pal.text))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
        },
    )
}

/// The question before a command clears a tab's unsent draft: `confirm`'s text over the draft
/// itself, quoted as typed (scrolling when long), with "Keep draft" as the way out. Esc and a
/// click outside keep it too: only the confirm button clears. `Some(true)` = clear.
pub fn show_clear_draft(ctx: &Context, id: &str, confirm: &Confirm, draft: &str) -> Option<bool> {
    let pal = Palette::of_ctx(ctx);
    show_dialog_labeled(
        ctx,
        &Dialog {
            id,
            title: &confirm.title,
            width: 520.0,
            confirm_label: &confirm.confirm_label,
            confirm_enabled: true,
            danger: confirm.danger,
            esc_hint: Some("keeps draft"),
            ..Dialog::default()
        },
        "Keep draft",
        |ui| {
            ui.add(
                egui::Label::new(RichText::new(&confirm.body).color(pal.text))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(8.0);
            egui::Frame::NONE
                .fill(pal.surface)
                .stroke(egui::Stroke::new(1.0, pal.stroke))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt((id, "clear-draft"))
                        .max_height(140.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(draft.trim_end()).color(pal.text_strong),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        });
                });
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, RawInput, TextEdit};

    fn enter(modifiers: Modifiers) -> Event {
        Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// Shows a dialog with a focused multiline editor for a few quiet frames, then one frame
    /// carrying `event`; returns that frame's answer and the editor text.
    fn press(d: &Dialog<'_>, event: Event) -> (Option<bool>, String) {
        let ctx = Context::default();
        crate::theme::apply(
            &ctx,
            deck_core::config::UiStyle::Neutral,
            deck_core::config::Density::Compact,
            deck_core::config::UiFont::Auto,
            true,
        );
        let mut text = String::from("focus");
        let mut answer = None;
        for frame in 0..4 {
            let mut input = RawInput::default();
            if frame == 3 {
                input.events.push(event.clone());
            }
            let mut out = ctx.run_ui(input, |ui| {
                let c = ui.ctx().clone();
                answer = show_dialog(&c, d, |ui| {
                    ui.add(TextEdit::multiline(&mut text)).request_focus();
                });
            });
            out.textures_delta.clear();
        }
        (answer, text)
    }

    fn handoff_like(confirm_enabled: bool) -> Dialog<'static> {
        Dialog {
            id: "t",
            title: "T",
            width: 400.0,
            confirm_label: "Go",
            confirm_enabled,
            ctrl_enter_confirms: true,
            ..Dialog::default()
        }
    }

    #[test]
    fn ctrl_enter_confirms_without_reaching_the_editor() {
        let (answer, text) = press(&handoff_like(true), enter(Modifiers::COMMAND));
        assert_eq!(answer, Some(true));
        assert_eq!(text, "focus");
    }

    #[test]
    fn plain_enter_types_a_newline_instead_of_confirming() {
        let (answer, text) = press(&handoff_like(true), enter(Modifiers::NONE));
        assert_eq!(answer, None);
        assert_eq!(text, "focus\n");
    }

    #[test]
    fn ctrl_enter_does_nothing_while_confirm_is_disabled_or_not_opted_in() {
        assert_eq!(
            press(&handoff_like(false), enter(Modifiers::COMMAND)).0,
            None
        );
        let plain = Dialog {
            ctrl_enter_confirms: false,
            ..handoff_like(true)
        };
        assert_eq!(press(&plain, enter(Modifiers::COMMAND)).0, None);
    }

    #[test]
    fn escape_is_a_dismissal_not_the_cancel_button() {
        let ctx = Context::default();
        crate::theme::apply(
            &ctx,
            deck_core::config::UiStyle::Neutral,
            deck_core::config::Density::Compact,
            deck_core::config::UiFont::Auto,
            true,
        );
        let d = handoff_like(true);
        let mut reply = None;
        for frame in 0..4 {
            let mut input = RawInput::default();
            if frame == 3 {
                input.events.push(Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(input, |ui| {
                let c = ui.ctx().clone();
                reply = show_dialog_reply(&c, &d, "Cancel", |_| {});
            });
            out.textures_delta.clear();
        }
        assert_eq!(reply, Some(Reply::Dismissed));
    }
}

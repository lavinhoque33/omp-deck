//! The hub's own dialogs: rename a session, and the destination folder of a bulk copy / move.

use super::resume::primary_button;
use super::*;
use desktop::inventory::{DestState, DestView, RenameView};

impl Deck {
    /// A dialog over the hub: scrim, padded header with an icon tile, body, footer buttons.
    fn hub_modal(
        width: f32,
        glyph: &'static str,
        title: &str,
        subtitle: &str,
        body: Div,
        footer: Div,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x030813aa))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                panel()
                    .w(px(width))
                    .max_w_full()
                    .shadow_lg()
                    .border_color(rgb(HOT))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|d, _, _, cx| {
                            // A press inside the dialog never reaches the hub's own handler.
                            d.inventory.input_click = false;
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        row()
                            .gap_3()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(rgb(LINE))
                            .bg(rgb(0x16263a))
                            .child(
                                div()
                                    .size(px(32.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_lg()
                                    .bg(rgb(SELECT))
                                    .text_color(rgb(BLUE))
                                    .child(icon(glyph).text_size(px(17.))),
                            )
                            .child(
                                column()
                                    .min_w_0()
                                    .child(heading(title.to_owned()).text_size(px(15.)))
                                    .child(label(subtitle.to_owned()).truncate()),
                            ),
                    )
                    .child(body.px_4().py_3().gap_2())
                    .child(
                        footer
                            .px_4()
                            .py_3()
                            .gap_2()
                            .justify_end()
                            .border_t_1()
                            .border_color(rgb(LINE)),
                    ),
            )
    }

    pub(super) fn rename_dialog(&self, r: &RenameView<'_>, cx: &Context<Self>) -> Div {
        let value = self
            .inventory
            .rename
            .as_ref()
            .map(|s| s.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        let enabled = !value.is_empty() && !r.busy;
        let mut body = column().gap_2();
        if !r.was.is_empty() {
            body = body.child(
                row().child(label("Now")).child(
                    div()
                        .truncate()
                        .text_color(rgb(INK))
                        .child(r.was.to_owned()),
                ),
            );
        }
        if let Some(search) = &self.inventory.rename {
            body = body.child(row().child(self.input_slot(search, None, cx)));
        }
        body = body.children(r.error.map(|e| {
            div()
                .text_color(rgb(DANGER))
                .text_size(px(12.5))
                .child(e.to_owned())
        }));
        let footer = row()
            .child(
                action_button("inv-rename-cancel", ic::X, "Cancel", true, false).on_click(
                    cx.listener(|d, _, _, cx| {
                        d.desktop.inventory_rename_cancel();
                        cx.notify();
                    }),
                ),
            )
            .child(
                primary_button("inv-rename-ok", ic::PENCIL, "Rename", enabled).when(enabled, |b| {
                    b.on_click(cx.listener(|d, _, _, cx| {
                        let title = d
                            .inventory
                            .rename
                            .as_ref()
                            .map(|s| s.read(cx).value().trim().to_owned())
                            .unwrap_or_default();
                        if !title.is_empty() {
                            d.desktop.inventory_rename(title);
                        }
                        cx.notify();
                    }))
                }),
            );
        Self::hub_modal(
            440.,
            ic::PENCIL,
            "Rename session",
            "Shown in tabs and session lists",
            body,
            footer,
            cx,
        )
    }

    pub(super) fn dest_dialog(&self, d: &DestView<'_>, cx: &Context<Self>) -> Div {
        let (glyph, verb, title) = match d.kind {
            TransferKind::Copy => (ic::FOLDER_INPUT, "Copy", "Copy to a folder"),
            TransferKind::Move => (ic::FOLDER_OUTPUT, "Move", "Move to a folder"),
        };
        let what = if d.count == 1 {
            "1 session".to_owned()
        } else {
            format!("{} sessions", d.count)
        };
        let subtitle = match &d.from {
            Some(from) => format!("{what} from {from}"),
            None => what,
        };
        let typed = self
            .inventory
            .dest
            .as_ref()
            .is_some_and(|s| !s.read(cx).value().trim().is_empty());
        let status = match d.state {
            DestState::Invalid(msg) if typed => Some((DANGER, msg.clone())),
            DestState::Pending if typed => Some((MUTED, "Checking folder…".to_owned())),
            DestState::Valid(p) => Some((OK, p.display().to_string())),
            _ => None,
        };
        let valid = matches!(d.state, DestState::Valid(_));
        let mut input = row().gap_2();
        if let Some(search) = &self.inventory.dest {
            input = input.child(self.input_slot(search, None, cx));
        }
        if d.can_browse {
            let browsing = d.browsing;
            input = input.child(
                action_button(
                    "inv-dest-browse",
                    ic::FOLDER_OPEN,
                    if browsing { "Browsing…" } else { "Browse…" },
                    !browsing,
                    false,
                )
                .when(!browsing, |b| {
                    b.on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.inventory_dest_browse();
                        cx.notify();
                    }))
                }),
            );
        }
        let body = column()
            .gap_2()
            .child(input)
            .children(status.map(|(color, text)| {
                div()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(rgb(color))
                    .child(text)
            }));
        let footer = row()
            .child(
                action_button("inv-dest-cancel", ic::X, "Cancel", true, false).on_click(
                    cx.listener(|d, _, _, cx| {
                        d.desktop.inventory_dest_cancel();
                        cx.notify();
                    }),
                ),
            )
            .child(
                primary_button("inv-dest-ok", glyph, verb, valid).when(valid, |b| {
                    b.on_click(cx.listener(|d, _, _, cx| {
                        d.desktop.inventory_dest_confirm();
                        d.request_focus = !d.desktop.inventory_open();
                        cx.notify();
                    }))
                }),
            );
        Self::hub_modal(520., glyph, title, &subtitle, body, footer, cx)
    }
}

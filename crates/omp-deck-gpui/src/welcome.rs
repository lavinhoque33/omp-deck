//! No-tab workspace: setup is driven by gateway and model discovery, not by an empty sidebar.
use super::{Deck, NativeAction, chrome::*};
use crate::chrome::ink as rgb;
use gpui::{prelude::*, *};

#[derive(Clone, Copy)]
enum Start {
    Waiting,
    Install,
    Login,
    Session,
}

impl Deck {
    pub(super) fn welcome(&self, cx: &Context<Self>) -> Div {
        let models = self.desktop.catalog();
        let start = if !self.desktop.ready() {
            Start::Waiting
        } else if self.desktop.needs_install() {
            Start::Install
        } else if matches!(models.state, desktop::LoadState::Ready) && models.all().is_empty() {
            Start::Login
        } else {
            Start::Session
        };
        let (glyph, title, description, primary) = match start {
            Start::Waiting => (
                "\u{e181}",
                "Workspace",
                "Session controls will be available when the gateway is ready.",
                None,
            ),
            Start::Install => (
                "\u{e181}",
                "Install omp",
                "OmpDeck needs the omp coding agent to start a session. The installer opens in a terminal tab.",
                Some("Install omp"),
            ),
            Start::Login => (
                "\u{e10d}",
                "Connect a provider",
                "Log in to make your provider’s models available. Credentials are managed by omp.",
                Some("Log in to a provider"),
            ),
            Start::Session => (
                "\u{e40d}",
                "Start a conversation",
                "Start in the current folder or pick up an earlier conversation.",
                Some("New session here"),
            ),
        };
        let card = panel()
            .w_full()
            .max_w(px(504.))
            .flex_shrink_0()
            .shadow_lg()
            .child(
                column()
                    .p_4()
                    .gap_3()
                    .child(
                        row()
                            .self_start()
                            .rounded_xl()
                            .p_2()
                            .bg(rgb(SELECT))
                            .border_1()
                            .border_color(rgb(LINE))
                            .child(icon(glyph).text_size(px(22.)).text_color(rgb(BLUE))),
                    )
                    .child(
                        column()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(rems(1.35))
                                    .child(title),
                            )
                            .child(label(description).whitespace_normal()),
                    )
                    .when(matches!(start, Start::Session), |b| {
                        b.when_some(self.desktop.folder(), |b, dir| {
                            b.child(
                                row()
                                    .min_w_0()
                                    .child(icon("\u{e0d7}").text_color(rgb(MUTED)))
                                    .child(label(dir.display().to_string()).truncate()),
                            )
                        })
                    })
                    .when_some(primary, |b, title| {
                        b.child(
                            button("start-workspace")
                                .self_start()
                                .bg(rgb(BLUE))
                                .text_color(rgb(0x09111d))
                                .font_weight(FontWeight::SEMIBOLD)
                                .py_2()
                                .px_3()
                                .shadow_sm()
                                .child(title)
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    match start {
                                        Start::Install => d.desktop.run_command_id("omp.install"),
                                        Start::Login => d.desktop.run_command_id("accounts.login"),
                                        Start::Session => d.desktop.start_here(),
                                        Start::Waiting => return,
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            );
        let mut links = column()
            .gap_1()
            .p_2()
            .bg(rgb(0x0b1523))
            .border_t_1()
            .border_color(rgb(LINE));
        for (name, glyph, shortcut, route) in [
            (
                "Quick switcher",
                "\u{e151}",
                "Ctrl Shift E",
                NativeAction::Switcher,
            ),
            (
                "Session manager",
                "\u{e408}",
                "Ctrl Shift S",
                NativeAction::Sessions,
            ),
            (
                "Command palette",
                "\u{e181}",
                "Ctrl Shift K",
                NativeAction::Palette,
            ),
        ] {
            links = links.child(
                button(name)
                    .w_full()
                    .py_2()
                    .gap_3()
                    .child(icon(glyph).text_color(rgb(BLUE)))
                    .child(heading(name).flex_1().text_color(rgb(INK)))
                    .child(
                        label(shortcut)
                            .text_size(px(11.))
                            .bg(rgb(PANEL))
                            .rounded_md()
                            .px_2()
                            .py_1()
                            .border_1()
                            .border_color(rgb(LINE)),
                    )
                    .on_click(cx.listener(move |d, _, _, cx| d.command(route, cx))),
            );
        }
        let card = card.child(links);
        panel().flex_1().bg(rgb(0x0e1724)).child(
            column()
                .id("welcome")
                .flex_1()
                .overflow_y_scroll()
                .p_3()
                .items_center()
                .child(div().flex_1())
                .child(card)
                .child(div().flex_1()),
        )
    }
}

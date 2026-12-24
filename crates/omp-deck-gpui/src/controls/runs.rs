//! The GitHub runs of the active session's branch: the chip after the git chip, its hover card
//! and its menu (open a run, or tell the session when they end).

use super::{dock_chip, dock_glyph, dock_text, dock_tip};
use crate::{
    Deck,
    chrome::*,
    context_menu::{Item, Menu, Popup},
};
use deck_core::ci::RunState;
use desktop::SessionRuns;
use gpui::{prelude::*, *};

const FAILED: u32 = 0xff8e9e;

#[derive(Clone)]
enum Pick {
    Open(String),
    /// Shows why this failed run failed.
    Why(u64),
    Tell,
}

/// What the menu shows, as it was when it opened.
pub(crate) struct RunsMenu {
    popup: Popup,
    runs: SessionRuns,
}

fn glyph(state: RunState) -> &'static str {
    match state {
        RunState::Queued => "clock",
        RunState::Running => "play",
        RunState::Passed => "check",
        RunState::Failed => "circle-x",
        RunState::Cancelled => "ban",
        RunState::Skipped => "forward",
    }
}

pub(super) fn color(state: RunState) -> u32 {
    match state {
        RunState::Queued | RunState::Cancelled => GOLD,
        RunState::Running => BLUE,
        RunState::Passed => TEAL,
        RunState::Failed => FAILED,
        RunState::Skipped => MUTED,
    }
}

impl RunsMenu {
    pub(crate) fn render(&self, w: &Window, cx: &Context<Deck>) -> Div {
        let now = deck_core::ci::unix_ms();
        let mut items: Vec<Item<Pick>> = Vec::new();
        for run in &self.runs.repo.runs {
            items.push(Item::new(
                Pick::Open(run.url.clone()),
                format!("Open {}: {}", run.name, run.describe(now)),
                glyph(run.state),
            ));
            if run.state == RunState::Failed {
                items.push(Item::new(
                    Pick::Why(run.id),
                    format!("Show what failed in {}", run.name),
                    "terminal",
                ));
            }
        }
        let tell = Item::new(
            Pick::Tell,
            "Tell this session when they end",
            if self.runs.tell { "check" } else { "bell" },
        )
        .separate();
        items.push(if self.runs.can_tell {
            tell
        } else {
            tell.disabled("This session runs without live control. Restart it first.")
        });
        div().child(
            self.popup
                .render("GitHub runs", items, w, cx, Deck::pick_run),
        )
    }
}

impl Deck {
    pub(super) fn runs_chip(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let runs = self.desktop.runs()?;
        let state = runs.repo.state()?;
        let color = color(state);
        let chip = if state == RunState::Running {
            super::readout("runs", color).child(busy_ring())
        } else {
            dock_chip("runs", desktop::chat_glyph(glyph(state)), color)
        }
        .max_w(px(150.))
        .child(dock_text(runs.repo.summary()))
        .when(runs.tell, |chip| {
            chip.child(dock_glyph(desktop::chat_glyph("bell"), MUTED))
        })
        .on_click(cx.listener(|d, e: &ClickEvent, w, cx| {
            let Some(runs) = d.desktop.runs() else {
                return;
            };
            let popup = Popup::open(e.position(), w.focused(cx), w, cx, |d, _, _, cx| {
                if matches!(d.menu, Some(Menu::Runs(_))) {
                    d.menu = None;
                    cx.notify();
                }
            });
            d.menu = Some(Menu::Runs(RunsMenu { popup, runs }));
            cx.notify();
        }));
        Some(dock_tip(chip, "GitHub runs", cx, |_| String::new()))
    }

    fn pick_run(&mut self, pick: Option<Pick>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Menu::Runs(menu)) = self.menu.take() else {
            return;
        };
        menu.popup.restore_focus(w, cx);
        match pick {
            Some(Pick::Open(url)) => self.desktop.open_terminal_link(&url),
            Some(Pick::Why(run)) => self.desktop.read_failed_run(&menu.runs, run),
            Some(Pick::Tell) => self.desktop.tell_runs(menu.runs.target, !menu.runs.tell),
            None => {}
        }
        cx.notify();
    }
}

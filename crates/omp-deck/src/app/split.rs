//! Split view: several tabs side by side. The layout model is `panes::Split`; this module keeps `App.active` equal to the focused pane's tab, so everything bound to the
//! active tab (status bar, Changes panel, control link, palette, session tree) follows pane focus.

use std::path::PathBuf;

use super::App;
use crate::panes::Side;
use crate::tabs::Tab;
use deck_core::sessions::SessionEntry;

/// A pane reserved for a launch still on its way, identified like the launch (session file or
/// tmux name) so concurrent launches each fill their own pane.
pub(super) struct PaneClaim {
    pub(super) session_path: Option<PathBuf>,
    pub(super) mux_name: Option<String>,
    pub(super) ticket: u64,
}

impl PaneClaim {
    fn matches(&self, path: Option<&std::path::Path>, name: Option<&str>) -> bool {
        (path.is_some() && self.session_path.as_deref() == path)
            || (name.is_some() && self.mux_name.as_deref() == name)
    }
}

impl App {
    /// The split is on screen: more than one pane, and the active tab is a session tab (the
    /// update and installer tabs take the full width).
    pub(super) fn split_shown(&self) -> bool {
        self.split_open() && !self.split.zoomed()
    }

    /// The same, or one of its panes fills the area for now.
    pub(super) fn split_open(&self) -> bool {
        !self.dash.open
            && self.split.is_split()
            && self
                .tabs
                .get(self.active)
                .is_some_and(|t| t.pane_uid().is_some())
    }

    /// Uids of the tabs on screen: every pane of a shown split, else the active tab.
    pub(super) fn visible_uids(&self) -> Vec<u64> {
        if self.dash.open {
            Vec::new()
        } else if self.split_shown() {
            self.split.uids().collect()
        } else {
            self.tabs
                .get(self.active)
                .map(|t| t.uid)
                .into_iter()
                .collect()
        }
    }

    /// Per frame: drop panes of tabs that vanished, make sure the active session tab has a pane,
    /// and keep `active` equal to the focused pane's tab.
    pub(super) fn reconcile_panes(&mut self) {
        self.prune_pane_claims();
        let tabs = &self.tabs;
        self.split
            .retain(|uid| tabs.iter().any(|t| t.pane_uid() == Some(uid)));
        let Some(active) = self.tabs.get(self.active).and_then(Tab::pane_uid) else {
            return;
        };
        if self.split.slot_of(active).is_none() {
            self.split.show(active);
        } else if let Some(focused) = self.split.focused_uid()
            && focused != active
            && let Some(i) = self.tab_index(focused)
        {
            self.active = i;
        }
    }

    pub(super) fn tab_index(&self, uid: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.uid == uid)
    }

    /// The focused pane changed (shortcut, palette, closed pane): its tab becomes the active one.
    pub(super) fn follow_pane_focus(&mut self) {
        if let Some(i) = self.split.focused_uid().and_then(|u| self.tab_index(u)) {
            self.activate(i);
        }
        self.dirty = true;
    }

    /// A click landed in pane `slot`.
    pub(super) fn focus_pane(&mut self, slot: usize) {
        if self.split.focus_slot(slot) {
            self.follow_pane_focus();
        }
    }

    pub(super) fn close_pane(&mut self, slot: usize) {
        self.split.close_slot(slot);
        self.follow_pane_focus();
    }

    /// Show the tab at strip index `index` in a new pane beside the focused one.
    pub(super) fn split_tab(&mut self, index: usize, side: Side) {
        let Some(uid) = self.tabs.get(index).and_then(Tab::pane_uid) else {
            return;
        };
        self.reconcile_panes();
        self.split.open_split(Some(uid), side);
        self.follow_pane_focus();
    }

    /// Open a session in a new pane beside the focused one. A session whose tab exists goes
    /// straight in. Otherwise the pane is reserved for the launch: it keeps the keyboard on the
    /// pane that has it until the session's tab exists, then that tab takes exactly this pane
    /// (see [`PaneClaim`]).
    pub(super) fn split_session(&mut self, entry: &SessionEntry, side: Side) {
        self.reconcile_panes();
        let path = entry.path.as_path();
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.session_path() == Some(path) && t.pane_uid().is_some())
        {
            match self.tabs[i].pane_uid() {
                Some(uid) if self.split.slot_of(uid).is_none() => self.split_tab(i, side),
                _ => self.open_session(entry),
            }
            return;
        }
        if self.spawn_queued_for(Some(path), None) {
            return; // already on its way
        }
        let ticket = self.split.reserve_split(side);
        self.pane_claims.push(PaneClaim {
            session_path: Some(entry.path.clone()),
            mux_name: None,
            ticket,
        });
        self.open_session(entry);
    }

    /// Reserve a new pane beside the pane of tab `uid` for the launch of backend session
    /// `mux_name` (a session an agent opened next to its own): the new tab takes exactly that
    /// pane (see [`PaneClaim`]).
    pub(super) fn reserve_split_beside(&mut self, uid: u64, side: Side, mux_name: String) {
        self.reconcile_panes();
        if self.split.focus_uid(uid) {
            self.follow_pane_focus();
        }
        let ticket = self.split.reserve_split(side);
        self.pane_claims.push(PaneClaim {
            session_path: None,
            mux_name: Some(mux_name),
            ticket,
        });
    }

    /// The pane reserved for the launch that produced a tab with this identity, if any.
    pub(super) fn take_pane_claim(
        &mut self,
        path: Option<&std::path::Path>,
        name: Option<&str>,
    ) -> Option<u64> {
        let at = self
            .pane_claims
            .iter()
            .position(|c| c.matches(path, name))?;
        Some(self.pane_claims.swap_remove(at).ticket)
    }

    /// A moved session's launch has a new identity: its claim follows.
    pub(super) fn retarget_pane_claim(
        &mut self,
        from: &std::path::Path,
        path: Option<PathBuf>,
        name: Option<String>,
    ) {
        for c in &mut self.pane_claims {
            if c.session_path.as_deref() == Some(from) {
                c.session_path.clone_from(&path);
                c.mux_name.clone_from(&name);
            }
        }
    }

    /// Drop claims whose launch is no longer on its way (it failed, was dropped, or the user
    /// closed the reserved pane): the reserved panes go away.
    fn prune_pane_claims(&mut self) {
        if self.pane_claims.is_empty() {
            return;
        }
        let claims = std::mem::take(&mut self.pane_claims);
        for c in claims {
            let path = c.session_path.as_deref();
            let pending = self.spawn_queued_for(path, c.mux_name.as_deref())
                || path.is_some_and(|p| {
                    self.moving.contains(p)
                        || self
                            .deferred_opens
                            .iter()
                            .any(|d| d.session_path.as_deref() == Some(p))
                });
            if !self.split.tickets().any(|t| t == c.ticket) {
                continue;
            }
            if pending {
                self.pane_claims.push(c);
            } else {
                self.split.release(c.ticket);
            }
        }
    }

    /// The open session tab to put in a new pane when the palette splits: the next session tab
    /// after the active one that no pane shows.
    fn spare_tabs(&self) -> Vec<u64> {
        let n = self.tabs.len();
        (1..=n)
            .map(|k| (self.active + k) % n)
            .filter_map(|i| self.tabs[i].pane_uid())
            .filter(|u| self.split.slot_of(*u).is_none())
            .collect()
    }

    /// Palette commands of the split view. False when `id` is not one of them.
    pub(super) fn run_split_command(&mut self, id: &str) -> bool {
        match id {
            "split.right" | "split.down" => {
                self.reconcile_panes();
                let side = if id == "split.right" {
                    Side::Right
                } else {
                    Side::Down
                };
                let spare = self.spare_tabs().first().copied();
                self.split.open_split(spare, side);
                self.follow_pane_focus();
            }
            "split.grid" => {
                self.reconcile_panes();
                let spare = self.spare_tabs();
                self.split.make_grid(&spare);
                self.follow_pane_focus();
            }
            "split.unsplit" => {
                self.split.unsplit();
                self.reconcile_panes();
                self.follow_pane_focus();
            }
            "pane.zoom" => {
                self.reconcile_panes();
                if self.split_open() {
                    self.split.toggle_zoom();
                    self.ctx.request_repaint();
                }
            }
            "pane.next" | "pane.prev" => {
                self.split
                    .cycle_focus(if id == "pane.next" { 1 } else { -1 });
                self.follow_pane_focus();
            }
            _ => return false,
        }
        true
    }
}

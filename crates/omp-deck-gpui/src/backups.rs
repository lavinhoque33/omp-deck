//! Native Backup and Sync: the two Settings pages (destination, Google account or backup server,
//! schedules, restore and the settings backup manager; project folders with their parts and
//! excluded sessions, restore and the cloud backup manager) and every dialog of both features,
//! also those opened without Settings (the sidebar's Back up / Restore, the palette). The state,
//! the guards and every action are the app's (`desktop::backups`); this only draws and forwards.

mod activity;
pub(super) use activity::{activity_bar, activity_tip};
mod backup_dialogs;
mod backup_page;
mod sync_dialogs;
mod sync_page;
pub(crate) mod widgets;

use crate::{
    Deck,
    chrome::{ink as rgb, *},
    search::{Changed, Search},
};
use desktop::backups::{BackupsPage, PathAnswer};
use gpui::{prelude::*, *};
use widgets::{action, g, on, title_tile, tool};

/// The inputs of the backup server form; mirrored with the app's form both ways.
#[derive(Clone)]
struct Fields {
    host: Entity<Search>,
    port: Entity<Search>,
    user: Entity<Search>,
    password: Entity<Search>,
    key: Entity<Search>,
    passphrase: Entity<Search>,
    folder: Entity<Search>,
}

/// Where the keyboard belongs, so that a dialog's input takes it once when the dialog opens.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Page,
    Path,
    Filter,
    Target,
    Dialog,
}

#[derive(Default)]
pub(super) struct State {
    fields: Option<Fields>,
    path: Option<Entity<Search>>,
    target: Option<Entity<Search>>,
    filter: Option<Entity<Search>>,
    focus: Option<FocusHandle>,
    placed: Option<Place>,
}

/// A text input whose edits `pull` copies into the app.
fn input(
    cx: &mut Context<Deck>,
    hint: &'static str,
    masked: bool,
    pull: fn(&mut Deck, &mut Context<Deck>),
) -> Entity<Search> {
    let entity = cx.new(|cx| {
        if masked {
            Search::masked(cx)
        } else {
            Search::new(hint, cx)
        }
    });
    cx.subscribe(&entity, move |d, _, _: &Changed, cx| {
        pull(d, cx);
        cx.notify();
    })
    .detach();
    entity
}

/// Shows the app's text in `entity` when it differs (the app changed it, not the user).
fn mirror(entity: &Entity<Search>, text: &str, cx: &mut Context<Deck>) {
    if entity.read(cx).value() != text {
        entity.update(cx, |s, cx| s.populate(text, cx));
    }
}

fn pull_form(d: &mut Deck, cx: &mut Context<Deck>) {
    let Some(f) = d.backups.fields.clone() else {
        return;
    };
    let text = |e: &Entity<Search>| e.read(cx).value().to_owned();
    let (host, port, user, password) = (
        text(&f.host),
        text(&f.port),
        text(&f.user),
        text(&f.password),
    );
    let (key, passphrase, folder) = (text(&f.key), text(&f.passphrase), text(&f.folder));
    let form = d.desktop.backup_form_mut();
    form.host = host;
    form.port = port;
    form.user = user;
    form.password = password;
    form.key_path = key;
    form.passphrase = passphrase;
    form.folder = folder;
}

fn pull_path(d: &mut Deck, cx: &mut Context<Deck>) {
    if let Some(e) = &d.backups.path {
        let text = e.read(cx).value().to_owned();
        d.desktop.sync_path_text(&text);
    }
}

fn pull_target(d: &mut Deck, cx: &mut Context<Deck>) {
    if let Some(e) = &d.backups.target {
        let text = e.read(cx).value().to_owned();
        d.desktop.sync_restore_target(&text);
    }
}

fn pull_filter(d: &mut Deck, cx: &mut Context<Deck>) {
    if let Some(e) = &d.backups.filter {
        let text = e.read(cx).value().to_owned();
        d.desktop.sync_sessions_filter(&text);
    }
}

impl Deck {
    /// Escape: the topmost dialog, else the page, closes the way its own Cancel does.
    pub(super) fn backups_escape(&mut self, cx: &mut Context<Self>) {
        if self.desktop.backups_escape() {
            if !self.desktop.backups_open() {
                self.request_focus = true;
            }
            cx.notify();
        }
    }

    /// Creates the inputs of what is open and shows the app's text in them.
    fn backups_inputs(&mut self, cx: &mut Context<Self>) {
        if self.desktop.backups_page() == Some(BackupsPage::Backup) {
            let fields = match self.backups.fields.clone() {
                Some(f) => f,
                None => {
                    let f = Fields {
                        host: input(cx, "nas.local", false, pull_form),
                        port: input(cx, "port", false, pull_form),
                        user: input(cx, "user", false, pull_form),
                        password: input(cx, "", true, pull_form),
                        key: input(cx, "~/.ssh/id_ed25519", false, pull_form),
                        passphrase: input(cx, "", true, pull_form),
                        folder: input(cx, desktop::backups::DEFAULT_FOLDER, false, pull_form),
                    };
                    self.backups.fields = Some(f.clone());
                    f
                }
            };
            let form = self.desktop.backup_form();
            mirror(&fields.host, &form.host, cx);
            mirror(&fields.port, &form.port, cx);
            mirror(&fields.user, &form.user, cx);
            mirror(&fields.password, &form.password, cx);
            mirror(&fields.key, &form.key_path, cx);
            mirror(&fields.passphrase, &form.passphrase, cx);
            mirror(&fields.folder, &form.folder, cx);
        }
        if let Some(p) = self.desktop.sync_path() {
            let text = p.text.clone();
            let e = match &self.backups.path {
                Some(e) => e.clone(),
                None => {
                    let e = input(cx, "~/projects/app", false, pull_path);
                    self.backups.path = Some(e.clone());
                    e
                }
            };
            mirror(&e, &text, cx);
        }
        if let Some(r) = self.desktop.sync_restore()
            && matches!(r.dialog.step, desktop::backups::RestoreStep::Pick)
        {
            let text = r.dialog.target.clone();
            let e = match &self.backups.target {
                Some(e) => e.clone(),
                None => {
                    let e = input(cx, "~/projects/app", false, pull_target);
                    self.backups.target = Some(e.clone());
                    e
                }
            };
            mirror(&e, &text, cx);
        }
        if let Some(d) = self.desktop.sync_sessions() {
            let text = d.filter().to_owned();
            let e = match &self.backups.filter {
                Some(e) => e.clone(),
                None => {
                    let e = input(cx, "Filter sessions", false, pull_filter);
                    self.backups.filter = Some(e.clone());
                    e
                }
            };
            mirror(&e, &text, cx);
        }
    }

    /// The overlay: the Backup or Sync page when Settings shows it, and over it every open
    /// dialog (also those opened without the Settings window).
    pub(super) fn backups_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let page = self.desktop.backups_page();
        if page == Some(BackupsPage::Sync) {
            self.desktop.sync_shown();
        }
        self.backups_inputs(cx);
        let place = if self.desktop.sync_path().is_some() {
            Place::Path
        } else if self.desktop.sync_sessions().is_some() {
            Place::Filter
        } else if self.desktop.sync_restore().is_some_and(|r| {
            matches!(r.dialog.step, desktop::backups::RestoreStep::Pick) && !r.dialog.target_fixed
        }) {
            Place::Target
        } else if self.desktop.sync_manager().is_some()
            || self.desktop.sync_backup().is_some()
            || self.desktop.sync_restore().is_some()
            || self.desktop.backup_picker().is_some()
            || self.desktop.backup_manager().is_some()
        {
            Place::Dialog
        } else {
            Place::Page
        };
        let focus = self
            .backups
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        if !focus.contains_focused(w, cx) {
            self.backups.placed = None;
        }
        if self.backups.placed != Some(place) {
            self.backups.placed = Some(place);
            let target = match place {
                Place::Path => self.backups.path.clone(),
                Place::Filter => self.backups.filter.clone(),
                Place::Target => self.backups.target.clone(),
                Place::Page | Place::Dialog => None,
            };
            // Focus moves between frames, like the other panels do.
            match target {
                Some(e) => w.defer(cx, move |w, cx| e.update(cx, |s, cx| s.focus(w, cx))),
                None => {
                    let focus = focus.clone();
                    w.defer(cx, move |w, cx| focus.focus(w, cx));
                }
            }
        }
        let mut root = div().absolute().inset_0().track_focus(&focus).on_key_down(
            // Enter adds / changes the typed project folder, as the legacy dialog does.
            cx.listener(|d, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key != "enter" || e.keystroke.modifiers.modified() {
                    return;
                }
                let typed = d
                    .desktop
                    .sync_path()
                    .filter(|p| !p.checking && !p.text.trim().is_empty())
                    .map(|p| p.text.clone());
                if let Some(text) = typed {
                    d.desktop.sync_path_answer(PathAnswer::Confirm(text));
                    if !d.desktop.backups_open() {
                        d.request_focus = true;
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }),
        );
        if let Some(page) = page {
            root = root.child(self.backups_shell(page, cx));
        }
        root.child(self.backup_dialogs(cx))
            .child(self.sync_dialogs(cx))
    }

    /// Config restore arrives through the app's shared confirmation channel, above Settings.
    pub(super) fn backup_restore_confirmation(&self, cx: &Context<Self>) -> Option<Div> {
        use widgets::{DANGER, alert, group, modal, primary, steps};

        let q = self.desktop.backup_restore_confirmation()?;
        let (version, impact) = q.body.split_once('\n').unwrap_or((&q.body, ""));
        let (changes, safety) = impact.rsplit_once("\n\n").unwrap_or(("", impact));
        Some(modal(
            "bk-restore-review",
            740.,
            g::RESTORE,
            q.title.clone(),
            "Review changes to this computer's omp config",
            DANGER,
            Some(steps(&["Backup version", "Review & restore"], 1)),
            column()
                .child(group(g::CLOUD, "Selected backup", version.to_owned()))
                .when(!changes.trim().is_empty(), |b| {
                    b.child(alert(
                        "Changes on this computer",
                        changes.trim().to_owned(),
                        DANGER,
                    ))
                })
                .child(group(
                    g::LOCK,
                    "Safety copy & restart",
                    safety.trim().to_owned(),
                )),
            row()
                .child(act(
                    "bk-restore-review-cancel",
                    None,
                    "Cancel",
                    true,
                    cx,
                    |d, _| {
                        d.desktop.confirm(false);
                        d.request_focus = true;
                    },
                ))
                .child(primary(
                    "bk-restore-review-go",
                    Some(g::RESTORE),
                    q.confirm_label.clone(),
                    true,
                    DANGER,
                    cx,
                    |d, _| {
                        d.desktop.confirm(true);
                        d.request_focus = true;
                    },
                )),
        ))
    }

    /// The page frame: header with the page tabs and Close, then the scrolling body.
    fn backups_shell(&self, page: BackupsPage, cx: &Context<Self>) -> Div {
        let body = match page {
            BackupsPage::Backup => self.backup_page(cx),
            BackupsPage::Sync => self.sync_page(cx),
        };
        let tab = |id: &'static str, text: &'static str, mine: BackupsPage| {
            page_tab(id, page == mine, text).on_click(cx.listener(move |d, _, _, cx| {
                if page != mine {
                    d.desktop.open_full_settings(match mine {
                        BackupsPage::Backup => desktop::PreferencePage::Backup,
                        BackupsPage::Sync => desktop::PreferencePage::Sync,
                    });
                    cx.notify();
                }
            }))
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgb(PANEL))
            .flex()
            .flex_col()
            .child(
                column()
                    .flex_shrink_0()
                    .items_center()
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(PANEL))
                    .child(
                        row()
                            .w(px(1020.))
                            .max_w_full()
                            .px_5()
                            .py_3()
                            .gap_4()
                            .child(
                                title_tile(
                                    g::CLOUD,
                                    "Backup & sync",
                                    "Config and project recovery",
                                    BLUE,
                                )
                                .flex_1(),
                            )
                            .child(
                                row()
                                    .id("backups-tabs")
                                    .role(Role::TabList)
                                    .gap_2()
                                    .flex_wrap()
                                    .justify_end()
                                    .child(tab(
                                        "backups-tab-backup",
                                        "Config backup",
                                        BackupsPage::Backup,
                                    ))
                                    .child(tab(
                                        "backups-tab-sync",
                                        "Project sync",
                                        BackupsPage::Sync,
                                    )),
                            )
                            .child(widgets::hint(
                                on(
                                    tool("backups-close", g::X, true, MUTED),
                                    true,
                                    cx,
                                    |d, _| {
                                        d.desktop.close_backups_page();
                                        d.request_focus = true;
                                    },
                                ),
                                "Close backup & sync",
                            )),
                    ),
            )
            .child(
                column()
                    .id(match page {
                        BackupsPage::Backup => "backup-scroll",
                        BackupsPage::Sync => "sync-scroll",
                    })
                    .map(crate::scrollbar::vertical)
                    .flex_1()
                    .items_center()
                    .child(
                        body.flex_shrink_0()
                            .w(px(1020.))
                            .max_w_full()
                            .px_5()
                            .py_4()
                            .gap_4(),
                    ),
            )
    }
}

/// A button that reads like the page's own actions (kept here for the sub-modules).
fn act(
    id: impl Into<ElementId>,
    glyph: Option<&'static str>,
    text: impl Into<SharedString>,
    enabled: bool,
    cx: &Context<Deck>,
    f: impl Fn(&mut Deck, &mut Context<Deck>) + 'static,
) -> Stateful<Div> {
    on(action(id, glyph, text, enabled), enabled, cx, f)
}

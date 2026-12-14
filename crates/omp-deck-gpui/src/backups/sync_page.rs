//! Settings → Sync: the destination strip, the project folders with their parts, the schedule
//! and the restore entry points.

use super::act;
use super::widgets::*;
use crate::{
    Deck,
    chrome::{ink as rgb, *},
};
use desktop::backups::{
    BackupAction, BackupCard, Cells, Destination, DriveAccount, LastView, RowView, SyncAction,
    SyncInterval, destination_note,
};
use gpui::{prelude::*, *};

impl Deck {
    pub(super) fn sync_page(&self, cx: &Context<Self>) -> Div {
        let page = self.desktop.sync_page();
        let place = page.account.place.clone();
        let linked = page.account.linked();
        let idle = linked && !page.lane_busy;
        let why_not = if linked {
            "Another backup or restore is running"
        } else {
            page.account.unlinked_reason()
        };

        let picking = page.picking;
        let count = page.rows.len();
        let mut projects =
            column()
                .flex_shrink_0()
                .gap_3()
                .child(card("Project folders", g::FOLDER).child(setting(
                    format!(
                        "{count} tracked folder{}",
                        if count == 1 { "" } else { "s" }
                    ),
                    if count == 0 {
                        "Add a local project folder to choose what gets backed up."
                    } else {
                        "Each folder has its own backup parts and session selection."
                    },
                    primary(
                        "sync-add",
                        Some(g::FOLDER_PLUS),
                        if picking {
                            "Waiting…"
                        } else {
                            "Add folder…"
                        },
                        !picking,
                        BLUE,
                        cx,
                        |d, _| d.desktop.sync_action(SyncAction::Add),
                    ),
                )));
        if !idle {
            projects = projects.child(alert("Backup unavailable", why_not, GOLD));
        }
        for (i, r) in page.rows.iter().enumerate() {
            projects = projects.child(self.sync_row(i, r, idle, why_not, cx));
        }

        let mut intervals = row().gap_1().flex_wrap().justify_end();
        for (i, v) in SyncInterval::ALL.into_iter().enumerate() {
            intervals = intervals.child(on(
                chip(("sync-interval", i), v.label(), page.interval == v, true),
                page.interval != v,
                cx,
                move |d, _| d.desktop.sync_action(SyncAction::SetInterval(v)),
            ));
        }

        let restore = card("Project recovery", g::RESTORE)
            .child(setting(
                format!("Restore a project from {place}"),
                "Pick a backup, a folder on this computer and what to bring back",
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(primary(
                        "sync-restore",
                        Some(g::RESTORE),
                        "Restore…",
                        idle,
                        BLUE,
                        cx,
                        |d, _| d.desktop.sync_action(SyncAction::OpenRestore),
                    ))
                    .child(act(
                        "sync-manage",
                        Some(g::LIST),
                        "Manage project backups…",
                        idle,
                        cx,
                        |d, _| d.desktop.sync_action(SyncAction::OpenManager),
                    )),
            ))
            .child(
                pane()
                    .child(note(destination_note(page.account.destination)))
                    .when(!idle, |l| l.child(warn(why_not))),
            );

        column()
            .gap_4()
            .child(title_tile(
                g::FOLDER,
                "Project sync",
                "Back up project .omp folders, sessions and project memory independently of your global config.",
                BLUE,
            ))
            .child(self.sync_account(&page.account, cx))
            .child(projects)
            .child(card("Schedule", g::REFRESH).child(setting(
                "Back up listed projects automatically",
                "Only projects whose files changed since their last backup are uploaded",
                intervals,
            )))
            .child(restore)
    }

    /// The active destination: the Google account (with sign-in) or the saved server.
    fn sync_account(&self, account: &BackupCard, cx: &Context<Self>) -> Div {
        let settings = |primary: bool| {
            act(
                "sync-backup-settings",
                Some(g::SETTINGS),
                "Backup settings…",
                true,
                cx,
                |d, _| {
                    d.desktop
                        .sync_action(SyncAction::Backup(BackupAction::OpenBackupSettings))
                },
            )
            .when(primary, |b| {
                b.border_color(rgb(crate::chrome::CHOSEN_LINE))
                    .text_color(rgb(INK))
            })
        };
        let title = match account.destination {
            Destination::Drive => "Google account",
            Destination::Server => "Backup server",
        };
        let c = card(title, g::CLOUD);
        if account.destination == Destination::Server {
            return match &account.server {
                Some(s) => c.child(setting(
                    s.label.clone(),
                    format!(
                        "Project backups go to the folder {} on this server",
                        s.folder
                    ),
                    settings(false),
                )),
                None => c.child(setting(
                    "No backup server yet",
                    "Set up your FTP, FTPS or SFTP server in Settings → Backup",
                    settings(true),
                )),
            };
        }
        match &account.drive {
            DriveAccount::Unavailable => c.child(setting(
                "Google Drive is not available in this build",
                "Back up to your own FTP or SFTP server instead (Settings → Backup)",
                settings(true),
            )),
            DriveAccount::SignedOut => c.child(setting(
                "Sign in to back up projects",
                "Uses the same Google account as the config backup",
                act(
                    "sync-signin",
                    Some(g::LOGIN),
                    "Sign in with Google",
                    true,
                    cx,
                    |d, _| {
                        d.desktop
                            .sync_action(SyncAction::Backup(BackupAction::SignIn))
                    },
                )
                .border_color(rgb(crate::chrome::CHOSEN_LINE))
                .text_color(rgb(INK)),
            )),
            DriveAccount::Waiting => c.child(setting(
                "Waiting for the browser…",
                "Finish signing in on the Google page that just opened.",
                act(
                    "sync-signin-cancel",
                    Some(g::X),
                    "Cancel",
                    true,
                    cx,
                    |d, _| {
                        d.desktop
                            .sync_action(SyncAction::Backup(BackupAction::CancelSignIn))
                    },
                ),
            )),
            DriveAccount::SignedIn { email } => {
                let who = email
                    .as_deref()
                    .map_or_else(|| "Signed in".to_owned(), |e| format!("Signed in as {e}"));
                c.child(setting(
                    who,
                    "Project backups live in OmpDeck's private app folder on your Drive",
                    div(),
                ))
            }
        }
    }

    /// One project folder: name and actions, the three parts, the last backup, the progress bar.
    fn sync_row(
        &self,
        i: usize,
        r: &RowView,
        idle: bool,
        why_not: &str,
        cx: &Context<Self>,
    ) -> Div {
        let free = r.busy.is_none();
        let any = (r.omp_on && r.cells.omp_usable())
            || (r.sessions_on && r.cells.sessions_usable())
            || (r.memory_on && r.cells.memory_usable());
        let can_back_up = idle && any;
        let controls = row()
            .gap_2()
            .flex_wrap()
            .max_w_full()
            .child(hint(
                on(
                    tool(("sync-rm", i), g::TRASH, free, DANGER),
                    free,
                    cx,
                    move |d, _| d.desktop.sync_action(SyncAction::Remove(i)),
                ),
                "Remove from Sync (its backups stay)",
            ))
            .child(match &r.busy {
                Some(p) => label(p.label.clone()).into_any_element(),
                None => {
                    let b = primary(
                        ("sync-now", i),
                        Some(g::UPLOAD),
                        "Back up now",
                        can_back_up,
                        BLUE,
                        cx,
                        move |d, _| d.desktop.sync_action(SyncAction::BackUp(i)),
                    );
                    (if can_back_up {
                        b
                    } else if idle {
                        hint(b, "Turn on .omp, Sessions or Memory first")
                    } else {
                        hint(b, why_not)
                    })
                    .into_any_element()
                }
            })
            .child(act(
                ("sync-change", i),
                Some(g::EDIT),
                "Change…",
                free,
                cx,
                move |d, _| d.desktop.sync_action(SyncAction::Change(i)),
            ));
        // On a narrow window the actions drop under the folder name.
        let header = row()
            .gap_x_3()
            .gap_y_1()
            .flex_wrap()
            .child(
                column()
                    .id(("sync-name", i))
                    .flex_1()
                    .min_w(px(180.))
                    .tooltip(crate::inventory::tip(&r.full))
                    .child(text(r.display.clone()).font_weight(FontWeight::SEMIBOLD))
                    .when(r.display != r.full, |d| d.child(note(r.full.clone()))),
            )
            .child(controls);

        let (omp_text, _) = r.cells.omp_text();
        let (s_text, _) = r.cells.sessions_text();
        let (m_text, _) = r.cells.memory_text();
        let choose = r.cells.sessions_choosable() && free;
        let (omp_next, sessions_next, memory_next) = (!r.omp_on, !r.sessions_on, !r.memory_on);
        let parts = column()
            .gap_2()
            .child(part(
                ("sync-omp", i),
                ".omp folder",
                r.omp_on,
                r.cells.omp_usable(),
                omp_text,
                cx,
                move |d, _| d.desktop.sync_action(SyncAction::SetOmp(i, omp_next)),
            ))
            .child(
                part(
                    ("sync-sessions", i),
                    "Sessions",
                    r.sessions_on,
                    r.cells.sessions_usable(),
                    s_text,
                    cx,
                    move |d, _| {
                        d.desktop
                            .sync_action(SyncAction::SetSessions(i, sessions_next))
                    },
                )
                .child(hint(
                    act(
                        ("sync-choose", i),
                        None,
                        "Choose…",
                        choose,
                        cx,
                        move |d, _| d.desktop.sync_action(SyncAction::ChooseSessions(i)),
                    ),
                    "Pick which sessions are backed up (new ones are included)",
                )),
            )
            .child(part(
                ("sync-memory", i),
                "Memory",
                r.memory_on,
                r.cells.memory_usable(),
                m_text,
                cx,
                move |d, _| d.desktop.sync_action(SyncAction::SetMemory(i, memory_next)),
            ));

        let last = match &r.last {
            LastView::Never => fact("Last backup", label("never")),
            LastView::At { text, tip, skipped } => {
                let hue = if skipped.is_empty() { 0x7ee0a1 } else { GOLD };
                let mut line_ = row()
                    .gap_2()
                    .flex_wrap()
                    .child(badge(text.clone(), hue))
                    .child(label(tip.clone()));
                if !skipped.is_empty() {
                    let n = skipped.len();
                    line_ = line_.child(badge(
                        format!("{n} file{} skipped", if n == 1 { "" } else { "s" }),
                        GOLD,
                    ));
                }
                fact("Last backup", line_)
            }
            LastView::Failed(e) => row()
                .gap_2()
                .child(icon(g::ALERT).text_color(rgb(DANGER)))
                .child(danger(format!("Last backup failed: {e}"))),
        };
        let skipped = match &r.last {
            LastView::At { skipped, .. } if !skipped.is_empty() => Some(skipped.join("\n")),
            _ => None,
        };
        block()
            .child(header)
            .child(section("BACKUP CONTENTS"))
            .child(parts)
            .children(part_notes(&r.cells))
            .child(last)
            .when_some(skipped, |c, s| c.child(alert("Files skipped", s, GOLD)))
            .children(r.busy.as_ref().and_then(|p| bar(p.fraction)))
    }
}

/// Why a part cannot be backed up (a missing, global or symlinked `.omp`, no sessions, every
/// session left out) and where the memory comes from, one line per part.
pub(super) fn part_notes(cells: &Cells) -> Option<Div> {
    let mut lines: Vec<(String, bool)> = Vec::new();
    if let (false, (_, Some(why))) = (cells.omp_usable(), cells.omp_text()) {
        lines.push((format!(".omp folder: {why}"), true));
    }
    if let (false, (_, Some(why))) = (cells.sessions_usable(), cells.sessions_text()) {
        lines.push((format!("Sessions: {why}"), true));
    }
    match (cells.memory_usable(), cells.memory_text()) {
        (false, (_, Some(why))) => lines.push((format!("Memory: {why}"), true)),
        (true, (_, Some(dir))) => lines.push((format!("Memory folder: {dir}"), false)),
        _ => {}
    }
    if lines.is_empty() {
        return None;
    }
    let mut c = column().gap_1();
    for (text, problem) in lines {
        let line = label(text).text_size(px(12.));
        c = c.child(if problem {
            line.text_color(rgb(GOLD))
        } else {
            line
        });
    }
    Some(c)
}

/// `[switch] label  size`; the switch keeps showing the stored state but is disabled when
/// `usable` is false (nothing to back up).
pub(super) fn part(
    id: (&'static str, usize),
    title: &'static str,
    checked: bool,
    usable: bool,
    size: String,
    cx: &Context<Deck>,
    f: impl Fn(&mut Deck, &mut Context<Deck>) + 'static,
) -> Div {
    item(false)
        .child(on(switch(id, checked, usable), usable, cx, f))
        .child(
            row()
                .flex_1()
                .min_w(px(104.))
                .flex_wrap()
                .child(text(title).font_weight(FontWeight::SEMIBOLD))
                .child(note(size)),
        )
}

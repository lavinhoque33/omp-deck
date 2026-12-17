//! The dialogs of the project sync: folder prompt, the sidebar's backup dialog, the restore
//! dialog (pick, confirm with conflicts, report), the cloud backup manager, the session chooser.

use super::act;
use super::backup_dialogs::{ask, delete_summary};
use super::sync_page::{part, part_notes};
use super::widgets::*;
use crate::{
    Deck,
    chrome::{ink as rgb, *},
};
use desktop::backups::{
    BackupAnswer, CONFLICT_CHOICES, ConflictChoice, ConflictRow, ListState, PLAN_LIST_MAX,
    PathAnswer, PathPurpose, PlanView, ReportView, RestoreAction, RestoreStep, SessionsAnswer,
    SyncManagerAction, SyncManagerStep, SyncPart, TargetStatus, age_label, human_size,
    report_has_problems,
};
use gpui::{prelude::*, *};

const OK: u32 = 0x7ee0a1;

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// A red box: what the restore overwrites.
fn danger_box(title: String, names: &[String], total: usize, note_text: String) -> Div {
    let mut b = alert(title, note_text, DANGER);
    for n in names {
        b = b.child(
            div()
                .text_color(rgb(INK))
                .text_size(px(12.))
                .child(format!("• {n}")),
        );
    }
    let more = total.saturating_sub(names.len());
    if more > 0 {
        b = b.child(label(format!("… and {more} more")).text_size(px(12.)));
    }
    b
}

/// A gold list of what will not be written.
fn warn_list(title: &'static str, items: &[String]) -> Option<Div> {
    if items.is_empty() {
        return None;
    }
    let mut c = alert(
        title,
        format!("{} item{}", items.len(), plural(items.len())),
        GOLD,
    );
    for it in items.iter().take(PLAN_LIST_MAX) {
        c = c.child(
            div()
                .text_color(rgb(INK))
                .text_size(px(12.))
                .child(format!("• {it}")),
        );
    }
    if items.len() > PLAN_LIST_MAX {
        c = c
            .child(label(format!("… and {} more", items.len() - PLAN_LIST_MAX)).text_size(px(12.)));
    }
    Some(c)
}

/// Three compact pills; `pick` is called with the clicked choice.
fn pills(
    key: &'static str,
    base: usize,
    current: Option<ConflictChoice>,
    cx: &Context<Deck>,
    pick: impl Fn(&mut Deck, ConflictChoice) + Clone + 'static,
) -> Div {
    let mut r = row().gap_1().flex_wrap();
    for (k, (choice, text, tip)) in CONFLICT_CHOICES.into_iter().enumerate() {
        let selected = current == Some(choice);
        let pick = pick.clone();
        // The choice that replaces a local session is drawn in red once picked.
        let tone = if choice == ConflictChoice::Overwrite {
            DANGER
        } else {
            BLUE
        };
        r = r.child(hint(
            on(
                chip_toned((key, base * 3 + k), text, selected, true, tone),
                !selected,
                cx,
                move |d, _| pick(d, choice),
            ),
            tip,
        ));
    }
    r
}

/// What `choice` does, spelled out under its pills (red for the one that replaces).
fn choice_effect(choice: ConflictChoice) -> Div {
    let (_, _, tip) = CONFLICT_CHOICES
        .into_iter()
        .find(|(c, _, _)| *c == choice)
        .unwrap_or(CONFLICT_CHOICES[0]);
    let line = label(tip).text_size(px(12.));
    if choice == ConflictChoice::Overwrite {
        line.text_color(rgb(DANGER))
    } else {
        line
    }
}

fn conflict_card(i: usize, c: &ConflictRow, cx: &Context<Deck>) -> Div {
    let now_newer_backup = c.backup_unix > c.local_unix;
    let now_newer_local = c.local_unix > c.backup_unix;
    let id = c.id.clone();
    let mut times = details();
    for (text, unix, newer) in [
        ("BACKUP VERSION", c.backup_unix, now_newer_backup),
        ("LOCAL VERSION", c.local_unix, now_newer_local),
    ] {
        let age = age_label(unix);
        times = times.child(if newer {
            detail(text, format!("{age} · Newer"), TEAL)
        } else {
            detail(text, age, INK)
        });
    }
    let replaces = c.choice == ConflictChoice::Overwrite;
    column()
        .gap_2()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(rgb(if replaces { DANGER } else { LINE }))
        .bg(rgb(SURFACE))
        .flex_shrink_0()
        .child(
            row()
                .gap_2()
                .child(
                    text(c.title.clone())
                        .id(("sync-conf-title", i))
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .tooltip(crate::inventory::tip(&format!(
                            "{}\nSession {}",
                            c.title, c.id
                        ))),
                )
                .when(c.running, |r| r.child(badge("Running", OK))),
        )
        .child(times)
        .when_some(c.local_dir.as_ref(), |d, dir| {
            d.child(fact("Local folder", note(dir.clone())))
        })
        .child(pills(
            "sync-conf",
            i,
            Some(c.choice),
            cx,
            move |d, choice| d.desktop.sync_restore_choice(Some(&id), choice),
        ))
        .child(choice_effect(c.choice))
        .when(replaces && c.running, |col| {
            col.child(
                label("This session is running: it is stopped and its tab closed.")
                    .text_size(px(12.))
                    .text_color(rgb(DANGER)),
            )
        })
}

fn conflicts_section(plan: &PlanView, cx: &Context<Deck>) -> Option<Div> {
    let rows: Vec<&ConflictRow> = plan.included_conflicts().collect();
    let all = rows.first()?.choice;
    let uniform = rows.iter().all(|c| c.choice == all);
    let mut s = group(
        g::LIST,
        format!("{} session conflict{}", rows.len(), plural(rows.len())),
        "These backed-up sessions have the same ID as a local session. Choose what to do with each match.",
    )
        .child(
            row()
                .gap_2()
                .flex_wrap()
                .child(section("SET ALL"))
                .child(pills(
                    "sync-conf-all",
                    0,
                    uniform.then_some(all),
                    cx,
                    |d, choice| d.desktop.sync_restore_choice(None, choice),
                )),
        )
        .children(uniform.then(|| choice_effect(all)))
        .when(!uniform, |s| {
            s.child(label("Mixed: each session below has its own choice.").text_size(px(12.)))
        });
    let mut list = column().gap_2();
    for (i, c) in rows.into_iter().enumerate() {
        list = list.child(conflict_card(i + 1, c, cx));
    }
    s = s.child(scroll_list("sync-conflicts", 260., list));
    Some(s)
}

fn confirm_body(plan: &PlanView, cx: &Context<Deck>) -> Div {
    let mut b = column().gap_3().child(
        group(
            g::FOLDER_OPEN,
            "Target · local project folder",
            "Nothing is written until you confirm this restore.",
        )
        .child(value(plan.target.clone()).font_family("monospace"))
        .when(plan.create_target, |d| {
            d.child(row().child(badge("Folder will be created", GOLD)))
        }),
    );
    if !plan.any_work() {
        b = b.child(alert(
            "Nothing would be written",
            "Choose sessions to restore, or cancel and reopen the restore with different parts.",
            GOLD,
        ));
    }
    let mut changes = group(
        g::RESTORE,
        "What will change",
        "Review the files and sessions affected by this backup.",
    );
    if plan.omp_danger() {
        let t = plan.omp_overwritten_total;
        changes = changes.child(danger_box(
            format!(
                "{t} file{} in the existing .omp will be overwritten",
                plural(t)
            ),
            &plan.omp_overwritten,
            t,
            format!(
                "Other files are kept. Overwritten files are first copied to {}.",
                plan.safety
            ),
        ));
    } else if plan.omp_added > 0 {
        let n = plan.omp_added;
        changes = changes.child(fact(
            ".omp",
            badge(format!("{n} file{} added", plural(n)), OK),
        ));
    }
    if plan.omp_danger() && plan.omp_added > 0 {
        changes = changes.child(note(format!(
            "{} more .omp file(s) will be added.",
            plan.omp_added
        )));
    }
    if plan.memory_danger() {
        let n = plan.memory_overwritten.len();
        changes = changes.child(danger_box(
            format!(
                "This folder already has omp memory: {n} file{} will be overwritten (copies saved first)",
                plural(n)
            ),
            &plan.memory_overwritten,
            n,
            format!("Overwritten files are first copied to {}.", plan.safety),
        ));
    } else if plan.memory_added > 0 {
        let n = plan.memory_added;
        changes = changes.child(fact(
            "Memory",
            badge(format!("{n} file{} added", plural(n)), OK),
        ));
    }
    if let Some(n) = plan.sessions {
        let included = plan.included();
        let (text, tone) = if included == 0 {
            ("none selected".to_owned(), GOLD)
        } else if included < n {
            (format!("{included} of {n} sessions"), TEAL)
        } else {
            (format!("{n} session{}", plural(n)), TEAL)
        };
        changes = changes.child(fact(
            "Sessions",
            row().gap_2().child(badge(text, tone)).child(act(
                "sync-rc-choose",
                None,
                "Choose…",
                true,
                cx,
                |d, _| d.desktop.sync_restore_action(RestoreAction::ChooseSessions),
            )),
        ));
        let fresh = included.saturating_sub(plan.included_conflicts().count());
        if fresh > 0 {
            changes = changes.child(fact(
                "Added",
                row()
                    .gap_2()
                    .child(badge(format!("{fresh} session{}", plural(fresh)), TEAL))
                    .child(label("alongside the existing ones").text_size(px(12.))),
            ));
        }
    }
    b = b.child(changes);
    let n = plan.sessions_overwritten();
    if n > 0 {
        b = b.child(danger_box(
            format!("{n} local session{} will be replaced by the backup", plural(n)),
            &[],
            0,
            "Copies are saved to OmpDeck's restore-safety folder first; running ones are stopped and their tabs closed."
                .to_owned(),
        ));
    }
    b = b
        .children(conflicts_section(plan, cx))
        .children(warn_list(
            ".omp files that will NOT be written:",
            &plan.omp_skipped,
        ))
        .children(warn_list(
            "Memory files that will NOT be written:",
            &plan.memory_skipped,
        ));
    let problems: Vec<String> = plan
        .session_problems
        .iter()
        .filter(|(id, _)| !plan.excluded.contains(id))
        .map(|(_, text)| text.clone())
        .collect();
    b.children(warn_list("Sessions that cannot be restored:", &problems))
}

fn report_body(r: &ReportView) -> Div {
    let mut b = column()
        .gap_3()
        .child(group(g::LIST, "Restore summary", r.summary.clone()));
    if !r.failures.is_empty() {
        let mut failures = alert(
            "Sessions could not be restored",
            format!("{} session{}", r.failures.len(), plural(r.failures.len())),
            DANGER,
        );
        for (name, why) in &r.failures {
            failures = failures.child(text(format!("• {name}: {why}")));
        }
        b = b.child(failures);
    }
    b = b.children(warn_list("These .omp files were not written:", &r.notes));
    if let Some(e) = &r.memory_error {
        b = b.child(alert("Memory was not restored", e.clone(), GOLD));
    }
    b.children(warn_list(
        "These memory files were not written:",
        &r.memory_notes,
    ))
}

fn selected_version(v: &desktop::backups::RestoreView<'_>) -> Option<Div> {
    let dlg = v.dialog;
    let ver = dlg.version()?;
    Some(
        group(
            g::CLOUD,
            "Selected backup version",
            format!("Source · {}", v.place),
        )
        .child(
            details()
                .child(detail("VERSION", ver.when.clone(), INK))
                .child(detail("SIZE", human_size(ver.bytes), TEAL))
                .child(detail("CONTENTS", ver.summary.clone(), INK)),
        ),
    )
}

impl Deck {
    pub(super) fn sync_dialogs(&self, cx: &Context<Self>) -> Div {
        let mut layer = div().absolute().inset_0();
        // Bottom to top, as the legacy dialogs are drawn.
        for modal in [
            self.sync_backup_modal(cx),
            self.sync_restore_modal(cx),
            self.sync_manager_modal(cx),
            self.sync_sessions_modal(cx),
            self.sync_path_modal(cx),
        ]
        .into_iter()
        .flatten()
        {
            layer = layer.child(modal);
        }
        layer
    }

    fn sync_path_modal(&self, cx: &Context<Self>) -> Option<Div> {
        let p = self.desktop.sync_path()?;
        let input = self.backups.path.clone()?;
        let (title, confirm, glyph) = match p.purpose {
            PathPurpose::Add => ("Add project folder", "Add", g::FOLDER_PLUS),
            PathPurpose::Change(_) => ("Change project folder", "Change", g::EDIT),
        };
        let ok = !p.text.trim().is_empty() && !p.checking;
        let mut body = column().gap_3().child(
            group(
                g::FOLDER,
                "Local folder",
                "Enter an absolute path or a path starting with ~/.",
            )
            .child(section("FOLDER PATH"))
            .child(field(&input, None)),
        );
        if p.checking {
            body = body.child(label("Checking folder…").text_size(px(12.)));
        } else if let Some(e) = &p.error {
            body = body.child(alert("Folder unavailable", e.clone(), DANGER));
        }
        Some(modal(
            "sync-path-body",
            640.,
            glyph,
            title,
            "Manual path entry · no system folder picker available",
            BLUE,
            None,
            body,
            row()
                .child(act("sync-path-cancel", None, "Cancel", true, cx, |d, _| {
                    d.desktop.sync_path_answer(PathAnswer::Cancel)
                }))
                .child(primary(
                    "sync-path-ok",
                    None,
                    confirm,
                    ok,
                    BLUE,
                    cx,
                    |d, _| {
                        if let Some(text) = d.desktop.sync_path().map(|p| p.text.clone()) {
                            d.desktop.sync_path_answer(PathAnswer::Confirm(text));
                        }
                    },
                )),
        ))
    }

    fn sync_backup_modal(&self, cx: &Context<Self>) -> Option<Div> {
        let v = self.desktop.sync_backup()?;
        let d = v.dialog;
        let cells = &v.cells;
        let any = (d.omp && cells.omp_usable())
            || (d.sessions && cells.sessions_usable())
            || (d.memory && cells.memory_usable());
        let can_run = any && !v.busy;
        let (omp_text, _) = cells.omp_text();
        let (s_text, _) = cells.sessions_text();
        let (m_text, _) = cells.memory_text();
        let (omp_next, sessions_next, memory_next) = (!d.omp, !d.sessions, !d.memory);
        let keep_next = !d.keep;
        let choose = cells.sessions_choosable() && !v.busy;
        let mut contents = group(
            g::LIST,
            "Backup contents",
            "Turn on the project data you want to include in this upload.",
        )
        .child(part(
            ("sync-bk-omp", 0),
            ".omp folder",
            d.omp,
            cells.omp_usable(),
            omp_text,
            cx,
            move |d, _| d.desktop.sync_backup_part(SyncPart::Omp, omp_next),
        ))
        .child(
            part(
                ("sync-bk-sessions", 0),
                "Sessions",
                d.sessions,
                cells.sessions_usable(),
                s_text,
                cx,
                move |d, _| {
                    d.desktop
                        .sync_backup_part(SyncPart::Sessions, sessions_next)
                },
            )
            .child(act(
                "sync-bk-choose",
                None,
                "Choose…",
                choose,
                cx,
                |d, _| d.desktop.sync_backup_answer(BackupAnswer::ChooseSessions),
            )),
        )
        .child(part(
            ("sync-bk-memory", 0),
            "Memory",
            d.memory,
            cells.memory_usable(),
            m_text,
            cx,
            move |d, _| d.desktop.sync_backup_part(SyncPart::Memory, memory_next),
        ));
        contents = contents.children(part_notes(cells));
        if v.excluded > 0 {
            contents = contents.child(note(format!(
                "{} session{} excluded from this backup",
                v.excluded,
                plural(v.excluded),
            )));
        }
        let mut body = column()
            .gap_3()
            .child(
                group(g::FOLDER, "Source · local project", d.display.clone())
                    .child(value(d.path.display().to_string()).font_family("monospace")),
            )
            .child(contents)
            .child(
                group(
                    g::CLOUD,
                    format!("Destination · {}", v.account.place),
                    desktop::backups::destination_note(v.account.destination),
                )
                .child(hint(
                    on(
                        check("sync-bk-keep", d.keep, true, "Keep this folder in Sync"),
                        true,
                        cx,
                        move |d, _| d.desktop.sync_backup_keep(keep_next),
                    ),
                    "Adds the folder to the Sync page so it is backed up automatically",
                )),
            );
        if !any && !v.busy {
            body = body.child(alert(
                "Nothing selected",
                "Turn on .omp, Sessions or Memory first.",
                GOLD,
            ));
        }
        if v.busy {
            body = body.child(alert(
                "Another job is running",
                "Wait for the project backup or restore to finish.",
                GOLD,
            ));
        }
        Some(modal(
            "sync-backup-body",
            760.,
            g::UPLOAD,
            "Back up project",
            "Choose what to upload and whether to keep this folder in Sync",
            BLUE,
            None,
            body,
            row()
                .child(act("sync-bk-cancel", None, "Cancel", true, cx, |d, _| {
                    d.desktop.sync_backup_answer(BackupAnswer::Cancel)
                }))
                .child(primary(
                    "sync-bk-run",
                    Some(g::UPLOAD),
                    "Back up now",
                    can_run,
                    BLUE,
                    cx,
                    |d, _| d.desktop.sync_backup_answer(BackupAnswer::Run),
                )),
        ))
    }

    fn sync_restore_modal(&self, cx: &Context<Self>) -> Option<Div> {
        let v = self.desktop.sync_restore()?;
        if let Some(q) = v.delete {
            return Some(ask(
                "sync-restore-delete",
                &q.title,
                &q.body,
                &q.confirm_label,
                q.danger,
                cx,
                |d, yes| d.desktop.sync_restore_delete(yes),
            ));
        }
        let dlg = v.dialog;
        let (primary_label, can_primary, danger_step, action) = match &dlg.step {
            RestoreStep::Pick => (
                "Continue",
                dlg.can_continue(v.lane_busy),
                false,
                RestoreAction::Continue,
            ),
            RestoreStep::Preparing => ("Continue", false, false, RestoreAction::Continue),
            RestoreStep::Confirm(p) => (
                // The button says what it does when files or sessions get replaced.
                if p.danger() {
                    "Overwrite and restore"
                } else {
                    "Restore"
                },
                p.any_work(),
                p.danger(),
                RestoreAction::Confirm,
            ),
            RestoreStep::Applying => ("Restore", false, false, RestoreAction::Confirm),
            RestoreStep::Report(_) => ("Close", true, false, RestoreAction::Close),
        };
        let (subtitle, tone) = match &dlg.step {
            RestoreStep::Pick => ("Pick a backup, a folder and what to bring back", BLUE),
            RestoreStep::Preparing => ("Downloading and checking the backup", BLUE),
            RestoreStep::Confirm(p) if p.danger() => {
                ("Existing files or sessions will be replaced", DANGER)
            }
            RestoreStep::Confirm(_) => ("Review before anything is written", BLUE),
            RestoreStep::Applying => ("Writing files to the target folder", BLUE),
            RestoreStep::Report(r) if report_has_problems(r) => ("Restored with problems", GOLD),
            RestoreStep::Report(_) => ("Restore finished", OK),
        };
        let glyph = match &dlg.step {
            RestoreStep::Confirm(p) if p.danger() => g::ALERT,
            RestoreStep::Report(r) if report_has_problems(r) => g::ALERT,
            RestoreStep::Report(_) => g::OK,
            _ => g::RESTORE,
        };
        let wait = |fallback: &str| {
            let (text, fraction) = v
                .progress
                .as_ref()
                .map_or((fallback.to_owned(), None), |p| {
                    (p.label.clone(), p.fraction)
                });
            column().child(progress(text, fraction))
        };
        let stage = match &dlg.step {
            RestoreStep::Pick | RestoreStep::Preparing => 0,
            RestoreStep::Confirm(_) | RestoreStep::Applying => 1,
            RestoreStep::Report(_) => 2,
        };
        let content = match &dlg.step {
            RestoreStep::Pick => self.restore_pick_body(&v, cx),
            RestoreStep::Preparing => wait("Downloading and checking the backup…"),
            RestoreStep::Confirm(plan) => column()
                .gap_3()
                .children(selected_version(&v))
                .child(confirm_body(plan, cx)),
            RestoreStep::Applying => wait(if dlg.cancelling {
                "Stopping after the current item…"
            } else {
                "Restoring…"
            })
            .child(note("Cancel stops after the current item.")),
            RestoreStep::Report(r) => report_body(r),
        };
        let report = matches!(dlg.step, RestoreStep::Report(_));
        let cancelling = dlg.cancelling && matches!(dlg.step, RestoreStep::Applying);
        let primary_tone = if danger_step { DANGER } else { BLUE };
        let mut footer = row();
        if !report {
            footer = footer.child(act(
                "sync-rc-cancel",
                None,
                "Cancel",
                !cancelling,
                cx,
                |d, _| d.desktop.sync_restore_action(RestoreAction::Cancel),
            ));
        }
        footer = footer.child(primary(
            "sync-rc-go",
            None,
            primary_label,
            can_primary,
            primary_tone,
            cx,
            move |d, _| {
                d.desktop.sync_restore_action(match action {
                    RestoreAction::Continue => RestoreAction::Continue,
                    RestoreAction::Confirm => RestoreAction::Confirm,
                    _ => RestoreAction::Close,
                })
            },
        ));
        Some(modal(
            match &dlg.step {
                RestoreStep::Pick => "sync-restore-source",
                RestoreStep::Preparing => "sync-restore-prepare",
                RestoreStep::Confirm(_) => "sync-restore-review",
                RestoreStep::Applying => "sync-restore-apply",
                RestoreStep::Report(_) => "sync-restore-report",
            },
            840.,
            glyph,
            "Restore project",
            subtitle,
            tone,
            Some(steps(
                &["Source & target", "Review & restore", "Result"],
                stage,
            )),
            content,
            footer,
        ))
    }

    fn restore_pick_body(&self, v: &desktop::backups::RestoreView<'_>, cx: &Context<Self>) -> Div {
        let dlg = v.dialog;
        let place = &v.place;
        let mut b = column().gap_3();
        if let Some(e) = &dlg.error {
            b = b.child(alert("Could not prepare this restore", e.clone(), DANGER));
        }
        let projects = match &dlg.list {
            ListState::Loading => return b.child(progress("Loading project backups…", None)),
            ListState::Failed(e) => {
                return b
                    .child(alert("Could not load project backups", e.clone(), DANGER))
                    .child(row().child(act(
                        "sync-rc-retry",
                        Some(g::REFRESH),
                        "Retry",
                        true,
                        cx,
                        |d, _| d.desktop.sync_restore_action(RestoreAction::Retry),
                    )));
            }
            ListState::Ready(p) if p.is_empty() => {
                return b.child(group(
                    g::CLOUD,
                    "No project backups yet",
                    if dlg.target_fixed {
                        format!("No backups of this folder on {place} yet.")
                    } else {
                        format!("No project backups on {place} yet.")
                    },
                ));
            }
            ListState::Ready(projects) => projects,
        };
        let mut projects_list = column().gap_2();
        for (pi, p) in projects.iter().enumerate() {
            let open = dlg.sel.is_some_and(|(s, _)| s == pi);
            let host = if p.this_pc {
                format!("{} · This PC", p.host)
            } else {
                p.host.clone()
            };
            let newest = p.versions.first().map_or("", |v| v.when.as_str());
            let head = on(
                item(open)
                    .id(("sync-rp", pi))
                    .tooltip(crate::inventory::tip(&format!("{}\n{}", p.name, p.path)))
                    .when(!open, |d| {
                        d.cursor_pointer()
                            .hover(|s| s.border_color(rgb(crate::chrome::HOVER_LINE)))
                    })
                    .child(marker(open))
                    .child(
                        column()
                            .flex_1()
                            .gap_1()
                            .child(text(p.name.clone()).font_weight(FontWeight::SEMIBOLD))
                            .child(note(p.path.clone()))
                            .child(note(host).text_color(rgb(BLUE)))
                            .when(!open, |c| c.child(note(format!("Newest · {newest}")))),
                    ),
                !open,
                cx,
                move |d, _| d.desktop.sync_restore_action(RestoreAction::Select(pi, 0)),
            );
            let mut project = column().gap_2().flex_shrink_0().child(head);
            if open {
                let mut list = column()
                    .gap_2()
                    .pl_3()
                    .border_l_1()
                    .border_color(rgb(LINE))
                    .child(section("AVAILABLE VERSIONS"));
                for (vi, ver) in p.versions.iter().enumerate() {
                    let sel = dlg.sel == Some((pi, vi));
                    let pick = on(
                        item(sel)
                            .id(("sync-rv", pi * 1000 + vi))
                            .flex_1()
                            .when(!sel, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.border_color(rgb(crate::chrome::HOVER_LINE)))
                            })
                            .child(marker(sel))
                            .child(
                                column()
                                    .flex_1()
                                    .gap_1()
                                    .child(text(ver.when.clone()).font_weight(FontWeight::SEMIBOLD))
                                    .child(note(ver.summary.clone()))
                                    .child(
                                        row()
                                            .flex_wrap()
                                            .gap_1()
                                            .when(vi == 0, |r| r.child(badge("Latest", TEAL)))
                                            .child(badge(human_size(ver.bytes), TEAL)),
                                    ),
                            ),
                        !sel,
                        cx,
                        move |d, _| d.desktop.sync_restore_action(RestoreAction::Select(pi, vi)),
                    );
                    list = list.child(row().gap_2().child(pick).child(hint(
                        on(
                            tool(
                                ("sync-rv-del", pi * 1000 + vi),
                                g::TRASH,
                                !v.lane_busy,
                                DANGER,
                            ),
                            !v.lane_busy,
                            cx,
                            move |d, _| {
                                d.desktop.sync_restore_action(RestoreAction::Delete(pi, vi))
                            },
                        ),
                        &if v.lane_busy {
                            "Another project job is running".to_owned()
                        } else {
                            format!("Delete this backup from {place}")
                        },
                    )));
                }
                project = project.child(list);
            }
            projects_list = projects_list.child(project);
        }
        let source = column()
            .gap_3()
            .flex_1()
            .min_w(px(330.))
            .child(
                group(
                    g::CLOUD,
                    format!("Source · {place}"),
                    "Choose a project and the version to restore.",
                )
                .child(scroll_list("sync-rp-list", 304., projects_list)),
            )
            .children(selected_version(v));
        let mut target = group(
            g::FOLDER_OPEN,
            "Target · local project folder",
            if dlg.target_fixed {
                "Restore into the project you opened this dialog from."
            } else {
                "Choose where to restore. The folder can be new or already exist."
            },
        );
        if dlg.target_fixed {
            target = target.child(value(dlg.target.clone()).font_family("monospace"));
        } else if let Some(input) = &self.backups.target {
            let mut r = row().gap_2().child(field(input, None).flex_1());
            if dlg.picker {
                r = r.child(act(
                    "sync-rc-browse",
                    Some(g::FOLDER_OPEN),
                    if dlg.picking {
                        "Waiting…"
                    } else {
                        "Browse…"
                    },
                    !dlg.picking,
                    cx,
                    |d, _| d.desktop.sync_restore_action(RestoreAction::Browse),
                ));
            }
            target = target.child(r);
        }
        if dlg.target_status == TargetStatus::Missing && !dlg.target.trim().is_empty() {
            target = target.child(alert(
                "New folder",
                "This folder does not exist yet; it will be created.",
                GOLD,
            ));
        } else if dlg.target_status == TargetStatus::Exists && !dlg.target.trim().is_empty() {
            target = target.child(note(
                "This folder exists. You’ll review what would be overwritten before anything is written.",
            ));
        }
        let (has_omp, has_sessions, has_memory) =
            dlg.version().map_or((false, false, false), |v| {
                (v.has_omp, v.has_sessions, v.has_memory)
            });
        let sessions_ok = has_sessions && dlg.omp_available;
        let (omp, sessions, memory) = (!dlg.omp, !dlg.sessions, !dlg.memory);
        let mut parts = group(
            g::LIST,
            "Restore contents",
            "Choose which parts of the version to bring back.",
        )
        .child(
            row()
                .gap_4()
                .flex_wrap()
                .child(on(
                    check("sync-rp-omp", dlg.omp, has_omp, ".omp folder"),
                    has_omp,
                    cx,
                    move |d, _| d.desktop.sync_restore_part(SyncPart::Omp, omp),
                ))
                .child(on(
                    check("sync-rp-sessions", dlg.sessions, sessions_ok, "Sessions"),
                    sessions_ok,
                    cx,
                    move |d, _| d.desktop.sync_restore_part(SyncPart::Sessions, sessions),
                ))
                .child(on(
                    check("sync-rp-memory", dlg.memory, has_memory, "Memory"),
                    has_memory,
                    cx,
                    move |d, _| d.desktop.sync_restore_part(SyncPart::Memory, memory),
                )),
        );
        if has_sessions && !dlg.omp_available {
            parts = parts.child(note(
                "Sessions need omp, which was not found on this computer.",
            ));
        }
        if dlg.version().is_some() {
            let missing: Vec<&str> = [
                (has_omp, ".omp folder"),
                (has_sessions, "sessions"),
                (has_memory, "memory"),
            ]
            .into_iter()
            .filter(|(has, _)| !has)
            .map(|(_, name)| name)
            .collect();
            if !missing.is_empty() {
                parts = parts.child(note(format!("This backup has no {}.", missing.join(", "))));
            }
        }
        b = b.child(
            row()
                .flex_shrink_0()
                .items_start()
                .flex_wrap()
                .gap_3()
                .child(source)
                .child(
                    column()
                        .w(px(260.))
                        .max_w_full()
                        .flex_grow(1.)
                        .gap_3()
                        .child(target)
                        .child(parts),
                ),
        );
        // Why Continue is disabled, in the order the user fixes it.
        if !dlg.can_continue(v.lane_busy) {
            let why = if v.lane_busy {
                "Another project job is running; wait for it to finish."
            } else if dlg.version().is_none() {
                "Pick a backup version to continue."
            } else if dlg.target.trim().is_empty() {
                "Enter the folder to restore into to continue."
            } else {
                "Turn on at least one part to restore to continue."
            };
            b = b.child(alert("Before you continue", why, GOLD));
        }
        b
    }

    fn sync_manager_modal(&self, cx: &Context<Self>) -> Option<Div> {
        let m = self.desktop.sync_manager()?;
        let dlg = m.dialog;
        let place = m.place.clone();
        let (selected, bytes) = dlg.totals();
        let step = dlg.step;
        let ready = matches!(dlg.list, ListState::Ready(_));
        let (primary_label, can_primary, tone, stage) = match step {
            SyncManagerStep::Browse => (
                "Delete permanently…",
                selected > 0 && !m.lane_busy && ready,
                BLUE,
                0,
            ),
            SyncManagerStep::Confirm => ("Delete permanently", true, DANGER, 1),
            SyncManagerStep::Deleting => ("Delete permanently", false, DANGER, 2),
        };
        let cancel_label = match (step, &dlg.list) {
            (SyncManagerStep::Browse, ListState::Failed(_)) => "Close",
            (SyncManagerStep::Browse, ListState::Ready(g)) if g.is_empty() => "Close",
            (SyncManagerStep::Confirm, _) => "Back",
            _ => "Cancel",
        };
        let mut body = column().gap_3();
        let refresh = |id, label, enabled| {
            act(id, Some(g::REFRESH), label, enabled, cx, |d, _| {
                d.desktop.sync_manager_action(SyncManagerAction::Refresh)
            })
        };
        let mut footer = row();
        match step {
            SyncManagerStep::Browse => match &dlg.list {
                ListState::Loading => body = body.child(progress("Loading project backups…", None)),
                ListState::Failed(e) => {
                    body = body
                        .child(alert("Could not load project backups", e.clone(), DANGER))
                        .child(row().child(refresh("syncm-retry", "Retry", true)));
                }
                ListState::Ready(groups) => {
                    if groups.is_empty() {
                        body = body.child(group(
                            g::CLOUD,
                            "No project backups",
                            format!("No backups on {place}."),
                        ));
                    } else {
                        let mut list = column().gap_3();
                        let mut gi = 0;
                        for project in groups.chunk_by(|a, b| a.name == b.name && a.path == b.path)
                        {
                            let first = &project[0];
                            let mut card = group(g::FOLDER, first.name.clone(), first.path.clone());
                            for grp in project {
                                let n = grp.versions.len();
                                let all =
                                    grp.versions.iter().all(|v| dlg.checked.contains(&v.backup));
                                let mut computer = column()
                                    .gap_2()
                                    .pt_2()
                                    .border_t_1()
                                    .border_color(rgb(LINE))
                                    .child(
                                        row()
                                            .flex_wrap()
                                            .gap_2()
                                            .child(hint(
                                                on(
                                                    check(
                                                        ("syncm-g", gi),
                                                        all,
                                                        true,
                                                        grp.host.clone(),
                                                    ),
                                                    true,
                                                    cx,
                                                    move |d, _| {
                                                        d.desktop.sync_manager_action(
                                                            SyncManagerAction::ToggleGroup(
                                                                gi, !all,
                                                            ),
                                                        )
                                                    },
                                                )
                                                .flex_1(),
                                                "Select every version from this computer",
                                            ))
                                            .when(grp.this_pc, |r| r.child(badge("This PC", BLUE)))
                                            .child(badge(
                                                format!("{n} version{}", plural(n)),
                                                TEAL,
                                            )),
                                    );
                                for v in &grp.versions {
                                    let backup = v.backup;
                                    let checked = dlg.checked.contains(&backup);
                                    computer = computer.child(
                                        item(checked)
                                            .child(
                                                column()
                                                    .flex_1()
                                                    .gap_1()
                                                    .child(on(
                                                        check(
                                                            ("syncm-v", backup),
                                                            checked,
                                                            true,
                                                            v.when.clone(),
                                                        ),
                                                        true,
                                                        cx,
                                                        move |d, _| {
                                                            d.desktop.sync_manager_action(
                                                                SyncManagerAction::Toggle(
                                                                    backup, !checked,
                                                                ),
                                                            )
                                                        },
                                                    ))
                                                    .child(note(v.summary.clone()).pl_6()),
                                            )
                                            .child(badge(human_size(v.bytes), TEAL)),
                                    );
                                }
                                card = card.child(computer);
                                gi += 1;
                            }
                            list = list.child(card);
                        }
                        body = body.child(scroll_list("syncm-list", 420., list));
                    }
                    if m.lane_busy {
                        body = body.child(alert(
                            "Project job running",
                            "Wait for the other job to finish before deleting versions.",
                            GOLD,
                        ));
                    }
                    footer = footer.child(
                        row()
                            .flex_1()
                            .gap_3()
                            .flex_wrap()
                            .child(refresh(
                                if groups.is_empty() {
                                    "syncm-refresh-empty"
                                } else {
                                    "syncm-refresh"
                                },
                                "Refresh",
                                !m.lane_busy,
                            ))
                            .child(note(format!("{selected} selected · {}", human_size(bytes)))),
                    );
                }
            },
            SyncManagerStep::Confirm => {
                body = body.child(delete_summary(&place, selected, bytes));
                if let ListState::Ready(groups) = &dlg.list {
                    for grp in groups.iter().filter(|g| {
                        !g.versions.is_empty()
                            && g.versions.iter().all(|v| dlg.checked.contains(&v.backup))
                    }) {
                        let host = if grp.this_pc {
                            "this PC"
                        } else {
                            grp.host.as_str()
                        };
                        body = body.child(alert(
                            "Last backup versions selected",
                            format!("Every version of {} from {host} is selected. No backup of it will remain.", grp.name),
                            GOLD,
                        ));
                    }
                    let mut list = column().gap_2();
                    for grp in groups {
                        let host = if grp.this_pc {
                            "this PC"
                        } else {
                            grp.host.as_str()
                        };
                        for v in grp
                            .versions
                            .iter()
                            .filter(|v| dlg.checked.contains(&v.backup))
                        {
                            list = list.child(
                                item(false)
                                    .child(
                                        column()
                                            .flex_1()
                                            .child(
                                                text(grp.name.clone())
                                                    .font_weight(FontWeight::SEMIBOLD),
                                            )
                                            .child(note(format!("{host} · {}", v.when)))
                                            .child(note(grp.path.clone())),
                                    )
                                    .child(badge(human_size(v.bytes), TEAL)),
                            );
                        }
                    }
                    body = body.child(
                        group(
                            g::LIST,
                            "Selected versions",
                            "These are the cloud backups that will be deleted.",
                        )
                        .child(scroll_list("syncm-doomed", 230., list)),
                    );
                }
            }
            SyncManagerStep::Deleting => {
                let fallback = if dlg.cancelling {
                    "Stopping after the current backup…"
                } else {
                    "Deleting…"
                };
                let (text, fraction) = m
                    .progress
                    .as_ref()
                    .map_or((fallback.to_owned(), None), |p| {
                        (p.label.clone(), p.fraction)
                    });
                body = body.child(progress(text, fraction));
            }
        }
        Some(modal(
            match step {
                SyncManagerStep::Browse => "sync-manager-versions",
                SyncManagerStep::Confirm => "sync-manager-review",
                SyncManagerStep::Deleting => "sync-manager-progress",
            },
            840.,
            if stage == 0 { g::LIST } else { g::TRASH },
            "Manage project backups",
            format!("{place} · Browse versions by project and computer"),
            tone,
            Some(steps(
                &["Select versions", "Review deletion", "Delete"],
                stage,
            )),
            body,
            footer
                .child(act(
                    "syncm-cancel",
                    None,
                    cancel_label,
                    !(step == SyncManagerStep::Deleting && dlg.cancelling),
                    cx,
                    move |d, _| {
                        d.desktop
                            .sync_manager_action(if step == SyncManagerStep::Confirm {
                                SyncManagerAction::Back
                            } else {
                                SyncManagerAction::Cancel
                            })
                    },
                ))
                .child(primary(
                    "syncm-go",
                    Some(g::TRASH),
                    primary_label,
                    can_primary,
                    DANGER,
                    cx,
                    move |d, _| {
                        d.desktop
                            .sync_manager_action(if step == SyncManagerStep::Confirm {
                                SyncManagerAction::Delete
                            } else {
                                SyncManagerAction::AskDelete
                            })
                    },
                )),
        ))
    }

    fn sync_sessions_modal(&self, cx: &Context<Self>) -> Option<Div> {
        let dlg = self.desktop.sync_sessions()?;
        let input = self.backups.filter.clone()?;
        let (title, subtitle, folder, closing) = dlg.target.wording();
        let (n, bytes) = dlg.selected();
        let mut list = column().gap_2();
        let mut shown = 0usize;
        for (index, it) in dlg.visible() {
            shown += 1;
            let next = !it.on;
            list = list.child(
                item(false)
                    .when(it.on, |r| r.bg(rgb(PANEL)))
                    .child(
                        hint(
                            on(
                                check(("sync-ss", index), it.on, true, it.title.clone()),
                                true,
                                cx,
                                move |d, _| d.desktop.sync_sessions_toggle(index, next),
                            ),
                            &format!("{}\n{}", it.title, it.id),
                        )
                        .min_w(px(130.))
                        .flex_1(),
                    )
                    .child(
                        row()
                            .flex_none()
                            .gap_2()
                            .child(
                                row()
                                    .w(px(76.))
                                    .justify_end()
                                    .child(badge(it.size.clone(), TEAL)),
                            )
                            .child(note(it.age.clone()).w(px(70.)).text_align(TextAlign::Right)),
                    ),
            );
        }
        if shown == 0 {
            list = list.child(note("No session matches the filter."));
        }
        let filtered = !dlg.filter().trim().is_empty();
        let mut body = column()
            .gap_3()
            .child(group(g::FOLDER, folder, dlg.display.clone()))
            .child(
                group(
                    g::LIST,
                    "Session selection",
                    format!("{shown} of {} shown", dlg.items.len()),
                )
                .child(
                    row()
                        .gap_2()
                        .child(field(&input, None).flex_1())
                        .child(act("sync-ss-all", None, "All", true, cx, |d, _| {
                            d.desktop.sync_sessions_all(true)
                        }))
                        .child(act("sync-ss-none", None, "None", true, cx, |d, _| {
                            d.desktop.sync_sessions_all(false)
                        })),
                )
                .when(filtered, |r| {
                    r.child(note("All and None apply to the sessions the filter shows."))
                })
                .when(shown != 0, |r| {
                    r.child(
                        row()
                            .px_3()
                            .child(section("SESSION").flex_1())
                            .child(section("SIZE").w(px(76.)).text_align(TextAlign::Right))
                            .child(section("AGE").w(px(70.)).text_align(TextAlign::Right)),
                    )
                })
                .child(scroll_list("sync-ss-list", 315., list)),
            );
        if n == 0 {
            body = body.child(alert(
                "No sessions selected",
                match dlg.target {
                    desktop::backups::SessionsTarget::Restore => "No sessions will be restored.",
                    _ => "No sessions will be backed up.",
                },
                GOLD,
            ));
        }
        body = body.child(note(closing));
        Some(modal(
            "sync-sessions-body",
            800.,
            g::LIST,
            title,
            subtitle,
            BLUE,
            None,
            body,
            row()
                .child(
                    row()
                        .gap_2()
                        .flex_1()
                        .flex_wrap()
                        .child(badge(format!("{n} of {} selected", dlg.items.len()), TEAL))
                        .child(badge(human_size(bytes), GOLD)),
                )
                .child(act("sync-ss-cancel", None, "Cancel", true, cx, |d, _| {
                    d.desktop.sync_sessions_answer(SessionsAnswer::Cancel)
                }))
                .child(primary(
                    "sync-ss-save",
                    None,
                    "Save",
                    true,
                    BLUE,
                    cx,
                    |d, _| d.desktop.sync_sessions_answer(SessionsAnswer::Save),
                )),
        ))
    }
}

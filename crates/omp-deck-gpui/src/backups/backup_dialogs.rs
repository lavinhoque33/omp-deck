//! Config backup: first-connection trust, version picker, restore review and backup manager.

use super::act;
use super::widgets::*;
use crate::{
    Deck,
    chrome::{ink as rgb, *},
};
use desktop::backups::{
    BackupManagerAction, BackupManagerStep, ManagerList, Protocol, RestoreList, RestorePick,
    human_size,
};
use gpui::{prelude::*, *};

pub(super) fn ask(
    key: &'static str,
    title: &str,
    body: &str,
    confirm: &str,
    danger_tone: bool,
    cx: &Context<Deck>,
    answer: fn(&mut Deck, bool),
) -> Div {
    let tone = if danger_tone { DANGER } else { BLUE };
    modal(
        key,
        620.,
        if danger_tone { g::TRASH } else { g::ALERT },
        title.to_owned(),
        "Confirmation required",
        tone,
        None,
        column().child(alert(
            if danger_tone {
                "Permanent action"
            } else {
                "Before you continue"
            },
            body.to_owned(),
            tone,
        )),
        row()
            .child(act((key, 1usize), None, "Cancel", true, cx, move |d, _| {
                answer(d, false)
            }))
            .child(primary(
                (key, 2usize),
                None,
                confirm.to_owned(),
                true,
                tone,
                cx,
                move |d, _| answer(d, true),
            )),
    )
}

pub(super) fn delete_summary(place: &str, count: usize, bytes: u64) -> Div {
    column()
        .gap_3()
        .flex_shrink_0()
        .child(alert(
            "This can't be undone",
            "Selected backups are permanently removed from storage. They do not go to the trash.",
            DANGER,
        ))
        .child(
            details()
                .child(detail("DESTINATION", place.to_owned(), BLUE))
                .child(detail("BACKUPS TO DELETE", count.to_string(), DANGER))
                .child(detail("TOTAL SIZE", human_size(bytes), TEAL)),
        )
}

impl Deck {
    pub(super) fn backup_dialogs(&self, cx: &Context<Self>) -> Div {
        div()
            .absolute()
            .inset_0()
            .children(self.trust_modal(cx))
            .children(self.backup_manager_modal(cx))
            .children(self.backup_picker_modal(cx))
    }

    fn trust_modal(&self, cx: &Context<Self>) -> Option<Div> {
        self.desktop.backups_page()?;
        let form = self.desktop.backup_form();
        let fingerprint = form.trust.clone()?;
        let what = if form.protocol == Protocol::Sftp {
            "host key"
        } else {
            "certificate"
        };
        let idle = self.desktop.backup_card().busy.is_none();
        Some(modal(
            "bk-trust-body",
            640.,
            g::LOCK,
            "Trust this server?",
            "Verify the server's identity before saving the connection",
            GOLD,
            None,
            column()
                .gap_3()
                .child(alert(
                    "First connection",
                    format!("OmpDeck has not connected to this server before and cannot verify its {what}. Compare the fingerprint with one supplied by the server's owner (SSH: ssh-keygen -lf on the server's host key)."),
                    GOLD,
                ))
                .child(
                    group(g::LOCK, "Presented identity", "The server's key or certificate fingerprint")
                        .child(details().child(detail("SERVER", form.host.trim().to_owned(), INK)))
                        .child(section("FINGERPRINT"))
                        .child(value(fingerprint).font_family("monospace")),
                )
                .child(note("Once trusted, OmpDeck refuses this server if its identity ever changes.")),
            row()
                .child(act("bk-trust-no", None, "Cancel", true, cx, |d, _| d.desktop.backup_trust(false)))
                .child(primary("bk-trust-yes", Some(g::LOCK), "Trust server", idle, GOLD, cx,
                    |d, _| d.desktop.backup_trust(true),
                )),
        ))
    }

    fn backup_picker_modal(&self, cx: &Context<Self>) -> Option<Div> {
        let p = self.desktop.backup_picker()?;
        if let Some(q) = p.delete {
            return Some(ask(
                "bk-pick-delete",
                &q.title,
                &q.body,
                &q.confirm_label,
                q.danger,
                cx,
                |d, yes| d.desktop.backup_pick_delete(yes),
            ));
        }
        let place = p.place.clone();
        let mut body = column().gap_3();
        match &p.list {
            RestoreList::Loading => body = body.child(progress("Loading backups…", None)),
            RestoreList::Failed(err) => {
                body = body
                    .child(alert("Could not load backups", (*err).to_owned(), DANGER))
                    .child(row().child(act(
                        "bk-pick-retry",
                        Some(g::REFRESH),
                        "Retry",
                        true,
                        cx,
                        |d, _| d.desktop.backup_pick(RestorePick::Retry),
                    )));
            }
            RestoreList::Rows([]) => {
                body = body.child(group(
                    g::CLOUD,
                    "No backups yet",
                    format!("No config backups on {place}."),
                ));
            }
            RestoreList::Rows(rows) => {
                let mut list = column().gap_2();
                for (i, r) in rows.iter().enumerate() {
                    let chosen = p.selected == Some(i);
                    let pick = on(
                        item(chosen)
                            .id(("bk-pick-row", i))
                            .flex_1()
                            .when(!p.preparing, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.border_color(rgb(crate::chrome::HOVER_LINE)))
                            })
                            .child(marker(chosen))
                            .child(
                                column()
                                    .flex_1()
                                    .child(text(r.when.clone()).font_weight(FontWeight::SEMIBOLD))
                                    .child(note(r.host.clone())),
                            )
                            .when(i == 0, |r| r.child(badge("Latest", TEAL)))
                            .child(badge(r.size.clone(), GOLD)),
                        !p.preparing,
                        cx,
                        move |d, _| d.desktop.backup_pick_select(i),
                    );
                    list = list.child(row().gap_2().child(pick).child(hint(
                        on(
                            tool(("bk-pick-del", i), g::TRASH, !p.busy, DANGER),
                            !p.busy,
                            cx,
                            move |d, _| d.desktop.backup_pick(RestorePick::Delete(i)),
                        ),
                        &if p.busy {
                            "A backup job is running".to_owned()
                        } else {
                            format!("Delete this backup from {place}")
                        },
                    )));
                }
                body = body.child(
                    group(
                        g::CLOUD,
                        "Source versions",
                        format!("{place} · {} backups, newest first", rows.len()),
                    )
                    .child(scroll_list("bk-pick-list", 260., list)),
                );
                if let Some(r) = p.selected.and_then(|i| rows.get(i)) {
                    body = body.child(
                        details()
                            .child(detail("TAKEN", r.when.clone(), INK))
                            .child(detail("ORIGIN COMPUTER", r.host.clone(), INK))
                            .child(detail("BACKUP SIZE", r.size.clone(), GOLD)),
                    );
                } else if !p.preparing {
                    body = body.child(note("Pick a backup version to continue."));
                }
                body = body.child(if p.preparing {
                    progress("Downloading and checking the backup…", None)
                } else {
                    group(g::SETTINGS, "Target · this computer", "You’ll review what would be replaced or removed before confirming. Replaced files are copied to a safety folder first.")
                });
            }
        }
        let can_restore = p.selected.is_some() && !p.preparing;
        let selected = p.selected;
        Some(modal(
            "bk-pick-body",
            760.,
            g::RESTORE,
            "Restore omp config",
            format!("Choose a backup from {place}"),
            BLUE,
            Some(steps(&["Backup version", "Review & restore"], 0)),
            body,
            row()
                .child(act("bk-pick-cancel", None, "Cancel", true, cx, |d, _| {
                    d.desktop.backup_pick(RestorePick::Cancel)
                }))
                .child(primary(
                    "bk-pick-go",
                    Some(g::RESTORE),
                    "Restore…",
                    can_restore,
                    BLUE,
                    cx,
                    move |d, _| {
                        if let Some(i) = selected {
                            d.desktop.backup_pick(RestorePick::Choose(i));
                        }
                    },
                )),
        ))
    }

    fn backup_manager_modal(&self, cx: &Context<Self>) -> Option<Div> {
        let m = self.desktop.backup_manager()?;
        let dlg = m.dialog;
        let place = m.place.clone();
        let (selected, bytes) = dlg.totals();
        let step = dlg.step;
        let ready = matches!(dlg.list(), ManagerList::Ready(_));
        let (primary_label, can_primary, tone, stage) = match step {
            BackupManagerStep::Browse => (
                "Delete selected…",
                selected > 0 && !m.busy && ready,
                BLUE,
                0,
            ),
            BackupManagerStep::Confirm => ("Delete permanently", true, DANGER, 1),
            BackupManagerStep::Deleting => ("Delete permanently", false, DANGER, 2),
        };
        let cancel_label = match (step, dlg.list()) {
            (BackupManagerStep::Browse, ManagerList::Failed(_)) => "Close",
            (BackupManagerStep::Browse, ManagerList::Ready(_)) if selected == 0 => "Close",
            (BackupManagerStep::Confirm, _) => "Back",
            _ => "Cancel",
        };
        let mut body = column().gap_3();
        let refresh = |id, label, enabled| {
            act(id, Some(g::REFRESH), label, enabled, cx, |d, _| {
                d.desktop
                    .backup_manager_action(BackupManagerAction::Refresh)
            })
        };
        let mut footer = row();
        match step {
            BackupManagerStep::Browse => match dlg.list() {
                ManagerList::Loading => body = body.child(progress("Loading backups…", None)),
                ManagerList::Failed(e) => {
                    body = body
                        .child(alert("Could not load backups", e.clone(), DANGER))
                        .child(row().child(refresh("bkm-retry", "Retry", true)));
                }
                ManagerList::Ready(groups) => {
                    if !dlg.failures.is_empty() {
                        let n = dlg.failures.len();
                        let mut failure = alert(
                            format!(
                                "{n} backup{} could not be deleted",
                                if n == 1 { "" } else { "s" }
                            ),
                            "These versions were not removed.",
                            DANGER,
                        );
                        for f in &dlg.failures {
                            failure = failure.child(note(f.clone()));
                        }
                        body = body.child(failure);
                    }
                    if groups.is_empty() {
                        body = body.child(group(
                            g::CLOUD,
                            "No settings backups",
                            format!("No backups on {place}."),
                        ));
                    } else {
                        let mut list = column().gap_3();
                        for (gi, group) in groups.iter().enumerate() {
                            let all = group.versions.iter().all(|v| dlg.is_checked(v.index));
                            let n = group.versions.len();
                            let mut computer = block().child(
                                row()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(hint(
                                        on(
                                            check(("bkm-g", gi), all, true, group.host.clone()),
                                            true,
                                            cx,
                                            move |d, _| {
                                                d.desktop.backup_manager_action(
                                                    BackupManagerAction::ToggleGroup(gi, !all),
                                                )
                                            },
                                        )
                                        .flex_1(),
                                        "Select every backup from this PC",
                                    ))
                                    .when(group.this_pc, |r| r.child(badge("This PC", BLUE)))
                                    .child(badge(
                                        format!("{n} version{}", if n == 1 { "" } else { "s" }),
                                        TEAL,
                                    )),
                            );
                            for v in &group.versions {
                                let index = v.index;
                                let checked = dlg.is_checked(index);
                                computer = computer.child(
                                    item(checked)
                                        .child(
                                            on(
                                                check(
                                                    ("bkm-v", index),
                                                    checked,
                                                    true,
                                                    v.when.clone(),
                                                ),
                                                true,
                                                cx,
                                                move |d, _| {
                                                    d.desktop.backup_manager_action(
                                                        BackupManagerAction::Toggle(
                                                            index, !checked,
                                                        ),
                                                    )
                                                },
                                            )
                                            .flex_1(),
                                        )
                                        .child(note(v.age.clone()))
                                        .when(!v.size.is_empty(), |r| {
                                            r.child(badge(v.size.clone(), TEAL))
                                        })
                                        .when(v.latest, |r| {
                                            r.child(
                                                badge("Latest", TEAL)
                                                    .id(("bkm-latest", index))
                                                    .tooltip(crate::inventory::tip(&format!(
                                                        "The newest settings backup on {place}"
                                                    ))),
                                            )
                                        }),
                                );
                            }
                            list = list.child(computer);
                        }
                        body = body.child(scroll_list("bkm-list", 420., list));
                    }
                    if m.busy {
                        body = body.child(alert(
                            "Backup job running",
                            "Wait for the other backup job to finish before deleting versions.",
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
                                    "bkm-refresh-empty"
                                } else {
                                    "bkm-refresh"
                                },
                                "Refresh",
                                !m.busy,
                            ))
                            .child(note(dlg.totals_label().to_owned())),
                    );
                }
            },
            BackupManagerStep::Confirm => {
                body = body.child(delete_summary(&place, selected, bytes));
                if let ManagerList::Ready(groups) = dlg.list() {
                    let doomed = || {
                        groups
                            .iter()
                            .flat_map(|g| &g.versions)
                            .filter(|v| dlg.is_checked(v.index))
                    };
                    if doomed().any(|v| v.latest) {
                        body = body.child(alert(
                            "Newest backup selected",
                            format!("This includes the newest settings backup on {place}."),
                            GOLD,
                        ));
                    }
                    let mut list = column().gap_2();
                    for v in doomed() {
                        list = list.child(item(false).child(note(v.confirm_line.clone())));
                    }
                    body = body.child(
                        group(
                            g::LIST,
                            "Selected versions",
                            "These are the cloud backups that will be deleted.",
                        )
                        .child(scroll_list("bkm-doomed", 220., list)),
                    );
                }
            }
            BackupManagerStep::Deleting => {
                let text = if dlg.cancelling {
                    "Stopping after the current backup…".to_owned()
                } else if let Some((done, total)) = m.progress {
                    format!("Deleting {} of {total}", (done + 1).min(total))
                } else {
                    "Deleting…".to_owned()
                };
                body = body.child(progress(
                    text,
                    m.progress
                        .map(|(done, total)| done as f32 / total.max(1) as f32),
                ));
            }
        }
        Some(modal(
            match step {
                BackupManagerStep::Browse => "bk-manager-versions",
                BackupManagerStep::Confirm => "bk-manager-review",
                BackupManagerStep::Deleting => "bk-manager-progress",
            },
            800.,
            if stage == 0 { g::LIST } else { g::TRASH },
            "Manage settings backups",
            format!("{place} · Grouped by computer; newest 30 kept"),
            tone,
            Some(steps(
                &["Select versions", "Review deletion", "Delete"],
                stage,
            )),
            body,
            footer
                .child(act(
                    "bkm-cancel",
                    None,
                    cancel_label,
                    !(step == BackupManagerStep::Deleting && dlg.cancelling),
                    cx,
                    move |d, _| {
                        d.desktop
                            .backup_manager_action(if step == BackupManagerStep::Confirm {
                                BackupManagerAction::Back
                            } else {
                                BackupManagerAction::Cancel
                            })
                    },
                ))
                .child(primary(
                    "bkm-go",
                    Some(g::TRASH),
                    primary_label,
                    can_primary,
                    DANGER,
                    cx,
                    move |d, _| {
                        d.desktop
                            .backup_manager_action(if step == BackupManagerStep::Confirm {
                                BackupManagerAction::Delete
                            } else {
                                BackupManagerAction::AskDelete
                            })
                    },
                )),
        ))
    }
}

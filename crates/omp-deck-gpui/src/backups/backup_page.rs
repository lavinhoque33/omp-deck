//! Settings → Backup: destination, Google account or backup server, schedule, backup and restore.

use super::widgets::*;
use super::{Fields, act};
use crate::{
    Deck,
    chrome::{ink as rgb, *},
};
use desktop::backups::{
    BackupAction, BackupCard, Busy, Destination, DriveAccount, FTP_WARNING, MANAGE_SUB, Protocol,
    ServerForm, SyncInterval, destination_label, server_detail,
};
use gpui::{prelude::*, *};

const DRIVE_HELP: &str = "Set OMP_DECK_GOOGLE_CLIENT_ID and OMP_DECK_GOOGLE_CLIENT_SECRET to \
                          enable it, or back up to your own FTP or SFTP server instead.";

impl Deck {
    pub(super) fn backup_page(&self, cx: &Context<Self>) -> Div {
        let state = self.desktop.backup_card();
        let form = self.desktop.backup_form().clone();
        let idle = state.busy.is_none();
        let mut page = column().gap_4().child(title_tile(
            g::SETTINGS,
            "Config backup",
            "Protect settings, models, custom agents, skills and prompt history. Logins and sessions stay on this computer.",
            BLUE,
        ));

        let mut choices = details();
        for (i, dest) in [Destination::Drive, Destination::Server]
            .into_iter()
            .enumerate()
        {
            let usable = dest != Destination::Drive || state.drive != DriveAccount::Unavailable;
            let enabled = idle && usable;
            let selected = state.destination == dest;
            let choice = on(
                item(selected)
                    .id(("bk-dest", i))
                    .flex_1()
                    .min_w(px(210.))
                    .when(enabled, |b| {
                        b.cursor_pointer()
                            .hover(|s| s.border_color(rgb(crate::chrome::HOVER_LINE)))
                    })
                    .when(!usable, |b| b.opacity(0.55))
                    .child(marker(selected))
                    .child(
                        column()
                            .flex_1()
                            .gap_0p5()
                            .child(text(destination_label(dest)).font_weight(FontWeight::SEMIBOLD))
                            .child(note(match dest {
                                Destination::Drive => "Private Drive app folder",
                                Destination::Server => "Your own FTP, FTPS or SFTP server",
                            })),
                    ),
                enabled && !selected,
                cx,
                move |d, _| d.desktop.backup_action(BackupAction::SetDestination(dest)),
            );
            choices = choices.child(if !usable {
                hint(
                    choice,
                    "This OmpDeck was built without a Google OAuth client",
                )
            } else if !idle {
                hint(choice, "Wait for the running backup job to finish")
            } else {
                choice
            });
        }
        let mut dest_card = card("Storage destination", g::CLOUD).child(
            pane()
                .child(note(
                    "Config backups and project sync share this destination.",
                ))
                .child(choices),
        );
        if !idle {
            dest_card =
                dest_card.child(pane().child(note("Wait for the running backup job to finish")));
        }
        page = page.child(dest_card);

        let account = match state.destination {
            Destination::Drive => self.drive_card(&state, cx),
            Destination::Server => match &state.server {
                Some(server) if !form.editing => self.server_summary(&state, server, cx),
                _ => self.server_form(&state, &form, cx),
            },
        };
        page.child(account)
            .when(state.linked(), |p| p.child(self.backup_rows(&state, cx)))
    }

    fn drive_card(&self, state: &BackupCard, cx: &Context<Self>) -> Div {
        let mut c = card("Google Drive account", g::LOCK);
        match &state.drive {
            DriveAccount::Unavailable => {
                c = c
                    .child(setting(
                        "Not available in this build",
                        "This OmpDeck was built without a Google OAuth client",
                        div(),
                    ))
                    .child(pane().child(note(DRIVE_HELP)));
            }
            DriveAccount::SignedOut => {
                c = c
                    .child(setting(
                        "Back up your omp config to Google Drive",
                        "Settings, models, custom agents, skills, … and prompt history",
                        act(
                            "bk-signin",
                            Some(g::LOGIN),
                            "Sign in with Google",
                            true,
                            cx,
                            |d, _| d.desktop.backup_action(BackupAction::SignIn),
                        )
                        .border_color(rgb(crate::chrome::CHOSEN_LINE))
                        .text_color(rgb(INK)),
                    ))
                    .child(pane().child(note(
                        "Stored in a private app folder only OmpDeck can see. Logins and sessions \
                         stay on this computer.",
                    )))
                    .child(setting(
                        "Backups on Google Drive",
                        MANAGE_SUB,
                        hint(
                            action("bk-manage-off", Some(g::LIST), "Manage backups…", false),
                            "Sign in with Google first",
                        ),
                    ));
            }
            DriveAccount::Waiting => {
                c = c.child(setting(
                    "Waiting for the browser…",
                    "Finish signing in on the Google page that just opened.",
                    act(
                        "bk-signin-cancel",
                        Some(g::X),
                        "Cancel",
                        true,
                        cx,
                        |d, _| d.desktop.backup_action(BackupAction::CancelSignIn),
                    ),
                ));
            }
            DriveAccount::SignedIn { email } => {
                let who = email
                    .as_deref()
                    .map_or_else(|| "Signed in".to_owned(), |e| format!("Signed in as {e}"));
                let control = if state.busy == Some(Busy::SigningOut) {
                    label("Signing out…").into_any_element()
                } else {
                    act(
                        "bk-signout",
                        Some(g::LOGOUT),
                        "Sign out",
                        state.busy.is_none(),
                        cx,
                        |d, _| d.desktop.backup_action(BackupAction::SignOut),
                    )
                    .into_any_element()
                };
                c = c.child(setting(
                    who,
                    "Backups live in OmpDeck's private app folder on your Drive",
                    control,
                ));
            }
        }
        c
    }

    fn server_summary(
        &self,
        state: &BackupCard,
        server: &desktop::backups::ServerView,
        cx: &Context<Self>,
    ) -> Div {
        let idle = state.busy.is_none();
        let remove = if state.busy == Some(Busy::RemovingServer) {
            label("Removing…").into_any_element()
        } else {
            hint(
                act(
                    "bk-remove",
                    Some(g::TRASH),
                    "Remove server",
                    idle,
                    cx,
                    |d, _| d.desktop.backup_action(BackupAction::RemoveServer),
                ),
                "Forget this server here; nothing on the server is deleted",
            )
            .into_any_element()
        };
        let controls = row()
            .gap_2()
            .flex_wrap()
            .child(remove)
            .child(act("bk-edit", Some(g::EDIT), "Edit", idle, cx, |d, _| {
                d.desktop.backup_edit_server()
            }))
            .when(server.pinned, |r| {
                r.child(
                    badge("trusted", TEAL)
                        .id("bk-trusted")
                        .tooltip(crate::inventory::tip(
                            "The server's key or certificate is pinned: a different one is refused",
                        )),
                )
            });
        let mut c = card("Server connection", g::LOCK).child(setting(
            server.label.clone(),
            server_detail(server),
            controls,
        ));
        if server.protocol == Protocol::Ftp {
            c = c.child(pane().child(alert("Unencrypted connection", FTP_WARNING, GOLD)));
        }
        c.child(pane().child(note(
            "Remove server only makes OmpDeck forget this server and its saved login here; the \
             backups on the server are kept.",
        )))
    }

    fn server_form(&self, state: &BackupCard, form: &ServerForm, cx: &Context<Self>) -> Div {
        let Some(f) = self.backups.fields.clone() else {
            return card("Server connection", g::LOCK);
        };
        let Fields {
            host,
            port,
            user,
            password,
            key,
            passphrase,
            folder,
        } = f;
        let connecting = state.busy == Some(Busy::Connecting);
        let idle = state.busy.is_none();
        let sftp = form.protocol == Protocol::Sftp;
        let anonymous = form.anonymous && !sftp;
        let keep = "Leave empty to keep the saved one";

        let mut protocols = row().gap_2();
        for (i, (p, text)) in [
            (Protocol::Ftp, "FTP"),
            (Protocol::Ftps, "FTPS"),
            (Protocol::Sftp, "SFTP"),
        ]
        .into_iter()
        .enumerate()
        {
            protocols = protocols.child(on(
                chip(("bk-proto", i), text, form.protocol == p, !connecting),
                !connecting && form.protocol != p,
                cx,
                move |d, _| d.desktop.backup_form_mut().set_protocol(p),
            ));
        }
        let mut c = card(
            if form.editing {
                "Edit backup server"
            } else {
                "Server connection"
            },
            g::LOCK,
        )
        .child(setting(
            "Protocol",
            "SFTP (over SSH), FTPS (FTP over TLS) or plain FTP",
            protocols,
        ));
        if form.protocol == Protocol::Ftp {
            c = c.child(pane().child(alert("Unencrypted connection", FTP_WARNING, GOLD)));
        }
        c = c.child(setting(
            "Server",
            "Host name or address, and port",
            row()
                .gap_2()
                .child(field(&host, Some(220.)))
                .child(label(":"))
                .child(field(&port, Some(86.))),
        ));
        if !sftp {
            c = c.child(setting(
                "Anonymous login",
                "Log in as \"anonymous\" (public FTP servers)",
                on(
                    switch("bk-anon", form.anonymous, !connecting),
                    !connecting,
                    cx,
                    |d, _| {
                        let f = d.desktop.backup_form_mut();
                        f.anonymous = !f.anonymous;
                    },
                ),
            ));
        }
        if !anonymous {
            c = c.child(setting(
                "User name",
                "Your login on the server",
                field(&user, Some(220.)),
            ));
        }
        if sftp {
            let mut auth = row().gap_2();
            for (i, (text, key_auth)) in [("Password", false), ("Key file", true)]
                .into_iter()
                .enumerate()
            {
                auth = auth.child(on(
                    chip(("bk-auth", i), text, form.use_key == key_auth, !connecting),
                    !connecting && form.use_key != key_auth,
                    cx,
                    move |d, _| d.desktop.backup_form_mut().use_key = key_auth,
                ));
            }
            c = c.child(setting(
                "Sign in with",
                "A password or an SSH private key",
                auth,
            ));
        }
        if sftp && form.use_key {
            c = c
                .child(setting(
                    "Private key file",
                    "OpenSSH or PEM (ed25519, ECDSA, RSA)",
                    row()
                        .gap_2()
                        .when(state.picker, |r| {
                            r.child(act(
                                "bk-browse-key",
                                Some(g::FOLDER_OPEN),
                                "Browse…",
                                !connecting,
                                cx,
                                |d, _| d.desktop.backup_action(BackupAction::BrowseKey),
                            ))
                        })
                        .child(field(&key, Some(220.))),
                ))
                .child(setting(
                    "Key passphrase",
                    if form.keep_secret {
                        keep
                    } else {
                        "Leave empty if the key has none"
                    },
                    field(&passphrase, Some(220.)),
                ));
        } else if !anonymous {
            c = c.child(setting(
                "Password",
                if form.keep_secret {
                    keep
                } else {
                    "Saved on this computer only, in a private file"
                },
                field(&password, Some(220.)),
            ));
        }
        c = c.child(setting(
            "Remote folder",
            "Created if missing; absolute when it starts with /",
            field(&folder, Some(220.)),
        ));
        if let Some(e) = &form.error {
            c = c.child(pane().child(alert("Could not connect", e.clone(), DANGER)));
        }
        let ready = idle && !form.host.trim().is_empty();
        let footer = if connecting {
            row().child(label("Connecting and testing write access…"))
        } else {
            row()
                .gap_2()
                .flex_wrap()
                .child(hint(
                    primary(
                        "bk-connect",
                        Some(g::LOGIN),
                        "Connect",
                        ready,
                        BLUE,
                        cx,
                        |d, _| d.desktop.backup_connect(),
                    ),
                    "Log in, create the folder if needed, test writing there, then save",
                ))
                .when(form.editing, |r| {
                    r.child(act(
                        "bk-cancel-edit",
                        Some(g::X),
                        "Cancel",
                        true,
                        cx,
                        |d, _| d.desktop.backup_cancel_edit(),
                    ))
                })
                .when(!ready && idle, |r| {
                    r.child(label("Enter the server's host name first"))
                })
                .when(!idle, |r| {
                    r.child(label("Wait for the running backup job to finish"))
                })
        };
        c.child(pane().child(footer))
    }

    /// Schedule, last backup + Restore… / Back up now, and the manager.
    fn backup_rows(&self, state: &BackupCard, cx: &Context<Self>) -> Div {
        let busy = state.busy;
        let idle = busy.is_none();
        let mut intervals = row().gap_1().flex_wrap().justify_end();
        for (i, v) in SyncInterval::ALL.into_iter().enumerate() {
            intervals = intervals.child(on(
                chip(("bk-interval", i), v.label(), state.interval == v, true),
                state.interval != v,
                cx,
                move |d, _| d.desktop.backup_action(BackupAction::SetInterval(v)),
            ));
        }
        let restoring = matches!(
            busy,
            Some(Busy::Listing | Busy::Preparing | Busy::Restoring)
        );
        let last = state
            .last
            .clone()
            .unwrap_or_else(|| "No backup from this computer yet".to_owned());
        let wait = "Wait for the running backup job to finish";
        let manage = if busy == Some(Busy::Deleting) {
            label("Deleting…").into_any_element()
        } else {
            let b = act(
                "bk-manage",
                Some(g::LIST),
                "Manage backups…",
                idle,
                cx,
                |d, _| d.desktop.backup_action(BackupAction::OpenManager),
            );
            (if idle { b } else { hint(b, wait) }).into_any_element()
        };
        column()
            .gap_4()
            .child(card("Schedule", g::REFRESH).child(setting(
                "Back up automatically",
                "Checks on this schedule and uploads when the backed-up files changed",
                intervals,
            )))
            .child(card("Versions & recovery", g::RESTORE).child(setting(
            "Last backup",
            last,
            row()
                .gap_2()
                .child(if restoring {
                    label("Working…").into_any_element()
                } else {
                    let b = act(
                        "bk-restore",
                        Some(g::RESTORE),
                        "Restore…",
                        idle,
                        cx,
                        |d, _| d.desktop.backup_action(BackupAction::OpenRestore),
                    );
                    (if idle { b } else { hint(b, wait) }).into_any_element()
                })
                .child(if busy == Some(Busy::BackingUp) {
                    label("Backing up…").into_any_element()
                } else {
                    let b = primary(
                        "bk-now",
                        Some(g::UPLOAD),
                        "Back up now",
                        idle,
                        BLUE,
                        cx,
                        |d, _| d.desktop.backup_action(BackupAction::BackupNow),
                    );
                    (if idle { b } else { hint(b, wait) }).into_any_element()
                }),
        ))
        .child(pane().child(note(
            "Restore lists the backups, downloads the one you pick and shows what it would \
             replace or remove; nothing changes until you confirm. Replaced files are copied \
             to a safety folder first.",
        )))
        .child(setting(
            format!("Backups on {}", state.place),
            MANAGE_SUB,
            manage,
        )))
    }
}

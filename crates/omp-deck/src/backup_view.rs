//! The Settings → Backup card (destination, Google account or backup server, schedule, backup
//! and restore), the restore picker and the "Manage settings backups" dialog (pure UI: state in,
//! actions out; the logic lives in `app/backup.rs` and `deck_core::backup`).

use std::collections::HashSet;
use std::path::PathBuf;

use deck_core::backup::Destination;
use deck_core::backup::server::{DEFAULT_FOLDER, Protocol, ServerAuth, ServerConfig};
use deck_core::config::SyncInterval;
use deck_service::gateway::protocol::ServerView;

/// The Google account part of the card.
#[derive(Clone, Debug, PartialEq)]
pub enum DriveAccount {
    /// This build has no Google OAuth client.
    Unavailable,
    SignedOut,
    /// The consent page is open; the loopback waits for the browser.
    Waiting,
    SignedIn {
        email: Option<String>,
    },
}

/// What the card (and the Sync page's account strip) shows.
#[derive(Clone, Debug, PartialEq)]
pub struct BackupCard {
    pub destination: Destination,
    pub drive: DriveAccount,
    /// The saved backup server.
    pub server: Option<ServerView>,
    /// The active destination's name: "Google Drive", `sftp://host`, "server".
    pub place: String,
    /// "2026-10-22 13:52:01 UTC from host", `None` = no backup from this computer yet.
    pub last: Option<String>,
    pub interval: SyncInterval,
    pub busy: Option<Busy>,
    /// A native file dialog exists (the key file's Browse button).
    pub picker: bool,
}

impl BackupCard {
    /// The active destination is set up (signed in / a server saved).
    pub fn linked(&self) -> bool {
        match self.destination {
            Destination::Drive => matches!(self.drive, DriveAccount::SignedIn { .. }),
            Destination::Server => self.server.is_some(),
        }
    }

    /// Why backups cannot run yet (disabled buttons and menu entries).
    pub fn unlinked_reason(&self) -> &'static str {
        unlinked_reason(self.destination, self.drive == DriveAccount::Unavailable)
    }
}

/// Why the active destination cannot take backups yet.
pub fn unlinked_reason(destination: Destination, drive_unavailable: bool) -> &'static str {
    match destination {
        Destination::Drive if drive_unavailable => {
            "Google Drive is not available in this build; set up a server in Settings → Backup"
        }
        Destination::Drive => "Sign in to Google Drive in Settings → Backup first",
        Destination::Server => "No backup server is set up; add one in Settings → Backup",
    }
}

/// The running backup job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    BackingUp,
    Listing,
    Preparing,
    Restoring,
    SigningOut,
    /// Deleting backups chosen in the manager or the restore picker.
    Deleting,
    /// Checking and saving the server.
    Connecting,
    RemovingServer,
}

#[derive(Debug, PartialEq)]
pub enum BackupAction {
    SetDestination(Destination),
    SignIn,
    CancelSignIn,
    SetInterval(SyncInterval),
    BackupNow,
    OpenRestore,
    /// "Manage backups…": the dialog listing every config backup for deletion.
    OpenManager,
    SignOut,
    /// Check and save the server form's settings (`pinned` set once the user trusted it).
    Connect {
        config: Box<ServerConfig>,
        keep_secret: bool,
    },
    /// Pick the SFTP key file with the native dialog.
    BrowseKey,
    /// Forget the saved server (asks first).
    RemoveServer,
    /// Open Settings → Backup (from the Sync page).
    OpenBackupSettings,
}

/// The server form's text, kept between frames (Settings window state).
#[derive(Clone, Debug, PartialEq)]
pub struct ServerForm {
    /// Editing a saved server (else its summary shows).
    pub editing: bool,
    pub protocol: Protocol,
    pub host: String,
    /// Empty = the protocol's default port.
    pub port: String,
    /// FTP/FTPS `anonymous` login.
    pub anonymous: bool,
    pub user: String,
    pub password: String,
    /// SFTP: sign in with a key file instead of the password.
    pub use_key: bool,
    pub key_path: String,
    pub passphrase: String,
    pub folder: String,
    /// Editing a saved server: an empty password / passphrase keeps the saved one.
    pub keep_secret: bool,
    /// The last connect failure.
    pub error: Option<String>,
    /// The fingerprint the user is asked to trust.
    pub trust: Option<String>,
}

impl Default for ServerForm {
    fn default() -> ServerForm {
        ServerForm {
            editing: false,
            protocol: Protocol::Sftp,
            host: String::new(),
            port: Protocol::Sftp.default_port().to_string(),
            anonymous: false,
            user: String::new(),
            password: String::new(),
            use_key: false,
            key_path: String::new(),
            passphrase: String::new(),
            folder: DEFAULT_FOLDER.to_owned(),
            keep_secret: false,
            error: None,
            trust: None,
        }
    }
}

impl ServerForm {
    /// The form filled from the saved server, for editing (its secrets stay in the gateway).
    pub fn edit(server: &ServerView) -> ServerForm {
        ServerForm {
            editing: true,
            protocol: server.protocol,
            host: server.host.clone(),
            port: server.port.to_string(),
            anonymous: server.user.is_none(),
            user: server.user.clone().unwrap_or_default(),
            use_key: server.key_path.is_some(),
            key_path: server
                .key_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            folder: server.folder.clone(),
            keep_secret: true,
            ..ServerForm::default()
        }
    }

    /// A protocol switch: the port follows unless the user typed another one.
    pub fn set_protocol(&mut self, protocol: Protocol) {
        let port = self.port.trim();
        if port.is_empty() || port == self.protocol.default_port().to_string() {
            self.port = protocol.default_port().to_string();
        }
        self.protocol = protocol;
    }

    /// Builds the settings and asks to connect (`pinned` set once the user trusted the server),
    /// or records why they cannot work in `error`.
    pub fn connect(&mut self, pinned: Option<String>) -> Option<BackupAction> {
        match self.config(pinned) {
            Ok(config) => {
                self.error = None;
                Some(BackupAction::Connect {
                    config: Box::new(config),
                    keep_secret: self.keep_secret,
                })
            }
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }

    /// The answer to "Trust this server?": Trust connects again with the fingerprint pinned.
    pub fn answer_trust(&mut self, trust: bool) -> Option<BackupAction> {
        let fingerprint = self.trust.take()?;
        trust.then(|| self.connect(Some(fingerprint))).flatten()
    }

    /// The settings to connect with; `Err` = a field that cannot work.
    pub fn config(&self, pinned: Option<String>) -> Result<ServerConfig, String> {
        let port = match self.port.trim() {
            "" => 0,
            p => match p.parse::<u16>() {
                Ok(n) if n > 0 => n,
                _ => return Err("The port must be a number from 1 to 65535".to_owned()),
            },
        };
        let sftp = self.protocol == Protocol::Sftp;
        let auth = if self.anonymous && !sftp {
            ServerAuth::Anonymous
        } else if sftp && self.use_key {
            if self.key_path.trim().is_empty() {
                return Err("Choose the private key file".to_owned());
            }
            ServerAuth::Key {
                user: self.user.clone(),
                key_path: PathBuf::from(self.key_path.trim()),
                passphrase: (!self.passphrase.is_empty()).then(|| self.passphrase.clone()),
            }
        } else {
            if self.password.is_empty() && !self.keep_secret {
                return Err("Enter the password".to_owned());
            }
            ServerAuth::Password {
                user: self.user.clone(),
                password: self.password.clone(),
            }
        };
        Ok(ServerConfig {
            protocol: self.protocol,
            host: self.host.clone(),
            port,
            auth,
            folder: self.folder.clone(),
            pinned,
        })
    }
}

pub const MANAGE_SUB: &str = "Delete old versions or another PC's backups (the newest 30 are kept)";
/// The plain-FTP warning (form and summary).
pub const FTP_WARNING: &str = "Plain FTP sends your login and your backups unencrypted; anyone on the \
     network path can read them. Use SFTP or FTPS if the server offers it.";

pub fn destination_label(d: Destination) -> &'static str {
    match d {
        Destination::Drive => "Google Drive",
        Destination::Server => "FTP · SFTP server",
    }
}

/// `user (password) · folder backups` of a saved server.
pub fn server_detail(server: &ServerView) -> String {
    let who = match (&server.user, &server.key_path) {
        (None, _) => "anonymous".to_owned(),
        (Some(u), Some(_)) => format!("{u} (key file)"),
        (Some(u), None) => format!("{u} (password)"),
    };
    format!("{who} · folder {}", server.folder)
}

/// One backup in the picker, pre-formatted.
pub struct RestoreRow {
    pub when: String,
    pub host: String,
    pub size: String,
}

pub enum RestoreList<'a> {
    Loading,
    Failed(&'a str),
    Rows(&'a [RestoreRow]),
}

pub enum RestorePick {
    Cancel,
    Retry,
    Choose(usize),
    /// The trash button of a row: ask before deleting it from Drive.
    Delete(usize),
}

// ------------------------------------------------------------------ backup manager

/// One config backup in the manager, pre-formatted.
#[derive(Clone, Debug, PartialEq)]
pub struct ManagedBackup {
    /// Index into the app's backup list.
    pub index: usize,
    /// `2026-10-22 13:52:01 UTC`.
    pub when: String,
    /// `3h ago`.
    pub age: String,
    pub bytes: u64,
    /// Human size, empty when Drive reported none.
    pub size: String,
    /// The newest backup on Drive.
    pub latest: bool,
    /// `• <when> · <host>` for the confirmation.
    pub confirm_line: String,
}

/// Every backup one PC uploaded, newest first.
#[derive(Clone, Debug, PartialEq)]
pub struct HostGroup {
    pub host: String,
    pub this_pc: bool,
    pub versions: Vec<ManagedBackup>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ManagerList {
    Loading,
    Failed(String),
    Ready(Vec<HostGroup>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManagerStep {
    Browse,
    /// "Delete permanently?" with the totals.
    Confirm,
    Deleting,
}

/// State of the "Manage settings backups" dialog.
pub struct BackupManager {
    pub step: ManagerStep,
    list: ManagerList,
    /// Checked backups, by index into the app's backup list.
    checked: HashSet<usize>,
    /// (count, bytes) of `checked`, and its footer text; recomputed on change, not per frame.
    totals: (usize, u64),
    totals_label: String,
    /// The user pressed Cancel while deleting.
    pub cancelling: bool,
    /// `<backup>: <error>` of the last deletion run that failed for some.
    pub failures: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub enum ManagerAction {
    /// Close (browse), stop deleting (deleting).
    Cancel,
    Refresh,
    Toggle(usize, bool),
    ToggleGroup(usize, bool),
    /// Go to the confirmation.
    AskDelete,
    /// Back from the confirmation to the list.
    Back,
    Delete,
}

impl BackupManager {
    pub fn new() -> BackupManager {
        let mut m = BackupManager {
            step: ManagerStep::Browse,
            list: ManagerList::Loading,
            checked: HashSet::new(),
            totals: (0, 0),
            totals_label: String::new(),
            cancelling: false,
            failures: Vec::new(),
        };
        m.recount();
        m
    }

    /// (checked backups, their total size).
    pub fn totals(&self) -> (usize, u64) {
        self.totals
    }

    pub fn list(&self) -> &ManagerList {
        &self.list
    }

    pub fn is_checked(&self, index: usize) -> bool {
        self.checked.contains(&index)
    }

    /// "3 selected · 1.2 MB".
    pub fn totals_label(&self) -> &str {
        &self.totals_label
    }
    /// The checked indices into the app's backup list, ascending (= newest first).
    pub fn checked(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.checked.iter().copied().collect();
        v.sort_unstable();
        v
    }

    pub fn set_version(&mut self, index: usize, on: bool) {
        if on {
            self.checked.insert(index);
        } else {
            self.checked.remove(&index);
        }
        self.recount();
    }

    pub fn set_group(&mut self, group: usize, on: bool) {
        let ManagerList::Ready(groups) = &self.list else {
            return;
        };
        let Some(g) = groups.get(group) else {
            return;
        };
        for v in &g.versions {
            if on {
                self.checked.insert(v.index);
            } else {
                self.checked.remove(&v.index);
            }
        }
        self.recount();
    }

    /// Replaces the list. Selections are indices into the app's list, which a refresh renumbers,
    /// so they are dropped.
    pub fn set_list(&mut self, list: ManagerList) {
        self.checked.clear();
        self.list = list;
        self.recount();
    }

    fn recount(&mut self) {
        self.totals = match &self.list {
            ManagerList::Ready(groups) => groups
                .iter()
                .flat_map(|g| &g.versions)
                .filter(|v| self.checked.contains(&v.index))
                .fold((0, 0), |(n, b), v| (n + 1, b + v.bytes)),
            _ => (0, 0),
        };
        self.totals_label = format!(
            "{} selected · {}",
            self.totals.0,
            crate::app::human_size(self.totals.1)
        );
    }
}

impl Default for BackupManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_form_builds_the_config_and_follows_the_default_port() {
        let mut form = ServerForm {
            host: "nas".into(),
            user: "me".into(),
            password: "pw".into(),
            ..ServerForm::default()
        };
        form.set_protocol(Protocol::Ftps);
        assert_eq!(form.port, "21");
        form.port = "2121".into();
        form.set_protocol(Protocol::Ftp);
        assert_eq!(form.port, "2121", "a typed port stays");
        let c = form.config(Some("fp".into())).expect("valid");
        assert_eq!(
            (c.protocol, c.port, c.pinned.as_deref()),
            (Protocol::Ftp, 2121, Some("fp"))
        );
        assert!(matches!(&c.auth, ServerAuth::Password { password, .. } if password == "pw"));

        form.anonymous = true;
        assert_eq!(
            form.config(None).expect("valid").auth,
            ServerAuth::Anonymous
        );
        form.port = "0".into();
        assert!(form.config(None).is_err());
        form.port = String::new();
        assert_eq!(form.config(None).expect("valid").port, 0);
    }

    #[test]
    fn server_form_needs_a_secret_unless_editing_and_keeps_sftp_key_auth() {
        let mut form = ServerForm {
            host: "box".into(),
            user: "me".into(),
            ..ServerForm::default()
        };
        assert!(
            form.config(None).is_err(),
            "a new server needs its password"
        );
        form.use_key = true;
        assert!(form.config(None).is_err(), "key auth needs the file");
        form.key_path = " /k/id_ed25519 ".into();
        let c = form.config(None).expect("valid");
        assert_eq!(
            c.auth,
            ServerAuth::Key {
                user: "me".into(),
                key_path: PathBuf::from("/k/id_ed25519"),
                passphrase: None,
            }
        );

        let view = ServerView {
            protocol: Protocol::Sftp,
            host: "box".into(),
            port: 22,
            user: Some("me".into()),
            key_path: None,
            folder: "b".into(),
            pinned: true,
            label: "sftp://box".into(),
        };
        let edit = ServerForm::edit(&view);
        assert!(edit.editing && edit.keep_secret && !edit.use_key);
        assert!(edit.password.is_empty());
        assert!(matches!(
            edit.config(None)
                .expect("an empty password keeps the saved one")
                .auth,
            ServerAuth::Password { .. }
        ));
    }

    fn version(index: usize, bytes: u64) -> ManagedBackup {
        ManagedBackup {
            index,
            when: format!("t{index}"),
            age: String::new(),
            bytes,
            size: String::new(),
            latest: index == 0,
            confirm_line: String::new(),
        }
    }

    #[test]
    fn manager_selection_totals_groups_and_resets_on_refresh() {
        let mut d = BackupManager::new();
        d.set_list(ManagerList::Ready(vec![
            HostGroup {
                host: "me".into(),
                this_pc: true,
                versions: vec![version(0, 10), version(2, 20)],
            },
            HostGroup {
                host: "other".into(),
                this_pc: false,
                versions: vec![version(1, 5)],
            },
        ]));
        assert_eq!(d.totals(), (0, 0));
        d.set_group(0, true);
        assert_eq!(d.totals(), (2, 30));
        d.set_version(1, true);
        d.set_version(2, false);
        assert_eq!(d.totals(), (2, 15));
        assert_eq!(d.checked(), vec![0, 1]);
        assert_eq!(d.totals_label, "2 selected · 15 B");
        d.set_group(0, false);
        assert_eq!(d.checked(), vec![1]);
        d.set_list(ManagerList::Loading);
        assert_eq!(d.totals(), (0, 0));
        assert!(d.checked().is_empty());
    }
}

# OmpDeck privacy policy

OmpDeck runs on your computer and, optionally, your phone. The companion uses a relay you host yourself;
OmpDeck operates no public relay and collects no analytics or telemetry.

## Session orchestration

To recover work after a gateway restart, OmpDeck keeps local records of session links, dependencies,
waits and worktree finish stages. The records can contain file paths, prompts needed to launch or
recognize pending work, child reports and reply excerpts. They are stored in private files on the
desktop, not encrypted with a separate key.

The dashboard compares worktrees locally. If a parent agent uses **Inspect changes** (`ompdeck_child_changes`),
the file list and bounded diff become a tool result in the parent's conversation, including changes made
by other people or agents in that checkout. Like other tool results, this can reach the configured model
provider and be saved with the transcript. Untracked files are listed by name, not content. Disable this
tool under Settings → Agent tools to prevent new inspections.

## Google Drive backup

If you sign in with Google (Settings → Backup → Back up to Google Drive), OmpDeck requests:

- `drive.appdata`: read and write files in OmpDeck's own hidden app-data folder in your Google
  Drive. OmpDeck cannot see or change any other file in your Drive.
- `openid` and `email`: show which Google account is signed in.

OmpDeck uses this access only to upload, list, download and delete its own backups:

- **omp settings backup** (Settings → Backup): configuration, custom models and agents, other omp
  config files, and prompt history.
- **Project sync** (Settings → Sync), only for the folders you add there and only the parts you switch
  on: a project's `.omp` folder (which can contain project settings and secrets you keep there),
  that project's omp session transcripts, including their attachments, and omp's learned memory for
  that project.

Logins and API credentials of omp itself are never backed up. Backups go straight from your computer
to your Google Drive; they are not sent anywhere else, and nobody other than you can access them.

The sign-in token is stored only on your computer, in `~/.config/omp-deck/google-drive.json`
(readable only by your user). "Sign out" revokes it at Google and deletes the file. You can also
remove OmpDeck's access at any time at <https://myaccount.google.com/permissions>. Project backups can be
deleted permanently in OmpDeck (Settings → Sync → Manage cloud backups…); to delete all backups, open
Google Drive → Settings → Manage apps → OmpDeck → Delete hidden app data.

OmpDeck's use of information received from Google APIs adheres to the
[Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy),
including the Limited Use requirements.

## Server backup (FTP, FTPS, SFTP)

Instead of Google Drive you can point OmpDeck at your own FTP, FTPS or SFTP server (Settings → Backup →
Back up to). It then uploads, lists, downloads and deletes the same backups described above (omp settings
and, if you use Project sync, the parts of your project folders you switch on) in the remote folder you
choose, and touches nothing else on the server. Only one destination is active at a time.

- **Where the data goes**: straight from your computer to the server you entered, and nowhere else.
  OmpDeck has no servers of its own and never sees your backups or credentials.
- **Credentials**: the host, user name, password and, for SFTP key login, the path to your private key
  file and its key passphrase are stored only on your computer, in `backup-server.json` in OmpDeck's config
  folder (`~/.config/omp-deck/`, readable only by your user (mode 0600); on Windows the per-user
  `%APPDATA%\omp-deck\` folder). They are saved as plain text in that file, not in an OS keychain, and the
  key file itself is not copied. They are sent only to your server; anonymous FTP logins have no password.
- **Plain FTP is unencrypted**: the login and the backups (which can contain project secrets) travel in the
  clear and can be read by anyone on the network path. OmpDeck warns about this; use SFTP or FTPS instead.
- **Pinned fingerprints**: when you trust an SFTP host key (always asked the first time) or an FTPS
  certificate that public root certificates do not vouch for, OmpDeck stores its SHA-256 fingerprint in the
  same file and refuses the server if the key or certificate ever differs.
- **Remove server** deletes `backup-server.json` and `project-sync-server.json` (the record of the last
  project backups on the server) from your computer. It deletes nothing on the server; the backup files stay
  there until you delete them (OmpDeck's **Manage backups…** dialogs delete individual backups).

## Phone companion and notifications

The browser app and Android wrapper connect to your desktop through your self-hosted relay using end-to-end
encrypted Noise sessions. The relay sees connection metadata and encrypted traffic, not session content or keys.
Pairings are stored separately per desktop. Revoke a device in OmpDeck to remove its access.

Browser Web Push is encrypted for the browser's push service. The Android app instead uses Firebase Cloud
Messaging (FCM) in a Firebase project you configure. The desktop sends AES-256-GCM-encrypted data messages
directly to Google; Google can see delivery metadata, an FCM registration token and an opaque desktop id, but
not the notification title, body or session destination. The phone decrypts and validates messages before
displaying them. Session traffic does not go through Firebase.

On Android, the paired desktop supplies the public Firebase Android client configuration over the existing
encrypted connection when you enable push. It validates the project and selects only the OmpDeck Android
client; it does not forward raw files, private keys or local paths. Native push keys and client configuration
are encrypted with Android Keystore; pairing data and keys are excluded from Android backups. The Firebase
service-account private key stays on the desktop, outside the APK, and is used only to authorize FCM sends.
Do not put it in the app or share it with the phone.

Notifications name no session, command or question unless you turn on titles or questions for that phone. Then the text is
part of the encrypted message and shows on the phone, on its lock screen too if your phone shows notification content there.

To hold notifications back while you are at the computer, the desktop checks whether the keyboard and pointer were
used in the last minute and whether the screen is locked. It never reads what you type, and nothing of this is
stored or leaves the computer. Turning off "Quiet while I am at the computer" on every phone stops the check at the next
start of the background service.

Notifications require permission and can be disabled per desktop/event in the companion or in Android's
app settings. The desktop you are currently viewing while connected is suppressed. Google Play Services is
required for native FCM. See [Android setup](docs/android.md) for configuration and credential removal.

## Android app update checks

By default the Android app contacts this project's GitHub Releases API on launch and every six hours while
open. Automatic checks can be disabled in Settings; manual checks remain available. GitHub receives ordinary
request metadata such as your IP address, but no session content, pairing keys or Firebase credentials.
The APK is downloaded from GitHub only when you choose to update. Downloads are verified before Android asks
you to approve installation; OmpDeck cannot silently install an update.

## Contact

Questions: open an issue at <https://github.com/lavinhoque33/omp-deck/issues>.

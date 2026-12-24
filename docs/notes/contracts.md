# OmpDeck cross-crate contracts

Authoritative. Orchestrator-owned; implementers report needed changes instead of editing.
`deck-core` and `deck-term` never depend on each other; `omp-deck` depends on both.
Errors: typed `thiserror` in libs, `anyhow` in the bin. No `unwrap`/`expect` outside tests.

## deck_core (crate `deck-core`, no GUI deps)

### `deck_core::sessions`

```rust
pub struct SessionsRoot { pub path: PathBuf }
impl SessionsRoot {
    /// `$PI_CODING_AGENT_DIR/sessions` if set and non-empty, else `$HOME/$PI_CONFIG_DIR/agent/sessions`
    /// (`PI_CONFIG_DIR` default `.omp`). Never fails; existence checked by `exists()`.
    pub fn resolve() -> SessionsRoot;
    pub fn at(path: impl Into<PathBuf>) -> SessionsRoot;   // --sessions-root override, tests
    pub fn exists(&self) -> bool;                          // is_dir()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEntry {
    pub id: String,                  // header "id"
    pub path: PathBuf,               // absolute .jsonl path
    pub cwd: PathBuf,                // header "cwd"
    pub title: Option<String>,       // title line "title" (trimmed, None if empty)
    pub first_prompt: Option<String>,// first user message text, whitespace-collapsed, ≤200 chars
    pub modified: SystemTime,        // file mtime
}
impl SessionEntry {
    /// title, else first_prompt, else "(untitled)".
    pub fn label(&self) -> &str;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectGroup {
    pub cwd: PathBuf,
    pub display: String,             // `~`-abbreviated cwd
    pub sessions: Vec<SessionEntry>, // newest-first by `modified`
}

/// Groups ordered by their newest session, newest first.
/// Missing root → empty Vec. Unreadable/garbage files are skipped (logged at debug).
/// Hides stubs: title None AND first_prompt None.
pub fn scan(root: &SessionsRoot) -> Vec<ProjectGroup>;

/// Incremental scanner: caches parsed headers keyed by (path, len, mtime) so repeat scans
/// only stat files and re-read changed ones. `scan()` above = `Scanner::new(root).scan()`.
pub struct Scanner { .. }
impl Scanner {
    pub fn new(root: SessionsRoot) -> Scanner;
    pub fn root(&self) -> &SessionsRoot;
    pub fn scan(&mut self) -> Vec<ProjectGroup>;
}

/// Background refresher: one thread, rescans every `interval` (≤5 s) or immediately after
/// `refresh_now()`. After each scan that changed the result it stores the snapshot and calls
/// `on_update` (the UI passes a closure calling `egui::Context::request_repaint`).
/// Drop stops and joins the thread (wake via channel/condvar; never sleeps through a stop).
pub struct SessionWatcher { .. }
impl SessionWatcher {
    pub fn spawn(root: SessionsRoot, interval: Duration, on_update: impl Fn() + Send + 'static) -> SessionWatcher;
    pub fn latest(&self) -> Option<Arc<Vec<ProjectGroup>>>;  // None until first scan finishes
    pub fn generation(&self) -> u64;                          // bumps on each changed snapshot
    pub fn refresh_now(&self);
}

pub fn abbreviate_home(path: &Path) -> String;  // "/home/u/x" -> "~/x"; HOME itself -> "~"
```

### `deck_core::tmux`

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSpec { pub program: String, pub args: Vec<String>, pub cwd: PathBuf, pub env: Vec<(String, String)> }

pub const APP_SOCKET: &str = "omp-deck";

#[derive(Clone, Debug)]
pub struct Tmux { /* program path, socket name, config path */ }
impl Tmux {
    /// tmux on PATH (runs `tmux -V` ok) → Some, socket APP_SOCKET, config `config_dir()/tmux.conf`.
    pub fn detect() -> Option<Tmux>;
    /// Tests: explicit socket (`omp-deck-test-<pid>`) and config path.
    pub fn with_socket(program: impl Into<PathBuf>, socket: impl Into<String>, config: impl Into<PathBuf>) -> Tmux;
    pub fn socket(&self) -> &str;
    /// Writes the generated config (create dirs), and if this socket's server is already running
    /// applies it with `source-file`. Returns the config path.
    pub fn ensure_config(&self) -> io::Result<PathBuf>;
    /// `env -u TMUX <tmux> -L <sock> -f <conf> new-session -A -s <name> -c <cwd'> -- <argv...>`
    /// cwd' = `effective_cwd(cwd)`. env = `terminal_env()`.
    pub fn attach_or_create(&self, name: &str, cwd: &Path, argv: &[String]) -> LaunchSpec;
    /// Names of live sessions on this socket; server not running → empty set (no error).
    pub fn alive_sessions(&self) -> HashSet<String>;
    pub fn has_session(&self, name: &str) -> bool;
    pub fn kill(&self, name: &str) -> Result<(), TmuxError>;
    /// For every live session: the top-level session .jsonl files (direct children of a project
    /// dir under `root`) that any process in its pane process tree holds open
    /// (`#{pane_pid}` → /proc descendants → /proc/<pid>/fd symlinks). omp keeps its current
    /// session file open for writing, so this maps tmux sessions ↔ omp session files even after
    /// omp switches sessions in place (/new, /resume). Linux-only; elsewhere empty map.
    pub fn session_files(&self, root: &Path) -> HashMap<String, Vec<PathBuf>>;
}

pub fn session_name_for(id: &str) -> String;     // "omp-" + id with every char not [A-Za-z0-9_-] → '_'
pub fn new_session_name(now: SystemTime) -> String; // "omp-new-<unix-ms>"
/// Degraded mode (no tmux): run argv directly; same env/cwd rules.
pub fn direct_launch(cwd: &Path, argv: &[String]) -> LaunchSpec;
/// cwd if it is an existing dir, else $HOME (else "/").
pub fn effective_cwd(cwd: &Path) -> PathBuf;
/// [("TERM","xterm-256color"),("COLORTERM","truecolor"),("TERM_PROGRAM","omp-deck"),
///  ("PI_FORCE_IMAGE_PROTOCOL","kitty"),("PI_KITTY_PLACEHOLDERS","1"),("PI_FORCE_HYPERLINKS","1")]
pub fn terminal_env() -> Vec<(String, String)>;
/// The generated tmux.conf text (see docs/notes/tmux.md); ends with `set-environment -g` of the
/// PI_* overrides above.
pub fn config_text() -> String;
```

### `deck_core::config`

```rust
pub fn config_dir() -> PathBuf;   // $XDG_CONFIG_HOME/omp-deck (dirs::config_dir()), fallback ~/.config/omp-deck

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub window: Option<WindowGeometry>,
    pub sidebar_width: f32,              // default 300.0
    pub font_size: f32,                  // default 14.0 (points)
    pub theme: Theme,                    // default Dark
    pub open_tabs: Vec<TabState>,
    pub active_tab: Option<usize>,
    pub collapsed_groups: Vec<PathBuf>,  // collapsed project cwds
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct WindowGeometry { pub x: Option<f32>, pub y: Option<f32>, pub width: f32, pub height: f32, pub maximized: bool }
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum Theme { #[default] Dark, Light }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TabState {
    pub tmux_name: String,            // tmux session name (stable key)
    pub cwd: PathBuf,
    pub session_path: Option<PathBuf>,// resumed .jsonl (None for a fresh `omp`)
    pub title: String,                // last known tab label
}
impl AppConfig {
    pub fn load() -> AppConfig;                         // config_dir()/state.json; missing/corrupt → default (corrupt logged)
    pub fn load_from(path: &Path) -> AppConfig;
    pub fn save(&self) -> Result<(), ConfigError>;      // atomic: write tmp + rename
    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError>;
}
```

## deck_term (crate `deck-term`: PTY + VT + egui widget; deps egui, epaint[color_fonts], alacritty_terminal 0.26, arboard)

Facts: docs/notes/alacritty-api.md, egui-input.md, egui-fonts.md, tmux.md (read them; do not re-derive).

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnSpec {
    pub program: String, pub args: Vec<String>, pub cwd: PathBuf, pub env: Vec<(String, String)>,
    /// true when `program` is a tmux client (omp-deck's normal mode). Selects key-encoding rules
    /// (see "Key encoding") because tmux, not the inner app, is the outer terminal's peer.
    pub tmux_client: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TermTheme { #[default] Dark, Light }

#[derive(Clone)]
pub struct TermOptions {
    pub scrollback: usize,          // default 10_000 (local scrollback; tmux keeps its own)
    pub theme: TermTheme,
    pub clipboard: Clipboard,       // shared system clipboard (one per app)
}

/// The app's single system clipboard (arboard, CLIPBOARD + PRIMARY). Clone = same instance.
/// Lazily created; if arboard fails (no display) every call is a logged no-op/None.
#[derive(Clone)]
pub struct Clipboard { .. }
impl Clipboard {
    pub fn new() -> Clipboard;
    pub fn get_text(&self) -> Option<String>;
    pub fn set_text(&self, text: &str);
    pub fn get_primary(&self) -> Option<String>;
    pub fn set_primary(&self, text: &str);
}

/// Install terminal font families into egui (call once, from the eframe creator). Starts from
/// `FontDefinitions::default()` (UI fonts unchanged) and adds families `term`, `term-bold`,
/// `term-primary` (primary face only, for has_glyph classification). Primary = `fc-match -f '%{file}' monospace`
/// (bold = `fc-match -f '%{file}' monospace:bold`), fallbacks = existing files among the chain in
/// egui-fonts.md (DejaVu Sans Mono, Source Code Pro, Noto Sans Symbols 2, Noto Sans Symbols [wght],
/// Noto Sans Mono CJK SC (.ttc idx 2), Noto Color Emoji COLRv1, Noto Emoji). Missing files skipped.
pub fn install_fonts(ctx: &egui::Context) -> FontReport;
#[derive(Clone, Debug)] pub struct FontReport { pub primary: Option<PathBuf>, pub loaded: Vec<PathBuf>, pub missing: Vec<String> }

pub struct Terminal { .. }
impl Terminal {
    /// Spawns the PTY child (alacritty tty + EventLoop thread). Initial size 80x24 until first show().
    pub fn spawn(spec: SpawnSpec, opts: TermOptions, ctx: egui::Context) -> std::io::Result<Terminal>;
    /// Drains pending terminal events (answers ColorRequest/TextAreaSizeRequest/ClipboardLoad,
    /// stores ClipboardStore, records title/bell/exit). The app calls this every frame for every
    /// tab (hidden tabs too); TerminalView::show calls it for the visible one. Never blocks on I/O
    /// except a clipboard read for OSC 52 load.
    pub fn poll(&mut self) -> TerminalEvents;
    pub fn title(&self) -> Option<&str>;        // last OSC 0/2 title (None after reset)
    pub fn exit_code(&self) -> Option<i32>;     // Some once the child exited (signal → -1)
    pub fn is_exited(&self) -> bool;
    pub fn set_theme(&mut self, theme: TermTheme);
    /// Ends the child: Msg::Shutdown → Pty drop SIGHUPs the child. For tmux tabs the app instead
    /// kills the tmux session via deck_core (the client then exits on its own).
    pub fn kill(&mut self);
    pub fn write(&self, bytes: &[u8]);          // raw input to the PTY
}
/// Drop: sends Msg::Shutdown without joining (detaches: SIGHUP to the tmux *client* only;
/// tmux server/session survive — verified).

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalEvents {
    pub title_changed: Option<String>,  // Some("") = title reset
    pub exited: Option<i32>,            // reported exactly once
    pub bell: bool,
}

pub struct TerminalView<'a> { .. }
impl<'a> TerminalView<'a> {
    pub fn new(term: &'a mut Terminal) -> Self;
    pub fn font_size(self, points: f32) -> Self;     // default 14.0
    pub fn show(self, ui: &mut egui::Ui) -> TerminalResponse;   // fills available rect
}
pub struct TerminalResponse {
    pub response: egui::Response,
    pub events: TerminalEvents,         // merged poll() result for this frame
    pub open_url: Option<String>,       // Ctrl+click on an OSC 8 hyperlink; app opens it (xdg-open)
}
```

### Input routing contract (egui side)
- App MUST set `NativeOptions.clipboard_shortcuts = false` and `ctx.options_mut(|o| o.zoom_with_keyboard = false)`
  (egui-input.md §0). There is no egui clipboard backend: all system clipboard I/O goes through `Clipboard`.
- App shortcuts are taken first: the app calls `ctx.input_mut(|i| i.consume_key(mods, key))` for its own
  shortcuts (Ctrl+PgUp/PgDn, Ctrl+Shift+T, …) BEFORE showing the terminal; the focused terminal processes
  every remaining `Event::Key`/`Event::Text`/`Event::Ime` and holds focus-lock (tab, arrows, escape).
- Inside the terminal: Ctrl+Shift+C copy selection; Ctrl+Shift+V and Shift+Insert paste CLIPBOARD
  (bracketed when mode set); Ctrl+C/X/V → 0x03/0x18/0x16; Shift+middle-click pastes PRIMARY;
  selection is mirrored to PRIMARY on release.

### Key encoding (input.rs; pure fns, unit-tested)
1. Kitty flags active in TermMode (DISAMBIGUATE_ESC_CODES…; direct mode only, `Config.kitty_keyboard = true`)
   → kitty CSI-u per active flags.
2. else `tmux_client` → tmux always requests modifyOtherKeys 2 from the outer terminal (tmux.md):
   keys legacy can't express (Shift/Ctrl/Alt+Enter, Ctrl+Tab, Ctrl+Shift+letter, Ctrl+digit,
   Ctrl+punctuation without a C0 mapping, Shift+Space/Backspace with mods…) → `CSI 27;<mod>;<code>~`.
   Lone Escape → `ESC O [` (tmux ?7727 application-escape form; avoids tmux's 500 ms ESC delay).
   Alt+char → ESC + char. Everything else xterm legacy.
3. else xterm legacy (Shift+Enter → `\r`, Alt+Enter → `ESC \r`).
xterm legacy: arrows/Home/End honour APP_CURSOR (`ESC O A` vs `ESC [ A`), modified `ESC [1;<mod>A`,
F1-F4 `ESC O P..S` / `ESC[1;<mod>P`, F5-F12 `ESC[15~…`, Insert/Delete/PgUp/PgDn `ESC[2~/3~/5~/6~`,
Backspace 0x7f (Ctrl+Backspace 0x08, Alt+Backspace ESC 0x7f), Tab 0x09, Shift+Tab `ESC[Z`, Enter `\r`.

### Mouse/wheel/paste/focus
- Mouse reporting when `mode & MOUSE_MODE` and Shift not held: SGR (`ESC[<b;x;yM/m`) if SGR_MOUSE, else
  UTF-8 (?1005) or legacy X10 (clamped 223). Click/drag/motion per mode. Wheel → buttons 64/65, one report per line.
- Wheel without mouse mode: ALT_SCREEN && ALTERNATE_SCROLL → arrow keys (3 per notch); else local scrollback.
- Shift+drag always local selection (double-click semantic, triple-click line).
- Paste: BRACKETED_PASTE → `ESC[200~`+text(with any `ESC[201~` removed)+`ESC[201~`; else `\r\n`/`\n` → `\r`.
- Focus in/out → `ESC[I`/`ESC[O` when FOCUS_IN_OUT (on widget focus change AND window focus change).
- Exited child → banner `[process exited: <code>]` painted over the bottom row; tab stays.

### deck_term additions (accepted)
- `pub mod input` — pure encoders (`encode_key`, `encode_mouse`, `encode_paste`, `encode_focus`,
  `encode_alt_scroll`, `encode_text` + their types), public so integration tests can drive them.
- `impl Default for TermOptions` — scrollback 10_000, `TermTheme::Dark`, `Clipboard::new()`.

### Fix-loop contract additions (P6)
- `deck_term::Terminal::set_focused(&mut self, focused: bool)` — records focus state and, on a change,
  writes `ESC[I`/`ESC[O` when FOCUS_IN_OUT is set. TerminalView uses the same state, so the app calls
  `set_focused(false)` on the previously active tab when switching tabs (hidden tabs are never shown).
- `deck_core::sessions::SessionWatcher::root_exists(&self) -> bool` — root availability observed by the
  scanner thread on its last pass (UI never stats the root itself).
- `SessionsRoot::at`/`resolve` absolutize the path lexically (no existence requirement).
- Key encoding rule 2 correction: Alt+Enter and Alt+char are sent as `ESC`+byte (tmux maps `ESC \r` to
  `CSI 13;3u` for omp); modifyOtherKeys `CSI 27;mod;code~` is used for Shift/Ctrl combos legacy can't express.
- Direct mode (no tmux): the terminal tracks the child's `CSI > 4 ; n m` modifyOtherKeys requests itself
  (alacritty ignores them) and encodes per rule 2 while level 2 is active and kitty flags are off.
- `Terminal::poll` never blocks on I/O: OSC 52 loads are answered asynchronously by the clipboard worker.
  `Clipboard` owns arboard on a worker thread: `set_*` enqueue; `get_*` wait ≤ 500 ms then `None`.
- `deck_term::input::encode_key(&KeyInput, TermMode, KeyRules)` with `KeyRules { Legacy, ModifyOtherKeys, Tmux }`
  (Tmux = modifyOtherKeys + Esc as `ESC O [`). Kitty REPORT_EVENT_TYPES follows kitty's encoder: text keys
  report releases as CSI-u; unmodified Enter/Tab/Backspace releases only with REPORT_ALL_KEYS_AS_ESC.
- Known platform limit: winit 0.30 X11 reports non-emulated button 4/5 wheel clicks (XTest) on press and
  release, doubling wheel steps under Xvfb only; real mice use XI2 smooth-scroll axes (one step per notch).

## Wave 2: chrome redesign, omp updates, omp settings, sidebar context menus

Facts: `docs/notes/omp-cli.md` (omp 18.12.3 CLI, verified in a sandbox) and `docs/notes/egui-style.md`
(+ compiled demo `docs/notes/assets/egui-style-demo.rs`, screenshot `assets/egui-style-demo.png`).
Policy: omp performs every write to its own store/config through its CLI; OmpDeck never writes
`~/.omp/**` itself. Every omp invocation is blocking and MUST run on a worker thread.

### `deck_core::config` additions
```rust
pub struct AppConfig { /* existing fields */
    pub native_decorations: bool,   // default false → OmpDeck draws its own title bar (CSD); true → KWin frame
    pub check_updates: bool,        // default true → `omp update --check` at startup and every 6 h
}
```
Old state.json files without these keys load with the defaults (`#[serde(default)]` already on the struct).

### `deck_core::omp` (new module)
```rust
#[derive(Debug, thiserror::Error)]
pub enum OmpError {
    #[error("failed to run omp: {0}")] Spawn(#[from] std::io::Error),
    /// Non-zero exit. `message` = trimmed stderr with a leading "Error: "/"error: " removed
    /// (falls back to stdout when stderr is empty). Never contains a secret value.
    #[error("{message}")] Failed { code: Option<i32>, message: String },
    #[error("unexpected omp output: {0}")] Parse(String),
}

#[derive(Clone, Debug)]
pub struct Omp { /* program path */ }
impl Omp {
    /// First executable `omp` on PATH, else `~/.local/bin/omp`.
    pub fn detect() -> Option<Omp>;
    pub fn at(program: impl Into<PathBuf>) -> Omp;          // tests
    pub fn program(&self) -> &Path;
    /// Every command below runs with `current_dir("/")` (no project `.omp/config.yml` layer),
    /// stdin null, stdout/stderr captured, NO_COLOR=1.
    pub fn version(&self) -> Result<String, OmpError>;      // "omp/18.12.3" → "18.12.3"
    pub fn check_update(&self) -> Result<UpdateStatus, OmpError>;   // `omp update --check`
    /// Merges `config list` (text: tab + enum choices + order), `config list --json` (type, value,
    /// description, redacted) and defaults (`config list --json` with `PI_CODING_AGENT_DIR` = an empty
    /// temp dir, cwd = an empty temp dir, all other `PI_*` vars removed; temp dirs deleted after).
    /// The three commands run concurrently.
    pub fn load_settings(&self) -> Result<SettingsCatalog, OmpError>;
    /// `omp config set <key> --json -- <encoded>` (value is ONE argv element after `--`, so values starting
    /// with '-' are not taken as flags; anything after `--` is value text, so `--json` must precede it).
    /// Returns the saved value from the JSON reply (secrets: `Value::Null`; their stdout is never logged).
    /// A set secret is listed with `value = Some("********")` (`SECRET_PLACEHOLDER`); never edit/echo it.
    /// `Omp::with_env(key, value)` adds env to every command (tests sandbox `PI_CODING_AGENT_DIR`).
    pub fn set_setting(&self, setting: &Setting, value: &serde_json::Value) -> Result<serde_json::Value, OmpError>;
    pub fn reset_setting(&self, key: &str) -> Result<(), OmpError>;   // `omp config reset <key> --json`
    /// Omp-native move: `omp session pack <src> <tmp.tar>` then `omp session unpack <tmp.tar> --cwd <dest>`;
    /// the tar is always removed. omp deletes the original when it is a prefix of the archive
    /// (`Replaced`), so this is copy-then-delete-original performed by omp. Fails with nothing changed
    /// while a live omp process writes the session ("another live omp process…").
    pub fn move_session(&self, src: &Path, dest_cwd: &Path) -> Result<MoveOutcome, OmpError>;
}

/// argv for a terminal tab (same form as `omp --resume`): `["omp","--fork",<src>,"--cwd",<dest>]`.
/// omp writes the copy (new id, artifacts copied, header cwd = dest) as it starts; source untouched.
pub fn fork_argv(src: &Path, dest_cwd: &Path) -> Vec<String>;
/// argv for an update tab: Omp → ["omp","update"], Plugins → ["omp","update","--plugins"],
/// Canary → ["omp","update","--canary"], Stable → ["omp","update","--stable"].
pub fn update_argv(kind: UpdateKind) -> Vec<String>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum UpdateKind { Omp, Plugins, Canary, Stable }
/// argv for the "Install omp" tab (TabRole::InstallOmp, direct, never persisted), offered while
/// `Omp::detect()` is None: `sh -c` fetching `INSTALL_URL` (https://omp.sh/install) with curl, else
/// wget, into a variable (a failed download fails the tab), then `sh -s -- --binary` (prebuilt binary
/// → `$PI_INSTALL_DIR` or `~/.local/bin`, no bun/root). Exit 0 → re-run `Omp::detect()` and adopt it
/// (version, models, usage) without a restart. All omp tab argv (sessions, resume, restart, fork,
/// update) use the detected binary as argv[0], since `~/.local/bin` may not be on PATH yet.
pub fn install_argv() -> Vec<String>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateStatus { pub current: String, pub latest: Option<String> } // latest None = up to date

#[derive(Clone, Debug, PartialEq)]
pub struct MoveOutcome { pub new_path: PathBuf, pub kind: MoveKind }
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MoveKind { Created, Replaced, Forked { new_id: String } }  // Forked: original left in place

#[derive(Clone, Debug, PartialEq)]
pub struct SettingsCatalog { pub tabs: Vec<SettingsTab> }   // omp's tab order; "internal" last
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsTab { pub id: String, pub label: String, pub settings: Vec<Setting> }
// labels: appearance Appearance, model Model, interaction Interaction, context Context, memory Memory,
// files Files, shell Shell, tools Tools, tasks Tasks, providers Providers, internal Advanced;
// unknown id → capitalized id.
#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    pub key: String,
    pub kind: SettingKind,
    pub value: Option<serde_json::Value>,    // None = unset (or secret)
    pub default: Option<serde_json::Value>,
    pub description: String,
    pub secret: bool,                        // JSON `redacted` or a known credential key (omp-cli.md A1.5)
}
#[derive(Clone, Debug, PartialEq)]
pub enum SettingKind { Bool, Number, Enum(Vec<String>), String, Array, Record }
impl Setting {
    pub fn label(&self) -> String;     // last key segment humanized: "compactThinkingLevel" → "Compact thinking level"
    pub fn section(&self) -> &str;     // key up to the last '.', "" if none ("statusLine.preset" → "statusLine")
    pub fn is_modified(&self) -> bool; // value differs from default (secret: value set/redacted)
}
/// Value → the single CLI argument: bool "true"/"false", number as JSON number text, enum/string raw
/// text (strings JSON-quoted when they have leading/trailing whitespace), array/record compact JSON.
pub fn encode_value(kind: &SettingKind, value: &serde_json::Value) -> Result<String, OmpError>;
/// Pure parsers (unit-tested against captured output):
pub fn parse_update_check(stdout: &str) -> Result<UpdateStatus, OmpError>;
pub fn parse_unpack(stdout: &str, stderr: &str) -> Result<MoveOutcome, OmpError>;
pub fn parse_settings(list_text: &str, list_json: &str, defaults_json: &str) -> Result<SettingsCatalog, OmpError>;
```

### omp-deck (app) behavior contract
- Chrome: "Midnight neon" theme (deep navy/graphite surfaces, violet→cyan accent gradient) + a matching
  light variant; UI font Adwaita Sans (fallback Cantarell / Noto Sans / egui default) added with
  `ctx.add_font` so emoji/fallback faces stay; icons from `egui_material_icons` (initialize AFTER
  `deck_term::install_fonts`). Terminal grid colors are unchanged.
- Client-side title bar unless `native_decorations`: logo, inline tab strip, update badge, settings
  button, app menu, minimize/maximize/close; drag → `ViewportCommand::StartDrag`, double-click toggles
  maximize, 6 px edge/corner zones → `BeginResize` with matching cursors (not when maximized).
- Settings = an overlay window (see "Settings is a window" below; it was a special non-terminal tab) with omp's
  tabs as a nav rail plus an "OmpDeck" section (font size, theme, title bar style, update checks).
- Sidebar context menus (session row, project header); copy = new tab running `fork_argv` in a fresh
  `omp-new-<ms>` tmux session; move = confirm modal → stop the session if alive (tmux kill, close its tab)
  → `move_session` (retry ≤ 10 × 300 ms on the live-writer error) → rescan → reopen in a tab if it had one.
- Async results (settings writes, update checks, moves) surface as toasts; errors keep omp's message.

### Wave 2 fix-loop additions
```rust
// deck_core::sessions
/// The newest top-level session file under `root` (any project dir) with mtime >= `since` whose
/// header has `"parentSession": <parent_id>`; bounded header reads only (same 16 KiB rule as scan),
/// files older than `since` are skipped by metadata alone. None if not (yet) present.
pub fn find_fork(root: &SessionsRoot, parent_id: &str, since: SystemTime) -> Option<PathBuf>;
```
- Copy flow: the copy tab starts as "copy pending"; the app polls `find_fork` on a worker (≈1 s,
  ≤ 2 min). Found → tab.session_path = path (tab now counts as that session's tab), success toast.
  Process exits first → error toast pointing at the tab output.
- A session row counts as open/running if any tab's `session_path` equals it, in addition to the
  tmux fd mapping. Move's reopen uses the normal open path (`session_name_for(id)` + `--resume`).

## Wave 3: session status bar, model/thinking switcher, session actions

Facts: `docs/notes/omp-status.md` (status-line segments, jsonl schema + parsing pseudo-spec §3.2,
git/PR, breadcrumb, title glyph) and `docs/notes/omp-actions.md` (slash commands, injection bytes §3,
`/switch` + `/effort` §6, per-button recommendations §7). omp is now 18.12.5.
Decision: NO collab guest connection (it posts "joined/left" notices into the user's transcript,
bumps `collab:N`, and re-downloads the whole transcript on join). Live data = jsonl tail + pane
title glyph + git (+ `gh` for PR). Actions = slash-command/hotkey injection into the tab's PTY or a
new tab running an omp CLI.

### deck_term additions
```rust
impl Terminal {
    /// Instant the last 0x03 byte was written to the PTY (from key input or `write`). omp exits on
    /// two Ctrl+C within 500 ms; injectors must keep ≥ 650 ms distance.
    pub fn last_ctrl_c(&self) -> Option<Instant>;
    /// Visible text of the cursor's screen row (wide-char spacers skipped, trailing blanks trimmed);
    /// used to detect an unsent draft in omp's composer.
    pub fn cursor_line(&self) -> String;
}
```

### deck_core additions
```rust
// deck_core::sessions
impl SessionsRoot { pub fn agent_dir(&self) -> PathBuf; }  // parent of the sessions root

// deck_core::tmux
impl Tmux { pub fn pane_tty(&self, session: &str) -> Option<String>; } // `display -p -t <s> '#{pane_tty}'`

// deck_core::omp
// `omp models --json`, enriched with catalog `int`/`tps` from a concurrent headless RPC
// `get_available_models` and measured speed from agent.db `model_perf` (either may be absent).
impl Omp { pub fn models(&self) -> Result<Vec<ModelInfo>, OmpError>; }
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelInfo {
    pub selector: String,            // "provider/id" (what `/switch` takes)
    pub provider: String, pub id: String, pub name: String,
    pub context_window: Option<u64>, pub max_tokens: Option<u64>, pub reasoning: Option<bool>,
    pub thinking: Vec<String>,       // supported effort levels in order; empty = no thinking
    pub input: Vec<String>,          // modalities: "text", "image"
    pub cost_input: Option<f64>, pub cost_output: Option<f64>, pub cost_cache_read: Option<f64>, // $ per M
    pub pricing: Option<Pricing>,    // pricingStatus: Fixed | Free | Included | Variable | Unknown
    pub intelligence: Option<f64>,   // catalog `int`
    pub catalog_tps: Option<f64>,    // catalog `tps`; non-positive = unmeasured → None
    pub measured: Option<MeasuredSpeed>, // { tps, ttft_ms: Option<f64>, samples, tier: Option<String> }
}

// deck_core::status (new)
/// `<agent_dir>/terminal-sessions/<tty with "/dev/" stripped, "/"→"-">` (omp-actions.md §4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breadcrumb { pub cwd: PathBuf, pub session: PathBuf, pub fresh: bool }
pub fn read_breadcrumb(agent_dir: &Path, tty: &str) -> Option<Breadcrumb>;

/// Incremental jsonl reader (omp-status.md §2a, §3.2): keyed on (dev, ino); resets on inode change or
/// shrink; line 0 is the 256-byte title slot (re-read each refresh); appended bytes parsed from the
/// last complete line; prefilter lines by substring before JSON parsing.
pub struct SessionStatsReader { .. }
impl SessionStatsReader {
    pub fn new(path: PathBuf) -> Self;
    pub fn path(&self) -> &Path;
    /// Reads what changed since the last call. Ok(true) if the stats changed.
    pub fn refresh(&mut self) -> io::Result<bool>;
    pub fn stats(&self) -> &SessionStats;
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionStats {
    pub title: Option<String>,
    pub model: Option<String>,               // last model_change "provider/id"
    pub thinking: Option<String>,            // effective level (None = model has no thinking)
    pub thinking_configured: Option<String>, // e.g. "auto"
    pub input_tokens: u64, pub output_tokens: u64, pub cache_read: u64, pub cache_write: u64,
    pub cost: f64,                           // Σ assistant usage.cost.total + model_usage (omp's rule)
    pub cost_detail: CostDetail,             // recorded costs and matching token counts, by source/type
    pub context_tokens: Option<u64>,         // last good assistant input+cacheRead+cacheWrite
    pub last_turn_failed: bool,              // last assistant stopReason is error (Retry button)
    pub last_assistant_text: Option<String>, // text parts of the last assistant message (≤ 256 KiB)
}
pub struct CostDetail { pub assistant: CostSource, pub side: CostSource }
pub struct CostPart { pub usd: f64, pub tokens: u64 }
pub struct CostSource {
    pub records: u64, pub total: f64, pub itemized: u64,
    pub input: CostPart, pub output: CostPart, pub cache_read: CostPart, pub cache_write: CostPart,
    pub unitemized_records: u64, pub unitemized: CostPart,
    pub uncosted: u64, pub uncosted_tokens: u64,
} // Components include only records with all four usable components and a usable total.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitInfo { pub branch: String, pub ahead: u32, pub behind: u32, pub staged: u32, pub unstaged: u32, pub untracked: u32, pub pr: Option<PrInfo> }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrInfo { pub number: u64, pub url: String }
/// `git -C <cwd> status --porcelain=v2 --branch -unormal` (5 s timeout); None if not a repo / no git.
pub fn git_info(cwd: &Path) -> Option<GitInfo>;   // pr filled by the watcher only
pub fn parse_git_status_v2(out: &str) -> Option<GitInfo>;   // pure, tested

/// One background thread tracking the ACTIVE tab only.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusTarget {
    pub tmux: Option<(Tmux, String)>,   // tab's tmux client + session name (None in direct mode)
    pub session: Option<PathBuf>,        // tab's known session file (fallback when no breadcrumb)
    pub cwd: PathBuf,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionStatus {
    pub session: Option<PathBuf>,        // current file (breadcrumb wins; follows /new, /fork, /move)
    pub fresh: bool,                     // breadcrumb says not yet persisted
    pub cwd: PathBuf,
    pub stats: SessionStats,
    pub git: Option<GitInfo>,
}
pub struct StatusWatcher { .. }
impl StatusWatcher {
    /// jsonl/breadcrumb every 1 s, git every 3 s, `gh pr view --json number,url` once per (cwd, branch)
    /// when `gh` exists and branch isn't the default/detached; `on_update` after a changed snapshot.
    pub fn spawn(agent_dir: PathBuf, on_update: impl Fn() + Send + 'static) -> StatusWatcher;
    pub fn set_target(&self, target: Option<StatusTarget>);   // immediate refresh on change
    pub fn refresh_now(&self);
    pub fn latest(&self) -> Option<Arc<SessionStatus>>;        // for the current target only
}   // Drop stops + joins.
```

### omp-deck behavior
- Bottom status bar (only for terminal tabs running omp): busy indicator (from the tab title glyph:
  `π > …` idle, braille spinner busy, `!` attention), model chip + thinking glyph (dropdown), path,
  git branch + `*N +N ?N` + PR, context-usage meter (tokens / window from `ModelInfo`), ↑in ↓out
  tokens, cost; right side action buttons. Repaint only on data change (spinner animates only while busy).
- Cost hover: recorded input/output/cache-read/cache-write dollars and token counts, separately for
  assistant replies and `model_usage` calls. Missing components retain the total as unitemized;
  missing costs retain tokens as uncosted. Gaps between components and totals are shown explicitly.
  No historical tokens are repriced with today's catalog. Scope: all branches, no compaction reset;
  task/subagent runs and spend not yet written to the file are excluded.
- Model dropdown: models from `Omp::models()` (cached; refresh button), searchable, grouped by provider,
  current marked; thinking-level selector limited to `off`, `auto` + the model's levels.
  Apply with `/switch <selector>[:level]` and `/effort <level>` injection.
- Injection (omp-actions.md §3.7/§3.10): per-tab serialized queue driven by frame time (never sleeps on
  the UI thread): if the cursor line holds a draft → confirm modal (it will be cleared) → Ctrl+C
  (respect `last_ctrl_c` ≥ 650 ms) → wait 650 ms → `ESC[200~<cmd>ESC[201~` → 150 ms →
  (idle only) Esc → 150 ms → Enter. Idle-only actions are disabled while busy. Every key (Ctrl+C,
  Esc, Enter, hotkeys) goes through `Terminal::send_key`, never as raw bytes (ConPTY merges a raw
  trailing `ESC` with the next write once win32-input-mode is in use); only the paste is raw.
- Actions: Handoff (idle, optional focus modal), Compact (idle; soft/snapcompact/focus variants),
  Fork to new tab (`fork_argv(path, cwd)` + copy-pending linking), Rename (`/rename <title>`; auto-name),
  Plan mode toggle (Alt+Shift+P), Agent hub (Alt+A), Context (`/context`), Retry (F5, shown when
  `last_turn_failed`), Stop turn (Esc, busy only), Copy last response (clipboard), Export HTML
  (`omp --export <jsonl>` with cwd = `$XDG_CACHE_HOME/omp-deck/exports`, then xdg-open).
- The tab's `session_path` follows `SessionStatus.session` (keeps sidebar mapping right after /new, /fork).

### Wave 3 fix-loop additions
```rust
// deck_term — replaces `cursor_line` (removed).
pub struct ScreenText { pub lines: Vec<String>, pub cursor_row: usize, pub cursor_col: usize }
impl Terminal {
    /// Visible rows of the active screen (viewport at the bottom, i.e. ignoring local scrollback),
    /// wide spacers skipped, trailing blanks trimmed. Called only on user actions.
    pub fn screen_text(&self) -> ScreenText;
    /// While `Instant::now() < until`, ALL user keyboard/paste/IME input to this terminal is dropped
    /// (mouse wheel/selection unaffected; focus reports unaffected). `write()` is never held.
    /// Used by injectors so the user cannot interleave Enter / Ctrl+C into an injection.
    pub fn hold_input_until(&self, until: Instant);
    /// One synthetic key stroke (press + release) encoded like the user's own key under the
    /// child's current protocol (`input::encode_stroke`; win32 modifier records restored to what
    /// the child last saw). Never held; counts as Ctrl+C for `last_ctrl_c`.
    pub fn send_key(&self, key: input::Key, mods: input::Mods);
}
```
- Focus reports: a click on app chrome (status bar, menus, dialogs) while a terminal tab is active must
  NOT produce `ESC[O`/`ESC[I` pairs adjacent to injected bytes. An injected lone `ESC` must be followed
  by ≥ 100 ms without further PTY bytes from the app (omp merges `ESC` + `ESC[I` into one key → Stop fails).
- Injection: idle-only jobs require `Activity::Idle` exactly (not Attention/Unknown); a job aborts
  without sending more bytes if activity leaves Idle before its final Enter; user input is held from the
  first injected byte until 150 ms after the final byte; a tab close is deferred until its injector
  is at a job boundary (≤ ~1.5 s, then close).
- Draft detection reads the composer region (rows around the cursor matching the composer frame of
  the configured `composer.shape`), not arbitrary rows; if the cursor is not in a recognizable
  composer (an omp overlay/picker is open), slash jobs are refused with a toast ("Close omp's open
  dialog first"), hotkey jobs still run.
- Stop: `ESC`, then after 650 ms, if the title still shows busy, one more `ESC` (never two within 500 ms).
- Opening a sidebar session never attaches a tmux session that now runs another session file
  (after `/new`, `/fork`, `/resume`): consult `Tmux::session_files`; attach to whichever tmux session
  holds this file, else create `omp-<id>-<unix-ms>`.
- deck_core breadcrumb trust: if the pane start time is unknown, trust only a breadcrumb naming the
  target's known session.
- deck_term `Terminal::set_visible(&self, bool)`: output-driven repaints are coalesced (visible ≤ one
  per 16 ms, hidden ≤ one per 250 ms); the app marks only the active tab visible. Window title updates
  from omp's spinner are throttled to 1 Hz by the app.
- deck_term `pub fn wait_detached(timeout: Duration)`: joins in-flight detach-flush workers (from
  dropping a `Terminal` with unwritten input); omp-deck calls it after `eframe::run_native` returns.

## Wave 4: model picker favorites, native Agent Hub, per-folder mode

### deck_core::config additions (serde default, backward compatible)
```rust
pub struct AppConfig {
    // …existing…
    pub favorite_models: Vec<String>,          // `ModelInfo.selector`s, insertion order
    pub model_provider_filter: Option<String>, // None = "All providers"
    pub folder_scope: Option<PathBuf>,         // last sidebar scope (None = global view)
    pub recent_folders: Vec<PathBuf>,          // most-recent first, deduped, ≤ 10
    pub folder_tabs: BTreeMap<PathBuf, FolderTabs>, // per-folder open tabs (folder mode launch/restore)
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct FolderTabs { pub open_tabs: Vec<TabState>, pub active_tab: Option<usize> }
impl AppConfig {
    pub fn toggle_favorite(&mut self, selector: &str) -> bool;  // returns new state
    pub fn push_recent_folder(&mut self, dir: PathBuf);         // dedupe, front, cap 10
}
```

### Model picker (omp-deck)
- Below the search field: provider dropdown "All providers (N)" + each provider with its model count
  (selection persisted in `model_provider_filter`; unknown provider → All).
- "★ Favorites" section first (favorites within the current provider filter and search), then the
  provider groups (All) or the single provider's list. Every row has a star toggle (☆ empty / ★ filled,
  accent) that does NOT select the model; favorites persisted in `favorite_models`.
- Order inside a provider: newest first per `docs/notes/model-order.md` (series rank interleave,
  version tuple desc, alias before dated, date desc, id, name), implemented as a pure tested function
  using that note's 38-row test table.

### Per-folder mode (omp-deck)
- Enter: CLI `omp-deck [FOLDER]` (positional) or `--folder <dir>`; sidebar scope menu "Open folder…"
  (kdialog/zenity picker via the existing `transfer::picker_command`, plus a typed-path field) and recent
  folders; project-group context menu "Focus this folder". Leave: scope menu "All projects".
- Scope = sessions whose header cwd equals the folder or is inside it (path-component prefix,
  canonicalized/`~`-insensitive); grouping unchanged. Filter box works within the scope. Empty scope →
  empty state with "New session in <folder>". A "+ New session" for the folder is always visible.
- Scope persists in `folder_scope`; CLI folder overrides it for that run. Window title
  "OmpDeck — <folder name>" in folder mode. Running indicators / tabs of out-of-scope sessions stay
  (tabs are never closed by a scope change).
- Tabs: when launched with a CLI folder, restore `folder_tabs[folder]` instead of the global
  `open_tabs`; on exit save tabs to the scope the app was launched with (CLI folder → `folder_tabs`,
  else global `open_tabs`).

### Native Agent Hub
Facts: `docs/notes/agent-hub.md` (file layout §2, parent↔child mapping + status inference §3, live
tail rules §4, render shapes §6). Read-only from files; no collab guest; kill/chat/revive are NOT done
natively (only "Open in omp's Agent Hub" = `ESC a` injection via the existing injector).
UI dependency (historical): `egui_commonmark` 0.26 rendered assistant text / output markdown until the transcript popup
moved onto the chat view's own renderer (`chat_view::md`, see "Transcript popup on the chat renderer").

```rust
// deck_core::agents (new)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentStatus { Running, Done, Failed, Aborted, Interrupted }
#[derive(Clone, Debug, PartialEq)]
pub struct AgentSummary {
    pub id: String,                 // file stem, e.g. "CoreStatus" or "M2cCore.M2cSaveService"
    pub parent_id: Option<String>,  // None = spawned by the main session
    pub depth: usize,
    pub path: PathBuf,              // transcript .jsonl
    pub advisor: bool,
    pub agent: Option<String>,      // session_init.agent ("task", "scout", …)
    pub model: Option<String>,      // provider/id (latest model_change, else resolvedModel)
    pub thinking: Option<String>,
    pub task_gist: String,          // preamble stripped, `# Target` section preferred, ≤ 1000 chars
    pub task: String,               // full assignment text (≤ 64 KiB)
    pub status: AgentStatus,
    pub error: Option<String>,      // last errorMessage for Failed/Aborted
    pub current: Option<String>,    // running: pending tool ("bash · cargo test", intent preferred)
    pub created: Option<SystemTime>, pub last_activity: Option<SystemTime>,
    pub duration: Option<Duration>, // last entry − header timestamp
    pub requests: u32, pub tool_calls: u32, pub tokens: u64, pub cost: f64,
    pub context_tokens: Option<u64>,
    pub output_path: Option<PathBuf>, // `<id>.md` when size > 0
}
#[derive(Clone, Debug, PartialEq)]
pub struct AgentsTarget { pub session: PathBuf, pub owner_alive: bool } // owner_alive: the tab's omp runs
#[derive(Clone, Debug, Default)]
pub struct AgentsSnapshot { pub session: PathBuf, pub agents: Vec<AgentSummary> } // parent-before-child, newest first among siblings
pub struct AgentsWatcher { .. }
impl AgentsWatcher {
    /// Rescans `<stem>/` (recursively for nested dirs) + incrementally tails each transcript
    /// ((dev,ino) + offset + partial-line; reset on inode change/shrink); 1 s while any agent is
    /// Running, else 3 s; publishes only on change.
    pub fn spawn(on_update: impl Fn() + Send + 'static) -> AgentsWatcher;
    pub fn set_target(&self, target: Option<AgentsTarget>);
    pub fn latest(&self) -> Option<Arc<AgentsSnapshot>>;
}   // Drop stops + joins.

#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptItem {
    User { text: String, from_agent: bool, at: Option<SystemTime> },
    Assistant { text: String, model: Option<String>, at: Option<SystemTime> },
    Thinking { text: String },
    ToolCall { call_id: String, name: String, intent: Option<String>, summary: String, args: String },
    ToolResult { call_id: String, name: String, text: String, is_error: bool, truncated: bool },
    Notice { kind: String, text: String },       // custom_message display:true, async-result, irc
    Compaction { tokens_before: Option<u64>, tokens_after: Option<u64>, summary: String },
    ModelChange { model: String },
    Error { message: String },                   // assistant stopReason error/aborted
    Exit { reason: String },
}
/// Long text fields capped (tool result 16 KiB, thinking 64 KiB, args 4 KiB) with `truncated`.
pub struct TranscriptWatcher { .. }
impl TranscriptWatcher {
    pub fn spawn(path: PathBuf, on_update: impl Fn() + Send + 'static) -> TranscriptWatcher; // 500 ms tail
    pub fn latest(&self) -> Arc<Vec<TranscriptItem>>;  // full list so far (append-only growth)
    // Windowed readers (the phone): `spawn_window` / `set_window` / `window()`, section
    // "Phone conversations open from the end of the session file".
    pub fn revision(&self) -> u64;                     // bumps on change
}   // Drop stops + joins.
```

UI (omp-deck): status bar "Agents" chip with live counts (running spinner only while any Running) toggles a
right-side Agent Hub panel for the active tab's session: aggregate header, search, tree/flat,
cards (status, id, agent type, model, task gist, cost/duration/requests/tools/tokens, current tool,
age). Clicking a card opens a resizable transcript popup (header facts + Transcript / Output / Task
tabs; markdown via the chat view's renderer (originally egui_commonmark); collapsible thinking & tool results; live follow while Running;
copy output; prev/next agent). The old "Agent hub" action becomes "Open omp's Agent Hub (TUI)" in ⋯.

## Wave 5: live subagent control, title strip, larger status bar

Facts: `docs/notes/omp-control-ext.md` (proven in-process extension: `omp -e <file.ts>` reaches
`AgentRegistry` / `AgentLifecycleManager`; kill/chat/revive semantics = omp's TUI hub; NDJSON unix
socket protocol; survives /new /fork /resume /restart; no visible side effects; internal module
specifiers may change between omp versions → extension stays inert, OmpDeck falls back to read-only).

### deck_core::ctl (new)
```rust
/// The extension source (crates/deck-core/assets/ompdeck-ctl.ts, `include_str!`): the note's final
/// version + `off` for the progress listener on stop + protocol `v:1`; inert unless OMPDECK_CTL_DIR set.
pub const EXTENSION_SOURCE: &str;
/// Writes the extension to `<dir>/ompdeck-ctl.ts` if missing/different (0600); returns the path.
pub fn install_extension(dir: &Path) -> io::Result<PathBuf>;
/// `$XDG_RUNTIME_DIR/omp-deck/ctl/<key>` (fallback `<temp>/omp-deck-<uid>/ctl/<key>`); key = tmux
/// session name (or a direct-mode tab key). Socket = `<dir>/ctl.sock`.
pub fn ctl_dir(key: &str) -> PathBuf;
/// `["env", "OMPDECK_CTL_DIR=<dir>", <omp>, "-e", <ext>, <rest of omp args…>]` — prefixes an omp argv.
pub fn with_ctl(omp_argv: &[String], ext: &Path, dir: &Path) -> Vec<String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveStatus { Running, Idle, Parked, Aborted }
#[derive(Clone, Debug, PartialEq)]
pub struct LiveAgent { pub id: String, pub name: String, pub parent: Option<String>, pub status: LiveStatus,
    pub activity: Option<String>, pub live: bool, pub streaming: Option<bool>, pub session_file: Option<PathBuf>,
    pub model: Option<String> }
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveSnapshot { pub pid: u32, pub session_file: Option<PathBuf>, pub main_idle: Option<bool>, pub agents: Vec<LiveAgent> }
#[derive(Clone, Debug, PartialEq)]
pub enum CtlCommand { Kill { id: String }, Revive { id: String }, Chat { id: String, text: String } }
#[derive(Clone, Debug, PartialEq)]
pub struct CtlReply { pub ok: bool, pub error: Option<String> }
/// One thread per client: connects to `<dir>/ctl.sock`, reconnects with backoff (≤ 2 s) when the
/// socket is absent/closed (/restart, omp not yet started); never blocks the caller.
pub struct CtlClient { .. }
impl CtlClient {
    pub fn spawn(dir: PathBuf, on_update: impl Fn() + Send + 'static) -> CtlClient;
    pub fn connected(&self) -> bool;
    pub fn latest(&self) -> Option<Arc<LiveSnapshot>>;     // None until first snapshot / after disconnect
    /// Queued; the reply arrives via `take_replies` (and `on_update` fires). Returns a request id.
    pub fn send(&self, cmd: CtlCommand) -> u64;
    pub fn take_replies(&self) -> Vec<(u64, CtlReply)>;
}   // Drop closes + joins.
```

### omp-deck
- Every omp tab OmpDeck launches (open/resume, new, fork/copy, move-reopen, restore when it creates a
  session) runs `with_ctl(argv, ext, ctl_dir(tmux_name))`. Extension installed at startup into
  `$XDG_DATA_HOME/omp-deck/` (before the window; small write). `omp update` tabs: no extension.
- The Agent Hub keeps one `CtlClient` for the active session tab. When connected: live status
  (incl. Parked) and activity override file inference for matching ids; popup + cards gain Kill
  (confirm), Revive (parked), and a Chat composer (steers running, prompts idle, revives parked).
  Not connected: read-only as today with a hint; for tabs not launched with the extension, a
  "Restart session with live control" action (idle only, confirm): kill that tmux session, relaunch
  `--resume <current session file>` with the extension in the same tab.
- UI: model picker popup ~50 % wider; a centered title strip at the top of the CSD chrome showing the
  active tab's full title (omp `π <glyph> ` prefix stripped; tooltip with cwd/session path); native
  decorations mode sets the window title to "<tab title> — OmpDeck" instead. Status bar fonts, icons
  and height ~50 % larger.

### Wave 5 fix-loop additions
- `ctl_dir(key) -> PathBuf` stays pure but bounded: leaf = `<16 hex of a stable 64-bit hash of key>`;
  root = `$XDG_RUNTIME_DIR/omp-deck/ctl` when set, absolute, owned by the effective uid and not
  group/other-writable; otherwise `$XDG_CACHE_HOME/omp-deck/ctl` (never a predictable `/tmp` path).
- New `prepare_ctl_dir(dir: &Path) -> io::Result<()>`: creates every missing component 0700, then
  verifies with no-follow lstat that root and leaf are real dirs owned by the euid with no group/other
  write (leaf exactly 0700), and that `<dir>/ctl.sock` fits the 108-byte sun_path limit; error →
  caller launches WITHOUT control (logged). omp-deck calls it on a worker before every `with_ctl`.
- New `prune_ctl_dirs(alive: &HashSet<String>)`: removes leaf dirs (and a stale `ctl.sock` inside)
  whose key's hash isn't among `ctl_dir` leaves of `alive` keys; non-recursive beyond that, no-follow.
- `install_extension` enforces regular non-symlink file owned by euid with mode 0600 even when the
  content matches.
- Extension: commands authorized only for agents whose sessionFile belongs to the current root;
  `chat` replies once the prompt is accepted (not when the turn ends); per-dir ownership via an
  exclusive lock file (`ctl.lock`, `flock`-style or O_EXCL pid file with liveness check) — never
  unlink a socket owned by a live process; on close unlink only if the path still has our inode;
  setup failure after listen stops the server and unlinks its socket.
- Round 2: `ctl_dir(namespace, key)` / `prune_ctl_dirs(namespace, alive)` — namespace = the tmux
  socket name (`omp-deck`, `omp-deck-test-…`) or `direct`; leaves live under `<root>/<namespace>/`, so
  instances on different sockets never see each other's dirs. Prune refuses a symlinked root, and
  skips any leaf whose lock owner is live (lock records `pid starttime` from `/proc/<pid>/stat` field
  22; the extension writes the same and treats a lock as stale only if pid is dead or its start time
  differs) or whose socket accepts a connection. Every `CtlCommand` carries the expected root session
  file; the extension rejects commands whose root ≠ `rootFile()`; omp-deck ignores live snapshots whose
  `session_file` ≠ the tab's current session file.

## Wave 6: session tree view with fork-from-node; chrome/status-bar tweaks

Facts: `docs/notes/session-tree.md` (tree model, omp `/tree` visibility + labeling rules, navigate /
fork semantics, extension ops proven in a sandbox, perf numbers). Chrome/status-bar tweaks (two-row
CSD chrome, status bar ≈1.2×, wide model chip, picker popup back to 430 px) already landed.

### deck_core::tree (new; file-based, works for any session)
```rust
pub enum NodeKind {                     // mirrors omp entry types (session-tree.md §1 row-text table)
    User, Assistant, ToolResult, Developer, BashExecution, OtherRole(String),   // type == "message"
    CustomMessage(String), Compaction, BranchSummary, ModelChange, ModelUsage, ThinkingChange,
    Label, Custom(String), Setting(String) /* service_tier_change, title_change, mode_change, credential_pin, session_init, ttsr_injection, reset_boundary, other */,
}
pub struct RecordedCost { pub total: f64, pub incomplete: bool } // USD; default 0 / false
pub struct TreeNode {
    pub id: String, pub parent: Option<String>, pub kind: NodeKind,
    pub timestamp: Option<String>,     // ISO as written
    pub text: String,                  // omp row text WITHOUT the role prefix, ≤200 chars, \n\t→space, trimmed
                                       // (toolResult → "[read: path]" etc. from the matching toolCall; assistant w/o text → error/“(aborted)”/“(no content)”)
    pub has_text: bool,                // assistant visibility rule input (non-whitespace text block)
    pub stop_reason: Option<String>,
    pub active_leaf: Option<Option<String>>,  // `activeLeafId` if present (Some(None) = explicit null)
    pub cost_before: RecordedCost,     // exclusive journal-order prefix, independent of tree layout
}
pub struct SessionTree {
    pub nodes: Vec<TreeNode>,                 // file order
    pub index: HashMap<String, usize>,
    pub children: Vec<Vec<usize>>,            // sorted by timestamp asc
    pub roots: Vec<usize>,                    // parentId null/missing/self
    pub labels: HashMap<String, String>,      // target id → latest label text (cleared labels removed)
    pub file_leaf: Option<usize>,             // omp load rule (activeLeafId fallback, session-tree.md §1)
}
impl SessionTree {
    pub fn active_path(&self, leaf: Option<usize>) -> Vec<bool>;   // per node: on root→leaf path
    pub fn is_forkable(&self, i: usize) -> bool;                  // kind is a `message` (User needs a parent)
    pub fn fork_target(&self, i: usize) -> Option<&str>;          // User → parent id; other message kinds → own id
}
/// Streams the file on its own thread: header/title lines skipped, prefix-only parse for hidden types,
/// bodies parsed only for visible ones; truncated last line tolerated; tails appends (≤1 s poll or
/// notify) and rebuilds incrementally; full reload when the file is replaced/shrinks (/move).
pub struct TreeWatcher;
impl TreeWatcher {
    pub fn spawn(path: PathBuf, on_update: impl Fn() + Send + 'static) -> TreeWatcher;
    pub fn latest(&self) -> Option<Arc<SessionTree>>;
    pub fn revision(&self) -> u64;
    pub fn error(&self) -> Option<String>;
}  // Drop stops + joins promptly.
```

`cost_before` sums recorded `usage.cost.total` from assistant messages, hidden `model_usage` entries,
and legacy `task` tool results with `details.usage`. It includes earlier spend on other branches,
does not reset at compaction, and excludes the current entry. Live subagent spend absent from the
journal cannot be reconstructed. Missing/invalid costs, malformed skipped lines, and oversized
potential usage records mark later prefixes incomplete while retaining the known subtotal; the
view displays `Before ≥$…` and explains the limitation in the row tooltip. Appends preserve old
node snapshots; replacing or shrinking the journal resets the prefix. Unlike this legacy-task-aware
tree prefix, the status bar's cost breakdown covers assistant and side-model usage only.

### deck_core::ctl additions
- `LiveSnapshot.leaf: Option<String>` (main session's in-memory leaf, `ctx.sessionManager.getLeafId()`).
- `CtlCommand::ForkAt { root, entry_id }` → `CtlReply.new_file: Option<PathBuf>`: extension opens a second
  `SessionManager` on the file (`flush()` first) and `createBranchedSession(entryId, {copyArtifacts:true})`;
  rejects non-`message` entries; when the target is an assistant message with toolCalls, extends the cut
  to cover the matching toolResults (like omp's `fork(entryId)`), never leaving unpaired calls. Live tab
  is untouched.
- `CtlCommand::Navigate { root, entry_id }` → `CtlReply.leaf: Option<String>`: idle only (`busy` error
  otherwise); `Main.session.extensionRunner.createCommandContext().navigateTree(id, {summarize:false})`
  (TUI re-renders; user target → leaf = parent, text goes to the editor — omp semantics).
- Every op keeps the root check.

### deck_core::omp addition (sessions without live control)
`Omp::fork_at(&self, session_file: &Path, entry_id: &str) -> Result<PathBuf, OmpError>`: headless
`omp --mode rpc --resume <file>` (cwd = header cwd or $HOME), sends `{"type":"fork","entryId"}` then
`get_state` for the new `sessionFile`, closes stdin; 30 s timeout; error text surfaced (e.g. lease held
by a live omp). Blocking — callers run it on a worker.

### omp-deck: Session tree view
- Opens from: status-bar tree button (active tab), ⋯ menu "Session tree", Ctrl+Shift+B (same gating as
  Ctrl+Shift+A), sidebar row context menu "Session tree…" (any session, file-only).
- Large centered window (like the agent popup): header (session title, node counts, filter chips
  Conversation [user + assistant text, default] / Default [omp's /tree default] / All / Labeled,
  search), body = virtualized git-graph style rows: lanes with smooth branch curves, active path in
  accent, other branches muted, leaf marked "you are here", role glyph + text, label pills, compaction
  / branch-summary rows styled distinctly, relative time on the right. Hidden nodes lift visible
  descendants (omp rule); linear runs stay compact. Hover: full text tooltip + timestamp.
- Per row actions (on hover, plus right-click menu): **Fork from here** (enabled iff `is_forkable`;
  tooltip "Fork after this reply" / "Fork before this prompt"): live control → `ForkAt`; otherwise
  `Omp::fork_at` on a worker; result opens a new tab `--resume <new file>` with control. **Go here**
  (live control + idle only): `Navigate`. Copy text / copy id in the context menu.
- Live tab: leaf from `LiveSnapshot.leaf`, else `file_leaf`. Tree follows appends live (keeps scroll
  unless pinned to the leaf). Keyboard: ↑/↓ select, Enter = Go here, F = fork, Esc closes.

## Wave 7: sidebar Restart / Delete session; packaging

Facts: `docs/notes/omp-delete.md` (no omp CLI/RPC delete; omp's own deletion =
`FileSessionStorage.deleteSessionWithArtifacts` — removes `.jsonl`, sibling `<stem>/`, `.bak` leftovers;
lease probe `tryAcquireSessionLease(id)`; both exported from `@oh-my-pi/pi-coding-agent/session/session-storage`;
`/session delete` over RPC leaves a stub — never use; `/delete` injection leaves an empty replacement — not used).

### deck_core::omp addition
```rust
/// Embedded `assets/ompdeck-del.ts`; run as
/// `env OMPDECK_DEL_TARGET=<abs jsonl> OMPDECK_DEL_OUT=<tmp result file> omp --mode rpc --no-session --no-extensions -e <del.ts> </dev/null`
/// (cwd = $HOME). The extension reads the header id, takes the lease (null → `live`), calls
/// `deleteSessionWithArtifacts`, releases, writes one JSON result line. Missing result line = failure.
/// 20 s timeout; child killed on timeout/drop. Blocking — call from a worker.
pub fn delete_session(&self, file: &Path) -> Result<(), DeleteError>;
#[derive(Debug, thiserror::Error)]
pub enum DeleteError { Live, NotASession, Omp(String), Io(io::Error), Timeout }
```
Never touches anything outside what omp's own delete removes. Extension installed next to
`ompdeck-ctl.ts` (same hardening as `install_extension`).

### omp-deck
- Sidebar row menu: **Restart session** (running only; in place for a tab, else new tab; confirm, busy
  warning) and **Delete session…** (destructive, red; confirm modal naming title, project, file size,
  "subagent transcripts and artifacts are deleted too; this cannot be undone"). Running in a tab/tmux →
  the confirm says it stops the session first: close the tab, kill the tmux session (app socket), then
  retry `delete_session` while it reports `Live` for up to ~5 s (lease release after exit). `Live` after
  that → toast "open in another omp process". Success → toast + immediate sidebar rescan; recently-closed
  (Ctrl+Shift+T) and persisted tab lists drop the deleted path.

## Wave 8: "Neutral" modern look (default), Compact density, lucide icons, sidebar auto-expand

User request: their-style modern look (oh-my-pi-gui: neutral near-black, hairline borders, Geist, lucide
icons, flat, compact) added **and made the default**; lucide icons everywhere; sidebar expands only the
active tab's folder, the rest collapsed by default.

### deck_core::config
```rust
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum UiStyle { #[default] Neutral, Neon }
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum Density { #[default] Compact, Comfortable }
// AppConfig gains (both #[serde(default)], so existing config files switch to Neutral + Compact):
pub style: UiStyle,
pub density: Density,
// AppConfig loses `collapsed_groups` (expansion is no longer persisted); old files carrying the key
// still load.
```
`Theme { Dark, Light }` unchanged (light/dark axis; style is the second axis).

### deck_term
`TermTheme` gains `NeutralDark` and `NeutralLight` (existing `Dark`/`Light` = Breeze stay for Neon).
NeutralDark: background `0x0b0b0d` (must equal the chrome `bg`), foreground `0xe4e4e7`, cursor `0xfafafa`;
ANSI 0–15: `18181b f87171 4ade80 facc15 60a5fa c084fc 22d3ee d4d4d8 / 52525b fca5a5 86efac fde047 93c5fd
d8b4fe 67e8f9 fafafa`. NeutralLight: background `0xffffff`, foreground `0x18181b`, cursor `0x18181b`, ANSI
tuned for contrast on white (zinc/tailwind-600 family). OSC 10/11/4 replies follow the palette.

### omp-deck
- Neutral palettes (theme.rs): dark bg `0b0b0d`, panel/bar `0f0f11`, surface `17171a`, raised `1f1f23`,
  stroke `232327`, text `d4d4d8`, text_strong `fafafa`, weak `71717a`, accent teal `2dd4bf` (accent_a =
  accent_b = accent: no gradients), ok `4ade80`, warn `fbbf24`, danger `f87171`. Light: bg `ffffff`, panel/bar
  `fafafa`, surface `f4f4f5`, raised/stroke `e4e4e7`, text `3f3f46`, strong `09090b`, weak `71717a`, accent
  `0d9488`, ok `16a34a`, warn `ca8a04`, danger `dc2626`. Neutral rules: flat (no gradient/glow), 1 px hairline
  borders, radius 8 (popups 10), hover = subtle surface fill, selection = surface fill + strong text with a
  thin accent indicator, accent only for focus/active/primary/activity.
- Fonts: Geist (bundled, OFL; license file shipped) is the UI font in Neutral; Neon keeps Adwaita Sans.
- Icons: lucide icon font (ISC; license shipped) replaces Material Symbols everywhere (both styles);
  `egui_material_icons` dependency removed.
- Density Compact: tighter sidebar rows/headers, tab row, title row, menus, tree/picker rows, paddings.
  The status bar keeps its user-tuned size (bar height and model chip width in `statusbar.rs`; since 0.26.1 the model
  chip yields toward `MODEL_CHIP_MIN` so Ctx + Usage fit, and the path chip is elastic, so a long path cannot push usage out).
- Settings → Appearance: Theme (Dark/Light), Style (Neutral/Midnight neon), Density (Compact/Comfortable);
  live switch, persisted.
- Sidebar expansion: open(group) = filtering || override(group) ?? (group == active tab's project group).
  User toggles set an in-memory override; activating a tab clears the override of its group (it opens);
  other groups without an override collapse. Collapse-all / Expand-all set overrides for every group. Not
  persisted (startup: everything collapsed except the restored active tab's group).

## Wave 9: native Usage view, detailed context tooltip

Facts: `docs/notes/omp-usage-context.md` (omp 18.12.6 `/usage` + `/context` internals, `omp usage --json`
shape, stats.db schema, extension imports, timings).

### deck-core

- `deck_core::usage` (new module; workspace dep `rusqlite` 0.40 `bundled`, read-only opens only):
  - Serde mirror of `omp usage --json` (`raw` ignored, unknown fields ignored, every optional field
    `Option`/default): `UsageSnapshot { generated_at_ms: i64, reports: Vec<UsageReport>,
    accounts_without_usage: Vec<UnavailableAccount>, disabled_credentials: Vec<UnavailableAccount> }`,
    `UsageReport { provider, fetched_at_ms, limits: Vec<UsageLimit>, reset_credits: Option<ResetCredits>,
    notes: Vec<String>, metadata: UsageMetadata { email, account_id, org_name, plan_type, tier, project_id } }`,
    `UsageLimit { id, label, scope: UsageScope { account_id, model_id, tier, window_id, shared }, window:
    Option<UsageWindow { id, label, duration_ms, resets_at_ms, reset_label }>, amount: UsageAmount { used,
    limit, remaining, used_fraction, remaining_fraction, unit: String }, status: LimitStatus
    { Ok, Warning, Exhausted, Unknown }, notes }`, `ResetCredits { available_count, redeemable_count,
    cooldown_until, credits: Vec<ResetCredit { title, remaining_count, usable, expires_at }> }`,
    `UnavailableAccount { provider, label: Option<String>, reason: Option<String> }`.
  - `fetch_usage(omp: &Omp, timeout: Duration) -> Result<UsageSnapshot, UsageError>`: runs
    `omp usage --json --no-extensions` through omp's 5-minute report cache (like omp's own `/usage`), kills on
    timeout (default 30 s), typed errors (spawn / timeout / exit status + stderr tail / parse). Never runs
    `usage reset` or `usage invalidate` (0.21.1): after an invalidation omp drops a failing provider's last good
    report (`retainLastGood = !invalidated`), and Anthropic's IP-limited `/usage` endpoint then left the account
    "unavailable" after most manual refreshes. omp computes `policy` from the current config on every run, so a
    plain re-read after saving rules shows them.
  - `provider_cards(&UsageSnapshot, now_ms) -> Vec<ProviderCard>` — pure port of omp's
    `buildProviderCards`: group windows by `label|window.id`, mean fraction across accounts,
    `resets_in_ms` from the fullest window, window tag (`5h`/`7d`/`mo`…) only when labels collide,
    effective status (explicit, else used ≥1 exhausted / ≥0.9 warning / ok), `idle` when every window
    < 0.5 % used and no credits/notes, sort active by max fraction desc then name, display names
    (`anthropic` → `Anthropic`, `openai-codex` → `Codex`, …), accounts count + unavailable account labels,
    reset-credit summary text. A provider with several reports also carries `per_account:
    Vec<AccountCard { label, card: ProviderCard, identity: ReportIdentity }>` — the same card built from each
    report alone (label = `email` / `orgName` / `accountId`, else `account N`, made unique); the Usage view pages
    through these instead of showing the mean. `tightest(&[ProviderCard]) -> Option<Tightest { provider, account,
    window, used, status }>` reads windows per account for such providers (`account` = the page label, else `None`).
  - `ReportIdentity::of(&UsageReport)` (lowercased `metadata.email`/`orgId`, account/project ids from metadata and
    every limit's `scope`) `.matches(&OAuthIdentity { email, account_id, project_id, org_id })`: port of omp's
    `limitMatchesActiveAccount` — org ids must agree (an org-only identity then matches), two emails decide alone,
    else an account id, else a project id, must appear; a report without limits matches nobody.
    `UsageMetadata.org_id` and `UsageScope.project_id` parsed for it.
  - `stats_db_path() -> PathBuf` (`~/$PI_CONFIG_DIR/stats.db`, `PI_CONFIG_DIR` default `.omp`).
  - `activity(db, days) -> Result<Activity, UsageError>`: read-only open (`SQLITE_OPEN_READ_ONLY`, WAL
    tolerated, busy timeout); per local day `cost, requests, tokens` (omp's query) and per model
    `{provider, model, cost, requests, tokens}` for the last 30 days. Missing db → empty `Activity`.
  - `Heatmap::build(&Activity, today, weeks = 53)`: 7×weeks cells `Option<u8>` 0–4 (`ceil(sqrt(v/max)·4)`,
    value = cost if any cost else requests), month labels, totals (past year cost/requests/tokens),
    last-30-days totals + daily series, busiest day, active days, longest streak.
- `deck_core::ctl`: `LiveSnapshot.context: Option<ContextBreakdown>` (absent from older extensions →
  `None`). `ContextBreakdown { model: Option<String> /* display name */, context_window: u64,
  used_tokens: u64, anchored: bool, categories: Vec<ContextCategory { id, label, tokens }>,
  auto_compact_buffer: u64, free_tokens: u64, threshold_tokens: Option<u64>, snapcompact_saved: Option<u64>,
  tools: Vec<(String, u64)> /* per-tool schema tokens, desc */, skills: u32, computed_at_ms: i64 }`.
  Extension (`ompdeck-ctl.ts`) computes it with `computeSessionContextBreakdown(session,
  {snapcompactSavings:true})` (+ per-tool schema tokens) on `session_start`, `session_switch`,
  `agent_end`, `turn_end`, model change, and caches it; snapshots carry the cached value (no model blob).
  Any failure → field omitted.
- `deck_core::ctl`: `LiveSnapshot.account: Option<LiveAccount { provider, identity: OAuthIdentity, pinned: bool,
  credentials: Vec<LiveCredential { id, identity }> }>` — the OAuth account the main session uses for its current
  model's provider. Extension: `mainAccount()` =
  `session.modelRegistry.authStorage.oauth.identity(model.provider, session.sessionId)` (what omp's own status line
  shows: the session's sticky credential once a request went out, before that omp's default pick); `pinned` =
  `authStorage.sessions.get(provider, sessionId)` is an explicit oauth record (`/session pin`); `credentials` =
  `authStorage.oauth.accounts(provider, sessionId)` (omp's numeric `credentialId` sent as a string). Wire
  `account: {provider, email, accountId, projectId, orgId, pinned, credentials: [{credentialId, email, accountId,
  projectId, orgId}]} | null`. Null for api-key providers; an identity naming nobody, a missing provider or a
  malformed value → `None`; credentials without an id or identity are skipped. Additive, no protocol bump. The
  extension pushes a snapshot every second while a client is connected, so a `/session pin` typed in the terminal
  shows within ~1 s.

### omp-deck

- Usage state owned by the app: background worker runs `fetch_usage` ~3 s after startup, every 5 min,
  when the Usage view opens and data is > 60 s old, and on manual refresh (`Mutation::UsageRefresh`, no fields); and
  `activity` when the view opens (≥ 10 min apart). UI thread never blocks.
- Status bar **usage chip** (gauge icon + one pill per window of the model's provider, 5 h / weekly; fallback tightest
  `NN% left`; coloured by status). Since 0.26.1 segment priority is Ctx, Usage, Git, Cost, Tokens, Path (path elided from
  the front as `…/last/folders` into the leftover width, dropped below its last folder); hidden when there are no reports.
  Hover: compact per-provider cards (bars = remaining,
  `resets in …`). Click, ⋯ menu "Usage…", app menu, Ctrl+Shift+U → **Usage view**. On multi-account
  providers the chip must distinguish the credential omp actually selected for the focused tab from
  an account the user happens to be browsing in Overview. Never use a remembered page or the first
  login as evidence of selection. Changing the focused tab or its selected account invalidates the chip.
- **Usage view** (modal like the session tree): header "Usage" + "Updated Xs ago" + refresh;
  tabs **Overview** (stats strip: Tightest quota, Past year, Last 30 days + sparkline, Busiest day;
  provider cards with remaining bars, `NN% left`, `resets in`, resets banked, unavailable accounts,
  "untouched: …" footnote; activity heatmap 53×7 with month labels + "N active days · longest streak M
  days"), **Details** (per provider table Limit | Account | Left | Resets; top models last 30 days) and
  **Accounts** (see below). Empty states: no accounts (hint `omp /login`), fetch error inline with Retry, omp missing.
- **Context tooltip**: rich hover on the status-bar context chip: model + window header,
  `used / window (pct)` (+ "estimated" when not anchored), stacked category meter with the
  auto-compact threshold mark, legend rows (swatch, label, tokens, % of window) for categories, free
  space, autocompact buffer, "N left before auto-compaction at P %" / "past auto-compaction", snapcompact
  savings, top tool schemas (≤ 8 + "N more"), skills count. Without a breakdown (no live control /
  old extension): current numbers + note that the full breakdown needs live control.
- Both styles (Neutral default, Neon) and Compact/Comfortable density; lucide icons; no per-frame allocation.

### Accounts tab: omp's account order (`auth.accountPolicies`) and the session pin

Facts (omp 18.14.0): a policy entry is `{provider, account: {email?, accountId?, projectId?, orgId?}, priority?,
reservePct?, reclaimAbovePct?}`; `account` needs one of email/accountId/projectId and matches by exact equality of
every field it gives; two entries matching one account, or reserve/reclaim on a provider without usage reports,
make omp throw when it resolves that provider's credentials; an entry matching nobody is ignored;
`reclaimAbovePct` must be above the account's reserve (own, else `retry.usageReservePct`). omp's ranking puts
blocked, spent, inside-reserve and ≥ 85 %-of-5h accounts last before `priority` decides; a session keeps its
account until it is spent or in reserve, or a higher-priority account is above its reclaim level. `omp config set`
does not validate the shape; running sessions pick up the change. `omp usage --json` adds `policy: {priority,
reservePct, reserveSource: "global"|"override", reclaimAbovePct?, state: "eligible"|"inside-reserve"|"exhausted"|
"unknown", remainingPct?}` to reports and `accountsWithoutUsage` entries of providers with policies.

- `deck_core::usage`:
  - `OAuthIdentity` (camelCase serde, `None` fields skipped) `::new(email, account_id, project_id, org_id)` (empty
    strings dropped, `None` when nothing is left), `.same_account(&other)` (case-insensitive: two emails decide, org
    ids too when both have one; else account ids, else project ids).
  - `policy_key(target, accounts) -> Option<OAuthIdentity>`: the fewest fields of `target` that select it alone among
    `accounts` by omp's matcher — {email}, {email, org}, {accountId}, {email, accountId}, {projectId},
    {email, projectId}, all; `None` when even all fields match another account.
  - `AccountPolicy { provider, account, priority, reserve_pct, reclaim_above_pct }` (omp's entry, `None` skipped);
    `replace_account_policies(current: &Value, provider, &[AccountPolicy]) -> Value`: other entries (other providers,
    non-objects, unknown fields) kept verbatim in place, `provider`'s dropped, the new ones appended.
  - `UsagePolicy` (`policy` above; `own_reserve()` = `reservePct` when `override`), `PolicyState` (unknown →
    `Unknown`); `UsageReport.policy`, `UnavailableAccount.{project_id, org_id, org_name, kind ("type"), policy}`,
    `UsageReport::account()` / `UnavailableAccount::account()` (api keys → `None`).
  - `policy_providers(snap, now_ms) -> Vec<PolicyProvider { provider, name, accounts: Vec<PolicyAccount { label,
    identity, key, card: Option<ProviderCard>, reason, policy }>, usage_capable, has_policies }>`: OAuth accounts from
    reports and `accountsWithoutUsage` (disabled credentials take no part in routing), `priority` descending then
    snapshot order; a label shared by two accounts gets ` · orgName` (else orgId).
- `Omp::set_account_policies(provider, &[AccountPolicy]) -> Value`: `omp config get auth.accountPolicies`, then
  `replace_account_policies`, then `omp config set auth.accountPolicies --json -- <array>` (the same private
  `set_encoded` path as `set_setting`); returns the saved array.
- Gateway: `Mutation::AccountPolicies { provider, policies }` (label `account-policies`, not allowed in maintenance)
  → job `jobs::account_policies` → `Done::Setting(saved array)`. Empty `policies` = back to omp's automatic order.
- ctl: `CtlCommand::PinAccount { root: Option<PathBuf>, provider, credential: Option<String> }`, wire
  `{t:"pin_account", root, provider, credentialId}`. Extension: root checked only when both sides have one; refused
  when `provider` is not the main session's model provider, while streaming, or for an unknown credential;
  `credentialId` mapped back to omp's own id, then `session.pinCurrentProviderOAuthAccount(id)`; `null` →
  `authStorage.sessions.clear(provider, sessionId)`. Reply `{ok}`; a snapshot follows at once.
- `Mutation::PreferAccount { provider, account, project }` changes native `auth.accountPolicies`
  priority without a session pin. Global applies to projects that inherit it; project applies to the
  focused tab's cwd. Project settings replace the whole policy array, not one provider: the initial
  override inherits the other entries at that moment, not subsequent global edits. Review project
  config before sharing: selectors can include account emails or identifiers, never OAuth tokens.
- The live-control extension identifies a selection by the `active` row of `authStorage.oauth.accounts`
  (`activeCredentialId` in the ctl snapshot). `LiveAccount.identity` is optional independently of the list
  of pinnable credentials. `authStorage.oauth.identity` is unsuitable here: before credential resolution
  it can return the first stored login even though no credential has been selected for this session.
- omp-deck: `usage_state::AccountGroup` (providers with ≥ 2 OAuth accounts or with policies; rows = label, identity,
  key, quota pills, reason, policy state, own reserve, reclaim) in `Summary.accounts`; `merged_draft(group, draft)`
  keeps a draft's order/values across refreshes (accounts gone drop out, new ones append; same-identity accounts by
  count); `account_policies(group, rows, global_reserve)`: priority `n − i` over the rows that have a key (rows
  without one get no entry: omp ranks them below every rule), reserve/reclaim only when `usage_capable`, a reclaim at
  or under the effective reserve dropped. `usage_state::KeyGroup { provider, name, rows: Vec<KeyRow { label, pills,
  note }> }` in `Summary.keys`: providers with ≥ 2 API keys (reports naming no OAuth account + `api_key` entries
  without usage), labelled as the Overview pager labels them. omp's `auth.accountPolicies` and `/session pin` cover
  OAuth credentials only (API keys: per-request pick, used-up/blocked skipped, usage-ranked where measured), so these
  are listed read-only.
- Accounts tab (`usage_view::accounts`): routing note; one card per group with the global priority order,
  **Prefer everywhere** / **Prefer here** shortcuts for uniquely identifiable OAuth accounts,
  "Reset to automatic" (only with policies), the focused tab's account and whether it is pinned; per row ↑/↓,
  rank, label (weak with a tooltip when it has no key), `inside reserve`/`used up` badge, no-usage reason, quota
  pills, and Reserve (stepper, "default" = `retry.usageReservePct`, ✕ back to default) / Reclaim above (off, or a
  stepper kept above the reserve, ✕ off) where omp measures quotas. For the focused tab's provider: `this tab`
  (+ lock when pinned), Pin (the matching `LiveCredential`) / Unpin. A dirty draft (`ViewState.drafts`) shows
  Discard / Save order; Save → `UsageAction::SaveAccounts` → `Mutation::AccountPolicies`, toast, `UsageRefresh`;
  the draft stays until a newer summary arrives. Pin/Unpin → `UsageAction::Pin` →
  `ctl_command(PinAccount)`, toast with omp's refusal reason. `retry.usageReservePct` is shown, never written
  (it also drives omp's model fallback); read from the settings catalog (`usage_reserve_from_catalog`, 10 until read).
- Key groups follow the OAuth groups as read-only cards ("N API keys · omp picks", how omp picks, per key label,
  no-usage reason, quota pills); the "One account per provider" empty state shows only when neither kind exists.

## Tab activity indicators, "Open tabs" sidebar section

- `tabs::TabStatus::of(exit_code, Activity::from_title(title), bell && !active)`: precedence
  Exited > Attention (`π !`) > Busy (spinner glyph) > Bell > Idle. `tabs::paint_status` draws it (check/x,
  amber `!` badge, `widgets::Spin`, warn dot; Idle → caller's own icon/LED) for the tab strip, the
  "Open tabs" rows and session rows; `tabs::paint_attention_pill` tints Attention pills/rows. No pulse:
  idle frames stay free (the spinner repaints at 10 fps only while visible).
- An exit the user asked for (Stop, Kill, the sidebar's stop by backend name, a view's kill) reads as
  `Exited { clean: true }` everywhere (gateway `Managed::status`: phone "Exited", not "Crashed"; notifications,
  Orchestration); the raw `exit_code` stays the signal's. A launch (phone Resume, sidebar open) that matches an
  exited controller replaces it (`reuse_launch`): omp starts again and a view of the same backend name follows the
  new generation (2026-11-26).
- Tab labels use `Tab::label` (omp's `π <glyph>` prefix stripped, also from stored fallback titles);
  `Tab::title` stays raw for persistence/kill labels.
- Background tabs: `Terminal::poll` runs every frame for every tab; title events repaint through the
  hidden-tab gate (≤ 1 per 250 ms), so indicators update without input.
- Sidebar: "Open tabs" (collapsible, count + amber badge when any tab waits, ≤ 6 rows then scrolls) pinned
  above the scope chip; click → `SidebarAction::ActivateTab(i)`, ✕/middle-click → `CloseTab(i)` (app routes
  both through `apply_tab_action`, i.e. `request_close`). Session rows whose file is open in a tab show
  that tab's Busy/Attention (`SidebarInput::tab_activity`, built per frame) instead of the running LED.

## Wave 10: project sync (per-project `.omp` + sessions to Google Drive)

Facts: `docs/notes/project-sync.md` (omp pack/unpack format + conflict rules, project `.omp`, Drive resumable
upload, ureq traps). A **separate workflow** from the config backup (`google-drive-backup.md`): the config
backup's files, archive, list query (`omp-backup-` prefix), retention, card and auto timer stay unchanged.
Sessions are restored only through `omp session unpack` (omp performs the store writes).

### deck_core::config (additions, `#[serde(default)]`, old state files load)

```rust
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRow { pub path: PathBuf, pub omp: bool, pub sessions: bool }
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncInterval { Off, Hourly, #[default] Every6Hours, Daily }
impl SyncInterval { pub fn period(self) -> Option<Duration>; pub const ALL: [SyncInterval; 4]; pub fn label(self) -> &'static str }
// AppConfig gains: pub project_sync: Vec<SyncRow> (default empty), pub project_sync_interval: SyncInterval.
```

### deck_core::backup::project (new; re-exported from `backup`)

```rust
pub const PROJECT_PREFIX: &str = "omp-project-";
pub const KEEP_PROJECT_BACKUPS: usize = 3;          // per (host, path_id)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parts { pub omp: bool, pub sessions: bool }
impl Parts { pub fn any(self) -> bool }

pub enum OmpDir { Missing, Global, Present { files: u64, bytes: u64 } }   // Global: folder is $HOME
pub struct ProjectSizes { pub omp: OmpDir, pub sessions: u64, pub session_bytes: u64 } // jsonl + artifacts
/// Blocking (worker). Sessions = `sessions::scan(root)` group whose `cwd` equals `project`.
pub fn measure(root: &SessionsRoot, project: &Path) -> std::io::Result<ProjectSizes>;
/// Lexical identity of a project path: sha256(path bytes) → first 16 hex.
pub fn path_id(project: &Path) -> String;

pub enum Stage { Scanning, Packing, Uploading, Downloading, Verifying, RestoringOmp, RestoringSessions }
pub struct Progress { pub stage: Stage, pub done: u64, pub total: u64 }  // bytes or items per stage

/// Per-path local sync state, `config_dir()/project-sync.json` (0600, atomic write); separate from
/// google-drive.json so the two Drive lanes never race on one file.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ProjectSyncState { pub projects: BTreeMap<PathBuf, ProjectSynced> }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProjectSynced { pub fingerprint: String, pub parts: Parts, pub last: LastBackup }

pub struct ProjectBackup {            // one Drive file, parsed from appProperties (no download)
    pub file: BackupFile, pub host: String, pub path_id: String, pub path: String, pub name: String,
    pub omp_bytes: Option<u64>, pub sessions: Option<u64>, pub session_bytes: Option<u64>,
}
pub struct ProjectBackupOutcome { pub backup: ProjectBackup, pub synced: ProjectSynced, pub pruned: usize }

pub struct SessionPlan { pub id: String, pub title: String, pub modified_unix: i64, pub bytes: u64, pub new_id: bool }
pub struct ProjectRestorePlan {
    pub target: PathBuf, pub create_target: bool,        // target missing → created on apply
    pub omp_exists: bool, pub omp_overwritten: Vec<String>, pub omp_added: Vec<String>, // rel to .omp
    pub sessions: Vec<SessionPlan>,
}
pub struct PreparedProjectRestore { pub backup: ProjectBackup, pub plan: ProjectRestorePlan, /* staging */ }
pub struct ProjectRestoreReport {
    pub omp_written: usize, pub omp_overwritten: usize, pub safety_dir: Option<PathBuf>,
    pub sessions_added: Vec<PathBuf>, pub sessions_failed: Vec<(String /*title or id*/, String /*why*/)>,
}

impl Service {
    pub fn project_state(&self) -> ProjectSyncState;   // small file; missing/corrupt → default (+warn)
    /// None = unchanged since the last backup of this path with these parts (skipped unless `force`).
    /// `!parts.any()` or nothing present → Err(NothingToBackUp).
    pub fn backup_project(&self, root: &SessionsRoot, project: &Path, parts: Parts, force: bool,
        cancel: &AtomicBool, progress: &(dyn Fn(Progress) + Sync)) -> Result<Option<ProjectBackupOutcome>>;
    pub fn list_projects(&self) -> Result<Vec<ProjectBackup>>;   // newest first, kind=project only
    /// Downloads + verifies into staging; touches nothing outside the cache dir.
    pub fn prepare_project_restore(&self, backup: &ProjectBackup, target: &Path, parts: Parts,
        root: &SessionsRoot, cancel: &AtomicBool, progress: &(dyn Fn(Progress) + Sync)) -> Result<PreparedProjectRestore>;
    /// `omp: None` (omp not installed) allows a `.omp`-only restore; sessions then fail with `Error::Io`.
    pub fn apply_project_restore(&self, prepared: PreparedProjectRestore, omp: Option<&Omp>,
        cancel: &AtomicBool, progress: &(dyn Fn(Progress) + Sync)) -> Result<ProjectRestoreReport>;
}
```

- **Service concurrency**: the project lane and the config lane may run at once; each job builds its own
  `Drive` (own access token). Only the project lane writes `project-sync.json`.
- **Snapshot**: `.omp` = regular files under `<project>/.omp` (skip `node_modules`, `.git`, symlinks,
  non-regular; depth ≤ 16; not offered when `project == $HOME`). Sessions = scan group with `cwd == project`;
  each jsonl cut at its last `\n` at snapshot time, its `<stem>/` artifacts, and every blob referenced (regex in
  facts) from `<agent>/blobs/<hex>` (missing → skipped + logged). **Fingerprint** = sha256 over parts flags and
  each included file's (part, rel path, len, mtime ns) — metadata only, no content reads.
- **Archive** `omp-project-<YYYYMMDDTHHMMSSZ>-<host>-<slug>.tar.gz` (slug = sanitized folder name ≤ 40),
  streamed to `$XDG_CACHE_HOME/omp-deck/project-sync/<random>/` (never /tmp; removed after; stale > 24 h
  dirs swept at job start). Members: `omp/<rel>`, `sessions/<id>/session.jsonl`, `sessions/<id>/artifacts/<rel>`,
  `blobs/<hex>` (deduped), then **`manifest.json` last**: `{format:1, kind:"project", created, host,
  app_version, omp_version, project (abs path), name, fingerprint, omp: Option<{files:[{path,size,sha256,mode}]}>,
  sessions: Option<{items:[{id, file_name, title, modified_unix, size, sha256, artifacts:[ManifestFile],
  blobs:[hex]}], blobs:[{sha256,size}]}>}`.
- **Upload**: resumable, 8 MiB chunks (256 KiB multiple), 308 handled (`max_redirects(0)`), resume via
  `bytes */total` on network/5xx (≤ 5 attempts, backoff), 404/410 → one fresh session; no global timeout over
  the transfer (stall timeout ≥ 60 s). appProperties (each ≤ 124 B): `kind=project`, `host`, `pid` (path_id),
  `fp` (fingerprint), `name`, `path` (if too long: `…` + tail), `omp` (bytes), `sess` (count), `sessb` (bytes).
  After upload: keep newest `KEEP_PROJECT_BACKUPS` per (host, pid); prune failure only logged. List query
  `appProperties has { key='kind' and value='project' } and trashed = false`, `spaces=appDataFolder`, paginated.
- **Prepare restore**: stream-download to the cache dir, extract to staging with validation (regular files only,
  safe relative paths under the four prefixes, manifest present exactly once, every member listed with matching
  size + sha256, no extras, `format==1`, `kind=="project"`). Plan: `.omp` overwritten/added relative paths
  (when `parts.omp`); sessions with their local copies (`SessionPlan.local`, see "Project restore: session times
  and id conflicts"). `parts` not present in the backup → `InvalidBackup`. `.omp` into `$HOME` → error.
- **Apply**: create target if missing. `.omp`: safety copy of every overwritten file to
  `$XDG_DATA_HOME/omp-deck/restore-safety/project-<stamp>/` (newest 5 project copies kept), then atomic writes
  (exec bit kept); **never deletes** local files. Sessions: per item build a pack-format tar in staging
  (`manifest.json {version:1,id,cwd:<original project>,omp:<omp_version or "unknown">}`, `session.jsonl` with the
  header id rewritten to a fresh UUIDv7-shaped id when `new_id`, `artifacts/**`, its `blobs/<hex>`), then
  `omp session unpack <tar> --cwd <target>` (stdin null, terminal env vars removed per facts, 120 s timeout,
  process killed on timeout). stdout path → `sessions_added`; non-zero exit or unexpected stderr mode →
  `sessions_failed` entry (continue with the rest). Cancel between items.

### omp-deck

- Settings nav gains **Sync** (cloud icon) right under OmpDeck; omp catalog tabs shift down. Page:
  account strip (email / Sign in / "not available in this build", reusing `DriveAction`), **Projects** table
  (rows from `cfg.project_sync`): folder (`~`-abbreviated, tooltip full path, Change…), `.omp` switch + size
  (disabled with reason when Missing/Global), Sessions switch + `N sessions · size`, last backup (relative age,
  Never, or error with tooltip), row actions Back up now (progress while running) and Remove. "Add folder…"
  (native picker when kdialog/zenity exists, else typed path). Interval selector (`SyncInterval`). Short note:
  stored in the private Drive app folder, counts toward Drive storage, `.omp` may contain secrets.
  **Restore…** opens the restore dialog.
- **Restore dialog** (modal): cloud projects grouped by (host, pid): name, path, host ("this PC" when equal),
  newest date, parts + sizes, older versions selectable. Target folder (preset to the original path when it
  exists here, else empty; Browse…/typed; missing → "will be created"), `.omp` / Sessions checkboxes (only parts
  in the backup). Continue → prepare (progress, Cancel) → confirm with the plan: warning (danger) when the
  target `.omp` exists and N files will be overwritten (first few listed); "K sessions will be added alongside
  existing ones (J get a new id)". Restore → progress → toast summary; sessions failures listed; sidebar
  refresh (`SessionWatcher::refresh_now`).
- **Sidebar**: project header menu gains "Back up to Google Drive…" and "Restore from Google Drive…"; the
  shared session menu (rows + tabs) gains a "Google Drive" submenu with both for `entry.cwd`. Hidden when the
  build has no credentials; disabled with a reason when signed out or the project lane is busy. Backup dialog:
  folder, both switches with sizes (measured on a worker), "Keep this folder in Sync" (default on: adds/updates
  the row), "Back up now" (forced). Restore from the sidebar = restore dialog with the target fixed.
- **Lane**: its own job phase, one project job at a time, independent of the config lane; progress throttled
  (≤ 10 repaints/s). Auto: first pass 2 min after startup/sign-in, then every `SyncInterval::period()`, rows in
  order, unchanged rows skipped by fingerprint; first automatic failure per pass toasts, the rest log. Sizes are
  measured on a worker when the page/dialog opens, after row changes and after jobs — never per frame.

### Wave 10 fix-loop additions

- `OmpDir::Symlink`: a symlinked `<folder>/.omp` is never followed or backed up (switch disabled with a reason);
  symlinked artifact dirs and skipped `.omp` entries (symlinks, special files, non-UTF-8 or `\` names, too deep,
  unreadable) are listed in `ProjectBackupOutcome.skipped: Vec<String>` (`"<what>: <reason>"`).
- `ProjectSynced.unresolved_blobs: BTreeMap<String, String>` (`#[serde(default)]`): missing/damaged blob state
  observed while packing; any later change makes the row count as changed.
- Sessions with a jsonl/artifact/blob member > 2 GiB (omp's pack limit) are excluded at backup (listed in
  `skipped`) and flagged at prepare in `SessionPlan.problem: Option<String>` (reported failed, omp not run).
- Restore never writes through symlinks: `<target>/.omp` that is a symlink or file, or a target that is a file,
  fails at prepare; a symlinked file/intermediate dir or a file/folder clash inside `.omp` is listed in
  `ProjectRestorePlan.omp_skipped` / `ProjectRestoreReport.omp_skipped` and not written (re-checked at apply).
  A target folder that is itself a symlinked path is allowed (user-chosen). Concurrent symlink swaps between
  check and write are out of the threat model (needs write access to the user's own folders).
- Prepare checks each archived session header id equals its item id. Apply runs omp with
  `PI_CODING_AGENT_DIR = <prepared root>.agent_dir()` and `TMPDIR`/`TMP`/`TEMP` inside the staging dir; omp
  failure text is reduced to its `error:` line (≤ 240 chars).
- Cancel after the first write returns `Ok(ProjectRestoreReport { cancelled: true, .. })` with what was done;
  `Err(Cancelled)` (displays "cancelled") only when nothing was written.
- Transfers: initiation, chunks and downloads retry network/429/5xx with bounded backoff; a 308 that does not
  advance, or a download that does not pass its high-water mark, counts as a failure. The access token is
  fetched before packing (offline fails at once). `Service.cache_root` (pub) = `$XDG_CACHE_HOME/omp-deck/project-sync`.

## Wave 11: cloud backup management, deliberate add, session opt-out, config backup interval

### deck-core
- `config::SyncInterval` gains `Every10Minutes` ("Every 10 minutes") and `Every30Minutes` ("Every 30 minutes");
  `ALL` = `[Off, Every10Minutes, Every30Minutes, Hourly, Every6Hours, Daily]`. Existing serialized names unchanged.
  `#[default]` stays `Every6Hours` (project sync).
- `AppConfig.drive_auto_backup: bool` is replaced by `AppConfig.drive_backup_interval: SyncInterval`
  (config backup lane; default `Every10Minutes`). Migration on load: a stored `"drive_auto_backup": false` with no
  `drive_backup_interval` key → `Off`; `true`/absent → `Every10Minutes`. The old key is never written again.
- `config::SyncRow` gains `#[serde(default)] excluded_sessions: BTreeSet<String>` (session ids opted out; every
  other session, including ones created later, is backed up).
- `backup::ProjectSizes` (now `Clone`, not `Copy`) gains `session_list: Vec<SessionSize>`, newest first, for every
  session of the project (exclusions not applied; `sessions`/`session_bytes` stay totals over all of them).
  `SessionSize { id: String, title: String /* title, else first-prompt snippet, else "(untitled)" */,
  modified: SystemTime, bytes: u64 /* jsonl + artifacts */ }`.
- `Service::backup_project(root, project, parts, excluded: &BTreeSet<String>, force, cancel, progress)`: sessions
  whose id is in `excluded` are left out silently (not in `skipped`); the fingerprint covers the excluded set, so
  changing it counts as a change. Selected parts with nothing left (all sessions excluded, no `.omp`) →
  `Error::NothingToBackUp`.
- `Service::delete_project_backup(&self, backup: &ProjectBackup) -> Result<()>`: Drive `files.delete` (permanent,
  bypasses trash; appDataFolder files cannot be trashed anyway); 404 = already gone = `Ok`. Refuses (typed error)
  a file whose appProperties `kind` is not `project`. If the deleted file's name equals the `last.name` of a
  `ProjectSyncState` entry, that entry is removed (state saved) so the next pass uploads that project again.

### omp-deck
- Add folder / Change folder only adds/changes the row: new rows start with `.omp` and Sessions **off** and no
  exclusions; nothing is packed or uploaded until the user clicks Back up now (or the row is later due in an
  automatic pass with something selected). Adding a row never makes a pass due immediately (if `next_auto` is in
  the past, push it to now + period). Sizes are still measured on a worker.
- Sessions cell: count/size of the **included** sessions (`9 of 11 sessions · 80 MB` when some are excluded,
  computed on measure/exclusion change, never per frame) + a "Choose…" button → dialog "Sessions to back up":
  filter box, All / None, checkbox list (checked = backed up; title, age, size), note "New sessions are backed
  up automatically", Save / Cancel. Save stores the unchecked ids (only ids in the current list).
- Every backup of a row (manual, automatic, sidebar dialog for a folder in the table) passes the row's
  exclusions; the sidebar backup dialog shows "N sessions excluded on the Sync page" when nonzero.
- Delete cloud backups (project lane, one job at a time, never while another project job runs):
  - Restore dialog: each version has a trash button → confirm "Delete permanently" (project, PC, date, size,
    "This can't be undone"), then the list refreshes.
  - Sync page: "Manage cloud backups…" next to Restore… → dialog listing every project backup grouped by project
    → PC ("this PC" for ours) → versions (date, size, parts), version checkboxes + group select-all, Refresh,
    footer "N selected · size", "Delete permanently…" → confirm (count, total size, can't be undone) → worker
    deletes sequentially with progress "Deleting i of n", stops on cancel, reports deleted/failed, refreshes.
- Settings → OmpDeck → Google Drive backup: the "Back up automatically" switch becomes a dropdown over
  `SyncInterval::ALL` ("Off" disables; others = period between checks; unchanged config is still skipped). The
  first automatic check after startup/sign-in/turning it on stays 45 s.

## Wave 12: native Windows + OmpDeck host (tmux replacement)

Facts: `docs/notes/windows-host.md`. Goal: OmpDeck builds, tests and runs natively on Windows 10/11 x64
(arm64 best effort) with sessions that survive closing a tab or the app, via our own per-session host daemon.
Linux keeps tmux as the default backend; the host is the Linux fallback when tmux is missing (replacing the
no-persistence "direct" mode there) and can be chosen explicitly. Every crate compiles for
`x86_64-pc-windows-msvc` with clippy `-D warnings` (cargo-xwin locally, CI natively).

### New crate `crates/deck-host` (lib + bin `omp-deck-host`)
Depends on nothing of ours. Deps: alacritty_terminal (headless Term), serde/serde_json, thiserror, log,
getrandom, sha2, dirs; `libc` (unix); `windows-sys` 0.61 (windows). No portable-pty, no tokio.

**Namespaces and endpoints.** `Namespace::new(ns)` with `ns` = `omp-deck` (app) or `omp-deck-test-<unique>`
(tests; `[A-Za-z0-9_-]{1,40}`). Session names `[A-Za-z0-9_-]{1,64}` (`session_name_for` already conforms).
- Unix: socket `<base>/<ns>/<name>.sock`, `<base>` = `$XDG_RUNTIME_DIR/omp-deck-host` else
  `<temp_dir>/omp-deck-host-<uid>`; base and ns dirs 0700 and owned by us (refuse otherwise); sun_path length
  checked (typed error).
- Windows: named pipe `\\.\pipe\omp-deck-host.<user>.<ns>.<name>`, `<user>` = 16 hex of sha256(current user
  SID string). Pipe DACL = current user SID only (+SYSTEM), `PIPE_REJECT_REMOTE_CLIENTS`, first instance created
  with `FILE_FLAG_FIRST_PIPE_INSTANCE` (a second daemon for the same name fails). Listing = enumerate
  `\\.\pipe\` entries with the `omp-deck-host.<user>.<ns>.` prefix.

**Wire protocol** (version `PROTOCOL = 1`; both sides send `Hello{protocol, version}` first; a major mismatch is
a typed error, the GUI can still `Kill`). Frames: `u32 LE length` (≤ 1 MiB) + `u8 kind` + payload. Byte
payloads raw (`Input`, `Output`, `Snapshot` chunks), control payloads JSON (unknown fields ignored).
- client -> daemon: `Hello`, `Attach{cols, rows, cell_width, cell_height, history_lines, palette}`, `Input(bytes)`,
  `Resize{cols, rows, cell_width, cell_height}`, `Palette(Palette)`, `Detach`, `Kill`, `Info`, `Ping`.
- daemon -> client: `Hello`, `Info(HostInfo)`, `Snapshot(bytes)`… `SnapshotEnd`, `Output(bytes)`,
  `Exited{code: Option<i32>}`, `Displaced` (another client attached), `Error(String)`, `Pong`.
- `Palette`: 16 ANSI + fg + bg + cursor as `[u8;3]` (answers OSC 4/10/11/12 queries).
- `HostInfo { name, protocol, host_version, daemon_pid, child_pid, child_started_unix_ms, cwd, argv,
  tty: Option<String> /* unix slave path */, term_session_id: Option<String> /* windows */,
  attached: bool, cols, rows }`.
- One attached client: a new `Attach` sends `Displaced` to the old one and closes it. Non-attach connections
  (Info/Kill/Ping) are served concurrently.

**Client API** (`deck_host::Client`, blocking; callers run it on workers):
- `Namespace::list(&self) -> Vec<String>` (alive = endpoint accepts + Hello within 500 ms), `info(name) ->
  Result<HostInfo>`, `has(name) -> bool`, `kill(name) -> Result<()>` (returns after the daemon confirmed or the
  endpoint vanished, ≤ 5 s).
- `create_or_attach(&Namespace, &SessionSpec, AttachParams) -> Result<Attached>`: attach if alive (never
  respawn), else spawn the daemon detached (`daemon_exe()` = `omp-deck-host[.exe]` next to `current_exe()`,
  env override `OMP_DECK_HOST_EXE`) with the spec passed through a 0600 file the daemon deletes, wait ≤ 5 s
  for the endpoint (daemon startup errors are reported from its log), then attach.
- `SessionSpec { name, program, args: Vec<String>, cwd, env_set: Vec<(String,String)>, env_remove: Vec<String> }`.
- `Attached` splits into `AttachedRx` (blocking `recv() -> Result<HostEvent>`; `HostEvent::{Snapshot(Vec<u8>)
  /* whole replay */, Output(Vec<u8>), Exited(Option<i32>), Displaced, Closed}`) and a cloneable
  `AttachedTx` (`input(&[u8])`, `resize(..)`, `palette(..)`, `kill()`, `detach()`); drop = detach.

**Daemon** (`omp-deck-host serve --ns <ns> --name <name> --spec <file>`; also `ls`, `info <name>`,
`kill <name>`, `dump <name>` (attach, print the snapshot as plain text, detach) for debugging and CI):
- Detached from the GUI: Unix `setsid` + stdio to null; Windows `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP |
  CREATE_NO_WINDOW` (+ `CREATE_BREAKAWAY_FROM_JOB`, retried without it on access denied). Release builds use the
  Windows GUI subsystem (no console window). Logs to `<cache_dir>/omp-deck/host/<ns>/<name>.log` (≤ 1 MiB).
- Child PTY, own module `deck_host::pty`: Unix `openpty` + `Command` (`setsid`, `TIOCSCTTY`, slave as stdio);
  Windows ConPTY via `conpty.dll` sideload (exe dir) with kernel32 fallback, flags chosen by CI byte probes
  (start with `RESIZE_QUIRK | WIN32_INPUT_MODE`; PASSTHROUGH only with the sideloaded DLL on build ≥ 22621 if
  the probe proves it helps), child created `CREATE_SUSPENDED` with `EXTENDED_STARTUPINFO_PRESENT`, assigned to a
  `KILL_ON_JOB_CLOSE` job, then resumed; MSVCRT argv quoting; `.cmd`/`.bat` via `cmd.exe /d /c`. No panics on
  ConPTY errors (typed errors).
- Output loop: one reader thread; each chunk goes to `vte::ansi::Processor` -> headless `Term`
  (`scrolling_history = 50_000`), to a side-state scanner, and to the attached client as `Output`. The daemon's
  `Term` answers every query (DA/DSR/CPR/kitty `CSI ? u`/OSC 4/10/11/12 with the last client palette) by writing
  to the PTY, attached or not. Windows Term config: `kitty_keyboard = false`; Unix: `true`.
- Side-state the snapshot needs beyond `Term`: title (from `Event::Title`), `CSI > 4;n m`, `?9001`, `?2031`,
  `?2026` state, scroll region (DECSTBM). Images (APC) are not retained (same as tmux today).
- Snapshot on attach (taken under the Term lock between reads, then live `Output` follows): VT replay that a fresh
  alacritty `Term` turns into the same state: reset; up to `history_lines` scrollback rows then screen rows of the
  primary grid (SGR, zero-width, OSC 8, WRAPLINE joins); if alt screen active: `?1049h` + alt grid; cursors,
  DECSC saved cursor, DECSCUSR, every `TermMode` bit, kitty flags (`CSI = flags ; 1 u`), modifyOtherKeys,
  `?9001`, `?2031`, OSC 4/10/11 overrides, title, scroll region. Pure function
  `snapshot::encode(&Term, &SideState, history_lines) -> Vec<u8>`, tested by round-tripping through a fresh Term.
- Resize: PTY + Term resize (cell pixel size kept for `CSI 14t`). Child exit: `Exited{code}` to the client,
  endpoint removed, daemon exits. `Kill`: Unix `kill(-pgid, SIGHUP)`, `SIGKILL` after 2 s; Windows
  `TerminateJobObject`; then exit.

### deck-core
- Depends on deck-host. New `deck_core::mux`:
  - `BackendChoice { Auto (default), Tmux, Host }` persisted as `AppConfig.session_backend` (`#[serde(default)]`);
    Windows always resolves to Host.
  - `enum Mux { Tmux(Tmux), Host(HostMux) }`; `Mux::detect(choice) -> Option<Mux>` (Auto: tmux if installed else
    host if `daemon_exe()` exists; env `OMP_DECK_TMUX_SOCKET` / `OMP_DECK_HOST_NS` select test namespaces).
  - `kind()`, `namespace() -> &str`, `launch(name, cwd, argv) -> Launch` with `Launch::Pty(LaunchSpec)` (tmux,
    unchanged command) | `Launch::Host(deck_host::SessionSpec)` (env per windows-host.md "Env for omp
    children", Windows adds `TERM_SESSION_ID=<16 hex>` derived from the session name),
    `alive_sessions()`, `has_session()`, `kill()`, `session_files(root)` (host: breadcrumb of each session via
    `HostInfo.tty` / `term_session_id`), `pane(name) -> Option<Pane { breadcrumb_key: String, started:
    SystemTime }>` (replaces `pane_tty` + `pane_started`; tmux keeps its `/proc` path on Linux).
  - `tmux::direct_launch` stays only as the last-resort Unix fallback when neither backend is available.
- `deck_core::platform` (one home for OS differences): `hostname()`, `process_start(pid)`, `find_on_path(name)`
  (PATHEXT on Windows), `is_executable`, `create_private_dir`, `write_private`, `open_private_file`,
  `file_identity(&fs::Metadata/&File) -> Option<FileId>` (Unix dev/ino, Windows volume serial + file index),
  `KillableCommand`/`spawn_killable` (Unix process group, Windows job object; `kill_tree()`), `open_path(path)`
  (xdg-open / ShellExecuteW), `reveal(file)` (file manager selecting the file; `explorer /select,` on Windows),
  `user_dirs` fallbacks via `dirs` only (no `~/.config`-style hardcoding). Every `std::os::unix` use outside
  `platform` and `cfg(unix)` tests is gone.
- ctl on Windows: pipe `\\.\pipe\ompdeck-ctl.<user>.<key>` passed as `OMPDECK_CTL_PIPE` (Rust computes, TS never
  derives); `ompdeck-ctl.ts` uses `node:net` on win32, no lock file, no mode check, no socket unlink; Unix path
  unchanged. `Command::env` replaces the `env` wrapper argv on both OSes.
- omp on Windows: `Omp::detect` searches PATH (PATHEXT), `%LOCALAPPDATA%\omp\omp.exe`,
  `%USERPROFILE%\.bun\bin\omp.exe`; `.cmd` runs through `cmd.exe /d /c`; install argv = PowerShell
  `& ([scriptblock]::Create((irm https://omp.sh/install.ps1))) -Binary` (`-NoProfile -ExecutionPolicy Bypass`).
- backup on Windows: no POSIX modes (stored as 0o644/0o755 by origin), `path_id` over `as_encoded_bytes()`,
  restore skips (and lists in `omp_skipped`) names invalid on Windows (`<>:"|?*`, control chars, reserved
  CON/PRN/AUX/NUL/COM1-9/LPT1-9, trailing dot/space) and never writes through reparse points.
- `status.rs` breadcrumb trust uses `Mux::pane`; a bare `omp` title is noise on Windows.

### deck-term
- Compiles and works on Windows: clipboard without PRIMARY there; local-PTY path (`TrackedPty`, alacritty
  `EventLoop`) is `cfg(unix)`; Windows uses only remote terminals. Windows font discovery (Cascadia Mono ->
  Consolas -> Courier New; fallbacks Segoe UI Symbol, Segoe UI Emoji, Segoe UI) with `fc-match` kept on Unix.
- `TermOptions.kitty_keyboard: bool` (default true).
- Remote terminals: `pub trait Remote: Send` with `fn split(self: Box<Self>) -> (Box<dyn RemoteRx>,
  Box<dyn RemoteTx>)`; `RemoteRx::recv(&mut self) -> io::Result<RemoteEvent>` (`Snapshot(Vec<u8>)`,
  `Output(Vec<u8>)`, `Exited(Option<i32>)`, `Displaced`, `Closed`); `RemoteTx: Send + Sync` with `input`,
  `resize(cols, rows, cell_w, cell_h)`, `palette([[u8;3]; 19])`, `kill`, `detach`.
  `Terminal::connect(Box<dyn Remote>, TermOptions, egui::Context) -> Terminal` (same `TerminalView`, events,
  title, bell, exit, screen_text). In remote mode the local `Term` never answers queries (the host does) except
  OSC 52 clipboard loads; a `Snapshot` resets the local Term and replays; `Displaced` shows
  `[attached elsewhere]` and stops input; drop = detach.
- win32-input-mode: track `CSI ? 9001 h/l` in output (local and remote, like modifyOtherKeys). While on, keys are
  encoded as `CSI Vk;Sc;Uc;Kd;Cs;Rc _` (key down and up; `Uc` from the text event; `Cs` = Windows control-key
  state; `Sc` from `MapVirtualKeyW` on Windows, 0 elsewhere); mouse stays VT; paste per Windows Terminal's
  behavior. Pure encoders, exact-byte tests.

### omp-deck
- Uses `Mux` everywhere (no direct `Tmux` outside deck-core): launch -> `Terminal::spawn` for `Launch::Pty`,
  worker `create_or_attach` -> `Terminal::connect` for `Launch::Host` (tab shows "Starting…" meanwhile; errors in
  the tab); running indicators, Stop, Restart, Delete/Move kill, tab restore, status-bar breadcrumb via `Mux`.
- Settings → OmpDeck (Unix only): "Session backend" Auto / tmux / OmpDeck host (applies to new tabs; live
  sessions keep their backend until closed). No-tmux banner replaced: Auto with host available needs none;
  direct fallback keeps the banner.
- Windows app: `windows_subsystem = "windows"` (release), embedded icon + version info, client-side title bar
  (unchanged look), folder picker via `rfd` (Windows only; kdialog/zenity stay on Linux), `platform::open_path`
  / `reveal`, UI fonts fallback (Segoe UI Variable / Segoe UI), config in `dirs::config_dir()/omp-deck`.

### Packaging / CI
- CI: add `windows-latest` job (clippy `-D warnings`, `cargo test --workspace`, Windows-only host tests incl.
  ConPTY byte probes with a test child that echoes what it reads), keep Linux job (+ host backend tests).
- Release: `omp-deck-<v>-x86_64-windows.zip` (omp-deck.exe, omp-deck-host.exe, conpty.dll, OpenConsole.exe,
  licenses incl. ConPTY MIT notice) + sha256; arm64 zip if its runner builds green. `packaging/install.ps1`
  (latest release, sha256 check, `%LOCALAPPDATA%\Programs\OmpDeck`, Start Menu shortcut, rename-aside of locked
  exes, installs omp via omp.sh/install.ps1 unless `-NoOmp`, `-Uninstall`). Linux tarball/AppImage/deb/rpm also
  ship `omp-deck-host`.

### Wave 12 as built (Wave A; supersedes the sketch above where they differ)
- deck-host: no `Client` struct. `Namespace::{new, as_str, log_path, list, has, info, kill}`; free fns
  `daemon_exe() -> Option<PathBuf>` (env `OMP_DECK_HOST_EXE`), `start(ns, spec, cols, rows)` (create, no attach),
  `create_or_attach(ns, spec, AttachParams) -> Result<Attached>`, `attach(ns, name, params)`,
  `peek(ns, name, history_lines) -> (HostInfo, Vec<u8>)` (frame `Peek` 0x0a: snapshot without displacing/resizing).
  `Attached::split() -> (AttachedRx, AttachedTx)`; `AttachedRx::recv() -> Result<HostEvent>`; `AttachedTx: Clone`
  `input/resize/palette(&Palette)/kill/detach -> Result<()>`. AttachParams cols/rows 0 = keep size.
  `snapshot::encode(&mut Term, ..)`; kitty flags replayed as `CSI > f u`; title tracked by the output scanner.
  Env `OMP_DECK_CONPTY_FLAGS` (default 0x6 = RESIZE_QUIRK | WIN32_INPUT_MODE). CLI `new|ls|info|dump|kill`,
  `--ns` default `omp-deck`.
- deck-core: `platform::{hostname, process_start, home_or_root, root_dir, no_window, path_extensions,
  is_executable, find_in, find_on_path, create_private_dir(_all), open_private_file, write_private, FileId,
  file_identity, file_mode, set_file_mode, open_regular_file, is_link, path_bytes, tree_open_files,
  KillableCommand, spawn_killable, KillableChild::kill_tree, open_path, reveal}`; `mux::{BackendChoice, MuxKind,
  MuxError, Pane, Launch, LaunchSpec, Mux, HostMux, host_env, term_session_id, is_noise_title, title_is_noise,
  session_name_for, new_session_name, direct_launch, effective_cwd, terminal_env, HOST_NAMESPACE,
  TMUX_SOCKET_ENV, HOST_NS_ENV, HOST_ENV_REMOVE}` (moved from `tmux`, no re-exports; the env overrides accept only
  `omp-deck-test-…` names that are valid host namespaces, ≤ 40 bytes); `Mux::{detect, kind, namespace, launch,
  launch_with_env, alive_sessions, has_session, kill, session_files, pane}`; `ctl::with_ctl(omp_argv, ext)` (no
  dir/env wrapper) + `ctl_env(dir) -> io::Result<Vec<(&'static str, OsString)>>` (`OMPDECK_CTL_DIR`; Windows
  `OMPDECK_CTL_PIPE` + `OMPDECK_CTL_TOKEN` = sha256(secret ‖ pipe), secret in `default_key_file()`);
  `ctl_env_with_key(dir, key_file)` / `CtlClient::spawn_with_key` inject the key file (tests).
  `TabState.session_name` (serde alias `tmux_name`).
  `StatusTarget.mux: Option<(Mux, String)>`; `Tmux::pane`, `Tmux::detect_on`; `AppConfig.session_backend`.
- deck-term: `Remote`/`RemoteRx`/`RemoteTx` (`&self` methods returning `io::Result<()>`; `palette([[u8;3];19])`),
  `RemoteEvent`, `Terminal::connect(Box<dyn Remote>, TermOptions, Context) -> Terminal`, `Terminal::is_displaced`,
  `TermOptions.kitty_keyboard`, `KeyRules::Win32`, `encode_win32_key`, `encode_win32_modifiers`,
  `encode_paste_win32`; `Terminal::spawn`/`SpawnSpec` are `cfg(unix)`. After `detach()`/`kill()` the Remote's
  `recv` must return `Closed`/error promptly.

## Wave 13: git worktree sessions

Facts + user decisions: `docs/notes/worktrees.md` (authoritative for behavior). omp never gets a worktree flag;
OmpDeck composes `omp worktree add` + plain `omp`, omp's `/wt`, and git. OmpDeck never writes `~/.omp/**` itself
(`omp worktree add` creates the dir under the managed base).

### deck-core
- New module `worktree` (pub; no GUI deps; all git/omp runs blocking — callers use workers):
  - `pub struct Worktree { pub path: PathBuf /* worktree root */, pub primary: PathBuf /* main checkout root */,
    pub branch: Option<String> /* None = detached */ }` (Clone, Debug, PartialEq, Eq).
  - `pub fn resolve(dir: &Path) -> Option<Worktree>`: filesystem only, no process (cheap enough for the scanner):
    walk up from `dir` (bounded) to the first `.git`; a **file** `gitdir: <x>` (relative to the file's dir allowed)
    → read `<x>/commondir` (relative to `<x>`) → common dir; primary = parent of a common dir named `.git`
    (bare/other layouts → None); branch from `<x>/HEAD` (`ref: refs/heads/<b>`). A `.git` directory → None.
  - `pub fn managed_base(setting: Option<&str>) -> PathBuf`: `OMP_WORKTREE_DIR` (absolute or `~`) > `setting`
    (absolute or `~`) > `<home>/.omp/wt` (same precedence as omp's `getWorktreesDir`; relative values ignored).
  - `pub fn slug(branch: &str) -> String` (path-safe, lowercase-free-preserving: `[A-Za-z0-9._-]`, others → `-`,
    collapsed, trimmed, ≤ 60 bytes, never empty/`.`/`..`).
  - `pub fn default_location(base: &Path, primary: &Path, branch: &str) -> PathBuf`:
    `<base>/<slug(branch)>-<slug(primary file name)>`, then `-2`, `-3`, … while the path exists.
  - `pub struct RepoInfo { pub root: PathBuf /* toplevel of dir */, pub primary: PathBuf, pub current_branch:
    Option<String>, pub branches: Vec<String> /* local first, then remote-tracking `origin/x`; no HEAD aliases */,
    pub has_commits: bool }`; `pub fn repo_info(dir: &Path) -> Result<RepoInfo, WorktreeError>`
    (`NotARepo` typed error when outside git).
  - `pub fn check_branch_name(repo: &Path, name: &str) -> Result<(), WorktreeError>` (`git check-ref-format
    --branch`, plus "already exists" check).
  - `pub fn create(omp: &Omp, repo: &Path, branch: &str, base_ref: &str, dest: &Path) -> Result<(), WorktreeError>`:
    `omp worktree add -q -C <repo> -b <branch> <dest> <base_ref>` via the bounded/tree-killing runner (120 s),
    with `PI_CONFIG_FILES=<overlay>` where the overlay (written under OmpDeck's data dir, not `~/.omp`) sets
    `worktree.clone: false` so ignored files are never copied (user decision: clean checkout). Verify the overlay
    key format and that `omp worktree add` honours it (v18.12.6 source + sandbox: the "clone fell back" warning
    must disappear). Errors carry omp's stderr.
  - `pub struct WorktreeStatus { pub branch: Option<String>, pub dirty: bool /* staged|unstaged|untracked,
    ignored excluded */, pub merged: bool /* branch tip is an ancestor of base */, pub ahead: u32 /* commits not
    in base */ }`; `pub fn status(wt: &Worktree, base: &str) -> Result<WorktreeStatus, WorktreeError>`.
  - `pub fn infer_base(wt: &Worktree) -> Option<String>`: the primary checkout's current branch, else the remote
    default branch (`origin/HEAD` target), else None.
  - `pub enum Unsafe { Dirty, NotMerged { ahead: u32 }, Detached, Missing }`;
    `pub fn remove(wt: &Worktree, base: &str, delete_branch: bool) -> Result<(), WorktreeError>`: re-checks
    status first and returns `WorktreeError::Unsafe(Vec<Unsafe>)` without touching anything when not clean+merged;
    then `git -C <primary> worktree remove <path>` (never `--force`) and, if asked, `git -C <primary> branch -d
    <branch>` (never `-D`). `remove_unchecked` must not exist.
  - `WorktreeError` (thiserror): `NotARepo`, `Git { command, stderr }`, `Omp { stderr }`, `Unsafe(Vec<Unsafe>)`,
    `Io`, `Timeout`.
- `sessions::ProjectGroup` gains `pub worktree: Option<worktree::Worktree>` (from `resolve(cwd)` at scan time;
  every constructor updated).
- `status::GitInfo` gains `pub worktree_of: Option<PathBuf>` (primary root when the cwd is a linked worktree).
- `config::AppConfig` gains `pub worktree_bases: BTreeMap<PathBuf, String>` (worktree path → base branch
  recorded by OmpDeck at create / move time; serde default; pruned on removal).

### omp-deck
- Sidebar: groups with `worktree: Some(w)` nest under the group whose cwd == `w.primary` (a synthetic, session-less
  parent header is shown when the primary has no sessions); child header shows the branch (fallback: folder
  name); parent sort key = newest of itself and children; expanding follows the active tab (parent + child);
  filter matches children; per-folder scope includes worktrees whose primary is in scope.
- Project header menu (non-worktree groups): "New session in worktree…" → dialog (branch name prefilled
  `wt/<yyyymmdd-hhmm>`, base ref dropdown from `repo_info` defaulting to the current branch, location defaulting
  to `default_location(managed_base(omp worktree.base setting), primary, branch)` + Browse/edit, inline
  validation via `check_branch_name` on a worker) → worker `worktree::create` → record `worktree_bases` → open a
  tab running plain `omp` in the worktree (same path as "New session here").
- Running-tab / session-row menu: "Move to new worktree…" (tab running, not already a linked worktree): branch
  dialog → record base (tab's current branch) → `Job::slash("Move to worktree", "/wt <branch>",
  Requires::Idle)`; the tab follows omp's relocation.
- Worktree group header menu: "Finish worktree" and "Remove worktree…" (+ existing items).
  - Finish: target = the worktree's running tab (else open its newest session in a tab first); inject
    `Job::slash("Finish worktree", <finish prompt>, Requires::Idle)`. Prompt (one line) tells the agent: commit
    its work on `<branch>`, merge it into `<base>` in the main checkout at `<primary>` (e.g. `git -C <primary>
    merge <branch>`), follow this project's rules on committing/merging and ask the user first if they don't
    allow doing it unprompted, don't delete the worktree or branch (OmpDeck does), report the result.
    Mark the worktree "finishing" (chip/badge on its header + cancel). On every busy→idle transition of that tab
    while finishing: worker `status`; clean+merged → stop **only** the tabs whose cwd is inside the worktree
    (`Backends::stop` per tab), `worktree::remove(.., delete_branch: true)`, toast; otherwise keep waiting
    (one info toast with the reason the first time). Finishing state is in-memory only.
  - Remove…: confirm dialog listing branch/base/status; refuses with the reasons from `Unsafe`; stops only that
    worktree's tabs first.
  - After any removal: drop `worktree_bases`, `folder_tabs`, `recent_folders` entries for the path; if a Drive
    project-sync row exists for it, ask whether to drop the row (cloud backups untouched).
- Status bar git chip: worktree icon + tooltip "Worktree of <primary>" when `worktree_of` is set.
- Housekeeping: whenever a tab's `session_path` changes (breadcrumb/`/proc` follow), set `tab.cwd` to the scanned
  entry's header cwd (or the breadcrumb cwd) so restore/reopen/sync use the relocated folder.
- (Wave 13 follow-up) `config::AppConfig.removed_worktrees: BTreeMap<PathBuf, RemovedWorktree>` +
  `RemovedWorktree { primary: PathBuf, branch: Option<String> }`: recorded by omp-deck on every worktree it removes;
  the sidebar nests groups whose cwd is a key and no longer exists under the primary as "<branch> (removed)", and
  resuming such a session launches with the primary as cwd (omp relocates it there). Entries whose primary is gone
  are pruned.

### Wave 13 as built (supersedes the sketch above where they differ)
- `worktree::remove(wt, base, delete_branch) -> Result<Removed, WorktreeError>`, `Removed { branch_deleted: bool,
  branch_note: Option<String> }`: verifies clean + tip ancestor of `base`, `git worktree remove -- <path>` (no
  force), then `git update-ref -d refs/heads/<b> <verified tip>` (+ best-effort `branch.<b>` config removal) —
  works when `base` isn't checked out (`branch -d` would refuse); a moved branch is kept with a note (partial
  success, not an error). A clean detached HEAD already in base is removable; missing dir → `Unsafe([Missing])`;
  `status` rejects a base that is empty, starts with `-`, or doesn't resolve. Paths are lexically normalized.
- `create` reads `PI_CONFIG_FILES` and the data dir from the `Omp` command env first (sandboxable), rejects an
  option-like base and a relative dest before running omp.
- `Tmux::attach_or_create` returns `LaunchSpec.cwd = platform::root_dir()`; the pane dir only travels as `-c`
  (the tmux server inherits its first client's cwd; a removed worktree stranded it).
- omp-deck removal: a worker classifies tabs (`worktree_ui::classify`) by live cwd (breadcrumb when fresh for the
  pane / matching session, else launch cwd for direct tabs; canonical paths, Windows case-insensitive, component
  prefix); the UI stops exactly those, a second worker re-classifies, refuses if one still runs inside, then
  removes. A direct tab with unknown live cwd launched in the primary blocks removal (named in the message).
- Finish: merge target computed on a worker from `git worktree list --porcelain` (primary on base → merge there;
  base in another worktree → merge there; base checked out nowhere → merge base into the worktree and
  `push . HEAD:refs/heads/<base>`); all values single-quoted + code-spanned; injection retried every 1.5 s until
  `FINISH_TAB_TIMEOUT`; exited tabs are replaced by a resumed session.

## Wave 14: notifications, changes panel, command palette, OmpDeck self-update

Facts + user decisions: `docs/notes/wave14.md`. New workspace deps (root `Cargo.toml`): `zip` (deflate-flate2),
`zbus` 5 (async-io), `tauri-winrt-notification` 0.8, `wayland-client` 0.31 (system), `wayland-protocols` 0.32
(client, staging). Platform-gate them per target in the crate manifests.

### deck-core
- `config::AppConfig` gains (serde default; old configs load):
  - `notify: NotifyConfig { enabled: bool = true, turn_finished: bool = true, attention: bool = true,
    exited: bool = true, only_when_unfocused: bool = true }`
    (`only_when_unfocused = false` also notifies for background tabs while the window has focus).
  - `check_app_updates: bool = true`; `skipped_app_version: Option<String>` ("Skip this version").
  - `palette_recent: Vec<String>` (command ids, newest first, ≤ 20).
  - `changes_panel_width: f32` (0 = default).
- New `pub(crate) mod git`: the shared git runner moved out of `worktree.rs` (`git_command`, raw-bytes and string
  variants, exit code + stderr, timeouts, `LC_ALL=C`, `GIT_TERMINAL_PROMPT=0`, `no_window`, tree kill);
  `worktree.rs` uses it (behavior unchanged).
- New `pub mod changes` (blocking; callers use workers):
  - `pub enum Change { Modified, Added, Deleted, Renamed, Copied, TypeChanged }`
  - `pub struct ChangedFile { pub path: String /* display, repo-relative, lossy */, pub os_path: OsString /* exact,
    for commands */, pub orig_path: Option<String>, pub staged: Option<Change>, pub unstaged: Option<Change>,
    pub untracked: bool, pub conflicted: bool, pub is_dir: bool }`
  - `pub struct Changes { pub root: PathBuf, pub branch: Option<String>, pub files: Vec<ChangedFile> }`
  - `pub fn list(cwd: &Path) -> Result<Option<Changes>, ChangesError>` (`None` = not inside a work tree).
  - `pub enum DiffSide { Staged, Unstaged, Untracked }`;
    `pub struct FileDiff { pub text: String, pub binary: bool, pub truncated: bool, pub added: u32, pub removed: u32 }`;
    `pub fn diff(root: &Path, file: &ChangedFile, side: DiffSide) -> Result<FileDiff, ChangesError>` (cap 2 MiB /
    20 000 lines → `truncated`; untracked synthesized in Rust; empty text for mode/EOL-only changes is valid).
  - `pub fn patch(root: &Path) -> Result<String, ChangesError>`: staged + unstaged unified diff (for Copy diff).
  - Writes, each re-verifying `rev-parse --show-toplevel == root` first (else `ChangesError::RootChanged`):
    `stage(root, &[&ChangedFile])` (`add --`), `unstage` (`restore --staged --`; unborn HEAD → `rm --cached --`),
    `discard(root, &[&ChangedFile])` (tracked unstaged changes only: `restore --`; refuses conflicted),
    `delete_untracked(root, &[&ChangedFile])` (`clean -f[d] --` per path after a `clean -n` dry run lists exactly
    that path; never `-x`, never without a pathspec). Every path operand after `--` with `GIT_LITERAL_PATHSPECS=1`.
  - `ChangesError` (thiserror): `Git { command, stderr }`, `RootChanged`, `Conflicted`, `Io`, `Timeout`.
- New `pub mod selfupdate` (blocking; callers use workers):
  - `pub enum InstallKind { UserDir { dir: PathBuf } /* install.sh / tarball, writable */, AppImage { file: PathBuf },
    Deb, Rpm, WindowsDir { dir: PathBuf }, Dev /* cargo target dir */, Unsupported { reason: String } }`;
    `pub fn detect() -> InstallKind` (`$APPIMAGE`, `current_exe` location, `dpkg -S`/`rpm -qf` for `/usr`, dir
    writability probe; read-only/unknown → Unsupported).
  - `pub struct Release { pub version: String /* "0.9.0" */, pub tag: String, pub page_url: String }`;
    `pub fn latest() -> Result<Release, UpdateError>` (redirect of `<base>/releases/latest`, no API; base =
    `OMP_DECK_UPDATE_BASE` env or `https://github.com/lavinhoque33/omp-deck`, so tests/sandboxes can serve a fake
    release over local HTTP); `pub fn is_newer(latest: &str, current: &str) -> bool` (numeric semver, pre-release
    tags never newer than their release).
  - `pub fn asset_for(kind: &InstallKind, version: &str) -> Option<String>` (arch from `std::env::consts::ARCH`).
  - `pub fn download(release: &Release, asset: &str, dir: &Path, progress: &dyn Fn(u64, Option<u64>),
    cancel: &AtomicBool) -> Result<PathBuf, UpdateError>`: streams to `dir`, verifies against `<asset>.sha256`
    (mismatch → error, file deleted).
  - `pub fn apply(kind: &InstallKind, downloaded: &Path) -> Result<Applied, UpdateError>`:
    UserDir: unpack, write `omp-deck-host` then `omp-deck` as temp files in the same dir (0755), `rename` over;
    AppImage: chmod + `rename` over `$APPIMAGE`; WindowsDir: unzip, for each of `omp-deck-host.exe`, `conpty.dll`,
    `OpenConsole.exe`, `omp-deck.exe` rename the existing file to `<name>.old-<yyyyMMddHHmmss>` then write the new
    one (roll back renamed files on failure); Deb/Rpm: `pkexec dnf|apt-get install -y <file>` (or `rpm -U`/
    `dpkg -i` when dnf/apt are missing) with a 15 min timeout; pkexec missing or auth dismissed →
    `UpdateError::NeedsManual { command: String }`. `Applied { restart: (PathBuf, Vec<OsString>) }` = what to exec
    after exit (AppImage → `$APPIMAGE`; others → the installed `omp-deck` path) with the original args.
  - `pub fn sweep_leftovers()`: Windows: delete `*.old-*` next to the exe (best effort, ignores locked files).
  - `UpdateError` (thiserror): `Http`, `Checksum`, `NoAsset`, `Unsupported(String)`, `NeedsManual { command }`,
    `Io`, `Timeout`, `Cancelled`.

### omp-deck
- **Notifications** (`notify.rs` + platform files): a notifier thread (Linux: one zbus session connection,
  `Notify` with `actions ["default","Open"]`, hints `desktop-entry=omp-deck`, app icon `omp-deck`, replaces_id per
  tab; listens to `ActivationToken` + `ActionInvoked` + `NotificationClosed`; Windows: WinRT toast with AUMID
  `io.github.lavinhoque33.OmpDeck` + `SetCurrentProcessExplicitAppUserModelID` at startup, PowerShell AUMID
  fallback when the Start-menu shortcut lacks it). Triggers from `tabs::TabStatus` transitions of a tab that is not
  (active and window focused) — or only when the window is unfocused, per `notify.only_when_unfocused`: Busy→Idle
  (turn finished; only after ≥ 3 s busy), →Attention, →Exited (`[code]`), each gated by its toggle. Only omp's own
  `π …` title moves a live session's state (`Sighting::omp_title`): tmux restores the pre-omp title (`CSI 23 t`) one
  tick before a pane's exit is seen, so a busy session that ends is Busy→Exited ("Session ended"), never a finished
  turn (fixed after 0.22.1: it notified with "Session ended" off). Title = tab
  title; body = event + project. Activating the tab closes its notification. Click → activate that tab and raise
  the window (Wayland: xdg-activation with the received token; else/fallback `Focus` + `RequestUserAttention`;
  Windows `Minimized(false)` + `Focus`). No D-Bus/notification server → silently disabled (log once). Settings →
  OmpDeck → Notifications (toggles + "Send test notification"). `packaging/install.ps1` sets
  `System.AppUserModel.ID` on the `OmpDeck.lnk` shortcut (Wave 14 owner of that file: the notifications agent).
- **Command palette** (`palette.rs`): Ctrl+Shift+K = commands; Ctrl+Shift+E = quick switcher (open tabs, sessions,
  projects; newest first on empty query). One modal overlay (search box, ranked rows with highlighted matches,
  shortcut hints, disabled rows greyed with the reason as tooltip, ↑↓/Enter/Esc, mouse). In-house fuzzy scorer
  (case-folded subsequence, bonuses for consecutive/word-start/path-segment matches, length penalty) unit-tested.
  Commands cover every action in the title-bar app menu, ⋯ menu, status-bar actions, active tab / session / project
  context menus (target = active tab's session / project), settings pages, Usage, Agent hub, Session tree,
  worktree actions, Drive actions (open dialogs only), plus the new `App::toggle_changes_panel()`,
  `App::check_app_update_manually()`, `App::start_app_update()`, notifications toggles. Dispatch through the same
  functions as the menus; availability via `session_actions::availability` and the existing gates.
  `palette_recent` boosts recent commands.
- **Changes panel** (`changes_view.rs`, `app/changes.rs`): right panel `changes` (exclusive with the agent hub),
  toggled by Ctrl+Shift+G (verify unbound in omp v18.12.6; else report), the status-bar git chip ("Review
  changes"), palette. Shows the active tab's live cwd repo (`SessionStatus.cwd`, fallback `tab.cwd`): branch, root,
  sections Conflicted / Staged / Changes / Untracked with counts, per-file + section actions Stage/Unstage, Discard
  (confirm, danger, lists paths), Delete untracked (confirm), Copy diff (whole patch), open file's folder. Selecting
  a file shows its diff (virtualised rows, hunk headers, old/new line numbers, add/remove colours from the theme,
  binary/too-large/EOL-only placeholders). Refresh on open, tab switch, after actions, every 3 s while open (worker,
  cancellable). Not a repo → empty state. Width persisted in `changes_panel_width`.
- **Self-update** (`app_update.rs`, `app/app_update.rs`): own tracker (startup + every 6 h when
  `check_app_updates`, manual "Check for OmpDeck updates"), independent of omp being installed. Title-bar pill
  "OmpDeck X.Y.Z" (distinct from the omp pill) with popover: release page link, **Update and restart**
  (progress, cancel; download → verify → apply), deb/rpm "Install (asks for your password)"; `NeedsManual` →
  copyable command + release page; Dev/Unsupported → explanation, no button; "Skip this version". Restart =
  flush state (same path as `on_exit`), spawn the successor after the flush, exit; tabs re-attach. Startup calls
  `selfupdate::sweep_leftovers()` on a worker. Settings → OmpDeck: toggle + "Check now" + current version.

### Wave 14 as built (supersedes the sketch above where they differ)
- `selfupdate::UpdateError::{Checksum, NoAsset}` carry a `String`. `latest()` has its own 15 s deadline, no redirect
  following; downloads keep the stall-based client. `detect()` honours the verification override
  `OMP_DECK_UPDATE_KIND=deb|rpm|appimage:<file>|dir:<dir>|dev` (overridden deb/rpm restart the current exe);
  under `/usr`, only dpkg/rpm-owned exes are Deb/Rpm, others fall through to the writability probe.
  `download` fetches `<asset>.sha256` first and refuses a release without one; the caller owns the temp dir
  (kept while a NeedsManual command is shown). Startup sweeps `omp-deck-update-*` temp dirs older than a day.
- Update UI: checks wait for install detection and never run on Dev; a later failed check keeps a known release's
  Update button; a window close during download cancels and waits, during apply defers ("Finishing the OmpDeck
  update…") and then closes without relaunching; a successful Update and restart flushes `state.json` before
  spawning the successor (observed ~30 ms after the flush, the old GUI exits ~90 ms later).
- Gateway update snapshots retain the latest published release independently of the gateway's version.
  Each desktop compares it with its own running GUI version: upgrading only the gateway must not hide
  an update from an older GUI. A same-version bundle may be downloaded to align that GUI, but downloads
  older than the running gateway are refused. The phone's Updates feed still offers only releases newer
  than the gateway, so it never advertises a same-version reinstall or downgrade.
- Linux CI/release package setup uses the independent HTTPS Ubuntu mirror first, with APT's
  per-download fallback to Canonical's archive and normal Ubuntu signature checks.
  `apt-get update` fails on any remaining index error. A workflow-only repair after tagging may
  use the dry run's Linux-only recovery input and reuse already-passed platforms whose application
  sources are identical. The version tag stays immutable; publication waits for every normal platform
  gate and the complete checksummed payload set.
- `changes`: binary diffs have empty text; untracked directories share one byte budget; `discard` skips untracked,
  unchanged and intent-to-add entries; `stage` on a conflicted file marks it resolved; unstaging a staged rename also
  unstages its source; `delete_untracked` accepts only `Would remove` lines for the requested path and refuses when
  git would keep something that still exists (nested repo). Panel: `ChangesUi::retarget` clears the listing on every
  tab/cwd change; destructive confirms re-check the repo at confirm time; file list rendered with `show_rows`.
- Notifications: zbus connection with a 5 s method timeout; the notifier keeps only the newest pending `Show` per tab.
  Palette: per-model (`Model: <provider> / <name>`, favourites first) and `Thinking: <level>` rows through
  `queue_change`; "Tab: Kill session process" disabled for session-backed tabs (Stop with confirm instead);
  worktree rows gate on the sidebar group or `GitInfo.worktree_of` and resolve the real root at run time.
  `install.ps1` stamps `System.AppUserModel.ID` on `OmpDeck.lnk`; the release workflow's installer round trip
  asserts it.

## Wave 15: split view, agents dashboard, review comments

User decisions (2026-10-24): panes show existing tabs (tab = session stays true); the dashboard covers open tabs
plus every running session without a tab; it is a full view over the terminal area that replaces the right-hand
Agent Hub panel (no side panel any more); review comments offer both **Insert into omp** and **Send**.
Recon facts with file:line evidence: `docs/notes/wave15.md`.

### deck-host (owned by the deck-core implementer this wave)
- `protocol::HostInfo` gains `title: Option<String>` (`#[serde(default)]`; old daemons → `None`), filled by the
  daemon from its headless snapshot's current OSC 0/2 title. No protocol version bump (additive field).

### deck-core
- `Mux::pane_titles(&self) -> HashMap<String, String>`: session name → current pane title for every live session
  of that backend in one pass (tmux: a single `list-panes -a -F '#{session_name}<TAB>#{pane_title}'` on the
  dedicated socket, active pane only; host: `info` per live session, `title` field). Never blocks longer than the
  existing alive query timeouts; errors → empty map.
- `pub mod fleet` (new; pattern of `status::StatusWatcher` / `agents::AgentsWatcher`: one background thread,
  generation counter, Condvar wake, publish-on-change `Arc`, `on_update` callback):
  - `FleetTarget { session: PathBuf, cwd: PathBuf, owner_alive: bool }`.
  - `FleetWatcher::spawn(on_update) -> FleetWatcher`; `set_targets(Vec<FleetTarget>)` (empty = idle, drops all
    readers); `latest() -> Option<Arc<FleetSnapshot>>`.
  - Per target it keeps one incremental `status::SessionStatsReader` and one `agents::AgentsScanner`
    (dropped when the target goes); per distinct cwd one `git_info` (dedup by cwd). Cadence: stats + agents every
    1 s while any agent of that session runs, else 3 s; git every 5 s. First pass of a huge file must not delay
    other sessions' updates by more than one cycle (process targets round-robin; publish after each target).
  - `FleetSnapshot { sessions: Vec<FleetSession> }` in target order; `FleetSession { session: PathBuf, model:
    Option<String>, thinking: Option<String>, context_tokens: Option<u64>, input_tokens: u64, output_tokens: u64,
    cost: f64, last_reply: Option<String> /* ≤ 400 chars, whitespace collapsed */, last_turn_failed: bool,
    agents: Arc<Vec<AgentSummary>>, git: Option<GitInfo> }`. The active tab's `AgentsSnapshot` uses the same roster
    type. `AgentSummary = Arc<AgentRow>`; immutable rows and assignment text are shared across revisions. The wire
    format stays an array of row objects. An unchanged scan returns the same roster allocation.
- No writes anywhere; real sessions root read-only as always.

### deck-term
- `TerminalView::id_salt(impl Hash) -> Self`: the widget's interaction id derives from the salt (stable per tab
  uid), so several views in one frame keep their own focus/drag state regardless of draw order.
- `Terminal::paste_bytes(&self, text: &str) -> Option<Vec<u8>>`: the exact bytes the widget's own paste would
  send for `text` under the current modes (bracketed `encode_paste` or win32-input-mode `encode_paste_win32`),
  `None` when the application has not enabled bracketed paste (?2004). Pure apart from reading modes.

### omp-deck — split view
- Layouts: Single, Two columns, Two rows, Three columns, Grid 2×2. `App.active` stays "the tab in the focused
  pane", so everything already bound to the active tab (status bar, Changes panel, ctl link, model picker,
  palette, session tree) follows pane focus. New state: `panes: Vec<Option<u64 /*tab uid*/>>` (one per slot),
  `focused_pane`, divider ratios. Invariant: a tab is shown in at most one pane; `panes[focused_pane]` is the
  active tab whenever the active tab is a terminal tab.
- Each visible pane renders its tab via `TerminalView::id_salt(uid)` in its own rect (with the same
  `surrender_focus_on` override), `set_visible(true)`; every non-drawn terminal tab is polled by the hidden loop.
  Focus reclaim / `focus_pending` target the focused pane. Click in a pane focuses it. Thin pane header when
  split: status glyph, title, close-pane (×, removes the pane, the tab stays open); focused pane gets the accent
  border. Draggable dividers.
- Tab strip: clicking a tab visible in a pane focuses that pane; otherwise the tab replaces the focused pane's tab.
  Tabs visible in a pane get a subtle marker. Tab/"Open tabs"/session context menus: "Open in split right",
  "Open in split down" (adds a pane; at 4 panes replaces the least recently focused non-focused pane).
  Palette: Split right/down, Grid, Unsplit (keep focused pane), Focus next/previous pane. Keyboard: focus pane
  left/right/up/down with Ctrl+Alt+Arrow — implementer verifies in omp's source (`~/PersProject/oh-my-pi`) that
  omp does not bind these and reports; Ctrl+PgUp/PgDn keep cycling tabs (into the focused pane).
- Closing/detaching a tab shown in a pane removes that pane (layout shrinks; 1 left → Single). Settings/update/
  install tabs never enter a pane; activating one shows it full width and the split comes back on the next
  terminal tab activation.
- Per-tab rules switch from "active" to "visible": bell suppression, notification `Sighting.active` and
  `take_seen` (a visible pane counts as looked at), the modal input hold (all visible panes).
- Persistence: `AppConfig.split: Option<SplitState { layout, panes: Vec<Option<usize> /*index into the persisted
  open_tabs*/>, focused: usize, ratios: Vec<f32> }>` and the same in `FolderTabs` (`serde(default)`); restored
  after tab restore; dangling indices dropped.

### omp-deck — agents dashboard (replaces the right-hand Agent Hub panel)
- Ctrl+Shift+A (no longer needs an active session tab), status-bar Agents chip (opens with the active session's
  card expanded), palette, ⋯ menu: toggle a full view over the terminal area (panes not drawn while it is open;
  Esc / Ctrl+Shift+A closes). Changes panel hidden while it is shown.
- Cards = open session tabs + sessions held by a live backend session without a tab (`RunningMonitor`), driven
  by `FleetWatcher` only while the dashboard is open. Card: title, project (`~`-abbreviated, worktree branch),
  status (open tab: `TabStatus`; no tab: `Activity::from_title` of `Mux::pane_titles`, else "Running"),
  model + thinking, context meter % (window from `ModelsCache`; live ctl context for the active tab), cost,
  ↑in ↓out tokens, changed files (staged/unstaged/untracked from `GitInfo`), last reply snippet (3 lines),
  subagents summary (running/total) expandable into the existing subagent card rows (tree/flat). Responsive grid;
  search (title, project, id prefix, subagent id/task) and status filter (All / Needs attention / Busy / Idle);
  order: attention, busy, then most recent activity.
- Click card → focus/open the session (existing `open_session`/`activate`, into the focused pane) and close the
  dashboard. Click a subagent → transcript popup (existing). Kill/Revive/Chat stay available when that session's
  tab is the active one with live control (activate it first if it is open); for a session without a tab the
  popup is read-only with "Open session for live control".
- The old right-panel hub UI is removed (dead code deleted); its subagent card renderer and view model are reused.
- Subagent order (tree mode, `agent_model::visible`): at each sibling level the subtrees holding a running agent
  come first; snapshot order (newest sibling first) is kept inside both groups. Flat mode: running first.
- **Deleting subagents** (user-approved: stop + remove files, irreversible): per card "Clean up" (every non-advisor
  subagent that is not running and has no running descendant; `keep_running: true`), "Select" mode with checkboxes
  (Shift range, select all) + "Delete…", and a per-row hover trash / context-menu "Delete agent…"
  (`keep_running: false`). Danger confirm bound to (tab uid, ctl key, session path), revalidated on confirm. Only
  for cards of a session tab with live control — any tab, not just the active one (`Mutation::Ctl` with that tab's
  own target and session file as `root`). Sends `CtlCommand::DeleteAgents { root, agents: Vec<DeleteTarget { id,
  transcript }>, keep_running }` with the top-most targets (a parent covers its nested agents); reply `value` =
  `DeleteOutcome { deleted, skipped: [{id, reason}] }`. Extension (`delete_agents`): root check; target validated
  (transcript inside the root's artifact dir, stem = id, advisors refused); `keep_running` skips a target when it or a
  nested agent runs in omp; otherwise nested-first abort (running) + `lifecycle.release` (unregisters), then removes
  `<id>.jsonl`, `.jsonl.tombstone`, `.md`, `.patch`, `.nested-*.patch` and the `<id>/` dir (symlinks unlinked, never
  followed). Sessions started before this release answer `unknown cmd` → "restart with live control".

### omp-deck — review comments (Changes panel)
- Diff rows become clickable: hover shows a "+" in the gutter; click opens an inline multi-line comment editor
  under the row; Shift+click extends to a line range in the same file and side. Comments: `{ path (repo-relative),
  side (new for added/context, old for deleted), lines start..=end, quoted lines (≤ 12, "…" beyond), body }`, kept
  in memory per repo root (not persisted), survive refreshes, listed in a "Review (N)" section with edit/delete
  and inline markers on matching rows. A general comment (no line) is allowed.
- Prompt text: a short header, then numbered items `path:start[-end]` + quoted lines (`> `) + body, paths relative
  to the repository root (header says so). Cap 32 KiB → refuse with a clear message.
- `inject::Payload::Text { text, submit: bool }`: text keeps `\n`/`\t`, strips every other C0/C1 control (incl.
  ESC) and is written with `Terminal::paste_bytes` (refused when `None`). `submit=false` (**Insert into omp**):
  Requires::Any except exited, no draft confirm, no clear, no Esc/Enter — pasted at omp's cursor. `submit=true`
  (**Send**): Requires::Idle, existing draft confirm + Ctrl+C clear, paste, Esc, Enter; abort rules as Slash.
  Target = the panel's tab uid, re-resolved at click time. Success clears the review (toast); refusal keeps it.

### Wave 15 as built (supersedes the sketch above where they differ)
- deck-core: `SplitLayout { Single, Columns2, Rows2, Columns3, Grid4 }` + `SplitState` on `AppConfig.split` and
  `FolderTabs.split`. `Mux::pane_titles`: tmux `list-panes -a` with the title as the last field (tmux/alacritty
  strip tabs from titles); host queries daemons concurrently. `fleet`: `FleetSnapshot { sessions:
  Vec<Arc<FleetSession>> }` (an unchanged session is the same `Arc` across snapshots), `FleetSession.agents:
  Arc<Vec<AgentSummary>>`; git runs on its own thread (a slow git never delays session updates) with a cancel flag
  set by `set_targets`/`Drop`; snapshots are built only on a visible change; a session appears after its first read.
- deck-term: salted views take their id from `make_persistent_id(("deck_term::TerminalView", hash))`; salts must be
  unique within the parent scope. `paste_bytes` returns `Some(vec![])` for empty text; the widget's own paste paths
  share the same encoder selection.
- Split view: panes hold tab uids (no index shifting); a split without a spare tab leaves an empty pane that the next
  opened session fills; focus never moves to an empty or reserved pane (clicking one releases egui focus).
  Launches into a pane carry a reservation ticket (`PaneClaim`, keyed by session path / mux name) so they fill
  exactly their pane; a full grid replaces the least recently focused non-reserved pane. Closing a tab also drops
  empty panes. Ctrl+Alt+Arrow verified unbound in omp (`pi-natives/src/keys.rs` exact modifier match; omp binds only
  `alt+arrow` and `ctrl+alt+]`); desktops may still grab it.
- Dashboard: `dashboard.rs` + `dashboard_model.rs`, glue in `app/agents.rs`; `agent_hub.rs` is now only the
  embeddable subagent rows. Tab-less sessions map to files via the backend snapshot or their canonical `omp-<id>`
  name. Rebuilds are driven by an allocation-free signature (age bucket, scan generation, running/fleet `Arc`
  pointers, models generation, live context, per-tab facts). Bells are cleared only when a terminal is drawn.
  Entry points: Ctrl+Shift+A, status-bar Agents chip (expands the active card), palette, title-bar app menu.
- Review comments: `review.rs` (model + prompt builder), injector `Payload::Text` gets its bytes at write time via
  `Env::paste` (the injector stays pure; `None` → refused, `Poll::no_paste`); completions reported in
  `Poll::completed`; pending hand-offs tracked per tab uid. Editor: Ctrl+Enter saves, Esc cancels; while it takes
  input it cancels `focus_pending`. The Review section shows for every ready repository (also a clean tree); the
  file list is sized to its rows (≤ 45 %), the file/diff divider is fixed.

## Wave 16: theme gallery (16 dark styles, Blueprint default)

Design + decisions: `docs/notes/wave16.md`; exact values: `docs/notes/theme-mockups.html`.

### deck-core (`config.rs`)

```rust
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum UiStyle {
    Neutral, Neon,
    ZincContrast, LayeredDepth, TealSignal, SlateInk, MonoWire, GraphiteIslands,
    Aurora, ObsidianGlass, #[default] Blueprint, Ember, IndigoNight, Phosphor,
    NeoBrutal, RoseNoir, Spotlight, TwoToneFrame,
}
impl UiStyle {
    /// Gallery / palette order: Blueprint first, then Neutral, Neon, then mockups 1–16 minus Blueprint.
    pub const ALL: [UiStyle; 18];
    pub fn label(self) -> &'static str;   // "Blueprint", "Zinc Contrast", "Rosé Noir", …
    pub fn key(self) -> &'static str;     // "blueprint", "zinc_contrast", … (palette ids `style.<key>`)
    pub fn dark_only(self) -> bool;       // every style except Neutral and Neon
}
pub const STYLE_REV: u32 = 1;
pub struct AppConfig { …, pub style_rev: u32 /* default STYLE_REV */, … }
impl AppConfig {
    /// Effective dark mode: `theme == Dark || style.dark_only()`.
    pub fn dark(&self) -> bool;
}
```

Serde names are the variant names (`"Blueprint"`, `"RoseNoir"`, …). `parse_config` migration: when the JSON has
no `style_rev`, a `style` of `"Neutral"` or absent becomes `"Blueprint"` unless `theme` is `"Light"`; then
`style_rev` = `STYLE_REV`. Unknown style strings keep failing the parse as today (no silent fallback beyond the
existing behavior).

### deck-term (`theme.rs`, re-exported from the crate root)

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermColors { pub foreground: [u8; 3], pub background: [u8; 3], pub cursor: [u8; 3], pub selection_bg: [u8; 3] }
pub enum TermTheme { Dark, Light, NeutralDark, NeutralLight, Custom(TermColors) }
```

`Palette::for_theme(Custom(c))` = those four colors + Neutral dark's 16 ANSI colors. Everything that already takes
a `TermTheme` (spawn options, `set_theme`, host color push, OSC 10/11/4 answers) works unchanged with `Custom`.

### omp-deck

- `theme::apply(ctx, style, density, dark)` builds per-style palettes + a per-style structural look; `dark` is
  `AppConfig::dark()`. `theme::neutral()` is replaced by `theme::flat()` (true for every style but Neon).
- `term_theme(theme, style)`: Neutral/Neon unchanged; new styles → `TermTheme::Custom` (canvas bg, text, text_strong,
  mix(bg, accent, 0.35)).
- Settings → Appearance: Style gallery (18 tiles); Light disabled with "<Style> is dark-only" for dark-only styles;
  same gating in the title-bar menu and the command palette (`theme.light`). Palette: `style.<key>` per style
  (replaces `style.neutral` / `style.neon`).

### Wave 16 as built

- deck-core: as specified. Extra migration rule: a legacy file with `theme: "Light"` and no `style` gets
  `style: "Neutral"` written explicitly (otherwise serde's new default Blueprint, dark-only, would silently turn a
  light-mode user dark).
- deck-term: as specified; the NeutralDark ANSI table is one private `NEUTRAL_DARK_ANSI` shared by `NeutralDark`
  and `Custom`.
- omp-deck: `theme.rs` keeps the egui style build + shared helpers; new submodules `theme/palettes.rs` (one palette
  per style), `theme/look.rs` (`Look`: per-style structure knobs: regions, card frame, hover/active effects,
  canvas, tabs, selection, accordion kind/chevron/rail/segment bar, fonts), `theme/skin.rs` (window regions,
  canvas decorations with cached meshes, card/tab/row painters) and `theme/acc.rs` (accordion geometry +
  painting). Accessors: `theme::style()`, `look()`, `look_of(style)`, `palette(style, dark)`, `is_gallery()`
  (one of the 16 new styles), `flat()`, `label_font(size)` (mono for Blueprint labels), `ui_rad(base)`.
- Central panels go through `skin::central()` (all 5 call sites: terminal, split, dashboard, Settings, empty
  state) so region decorations paint everywhere; it turns egui's scroll fade off only inside gallery styles'
  filled central panel (Neutral/Neon unchanged, pixel-identical to v0.10.1). Cached meshes are keyed per style.
- Known differences from the mockups: Graphite Islands' title bar is flush (not inset into the backdrop frame);
  egui has one weight per font, so Neo-Brutal's heavy titles are approximated; glows are mesh gradients, not CSS
  blur.

## Wave 17: sharpshooter project memory in project sync

Facts: `docs/notes/sharpshooter-memory.md` (layout, bank id = Wyhash/base36, XDG rule, consolidation lock). A third
project-sync part next to `.omp` and Sessions; the config backup is unchanged. **User-approved store exception**:
restore writes the three memory files directly into omp's memories dir (no omp command can import memory).

### deck_core::sharpshooter (new module, no GUI deps)

```rust
pub const MEMORY_FILES: [&str; 3] = ["architecture.md", "product.md", "style.md"];
/// Zig std.hash.Wyhash, seed 0 (= Bun.hash). Pinned by vectors generated with bun.
pub fn wyhash(bytes: &[u8]) -> u64;
/// omp's `sharpshooterBankId(cwd)`: lexical path.resolve of `project`, sanitize/limit, `<name>-<base36 hash>`.
/// Hashes the platform path string (UTF-8; non-UTF-8 → lossy). `project` is absolute.
pub fn bank_id(project: &Path) -> String;
/// `<memories dir>/sharpshooter` for the agent dir that holds `root` (XDG state rule from the facts).
pub fn root_dir(root: &SessionsRoot) -> PathBuf;
pub fn bank_dir(root: &SessionsRoot, project: &Path) -> PathBuf;   // root_dir / bank_id
/// omp's consolidation lock for a bank (`<bank>/consolidate.lock`; Linux abstract socket, Windows Global mutex,
/// other Unix flock). Retries every 100 ms up to `wait`; `Ok(None)` = still held by omp. Released on drop.
pub fn lock_bank(bank: &Path, wait: Duration) -> io::Result<Option<BankLock>>;
pub struct BankLock { /* platform handle */ }
```

### deck_core::config
- `SyncRow` gains `#[serde(default)] pub memory: bool` (new rows: off, per Wave 11).

### deck_core::backup::project
- `Parts` gains `#[serde(default)] pub memory: bool`; `any()` includes it.
- `pub enum MemoryBank { Missing, Present { files: u64, bytes: u64 } }` (Missing = bank dir absent or all three
  files missing/empty/non-regular). `ProjectSizes` gains `pub memory: MemoryBank` and `pub memory_dir: PathBuf`
  (the bank path, for tooltips).
- Snapshot: when `parts.memory`, the non-empty regular files among `MEMORY_FILES` in `bank_dir(root, project)`
  (symlinks never followed: a symlinked bank dir or file → `skipped` entry `memory/<file>: <reason>`). Members
  `memory/<file>`; manifest `memory: Option<MemoryManifest { files: Vec<ManifestFile> }>` (`#[serde(default)]`,
  old backups = None). Fingerprint: the memory flag and memory files are hashed **only when `parts.memory`**, so
  fingerprints of rows without memory are unchanged. Selected parts with nothing present → `NothingToBackUp` as
  today. appProperties `mem` = memory bytes; `ProjectBackup.memory_bytes: Option<u64>`.
- Prepare: archive validation accepts the `memory/` prefix (only the three names); `parts.memory` without a memory
  part in the backup → `InvalidBackup`. Plan gains `memory_dir: PathBuf` (bank of `target`), `memory_exists: bool`
  (bank has any non-empty memory file), `memory_overwritten: Vec<String>`, `memory_added: Vec<String>` (file names),
  `memory_skipped: Vec<String>` (symlinked bank dir/file, `<name>: <reason>`).
- Apply (order: `.omp`, memory, sessions): `Stage::RestoringMemory` (items = files). Take `lock_bank(memory_dir,
  10 s)`; still held → memory not written, `report.memory_error = Some("omp is updating this folder's memory right
  now; try again in a moment")`, other parts continue. Else create the bank dir (parents too), safety-copy each
  overwritten file into the same project safety dir under `memory/<name>`, write atomically (temp in the bank dir
  + rename), never through symlinks (re-checked), never delete, never touch `state.json`/`queue/`. Report gains
  `memory_written: usize`, `memory_overwritten: usize`, `memory_skipped: Vec<String>`, `memory_error: Option<String>`.
- Backups containing `memory/` members are not restorable by older OmpDeck builds (their member check rejects the
  prefix); backups without the part stay readable by them.

### omp-deck
- Sync page row: third switch **Memory** + `N files · size` (tooltip: bank path); disabled with "No omp memory for
  this folder yet" when `MemoryBank::Missing`. Sidebar backup dialog: same third switch. Auto pass / "nothing
  selected" logic uses `Parts::any()`.
- Restore dialog: **Memory** checkbox when the backup has it (`memory_bytes.is_some()`). Confirm step: when
  `memory_exists && !memory_overwritten.is_empty()` a danger warning "This folder already has omp memory: N files
  will be overwritten (copies saved first)" listing the names; else "N memory files will be added". Skipped entries
  listed like `.omp`'s.
- Result toast/summary includes memory written/overwritten, skipped, and `memory_error`. Manage-cloud-backups and
  restore version rows show the memory part/size where parts are shown.

### Wave 17 as built

- `deck_core::platform::{NamedLock, try_named_lock}` hold the OS lock (Linux abstract socket, Windows `Global\`
  mutex, other Unix flock, which also creates the bank folder). Lock interop proven on Linux both ways against omp's
  installed `pi_natives` `FileLock.tryAcquire`.
- `resolve` on Windows strips `\\?\`/`\\?\UNC\` first, resolves drive-relative inputs with `std::path::absolute`,
  keeps drive-letter case; a UNC share root is `\\server\share\` with basename `share` (bun vectors under
  `cfg(windows)`). The XDG default-agent-dir comparison normalizes both sides.
- The memory restore waits for the lock in 100 ms zero-wait retries (10 s) and checks cancel between them; a cancel
  there yields `Ok(report { cancelled: true })`. A failure writing memory other than the lock is also routed to
  `memory_error` so `.omp`/sessions still finish. An empty existing file counts as "added" (no safety copy);
  identical non-empty content is listed as overwritten (mirrors `.omp`).
- Symlinks are checked from the bank dir down (bank, files); omp's own memories root may be a symlink (e.g. `~/.omp`
  on another disk) and is followed, as omp does.
- UI: `sync_view::part_cell` lays each switch/label/size cell out once (galleys reused) and wraps only between
  cells; the Projects row and the sidebar backup dialog share it.

## Wave 18: OmpDeck owns notifications (omp's silenced) + notification inbox

Facts (omp 18.12.6, `~/PersProject/oh-my-pi/packages`): all three omp notifications — turn complete
(`coding-agent/src/modes/controllers/event-controller.ts:2735`, `completion.notify`), ask "Waiting for input"
(`tools/ask.ts:589`, `ask.notify`), "Stopped with error" (`event-controller.ts:2710`, `error.notify`) — go through
`TERMINAL.sendNotification` (`tui/src/terminal-capabilities.ts:235`), whose first line returns when
`PI_NOTIFICATIONS` is `off|0|false`. Inside OmpDeck omp detects a generic terminal (`TERM_PROGRAM=tmux`, empty
`#{client_termtype}` → `trueColor`/`base`, `NotifyProtocol.Bell`), so today it writes BEL **and** on Linux runs
`notify-send --app-name omp` (`tui/src/desktop-notify.ts`). Suppression removes both; omp emits no other BEL.
The title run-state glyph (`!` = waiting on the user) is unaffected, so `TabStatus` inputs are unchanged.

### deck-core
- `mux::OMP_ENV` gains `("PI_NOTIFICATIONS", "off")` (always, independent of OmpDeck's own settings). It reaches
  tmux tabs via the generated `set-environment -g` (update `docs/notes/tmux.conf` text + `tests/tmux.rs`), host and
  direct tabs via `terminal_env()`. Sessions already running keep omp's notifications until restarted.
- `NotifyConfig`: field `enabled` renamed `desktop` (`#[serde(alias = "enabled")]`; old configs load unchanged);
  meaning narrows to "desktop pop-ups". Events `turn_finished`/`attention`/`exited` and `only_when_unfocused` keep
  names. Defaults unchanged (all `true`).
- New `status::last_turn_outcome(path: &Path) -> TurnOutcome { Completed, Error(Option<String>), Aborted, Unknown }`:
  bounded tail read (≤ 256 KiB from EOF, truncated last line tolerated) of the session jsonl; the last
  `"type":"message"` with `role:"assistant"` decides (`stopReason` `error` → `Error(errorMessage ≤ 200 chars)`,
  `aborted` → `Aborted`, anything else → `Completed`; none found → `Unknown`). Unit-tested with fixtures.

### omp-deck
- **Event routing** (`notify/tracker.rs` stays the single state machine; ≥ 3 s busy rule unchanged):
  - Per-event toggles gate both the inbox and desktop pop-ups.
  - Inbox: an event is recorded when the tab is not being viewed (`!(window focused && tab visible in a pane)`).
  - Desktop pop-up: additionally needs `desktop` on and, if `only_when_unfocused`, an unfocused window (today's rule).
  - Turn finished is classified off the UI thread via `last_turn_outcome(<tab's current session file>)` before it is
    shown: `Error` → title "Stopped with error" (+ message line), `Aborted` → dropped entirely (matches omp),
    `Completed`/`Unknown`/no session file → "Finished its turn". Classification must not delay the event more than
    ~1 s (omp appends the assistant message before the title flips idle; retry once after 300 ms if the tail's
    last assistant predates the busy start, then fall back to "Finished its turn").
- **Bell marker parity**: when a turn-finished (or error) event is recorded for a tab not being viewed, set that tab's
  `bell` flag (the same flag a terminal BEL sets; existing clearing on view stays). Real terminal BELs keep working.
- **Inbox** (`notify/inbox.rs` model + `notify_panel.rs` view): one entry per tab (newest event replaces the tab's
  entry and moves it to the top), fields: tab uid, event kind (finished / error / attention / exited{code}), title
  (tab label), project (cwd basename), body, time. Entry removed when the user views that tab (same moment the
  desktop notification is withdrawn), when the tab closes, by its own ✕, or by "Clear all". Not persisted.
  Click on an entry (or on its desktop pop-up) → activate the tab (focus its pane when it is in a split), raise the
  window, remove the entry.
- **Bell button**: lucide bell icon in the title bar's right cluster immediately left of the Settings gear (both the
  integrated title bar and the native-title-bar tab row), tooltip "Notifications". Badge with the entry count (1–9,
  then "9+"), hidden at 0; badge uses the style's warn color when any entry is attention/error, else accent; follows
  the active style (Wave 16) like the update badge. Click toggles a popover (≈ 360 px wide, max ≈ 60 % window height,
  scrolls): header "Notifications" + "Clear all", rows with kind icon/color, bold tab title, project · relative age,
  body, hover outline per the hover rule, ✕ on hover; empty state "You're all caught up". Esc / click outside closes.
  Palette command "Notifications: Open panel" (no new keyboard shortcut).
- **Settings card** (`notify_view.rs`): sections "Notify me about" (A turn finished — "…or stopped with an error",
  Needs attention, Session ended) and "Desktop pop-ups" (toggle; Only when OmpDeck is not focused; Test). Card note:
  "omp's own notifications are turned off inside OmpDeck; these settings decide everything." Palette notify commands
  renamed to match (`notify.toggle` → "Desktop pop-ups: Turn on/off").

### Acceptance
- Real omp in a tmux tab, a host tab and a direct tab: `cat /proc/<omp pid>/environ` shows `PI_NOTIFICATIONS=off`;
  a completed turn produces no BEL byte on the PTY and no `notify-send` child (proc watch), while OmpDeck still
  records the event, sets the bell dot on a background tab, and (unfocused) shows its pop-up.
- Inbox: two background tabs finishing → badge 2; viewing one → 1; Clear all → hidden; attention entry → warn badge.
- Old config with `"enabled": false` loads as `desktop: false` and saves as `desktop`.

### Wave 18 as built
- `status::last_turn(&Path) -> LastTurn { outcome, assistant_at }`; `assistant_at` is the reply's **finish** time
  (`message.completedAt`, else the entry's ISO `timestamp`, else `message.timestamp` — omp stamps the latter at
  request start, so it must not be compared with the busy start). Tail window keeps a line starting exactly at the
  cut; `agents::tail::from_epoch_ms` rejects non-finite/negative/after-year-9999 values.
- omp-deck: `notify::tracker::Ticket { uid, generation, session }` — a classifier result is applied only while the
  tab's transition generation and session path are unchanged (a later Attention/Exited/next turn wins).
  `classify::predates` allows 2 s slack against the busy start. `notify::inbox`, `notify_panel` (row galleys cached
  in egui temp data, viewport-only layout), `NotifyAction::Desktop`, `BarAction::Inbox`.
- Verified with real omp in tmux, host and direct tabs: `PI_NOTIFICATIONS=off` in omp's environ, 0 BEL outside OSC
  terminators, no `notify-send`/`gdbus` exec; without the variable omp emits both (control run). D-Bus `Notify`
  gating checked on a private session bus.
- **Withdrawal parity** (follow-up): every inbox removal withdraws the matching system notification — view, row
  click, tab close (already) **and** ✕ (`PanelAction::Dismiss`) and **Clear all** (withdraw every tab's notification).
  Windows: toasts are built with WinRT directly (`windows` 0.62, features `UI_Notifications`, `Data_Xml_Dom`,
  `Foundation`; `tauri-winrt-notification` removed): `ToastNotification` with `Tag = "tab-<uid>"` (test toast
  `"test"`) and `Group = "omp-deck"`, shown via `CreateToastNotifierWithId(app_id)` (same app-id rule as before), so a
  newer toast for a tab replaces the older one; withdraw = `ToastNotificationManager::History()
  .RemoveGroupedTagWithId(tag, "omp-deck", app_id)`, Clear all = `RemoveGroupWithId("omp-deck", app_id)`.
  Activated/Dismissed handlers keep today's signals (click → `Signal::Clicked`, dismiss → `Signal::Gone`).

## Wave 19: session manager hub (inventory, sizes, bulk delete / copy / move)

Facts (omp 18.12.6, `~/PersProject/oh-my-pi/packages`; real store measured 2026-10-24):
- `deleteSessionWithArtifacts` (`coding-agent/src/session/session-storage.ts:1057-1093`) removes the `.jsonl`, the
  same-stem sibling dir and `<stem>.jsonl.*.bak`. Blobs (`~/.omp/agent/blobs`, content-addressed, shared) are only
  reclaimed by `omp gc --blobs`. So "space freed by delete" = jsonl + sibling dir + `.bak` files.
- Usage/cost live inline on each assistant `message` entry (`message.usage {input,output,cacheRead,cacheWrite,
  totalTokens}`, `message.cost.total` — may be absent; `message.model`, `message.provider`); calls outside the
  transcript are `model_usage` entries with the same `usage`/`model` fields. Header (`type:"session"`) carries
  `id, timestamp, cwd, parentSession? (abs path of the parent jsonl), previousSessionFiles?`. Subagent transcripts
  are `<stem>/**/<AgentId>.jsonl` (same entry format, `parentSession` → the main file).
- `~/.omp/stats.db` has per-file rows but is only synced while `omp stats`/`/usage` run (stale rows for deleted
  files observed) → **not used**; OmpDeck parses the jsonl itself.
- Store here: ~114 top-level sessions, ~12.7 k files / 3.2 GiB under the sessions root; a metadata-only walk of
  everything takes ~0.4 s warm. Main jsonl total ~0.8 GB, subagent transcripts ~1.4 GB (largest single file 196 MiB).
- omp has no session-listing CLI; `omp session` = pack | unpack | moved.

### deck-core (new module `deck_core::inventory`; `sessions.rs` scanner unchanged for the sidebar)
- `pub fn scan(root: &SessionsRoot) -> Vec<InventoryEntry>`: every top-level `<root>/<dir>/*.jsonl` that has a
  session header — **including the prompt-less stubs the sidebar hides** — metadata + bounded header reads (reuse
  the sessions parser rules: 16 KiB header window, ≤ 2 MiB for the first prompt) plus a metadata-only recursive walk
  of the sibling dir (no symlink following, depth ≤ 16). Never lists subagent transcripts as sessions.
  ```rust
  pub struct InventoryEntry {
      pub id: String, pub path: PathBuf, pub cwd: PathBuf,          // header cwd
      pub title: Option<String>, pub first_prompt: Option<String>,
      pub created: Option<SystemTime>,                               // header timestamp
      pub modified: SystemTime,                                      // jsonl mtime
      pub jsonl_bytes: u64,
      pub artifact_bytes: u64, pub artifact_files: u32,              // sibling dir (recursive) + .bak files
      pub subagents: u32,                                            // *.jsonl transcripts in the sibling dir (no .bak)
      pub parent: Option<PathBuf>,                                   // header parentSession
      pub cwd_exists: bool,
  }
  impl InventoryEntry { pub fn total_bytes(&self) -> u64; pub fn is_stub(&self) -> bool /* no title, no prompt */; }
  ```
- `pub struct SessionStats { user_messages: u32, assistant_turns: u32, input_tokens: u64, output_tokens: u64,
  cache_read_tokens: u64, cache_write_tokens: u64, cost: f64, subagent_cost: f64, models: Vec<String> /* by use count
  desc */, compactions: u32, last_activity: Option<SystemTime> /* last entry timestamp */, last_outcome: TurnOutcome }`
  (all `pub`; `TurnOutcome` = `status::TurnOutcome`). Main-file numbers come from the main jsonl only; `subagent_cost`
  sums `cost.total` over the sibling dir's transcripts.
- `pub struct StatsCache` (`new()`, `get(&self, path) -> Option<&SessionStats>`, `compute(&mut self, entry:
  &InventoryEntry) -> io::Result<SessionStats>`): keyed by file (path, len, mtime) for the main file and each
  transcript; an appended file (same path, larger len, same prefix) is parsed **incrementally from the cached offset**;
  truncated last line tolerated; parse cost proportional to bytes (prefilter lines by type before full JSON decode;
  never deserialize message content). In-memory only (no disk cache). Blocking; callers run it on a worker.
- `Omp::delete_sessions(&self, files: &[PathBuf], on_result: impl FnMut(&Path, Result<(), DeleteError>))`: **one**
  headless omp process for the whole batch. `ompdeck-del.ts` gains batch mode: `OMPDECK_DEL_TARGETS=<file with one
  abs path per line>` (the single `OMPDECK_DEL_TARGET` mode is removed), one NDJSON result line per target
  `{"target":…,"ok":true,"id":…}` / `{"target":…,"ok":false,"error":"live"|"no session header"|msg}`, each target under
  its own lease. Targets answering `live` are retried in a fresh batch up to 5 rounds ~250 ms apart (the retry moves
  from the app into deck-core). Timeout scales with the batch (20 s + 2 s per target). Results are reported per target
  as they complete. `delete_session` is removed; the sidebar's single delete calls `delete_sessions` with one file.
- `Omp::copy_session(&self, src: &Path, dest_cwd: &Path) -> Result<PathBuf, OmpError>`: headless whole-session copy
  with the same semantics as the tab Copy (`omp --fork <src> --cwd <dest>`: fresh id, `parentSession` = src, artifacts
  copied, src untouched) via a headless omp (`--mode rpc` + stdin EOF, like `fork_at`); returns the new file. Fact-check
  the route with real omp and record it in `docs/notes/` facts of the result.
- `Omp::move_session` unchanged.

### omp-deck (`sessions_view.rs` rendering + `app/session_manager.rs` glue)
- **Hub**: large modal window like Usage (scrim, resizable `egui::Window`, palette frame, Esc closes when no popup is
  open). Opened by **Ctrl+Shift+S**, ⋯ app menu "Session manager…", palette "View: Session manager", a sidebar header
  icon button, and project context menu "Manage sessions…" (opens scoped to that project). Registered in the `ui()`
  focus block so the terminal does not take keys while it is open.
- **Left pane — projects**: "All projects" + one row per project cwd (display = `~`-abbreviated, worktrees by their
  branch label like the sidebar): session count + total size, sorted by size desc; "folder missing" marker when
  `!cwd_exists`. Selecting a row scopes the table.
- **Table** (hand-rolled rows; visible borders, hover pops the outline, theme palette): checkbox, title (fallback
  first prompt, else `(empty)` stub badge), project (when All), size (total; tooltip jsonl / artifacts / files),
  messages (user prompts · assistant turns), tokens (in/out), cost (main + subagents), model (most used), subagents,
  created, last activity (relative), status badges: Running, Open in tab, Busy, Error/Aborted last turn, Fork of …,
  Folder missing, Stub. Sort by clicking any column header (default: last activity desc). Stats columns fill in
  progressively from a background worker (spinner/“…” until computed); the table never blocks.
- **Filters**: text (title, prompt, cwd, id prefix; case-insensitive) + quick chips that combine: "Older than"
  (7/30/90 days, by last activity), "Larger than" (10/100 MB), "Empty stubs", "Folder missing", "Not running".
  Header shows totals for the scope: N sessions · size, and the selection: N selected · frees X.
- **Selection**: checkbox per row, Shift+click range, header checkbox = all visible, Esc-safe; selection drops paths
  that disappear after a refresh.
- **Detail pane** (row click): full title, id (copy), path (copy, show in file manager), cwd (open folder), created,
  last activity, size breakdown (jsonl / artifacts / files / subagents), tokens (in/out/cache r/w), cost split, models
  list, compactions, parent (click → select it) and forks of this session (sessions whose `parent` = this path), and
  buttons Open (tab; closes the hub), Copy to…, Move to…, Delete…, Stop process (running only).
- **Bulk actions** on the selection: **Delete…** (confirm: count, projects, total freed size, running count — running
  ones are stopped first, busy ones flagged as interrupted; then one `delete_sessions` batch on a worker with a
  per-row progress state; tabs for deleted sessions are closed without "remember", paths dropped from recently-closed
  / persisted tabs — the same cleanup the sidebar delete does), **Copy to…** / **Move to…** (destination = transfer
  targets list + "Choose folder…" `FolderDialog`; copy = sequential `copy_session` on one worker, no tabs opened; move
  = existing confirm text + stop-first + `retry_while_live(move_session)` per session sequentially, with tabs reopened
  on the new path like the single move), **Stop** (running ones; only those sessions' processes). Progress shows
  in the hub footer ("Deleting 3 / 12…"), results as toasts + per-row error text; the inventory refreshes after.
- The sidebar's single delete / copy / move keep their current UX but route through the same deck-core calls
  (`delete_sessions` with one file).
- Inventory scan runs on a worker when the hub opens and after every hub operation (plus a Refresh button); it is not
  polled while the hub is closed. StatsCache lives in the app for the process lifetime (re-open is instant for
  unchanged files).

### Wave 19 as built
- Facts verified with omp 18.12.6 (CoreW19): cost lives at `message.usage.cost.total` (stats read it first, fall back
  to `message.cost.total`). `parentSession` is **either** the parent's session id (`omp --fork` writes the id) **or**
  an absolute path (subagents, older forks); `inventory::scan` resolves an id to the parent's file when it is in the
  store (else `parent = None`) and keeps absolute paths as written. `model_usage` entries count into tokens/cost/models
  but not `assistant_turns`.
- `Omp::copy_session` = headless `omp --mode rpc --fork <abs src> --cwd <abs dest>` + `get_state` (`sessionFile`) +
  stdin EOF; fresh id, header cwd = dest, sibling dir copied, src untouched; the source path must be absolute.
  `fork_at` and `copy_session` share one private rpc helper (surfaces omp's stderr on an early exit / broken pipe).
- Extra API: `InventoryEntry::artifact_dir()`, `StatsCache::compute_many(entries, threads, cancel, on_done)` (slice
  order, `on_done` on the caller's thread), `StatsCache::prune(entries)`. `Omp::delete_session` removed.
- Real store (113 sessions, 2.6 GiB parsed, warm page cache): scan 35–340 ms; stats cold 4.3 s on 1 thread, 1.3–2.4 s
  on 4–8 threads; warm (cached) 25–90 ms.
- omp-deck: pure model `sessions_model.rs` (filters, chips, sort, Shift-range, pruning, badges), view
  `sessions_view.rs`, glue `app/session_manager.rs`; `transfer::{Subject, FolderDialog::many, check_dest_dir}`;
  move split into `prepare_move` + `MovePrep::run` shared by sidebar and hub; app-side delete retry removed.

### Wave 19b: running sessions — RAM + kill (user follow-up)
User ask: "in the session manager, give an option to kill running sessions (tmux processes and how much ram they are
taking)".

deck-core:
- `platform::tree_memory(roots: &[u32]) -> Vec<Option<TreeMemory>>`, `pub struct TreeMemory { bytes: u64, processes:
  u32 }` (all `pub`): memory of each root's whole process tree (root + descendants). Linux: `/proc/<pid>/smaps_rollup`
  `Pss:` (proportional, so shared pages are not double counted), falling back to `VmRSS` from `/proc/<pid>/status`
  when unreadable; one `/proc` pass for all roots (build the ppid map once). Windows: Toolhelp32 snapshot for the tree,
  `GetProcessMemoryInfo` → `PrivateUsage` (fallback `WorkingSetSize`). Vanished processes skipped; root gone → `None`.
  Unit-test the tree aggregation with an injected process table (pure function), plus one Linux test that spawns a
  child tree and sees `processes ≥ 2` and `bytes > 0`.
- `Mux::running(&self, root: &Path) -> Vec<RunningSession>` (blocking, ≤ ~200 ms typical; called on a worker):
  ```rust
  pub struct RunningSession {
      pub name: String,                 // mux session name (what Mux::kill takes)
      pub backend: BackendKind,         // Tmux | Host (existing enum if there is one, else new)
      pub files: Vec<PathBuf>,          // same mapping as session_files
      pub title: Option<String>,        // pane title (as pane_titles)
      pub cwd: Option<PathBuf>,         // pane current path / host cwd
      pub started: Option<SystemTime>,  // tmux session_created / host child_started_unix_ms
      pub pid: Option<u32>,             // pane pid / host child pid
      pub memory: Option<TreeMemory>,   // tmux: pane process tree; host: daemon tree (daemon + child + descendants)
  }
  ```
  plus `Tmux::server_memory(&self) -> Option<TreeMemory>` (the server process alone, `#{pid}`), exposed through
  `Mux::server_memory()` (`None` for Host). One tmux `list-panes -a` call for all panes; one `/proc` pass.
- Kill uses the existing `Mux::kill` (tmux detaches clients first — the tmux segfault rule stays).

omp-deck (hub):
- Hub gets a top-level switch **Sessions | Running** (Running label shows `N · <total RAM>`). The Running view lists
  every live session of every polled backend — including ones not mapped to a session file (e.g. a new session before
  its first message, an omp that `/resume`d elsewhere) — columns: checkbox, title (session title via file → inventory,
  else pane title, else mux name), project, backend, **RAM** (tree total, tooltip: processes count, pid), uptime,
  badges (Open in tab, Busy, Attention). Sort by RAM desc default; any column sortable. Footer: total RAM of the
  listed sessions + tmux server line ("tmux server: X") when tmux is in use.
- Polled on a worker every 2 s **only while the Running view is visible**.
- **Kill…** on the selection (and per-row button): confirm with count, RAM to be freed, and warnings for busy ones
  ("will be interrupted") and ones open in tabs (those tabs show `[process exited: …]`, same as the existing "Stop
  session process"). Kills **only the selected sessions** via the same path the existing stop action uses; other tabs'
  processes untouched. Results toast; list refreshes immediately.
- Sessions table: a **RAM** column (blank for not-running) and a "Running" filter chip; the detail pane shows RAM and
  a "Kill process" button for running sessions (the existing Stop wording becomes "Kill process" in the hub).

### Wave 19b as built + fix loop
- deck-core reuses `mux::MuxKind { Tmux, Host }` (no `BackendKind`); `platform::process_memory(pid)` for the tmux
  server; `Tmux::running` = one `list-panes -a`; tmux memory/files cover all panes of a session.
- Review fixes: `Omp::delete_sessions(&[DeleteTarget { path, id }], …)` — the extension leases the **expected id** and
  re-reads the header under the lease; mismatch/missing → `DeleteError::Changed` (never retried); a `.jsonl` without
  a readable header also reports `Changed`. Inventory and `sessions::Scanner`/`find_fork` skip symlinked project dirs
  and symlinked `.jsonl` files. rpc helper shutdown is bounded (5 s, then kill + reap) on every path. StatsCache
  append check = SipHash over the whole parsed prefix after the title line (+ first-line length).
- `copy_session`: when omp fails after writing the fork (e.g. "Could not restore model …" without credentials) the
  fork is found via `sessions::find_copy(root, parents, dest_cwd, since)` and returned as success; omp error text is
  trimmed to its `error:` line everywhere (full stderr logged).
- UI: selection/stats/errors survive a rescan only when path **and** id match; cell galleys cached (`paint_cache.rs`);
  hub releases terminal focus on open; Project column = folder name + elided parent; short badges (`Fork`,
  `No folder`, `In tab`) with full tooltips; Subs column dropped (count in the Msgs tooltip); detail buttons pinned;
  copy toast reports skipped sessions already in the destination. Sessions view also polls running/RAM every 5 s
  while a session runs (hub open only).
- Known, unchanged: an omp started outside OmpDeck that has not written yet holds no lease, so it is neither shown as
  running nor protected from delete (omp's own lease behaviour). Sizes use binary units labelled KB/MB (app-wide).
- Column widths: `col_alloc::allocate` (pure) sizes fixed columns to their widest cached cell, title gets the rest (min 160), drop order Created → Model → idle RAM → empty Status → …; Size and Cost never dropped. Model shown compact (`compact_model`, full name in tooltip).
- **Hidden-window fix** (post-0.14.0): notification observation no longer depends on painting. `App::logic` (eframe 0.37,
  runs on every tick incl. the logic-only ticks while the window is minimized or on another desktop) polls all terminal
  tabs (`poll_tabs`) and runs `drive_notifications`; `App::ui` does neither. Before: a turn that ended while the window was
  hidden was first seen on return with the window focused and the tab shown, so `tracker::wanted` dropped (and consumed) it.
  The focused-and-shown gate itself is unchanged (by design: no inbox entry or pop-up for a tab the user is looking at).

## Wave 20: bell while viewing + settings subpages

### Bell even when the tab is in view (setting, default on)
- deck-core `NotifyConfig` gains `while_viewing: bool` (default `true`; absent in old configs ⇒ `true`; serialized).
  Meaning: the in-app inbox (bell) also records events of a tab the user is looking at (window focused **and** tab
  shown in a pane). Per-event toggles still gate everything. The tab's bell dot is never set for a tab in view. A desktop
  pop-up for it follows the normal rule `desktop_wanted(cfg, focused)`: default (`only_when_unfocused` on) none; with
  "Only when OmpDeck is not focused" off it pops up too and is held until its inbox entry goes (look away and back, next
  turn, dismiss, Clear all).
- `notify::tracker::wanted(cfg, event, window_focused, visible) = toggle && (cfg.while_viewing || !(window_focused &&
  visible))`. `app/notifications.rs`: `record_notification` learns whether the tab is being looked at (`looking =
  focused && visible`): `looking` ⇒ inbox entry only (no `t.bell`, no `notifier.show`); not looking ⇒ as today. The
  classifier's "only if the user still is not looking" check becomes `!cfg.while_viewing && looking`.
- Inbox lifetime of an entry recorded while looking (`Entry.armed = false`; entries recorded while not looking are
  `armed = true`, today's behaviour): it stays while the user keeps looking; each frame `Inbox::sync_viewing(visible,
  focused)` sets `armed = true` for entries whose tab is not looked at, and removes entries that are looked at **and**
  armed (i.e. the user looked away and came back) and withdraws their desktop notification as today.
  `Inbox::turn_started(tab)` removes the tab's entry when it is not armed (the next turn began, the entry is stale);
  call it when a tab's status becomes Busy. Manual ✕ / click / Clear all / tab close work as before.
  Unit tests: record-while-looking survives `sync_viewing(looking)`, is removed after a look-away + look-back, and by
  `turn_started`; armed entries behave exactly as before.
- Settings → OmpDeck → Notifications: new section caption "Bell" with toggle **"Also when I'm looking at the tab"**,
  sub "Adds the bell entry even for the tab in view in a focused window. It stays until you look away and back, the
  next turn starts, or you dismiss it. Desktop pop-ups for it follow "Only when OmpDeck is not focused"." `NotifyAction::WhileViewing(bool)`.
  Palette command "Notifications: Also when viewing: Turn on/off" next to the existing notify commands.
- Bell popover (`notify_panel.rs`): a gear icon button (lucide settings icon already used by the title bar, tooltip
  "Notification settings") in the header, left of "Clear all" ⇒ `PanelAction::Settings`: closes the popover and opens the
  settings page on OmpDeck → Notifications.

### Settings: OmpDeck is a group of subpages
- The single long "OmpDeck" page (`settings_page.rs::ompdeck_section`) is split into subpages shown one at a time, each
  with its own title + one-line subtitle, scroll reset on page change (existing `view_key` mechanism):
  **General** (Sessions backend + Window), **Appearance** (font size, theme, style gallery, density),
  **Notifications**, **Updates** (OmpDeck self-update card + omp update card), **Backup** (Google Drive).
  Left nav: an "OmpDeck" group header with these five items (selected item highlighted like today's nav items), then the
  existing "Project sync" item, then omp's catalog tabs as today. Replace the `usize` selection encoding by an enum
  (`OmpDeck(OmpDeckPage)`, `Sync`, `Omp(i)`); `SettingsState::show_ompdeck()` keeps meaning "OmpDeck → General",
  new `show_ompdeck_page(OmpDeckPage)`. Deep links: bell gear → Notifications; title-bar OmpDeck/omp update badge and
  any "update" entry → Updates; Google Drive entry points (palette/menus/toasts) → Backup; palette gains one
  "Settings: <page>" command per subpage. Searching omp settings behaves as today.
- Nothing else about settings content changes (labels, actions, `SettingsAction`s stay).

### Acceptance
- Unit: tracker `wanted` table incl. `while_viewing`; inbox semantics above; deck-core: old config without the field
  loads `while_viewing == true` and round-trips.
- Smoke (fake-omp harness `~/.cache/nf`, X11 + openbox is enough): focused window + shown tab, turn ends ⇒ badge `1`,
  no desktop Notify; staying in the tab keeps it; switching to another tab and back (or defocus/refocus) removes it;
  next turn starting removes it; setting off ⇒ previous behaviour (no entry). Bell gear opens Settings → Notifications.
  Screenshots of every settings subpage; each shows only its own cards.

### Wave 20 as built
- Settings: selection is `Entry { OmpDeck(OmpDeckPage), Sync, Omp(i) }`; `OmpDeckPage` = General, Appearance, Notifications,
  Updates, Backup (label, subtitle, icon, palette slug). `SettingsState::show_ompdeck_page(page)` replaces `show_ompdeck()`;
  `App::open_settings_page(page)` opens the Settings window on a page. `view_key` = `Option<(Option<Entry>, String)>`
  (`None` while searching). Palette: `settings.ompdeck.<slug>` ("Settings: OmpDeck — <page>") and `notify.while_viewing`.
  No update/Drive entry point opened Settings before (badges are popovers, Drive commands act directly), so only the bell
  gear and the palette navigate to a subpage.
- Bell: `Entry.armed` (`false` via `Entry::while_looking()`), `Inbox::sync_viewing(visible, focused)` per frame (replaces
  `remove_viewed`; window defocus counts as looking away), `Inbox::turn_started(tab)` on the Idle→Busy transition
  (`Tracker::is_busy`), `record_notification(uid, kind, looking)`: looking ⇒ inbox only (no bell dot, no pop-up);
  `PanelAction::Settings` = gear in the popover header. Smoke (X11 + openbox + fake omp + private D-Bus): focused+shown turn
  end ⇒ badge 1 and no Notify; stays while looking; removed after switching tab and back or when the next turn starts;
  toggle off ⇒ old behaviour.

### Wave 20b: pop-up for the tab in view
- `record_notification(uid, kind, looking)`: `looking` ⇒ inbox entry (no bell dot) and a desktop pop-up exactly when
  `desktop_wanted(cfg, focused)` (i.e. only with "Only when OmpDeck is not focused" off). `Tracker.held` = pop-ups sent
  while looking; `take_seen` skips them, so looking does not withdraw them. Any inbox removal through
  `Inbox::sync_viewing` (returns the removed tabs) or `turn_started` also closes the tab's notification and calls
  `tracker.gone`, so entry and pop-up go together. Smoke (X11 + openbox, fake notification server): only_when_unfocused
  off ⇒ Notify, no Close while looking, `CLOSE` after switching tab and back and when the next turn starts; defaults ⇒ no
  Notify; unfocused window ⇒ Notify; Desktop pop-ups off ⇒ none. Not driven: dismissing a held pop-up from the bell panel
  (same `close` + `gone` path as before).

## Mobile companion step 1: shared application service

Implemented (2026-10-25): the first numbered slice of `docs/notes/mobile-companion.md`.
No gateway daemon, public listener, relay or PWA is enabled by this slice.

- New workspace crate `deck-service` depends on `deck-core`, `deck-host` and `deck-term`; it has no
  direct `egui`/`eframe` dependency. It owns shared execution policy, not native presentation.
  `deck-core` and `deck-term` remain independent of each other.
- Existing composer recognition, injection protocol and action construction live in this crate with
  one implementation; GUI copies were removed. Do not replace slash commands by individual direct
  ctl operations: runtime-command parity must be established for the complete set before a migration.
- A `SessionController` owns the terminal writer and serialized command execution. Stable process/session
  targeting plus a generation protects pending requests and draft confirmations against `/new`, `/fork`,
  `/resume`, move and restart. A request accepted previously must never be blindly resubmitted.
  Delivery of bytes is not proof of successful runtime execution.
- The desktop widget borrows the controller's terminal; it does not attach another writer. User input
  obeys the same input-hold boundary as injected jobs. Preserve idle/overlay checks, draft confirmation,
  mode-aware paste, control-key spacing and close-after-input-drain behavior.
- Host `Observe` is read-only: atomic snapshot followed by live output and authoritative geometry, no
  controller displacement or input/resize/palette/focus/kill rights. Each observer has byte-bounded
  backpressure and a slow/disconnected observer cannot stall the controller or PTY.
- `deck-term` provides headless constructors and a duration-bearing wake callback, independent of an
  egui frame loop. Read-only renderers follow host geometry, not their widget's layout. Observation
  cannot silently promote to `Attach`, even when talking to an older daemon.
- Shared settings have one transaction owner per service and a cross-process file lock. Clients submit
  field-level compare-and-set edits; disjoint changes merge, conflicting edits fail atomically.
  Window/view fields remain device-scoped. Existing state files retain their migration behavior.
  `TabLayout` groups open tabs, active index and split as one CAS unit. `Field::FolderTabs(path)`
  compares one folder's complete layout; disjoint folder edits merge, including additions/removals.
- Notification transition detection, turn classification and inbox policy have one canonical service
  owner. Native OS delivery/window activation stay in the desktop client. Preserve focused-view inbox
  notifications, per-event toggles, aborted-turn suppression and the desktop-unfocused popup policy.
  Every omp launch retains `PI_NOTIFICATIONS=off`.
- Session-store mutations still go through omp; no controller, observer or service writes session JSONL
  or artifacts directly. Real session/blob roots remain read-only during implementation and verification.

### Executable service API

- `controller::{SessionKey, SessionTarget, RequestKey, Submission, SessionController}`:
  `SessionKey::{backend,tmux,host,direct}` distinguishes backend kind and namespace (including when tmux
  and host both use `omp-deck`). A `SessionTarget` is `{ key, generation }`; pending actions, draft answers,
  notification tickets and activation targets are fenced by this identity.
- `SessionController::submit` accepts `Command::{Action,SwitchModel,SetEffort,Review,WorktreeMove,WorktreeFinish}`.
  The caller drives `tick` (poll + drive) or `drive` and consumes `ControllerEvent::{Confirm,Ended}`.
  `answer` applies only to the original request. `observe_model` supplies actual model/effort facts.
  Per-client accepted-sequence watermarks survive settled-history eviction: old requests are expired,
  not re-executed. A duplicate key cannot be reused for different work. Pending/confirmation/runtime
  verdict requests are retained.
- `SessionController::write_input(&SessionTarget, &[u8])` accepts already-encoded, ephemeral user input:
  stale/exited/read-only/detached/held input is refused before writing; held keystrokes are not queued.
  `Terminal::input_held` is public for trusted native widgets. Raw `Terminal::{write,send_key}` bypass
  that gate intentionally for injection; protocol clients must use the controller's checked route.
- `subscribe_view(WakeCallback)` returns a latest-only `ViewReceiver`; `take_changed` / `latest` yield
  `Arc<SessionSnapshot>` containing target, path, title, activity, exit and `ScreenText`. This is state/text,
  not a styled VT transport. It neither creates another mux attachment nor changes geometry. Adding a
  subscriber must not advance the publication baseline past updates owed to existing subscribers.
- `deck-term` adds `Terminal::{spawn_headless,connect_headless,observe,observe_headless}` and
  `WakeCallback = Arc<dyn Fn(Duration) + Send + Sync>`. Headless activity, including decoded graphics,
  wakes the owner without an eframe event loop. `Terminal::resize` serves the controlling headless owner;
  observed terminals ignore local geometry/input/focus/palette/clipboard effects.
- `deck-host::observe(ns,name,history_lines)` returns `(HostInfo, Observed)`.
  `Observed::split` gives `ObserverRx` / `ObserverTx`; events are `Snapshot { bytes, grid }`,
  `Output`, `Resized`, `Exited` and `Closed`. Protocol v1 gains `Observe` (0x0b) / `Resized` (0x28);
  normal `Attach` remains unchanged. Snapshot and registration are atomic under the PTY/core lock.
  Per-observer bounds include in-flight output and per-item cost (4 MiB plus the initial snapshot).
  Forbidden requests abort immediately, including blocked Windows pipe I/O, without draining a reply
  behind an unread snapshot. Detach unblocks readers and never reports a fabricated child exit.
- Generic tmux/direct state subscriptions are supported; raw tmux/direct VT mirroring is not.
  A later mobile terminal transport must resolve that fidelity boundary before full terminal parity.
  Existing native terminal rendering and command encoding stay unchanged.
- `settings::{SettingsService,Edit,PendingEdit,SettingsError,Field}`: open, snapshot, submit, reload,
  flush and change subscriptions. `Edit::between(base,edited)` is a field CAS, not a replacement save.
  The transaction worker locks a sibling file, strictly re-reads once using `deck_core::config::parse_config`,
  merges disjoint edits and commits, or returns `Conflict { fields,current }` with no partial edit.
  Reload/decode errors retain the last-good snapshot; corrupt files are never replaced by defaults.
  A capacity-one notifier channel isolates arbitrary change callbacks from the transaction worker.
  The desktop periodically reloads off-thread, rebases pending local changes, reconciles style/backend
  and backup-schedule effects, and surfaces conflicts. Unchanged native view projections cannot
  overwrite another window's committed layout; explicit folder-map edits are retained. Shutdown
  retries conflict-rebased survivors within a changed-setting-derived bound, but does not retry
  I/O failures, then flushes before exit.
- `notifications::NotificationCenter` owns transition detection, asynchronous turn classification,
  generation-bound tickets, inbox and `Effect::{Show,Withdraw,WithdrawAll,Bell}`. `Observation` supplies
  native visibility/focus and actual status facts; only the native adapter performs OS delivery/raising.
  Unknown/old turn outcomes retry up to four times at 300 ms before fallback; aborted turns remain
  suppressed. A late status/path/generation result cannot notify a different session.
- `backend::Backends`, `host_remote::{HostRemote,HostObserver}`, `session_actions::export_html` and
  `lifecycle::{stop_then_move,stop_then_delete,retry_while_live,kill_all,surviving_session}` are executable
  shared helpers. Existing core ctl/tree/git/worktree/Drive/update executors remain the implementation
  for their action families, not empty service-command wrappers. The complete route matrix is in
  `mobile-companion.md`; native dialogs/clipboard/folder/window effects remain client-local.
- Delete and move stop every live session that runs a target (gateway jobs `delete_sessions`/`move_session`):
  the caller's `stop` (sessions holding the file open, tabs) plus, via `jobs::with_ctl_holders`, each live
  session with a control endpoint and no held session file whose ctl snapshot reports a target as its
  `session_file` (≤ 2 s, on the worker). Reason: omp drops its jsonl writer handle on every atomic rewrite (the
  title after the first turn) until its next append, so an idle session is often invisible to the open-file map;
  it was left running and omp's session lease refused the delete ("it is open in another omp process").

### Delivery, close and later IPC

`Delivery::Delivered` acknowledges local PTY writes or successful `RemoteTx::input`, not omp execution
or the host daemon's child PTY. Model/effort requests retain a separate runtime verdict.
`Writing` has no ordinary acknowledgement timeout while those bytes could still be delivered.

An explicit native close preserves the old injector `can_close` boundary (no half-written/queued
command, then the 150 ms tail). If the transport still has not acknowledged, `Delivery::Unobserved`
settles that request before detach: bytes may yet arrive. This is not success or a retry invitation.
Keep review comments; do not resend worktree prompts; preserve an already observed `Runtime::Confirmed`.
The desktop drains and dispatches controller events before destroying a tab. Failed output rejects
new input and does not wait for the ordinary two-second drain of unreachable bytes.

The Rust service API is not an IPC serializer, paired-device permission model or persistent request
ledger. Later gateway/relay slices must bind process-local generations to a service-instance epoch,
preserve refusal/outcome distinctions and recover accepted work without blind replay. They must also
implement long-job and explicit native-effect transport; no mobile capability is implied by merely
having a shared executor.

## Mobile companion step 2: local gateway and OS lifecycle

### Ownership and process boundary

`deck-service` contains the `omp-deck-gateway` binary and `gateway::{protocol,client,server,jobs}`.
There is one gateway owner per logged-in user and application namespace. The native application
is an asynchronous local client: it does not create another `SessionController`, settings writer,
notification classifier, session launch owner or independent execution worker.

The gateway owns backend detection, terminal/controller lifetime, ctl links, bounded session scans,
running-process/RAM state, status/model observations, usage/update schedules, notifications/inbox,
Drive/config-backup and project-sync schedules, and accepted work. Expensive view-only watchers
(inventory statistics, agents dashboard, trees and diffs) are interest-driven, not always-on scans.
Native workers may wait for RPC results; their execution takes place in the gateway.

All existing action families in `mobile-companion.md` retain their real core/service executors:
session launch/restart/kill/fork/copy/move/delete/bulk; injected commands/model/effort/review;
tree/subagent control; git changes; worktrees; usage; omp config; Drive/project sync/memory;
omp/plugin install/update/channel; OmpDeck update. The wire carries typed operations and actual
results, not Rust closures or a second command implementation. Navigation, tabs/splits, rendering,
dialogs, clipboard/download presentation, opening URLs/folders and window activation remain
client effects. A request never changes another client's navigation or implicitly raises its GUI.

### Private IPC, identities and outcomes

The gateway reuses `deck_host::transport::{Endpoint,Listener,Stream,connect,prepare}` rather than
duplicating the socket/pipe security implementation. It uses a gateway-specific derived namespace,
separate from the session-host namespace, and one fixed endpoint. Unix directories remain real,
owner-only 0700 directories, with the listener holding the exclusive instance lock. Windows pipes
retain current-user + SYSTEM DACLs, first-instance exclusion and remote-client rejection.
`deck_host::launch_detached` reuses the host's restricted Windows inherited-handle list.
Unix daemon readiness uses the existing single-threaded detach/readiness primitive.

`gateway::protocol` defines a versioned handshake, bounded control envelopes and binary terminal
frames. Terminal bytes are not JSON integer arrays. Large snapshots/results are chunked or paged.
Slow clients cannot create an unbounded queue or block another session. Unsupported protocol,
stale epoch, closed transport, rejected input, execution refusal and uncertain outcome remain
distinct. Disconnect does not fabricate a process exit.

`controller::ServiceEpoch` is a random, process-instance identity. `SessionTarget` contains the epoch
as well as its existing key and generation. The handshake exposes that same epoch, and non-session
mutations also bind it. Reconnecting to a new instance cannot accidentally validate an old target.
`RequestKey { client,seq }` remains the logical mutation identity; registration binds client identity
to the connection. Keys are never reused for different work.

Accepted mutation records are journaled privately before execution. Outcome lookup does not
execute the operation. Duplicate requests recover the accepted record; evicted accepted sequences
remain expired. After an owner crash, unfinished records are uncertain, never replayed automatically.
Outcome lookup and `CancelJob` are limited to the caller's own client id (mobile R4): another client's key answers
`Refused` (`FOREIGN_KEY`), so no client reads another's results (e.g. a pairing invite) or cancels its jobs. Client ids
starting `d-` are reserved for paired devices: a local hello claiming one is refused (mobile R5). Paired
devices are not local clients: they speak `deck_remote::api` (`docs/notes/mobile-relay.md` "R4 contract").
Raw typing/paste is ephemeral: while disconnected or held, it is refused/dropped, never queued for
a later connection. Reconnection restores subscriptions and desired view state only.

`gateway::client::{GatewayClient,GatewayOptions}` supplies off-thread connect/start, a latest-state
cache, asynchronous requests/events and per-session frontend connections. Native submission UI
distinguishes local pending, server acceptance, confirmation, delivery and runtime observation.
It must not manufacture an accepted `RequestId` before the server acknowledgement.

### Full-fidelity native terminal transport

The existing `deck_host::snapshot::encode<T>` remains the VT grid serializer. `deck-term` adds
`OutputSubscription` and `Terminal::subscribe_output`: parsing, side-state advancement, output
publication, and snapshot-plus-registration share one ordered critical section. A raw read tap
followed by a later wake callback is not an atomic publication boundary. The local PTY engine must
provide that boundary without wrapping tmux/direct sessions in another host/emulator.

`deck_term::{Frontend,FrontendTx,InputMeta,FrontendState}` is the native-client link, separate from
the raw backend `Remote` link. `Frontend::split` returns a `RemoteRx` and `FrontendTx`.
`FrontendTx` routes input with metadata, clipboard replies, focus, resize, palette, selected-process
kill and detach through the gateway. `Terminal::frontend` creates the native renderer for that link.
`InputMeta` carries semantic Ctrl+C and win32 modifier state; kitty/win32 Ctrl+C must update the
owner's quiet-time guard even when its encoding contains no raw 0x03.
`SessionController::write_input(target,bytes,meta)` checks the full target and authoritative hold
before accepting user input. Protocol replies are not user input and cannot bypass the hold as
arbitrary bytes: forwarded replies are restricted to the outstanding clipboard query.

The owner alone answers DA/DSR/color/keyboard queries. A frontend does not duplicate those replies.
Clipboard reads/stores are routed to one designated native frontend, not every observer.
`FrontendState` communicates tmux key rules, input hold, win32 modifiers and clipboard ownership.
Focus and geometry are explicit frontend state; only the designated controlling view changes
geometry. Observing never acquires input rights, displaces an owner or resizes the child.

Fresh frontend attachment replays styled primary/alternate grids, scrollback, cursor/modes,
hyperlinks and the owner's retained kitty image data/placements. Pending image decode completion
must also reach a frontend that joined after the upload. Image storage and output queues stay
bounded. Local selection/scrollback and all existing key/mouse/paste encoders remain native.
Closing a frontend only detaches that view; it does not close the gateway's injector or abandon an
accepted write. A disconnected renderer is stale/read-only until a fresh, identity-checked attach.

### Modes, supervision and startup context

`deck_core::config::GatewayMode` has `Off` (default), `WhileOpen`, and `Background`.
`AppConfig.gateway_mode` is a settings CAS field. Enabling without an explicit lifetime selects
Background. Off disables mobile access/autostart but still permits the native client's private
local gateway; no network listener, relay, pairing or PWA is introduced in this step.

Off/WhileOpen stop after the last GUI and accepted work have drained. Multiple GUI connections
count independently. Losing a view is not a reason to interrupt a written command/destructive job.
Unwritten confirmations belonging to a cleanly closed client may be cancelled, never auto-approved.
An active direct-PTY program cannot be killed merely to complete a lifetime change: it remains a
draining job until it exits or the user explicitly stops it. Persistent tmux/host processes survive
gateway detachment.

`deck_core::platform::gateway` owns `Startup`, `Registration`, `AutostartError` and register/start/
inspect/remove operations. Linux uses a user systemd unit; Windows uses an interactive-user logon
scheduled task, least privilege, no before-login execution, no battery/network execution cutoff,
a logon trigger plus a five-minute repeating time trigger (the Task Scheduler does not rerun a task
that exits non-zero or is killed, measured on Windows 11; `IgnoreNew` makes the repeat a no-op while
a supervisor runs). Registration is idempotent and does not enable access during installation.
Unavailability/failure is surfaced, not reported as successful background operation.

The OS registration starts `omp-deck-gateway supervise`. The supervisor monitors the singleton
owner and starts a replacement after an owner crash; it can supervise an already running,
GUI-launched owner without replacing it or interrupting accepted work. The OS also restarts a
crashed supervisor (systemd `Restart=`; on Windows the repeating trigger, within five minutes).
Supervisors are not GUI clients and hold no session controller/input rights.
They exit when Background is disabled and honor update maintenance barriers.

Linux uses `KillMode=process` and `OOMPolicy=continue`: stopping the supervisor must not kill host/omp descendants
that share its cgroup, and an OOM kill of one of them must not stop the unit (section "systemd scopes: one OOM kill
takes one session"). Windows registration removal never uses task-tree termination. Mode changes
register/start/remove supervision through the gateway and report desired/effective state;
failed registration cannot leave a falsely enabled mode or duplicate autostart entries.

Startup context preserves absolute executable/root/profile paths and non-secret omp configuration
environment in a private file. Shell-only credential values are not copied to a plaintext autostart
file; use omp's normal credential store for unattended fresh-login operation. An initially launched
owner still inherits the native launch environment. Background means a logged-in, awake user
session, not before login, after logout or while the machine is asleep/offline.

Login-scoped variables (`gateway::login_env::LOGIN_ENV`: `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`,
`DBUS_SESSION_BUS_ADDRESS`, `XDG_CURRENT_DESKTOP`, `XDG_SESSION_TYPE`) are never part of the startup
context (an older file's values are skipped by `apply_env`): they change per login (KWin may serve
`wayland-1`, the X authority file name is random), and a stale `WAYLAND_DISPLAY` broke omp's
clipboard (`Clipboard is empty` on image paste). A GUI reports its own in `Hello.login_env`; every
session launch (`prepare`) and every app launch from the gateway sets them from the focused/most
recent reporting GUI, else from the systemd user manager's `Environment` (D-Bus), else the
gateway's own; a variable the current login lacks but the gateway inherited is set empty.

### Notifications, packaging and update

The gateway runs the one canonical notification tracker/inbox while the GUI is closed. Native OS
delivery/activation is an adapter, never another classifier. GUI visibility/focus is reported as
client state; focused-tab inbox behavior and desktop-unfocused popup policy remain independent.
Activation is fenced by the full target. With no GUI, an explicit notification activation may
launch the native client with a private, generation-bound activation ticket. `PI_NOTIFICATIONS=off`
remains in every OmpDeck-launched omp environment.

Every tarball/AppImage/deb/rpm/Windows zip ships the gateway alongside GUI and host. Installers
preserve the opt-in setting, repair an existing enabled registration for the new location, and do
not opt a new installation into background operation. AppImage registration uses the stable
AppImage path and `AppRun --gateway`, not its ephemeral mount directory.

Updates and uninstall use a private maintenance barrier: reject new mutations, drain accepted work,
flush settings, preserve persistent sessions, and prevent GUI/supervisor auto-start during binary
replacement. Native clients flush/acknowledge before an update restart. Include the gateway in
atomic/rename-aside replacement, rollback and stale-file cleanup lists. Resume supervision and
clients only after a consistent installed bundle is available. Uninstall removes only OmpDeck's
own registration and stops the gateway after draining; it never kills unrelated session processes.

### Mobile companion step 2: as built

Observed on Linux (isolated HOME/XDG/PI roots and `omp-deck-test-*` namespaces; real omp, no provider request).
Windows: the first CI run hung in `cargo test` on the pipe `Listener` (accept parked forever after `remove`; fixed in
`e33ea0a`, with a bounded test). Since then `windows-latest` runs the workspace tests, host release tests, the WinRT
toast withdraw, real-omp live control over the named pipe, the ConPTY host smoke and a GUI screenshot step that starts
`omp-deck-gateway.exe` and types into a restored omp tab through the frontend link. `gateway_e2e` skips in that job
(omp is installed after `cargo test`); commit `14ae775` made it runnable on Windows (host backend) and measured the
task's repeating-trigger need on Windows 11. Not covered by CI: `install.ps1` drain/resume, enabling Always on from Settings on Windows, and
toast delivery from the gateway.

- **Identity.** `GatewayId = gw-<24 hex sha256(host namespace)>`. Settings/sessions paths are compared in the handshake
  (`ProfileMismatch`), never served silently. Concurrent `serve` calls yield one owner; losers exit 0 after signalling readiness.
- **CLI** (`omp-deck-gateway`, all accept `--ns --settings --sessions-root --startup`): `serve [--foreground]`, `supervise`,
  `status [--json]`, `request '<json Request>' [--timeout-secs N]` (stamps `key.client` with its connection's client id),
  `watch`, `drain --purpose update|uninstall [--timeout-secs N]`, `resume`, `uninstall`, `--version`.
  Exit codes: 0 ok, 3 not running, 4 drain timeout, 5 maintenance barrier, 6 direct program still running.
- **Mode/supervision.** Config default Off; enabling from Settings picks Background. Background is *effective* only after
  the supervisor's own hello. Off/WhileOpen owner exits ~10 s (`LINGER`) after the last GUI with no jobs or direct programs.
  A mode change goes only through `Mutation::SetGatewayMode`; a settings edit touching `gateway_mode` is refused.
  Registration failure leaves the mode unchanged and the card shows the reason (e.g. no systemd user manager).
- **Protocol additions beyond step 1.** `Query::RunningDetail`, `Mutation::KillNames{names,wait}` → `Done::Killed`,
  `ControllerInfo.live_cwd`, `UpdatePhase::NeedsManual{command}`, `GatewayError::Cancelled`; large payloads are boxed
  (`Outcome::Done(Box<Done>)`, `Answer::Topic(Box<..>)`); wire JSON is unchanged.
- **Bounds.** Control-link event queue: 1024 events and 8 MiB, then one `Resync`; view side items: 256. Replies are bounded
  only by outstanding requests (not byte-capped; known limit).
- **Maintenance barrier** is a file at `<app_root>/gateway/maintenance`: `drain` raises it, `resume` clears it and repairs
  registrations for the new install location. Installers (`install.sh`, `install.ps1`, self-update) drain before replacing
  binaries and resume after.
- **Supervisor self-retirement.** deb/rpm removal cannot reach per-user registrations and ships no maintainer scripts. A
  supervisor whose program has been missing for ≥ 30 s drains the owner (no barrier, so a reinstall works), removes its own
  registration and exits 0; a replaced file exits 75 so the OS restarts it on the new binary. A removed package therefore
  leaves a registration for at most ~30 s of an *already running* supervisor; a registration that never ran again is
  removed the first time the OS starts it.
- **AppImage.** Registration stores `$APPIMAGE --gateway …`; `AppRun --gateway` execs `usr/bin/omp-deck-gateway` (dispatch
  checked; mount lifetime under a real AppImage run is not exercised here).
- **Install without `omp-deck-gateway` (0.15.1).** Self-updaters of 0.14.6 and older replace only the files they know
  (`omp-deck`, `omp-deck-host`; Windows also ConPTY), so an install.sh/tarball/Windows-dir install they move to 0.15.x has
  no gateway executable and the 0.15.0 GUI showed nothing. The gateway CLI lives in `deck_service::gateway::cli`; the
  `omp-deck-gateway` bin and `omp-deck --gateway <command>` (dispatched first in `main`, before logging or any thread)
  both run it. `gateway_program()` resolves `$OMP_DECK_GATEWAY_EXE` → AppImage `--gateway` → the gateway itself → its
  sibling → the `omp-deck` app (itself or sibling) with `--gateway`; startup contexts, systemd units and Windows tasks
  then record that program. The next self-update (0.15.x updater) installs the missing executable. Verified on Windows:
  a dir with only `omp-deck.exe` + host served, registered `omp-deck.exe --gateway supervise`, uninstalled cleanly.
- **`BackupFile.size` on the wire (0.15.2).** Drive reports `size` as a decimal string; serde serializes the `u64` as a
  number. Before the gateway nothing re-decoded our own output, so `size_string` accepted strings only and every gateway
  reply carrying a `BackupFile` (Drive list/backup, project list/backup) failed with "undecodable gateway reply". It now
  accepts both; a gateway JSON round trip is unit-tested.
- **Outdated owner replacement (0.15.3).** An update replaces the executables under a running owner, and nothing restarted
  it: the in-app updater runs inside the owner, deb/rpm have no maintainer scripts, and `PROTOCOL` is unchanged across
  patch releases. So a 0.15.2 GUI kept talking to a 0.15.1 owner. Now an autostarting GUI client whose `GATEWAY_VERSION`
  `selfupdate::is_newer` than `Welcome.version` sends `MaintenanceOp::Poll` (no barrier) first on the link: `Drained` →
  `MaintenanceOp::Exit` (barrier in memory only, no marker file, so the client's autostart or the supervisor launches the
  new owner); `Draining` → asked again every 15 s while that epoch's link lasts. Once per client: an owner that comes back
  still older (another installation) is kept. Only newer clients replace, so an older GUI never downgrades the owner and
  two installs never fight. A gateway with no desktop GUI stays old until one connects. Verified: an isolated real 0.15.2
  owner was replaced by the dev 0.15.3 build within ~140 ms (one `Down` blip), no marker left.
- **Replacement before the link is published (0.16.1).** 0.15.3 published `Link::Up` to the outdated owner first, so after
  "Update and restart" the new GUI restored its tabs (`Mutation::Launch`) and loaded omp's settings/models against the
  owner it was about to retire: launches after the `Exit` failed with `Maintenance`, accepted ones and the one-shot
  `Query::OmpSettings` died with it (`Disconnected` → settings "Could not load"), and the reduced tab list was then
  persisted. Now `greet` replaces it on the fresh stream before `Attempt::Up`: synchronous `Poll` (events skipped) every
  1 s for up to 10 s; `Drained` → `Exit`, `Attempt::Replaced`, link stays `Connecting` (its barrier/shutdown refusals for
  10 s too); still busy → the link comes up on it for this client's lifetime (no mid-run retirement, which would end
  every tab's view) and the GUI shows a one-time toast to restart when idle. The GUI also re-runs the models + settings
  catalog loads on every `Link::Up`. Tests `a_drained_older_owner_is_replaced_before_the_link_comes_up`,
  `a_busy_older_owner_is_kept_and_never_told_to_exit`. Verified: real 0.15.3 owner → dev client: one `Up 0.16.0` at
  128 ms, no `Up` to 0.15.3, old process gone.
- **Owner hand-over after an in-place install (0.36.5).** An apply requested by a phone (or by any client that does not
  restart itself) replaced the files and nothing restarted the owner: the supervisor restarted on its new binary and
  re-adopted the old owner, and no newer GUI connected. Now a successful `Mutation::AppUpdateApply` records the staged
  release as `AppUpdateView.applied_version` (serde default) and arms `update_retire` (3 s grace so every client sees
  `Applied`); the owner exits in the same loop step it finds `idle_work()` (no barrier, so no handshake is refused in
  between), and the supervisor (Background) or a GUI's autostart launches the installed version. Busy sessions defer the
  hand-over until they are idle. A GUI restarts into the install when it started it, or when `applied_version` is newer
  than its own version and the replaced file is the one it runs from (`own_executable`, `$APPIMAGE` under AppImage),
  so a development build or another installation keeps running and a successor never loops. The phone stops offering a
  release that is already installed (download refused, device `latest` filtered against `applied_version`).
- **GUI client.** `omp-deck` owns no controller/settings/notification/worker state: `gw.rs` (`Gw` facade, jobs as typed
  requests), `app/desktop.rs` (`--activate <ticket>`, taken by the window itself), frontend terminals via `deck_term::Frontend`. Tab close sends
  `Mutation::Close` (view detach); kill is explicit. Drive login cancel is typed `GatewayError::Cancelled` in the protocol;
  the GUI compares `GatewayError::Cancelled.to_string()` because `Gw` carries `String` errors.
- **Known GUI gaps.** Changes "Refresh" re-reads the cached topic (no force refresh endpoint); one Drive lane (busy → refusal
  toast); the post-failure move check reads the running snapshot, which can lag.
- **Evidence.** `cargo test -p deck-service --test gateway_e2e` (real omp: singleton, Rename delivered, owner `kill -9` →
  re-adoption, kill); manual user-systemd Background run (owner and supervisor SIGKILL, drain/resume/uninstall); Xvfb GUI
  smoke: autostart, terminal render + typing through the frontend link, tab close/reopen on the same backend PID, restart of
  GUI and gateway re-adopting the live session, two GUIs on one gateway, Mobile access card Off→Always on (systemd
  unit active, supervisor connected)→While open (unit removed), GUI closed with Background (owner stays; `Query::Screen`
  readable) and WhileOpen (owner exits, tmux session survives); `install.sh` fake bundle install/reinstall/upgrade-with-owner
  (drained)/uninstall. Not exercised: desktop notification delivery and `--activate` in a GUI run (unit-tested only), host
  backend through the gateway, draft-confirm origin routing and reconnect-without-replay (unit-tested).

## Desktop notification sounds (Linux)

Cause of "pop-ups but no sound" (verified against Plasma 6.7 with `gdbus` + `pactl subscribe`): the notifier sent only
`desktop-entry`; Plasma plays a sound for a freedesktop notification only when it carries `sound-name`/`sound-file`, and
it plays none for a notification that *replaces* a still-listed one (updated in place). Fix: `NotifyConfig.sound`
(default `true`, Settings → Notifications "Play a sound", palette "Desktop pop-ups: … sound", Linux only; Windows toasts
stay `<audio silent>`). `notifications::Sound { Finished, Attention, Error, Ended, Test }` is chosen from the inbox
`Kind` when the effect is produced (`Effect::Show.sound`, `desktop::Request.sound`, `None` when off) and mapped to the
sound-theme names `complete`, `dialog-warning`, `dialog-error`, `message-new-instant`. `desktop/linux.rs`: `hints()`
adds `sound-name` (or `suppress-sound: true` when off); a sounded notification first withdraws the session's previous
pop-up (`close` forgets the id before asking, so the resulting `NotificationClosed` is ignored) so the new one is not a
silent replacement. Smoke: the real `Notifier` showing Finished, Finished again, Attention, Error, Ended opened an audio
sink-input each; the silent variants none.

## Metric badges and the provider quota chip

`badge.rs` (`Badge`, `Hue`) paints every numeric fact that used to be one run of grey text as its own tinted
badge (fill 16 % + 1 px outline of the hue, radius from `theme::ui_rad`). Hues are fixed per meaning and
independent of the style (most styles have one accent, so neighbouring accent-coloured badges would blur):
cost green, time amber, requests blue, tools orange, tokens teal, model violet, thinking rose; token types in the
cost tooltip: input blue, output teal, cache read violet, cache write amber. Users: subagent cards
(`agent_hub::card`: model badge top right, `agent_model::metrics` → one badge per `Metric`, dropped from the end
when narrow), session cards (`dashboard`: model, thinking, cost, `↑`/`↓`), the agent popup header, the session
tree (`before $x` badge per row and in the row tooltip, amber `≥` when `RecordedCost.incomplete`) and the status
bar. The cost tooltip is `cost_tip::CostTip` (formatted once in `BarView::build`, painted by `cost_tip::show`):
total badge, one section per source (assistant replies / side-model calls) with a per-token-type table and amber
notes for gaps; the data rules of the earlier text version are unchanged.

Status-bar usage chip (not hovered) shows the **selected model's provider**, not the tightest quota overall:
`Summary::card_of(provider)` (provider id = the selector's `provider/` prefix) → the shown page's
`CardPage.pills` (the account the session uses, see the usage chip above), the fullest
window of ~5 h length (`5h`, blue tag) and of ~a week (`wk`, violet tag), lengths from `CardWindow.window_ms`
(`durationMs`, else the id: `5h`/`7d`/`1w`). A warning/exhausted window turns its pill amber/red. A provider with
neither window shows its two shortest measured windows (`1d`, `mo`, …, teal); a provider with no measurable window
(or no model selected) falls back to the old tightest-overall chip, prefixed with that provider's name. The hover
card lists all providers.

## Settings-backup manager, dialog padding, UI font

User request (four items): status-bar contents sat low; modals/hover popups had no inner padding; the Drive
**settings** (config) backup needs a manager like project sync's "Manage cloud backups"; new default UI font
chosen by the user from 10 rendered mockups.

- **Status bar**: `statusbar::chip` used `ui.horizontal`, which reserves `interact_size.y` (24 px Compact) and
  let the 29 px chip grow downward (~2.5 px low). It now allocates `CHIP_H` with `Layout::*(Align::Center)`.
  Pinned by `centering_tests::bar_segments_are_vertically_centered` (every painted text within 0.5 px of the bar
  centre in Blueprint/Compact, Neutral/Compact, Neon/Comfortable).
- **Padding**: `confirm::show_dialog*` used `theme::rad(20, 22)` (a radius helper, 3 px in Blueprint) as the inner
  margin. Now `theme::dialog_margin()` = 18 px flat Compact, 20 px flat Comfortable, 22 px Neon. Rule: never derive
  spacing from `rad`/`ui_rad`/`popup_radius`. `spacing.menu_margin` (all `Frame::popup`: tooltips, hover cards)
  = 10×8 Compact / 12×10 Comfortable; `theme::menu_style` keeps 6/8 for context menus, dropdowns, notification and
  scope popovers.
- **Settings-backup manager**:
  - `deck_core::backup::Service::delete_backup(&self, &BackupFile) -> Result<()>`: permanent `files.delete`;
    re-reads the file's metadata and refuses anything that is not a config backup (`remote::is_config_backup`,
    the same rule as `list()`: `omp-backup-` name, no `kind` property) or whose name changed; 404 = deleted.
    Deleting the recorded `last_backup` clears it and `synced_fingerprint`; deleting a file with the synced
    fingerprint clears that; the next automatic pass then uploads again.
  - Gateway: `Mutation::DriveDeleteBackup(BackupFile)`, journal key `drive-delete-backup`, Drive lane, `Done::Unit`,
    not allowed in maintenance, never replayed when uncertain (like `ProjectDeleteBackup`);
    `jobs::drive_delete_backup`.
  - UI (`drive_view::{BackupManager, manager_dialog}`, `app/drive.rs`): "Manage backups…" on the Backup card and
    palette `drive.manage` "Drive: Manage settings backups…" (disabled while signed out / a Drive job runs);
    host → versions newest first (this PC first, date, age, size, "this PC"/"latest"), row + group checkboxes,
    totals, confirm, sequential delete with progress and per-file errors, Cancel stops after the file in flight,
    reload afterwards; `RestorePick::Delete` trash per row in the restore picker.
- **UI font**: bundled `assets/fonts/JetBrainsMono-VariableFont.ttf` (OFL, `JetBrainsMono-OFL.txt` shipped in every
  package) is the primary face of `ui_fonts::NEUTRAL_FAMILY` (all flat styles); Geist and its license are removed.
  Neon keeps Adwaita Sans; `mono_labels`/`mono_ui` keep egui's Monospace family.

## Signal-edge chrome, Drafted buttons, UI font picker, app font size

User request; directions picked from six rendered mockups (`~/omp-deck-style-mockups/{A..F}.png`, source `mock.html`):
tabs **E "Signal edge"**, buttons **B "Drafted"**, modals + hover cards **E "Gradient rule"**. Applies to all 18
styles through the palette; per-style character kept where it fits.

- **Primitives** (`deco.rs`): `accent_pair(p)` = `accent_a → accent_b`, or for single-accent styles the accent and a
  softer partner (hue +45°, saturation ×0.6, value ≥ 0.95: Blueprint cyan → lavender); `tone_pair` for status tones;
  `rounded_polygon`/`rounded_rect`/`slanted` outlines; gradient outlines via epaint `ColorMode::UV`; gradient rules,
  glows, drop shadows (`*_shape` variants for the placeholder-shape pattern).
- **Tabs**: row `tab_hit_h()` = `dens(42, 46)`, pill inset 5 (32 / 36 px tabs). One painter for every style
  (`skin::paint_tab`): parallelogram slanted by tan 12°, radius `tab_r.clamp(2, 6)`; plain = outline only; hovered =
  `hover_bg` + `mix(stroke, hover_line, .35)` (also while over ✕); active = dark plate, 1 px left→right accent-pair
  outline, two-layer glow (α .18 blur 22 + α .22 blur 8; half on light) over a drop shadow (dy 6, blur 14); split
  "shown" tabs = 45 % outline. Brutal: 2 px + hard (3,3) accent shadow; Glass, Tint, Filled, Outlined, Folder keep
  their fills (`tab_joins_canvas` removed). Pinned by `titlebar::tests::tab_row_content_is_vertically_centered`.
- **Drafted button** (`widgets::DraftButton`, `DraftKind::{Secondary, Primary, Danger}`): uppercase tracked label,
  1 px border + outer rule 2 px outside + hard 3 px base shadow; Primary/Danger = tinted gradient fill, inner
  highlight, deep base, glow; pressed sinks 2 px; Enter/Space activate when focused. Used for every text button in
  modals, popovers and the large windows; icon-only buttons, list rows and inline row pills stay as they were.
- **Cards** (`card.rs`): `chrome` (gradient border 135° accent_a → stroke → stroke → partner, glow + drop shadow),
  `Header { icon, title, subtitle, tone }` with gradient icon tile + tone wash + gradient rule, `kv` ("▸ KEY" column +
  coloured value/badges), `section`, `kbd`, `footer_hints`, `footer`; entry points `show`, `modal`, `hover` (built on
  `egui::Tooltip::for_enabled` with a frameless popup). `confirm::Dialog` gains `icon`, `subtitle`, `tone` (all
  `Default`); every dialog sets them. `tips.rs` holds shared hover pieces (status badge/tone, `~` paths, id badges
  showing the last 8 chars). Plain one-line tooltips keep egui's frame with accent-tinted stroke, card radius and an
  8/24 shadow.
- **UI font**: `deck_core::config::UiFont` (`AppConfig.ui_font`, kebab keys, default `Auto`; settings row `UiFont`,
  Shared): Auto (today's per-style choice), System, and 18 bundled faces (JetBrains Mono variable + 17 static
  Regular instances in `assets/fonts/ui/`: Geist, Inter, IBM Plex Sans, Manrope, Space Grotesk, Plus Jakarta Sans,
  Onest, Outfit, Sora, Bricolage Grotesque, Lexend, Figtree, Urbanist, Geist Mono, Red Hat Mono, Martian Mono,
  Victor Mono). Licenses in one `assets/fonts/UI-FONTS-OFL.txt` shipped by every package. `ui_fonts::finalize` builds
  one family per face once (face + full fallback chain); switching only selects a family (`ctx.set_fonts` at runtime
  garbled cached galleys), and cached-galley keys include the font. Explicit fonts apply to every style; Blueprint and
  Phosphor labels stay monospace.
- **App font size**: `AppConfig.ui_scale` (0.8–1.6, default 1.0, clamped at load and by the settings owner; row
  `UiScale`, Shared) → `ctx.set_zoom_factor`. Terminals get `font_size / zoom` so their on-screen size depends only on
  "Terminal font size". Window geometry is persisted in native logical points (zoom-independent).
  Settings → Appearance "App font size" + "Terminal font size" use `widgets::stepper` (− / whole-number field / unit
  / +, no slider): buttons step to the previous/next multiple of 5 % / 1 pt, the field takes any whole number
  (Enter or focus loss; Escape reverts; clamped); a value is reported only after `STEPPER_SETTLE` (0.4 s) without
  further change (typed values at once), so a click burst zooms once. Palette Larger/Smaller/Reset (10 % steps).
- **Sidebar**: session rows are one step below their project header (flat 12 vs 13 px, Neon 13 vs 14 px).
- **Title strip** (`titlebar::STRIP_H`) is 40 px (was 32); all its content is centred, so the extra is equal top and
  bottom padding.
- **Subagent rows** (agents hub / dashboard accordion) show the thinking level (Rose brain badge, omp's short names)
  right of the model chip: `agent_model::agent_thinking` = latest `thinking_level_change`, else the model selector's
  `:level` suffix; `off` is hidden; dropped before the model chip when the row is narrow.
- **Sidebar sections** (`sidebar.rs` `section_header`, `sidebar/running.rs`): "Open tabs" (collapsed by default) and
  **"Running sessions"** (expanded by default; egui memory is not persisted, so defaults apply every launch) are
  pinned above the scope chip, headers in the UI font (`theme::font`, never `label_font`). Running sessions = every
  name in `RunningSnapshot.alive` (hidden when empty or `blind`): status (tab status, else `activity_of`), title via
  the session file's entry, else the mux name, folder, tab marker. Order: see "Running lists ordered by recency"
  (superseded: tab-strip order, then newest session file); per-folder scope applies. Click: activate the tab, else
  `Open(entry)`, else `SidebarAction::AttachRunning { name, title }` (attaches the existing mux session, never starts
  omp). Menus: `tab_menu` / `session_menu`; unmapped rows Open + Stop (`StopRunning` → the usual confirm).
- **Close buttons**: every modal/window header ✕ is `card::close_button` (26 / 14) or `card::close_button_sized`
  (30 / 18 for Sessions, Usage, Session tree) — hover fill + outline. Dialog bodies must not widen past the dialog
  width (unwrapped labels in `horizontal` rows → `.truncate()`), else the header ✕ ends short of the corner.

## Project restore: session times and id conflicts

User request (2026-10-26): restored sessions keep their relative age, and a backed-up session whose id already
exists locally is **overwritten or kept** by the user's choice instead of always becoming a duplicate. Overrides the
earlier "always alongside, never replace" rule for that case only; the default stays non-destructive.

- **Session time** (deck-core): after every unpack that reports `MoveKind::Created`, the new `.jsonl`'s mtime is set
  to `UNIX_EPOCH + ItemManifest.modified_unix` s (the jsonl mtime at backup time, already in every backup) via
  `File::set_modified` (metadata only, no bytes; `modified_unix <= 0` → left alone; failure → `log::warn`, not a
  session failure). Both OmpDeck's sidebar and omp's own picker order/age sessions by file mtime
  (`session-listing.ts` `modified: mtime`, newest-mtime-first). User-approved exception to "OmpDeck never writes
  `~/.omp/**`". A rolled-back local copy (below) gets its own previous mtime back the same way.
- `deck_core::backup` (re-exported like the other project types):
  ```rust
  #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
  pub enum ConflictChoice { #[default] KeepLocal, Overwrite, KeepBoth }
  #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
  pub struct LocalCopy {
      pub path: PathBuf,             // the local `<ts>_<id>.jsonl`
      pub cwd: Option<PathBuf>,      // its header cwd (bounded header read)
      pub modified_unix: i64,        // its mtime, s
      pub bytes: u64,                // jsonl + `<stem>/` artifacts
  }
  ```
  `SessionPlan.new_id` is **removed**; `SessionPlan.local: Vec<LocalCopy>` = every `*_<id>.jsonl` in a project dir of
  the sessions root whose header id is the session id (empty = no conflict). `ProjectRestoreReport` gains
  `sessions_replaced: usize` (of `sessions_added`, how many replaced local copies) and `sessions_kept: Vec<String>`
  (title or id of conflicting sessions left as they were, nothing written).
  `Service::apply_project_restore(prepared, conflicts: &BTreeMap<String, ConflictChoice>, omp, cancel, progress)`;
  key = session id, a conflicting id missing from the map = `KeepLocal`.
- **Apply per session** (local copies re-discovered at apply time; none left → plain unpack with the original id):
  `KeepLocal` → nothing written, `sessions_kept`. `KeepBoth` → today's fresh-id copy. `Overwrite` → (1) every local
  copy is saved with `Omp::pack_session(<copy>, <safety>/sessions/<id>[-k].tar)` (new; `omp session pack`, stdin null,
  terminal env removed, bounded like `unpack_session`; retried ≤ ~3 s while omp reports a live writer), the safety
  dir being the restore's `restore-safety/project-<stamp>/` (`report.safety_dir`); a failed pack → session failed,
  nothing deleted; (2) `Omp::delete_sessions` (headless omp, lease-guarded) removes every copy; (3) the backup is
  unpacked with the **original id**, must be `Created`. Any failure after a copy was deleted → each deleted copy is
  unpacked back from its safety tar with `--cwd` = its header cwd when that folder exists, else the restore target,
  and its mtime restored; the failure text says the local copy was put back (or names the safety tar if that failed).
  A live omp holding a copy makes the delete fail (`Live`) → session failed, local copy untouched.
- `deck-service`: `Mutation::ProjectApplyRestore { handle: u64, conflicts: BTreeMap<String, ConflictChoice>, excluded:
  BTreeSet<String>, stop: Vec<String> }`; the job calls `PreparedProjectRestore::leave_out_sessions(&excluded)`
  (drops those ids from `plan.sessions` and the manifest's items together, they stay index-aligned; unknown ids
  ignored), runs `lifecycle::kill_all(&ctx.backends, &stop, "restore")` and then the apply.
- `omp-deck` confirm step: a **Sessions** row ("N sessions" / "K of N sessions" / "none selected") with
  **Choose…**, which opens the shared session chooser as `SessionsTarget::Restore` ("Sessions to restore", rows
  from the plan's `SessionPlan`s with the backed-up age; Save sets `PlanView.excluded`). Left-out sessions are
  dropped from the conflicts, the problems list, the danger check and the apply's `conflicts`/`stop`; Restore is
  disabled when nothing would be written. A **"Sessions already here"** section when any restored plan session has
  `local`: an "All:" choice
  (Keep current / Overwrite / Keep both) and one row per conflict (title, backup age vs local age with a Newer
  badge on the newer side, the local copy's folder `~`-abbreviated when it differs from the target, Running badge)
  with its own three-way choice; default Keep current. Any Overwrite → danger box "N local session(s) will be
  replaced by the backup" + "Copies are saved to OmpDeck's restore-safety folder first; running ones are stopped
  and their tabs closed." On Confirm, `stop` = `session_kill_names(entry, true)` for each overwritten local copy.
  The result summary reports added / replaced / kept counts.

## Worktree sessions belong to their parent folder

User request (2026-10-26): a "New session in worktree…" session should live in the parent (primary repo) folder
while the work happens in the worktree; after the work is merged no worktree folder or dangling session/group
may remain. Facts (omp 18.13.1, sandbox-verified; `docs/notes/worktrees.md` "Relocation"): omp binds the tool cwd
to the session header `cwd`, so the session must run with cwd = worktree while working (no omp mode stores it as
folder A while tools run in B; `--session-dir` only moves the file, header cwd stays the worktree). omp's own
`/move <abs dir>` (live TUI, or `{"type":"prompt","message":"/move <dir>"}` over `--mode rpc --resume <path>`)
moves the jsonl + artifacts into `<dir>`'s bucket, rewrites header `cwd`, chdirs the process; no model call, no
message appended. `omp --resume <path>` never relocates a removed-worktree session by itself (only id-prefix
resumes of omp-named worktrees do), so OmpDeck relocates explicitly. Replaces the Wave 13 "worktree groups nest
under their primary repo" presentation and its "(removed)" groups.

- **deck-core** `Omp::relocate_session(&self, file: &Path, dest: &Path) -> Result<PathBuf, OmpError>`: headless
  `omp --mode rpc --resume <abs file>` with process cwd `dest` (stdin piped, terminal env removed like the other
  headless runs, `--no-extensions`), sends `/move <abs dest>` as a prompt, waits for the success response, returns
  the session's new path (`get_state`'s session file, else `<dest bucket>/<same file name>` verified to exist).
  `dest` must be an existing absolute directory without control characters. Header cwd already `dest` → `Ok(file)`
  without running omp. Live-writer refusal retried ≤ ~3 s; 60 s timeout, process tree killed. Blocking.
  A saved model omp cannot restore: see "Headless runs on a session whose model is gone".
- **deck-service**
  - `controller::Command::MoveTo { dest: PathBuf }` (`CommandKind::MoveTo`) → `Job::slash("Move to folder",
    "/move <dest>", Requires::Idle)`; rejected while busy, and when `dest` is relative or has control characters.
  - `Mutation::WorktreeRemove` gains `moved: Vec<SessionTarget>` (running sessions the client moved out with
    `MoveTo`; never stopped, skipped by the "another session still runs in this worktree" check, which otherwise
    uses each managed session's live cwd, else its launch cwd). The job kills `stop`, re-checks clean + merged
    (refused → nothing moved), relocates every session whose header cwd is inside the worktree
    (`deck_core::sessions::sessions_under`, fresh scan, stubs included) into `worktree.primary`; the first
    failure fails the job ("could not move a session of this worktree into <primary>: <why>; the worktree was
    kept"; sessions already moved stay in the primary), then `git worktree remove`.
  - `Mutation::RelocateSessions { files: Vec<PathBuf>, dest: PathBuf }` → `Done::Relocated(Vec<(PathBuf,
    Result<PathBuf, String>)>)` (old path → new path or error), one job, sequential.
- **omp-deck**
  - **Sidebar**: a worktree's sessions are ordinary rows of the primary repo's group (newest-first among the
    repo's own), each with a branch chip (git-branch icon + branch / folder name; "Finishing…" state); no nested
    worktree groups. A repo with only worktree sessions still gets its (synthetic) group. Worktree actions (Finish
    worktree, Cancel finishing, Remove worktree…, Open worktree folder, Copy worktree path) are in the session
    row / tab / "Open tabs" context menus of sessions in that worktree; the row hover shows Branch + Worktree path.
    Per-folder scope, filter (matches branch), active-tab expansion and "Move to new worktree…" gating keep working.
  - **Finish / Remove**: once removal is allowed (clean + merged, unchanged checks), every live omp tab whose live
    cwd is in the worktree gets `Command::MoveTo { dest: primary }` when idle; OmpDeck waits (≤ 30 s) until its
    live cwd / session file left the worktree (`track_relocations` then updates `tab.cwd`); those tabs keep running
    in the parent, are excluded from `stop` and sent as `moved`. Tabs that did not move (e.g. busy for 30 s) are
    stopped as before. Remove confirmation and toasts say the sessions move into the parent folder.
  - **Leftovers**: sessions whose header cwd is a removed worktree (`cfg.removed_worktrees`) and that are not
    running are relocated into the recorded primary with `RelocateSessions` once per run; the record is dropped when
    no session of it remains. Opening such a session first relocates it, then opens the new path in the primary.

### "Merged" covers squash and rebase merges (2026-10-26)

User: some repos squash-merge, some merge-commit; Finish/Remove must treat both equally.
- `deck_core::worktree::status(wt, base)`: `merged` = the worktree's work is contained in `base` **or** in base's
  upstream (`<base>@{upstream}`, e.g. `origin/main`, refreshed first by a best-effort `git fetch --quiet <remote>
  <branch>`: `GIT_TERMINAL_PROMPT=0`, ssh `BatchMode=yes`, ≤ 20 s, failure ignored). Contained = `HEAD` is an
  ancestor (regular merge / fast-forward), else `git merge-tree --write-tree <target> HEAD` exits 0 with a tree
  equal to `<target>^{tree}` (merging again changes nothing: squash / rebase / cherry-pick merges; later commits on
  the target are fine). Conflicts, errors or git < 2.38 (no `--write-tree`) → not contained (safe side). `ahead` =
  commits not in the target as before. `remove`'s final re-check before `git worktree remove` uses the same rule;
  branch deletion stays the CAS `update-ref -d <ref> <verified tip>` (works for squash-merged branches).

### Park a worktree before its PR is merged (2026-10-26)

User decisions: "Remove worktree…" on a worktree that is clean and **pushed** but not merged **parks** it: sessions
move into the parent, the folder is removed, the local branch is kept and OmpDeck **never deletes a parked
branch** (the user deletes local branches by hand). Both "Continue in worktree" and "Continue in main checkout"
exist. Unpushed or dirty work is still refused. Merged worktrees keep the Finish/Remove behavior (merged branch
deleted).

- **deck-core** (`worktree.rs`, `config.rs`)
  - `WorktreeStatus` gains `pushed: bool` (HEAD is an ancestor of the branch's upstream `<branch>@{upstream}`,
    else of `<remote>/<branch>` for the only/`origin` remote, after the same best-effort fetch as the merged rule;
    no upstream → false) and `upstream: Option<String>` (e.g. `origin/wt/x`).
  - `pub enum Removal { Merged { delete_branch: bool }, Park }`; `remove(wt, base, how: Removal)`: `Merged` as
    today; `Park` requires clean + `pushed` (new `Unsafe::NotPushed`; detached → `Unsafe::Detached`) and never
    touches the branch. `park_blockers(st) -> Vec<String>` beside `blockers`.
  - `add_existing(omp, repo, branch, dest) -> Result<(), WorktreeError>`: `omp worktree add -q -C <repo> <dest>
    <branch>` with the same clean-checkout overlay as `create` (branch must exist; git refuses when it is
    checked out elsewhere — surface its message).
  - `switch_branch(dir, branch) -> Result<(), WorktreeError>`: refuses a dirty checkout (`Unsafe::Dirty`, nothing
    run), then `git -C <dir> switch --no-guess -q <branch>` (never `--force`/`--discard-changes`).
  - `branch_state(primary, branch, base) -> BranchState { exists: bool, checked_out: Option<PathBuf>, merged: bool }`
    (`checked_out` from `git worktree list --porcelain`; `merged` = the squash-aware rule for the branch tip vs base /
    base upstream; `false` when it does not exist).
  - `config::ParkedBranch { primary: PathBuf, branch: String, base: String, sessions: Vec<String> /* ids */,
    parked_ms: u64 }`; `AppConfig.parked_branches: Vec<ParkedBranch>` (serde default, key = primary + branch).
- **deck-service**
  - `settings::Field::ParkedBranches(parked_branches) = Device`.
  - `Mutation::WorktreeRemove { worktree, base, how: Removal, stop, moved }` (replaces `delete_branch`); the job's
    pre-relocation check uses `blockers` for `Merged` and `park_blockers` for `Park`.
  - `Mutation::WorktreeAddExisting { repo, branch, dest }` → `Done::Path(dest)`; `Mutation::SwitchBranch { dir,
    branch }` → `Done::Unit`; `Query::BranchState { primary, branch, base }` → `Answer::BranchState(BranchState)`.
  - `Done::Removed { removed: Removed, sessions: Vec<String> }`: ids of the sessions the job relocated
    (`sessions_under` now returns `(path, id)`); the park record = these ∪ the moved tabs' session ids. `moved`
    targets are matched by session key only (the `/move` path fix starts a new controller generation); tabs are
    matched to sessions by session file name (omp's `/move` keeps it) and get `SetSessionPath` once they moved.
- **omp-deck**
  - **Remove worktree…**: merged → as today. Not merged but clean + pushed → "Park" confirm (branch, upstream,
    "the PR is not merged yet; the local branch is kept and never deleted by OmpDeck; sessions move into <parent>")
    → same relocation flow with `Removal::Park`; on success a `ParkedBranch` with the ids of every session of the
    worktree (scan before removal) is recorded. Otherwise refused with the reasons (push first / commit first).
  - Rows of parked sessions (id in a record): chip `parked · <branch>` (own hue); hover Branch / Base / "Parked —
    local branch kept"; when checked out in the primary: "checked out in the main checkout".
  - Row/tab menu on parked sessions: **Continue in worktree** (disabled with a reason while the branch is checked
    out somewhere): default location for the branch → `WorktreeAddExisting` → open tabs of the record's sessions get
    `MoveTo { dest: worktree }`, closed ones `RelocateSessions`, then the clicked session is opened/focused; records
    `worktree_bases[worktree] = base`, drops the park record. **Continue in main checkout**: `Query::BranchState`,
    confirm that lists the other running sessions in the main checkout ("they will see branch <b>"), `SwitchBranch
    (primary, branch)` (dirty → refused with the reason), then opens/focuses the session. **Switch main checkout
    back to <base>** when the branch is checked out in the primary (same confirm/refusal).
  - Record pruning (startup + every 10 min, worker): drop when the branch no longer exists, or when it is merged and
    not checked out anywhere. Never deletes a branch.
  - **Row hover buttons** (user, 2026-10-26): every worktree/park action of a row is also an icon button shown on
    hover of the eligible row (header-button style: size, outline pop, tooltip = menu label, disabled + reason):
    worktree rows → Finish worktree (Cancel finishing while finishing) + Remove worktree…; parked rows → Continue in
    worktree + Continue in main checkout (Switch main checkout back to <base> when checked out there). Same code
    path as the menu items; the age column yields to the buttons while hovered.

## Terminal file drops and separated panels (0.18.1+)

- **File drops** (`deck_term::input::encode_dropped_paths`, `TerminalView`): `RawInput::dropped_files` paste into the
  view under the pointer (the focused one when no pointer position is known) as space-separated paths, Unix
  backslash-escaped over omp's unescape set (whitespace, quotes, backslash, backtick and `()[]{}&;<>|?*!$`), Windows `"`-wrapped when needed;
  through the terminal's bracketed paste, blocked while input is held. `hovered_files` draw an accent outline.
  Wayland: `omp-deck` `file_drop.rs` binds `wl_data_device` (v≤3) on winit's display (separate queue + thread), accepts
  `text/uri-list` over the main surface, reads the list off-thread, and injects `PointerMoved` (surface px / zoom),
  `PointerGone` and `dropped_files` in `App::raw_input_hook`. X11/Windows come from winit.
- **Separated panels** (user, 2026-10-27; VS Code reference): `AppConfig.separated_panels` (default true,
  `Setting::SeparatedPanels`, Shared). `theme::set_separated` before `theme::apply`; `look()`/`look_of()` return
  `look::separated(look)`: Lines/Fade regions → `Region::Islands` with `island_gap` 4, `island_r` 8, `separated`
  (no drop shadow, no inner highlight, no Layered Depth cast, backdrop `pal.bar`); Islands/Frame styles unchanged.
  Neutral/Neon get the framed central panel too. Changes panel uses `skin::right_panel_frame` (Islands panel in every
  Islands look). Tab row stays full width (user choice). Settings → Appearance toggle + palette
  `layout.separated_panels`.

## Legacy TUI shortcuts removed (user, 2026-10-27)

- `session_actions::{Kind, Action}` lose `AgentHub` (Alt+A) and `Context` (`/context`): the status-bar ⋯ menu and the
  palette no longer open omp's TUI agent hub or context overlay (the agents dashboard and the context tooltip replace
  them). Supersedes the "Open omp's Agent Hub (TUI)" line of Wave 5 and the Agent hub / Context actions of the status bar.
- App menu (title bar ⋯): no "Usage…" (status-bar chip, status-bar ⋯ and Ctrl+Shift+U remain) and no top-level
  "Check for updates"; the omp submenu's check is labelled "Check for updates" ("Checking for updates…" while running).
- `confirm::Dialog.ctrl_enter_confirms`: Ctrl+Enter (consumed before the body, so the multiline editor never sees it)
  confirms; footer hint "Ctrl+Enter confirms". Used by the Handoff dialog.

## Custom agent configuration (Settings → Agents)

- `deck_core::agent_defs` reads and edits the task agents omp discovers (`task/discovery.ts`): the user dir
  `<agent dir>/agents/*.md` (`agent dir` = the sessions root's parent), per project the nearest
  `<ancestor>/.omp/agents/*.md` walking up from its cwd, and omp's built-ins. Precedence (omp's): project > user >
  plugins > bundled, so a file of a built-in's name replaces it. Extension/plugin agents are not listed.
  `discover(agent_dir, cwds)` → `Catalog{dirs, bare_roots, settings}`: the user `AgentDir` first (even when
  missing), then project dirs deduped and sorted; `bare_roots` = project cwds with no `.omp/agents` above them
  (where a new project agent would go: `<cwd>/.omp/agents`). Project dirs also include the existing
  `.omp/agents` of each cwd's subfolders (breadth-first, ≤ 3 levels below, ≤ 2000 directories read per cwd, not
  into hidden folders, `node_modules`, `target` or symlinks; omp's global `.omp` = `agent_dir`'s parent
  skipped). omp applies such a dir only to sessions started at or below its folder; the page says so.
- Built-ins: `Omp::bundled_agent_sources()` runs `omp agents unpack --dir <temp dir> --json` and reads back only
  the `written` files directly in that temp dir (removed afterwards); `bundled(&[(file, content)])` parses them
  like files into an `AgentDir{scope: Scope::Bundled}` under pseudo paths `omp:bundled/<file>` (`BUNDLED_PREFIX`,
  `is_bundled`), sorted. They are never written: every writer refuses those paths.
- Reading mirrors omp's `parseAgent`: CRLF normalized, leading HTML comments skipped, frontmatter up to the first
  `\n---`, trimmed body. `AgentFile.issue` says why omp skips a file (unreadable, no frontmatter, missing name or
  description, reserved `main`/`sub`, name already declared by an earlier file of the same dir). `revision` = first
  16 bytes of the content's SHA-256, hex.
- Edits are textual (`Edit::Model(Option<String>)`, `Edit::Body(String)`): a model change rewrites only the `model`
  entry (inserted after `description`, written JSON-quoted; `None` removes it), a body change replaces only the
  trimmed body. Every other byte, comments, key order and line endings included, is kept. `save(path, agent_dir,
  revision, edit)` refuses anything but an existing `*.md` directly in an agents dir (`is_agents_dir`: the user
  dir or any absolute `…/.omp/agents`; `NotAgentFile`), re-reads and refuses a moved revision (`Changed`, text
  `CHANGED_ON_DISK`, tested with `is_changed_error` by clients that only see the message), then replaces the file
  atomically (through a symlink to its target, keeping its permissions).
- `create(dir, agent_dir, name, content)` writes `<dir>/<name>.md` with `create_new`: `dir` must be an agents dir
  (`NotAgentsDir`) whose project root exists (the user dir is created if missing), `name` passes `check_name`
  (`[a-z0-9]` words joined by single hyphens, ≤ `NAME_MAX` = 64, not `main`/`sub`; `BadName`), and no file in
  `dir` may already declare it (`Exists`). `NewAgent{name, description, model, body}.content()` is omp's own
  `saveAgent` layout: JSON-quoted `name`/`description`/`model` frontmatter, a blank line, the trimmed body
  (frontmatter only when empty; empty description → `NoDescription`). `delete(path, agent_dir, revision)`: same
  path and revision checks as `save`.
- `Omp::agent_settings()` reads `task.agentModelOverrides`, `task.disabledAgents` and `modelRoles` (`omp config get
  --json`, side by side) into `AgentSettings`; override entries are kept whole, malformed ones included, so a write
  changes only the agent it names: `overrides_with(name, Option<&str>)` / `disabled_with(name, bool)` return the
  full new value for `OVERRIDES_KEY` / `DISABLED_KEY` (written with `Mutation::OmpSet`, as omp's `/agents` hub
  does). `role_model(alias)` resolves `@role`, `pi/role` and `@role:level` through `modelRoles` (`ROLES_KEY`).
  omp's model precedence: explicit request > config override > the agent's `model` > the spawning session's
  model, so an override hides the file's model; an explicit `:level` suffix beats `thinkingLevel`, which beats the
  role's level.
- Gateway (`PROTOCOL` unchanged): `Query::AgentDefs{projects}` → `Answer::AgentDefs(Catalog)` (discovery, the three
  config reads and the unpack in parallel; a failed unpack is the built-in dir's `error`). Mutations, serialized
  by one lock: `AgentEdit{path, revision, edit}` ("agent-edit") and `AgentCreate{dir, agent: NewAgent}`
  ("agent-create") → `Done::AgentFile(Box<AgentFile>)`; `AgentCustomize{dir, name}` ("agent-customize") unpacks
  the built-ins, copies the one omp loads as `name` verbatim through `create` → `Done::AgentFile` (no such
  built-in: `Refused`); `AgentDelete{path, revision}` ("agent-delete") → `Done::Unit`. `NotAgentFile` and
  `NotAgentsDir` are `Refused`, every other agent error `Failed`.
- UI (`agent_config.rs`, app glue `app/agent_config.rs`): Settings nav entry "Agents" at the top of the omp section
  (badge = files with unsaved prompt edits) and the palette command `settings.agents`. Rendered full height outside
  the settings scroll area (max 1600 px), without the omp search field. Projects = the sidebar groups' cwds. The
  page rereads the files whenever it is opened (the page or the Settings window on it) and on its refresh button.
  - Header: "New agent" opens the create dialog. List: filter box (name, description, model, file name,
    "built-in"); a "User" group, one per project folder (with their path) and "Built-in" last; a "+" on the user
    and project groups opens the dialog for that location. Rows show the model (or the overriding one; roles as
    `@smol · <model>`) and glyphs for issue, disabled, override, replaced built-in and unsaved edits. A selection
    made by the page (a new file, what a delete gives way to, "Show it") is scrolled into view.
  - Enabled switch (every agent): writes `task.disabledAgents` with or without its name.
  - Model: a chip opening `model_picker::show` (the status bar's dropdown; `PickerInput.unset` is its "no current
    model" text). Custom agents: a pick writes `selector[:level]` to the file, keeping the agent's level when the
    new model supports it; effort pills re-level the current model; × removes `model`. Built-ins: a pick writes
    `task.agentModelOverrides[name]`, ↶ removes it (omp's default applies). Fallback lists show as written and
    mark no model current. Reload, stars and provider filter are the app's shared ones.
  - Override notice on custom agents: "Remove override" writes `task.agentModelOverrides` without this agent.
    Settings writes update the omp settings row, toast, and reread.
  - Built-in pane: read-only prompt, "replaced by" banner with "Show it" when a user (everywhere) or project file
    (there) of its name exists, and "Customize ▾": one entry per location (user, each project), disabled where a
    file already declares the name; the copy is selected once listed.
  - Create dialog (`agent_config/create.rs`): name (live `check_name`, clash with the location's files, note when
    it replaces a user agent or a built-in), location (user, every project folder, those without `.omp/agents`
    included), description (required), optional prompt; Ctrl+Enter creates. A refusal stays in the dialog; the
    new file is selected once listed and its model is picked in the editor.
  - Delete (custom agents): asks first, saying what applies afterwards (the user agent of that name in the
    project, else the built-in, else nothing) and selects it after the reread.
  - System prompt: monospace editor per file, Save / Revert, Ctrl+S. Drafts live per file for the app's lifetime;
    a reread keeps dirty drafts and, when the file moved on under one, shows "The file changed on disk…" with
    "Keep my edits" (rebase onto the disk revision; saving then replaces only the prompt) / "Use the file". A save
    that loses the race rereads and shows that choice (info toast); a lost model pick is an error notice.
  - Changes apply to the next task an agent runs, in running sessions too (omp rediscovers agents per spawn and
    watches its config).
- `omp_settings::split_level` is the shared `provider/id:level` splitter (`auto` and omp's levels);
  `widgets::card_frame` is `card`'s surface without a caption.

## Settings is a window (user, 2026-10-27)

- `Tab::Settings` is gone: Settings opens as an overlay window like the session tree, Usage and Sessions windows
  (scrim + `egui::Window`, title bar off, `card::chrome`, resizable/movable, default 94 % × 92 % of the screen
  clamped to 860–1800 × 520–1300, min 760 × 440). It covers the sidebar and the tab strip; the tabs and the active
  tab are untouched, so closing it returns to the tab that was active.
- `settings_page::window(ctx, state, input, blocked) -> Vec<SettingsAction>` (replaces `show(ui, …)`): header row
  (gear tile, "Settings", ✕ → `SettingsAction::Close`) over the nav rail and the content, both rounded panes.
  `SettingsState::opened()` releases keyboard focus held outside the window (the terminal) on its next frame and
  rereads the agents when the Agents page is selected. Agents page width cap 1200 → 1600 px.
- Close: ✕, a click on the scrim, or Esc when, at the start of the frame, no widget had focus (a text field being
  edited lets go first), no menu/popup and no egui modal was open, and the key is still unconsumed after the page and
  its dialogs were drawn. `blocked` (app dialogs, palette, Sessions/Usage/tree windows, agent popup) disables Esc and
  the scrim click.
- App: `settings_open: bool`; `open_settings()` (no-op while open) / `close_settings()` (returns focus to the
  terminal). `modal_open()` includes it (no palette, tab switching or split shortcuts behind it); the terminal does not
  take focus back and its input is held while it is open (`hold_input_during_modals`). Drawn right after the central
  panel, so the other windows and dialogs stack above it. `SettingsAction::InstallOmp` closes it before opening the
  installer tab. The title-bar gear shows active while it is open; the quick switcher no longer lists a Settings tab.

## Backup destinations: Google Drive or an FTP/FTPS/SFTP server (deck-core)

- Module `deck_core::gdrive` is now `deck_core::backup`: `archive`, `project` and the shared `Service` logic at the
  root; `backup::drive` (`Account`, `AccountStore`, `Credentials`, `Endpoints`, `LoginFlow`, `LOGIN_TIMEOUT`,
  `SCOPES`; private `client` = Drive v3, `oauth`); `backup::server` (FTP/FTPS/SFTP); private `remote` (the
  `Remote` trait every operation goes through, `BackupFile`, `is_config_backup`/`is_project_backup`, `to_delete`).
- `pub enum Destination { #[default] Drive, Server }` (serde: `"Drive"`, `"Server"`);
  `AppConfig.backup_destination: Destination` (default Drive). One destination is active at a time.
- `Service { creds: Option<Credentials> /* None = Drive unavailable */, endpoints, store: AccountStore,
  server_store: ServerStore, destination, agent_dir, safety_root, cache_root }`; `Service::new(Option<Credentials>,
  agent_dir)` (Drive active); `with_destination(Destination) -> Service` (clone). `backup`, `list`,
  `prepare_restore`, `apply_restore`, `delete_backup`, `backup_project`, `list_projects`, `prepare_project_restore`,
  `apply_project_restore`, `delete_project_backup`, `project_state` act on `destination`. Without a linked
  destination: Drive → `NotSignedIn` (`DriveUnavailable` when `creds` is `None`), Server → `NoServer`.
- State per destination, all under `config_dir()`, mode 0600: Drive `google-drive.json` + `project-sync.json`
  (unchanged); Server `backup-server.json` (`ServerAccount { config, last_backup, synced_fingerprint }`, holds the
  password) + `project-sync-server.json`. Switching destinations never reads the other's sync state, so the first
  pass after a switch uploads. `server_connect` keeps `last_backup`/`synced_fingerprint` and the project state only
  when protocol, host, port, user and folder are unchanged; otherwise both reset. `server_forget` deletes both server
  files and nothing on the server.
- `server::{Protocol { Ftp, Ftps /* explicit AUTH TLS */, Sftp }, ServerAuth { Anonymous /* FTP/FTPS */,
  Password { user, password }, Key { user, key_path, passphrase } /* SFTP */ } /* serde tag "kind" */,
  ServerConfig { protocol, host, port /* 0 = 21/22 */, auth, folder /* "" = DEFAULT_FOLDER "omp-deck-backups",
  relative to the login dir unless it starts with "/" */, pinned: Option<String> }, ServerAccount, ServerStore}`.
  `ServerConfig::normalized()` → `InvalidServer` for impossible combinations; `label()` = `scheme://host[:port]`.
  `Debug` of `ServerAuth` redacts secrets.
- `Service::server_connect(ServerConfig) -> Result<ServerAccount>`: normalize, connect, log in, create the folder,
  write + rename + delete a probe file, then save. Nothing is saved on failure. `server_account()` reads the file.
- Trust on first use: `Error::UntrustedServer { fingerprint }` when nothing is pinned (SFTP: any host key; FTPS: a
  certificate the WebPKI roots reject) — the UI shows the fingerprint and retries with `pinned = Some(fingerprint)`.
  `Error::ServerChanged { pinned, presented }` when the server shows another key/certificate than the pinned one.
  SFTP fingerprint = OpenSSH `SHA256:<base64>` (`ssh-keygen -l`); FTPS = `SHA256:` + uppercase colon hex of the leaf
  DER (`openssl x509 -fingerprint -sha256`). A pinned FTPS certificate is accepted on an exact match only (no
  WebPKI, name or expiry check). Other server failures are `Error::Server(String)`, worded for the user.
- Server folder layout: each backup = `<name>.tar.gz` + sidecar `<name>.tar.gz.json`
  (`{"created": RFC 3339, "size", "props"}` = Drive's `createdTime`/`size`/`appProperties`). Both are uploaded as
  `.part` and renamed, archive first; a failed or cancelled upload removes its parts. `BackupFile.id` = the archive
  name. Listing needs the sidecar; only `omp-backup-*`/`omp-project-*` `.tar.gz` names with no `/`, `\`, `..` or
  control characters are valid ids; other files in the folder are never listed, pruned or deleted. Delete removes
  the sidecar, then the archive; a missing file counts as deleted. Retention (30 config, 3 per host+project) and
  the delete safety checks are the Drive rules.
- Transports (blocking, on the caller's worker thread; connect 15 s, stall 60 s): FTP/FTPS via `suppaftp` 12.2
  (`rustls-ring`), passive mode with the data connection dialled to the control address, binary type; SFTP via
  `russh` 0.65 (`ring`) + `russh-sftp` 3 on a private current-thread tokio runtime. No OpenSSL / aws-lc.
- Accepted advisory (`deny.toml`): RUSTSEC-2023-0071 (Marvin, `rsa` timing side channel; no fixed release). It comes
  in through russh's `rsa` feature, which RSA user keys and host keys need. The only private-key operation is the
  client's single user-auth signature per login, sent to a server the user configured whose host key is pinned on first
  use. Host-key verification uses public-key operations only. Marvin needs an attacker timing many private-key
  operations, which this one-signature-per-login pattern does not offer. Dropping the feature would break RSA-key
  logins.
- Wired into the gateway and the GUI in 0.20.0 (next section). The gateway's `Service` reads `google-drive.json` and
  `backup-server.json` from the served profile's `app_root()`. That is `config_dir()` for the default profile; an
  explicit `--settings` profile keeps its own on every platform, since Windows' config dir ignores the environment.

## Backup destinations in the gateway and the GUI (0.20.0)

- Protocol (`PROTOCOL` stays 1; the 0.20.0 gateway version makes a newer GUI replace an older gateway):
  - `Topic::Drive`/`TopicValue::Drive(DriveView)` → `Topic::Backup`/`TopicValue::Backup(BackupView)`;
    `StateCache.backup` (always on). `BackupView { destination, drive_available, drive_signed_in, drive_email,
    server: Option<ServerView>, last_backup /* active destination */, busy /* LaneJob since 0.27.3: see "Backup
    activity chip" */, last_error
    /* automatic backup at the active destination */, last_auto_unix_ms }`, `linked()`, `place()`.
  - `ServerView { protocol, host, port /* effective */, user /* None = anonymous */, key_path, folder, pinned:
    bool, label }` = `ServerView::of(&ServerAccount)`: never the password or passphrase.
  - Renamed (they act on the active destination): queries `BackupList`, `ProjectBackups`, `ProjectSyncState`,
    `ProjectMeasure { project }` (same `Answer` names); mutations `Backup { force }`, `PrepareRestore(BackupFile)`,
    `ApplyRestore(u64)`, `DiscardRestore(u64)`, `DeleteBackup(BackupFile)` (journal keys `backup`,
    `prepare-restore`, `restore`, `discard-restore`, `delete-backup`); `Done::{Backup, Prepared { handle, plan },
    Restored}`. Google-only ops keep their names: `DriveLoginBegin/Finish/Cancel`, `DriveSignOut`,
    `Done::{DriveLogin, DriveAccount}`.
  - `Mutation::ServerConnect { config: ServerConfig, keep_secret: bool }` (`server-connect`) →
    `Done::ServerConnect(ServerConnectOutcome::{Connected(ServerView), Untrusted { fingerprint }, Changed { pinned,
    presented }})`: trust answers are results, not errors. Before connecting, `jobs::inherit` fills from the saved
    server when protocol, host (case-insensitive) and effective port match: a missing `pinned`, and with
    `keep_secret` an empty password / missing passphrase for the same trimmed user. Remove + add again drops both.
  - `Mutation::ServerForget` (`server-forget`): deletes the local server files only.
- Engine: one backup lane for every destination (`backup_lane`; login finish, sign-out, backup, restores, deletes,
  project jobs, `ServerConnect`, `ServerForget`); refusal "Another backup job is running (…); try again.".
  `Service` is always built (`Credentials::detect()` may be `None`); jobs use `service.with_destination(
  cfg.backup_destination)`. Schedules arm per `(destination, linked)` and re-arm on a change; a destination switch
  clears the shown error; an automatic failure is recorded only while its destination is still active.
- Settings: `BackupDestination(backup_destination: Destination)`, `Shared`; the GUI switches it through the
  settings path like any other shared field.
- GUI: `backup_view.rs` (was `drive_view.rs`) — `BackupCard { destination, drive: DriveAccount, server, place,
  last, interval, busy, picker }`, `BackupAction`, `ServerForm` (kept in `SettingsState.server_form`); the card
  shows a "Back up to" picker (Drive disabled with a reason when unavailable), the Drive rows or the server
  summary/form (protocol FTP/FTPS/SFTP, plain-FTP warning, host, port, anonymous, user, password or key file with
  Browse… = `transfer::pick_file`, passphrase, folder), the trust dialog with the fingerprint, then the shared
  schedule/backup/restore/manage rows. `app/backup.rs` (was `app/drive.rs`, `BackupUi`). Dialogs, toasts, the
  sidebar `BackupMenu { place, off }` and the palette (`project.backup`, `project.restore`, `backup.now`,
  `backup.restore`, `backup.manage`; `sync.*` unchanged) name the active destination; the Sync page's strip shows
  the server or a "Backup settings…" button.

## Native chat view (TSP) step 1: protocol core + host terminal (user, 2026-11-01)

Facts: `docs/notes/tsp.md` (read first). User decisions: build omp's native (TSP) view in OmpDeck in three steps
(1 protocol core + host, 2 egui renderer, 3 detach/reattach replay); the chat view exists **only on the OmpDeck
session host** (tmux cannot carry TSP); keep omp's own composer (drive it with `edit`/`send` events, never a private
text box). Step 1 ships no GUI.

### New crate `crates/deck-tsp` (lib; depends on nothing of ours)
Deps: serde, serde_json, thiserror, log, sha2, base64 (workspace). Pure, no threads, no I/O, no clocks of its own
(callers pass `Instant`). Wire types follow omp **v18.15.0** `packages/wire/src/tsp.ts` (fetch the tag; cite it in a
module comment). Unknown verbs/fields/kinds/ops are tolerated, never fatal.
- `wire`: `Node { id: String, k: String, p: serde_json::Map<String, Value> /* default empty */, c: Vec<Node> }`,
  `Op` (all ops of the tag + `Unknown(Value)`), `Frame { sf, s: u64, ops }`, `Open`, `Close`, hello `Query`/`Reply`,
  `Event` (every event kind of the tag; serialize-only is fine for kinds the terminal never sends).
- `stream::Splitter`: incremental scanner over PTY **output** bytes; `feed(&mut self, bytes, now: Instant) ->
  Vec<Message>` where `Message { verb: Verb, params: Vec<(String, String)>, body: Vec<u8> }` (body reassembled from
  `c`/`m` chunks). Passive: never alters or consumes the stream (callers still feed alacritty). Handles sequences
  split at any byte, ignores non-`tsp;` APC (kitty `G`), drops a chunk sequence on interruption or after 1 s idle,
  caps one APC at 262 144 bytes and a reassembled body at 16 MiB + base64 overhead (oversize ⇒ dropped, logged).
- `document::Document`: per-surface trees from `o`/`f`/`x`/`s`/`b` messages; `apply(&mut self, &Message) ->
  Applied { acks: Vec<(String /*sf*/, u64 /*s*/)>, errors: Vec<Event> }` (one `error` event per rejected op with its
  index; the rest of the frame still applies). `splice` uses UTF-16 offsets. Blobs verified (sha256 id) and kept
  under a byte cap (LRU, 64 MiB). `Serialize` for the whole document (blobs as `{id, mime, len}` only).
- `terminal::Responder`: the terminal side. `Responder::new(TermInfo { cols, dark, reduce_motion, hour12, input:
  InputEncoding::{Apc, Osc877} })`; `on_output(&mut self, bytes, now) -> Vec<u8>` = scan + apply + the bytes to
  write to the child's input, in order: hello reply (to the `hello` query; kinds = the tag's `TSP_KINDS` minus
  `json`, features limited to what this crate honours — decide from the spec and document), `blobs` query replies,
  one coalesced `ack` per surface per call, error events. `resize(cols)` / `theme(dark)` return the matching event
  bytes only once hello was answered (nothing before). `encode_event(&Event, InputEncoding) -> Vec<u8>` for the GUI
  later. `document(&self) -> &Document`, `live(&self) -> bool` (hello answered).

### deck-host
- `SessionSpec` gains `#[serde(default)] pub tsp: bool` (old specs ⇒ classic). Only `tsp: true` sessions answer
  hello; classic sessions are byte-for-byte unchanged.
- `Core` gains `tsp: Option<deck_tsp::Responder>` (Unix `InputEncoding::Apc`, Windows `Osc877`). `Core::feed`:
  `processor.advance` → `scanner.advance` → `tsp.on_output` appended to `replies` → `answer_queries` (so the hello
  reply precedes the DA1 reply of the same chunk). Acks are sent attached or not. PTY resize ⇒ `resize` event;
  palette change ⇒ `theme` event when darkness flips (dark = client palette bg luminance < 0.5; default dark).
- Protocol (additive, `PROTOCOL` stays 1): `Kind::TspPeek = 0x0c` (client → daemon, no payload), answered on the
  same connection with `Snapshot`… `SnapshotEnd` whose concatenated bytes are the document JSON, or `Error("not a
  TSP session")`. Client fn `tsp_peek(ns, name) -> Result<serde_json::Value>`.
- CLI `omp-deck-host tsp <name> [--follow]`: prints the document as an indented outline (surface, region, `k`,
  `p.role`, ≤ 80 chars of text) — the step-1 debug view; `--follow` re-peeks every 500 ms and reprints on change.

### Acceptance (step 1)
- Unit (deck-tsp): splitter at every split offset, interrupted/idle chunk drop, caps, kitty APC ignored; every op incl.
  UTF-16 `splice` on surrogate pairs, `set` null delete, `move`, rejected op ⇒ `error` with index while later ops
  apply; responder emits hello reply then acks, nothing before hello; fixtures recorded from real omp 18.15.0 via
  `PI_TUI_TSP_RECORD` (committed under `crates/deck-tsp/tests/fixtures/`, scrubbed of home/user/host names) replay
  into a document whose final tree contains the composer `editor` and the streamed assistant text.
- Host (no omp): a test child writes hello APC + `ESC[c` and echoes its input: the hello reply arrives before the
  DA1 reply; a `tsp: false` session gets DA1 only.
- Live (real omp 18.15.0 + the scripted fake model, sandbox agent dir, `omp-deck-test-*` namespace; lives in
  `crates/deck-service/tests/` to reuse `support::fake_model`): a `tsp: true` host session goes native; a `send`
  event submits a prompt; the reply streams (≥ 2 frames grow the assistant text); `tsp_peek` shows it; then with no
  client attached a second prompt (sent via a short attach + detach) completes and appears in the peeked document
  (proves detached acking, no "stopped acknowledging" stall in omp's log).

### Step 1 as built (2026-11-02)
- deck-tsp: `stream::{Splitter::{new, feed, feed_into}, Message, Verb, encode_message, encode_chunked}`,
  `wire::{Node, Op, Frame, Open, Close, Event, Query, Reply, KINDS}` (45 kinds at v18.15.0),
  `document::{Document::{apply, surfaces, surface, inline, blobs_have}, Surface, NodeRef, OpError}`,
  `terminal::{Responder::{new, on_output, resize, theme, motion, document, live, program, info}, TermInfo,
  InputEncoding::{Apc, Osc877, native}, encode_event, encode_reply, hello_reply, FEATURES}`.
- Hello reply: `term:"omp-deck"`, kinds = KINDS minus `json` and `media` (0.25.1: omp then sends tool-result images as
  blob-backed `image` nodes instead of path-only `media`, which also works for remote hosts), features
  `["blobs","settle","adopt","reduce-motion"]`
  (only what the crate honours; `dock`/`aside`/`scroll`/`styles`/`flow` are renderer decisions for step 2),
  `apc:65536`, `credits:2`.
- deck-host: `SessionSpec.tsp`, `Kind::TspPeek = 0x0c`, `tsp_peek`, CLI `new … --tsp`, `tsp <name> [--follow]`.
  deck-core `mux` and deck-service `host_remote` pass `tsp: false` (classic sessions unchanged).
- omp only probes outside tmux: TSP sessions need `host_env` (removes `TMUX`/`TMUX_PANE`/…).
- Proof: `crates/deck-tsp/tests/replay.rs` (real omp 18.15.0 recording, any chunking ⇒ identical document and the
  recorded acks), `crates/deck-host/tests/tsp_host.rs` (hello before DA1, detached acks, classic untouched),
  `crates/deck-service/tests/tsp_live.rs` (real omp + fake model: native, `send`, streaming, detached turns, tool turn).
  Windows: xwin clippy only.

## Native chat view (TSP) step 2: chat view (user, 2026-11-02)

User: "move onto next step, the chat view must be elegant and beautiful". The visual direction is chosen by the
user from mockups (`~/omp-deck-chat-mockups/`); this section fixes data, input, launch and persistence. Research:
`/tmp/omp-chat/tsp-catalog.md` (what omp emits per kind/role), plumbing map below. The late-join replay originally
planned as step 3 is a prerequisite here (the GUI frontend always joins after the gateway owner, the owner may join
the host after omp's first frames), so it lands in step 2; step 3 is reduced to polish found in use.

### Data: mirror + replay
- **Single answerer stays the host.** Nothing outside deck-host may reply/ack (`Responder` is host-only); every other
  copy of the document is a passive mirror.
- deck-tsp:
  - `Splitter::is_idle(&self) -> bool` (no APC in progress and no chunk sequence pending).
  - `Document::apply` takes the receive time (`apply(&mut self, &Message, now: Instant)`; `Responder` passes its
    `now`) and stamps each node with the time its props/text last changed: `NodeRef::changed_at() -> Instant`.
  - `Document::revision() -> u64`, bumped by every applied message that changed anything.
  - Program hello: the document remembers the program's last `hello` query (`Document::program() ->
    Option<&Program>`; `Responder::program` reads it from there).
  - `Document::replay(&self, now: Instant) -> Vec<u8>`: program→terminal APC bytes (`encode_chunked`, apc 65 536)
    that rebuild an equal document in a fresh `Mirror`: the program's hello query, then per open surface `o`, `s`
    stylesheets, one `f` of `add` ops (regions + subtrees in order, `seq` = the surface's last seq), `settle`s,
    `focus`; retained blobs as `b`. Timers stay truthful: `age` props of unstopped `elapsed` nodes and of running
    `tool`/`agent` nodes are advanced by `now - changed_at` in the replayed props.
  - `mirror::Mirror { feed(&mut self, bytes, now) -> bool /* revision changed */, document(), is_idle(), live() /*
    an open inline surface with role omp.session */, reset() }` = `Splitter` + `Document`, never produces bytes.
  - Equality test: for the 18.15.0 fixture at every message boundary, `Mirror` fed `replay()` serializes equal to the
    source document (except timer props, compared separately).
- deck-host: `Core::snapshot` appends `tsp.document().replay(now)` after the VT replay when the session is TSP and
  live (covers attach, observe, Peek and exit-linger). vte ignores APC, so the grid is unchanged.
- deck-term (`OutputScan`): a `Mirror` beside the kitty scanner, fed in `OutputScan::feed`, rebuilt in `reset`;
  `Engine::snapshot` appends `mirror.document().replay(now)` after the grid and before the unfinished-sequence
  prefix; `Engine::ready` also waits while the mirror is not idle (a join mid-chunk-sequence would lose a frame).
  Shared with the UI without the engine lock: `Terminal::tsp(&self) -> TspHandle` (cloneable) with
  `revision() -> u64` (atomic), `live() -> bool`, `with<R>(&self, f: impl FnOnce(&Document) -> R) -> R` (short
  mutex; the output thread holds it only while applying one message). Repaint rides the existing `Wakeup`.
- deck-term input: `Terminal::send_tsp(&self, &deck_tsp::wire::Event) -> Result<(), TspRefused>` encodes with
  `encode_event(.., InputEncoding::native())` and goes through the same checked path as user input; refused (typed:
  `NotLive`, `Held`, `ReadOnly`, `Exited`, `Detached`) instead of silently dropped, so the UI can show it. Key
  presses for omp's composer use the existing key encoders/`Terminal::write` (omp owns the editor text; it answers
  with `text`/`splice`/`set`).

### Launch and persistence
- deck-core `AppConfig.session_view: SessionView { Terminal (default), Chat }` (`#[serde(default)]`): how new tabs
  open. Shared settings field through `SettingsService` like other shared fields.
- `TabState.view: SessionView` (`#[serde(default)]`): written from the tab, used when a restore has to create the
  session again (an alive session keeps whatever mode it was created with).
- deck-service gateway `protocol::LaunchSpec.view: SessionView` (`#[serde(default)]`). In `prepare`, `Chat` launches
  on the **host** backend whenever it is available, regardless of `BackendChoice` (tmux cannot carry TSP), and sets
  `SessionSpec.tsp = true`; host unavailable ⇒ launched as Terminal and the outcome says so
  (`LaunchOutcome`/`Done` carries the effective view). Every other `LaunchSpec` constructor passes the view it means
  (restart/restore/worktree/mobile keep the tab's current view; mobile launches use `AppConfig.session_view`).
- Switching an open tab between views = restart of the omp process in the other mode (`omp --resume <file>`), idle
  only, busy warning, same path as Restart session; the tab keeps its place.
- `ControllerInfo.view: SessionView` (effective; from the host spec) so GUI/phone can tell.

### GUI (omp-deck)
- One dispatch in `show_terminal` and `show_split`: a tab whose `Terminal::tsp().live()` shows `chat_view::ChatView`,
  else `TerminalView`. Chat view keeps the wrapper duties: `Terminal::resize` (cols from the chat column width in
  the terminal font, rows from the pane) and `set_focused`, `focus_pending`/`terminal_focused` bookkeeping, split
  focus border, visible-for-notifications.
- Renders the inline surface: `main` as a scrolling transcript (stick-to-bottom while at bottom, "jump to latest"
  pill otherwise), `dock` as the composer area, `layer` as overlays/pickers/toasts. Follows the active OmpDeck style
  (all 18; colors from the theme, not omp's palette); omp `tone`s map onto theme colors. Markdown via the existing
  styled markdown renderer where it fits; code/diff/ansi blocks in the terminal font. No allocation per frame per
  node beyond egui layout; cache laid-out jobs by (node id, revision).
  The renderer's snapshot shares immutable node properties with the terminal mirror; document edits
  copy on write, so rendering never needs to hold the mirror lock or duplicate settled payloads.
- Composer = omp's `editor` node rendered natively (text, cursor, selection, placeholder, ghost); keys go to omp as
  PTY bytes; paste through `paste_bytes`; send button/Enter per omp (`submit`); every clickable node sends the
  event its `actions` declare (`toggle`/`select`/`activate`/`action`/`change`); `copy`/`open`/`zoom` local.
- Menus: session row + tab menus "Open in chat view"/"Open in terminal" (+ "Switch to chat/terminal view" on open
  tabs), Settings → General "Open sessions in", palette commands; a hover button on session rows for the
  non-default view (project rule: context actions also as hover buttons).

### Mirror as built (TspMirror, 2026-11-02)
- Beyond the sketch: `Splitter::resume_bytes` / `Responder::resume_bytes` (the host appends them after the replay so a
  client attaching mid chunk sequence still gets that frame); `Document::set_program`; `HostInfo.tsp: bool`
  (`#[serde(default)]`); `Engine::join_split` (a join waiting on a non-idle mirror splits at the next ESC);
  `TspHandle::revision` stays monotonic across snapshot resets. `deck_tsp::Program` lives in `document`.
- `send_tsp` checks only the local terminal; an owner's later refusal of a frontend's bytes is asynchronous
  (debug-logged). A stalled chunk sequence expires only when more bytes arrive.
- Proof: `deck-tsp/tests/mirror.rs` (replay equality at every fixture boundary), `deck-host/tests/tsp_host.rs`,
  deck-term frontend/remote tests, `deck-service/tests/tsp_mirror_live.rs` (real omp late joiner equal + send streams).

### Visual direction (user, 2026-11-02): "F with A conversation style"
Mockups `~/omp-deck-chat-mockups/F-signal-edge.png` + `A-conversation.png` (round 3; HTML beside them holds exact
CSS). Structure from **A**: user turns right-aligned bubbles (max ~70% width) with avatar initials and time;
assistant prose unboxed on the left under a small `omp · <model>` byline; tools inline in document order as
cards; composer floats detached from the bottom edge with a shadow. Visual language from **F**: slanted
(parallelogram) edges on user bubbles' and tool cards' headers, cyan→violet accent-pair gradient hairlines,
the running tool glows (animated, respects reduce-motion), glass-like elevated composer with a gradient outline.
Type: prose 15 px / 1.6 (proportional UI face), mono 12.5–13 px (terminal font), labels ≥ 11 px; measure ≤ ~880 px
centered; Blueprint by default but colors come from the active style (all 18 styles, light included).
The composer shares the transcript's width. On the working line, reserve space for Stop and
elide long status text before layout so it cannot displace the Todo chip or widen the composer.
Default view stays **Terminal**; chat is opt-in (user).

### Step 2 as built (2026-11-02)
- **Run state** (smoke found omp drops the `π` title under TSP; its state channel is OSC 7501, `run-status.ts`):
  `deck_host::{RunState, RunPhase, BlockedKind, TspFacts, run_state::{RunStateScanner, Report, parse_osc,
  encode_report}}` (re-exported by deck-term); held report replayed in host + engine snapshots; `HostInfo.run_state`,
  `HostInfo.tsp_facts`; `Terminal::run_state()`; `Mux::pane_status() -> PaneStatus { title, run_state, tsp_facts }`
  replaces `pane_titles`; `RunningSession.{run_state, tsp_facts}`. One precedence everywhere:
  `Activity::derive(run_state, title, tsp_facts)` / `Activity::of_terminal(&Terminal)` = OSC 7501 report > `π` title
  > TSP document (dock `omp.working` ⇒ Busy, `omp.editor.ask*` ⇒ Attention, sendable composer ⇒ Idle) > Unknown
  (omp ≥ 19's ask is a transcript card, not a dock role: its Attention comes from the report's `blocked`);
  Working ⇒ Busy, Blocked ⇒ Attention, Idle/Done/Error ⇒ Idle. tmux sessions keep titles (tmux drops unknown OSC).
  Gate: `deck-service/tests/tsp_run_state_live.rs`.
- **Launch**: `Backends::for_launch`; `Mutation::Restart { target, view: Option<SessionView> }`, `Done::Session(target,
  view)`; restart placement via `LaunchJob.owner` (`Owner`), a restart that changes backend (tmux → host for Chat)
  changes the session key; `ControllerInfo.view`, `ManifestEntry.view`; mobile/worktree opens use
  `AppConfig.session_view`. Gate: `deck-service/tests/chat_launch.rs`.
- **GUI**: `omp-deck/src/chat_view/` (`ChatView::{new, id_salt, font_size, show} -> ChatResponse { response,
  open_url, refused }`), dispatch in `show_terminal` and `show_split` on `tsp().live()`; non-default
  open/new menu entries + row hover button, "Switch to chat/terminal view" (idle only, confirm), Settings → General
  "Open sessions in", palette "View: Switch to …", toast when a Chat launch fell back to Terminal.
  Chat links: `file://` hrefs (tool path targets) decode to a local path opened with the platform opener on the chat
  path only (`is_openable_url` unchanged). TSP-live tabs/panes show a chat glyph. Running sessions without a tab offer
  plain **Open** (attach keeps the session's real mode). Keyboard: `Terminal::route_keyboard` is the one routine both
  `TerminalView` and `ChatView` use (win32 modifier sync, repeats/releases, IME preedit via `Terminal::preedit`).
  `TspHandle::{epoch, with_stamp}`: the view re-syncs on (epoch, revision), never on the document's own revision.
  Exited sessions show `[process exited: <code>]` in place of the composer; caret blink only while composer + window
  are focused (≤ 20 s after the last input); `ChatState` swept after 15 min unseen.
- **Activity publish**: the gateway republishes `Topic::Controllers` when `ctl.activity()` changes
  (`Managed.published_activity`), not only on title change (gate `tsp_run_state_gateway_live.rs`). Child exit and RIS
  clear the held run state; an exited terminal's `Activity::of_terminal` is `Unknown`.
- **Injection under TSP** (`deck_service::inject`): when `terminal.tsp().live()`, composer state comes from the mirrored
  document (`composer::TspComposer::of`: dock `editor` with `sendable` + surface focus; ask dialog/no focus ⇒ `Missing`;
  draft text, chips, autocomplete open, `can_send` = hello lists `send`), passed as `Env.tsp`. Slash commands and idle
  Send go as one TSP `send` event (`Write::Send`, `Terminal::inject_tsp` = `send_tsp` minus the input-hold check);
  a confirmed draft is displaced into omp's recall history (no Ctrl+C). Insert/Steer/FollowUp/attachments/Stop/hotkeys
  keep the PTY path and observe the document. No `send` in hello ⇒ PTY path for everything. A refused `Write::Send`
  ends `Aborted`, never delivered. Gate `tsp_inject_live.rs`.
- **Replay**: `Document::replay_with(now, ReplayBlobs::{Referenced, None})`; attach/observe replay only blobs a live node
  references, Peek none (a blob sent before an attach and referenced only later is missing in that client — accepted).
  `Splitter::resume_bytes(now, out)` carries skipping + sequence age (`x-resume-skip`, `x-resume-age`); a join waiting
  on an abandoned chunk sequence completes after `CHUNK_IDLE` (`tsp-expiry` wake). Queued restores keep their real
  backend in the manifest (`Owner::Restored`). `PROTOCOL` stays 1: gateway and clients are replaced together.

## Native chat view (TSP) step 3: polish (user, 2026-11-02: "fix those limits elegantly")
Removes the step-2 known limits. Shared interfaces:
- **Toast ring** (`deck-tsp`): omp appends a `toast` to `main` and deletes it in the next frame, so a GUI can miss it.
  `Document::apply` records every created `toast` node into a bounded ring (≤ 8):
  `Document::toasts(now) -> impl Iterator<Item = &ToastRecord>`, `ToastRecord { seq: u64, text: String, sub:
  Option<String>, ttl: Duration, at: Instant }`, entries expire at `at + ttl` (default 2400 ms when omp sends none).
  The ring is part of `replay` only while unexpired. The chat view draws toasts only from the ring, keyed by `seq`.
- **Blob fetch** (`deck-host` + `deck-term`): a mirror node may reference a blob the client never received (sent before
  attach, referenced later). deck-term's remote mirror asks the host for missing blob ids referenced by live nodes
  (new request kind, one in flight per id, bounded, no retry storm); the host answers from its document's blob store
  or "absent". The mirror inserts the blob and bumps its revision. Invisible to the view; local (non-host) terminals
  have the whole stream and never fetch.
- **Draft clear under TSP** (`deck-service::inject`): "Clear and run" clears the editor exactly like classic (Ctrl+C,
  observed as editor `text` empty in the document) before the `send`, so the draft is not pushed into omp's recall
  history. Classic behavior is unchanged.
- **Syntax highlighting** (`omp-deck` `chat_view`): `syntect` 5.3 (`default-features = false`, features
  `default-syntaxes`, `regex-fancy`; pure Rust, no onig) for `code`, fenced `md` code and `diff` lines; scopes map to
  the active style's terminal palette (the same 16 ANSI colors the terminal uses), never to syntect themes. Syntax set
  loads lazily off the UI thread; highlighting runs on a worker, results cached by (node id, generation); plain text is
  shown until ready. Unknown language ⇒ plain.
- **Diff split mode**: `diff.mode` `split` ⇒ side-by-side old/new columns with aligned hunks; `auto` ⇒ split when the
  card is wide enough for two ≥ 60-column panes, else unified; `unified` ⇒ unified.
- **md `marks`**: chip tokens in sent prompts styled as inline chips.
- **Selection**: transcript text is selectable and copyable (drag + Ctrl+C/Ctrl+Shift+C, context menu Copy); the
  composer supports drag selection mapped onto omp's editor (`edit`/`anchor` when the program advertises `edit`, else
  a local selection that only copies).
- **Tool actions**: every tool-card action omp advertises (e.g. rerun) is offered as a hover button + context menu.
- **IME**: preedit drawn at the caret, commit sent as text; covered by an egui-level test with synthetic `Event::Ime`.
- **Thinking**: live thinking body clamped to its tail (last lines, fade on top); idle todo pill right-aligned.

### Step 3 as built (2026-11-02)
- **Highlighting**: `syntect` 5.3 (`parsing`, `regex-fancy`) + `two-face` 0.5 (`syntect-fancy`; bat's syntax set incl.
  TypeScript/TSX/TOML, ≈ +0.6 MB; no onig). One `chat-highlight` worker (set loaded there), LRU 192 resumable at
  32-line checkpoints; scopes → `Tok` classes colored at paint time from the style palette with OKLab hue steering
  (keyword/string/number/function/type kept apart and off the text color on all 20 style classes). Diffs: header
  `+N −M` + Unified | Split switch (per card, local); absent `mode` = unified (omp's edit tool), `auto` splits at
  ≥ 2 × 60 columns; old/new sides highlighted as separate streams. `md.marks` chips on plain text.
- **Transcript selection** (`chat_view/tsel.rs`; egui label selection is off in the chat, `selectable_labels = false`):
  OmpDeck-owned, independent of painting, so it spans virtualized items. Position = node id (resolved to the per-revision
  pre-order `ord`) + run `seq` (reserved for every run a renderer visits, painted or not) + char. Deleted endpoint ⇒
  start of what followed; epoch reset clears. Painted runs register `(key, galley, rect)` each frame for hit-testing
  and highlight; copy re-renders the selected items invisibly and joins their runs in document order (so copied text
  = painted text; blank line between items/md blocks, tab between table cells, list/diff markers only when the
  selection starts at the run's first char; unified diffs keep `+`/`-`/space, split diffs copy one side). Gestures:
  drag, wheel-or-edge auto-scroll while dragging, click sets the anchor, Shift+click extends, double-click word,
  triple-click line; links/fold toggles never start one; a split-diff drag past a column's last row stays in that
  column; dock/composer chrome is never selectable. Menu: Copy, Select all (from the first conversation item, welcome
  card excluded). Copy keeps the selection; a plain click or Esc clears it — Esc is also sent to omp while a turn runs
  (`Snap::busy`), swallowed when idle. Not selectable: card/tool/agent heads, badges, kbd, icons, live status lines,
  meters, picker/list rows, gutters, code headers, kv keys, table heads.
- **Composer selection** (`select.rs` `ComposerSel`) is local (omp's `anchor` is vim-visual only): release sends a
  caret `edit`; typing/delete/cut/paste over it send a replacing `edit`; without `edit` in hello it is copy-only. The
  composer context menu has no hover buttons (standard text-field actions, all on shortcuts).
- **Tool actions**: omp 18.15.0 has no tool rerun (`tools[]` reserved, never filled). Cards offer `tools[]`,
  `actions.menu`, `href`, and local Copy command/output/task + Open as hover buttons and a context menu.
- **Toasts** only from `Document::toasts(now)` (ring ≤ 8, default ttl 2.4 s, cap 60 s, replayed while unexpired).
- **Blob fetch**: `Kind::{BlobGet, BlobHead, BlobData}`, `HostInfo.blob_fetch` (attach asks `Info` first so an old
  daemon never sees the new kind); the owning connection fetches blobs its mirror lacks and forwards them to
  subscribers between sequences; observers/frontends never ask.
- **Draft clear**: TSP "Clear and run" = Ctrl+C, wait for editor `text` empty, then `send` (never sends over a draft).
  omp's `composer.recallClearedDrafts` (default true) puts a Ctrl+C-cleared draft into recall in both views — omp's
  behavior, identical to classic.
- **Fake model**: `fm::task_script(req, hold)`; prompts `TASK-MARK` (plain subagent) / `TASK-YIELD-MARK` (needs
  `task.structured: true`). Gate `tsp_task_live.rs`.
- **Clipboard bridge**: egui copies a label selection in its end-of-pass step, after the app ran, so
  `clipboard_bridge::forward_copies` missed it; replaced by `clipboard_bridge::install` (an egui output-hook plugin)
  that forwards every `OutputCommand::CopyText` to the app clipboard. Chat menu Copy is requested at the start of the
  press frame (egui clears label selections on a press outside text).
- **Chords**: `clipboard_shortcuts: false` delivers Ctrl+C/X/V as `Event::Key` while a terminal/chat has focus, so
  `select::plan` takes them directly: with a selection Ctrl+C copies, Ctrl+X cuts (composer, needs `edit`), Ctrl+V
  replaces the composer selection then pastes; press and release are swallowed. No selection ⇒ the chord reaches omp.
  `clipboard_bridge::install` runs once in `App::new`.
- **Highlight worker**: generation checked every 32 lines (stale parses abandoned, done lines kept), 200 ms budget per
  request, lines > 1000 bytes stay plain; eviction keeps every slot asked for in the current frame; word operators
  (`in`, `as`, `and`, `not`, `is`, `instanceof`) are keywords. Wrapped code/diff rows hang at the line's own indent
  (≤ ⅓ pane). `\ No newline at end of file` is `NoEol` (no banner/reset/pairing break; dropped in split).
- **Blobs**: `Blob.bytes: Arc<[u8]>`; host caps unwritten blob answers at 64 MiB per connection (over ⇒ "absent"),
  a full client queue closes the connection; clients ask only when `blob_fetch`, at most 3 times per blob per
  snapshot (15 s loss timeout), only on a revision change; absent/forged answers make the mirror forget the blob; the
  wanted set is recomputed from live nodes on delete.
- **Toast age**: replay adds `age` (ms) to a toast node omp has not deleted yet; the ring backdates it, so an expired
  toast never reappears on reopen. omp 18.15.0 reuses one toast node while idle (first toast `add`, later ones `set`
  on the same id, recorded live): `set`/`text`/`splice` on a `toast` node record a fresh toast. Gate `tsp_toast_live.rs`.
- **Attachments**: a TSP composer with chips and no text is `Draft("[n attachment(s)]")` ⇒ confirmation before `send`.
- **Fullscreen pages** (0.25.1 fix; user bug: clicking the git segment froze the chat until the session was killed):
  omp's fullscreen overlays (`status.git` git app, `/models`, agents hub, `/settings`) open a second surface
  `o {"mode":"screen","role":"omp.session"}` and freeze the inline one; all input goes to the overlay until `x`. The
  view keeps a second `Snap` + `Local` for the newest open non-inline surface (`snap::Follow::Page`), draws it instead
  of the transcript/dock (`chat_view/page.rs`: native `button`, two-pane `omp.app.git`, scrolling sheets) and
  addresses its events to that `sf`. An always-drawn "Back to chat" strip sends omp Esc, so even an undrawable page can
  be left. deck-service `TspComposer::of` returns `Composer::Missing` while any non-inline surface is open ⇒ injected
  commands are refused as "dialog open" and never typed into the overlay.

### 0.25.1 (2026-11-03, user requests after 0.25.0)
- **Session status bar in the tab area**: the bar is a bottom strip of the area right of the sidebar (panel order
  sidebar → status bar → changes panel → central; the sidebar keeps the full window height), one bar across split
  panes following the focused one. Restyled to the chat composer's row: `BAR_H` 40, `CHIP_H` 26, 13/12 px text,
  15 px icons, chip plates (chat chip fill + hairline, `theme::rad(8,10)`, pop ring on hover), no dividers (6 px gaps,
  measured-width dropping unchanged, usage first), glass gradient strip with the accent-pair hairline, model chip
  `MODEL_CHIP_W` 260 / floor `MODEL_CHIP_MIN` 176 / share 0.42, actions in one outlined box, Retry/Stop amber pills.
  Test `bar_is_a_bottom_strip_of_the_tab_area_and_leaves_the_sidebar_alone`.
- **Model picker** restyled to the chat language (accent header band "Model · N models" + reload, 32 px search and
  provider plates, current row wash + left bar + ✓, chip-fill thinking pills); behavior unchanged.
- **Favorites** (user: lost after an Anthropic logout/login): `favorite_models` was always persisted; `build_rows`
  hid selectors missing from omp's auth-filtered catalog and the catalog only reloaded at startup. Now unavailable
  favorites stay in ★ as grey "Not available now" rows (star removable, not selectable), favorites show while the
  catalog loads/fails, and every picker opening refreshes the catalog (cached rows kept meanwhile). Selectors are
  `provider/id` independent of auth mode (omp `models-cli.ts`). Gate `deck-service/tests/model_preferences.rs`.
- **No duplicates in single-pane chat**: `ChatView::hide_duplicates(true)` for a single session pane skips omp's
  composer pieces OmpDeck's bar shows (roles `omp.composer.{model,effort,model.effort,context,usage}`, facts `model`,
  `git`, `path`, `context_pct`, `context_total`, `cost`, `token_*`, `cache_*`) and their separators; empty growing
  extras stay as the spacer so Send/Stop remain right-aligned. Split panes keep omp's chips.
- **IRC cards** (`omp.irc.*` and IRC `write`/`wait` tool cards): whole-card amber outline from the style's warn tone
  (contrast-floored via `Ink::legible`), tinted head, message icon.
- **Wrapping rows**: `row{wrap:true}` with container children uses greedy flex-wrap with bounded child widths
  (`horizontal_wrapped` only for leaf children); `omp.job.tiles` stacks one tile per line; card bodies are clamped and
  clipped to the card width.
- **Images**: `image` crate gains `webp` (omp re-encodes pasted images to WebP/JPEG); `image.max` accepts
  `{"w":"12ch","h":"4lines"}` objects (and px/numbers); `w`/`h` reserve space before the blob; failed decodes are cached;
  click opens a lightbox (Esc/outside closes); "Open" menu works on image nodes. Hello `kinds` omit `media`.

### 0.25.2 (2026-11-03)
- **Bounded non-wrapping rows** (`render.rs` `row`): children get explicit `basis`/`w`/`min.w`, else their natural
  width capped so siblings never exceed the row; `grow` children share the remainder; when the row cannot fit, grow
  children shrink first, then siblings proportionally; every child is clipped to its slot. Measurement uses a finite
  independent origin. Cause of the `/jobs` overshoot: omp's `omp.jobs.split` row and its `omp.jobs.master`/
  `omp.jobs.detail` columns carry only roles (no flex props), so the list took the full width and the detail pane
  painted outside the sheet; role default 40 % master / 60 % detail, explicit props win. Layer `sheet()` bounds and
  clips its body and header band. Gate: `recorded_jobs_overlay_keeps_both_panes_inside_sheet` (real 18.15.0 ops,
  `chat_view/jobs-overlay.json`, widths 1100/700/450).

### Task cards, wait tiles, transcript popup on the chat renderer (after 0.26.3)
- **Folds survive live updates** (`chat_view/ctx.rs` `Cx::collapsed`/`toggle`): a local flip (`FoldOverride { collapsed }`)
  retires only when omp's `collapsed` prop matches it or the reader flips back. Before, any prop change (a running
  card's stats tick) dropped it, so a live `Task` / `waiting on N jobs` card snapped shut right after a click. omp keeps
  fold state for card roots only; nested rows (agent rows, checklist phases) never echo, so their flips stay local.
  Captured omp 18.16.0 documents: `chat_view/task-cards.json`. Foreground and background `agent` nodes carry the same
  props (`name`, `agent`, `model`, `thinking`, `task`, `stats`).
- **Wait tiles enriched**: omp's `omp.job.tile` names a task job by agent id but never carries its model (its classic TUI
  badges it). `ChatView::agents(&[AgentMeta { id, agent, model, thinking }])` (cached in `AgentsView`, rebuilt only on
  snapshot change) → `Cx.agents`; `tools::tile_agent` matches exact id, else breadcrumb (`A.B` ↔ `A>B`); matched one-row
  tiles show type badge + model chip + thinking right-aligned; unmatched tiles unchanged.
- **Settled agents keep their thinking level** as a muted text badge (live agents keep the effort ring).
- **Transcript popup on the chat renderer** (user bug: overlapping table cells): `transcript_view`/`agent_output` render
  through `chat_view::md::show_standalone` (wrapped tables, code, links → `PopupAction::OpenUrl` → `open_chat_link`);
  selection across rows with Ctrl+C / Copy via the chat `tsel` machinery; `egui_commonmark` removed. User and
  tool-result `images` (`ImageRef` blobs) decode on worker threads into ≤ 240 px previews with a click-to-enlarge
  modal; an unreadable blob shows an `image · mime · size` chip.

## Wave 21: omp screens redirected to OmpDeck's own, with parity (user, 2026-11-03)

User: redirect omp's `/settings`, Alt+P / `/switch` / status-line model click, `/usage`, `/resume`, `/tree` in the **chat
view** to OmpDeck's counterparts, "but add the missing omp functionalities to the ompdeck variant … so that we don't lose
anything"; for the tree: add the missing features, then redirect. Facts: `agent://RedirectFacts`, `agent://OmpRoutes`,
`agent://DeckHooks` (summarised here). omp 18.16.0 is installed; routes were read at v18.16.0 and must be re-verified live
(sandbox `PI_CODING_AGENT_DIR`) by whoever implements them. omp's own screens stay reachable in the **terminal view**
(redirects are chat-view only). Kept as omp's (not redirected): `/model` hub (Alt+M), `/git`, `/jobs`, `/copy`,
rewind, `/login`, `/marketplace`. (The agent hub was kept here too; Wave 22 redirects it to the agents dashboard.)

### Redirect mechanism (omp-deck `chat_view/` + app glue)
- `ChatResponse.redirect: Option<Redirect>`; `pub enum Redirect { OmpSettings, ModelPicker, Usage { reset: bool },
  Resume { foreign: Option<ForeignSource> }, Tree }` (`ForeignSource` from deck-core). Consumed in `app.rs` (session tab)
  and `app/split.rs` (pane: focus that pane first; the redirect acts on that pane's tab).
- **Typed / slash-menu** (before omp sees Enter): on a plain Enter press with a sendable composer, resolve the command
  from the open `omp.autocomplete` list's `selected` item, else the composer text's first token (+ same-frame typed
  text). `/settings`, `/switch` (no argument), `/usage` (no argument → `Usage{reset:false}`; `reset` with no target →
  `Usage{reset:true}`), `/resume` (no argument → `Resume{foreign:None}`; `@claude`/`@codex` → that source), `/tree`.
  Arguments that make omp act directly (`/switch <sel>`, `/resume <id|path>`, `/usage reset <provider>/<id>`) pass
  through. The Enter press and its release are swallowed and the composer cleared with one TSP `edit` to `""` (never
  Ctrl+C: it would land in omp's draft recall).
- **Catch-all** (any other entry: remapped chords, double-Esc tree, omp actions): when the pre-draw snapshot shows omp's
  settings page, the Alt+P temporary model picker, the usage overlay (`omp.overlay.usage`), the session picker or the
  tree picker, emit the redirect and close omp's surface the same frame (Esc / `action close`), before drawing it. The
  exact identification (titles/roles/props of each) comes from recorded ops, never guesses; the model **hub** (Alt+M) and
  every other picker are never caught.
- **Status-line clicks** in split panes (`hide_duplicates` off): `status.model` → `ModelPicker`, `status.cost` →
  `Usage{reset:false}`, intercepted in `Cx::click` before `resolve_click`.
- App targets: OmpDeck omp-settings page (`open_settings` + pending omp page applied once the catalog loads); the
  status-bar model picker (`picker.request_open`); Usage modal (reset panel open when `reset`); session manager in
  **resume mode** (below); `open_tree_active`.

### Parity: settings (omp's `/settings` + `/advisor configure`)
- **Plugins** page in the omp settings section (omp's "Installed" page): npm + marketplace plugins from `omp plugin list
  --json`; enable/disable (`omp plugin enable|disable <name> --scope user|project --json`); features (`omp plugin features
  <pkg> --set a,b --json`); per-plugin settings from the manifest schema (`omp plugin config list <pkg> --json`, `config
  set|delete`, string/number/boolean/enum, secrets never displayed). After a change: `/reload keep` (`/reload-plugins`
  before omp 19.7.1, chosen by the version the *session* runs: TSP hello `ver`, else the ctl hello's `omp`) injected into
  the active omp tab when idle (else queued until idle), like omp reloading its own session. Version unknown → nothing
  is typed (an unknown slash command would reach the model as a prompt).
- **Advisor** page (WATCHDOG.yml, scope Project = `<vcs root or cwd>/WATCHDOG.yml` default / User = `<agentDir>/WATCHDOG.yml`):
  shared `instructions`, `maxNotesPerUpdate`, advisors list (`name, model, tools, reviewMode, reviewInterval, syncBacklog,
  instructions, enabled, maxNotesPerUpdate, scope, includeReasoning`). Read/save through omp's own `advisor/config` module
  (live tab: ctl `AdvisorConfig`, which also `applyAdvisorConfigs` live; no live tab: headless helper). Empty document
  deletes the file (omp semantics).
- `defaultThinkingLevel` change also switches the active omp tab's live session (`/effort <lvl>` when it differs), like
  omp's `/settings`.
- Rows overridden by project/overlay/env show an "overridden by …" badge (`config set --json` `overriddenBy`); the three
  editors omp hides when the project supplies them (`contextFilesExtra`, `restrictedFolders`, `perCallModelAllow`) are
  hidden likewise. Theme/status-line previews: not applicable in the chat view (OmpDeck paints its own palette; omp's
  status facts are hidden as duplicates); config writes apply live through omp's watcher.

### Parity: model picker (Alt+P / `/switch`)
- Quick roles: a "Roles" group (`@default`, `@smol`, `@slow`, custom roles from `modelRoles`) → `/switch @role`.
- Task-agent model (omp's task mode, session-only `task.agentModelOverrides`): ctl `TaskModelOverride`; shown as a picker
  mode for the active tab; needs live control.

### Parity: usage (`/usage`, `/usage reset`)
- Refresh exists. Add the saved-reset flow: `omp usage reset [--provider p] --json` lists accounts (`availableCount`,
  `redeemableCount`, `soonestExpiry`, `unavailableReason`, credits); spending = `omp usage reset <provider>/<credentialId>`
  (fenced, 15 s timeout) after a Drafted confirm; omp's empty/unreachable messages verbatim; refresh after success.
- Active-account marker on the active tab's provider/account (ctl snapshot / pinned account).

### Parity: resume (`/resume`)
- Session manager **resume mode** (opened by the redirect; also from its toolbar): current project first, pinned first.
  Primary action **Resume here** = inject `/resume <file stem>` into the origin tab (omp's `/resume` takes an id or
  file-name prefix, never a path — verified live; aborts a running turn in omp → `Rejected::Busy`, confirm, retry with
  `force` = stop, wait ≤ 10 s for idle, then send); secondary **Open in new tab** (today's behavior).
- **Session bookmarks** are omp pins keyed by session ID: read `session-pins.json` from the sessions root's parent;
  mutate only through omp's `setSessionPinned` in that same directory. Sidebar families (including worktrees)
  list bookmarks first. Tabs show the mark, not a new order.
  Session Manager → Bookmarks spans projects and supports the ordinary search filters; Resume keeps its existing pin shortcuts.
- **Rename** (live: `/rename <title>` into its tab; closed: helper `renameSessionTitle`, lease-checked).
- **Foreign sources** Claude Code / Codex: list via helper (`createForeignSessionStore(src).list()`), pick → import
  (`persistForeignSession`, fresh omp id) → Resume here / Open in new tab.
- Delete exists (lease-checked `ompdeck-del.ts`).

### Parity: tree (`/tree`)
- Filters add **No tools** and **User only** (omp's predicates); search becomes omp's `FuzzyQuery` (all tokens must match);
  Alt+Up/Down = previous/next user-or-assistant message; branch jumps (omp `#moveBranch`); PgUp/PgDn by visible lines;
  picking the current leaf says "Already at this point".
- **Navigate with summary**: when `branchSummary.enabled`, Go here asks No summary / Summarize / Summarize with custom
  prompt; Shift+Enter pre-answers Summarize. ctl `Navigate { summary: BranchSummary }` → `mainSession().navigateTree(id,
  {summarize, customInstructions, requireIdle:true})` + UI refresh + editor text.
- **Labels**: `L` edits the selected node's label (empty removes): live ctl `SetLabel` (`sessionManager.appendLabelChange`),
  closed session: helper (lease + `appendLabelChange`).
- **Re-answer ask**: on an `ask` result node, live tab only: ctl `ReanswerAsk` (navigateTree `allowAskReopen` → omp's
  AskTool through the extension UI, answered in the tab like any ask → `reanswerAskResult` → `resumeAfterAskReanswer`).

### deck-core interfaces
- `ctl::CtlCommand`: `Navigate { root, entry_id, #[serde(default)] summary: BranchSummary }` with
  `pub enum BranchSummary { #[default] None, Summarize, Custom(String) }`; new `SetLabel { root, entry_id, label:
  Option<String> }`, `ReanswerAsk { root, entry_id }`, `AdvisorConfig { root: Option<PathBuf>, scope: AdvisorScope, doc:
  Option<serde_json::Value> }` (`None` reads), `TaskModelOverride { root: Option<PathBuf>, model: Option<String> }`.
  `CtlReply` gains `#[serde(default)] value: Option<serde_json::Value>` and `#[serde(default)] message: Option<String>`
  (omp's status text, e.g. "Already at this point").
- `omp::Omp` (CLI): `plugins()`, `plugin_set_enabled(name, enabled, scope)`, `plugin_features(pkg, &[String])`,
  `plugin_config(pkg)`, `plugin_config_set(pkg, key, value)`, `plugin_config_delete(pkg, key)`, `usage_resets(provider)`,
  `usage_reset_spend(provider, credential)`; headless helper (one embedded extension `ompdeck-sess.ts`, rpc mode, like
  `ompdeck-del.ts`): `set_pinned(id, bool)`, `rename_session(file, title)`, `set_label(file, entry, label)`,
  `foreign_sessions(ForeignSource)`, `import_foreign(source, id, cwd) -> PathBuf`, `advisor_config(cwd, scope)`,
  `save_advisor_config(cwd, scope, doc)`. `pins::read(agent_dir) -> HashSet<String>` (read-only).
- Typed results (serde): `PluginList`, `PluginConfig`, `ResetAccounts`, `ForeignSession`, `AdvisorDoc`; `AdvisorScope
  { Project, User }`, `ForeignSource { Claude, Codex }`, `PluginScope { User, Project }`.

### deck-service (gateway) interfaces
- Queries: `PluginList`, `PluginConfig { pkg }`, `UsageResets { provider }`, `ForeignSessions { source }`,
  `AdvisorConfig { cwd, scope }`, `SessionPins`.
- Mutations (jobs): `PluginEnable { name, enabled, scope }`, `PluginFeatures { pkg, features }`, `PluginConfigSet { pkg,
  key, value: Option<Value> }` (each followed by the reload policy above for `reload: Option<SessionTarget>`),
  `UsageResetSpend { provider, credential }`, `SessionPin { id, pinned }`, `SessionRename { file, title }` (live →
  `/rename` injection via the controller, else helper), `SessionLabel { file, entry_id, label }` (live → ctl `SetLabel`,
  else helper), `ForeignImport { source, id, cwd }` → new file, `AdvisorSave { cwd, scope, doc, apply: Option<SessionTarget>
  }`, `ResumeHere { target: SessionTarget, file, force }`. As built (W21Gateway): `Done::Message`/`Done::PluginFeatures`;
  `Command::{Resume, ReloadPlugins}`; one queued plugin reload per session, retried ≤ 5, dropped when the session or
  requester goes; `UsageResetSpend` refreshes without `usage invalidate` (no flicker); `@role` selectors in `plan_switch`.
  Tree/advisor/task ctl calls use the existing `Mutation::Ctl`.

### As built (Wave 21)
(Tree search keeps the selection on matching rows: query change moves it to the nearest match, moves skip excluded rows,
Go here is inert on an excluded row. Advisor banner shows its own save/validation errors.)
- **Redirect** (`chat_view/redirect.rs`, fixtures `redirect-fixtures.json` recorded from omp 18.16.0; `app/redirect.rs`):
  `Redirect::OmpSettings { page: Option<String> }` (omp's active tab id: `plugins`/`installed` → Plugins, `advisor` →
  Advisor). Typed `/advisor configure` → Advisor page; omp's advisor editor (`prefs` titled `Advisors…`) caught too.
  Typed text counts only as a plain append at omp's caret (cursor/anchor at the end, no selection); otherwise Enter goes to
  omp and the catch-all covers the screen. An open argument menu passes through unless its selection equals the typed
  arguments (`/advisor configure`, `/usage reset`). Catch-all Esc is resent after ~1.5 s if omp keeps the surface.
  `picker.request_open` expires after 3 s.
- **deck-core**: omp's `advisor/*` is not importable from the compiled binary, so `assets/ompdeck-advisor.ts` ports it
  (installed beside the ctl and sess extensions); unknown WATCHDOG.yml keys round-trip via `AdvisorDoc/AdvisorEntry.extra`.
  Closed-session label/rename claim the session with `FileSessionStorage.claimSession` (holding a lease made omp fork the
  edit into a continuation). `TreeNode` gains `search_text` (omp's `#getSearchableText` minus the label, pieces capped at
  200 chars), `attribution`, `user_request` (`isUserRequestEntry`), `tool_name` (tool results; ask = `ToolResult` +
  `"ask"`). Plugin manifest `features`/`settings`/schema serialize as ordered maps.
- **Gateway**: forced `ResumeHere` keeps the admitted `SessionTarget` (stale generation → `Rejected::Stale`), stops a turn
  started by a still-delivering injection, submits under a fresh `~deferred` controller key mapped back to the journaled
  mutation; queued reloads also retry `Delivery::Refused(NoBracketedPaste)`. GUI reads typed refusals via
  `Gw::mutate_typed` / `MutateError`.
- **GUI**: Plugins/Advisor pages (`plugins_page.rs`, `advisor_page.rs`, `app/settings_ext.rs`); an advisor draft saves only
  to the scope/project it was read for (banner "Save to <owner>" / "Discard and load <now>"), and a save reply clears only
  an unchanged draft. "Overridden by project" is derived from `<cwd>/.omp/settings.json` (omp's `/settings` shows no
  badges; `Omp::set_setting` drops `overriddenBy`). Resume mode (`resume_model.rs`, `sessions_view/resume.rs`,
  `app/session_manager/resume.rs`): destination captured at start + epoch guard, stale completions resume nothing.
  Saved resets page (`usage_resets.rs`). Model picker Roles group + Task agents mode (`model_picker.rs`). Tree: six
  filters (Ctrl+O cycles, Alt+C/D/T/U/L/A), omp `FuzzyQuery` (`tree_layout/fuzzy.rs`, match only; non-matches dimmed),
  Alt+↑/↓ turn jumps, `[`/`]` branch jumps, summary dialog (Shift+Enter = Summarize), `L` labels, Re-answer on ask
  results.
- **Tests hygiene**: deck-service sandboxes sweep their `omp-deck-test-*` host namespace on drop (owner first, then
  `Namespace::list` + `kill`, then the root) — host sessions used to survive with their sockets deleted.
- Not covered: mobile `Op`s for the new mutations (desktop only); spending a saved reset was not exercised live (no
  accounts in the sandbox).

## 0.26.2: model / thinking changes without touching the composer (user, 2026-11-03)

User decision: an **explicit, scoped exception** to the "runtime commands migrate to ctl only all together" rule, for
`/switch` and `/effort` only (every other runtime command stays typed). Facts: `agent://SwitchParity` /
`agent://DraftStash` (omp 18.16.0). Goal: changing model or thinking from OmpDeck never asks to discard the composer
draft and never touches it (text, caret, pasted blocks, images stay).

- **ctl** (`deck_core::ctl`, `assets/ompdeck-ctl.ts`), on the main session, same root check as other commands:
  - `CtlCommand::SwitchModel { selector: String }` — exactly omp's TUI `/switch <selector>` minus the UI notice:
    `resolveCliModel({cliModel, modelRegistry: sess.modelRegistry, availableModels: scoped models or undefined,
    settings: sess.settings, preferences: getModelMatchPreferences(sess.settings)})`; no model → error
    `Unknown model: <selector>` (resolver `warning` → `CtlReply.message`). Split speed suffixes only after
    checking literal IDs, validate the tier before changing the model and apply speed after switching.
    Older omp (19.5.1) returns `needs_compact` without changing anything when over context or when the switch
    overruns native compaction. In 19.8.4 the session handles maintenance on the next prompt.
    Use `level = resolved.thinkingLevel`, and on omp ≤ 18.18 `?? sess.resolveTemporaryModelThinkingLevel(model)`
    (omp 19.0 removed that method: `/switch` passes the suffix as is and `setModelTemporary(model, undefined)` carries
    the session's level over, clamped to the model; the method is therefore optional, never a reason for `unsupported`),
    `await sess.setModelTemporary(model, level)` (thrown error → error text). Reply `value`: `{model:"provider/id",
    thinking}`; `message`: `Session-only model: provider/id` (+ warning).
  - `CtlCommand::SetEffort { level: String }` — `resolveThinkingArgument(sess, level)` (error → its text), then
    `sess.setThinkingLevel(r.level)`; reply `message` `Thinking set to <level>.`, `value` `{thinking}`.
  - Both push a fresh snapshot (model / thinking) after the change; never gated on idle (omp's slash commands are not).
- **Gateway** (`model_switch.rs` / controller): a picker/palette/PWA model or effort change on a session whose live
  control is connected and matches the target goes through these ctl commands first; it never raises the draft
  confirm. `needs_compact`, no/mismatched live control, or a transport failure before the command was delivered →
  the existing typed `/switch` / `/effort` path (with its draft confirm) — never both. omp's errors surface as they
  do today for the typed path (toast); the success `message` becomes a quiet toast. Pending-model tracking is
  satisfied by the reply/snapshot. Existing gating for model changes stays as it is.

### As built (0.26.2)
- Gateway: `engine/model_route.rs` from the `Mutation::Submit` arm (GUI, palette, PWA all benefit); `Controller::model_change`
  gives the gating + `CtlCommand` mapping (`:level` stays in the selector; same model + level → `SetEffort`). Success
  → `Accepted { submitted: None }` then `Done::Message(<omp text>)`; `needs_compact` / not delivered → typed path via the
  shared deferred `hand_over`; delivered-but-unknown → `Failed("omp may not have changed the model …")`, never retyped.
- GUI: `Gw::submit`'s accepted callback takes `Option<Submitted>`; `None` = handled without injection (quiet toast from
  `Done::Message`, error toast on failure). The bar's model prefers the live-control model; `deck_core::status` follows
  the newest `model_change` by file order (an old model's reply after a mid-turn switch no longer reverts it). Chat
  reply headers keep the model name they were first drawn under (`chat_view/ctx.rs` `Local.bylines`).
- **omp version drift**: both routes use omp internals (`config/model-resolver`, `slash-commands/helpers/effort`,
  `AgentSession.setModelTemporary` / `resolveTemporaryModelThinkingLevel` / `getContextUsage` / `setThinkingLevel`),
  never patched or overridden. Any missing/unexpected piece answers `unsupported` before changing anything and the
  gateway falls back to the typed command (also for the older `… unavailable` / `unknown cmd` replies). The
  over-context check mirrors `selector-controller.ts` exactly (`contextWindow ?? 0`, `tokens ?? 0`). Live tests
  (`ctl_tree_live`) assert a current omp never answers `unsupported`; CI's Windows job installs the latest omp but runs
  only `ctl_live`, so drift is caught by local live runs.

## Session tree redesign "Turn trails" + omp 18.16 `/tree` parity (user, 2026-11-05)

User: "improve the visuals of the session tree, it looks kind of dated compared to the chat view … check if it's able to
do everything omps tree can do, if not, we need to add support". Five mockups in `~/omp-deck-tree-mockups/`; the user
picked **B — Turn trails** (`B-turn-trails.png`). Reference: omp 18.16.0 `packages/tui/src/overlays/tree-selector.ts`
(native picker `layout:"tree"`, `preview:"side"`) + `selector-controller.ts`.

### Gaps closed
- **Preview pane** (omp's side preview): the selected entry's full content drawn chat-style (prompt, reply with thinking
  and tool calls, tool call + result, notices, branch summary, compaction), kind title, label, meta badges (time, cost
  before, model, entry id) and an action bar (Go here, Summarize & go, Fork, Label, Re-answer on ask results, Copy). The
  label editor lives in the pane, as in omp. Replaces the per-row hover card and the per-row `before $X` badges.
- **Cancel a running branch summary** (omp: Esc → `session.abortBranchSummary()`, tree shown again): busy strip with
  Cancel / Esc → ctl `AbortBranchSummary`; the navigate reply `summarization cancelled` is an info toast and the tree stays.
- **Initial filter** = omp's `treeFilterMode` when the user set it explicitly; otherwise OmpDeck's Conversation default.
- **Ctrl+C closes** the tree; Shift+L labels (plain L kept).
- **Row text** follows omp 18.16: `\r`, `\n`, `\t`, U+2028, U+2029 fold to spaces; user rows accent + bold.

### deck-core interfaces (landed)
- `tree::TreeNode.line: Option<LineSpan>` (`#[serde(default)]`), `LineSpan { offset: u64, len: u64 }` = the node's JSONL
  line without its newline; filled for one-shot loads and the watcher (title-line rewrites never move later lines).
- `tree::read_entry(path, &SessionTree, i) -> io::Result<EntryDetail>` (blocking, worker threads only);
  `EntryDetail { items: Vec<agents::TranscriptItem>, truncated: bool }`. Reads only the span (cap 8 MiB → empty +
  `truncated`); a line whose `id` differs → `InvalidData` "session file changed". A tool result is preceded by its
  `ToolCall` (parent walk to the nearest assistant). Mapping = `agents::entry_items(line)`: like the subagent transcript,
  plus every `custom_message` (any `display`), `developer`/`custom` roles and `branch_summary` as `Notice`; no new
  `TranscriptItem` variants. `map_line` (subagent transcripts) is unchanged.
- `ctl::CtlCommand::AbortBranchSummary { root }` → `{"t":"abort_branch_summary","root"}`; the extension checks the root
  and calls `mainSession().abortBranchSummary()` (`cancelling unavailable` when omp lacks it). Commands run concurrently
  per connection, so it reaches omp while `navigate` awaits. A mid-summary cancel has no deterministic live test (a
  summary can't be held open reliably); wire test + no-op live test only.

### omp-deck (Turn trails)
- Window: gradient header band + hairline (icon tile, title, session subtitle, entry/branch badges, live dot, close),
  toolbar (text filter tabs, active = washed accent tab with a cut corner; search right), body = navigator (list head
  `TURN TIMELINE · N shown / M`, cards, legend + fork-point count) | preview pane; busy strip; one-row keycap footer.
- Rows are outlined cards (corners nw 0 / ne 10 / se 0 / sw 10) beside the graph gutter: messages 38 px, tool rows 28 px
  indented under their turn in mono; user rows accent-washed and bold accent; alternate-branch rows violet-washed;
  summary/compaction distinct; selected = gradient + accent border + pop; tags for label / you are here / N branches; age.
  Variable row heights via prefix sums rebuilt with the layout. Colours from the active style's palette.

### As built (Turn trails)
- `omp-deck/src/tree_view/`: `mod.rs` (window, header, toolbar, columns, list, row painting, busy strip, summary
  dialog, footer), `geometry.rs` (38/28 px cards, 5 px gap, prefix sums, `visible_range`), `keys.rs`, `paint.rs`,
  `preview.rs`, `tests.rs`. The old single-file `tree_view.rs` is gone.
- Row actions: the hovered row swaps its age for compact icon buttons (Go here, Fork, Re-answer on ask results, Label),
  same gates/tooltips as the pane's action bar; pills (label, you are here, N branches) sit left of the measured age.
- Window: default 74 % × 82 % of the screen, capped to the screen minus 48 px. The body and the footer split exactly
  the remaining rect (allocating more grows a resizable egui window every frame). The pane's label editor + action bar
  are pinned to its bottom edge at the height measured last frame (the bar wraps on narrow panes).
- Preview: one worker read per selection, cache by node id (cap 32). Entry lines never change in omp's append-only
  file, so tree revisions don't re-read; `InvalidData` drops the entry and retries only once the tree revision moved,
  a second failure shows an inline note. `line == None` (a gateway older than the GUI) never requests and shows the
  row text + "Full content needs the updated OmpDeck gateway — restart OmpDeck". Items are stored once as
  `Arc<Vec<TranscriptItem>>` with their copy text; `TranscriptView::sync` runs only when the shown entry changes.
  The reading view is `TranscriptView::new(false).opened()`: every row starts expanded (tool call + result visible).

## Sidebar "Branch Ledger" + Running dock (user, 2026-11-05)

User: "give the left sidebar a visual uplift … show me some creative and modern alternative options". Round 1 (A–F) and
round 2 (G–K) mockups in `~/omp-deck-sidebar-mockups/` (generator of G: `/tmp/sidebar-mock-G/gen.py`). Round-2 brief from
the user: "make the sessions (under a project folder) more indented, move the all projects section to the top, followed by
open tabs and running sections in tab view at the bottom". The user picked **G — Branch Ledger** (`G-branch-ledger.png`)
and changed it: "get rid of open tabs altogether, only running processes part is needed (since it already shows tab
indicator for open tabs), and reorder them to move the open tabbed ones to the top".

### Structure (top → bottom; every style, both densities)
1. **Scope bar** (replaces the scope chip, same menu/actions): full-width breadcrumb plate `globe › All projects`, total
   sessions pill, a bordered chevrons-up-down key. Folder scope = two lines (name `text_strong` / parent `weak` mono) +
   clear ✕ key. Fill `surface` with an `accent_a` 6 % wash at its left, 1 px `stroke` border, an accent underline
   fading to transparent by 55 % of the width; hover = `hover_line` outline. Height `dens(36,42)` / two-line `dens(48,54)`.
2. **Filter row**: search field (`surface`, `stroke` border, focus = accent border + soft accent glow), session-manager
   and refresh as bordered 26 px keys with depth (1 px dark bottom shadow). "New session in <folder>" button under it
   while a folder is scoped (accent border + wash + depth).
3. **Project groups** (scroll area, fills the space between the filter row and the dock).
4. **Running dock** pinned to the sidebar's bottom (only when running rows exist; hidden when `blind` / none alive /
   none in scope). The pinned **"Open tabs" section is removed** (tabs stay in the tab bar; a tabbed session shows in the
   dock with its window marker).

### Project header
- `header_h()` row inset 6 px: chevron, folder glyph, name (`text_strong` 13 UI font), parent path (`weak` mono 10, same
  line; dropped below ~250 px width), count right (`weak` mono 10).
- Expanded group = persistent plate (`surface` fill + 1 px `stroke`), folder glyph in `accent`.
- Hover = `hover_bg` fill + 1 px `hover_line` border + soft `hover_line` glow; the count gives way to bordered 20 px icon
  keys with depth: **+** New session (accent-tinted), New session in worktree (git-branch-plus, when allowed),
  New chat/terminal session. Same actions, gates, tooltips, menu and hover card as today.

### Session rows (the "ledger")
- **Order**: project headers are alphabetical by folder name (ASCII case-insensitive), then full path. Within a
  project, bookmarks lead. Each bookmark section uses the Running dock's pre-scope rank for mapped live
  sessions (including out-of-scope worktrees of a scoped primary), then other live tabs, then stopped sessions
  by file mtime and path. Turn transitions reorder the live rows without waiting for a session rescan.
- **Rail**: a 1 px vertical line drops from the centre of the expanded header's folder glyph through all its rows;
  colour `rail = mix(panel, weak, 0.62)` (plain `stroke` vanishes at 1 px). Each row hangs off it by a 17 px horizontal
  **stub** at the row's first-line centre; the last row uses a rounded elbow (└, radius 5) instead of rail + stub.
- **Status marker sits on the stub** (with a 2 px `panel` halo that cuts the line): idle = hollow 7 px ring (`weak`,
  1.5 px); running = filled `ok` dot with glow; Busy = spinner (`accent_b`) 11 px; Attention = `warn` disc with `!`
  (existing badge) 11 px; in-flight delete/move/copy = spinner.
- **Row box** starts at the stub's end (title ≈ 50 px right of the chevron vs ≈ 16 today) and ends 8 px before the
  edge: title 12 `text` (one size below the header), age `weak` 10 right-aligned. Single-line rows `row_h()`.
- **Branch chips move to a second line** under the title (row grows by `dens(12,14)`): live worktree Teal, Finishing…
  Amber, `parked · <branch>` Violet, removed = dimmed row + struck title + grey chip.
- **Selected** (the active tab's session): accent 11 % wash + 1 px accent border; its stub/elbow drawn in accent with a
  glow; idle ring turns accent, running dot gets an accent ring. `Sel::GradBar` styles add a 2 px `accent_a→accent_b`
  bar inside the box's left edge.
- **Hover**: `hover_bg` + 1 px `hover_line` border (2 px for `Hover::Hard`) + soft glow, stub/elbow in `hover_line`,
  title `text_strong`; the age gives way to bordered 20 px keys with depth (worktree Finish violet, Remove danger,
  parked Continue ×2, open in chat/terminal view). Same actions/gates/tooltips/menu/hover card as today.
- Narrow (220 px): indent and rail stay; paths and dock folder names drop first, then titles ellipsize.

### Running dock
- Top edge: 1 px `stroke` border, then an 11 px **grab strip** (four 3 px `weak` dots centred, `surface→panel`
  gradient, `ResizeVertical` cursor) that drags the dock height; header 32 px (`surface`, `stroke` bottom border):
  title "Running" (`text_strong`), count pill (accent border/text), a `warn` glow dot when any row needs attention
  (stays visible while collapsed), spacer, bordered collapse chevron key.
- Height: `AppConfig.running_dock_height` (Device setting; 0 = fit rows, max six) clamped to [header + one row,
  55 % of the sidebar]; `AppConfig.running_dock_collapsed` folds it to the grab strip + header. Both persist through the
  settings service like `sidebar_width`.
- Rows (28 px, inset 8): status glyph 14 (Attention badge / Busy spinner / Exited / Bell / idle `ok` glow dot), label
  12, faint folder 10 (max ~64 px). **Order: superseded by "Running lists ordered by recency"** (active first, then
  most recent; tabs no longer lead).
  - With a tab: accent window marker at rest; hover → view-switch + **close tab ✕** (detach, as the old Open-tabs row);
    middle-click closes the tab; the active tab's row is selected (accent wash + border).
  - Without a tab: dashed "attach" pill (play icon in `ok`) at rest; hover → Attach (play) key.
  - Attention row: `warn` 9 % wash + `warn` border. Hover as session rows. Context menus and hover card unchanged
    (`tab_menu` / `session_menu` / unlisted Open + Stop).
- Colours only from the active palette (`Palette`) and the fixed badge hues; depth shadows via the existing skin
  helpers (lighter on light themes). Neon keeps its larger radii/glow but uses the same structure.

### As built (Branch Ledger)
- Supersedes the sidebar parts of "Tab activity indicators, \"Open tabs\" sidebar section" and the Wave 15 "Sidebar
  sections" note: `open_tabs_section` / `open_tab_row` are gone; `SidebarAction::{ActivateTab, CloseTab}` now come
  from the dock rows. `running::order` is unchanged.
- `sidebar.rs`: `LedgerGeom` (rail x = folder glyph centre, box x = rail + 17) shared by the header painters and
  rows; `paint_rail` paints the group's rail from precomputed row rects (2 px pitch), each row its stub / elbow /
  marker. `sidebar/running.rs` = the dock (grab strip, header, rows); `scope_bar.rs` = breadcrumb plate (one-line
  truncation, never wraps at 220 px).
- New Device settings `RunningDockHeight` / `RunningDockCollapsed` (deck-service `settings!`): the GUI writes them
  through the settings service like `sidebar_width`. A gateway built before them drops the fields — ship the gateway
  and the GUI together (they are one release).

## Wave 22: omp's agent hub → the agents dashboard (full parity), jobs model + thinking (user, 2026-11-06)

User: omp's Agents hub (chat view) does nothing the dashboard doesn't except "open transcript in the chat view, Esc
restores the parent" → add that (and every other hub feature: user picked **full parity**) to the dashboard and redirect
the hub to it; omp's Background jobs sheet should show each task job's model + thinking level. Supersedes the Wave 21 line
"Kept as omp's: … agent hub" (the hub is now redirected; `/jobs` stays omp's, enriched in place).

Facts (omp **18.17.0**, recorded live; recordings `~/omp-hub-recordings-18.17/` = omp's `PI_TUI_TSP_RECORD` JSONL +
extracted trees; research `agent://OmpHubJobsFacts`, `agent://DeckHubJobsMap`, `agent://AgentDataSources`,
`agent://LiveFocusHub`):
- The hub is **not a page**: with `picker` advertised it is a `picker` node directly in the inline `s:1` surface's
  `layer` (no role; id changes per open). Props: `title:"Agents"`, `icon:"users"`, `size:"lg"`,
  `tabs:[{id:"agents"},{id:"activity"}]`, `tab`, `noun:"agents"|"events"`, actions `open|revive|kill|view|filter|close`
  (Activity: `open|follow|agents|filter|close`, `/hub` adds `scopes` all/errors/responses/tools). omp's `/agents`
  (agent definitions) has the same title/icon/noun but **no `tabs`** → discriminator = picker whose `tabs` holds ids
  `agents` and `activity`. Opened by Alt+A (`ESC a`), Ctrl+S, `←←` on an empty composer, `/hub` (Activity tab), HUD
  segment `…running/agents` action `agents.open`. One Esc closes it (~0.3 s).
- Hub row: `facts {cost, time (ms running | string settled), req, tools, tok, ctx (0–1)}`, `title "Context X / Y"`,
  `chips[0]` = model (dot `thinking<Level>`), `badges` = role tag (`title:"Model role"`), `N unread`, `↳ <parent>`
  (flat view, parent ≠ Main), `read-only` (advisor). Subtitle = `$cost · duration · N req · N tok`. Sort: status
  (running < idle < parked < aborted), last activity desc, id. Filter: fuzzy over `"<id> <displayName>"`.
- **Open transcript** = omp's `focus:<agentId>`: the TSP event `{"ev":"action","sf":"s:1","id":<node>,"act":"focus:<id>"}`
  (`chat_view::events::action`) sent to the `omp.editor` composer root (or its `editor` child / any node inside it)
  retargets omp's chat (main region, composer model/effort/context, placeholder "Message <id>") at the subagent's live
  session, reviving a parked one; typed input then steers it. omp inserts `<root>.focus` = row
  `role:"omp.composer.focus"` (eye icon, "Viewing", `omp.composer.agent` text = id, `omp.composer.crumb`s for nested
  ancestors with `click:"focus:<c>"`, `omp.composer.exit` with `click:"focus:Main"` + kbd escape). Esc on an empty draft
  → back to Main (~1.5 s). Unknown id → toast `omp.toast.status` "Unknown agent …", view unchanged. Agent id = registry
  id = transcript file stem (`Ab34.TwoRowsResearch`).
- Jobs sheet `omp.overlay.jobs`: list items `<list>/<jobId>` (task job: job id = agent id), `icon:"agent"` for task
  jobs, label spans (`"<agentId> "` strong only when it differs from the label), `title "…\n<Status> · task · <id>"`;
  detail `omp.jobs.facts` kv item `{k:"Agent", v:[{t:<agentId>, s:"mono"}]}`; 18.17 adds `omp.jobs.group` rows. No
  model/thinking anywhere in the sheet.
- Persisted per subagent (offline, jsonl): role = `session_init.modelRole`, else `model_change.role` only when it is a
  known role key; context window not persisted (catalogue `ModelsCache` via `AgentSummary.model`); activity from
  assistant/toolResult `message` entries, `custom_message` `irc:incoming`, `custom` `session_exit`, assistant
  `stopReason` error/aborted, `<id>.jsonl.tombstone` (mtime = kill). Park/revive and unread IRC are live-only.

### deck-core (`agents`, `ctl`, `assets/ompdeck-ctl.ts`)
- `AgentSummary.model_role: Option<String>` (lowercase role key) — `session_init.modelRole` wins; else the latest
  `model_change.role` when it is one of `default smol slow vision plan commit tiny memory task advisor widget image web
  speech dictation judge`; never `subagent:*`/`temporary`/`fallback`/`prewalk`. Folded in the existing incremental scan.
- New `agents::activity` (re-exported from `agents`):
  ```rust
  pub enum ActivityKind { Response, Tool, Irc, Lifecycle }
  pub enum ActivityStatus { Success, Error, Aborted, Pending }
  pub struct ActivityRow {
      pub id: String,            // "<agent>:response:<entryId>" | "<agent>:tool:<callId>" | "<agent>:irc:<n>" | "<agent>:life:<n>"
      pub agent_id: String,
      pub at: SystemTime,
      pub kind: ActivityKind,
      pub title: String,         // "Response" | tool name | "IRC from <x>" | "Spawned"/"Error"/"Aborted"/"Exited"/"Killed"
      pub summary: String,       // one line, whitespace collapsed, ≤ 240 chars
      pub status: ActivityStatus,
      pub call_id: Option<String>,   // Tool rows (anchor in the transcript)
  }
  pub struct ActivityWatcher;  // spawn(agents: Vec<(String /*id*/, PathBuf)>, on_update: impl Fn() + Send + 'static)
                               // set_agents(Vec<(String, PathBuf)>), latest() -> Arc<Vec<ActivityRow>> (newest first,
                               // ≤ 2000), revision() -> u64; drop = stop. Poll 500 ms.
  ```
  Per agent: tail starts at `max(0, size − 256 KiB)` (first partial line skipped), ≤ 256 rows kept; tool rows `Pending`
  until their toolResult (`isError` → Error, else Success; `at` = max(call, result)); summary rule = omp's (`args.i` /
  `args.intent`, else read→path, grep→`pattern · path`, glob→path, bash→command, write/edit→path, else
  path/query/name/task/title, else compact JSON); responses = assistant text parts; IRC = `irc:incoming` (from =
  `details.from`); lifecycle = spawn (`session_init`/header time, summary = task gist), assistant `stopReason`
  error/aborted (summary = errorMessage), `session_exit` (summary = reason), tombstone (Killed, mtime). Reads bounded
  and incremental (reuse `LineTail`); no work when not spawned.
- `ctl::LiveAgent.unread: Option<u32>` (`#[serde(default)]`); the extension's snapshot adds `unread` from a cached
  `createAgentHubRuntime({}).irc.unreadCount(id)` (`@oh-my-pi/pi-coding-agent/modes/agent-hub-runtime`), any failure →
  `null` (older omp keeps working). `parent` `"Main"` means top-level.

### deck-service (`composer.rs`)
- `TspComposer.viewing: Option<String>` = the `omp.composer.agent` text of an `omp.composer.focus` row in the dock.
  While `Some`, `state = Composer::Missing` and `target = None`: OmpDeck's injected commands (status-bar model/effort,
  compact, handoff, review Send, queued plugin reload, Resume here, …) never reach the viewed subagent. Where the
  refusal reason is shown, it reads "Viewing subagent <id> — press Esc to return to the main session".

### omp-deck
- **Redirect** (chat view only; terminal view keeps omp's hub): `Redirect::AgentHub { activity: bool }`; `/hub` typed →
  `activity: true`; `layer_screen` catches the picker above (activity = its `tab == "activity"`) and the existing latch
  closes it; the HUD `agents.open` click is intercepted like `status.model`. `/agents`, `/jobs` untouched. App:
  `apply_redirect` → `dash.show_with(card of that tab)` (never toggles it closed), Activity tab when `activity`.
  Fixtures from `~/omp-hub-recordings-18.17/` added to the redirect tests (hub caught by every route, `/agents` not).
- **Open in chat view** (`DashAction`/popup action; row hover button + popup button + row context menu entry):
  activates the card's tab (opening it when the session has none), closes the dashboard/popup, and sends
  `focus:<agent id>` once through a `ChatView` builder option when the tab is TSP-live with a composer (pending ≤ 15 s,
  else a toast). Disabled with a reason for advisors and for sessions whose tab is in the terminal view. Esc / the
  exit chip / crumbs are omp's own; the `omp.composer.focus` header is drawn as a clear "Viewing <id> · Esc main"
  chip (accent outline) with clickable crumbs/exit.
- **Dashboard parity**: top tabs **Agents | Activity**. Agents rows gain the role badge (tag table: key uppercased;
  `title "Model role"`), `N unread` (live), `↳ <parent>` chip in flat view, a ctx bar (`context_tokens` / catalogue
  window, tooltip `Context X / Y`, hidden when unknown), hub sort order, and fuzzy id/name match added to the search;
  the card's subagent section header shows `$cost · duration · N req · N tok` (omp's aggregate). Revive = parked or
  aborted with live control. **Activity**: rows of one session's subagents (session chooser; default = focused card) via
  `ActivityWatcher` only while the tab is shown; filter All/Errors/Responses/Tools, agent scope All / selected / its
  subtree, Follow (stick to newest), search; row = kind glyph, status tone, title, summary, agent, relative time; click
  → agent popup at that row (Tool → its call, Response → the assistant message at `at`, else the end); hover button
  Open in chat view.
- **Jobs sheet**: in `omp.overlay.jobs`, task-job list items and the `omp.jobs.facts` Agent value are matched to
  `Cx::agents` (exact id, then the existing `tile_agent` fallback) and get the model chip + thinking badge (same look as
  wait tiles; detail adds Model / Thinking rows). Split panes: only the pane of the tab the metas belong to gets them.

### As built (Wave 22)
- deck-core: `AgentSummary.model_role` (`#[serde(default)]`); `agents::{ActivityKind, ActivityStatus, ActivityRow,
  ActivityWatcher, AgentActivity}` (`AgentActivity` = the synchronous core; `LineTail::seek_start_window` starts a tail
  at `len − 256 KiB` on a line boundary); `ctl::LiveAgent.unread` (extension: cached `createAgentHubRuntime({})`, live
  value `0` observed on 18.17.0).
- deck-service: `TspComposer.viewing` + `TspComposer::viewing_refusal()`; the injector refuses every step (hotkeys,
  draft clear, attachments) while viewing.
- omp-deck: `Redirect::AgentHub`; `DashTab`, `DashAction::{OpenInChat, AgentAt}`, `dashboard::activity`;
  `PopupAction::OpenInChat`, `PopupState::at` + `transcript_view::Anchor`; `ChatView::focus_agent` → `FocusOutcome`
  (`events::focus`/`viewing`); `agent_ctl::chat_blocked`; `Tab::viewing_refusal()` used by `app/bar.rs` and
  `resume_model`. Deviations: pending focus keyed by session path (a tab-less card opens its tab asynchronously);
  hub sort applies to the flat view (tree view keeps spawn order with running subtrees first).
- One identity painter, `tools::agent_identity(kind, model, thinking, live)`: type badge, model chip (shortens to keep
  the level on the line), thinking = effort ring + short level name while live, text badge once settled. Used by agent
  card heads, `wait` job tiles (`identity_line`, always the text badge: omp's progress ring sits beside it), the jobs
  sheet, and the head of a `omp.tool.task` card with exactly one `agent` child (`task_identity`: name + identity in
  place of omp's "1 agent" target; agent node props first, `Cx::agents` facts fill gaps; several agents keep the
  count). Job tiles get the identity whenever their first child is `omp.job.tile.head` — tiles with omp's
  `omp.job.tile.lead` row included (0.27.0 enriched head-only tiles only); identity capped at 60 % of the line.
  Verified live on omp 18.18.0 (task + wait with a lead row) and by `wait_tiles_with_a_lead_line_keep_it_and_gain_their_identity`
  / `a_one_agent_task_head_names_its_agent_model_and_thinking` (both fail on 0.27.0).
- Verified live (omp 18.17.0, Xvfb, sandbox `PI_CODING_AGENT_DIR`): Alt+A → dashboard (omp's hub gone); popup "Open
  in chat view" on a nested parked subagent → Viewing chip with the parent crumb; Compact refused with the viewing
  text; Esc → main transcript; `/hub` → Activity (130 events, Errors 4); error row → popup at that failed call; flat
  view `↳ BackendFoundation` chips; jobs sheet row + detail show `opencode-go/deepseek-v4.1-flash` / `low` / `task`.
  The ctx bar is hidden for subagents whose model is not in the catalogue (logged-out provider), by design.

## omp 18.18 HTML-form `ask` on the phone (user, 2026-11-10: "yes, fix the phone side too")

omp 18.18's `ask` tool takes one `html` `<form>` and calls `ctx.ui.formDialog(html, opts)` (falls back to per-field
`select`/`input` only when that member is absent). `ompdeck-ctl.ts` did not wrap it, so the phone never saw an ask.
Facts: `docs/notes/tsp.md` "The ask form"; omp source `packages/tui/src/html-form/{parse,data}.ts`,
`coding-agent/src/tools/ask.ts`, `modes/controllers/extension-ui-controller.ts` `showFormDialog`.

### Extension (`crates/deck-core/assets/ompdeck-ctl.ts`)
- Wrap `formDialog` (options at arg 1) beside the six existing members with the same race/abort pattern. It is
  optional: absent (omp < 18.18) ⇒ not wrapped and `uiState.hook` is still decided by the six existing members only.
- Parse with omp's own `parseHtmlForm` (`…/html-form/parse`) and use `fieldQuestions`, `defaultFormData`,
  `choiceValue`, `textValue`, `fieldError` (`…/html-form/data`), imported dynamically from
  `@oh-my-pi/pi-coding-agent/tools/html-form/*` (newer omp, verified 19.2.1, where `@oh-my-pi/pi-tui` no longer exists
  for extensions) else `@oh-my-pi/pi-tui/html-form/*` (older omp); both failing ⇒ no pending entry (the TUI dialog
  still works), logged.
- Pending entry: `{id, kind:"form", title:"Ask", timeoutMs?, form:{sections, fields}}` (camelCase, `str()` 16 KiB cut):
  - `sections[] = {title: Span[], blocks: Block[]}`; `Span = {text, style?: "code"|"strong"|"em"}`;
    `Block` tagged `kind`: `text {spans, heading}`, `list {items: Span[][], ordered}`, `pre {text}`,
    `table {rows: Span[][][], headerRows}`, `image {alt}` (img and svg), `field {field: <index into fields>}`.
  - `fields[]` tagged `kind`: `choice {name, question, label, multi, select, other, required, options:
    [{label: Span[], checked, disabled}]}` (option `value`s stay in the extension); `text {name, question, label,
    type, multiline, value, placeholder, required, min?, max?, pattern?, minLength?, maxLength?, rows}`.
  - Caps: 20 sections, 60 blocks per section, 40 fields, 100 options per field, 50 list items / table rows,
    10 table columns. `field` blocks past the field cap are dropped.
- Answer value (`answer_ui.value`) for a form: `{"fields":[<one per listed field, in order>]}`, each
  `{"checked":[u32],"other":string|null}` (choice) or `{"text":string}` (text); `null` = cancel as before. The
  extension builds the data from `defaultFormData(form)` (hidden inputs and unlisted fields keep their defaults),
  sets/deletes each answered named field with `choiceValue(field, Set(checked), other ?? undefined)` /
  `textValue(field, text)`, then checks every named field with `fieldError`: the first error replies
  `{ok:false, error:"<question>: <message>"}` and leaves the request pending; else it resolves `{data}`
  (`ExtensionFormDialogResult`). A malformed value (wrong count/kind) replies `{ok:false, error:"bad form answer"}`.
- `reanswerAsk` (tree "re-answer ask"): omp 18.18's `reopenAsk` carries `{toolCallId, html}`; execute the AskTool
  with `{html}` when present, else the old `{questions}`.

### deck-core (`ctl.rs`, done by the orchestrator)
`PendingUiKind::Form`; `PendingUi.form: Option<UiForm>`; `UiForm {sections: Vec<UiFormSection>, fields:
Vec<UiFormField>}`, `UiFormSection {title: Vec<UiSpan>, blocks: Vec<UiFormBlock>}`, `UiSpan {text, style:
Option<String>}`, `UiFormBlock {Text{spans,heading}, List{items,ordered}, Pre{text}, Table{rows,header_rows},
Image{alt}, Field{field: u32}, Other}` (`#[serde(other)]`), `UiFormField {Choice{name, question, label, multi,
select, other, required, options: Vec<UiFormOption{label, checked, disabled}>}, Text{name, question, label,
input_type ("type"), multiline, value, placeholder, required, min/max: Option<f64>, pattern, min_length,
max_length, rows}}`.

### Device protocol (`deck-remote::api`, additive, new feature)
- `FEATURE_FORM = "form"`. The gateway's `Welcome.features` lists `s4` and `form`; it lists a `form` request in
  `LiveSession.pending_ui` only to a device whose hello announced `form` (others see nothing, as before).
- `UiKind::Form`. `UiRequestView.form: Option<UiFormView>` with `#[serde(default, skip_serializing_if =
  "Option::is_none")]` so every existing message (api-v1.json, api-s4.json) stays byte-identical.
- `UiFormView {sections: Vec<UiFormSectionView>, fields: Vec<UiFormFieldView>}`; `UiFormSectionView {title:
  Vec<UiSpan>, blocks: Vec<UiFormBlock>}`; `UiSpan {text, style: Option<SpanStyle>}`, `SpanStyle {Code, Strong, Em}`
  (unknown ctl styles ⇒ `None`); `UiFormBlock` tagged `kind`: `text {spans, heading}`, `list {items, ordered}`,
  `pre {text}`, `table {rows, header_rows}`, `image {alt}`, `field {index}`; `UiFormFieldView` tagged `kind`:
  `choice {name, question, label, multi, select, other, required, options: Vec<UiFormOption {label, checked,
  disabled}>}`, `text {name, question, label, input_type, multiline, value, placeholder, required, min:
  Option<String>, max: Option<String>, pattern, min_length: Option<u32>, max_length: Option<u32>, rows}`.
  `min`/`max` are the number as decimal text (JS `String(n)`; Rust: shortest round-trip `f64` display) because
  `LiveSession` derives `Eq`.
- Device caps (gateway applies): strings `MAX_UI_TEXT`, options `MAX_UI_OPTIONS`, `MAX_FORM_FIELDS = 40`,
  `MAX_FORM_SECTIONS = 20`, `MAX_FORM_BLOCKS = 60` per section, list items/table rows 50, table columns 10,
  `MAX_FORM_SPANS = 64` per span list. `field` blocks pointing past the listed fields are dropped.
- `UiAnswer::Form { fields: Vec<UiFormAnswer> }`; `UiFormAnswer` tagged `type`: `choice { checked: Vec<u32>,
  other: Option<String> }`, `text { text: String }` (deny_unknown_fields, missing optional accepted).
- Vectors: new generated `crates/deck-remote/tests/vectors/api-form.json` (same layout as api-s4.json), pinned in
  `tests/wire_freeze.rs`, mirrored by `pwa/test/api-form-vectors.test.ts`. api-v1.json / api-s4.json unchanged.

### Gateway (`deck-service`)
- `views::ui_request` maps `PendingUiKind::Form` + `form` with the caps; `live_sessions` filters `Form` requests
  for devices without `form`.
- `ui_answer::UiAnswer::Form { fields: Vec<FormAnswer> }`, `FormAnswer {Choice{checked, other}, Text{text}}`;
  `value_for` checks: kind form; answer count == listed field count; each answer's kind == its field's; checked
  indices exist, are unique and not disabled; a non-multi field ≤ 1 checked; `other` only when the field has
  `other`; then emits the extension's value above. Required/pattern/number checks stay omp's (`fieldError`) and come
  back as the ctl error (`Failed`).
- Live gates move to the html ask (omp 18.18 rejects `questions`): `remote_device_live.rs`, `pwa_live_stack.rs`,
  and any other live test that scripts `ask` with `questions`.

### PWA (`pwa/`)
- `remote/api.ts` mirrors the types/decoders/encoders and `FEATURE_FORM`; the hello announces `s4` and `form`.
- `PendingUi.tsx` `FormEditor` + pure logic in `pending.ts`: sections (title), blocks (spans with code/strong/em,
  lists, pre, tables, image alt), fields in place: radio/checkbox rows with the free-text Other (radio: Other is
  exclusive with the options), single `<select>` as a native select, text inputs typed by `input_type`
  (`number`/`email`/`url`/text) and textareas with `rows`; required marker; client checks mirroring omp's
  `fieldError` messages for instant feedback; Submit (valid only) and Cancel; `answerLabel` for forms; an error from
  the gateway (omp's own check) shown on the card.
- `e2e/live/spec.ts` ask step uses the form card.

## Backup activity chip in the title bar (user, 2026-11-10)

User: "when i click backup to … from the right click of a project folder and start a sync, or when i start a sync
from settings, there is no progress bar visible, only at the end it says finished … we should show one, and it
shouldn't be blocking, it should be a chip/card on the top bar (title bar) that'll show the percentage bar etc, and
hover will show more details (and possibly ability to cancel the action)".

Decision: the chip shows **whatever job holds the gateway's backup lane** (this window's, another window's, the
phone's, or an automatic pass), because the gateway owns the lane; the window's own `SyncUi.job` stays for dialogs.

### Protocol (`deck_service::gateway::protocol`)
- `BackupView.busy: Option<String>` becomes `busy: Option<LaneJob>`:
  ```rust
  pub struct LaneJob {                 // Clone, Debug, PartialEq, Eq, Serialize, Deserialize
      pub label: String,               // human, e.g. "Backing up ~/proj", "Automatic settings backup"
      pub kind: LaneKind,
      pub origin: LaneOrigin,
      pub started_unix_ms: u64,        // when the lane was claimed
      pub progress: Option<Progress>,  // latest report (same stage strings as today); None = indeterminate
      /// Automatic project passes: (1-based folder index, folders in this pass).
      pub pass: Option<(u32, u32)>,
      pub cancellable: bool,           // Mutation::CancelBackupJob would stop it
      pub cancelling: bool,            // a cancel was asked and the job has not ended yet
  }
  pub enum LaneKind {                  // Clone, Debug, PartialEq, Eq, Serialize, Deserialize
      ConfigBackup,                    // Mutation::Backup and the automatic settings backup
      ConfigRestore,                   // PrepareRestore + ApplyRestore
      ConfigDelete { count: usize },   // DeleteBackup(s)
      ProjectBackup { project: PathBuf },
      ProjectRestore { target: PathBuf },       // ProjectPrepareRestore + ProjectApplyRestore
      ProjectDelete { count: usize },           // ProjectDeleteBackup(s)
      Account,                          // Drive sign-in finish / sign-out, server connect / forget, connect on desktop
  }
  pub enum LaneOrigin { Automatic, Desktop, Device(String) } // Device = the paired device's name
  ```
- `Mutation::CancelBackupJob` (no payload): cancels the job holding the lane, whoever started it. Refused
  `"no backup job is running"` / `"this job cannot be cancelled"`. Inline result (`Done::Unit`-style like other
  inline mutations). Not a device op (no phone route in this step).
- Cancellable: `ProjectBackup`, `ProjectPrepareRestore`, `ProjectApplyRestore` (as today) **and automatic project
  folders** (they get a real cancel flag). Cancelling an automatic project folder also drops the rest of that pass
  (next pass on the next interval); a cancelled automatic folder is logged, never stored as `last_error`. The
  automatic settings backup and account/delete jobs stay non-cancellable.
- Progress: lane jobs' `Fin::Progress` (already throttled by `Reporter`) also updates `LaneJob.progress` and marks the
  Backup topic dirty; automatic project folders report progress the same way (throttled the same).
- The phone's s4 view keeps a string: `busy = LaneJob.label` (scrubbed as today); api vectors unchanged.
- The precheck refusal keeps naming the job: "Another backup job is running ({label}); try again."

### Desktop (`omp-deck`)
- Pill in the **title strip** (the CSD row with the logo, centred tab title and window buttons), immediately left of
  Minimize; the centred title keeps a symmetric side reserve so it never overlaps the pill (user correction: it first
  landed in the tab row). With native decorations there is no title strip, so the pill sits in the tab row's right
  group. Shown while `backup_view().busy` is `Some`: kind icon (upload for backup,
  download for restore, trash for delete, user for account), short label (folder basename / "Settings"), a slim
  progress bar (determinate when `progress.total > 0`, else an animated indeterminate sweep that repaints only while
  shown), and the percent. Bounded width; elided label; "Cancelling…" while `cancelling`.
- Hover: an interactive card (`card.rs` chrome: icon tile header + gradient rule, "▸ KEY" rows with badges): what +
  folder (full `~` path), destination (Google Drive / server), stage with percent, amount (bytes as human sizes for
  byte stages; items for Scanning), folder N of M (automatic pass), started by (Automatic / This desktop / phone
  name), elapsed, and a danger **Cancel** DraftButton when `cancellable` (else a muted "Can't be cancelled"). The
  pointer can move onto the card to press Cancel.
- Click on the pill opens Settings → Project sync for project kinds, Settings → OmpDeck → Backup for config/account.
- Palette: "Backup: Cancel running job" while a cancellable lane job runs (same gated path as the card).
- Results are still reported by the existing toasts / Sync page; the pill simply disappears when the lane frees.

## Android companion wrapper and encrypted FCM (user, 2026-11-10)

- Android is a WebView wrapper of the existing React companion, not a Kotlin UI rewrite. The UI is bundled in
  the APK at `https://appassets.androidplatform.net/index.html`; existing browser/PWA support stays.
  Native UI updates require an APK update; the self-hosted encrypted relay and gateway remain the session route.
- Package: `io.github.lavinhoque33.ompdeck`. The privileged bridge exists only for the bundled origin's main frame
  through AndroidX WebKit's origin-scoped web messaging. External pages open outside that WebView. No cleartext,
  broad file permissions, unrestricted JavaScript interfaces, Android backup of pairings, or release debugging.
- Bridge requests are JSON `{id, method, params}` and replies `{id, result}` or `{id, error}` through
  `OmpDeckAndroid.postMessage`/`onmessage`. Async events are `{event, detail}`. Methods cover `info`, `pushState`,
  `pushEnable`, `pushSubscription`, `pushForget`, `pushLabels`, `setPresence`, `saveFile`, `finish` and the APK
  update methods below; events cover `push_changed`, `visibility`, `open`, `back` and `update`. Notification
  permission/config import and APK installation require a user tap.
  Native lifecycle visibility gates gateway presence even when WebView document visibility does not change.
- `pushSubscription {desktop, label}` returns `{token, key, desktop}`: current FCM token and per-desktop random
  32-byte AES key as unpadded base64url, protected at rest by Android Keystore. Desktop ids are 64 lowercase hex
  gateway public-key ids. Disabling/forgetting one desktop removes only its key and pending notifications.
- Additive `FEATURE_ANDROID_PUSH = "android_push"` and View/nonjournaled `Op::PushAndroidSubscribe {token, key,
  desktop}` (`push_android_subscribe`); advertised in Welcome only when a valid FCM sender is configured.
  Existing `push_unsubscribe`, `push_prefs`, device subscription state and canonical notification policy apply
  to either transport. Browser and native registrations are mutually exclusive per paired device; refresh
  retains preferences. `Device.android_push` is optional and absent in old registry files.
- FCM HTTP v1 is sent directly by the gateway using a local service account
  (`OMP_DECK_FCM_CREDENTIALS` or `fcm-service-account.json` in its secrets directory). Only fixed Google OAuth/FCM
  endpoints are used; account-supplied URLs are not trusted. Credentials never go in the APK, device protocol
  or relay. Sender work is bounded/off-thread, with cached OAuth authorization. Only UNREGISTERED invalidates
  an exact unchanged native registration; configuration/auth errors do not silently erase a subscription.
- FCM data: `{v:"1", desktop, nonce, ciphertext}`. Nonce: random 12 bytes; AES-256-GCM ciphertext includes its
  16-byte tag, both base64url. AAD: UTF-8 `ompdeck-android-push-v1:` followed by desktop id. Plaintext is the
  existing bounded declarative notification payload plus encrypted `expires_unix_ms`. Native verifies expiry,
  rejects replay/malformed messages, suppresses only the visible desktop, and adds the desktop id to navigation.
  Google sees delivery metadata and opaque desktop ids, not notification content or session paths.
- Firebase Android configuration is provisioned at runtime from the paired desktop, never compiled into
  the APK. Put the public `google-services.json` once beside the gateway's `fcm-service-account.json`
  (or name it with `OMP_DECK_FCM_ANDROID_CONFIG`); the gateway reads it once at startup, validates the
  OmpDeck package/project against its configured sender and exposes only a normalized public Android
  client in optional `PushStateView.android_config`. Raw files, private keys and local paths never
  cross the device protocol. Absent/invalid/mismatched client setup is reported on the desktop side.
- A new phone's **Push notifications** tap uses that encrypted device-feed configuration in
  `pushEnable {config?: string}` before Android's permission prompt. No phone-side JSON picker.
  Already-configured phones keep their configuration, registrations and per-desktop keys; automatic
  provisioning never resets or replaces them. Permission is still requested only from a user tap.
  A Firebase project and matching client/server configuration remain external prerequisites;
  missing setup is never treated as successful notification delivery.
- `api-android.json` is a separate pinned shared vector; existing v1/s4/form vector bytes stay unchanged.

### Android APK updates and release assets (0.28.2)

- The native updater checks this repository's fixed GitHub latest-release endpoint on launch and every six
  hours while foreground; automatic checks are toggleable, manual checks always available. The APK has its own
  update banner and Settings card, independent of a paired/online desktop or Manage permission. Browser/PWA
  service-worker updates stay unchanged.
- Bridge methods `updateState`, `updateCheck`, `updateInstall` take empty params; `updateConfigure` takes
  `{auto_check: boolean}`. Replies and the `update` event contain:
  `{current, latest?, phase, downloaded, total?, checked_unix_ms?, auto_check, error?}`. Optional values are
  JSON null; `phase` is `idle | checking | available | downloading | ready | installing | error`.
  Calls return immediately and async changes arrive as events. `ready` can carry installer cancellation,
  permission-denial or launch-failure feedback in `error`; UI displays it regardless of phase and allows retry.
- `updateInstall` is an explicit user action. Only newer `OmpDeck-<version>.apk` assets with the published
  `.apk.sha256`, expected package/version and installed signing certificate may reach Android's installer.
  HTTPS redirects are restricted to GitHub's API/release hosts; response sizes, redirects and timeouts are bounded.
  Downloads/cache are private; the non-exported `.updates` FileProvider grants read-only access to verified APKs.
  Android's unknown-source permission and installation confirmation remain mandatory; no silent installation,
  arbitrary URL/path bridge arguments, or release debugging. Backgrounding revokes automatic installer consent;
  cancellation keeps a verified download retryable.
- Tagged releases require successful Linux, Windows x64 and signed Android jobs. Version comes from the
  workspace (`major*1000000 + minor*1000 + patch` Android code); signing secrets stay in encrypted GitHub Actions
  repository secrets, never source or artifacts. The signing fingerprint is pinned. APK + sidecar join
  `SHA256SUMS`; a draft becomes public only after all release assets upload. Firebase sender credentials never
  enter CI.
- Rust and PWA dependency audits also gate publication. Bundled SQLite uses patched `libsqlite3-sys` 0.39+
  through `rusqlite` 0.41 (RUSTSEC-2026-0459); the advisory is fixed, not ignored.

## Mobile model-selector parity (user, 2026-11-11)

- Phone model picker: All providers + provider counts, provider groups, Favorites first in starring
  order, independent star buttons, and the desktop's newest-first ordering. Search ANDs whitespace-
  separated words case-insensitively over provider/id/name; search never reranks a provider subset.
- `deck_core::model_order::order(&[(&str, &str)]) -> Vec<usize>` is the single ordering implementation
  used by the desktop picker and gateway device catalog. Provider ids remain distinct/case-sensitive;
  groups sort alphabetically ignoring case. An unavailable saved provider displays as All providers.
- Shared `AppConfig.favorite_models` / `model_provider_filter` are read and committed through the
  gateway's `SettingsService`, not phone-local storage. Unavailable favorites remain visible (disabled
  selection, enabled unstar); favorites also remain in their ordinary provider group, as on desktop.
- Additive v1 Control/journaled operations: `model_favorite {selector, favorite: bool}` sets the desired
  state idempotently; `model_provider {provider?: string|null}` chooses a provider or All. Strings are
  1–512 UTF-8 bytes when present. Existing permission checks and settings field-conflict handling apply.
- `models` replies add optional `favorites` (omitted empty) and `provider` (omitted absent); old replies
  decode with empty defaults. New operations need no feature gate; old gateways answer unsupported.
  `api-models.json` extends the shared Rust/TS vectors; earlier vector files stay byte-identical.
- Opening the picker refreshes both catalog and preferences. Preference controls wait for that refresh
  and serialize writes; older catalog requests cannot replace newer results. Starring/filtering never
  switches a model or closes the picker; model/effort selection keeps its existing command routes.
- Verification: `bun run live --models` covers real relay/gateway/omp, provider groups/order, phone↔desktop
  preferences, unavailable favorites, and an actual completion using the chosen model. Isolated
  `remote_device_model_preferences` covers desired-state writes, persistence and View-only refusal.

## Mobile Running section (user, 2026-11-11)

- Mobile Sessions presents a single running card above the explorer. A horizontal swipe advances
  one card; vertical swipes scroll the screen. Arrows provide the same navigation. Returning from
  a conversation restores the selected session. Feed updates do not rotate the card.
- Merge `live` controllers and the existing s4 `running` backend feed without duplicating a controller's
  backend. Exclude exited controllers even while backend discovery catches up. See “Running lists
  ordered by recency” for ordering.
- Fresh controllers navigate with `liveKey` even before a persisted session id exists; tools open their
  terminal, saved sessions open their conversation and retain the shared session-actions sheet.
  Unmapped/unattachable processes open the existing Running manager rather than an invalid conversation.
- Search filters the section alongside history. Empty Running is hidden; bulk-selection mode keeps the
  existing history selection surface. The existing Running manager retains process RAM and confirmed kills.
- Projects, Recents and Bookmarks remember the most recent choice. Attention appears only for sessions
  that need input and returns to that choice once the last request is resolved.

## Provider login wizard (user, 2026-11-11)

User: replace typing `/login` inside omp with a native OmpDeck flow. Picked: home = **Usage → Accounts**; status-bar
hint = **key badge on the usage chip** (a "Log in" chip when nothing is logged in); entry points = model picker,
first run, palette + app menu; phone later. Agent → OmpDeck tools follow as a separate wave.

### Verified facts (installed omp 18.18.9, isolated `HOME`/`XDG_*`/`PI_CODING_AGENT_DIR`, 2026-11-11)
- With no credential omp exits "No default model selected" **after** awaiting extension factories but **before**
  `session_start`: helper work runs in the async factory (like `ompdeck-sess.ts`), never in an event handler.
- Host-package **static** imports resolve in the compiled binary; literal dynamic `import()`s of
  `@oh-my-pi/pi-coding-agent/config/settings` in a file without static host imports did **not** ("Cannot find
  package"). The helper uses static imports only:
  `discoverAuthStorage, ModelRegistry, Settings` from `@oh-my-pi/pi-coding-agent`;
  `listLogoutAccounts` from `@oh-my-pi/pi-coding-agent/slash-commands/helpers/logout`;
  `getOAuthProviders, getOAuthCredentialProvider` from `@oh-my-pi/pi-ai/oauth`; `getProjectDir` from `@oh-my-pi/pi-utils`.
- Storage exactly like `omp login` (`cli/login-cli.ts`): `Settings.init({cwd})` → `discoverAuthStorage(undefined,
  {settings})` (local `agent.db` or the auth broker) → `new ModelRegistry(auth)`; `auth.close()` at the end.
- `getOAuthProviders()` → 91 `{id, name, available, storeCredentialsAs?}` in omp's `/login` order; aliases
  `zai-coding-plan→zai`, `devin-cli|devin-windsurf→devin`, `openai-codex-device→openai-codex`. No flow kind exists.
- `auth.oauth.login(id, {signal, onAuth, onPrompt, onProgress, onManualCodeInput})` → identity (`{type:"api_key"}`
  for keys) or throws (`LoginCancelledError` on abort; provider errors e.g. `ProviderHttpError … 401`). Observed:
  anthropic `onAuth{url: claude.ai/…, launchUrl: http://localhost:54545/launch, instructions: "…paste the final
  redirect URL or authorization code…"}`; github-copilot `onPrompt{message:"GitHub Enterprise URL/domain (blank for
  github.com)", allowEmpty:true}` **before** `onAuth{url: github.com/…, instructions:"Enter code: 0B90-E292"}`;
  deepseek `onAuth{dashboard url, instructions}` → `onPrompt{message:"Paste your DeepSeek API key",
  placeholder:"sk-..."}` (**no `secret` flag**) → `onProgress "Validating API key..."` → 401 error; vllm empty answer
  stores (`allowEmpty`, `emptyFallback`).
- Logout = what 18.18.9's `logoutCredential` does: `auth.credentials.reload()` → `removeById(store, credentialId)` →
  `registry.refreshProvider(store, "online")` (+ `session.refreshScopedModels()` in a live session). Do **not** call
  `logoutCredential` (18.18.9 signature is `(session, provider, id)`, differs from the 18.12 source).
  `listLogoutAccounts(auth, loginId, sessionId)` → `[{credentialId, provider(store), label, detail, type, active}]`
  (verified). After login: `registry.refreshProvider(storeCredentialsAs ?? id, "online")`.
- Other omp processes adopt a new credential on their next resolution (SQLite `data_version`); their model lists
  need `refreshProvider` (`[INFERENCE]` from source; implementer verifies `ctx.modelRegistry.refreshProvider` in a
  live extension ctx).

### deck-core (`omp/auth.rs` + `assets/ompdeck-auth.ts`)
- Asset `ompdeck-auth.ts`, installed by `ctl::install_auth_extension(dir)` (same hardening as the others). Run:
  `omp --mode rpc --no-session --no-extensions -e <ext>` (cwd `platform::home_or_root()`, stdin null, `NO_COLOR=1`,
  `Omp.env` applied, `headless`, `spawn_killable`) with env `OMPDECK_AUTH_REQ` (one JSON request), `OMPDECK_AUTH_OUT`
  (NDJSON events, appended + flushed per line) and `OMPDECK_AUTH_DIR` (answers dir). Inert unless all are set.
  Requests: `{"op":"list"}` · `{"op":"login","provider":id}` · `{"op":"logout","provider":id,"credentialId":n}`.
  Events: `{"t":"providers","providers":[{id,name,available,store,disabled,origin:{kind,envVar?}|null,accounts:[…]}]}`;
  `{"t":"auth",url,launchUrl?,instructions?}`; `{"t":"prompt",seq,message,placeholder?,allowEmpty,secret}`;
  `{"t":"manual",seq}` (paste field for the redirect URL / code, racing the callback); `{"t":"progress",message}`;
  `{"t":"done",store,label?}` (label from the identity: email / accountId / orgName, never a token);
  `{"t":"logged_out",removed,remaining?}`; `{"t":"error",message,cancelled}`. `disabled` = omp's `disabledProviders`
  setting (read from the `Settings` instance; verify the accessor in 18.18.9). `seq` increases per login.
- Answers: Rust writes `<dir>/answer-<seq>.json` = `{"value":…}` via temp file + rename (0600 on Unix); the helper
  polls ~100 ms, reads, **deletes** the file, resolves that `seq`'s promise. `<dir>/cancel` (empty) → the helper aborts
  its `AbortController` (omp closes its callback server) and reports `error{cancelled:true}`. Overall cap 15 min.
  The tempdir is private (0700) and dropped with the run. Answers are never logged.
- API (blocking ones run off the UI thread):
  ```rust
  pub struct LoginProvider { pub id: String, pub name: String, pub available: bool, pub store: String,
      pub disabled: bool, pub origin: Option<AuthOrigin>, pub accounts: Vec<StoredAccount> }
  pub struct AuthOrigin { pub kind: String /* "oauth" | "api_key" | "env" | … as omp reports */, pub env_var: Option<String> }
  pub struct StoredAccount { pub credential_id: i64, pub label: String, pub detail: String,
      pub kind: String /* "oauth" | "api_key" */, pub active: bool }
  pub struct LogoutOutcome { pub removed: bool, pub remaining: Option<String> }
  pub enum LoginEvent {
      Auth { url: String, launch_url: Option<String>, instructions: Option<String> },
      Prompt { seq: u64, message: String, placeholder: Option<String>, allow_empty: bool, masked: bool },
      Manual { seq: u64 },
      Progress(String),
      Done { store: String, label: Option<String> },
      Failed { message: String, cancelled: bool },
  }
  impl Omp {
      pub fn login_providers(&self) -> Result<Vec<LoginProvider>, AuthError>;          // ≤ 20 s
      pub fn logout(&self, provider: &str, credential_id: i64) -> Result<LogoutOutcome, AuthError>;
      pub fn login(&self, provider: &str) -> Result<LoginRun, AuthError>;              // spawns, returns at once
  }
  impl LoginRun {                       // Drop kills the process tree and removes the tempdir
      pub fn poll(&mut self) -> Vec<LoginEvent>;   // non-blocking; process exit without done/error → Failed(stderr)
      pub fn answer(&self, seq: u64, value: &str) -> io::Result<()>;
      pub fn cancel(&mut self);                     // cancel file, kill after 2 s
  }
  ```
  `masked = secret || message` matches (case-insensitive) `api key|api-key|apikey|token|secret|password|passcode|
  cookie` (pure fn, unit-tested). `AuthError` is a `thiserror` enum (Io / Failed(omp message or stderr) / Timeout).
- ctl (live tabs): new client op `refresh_provider {provider}` → `ctx.modelRegistry.refreshProvider(provider,"online")`
  (+ the scoped-model refresh when the ctx exposes it); reply `{ok}`. `CtlCommand::RefreshProvider { provider }`.

### deck-service (gateway)
- `Topic::OmpAccounts` (interest-driven) → `TopicValue::OmpAccounts(OmpAccountsView)`:
  ```rust
  pub struct OmpAccountsView { pub providers: Vec<LoginProvider>, pub loading: bool, pub error: Option<String>,
      pub login: Option<LoginView>, pub generation: u64 /* +1 after each successful login/logout */ }
  pub struct LoginView { pub job: u64, pub provider: String, pub name: String,
      pub auth: Option<LoginAuth>, pub prompt: Option<LoginPrompt>, pub manual: Option<u64>,
      pub progress: Vec<String> /* last 6 */, pub outcome: Option<LoginOutcome> }
  pub struct LoginAuth { pub url: String, pub launch_url: Option<String>, pub instructions: Option<String> }
  pub struct LoginPrompt { pub seq: u64, pub message: String, pub placeholder: Option<String>,
      pub allow_empty: bool, pub masked: bool }
  pub enum LoginOutcome { Done { label: Option<String> }, Failed(String), Cancelled }
  ```
  The list loads on subscribe when absent or older than 60 s, on `Mutation::OmpAccountsRefresh`, and after every
  login/logout. A finished `login` stays in the view (outcome) until the next login starts or 10 min pass.
- Mutations (journaled; no secrets in them): `OmpLogin { provider }` → `Done::OmpLogin { job }` (refused "Another
  login is in progress ({name})" while one runs; refused when omp is missing); `OmpLoginCancel { job }` (inline);
  `OmpLogout { provider, credential_id }` → `Done::OmpLogout(LogoutOutcome)`; `OmpAccountsRefresh` (inline).
- **Answers are not mutations** (the journal hashes ops): `Request::OmpLoginAnswer { job: u64, seq: u64, value:
  SecretText }`, never journaled or logged; a wrong job/seq is ignored. One login at a time, gateway-wide; it runs on
  its own thread (not a lane), polled ≤ 100 ms, view updates mark the topic dirty.
- After a successful login or logout: `generation += 1`, reload the list, run the usage refresh (as
  `Mutation::UsageRefresh`), and best-effort `CtlCommand::RefreshProvider { provider: store }` to every running session
  with live control (errors ignored).
- No device (phone) op in this step.

### omp-deck
- **Login wizard** modal (`card.rs` chrome, `theme::dialog_margin()`, DraftButtons), opened with an optional
  preselected login id or store id (resolved once the list arrives; store → the entry with `id == store`, else its
  first alias). Steps: (1) provider picker — search over name/id, "Signed in" section (accounts or origin) then all
  providers in omp's order, `disabled` hidden, unavailable greyed, origin badge (login / API key / env: VAR); (2) flow —
  provider header, progress line, auth block (Open in browser = `launch_url ?? url`, Copy link, instructions; a device
  code matching `[A-Z0-9]{4,}(-[A-Z0-9]{4,})+` is shown large with Copy), paste field while `manual` is pending, prompt
  field (masked with a reveal toggle when `masked`, placeholder, Continue enabled on empty only when `allow_empty`);
  (3) result — "Logged in to {name}[ as {label}]" + "Running sessions pick it up on their next request" / error with
  Try again. The browser opens automatically once per job this window started. Closing the wizard during a login
  cancels it. Subscribes `Topic::OmpAccounts` only while shown.
- **Usage → Accounts**: "Add account…" header button → wizard; per provider with stored accounts (from
  `OmpAccountsView`) rows with label, detail, type badge (OAuth / API key), and the usage state merged
  from the usage view (unavailable / disabled reason). Row actions as hover buttons **and** context menu: "Log in
  again" (wizard preselected) on unavailable/disabled rows, "Log out…" (confirm: omp removes the stored credential;
  env/config keys stay) → `OmpLogout`. Env-only providers show the env var, no Log out. Existing usage content stays.
- **Status-bar hint**: amber key badge on the usage chip when the usage view has `disabled_credentials`, or the active
  tab's model provider has no model in the loaded catalog; hover card lists each problem with "Log in…" (wizard
  preselected). When the catalog is loaded and empty (nothing logged in) a compact "Log in" key chip shows where the
  usage chip would be. Chips stay vertically centred; the badge never changes the usage chip's quota tone.
- **Other entries**: model picker — unavailable favorites get a "Log in" hover button (wizard preselected to the
  favorite's provider) and the provider dropdown a footer "+ Add provider…"; first run — the start screen shows a "Log
  in to a provider" step when omp is installed and the catalog is empty; palette "Accounts: Log in to provider…" and
  "Accounts: Manage…" (Usage → Accounts); app menu omp submenu "Log in to provider…", "Accounts…".
- **Chat view redirect** (Wave 21 mechanism): typed `/login` → wizard (`/login <arg>` preselects `arg`); `/logout` →
  Usage → Accounts; omp's own login/logout picker caught pre-draw is closed and redirected (identify it from a real
  TSP capture under an isolated profile). Terminal view keeps omp's.
- On `generation` change: re-query the model catalog (`Query::Models`).

### As built (login wizard)
- `OMPDECK_AUTH_REQ` carries the request JSON itself (no secrets in it), not a file path.
- `disabled` comes from `cfgDisabledProviders.get(settings)` (`@oh-my-pi/pi-coding-agent/config/model-settings`,
  verified on 18.18.9).
- ctl `refresh_provider`: `ctx.modelRegistry.refreshProvider(p, "online")`, then the main AgentSession's
  `refreshScopedModels()` reached through the ctl asset's existing `mainSession()` (`AgentRegistry`); the extension
  ctx has no scoped refresh on 18.18.9. Both calls guarded.
- The 15-min cap and a malformed answer file abort the login and report `cancelled: true`.
- Gateway: `engine/auth.rs`, one `gateway-omp-login` thread driving an `EventSource` seam (tests use a scripted
  source); `GatewayClient::login_answer` sends `Request::OmpLoginAnswer`. The post-auth usage refresh reuses an
  in-flight fetch like `Mutation::UsageRefresh`.
- Review fixes: login job ids are OS-random `u64`s (an open wizard can't adopt another login after a gateway restart);
  `RefreshProvider` also reaches tab-less running sessions (`RunningSnapshot.ctl` ∩ alive, minus managed ctl keys,
  short-lived `CtlClient`s on a worker).
- omp-deck: the wizard deletes egui's stored state (undo history) of every secret field it stops drawing and on
  close; an answered field stays hidden only while the gateway still shows the same seq for < 4 s (a lost answer
  brings it back); Close cancels the accepted job even before the topic shows it; a job that vanishes (or never
  appears within 15 s) → `Step::Gone` ("This login is no longer running", Try again / Back). Usage → Accounts
  matches usage problems to stored accounts by store + identity (`email (org)` form, the store's only API key for
  identity-less keys).

## Agent → OmpDeck tools (user, 2026-11-11)

User picked all five tools: `ompdeck_open_session`, `ompdeck_notify`, `ompdeck_show_changes`, `ompdeck_request_review`,
`ompdeck_sessions`. Main agent only, only in sessions OmpDeck launched with live control, each toggleable in Settings
(applies to sessions started or restarted afterwards).

### Facts (omp source 18.12.6; implementer re-verifies on installed 18.18.9 with `support::fake_model`)
- `pi.registerTool({name, label, description, parameters, approval?, execute(toolCallId, params, signal, onUpdate,
  ctx)})` (`execute` argument order as listed; the `hello.ts`/`api-demo.ts` examples are stale). Result `{content:[{type:
  "text",text}], details?, isError?}`; a throw becomes an error result. `approval` default `"exec"`; tiers
  `"read"|"write"|"exec"`. No execute timeout; Stop aborts `signal`. Subagents get extension tools unless restricted;
  there is no main-only flag → register inside `session_start` when `ctx.agent.kind === "main"` (runtime registration
  auto-activates). TSP shows custom tools as generic cards (args summarized to 160 chars).

### Extension (`assets/ompdeck-ctl.ts`) + ctl (`ctl.rs`)
- Launch env `OMPDECK_TOOLS` = comma list of enabled short names (`open_session,notify,show_changes,request_review,
  sessions`), set by the gateway beside `ctl_env` from `AppConfig.agent_tools`; absent/empty → no tools. Tools are
  registered once per process in the main session's `session_start`.
- `hello` gains `"features":["tools"]` (only when ≥ 1 tool is registered) and `"tools":[names]`.
- New client op `{"t":"subscribe","snapshots":bool,"tools":bool}` (per connection; default `snapshots:true,
  tools:false`, i.e. today's behaviour). A tool request goes to the **first** connected client with `tools:true`.
- Extension → client push `{"t":"tool","id":n,"name":"<short>","args":{…},"root":<session file|null>}` and
  `{"t":"tool_cancel","id":n}` (Stop / abort). Client op `{"t":"tool_result","id":n,"ok":bool,"text":str,
  "details"?:obj}` → reply `{ok}`; unknown id → `ok:false "no such request"`.
- In `execute`: no tools client connected → wait up to 5 s for one, else return `isError` "OmpDeck is not connected to
  this session". A connection that drops with requests pending resolves them `isError` "OmpDeck disconnected".
  Results map `ok:false` → `isError:true`.
- Rust: `WireMsg::{Tool{id,name,args,root}, ToolCancel{id}}`, `CtlCommand::{Subscribe{snapshots,tools},
  ToolResult{id,ok,text,details}}`, `CtlClient::take_tool_requests() -> Vec<ToolEvent>` (`ToolEvent::{Request(ToolRequest),
  Cancel(u64)}`), `CtlClient::features()`. A client sends its `subscribe` after every (re)connect.
- Tool definitions (approval tier; parameters; result text):
  - `ompdeck_open_session` (`exec`): `{prompt?: string ≤16 KiB, cwd?: abs dir (default this session's cwd), model?:
    string, placement?: "tab"|"split_right"|"split_down" (default "tab"), title?: string ≤80}` → "Opened a new omp
    session in <~cwd> (<placement>)". Description: start a parallel omp session in OmpDeck, optionally with an initial
    prompt, model and split placement; it runs independently (use `ompdeck_sessions` to check on it).
  - `ompdeck_notify` (`read`): `{title: ≤120, body?: ≤2 KiB, level?: "info"|"success"|"warning"|"error"}` → "Posted"
    or "Agent notifications are turned off" (not an error). Description: tell the user something that needs their
    attention outside the chat (finished long work, blocked, a decision needed).
  - `ompdeck_show_changes` (`read`): `{path?: repo-relative}` → "Opened the Changes panel (N changed files)".
  - `ompdeck_request_review` (`read`): `{summary?: ≤4 KiB, paths?: string[] ≤50}` → blocks until the user returns the
    review: the comments as text (same formatting as OmpDeck's review prompt) or "The user had no comments" /
    "The user dismissed the review request"; Stop → `isError` "Review request cancelled".
  - `ompdeck_sessions` (`read`): `{}` → up to 30 sessions: title, ~cwd, status (busy/idle/needs attention/exited),
    model, tab open?, last reply snippet ≤300 chars, and whether this session opened it.

### Gateway (`deck-service`)
- A session whose `hello` advertises `tools` keeps its live link always (also with no `Topic::Live` subscriber): the
  gateway connects once to every session launched with control to read `hello`; with `tools` it keeps the link,
  `subscribe{snapshots: <Live subscribed>, tools:true}` (re-sent when Live interest changes), else today's drop rule.
- Each request is attributed to the `Managed` that owns the link; fence by `m.ctl.target()` (generation) and the
  request's `root`. Concurrency per session: ≤ 4 pending; more → `ok:false` "too many pending OmpDeck requests".
- `open_session`: needs a GUI (`to_desktop`; none → `ok:false` "OmpDeck's window is not open"). `ServerEvent::
  AgentOpenSession { request: u64, opener: SessionTarget, cwd: PathBuf, prompt: Option<String>, model: Option<String>,
  placement: Split, title: Option<String> }`; the GUI launches through its normal new-session path with argv `omp
  [--model M] [-- prompt]` (positional MESSAGES; prompt passed as one argv element, never typed), places it relative
  to the opener's tab (split when the opener is visible, else a new tab) and answers `Mutation::AgentToolDone { request,
  ok, text }`. Gateway timeout 30 s. The gateway remembers `opened_by` for `ompdeck_sessions`.
- `notify`: `NotificationCenter::agent_message(target, title, body, level)` → new `Kind::AgentMessage` (inbox entry
  with the agent's title/body, desktop pop-up under the existing desktop/only-when-unfocused/sound rules, `Effect::Mobile`
  with `MobileKind::AgentMessage`), all gated by `NotifyConfig.agent_messages` (default true; toggle off silences every
  path). Rate limit 1 / 10 s per session (excess → "Rate limited; try later", not an error).
- `show_changes`: `ServerEvent::AgentShowChanges { request, target, path: Option<String> }` → GUI focuses the tab (pane),
  opens Changes, selects `path`; answers `AgentToolDone`. No GUI → `ok:false`.
- `request_review`: `ServerEvent::AgentReviewRequest { request, target, summary, paths }` to every GUI (latest one
  focused/raised); `ServerEvent::AgentReviewCancel { request }` on `tool_cancel`/session end. GUI answers `Mutation::
  AgentReviewReply { request, reply: ReviewReply }` (`ReviewReply::{Comments{comments, general}, NoComments,
  Dismissed}`); the gateway formats comments with the existing `build_review` text and resolves the tool. No GUI →
  `ok:false`. A GUI that disconnects leaves the request pending for the next GUI (re-sent on connect).
- `sessions`: answered by the gateway from its controllers/running/sessions state (no GUI needed).
- `AppConfig.agent_tools: AgentTools { open_session, notify, show_changes, request_review, sessions }` (all default
  true) read at launch for `OMPDECK_TOOLS`.

### Phone (no protocol change)
- `PushPrefs` is frozen (`deny_unknown_fields`, `api-v1`/`api-s4` vectors reject unknown fields), so there is no new
  phone toggle: `MobileKind::AgentMessage` is gated by the existing `prefs.attention` (urgency `high`), after the
  desktop gate `NotifyConfig.agent_messages`. Push text: `show_titles` off → "An agent sent you a message"; on →
  "<session title>: <message title>" (cut like other titles). Web Push and FCM payloads keep their current shape.
  No tool UI on the phone; deck-remote, `pwa/` and `android/` are unchanged.

### omp-deck
- Settings → OmpDeck → General "Agent tools" group: five toggles with one-line descriptions + "Applies to sessions
  started or restarted afterwards"; Notifications page: "Agent messages" toggle.
- `AgentOpenSession` / `AgentShowChanges` handlers as above (gated like other desktop opens; window raised).
- Changes panel **review request banner** (styled card header, padding): the agent's summary + requested paths
  highlighted; while pending, the review composer's actions become "Return review to agent" (sends `Comments`), "No
  comments", "Dismiss"; the normal Insert/Send stay for non-requested reviews. A pending request also shows a badge on
  the tab and an inbox entry ("Review requested").

### As built (agent tools)
- `Mutation::AgentToolDone { request, target, ok, text, opened: Option<SessionTarget> }` and `Mutation::AgentReviewReply
  { request, target, reply }` (`opened` = the session an `open_session` started, for `ompdeck_sessions`' opened-by flag;
  request ids are OS-random `u64`s and the engine ignores a reply whose `target` differs, so a late reply can't complete
  another request after a gateway restart). Client helpers `agent_tool_done`, `agent_review_reply`.
- Review requests are transient events: on connect and whenever `GatewayClient::events` drains a `Resync`, the client
  sends `Request::AgentReviewsResync`; the gateway re-emits every pending `AgentReviewRequest` (GUI dedupes by id) and
  then `AgentReviewsReplayed { pending }`, the only point where the GUI prunes reviews it holds. `AgentReviewRequest.
  activate` is true for exactly one GUI on first delivery (the desktop-activation chooser: focused, then newest);
  replays carry false; only that GUI focuses the tab and raises.
- Tool events buffered by a `CtlClient` are cleared when its connection resets (the extension already answered them
  "OmpDeck disconnected"); the gateway probes a session's `hello` for a bounded time, keeps the link only for
  tool-capable sessions, and always sets `OMPDECK_TOOLS` (empty when every tool is off) so an inherited value can't
  re-enable them.
- Inbox `Kind::AgentMessage { title, body: Option<String>, level: String }` (`Entry.title` =
  session label, `Entry.body` = message title + optional body; `is_warn` for warning/error). The frozen phone inbox
  feed shows it as its existing Attention kind with that title/body.
- Config: `AppConfig.agent_tools: AgentTools` (`env_value()` → `OMPDECK_TOOLS`, `deck_core::ctl::OMPDECK_TOOLS_ENV`),
  registered in `deck_service::settings` as a shared field; `NotifyConfig.agent_messages`.
- omp 18.18.9 (live-verified, `deck-core/tests/agent_tools_live.rs`): extension tools default to *discoverable* and
  are missing from the model's top-level tool list, so registration sets `loadMode: "essential"`; `parameters` use
  `Type` from a static `@sinclair/typebox` import; `execute(toolCallId, params, signal, onUpdate, ctx)` (Stop aborts
  the 3rd argument; `ctx.agent.kind === "main"` in the 5th); a `task` subagent's model request lists no `ompdeck_` tools.
- TSP startup readiness (`deck_service::controller::SessionController::activity`): omp emits OSC 7501 `idle` and a
  bootstrap `editor` with `sendable: false` before its submit handler exists; a command composed then is refused
  (`DialogOpen`). A live TSP terminal therefore reports `Activity::Unknown` instead of `Idle` until its dock shows a
  sendable composer, a working row or an ask (`TspFacts`, read by `activity()` itself while unlatched; `drive()` latches
  it once per controller so a later full-screen page never reverts it). Non-TSP terminals are unaffected. Regression
  gates: `remote_device_delete_running.rs` asserts the Compose is `Delivered`; `tsp_run_state_live.rs` (undriven owner).

## Agent tools: send_prompt + wait_session (user, 2026-11-12)

User asked for two more tools so an agent can drive the parallel sessions it opens with `ompdeck_open_session`:
`ompdeck_send_prompt` and `ompdeck_wait_session`. Same rules as the other tools (main agent only, OmpDeck-launched
sessions with live control, per-tool Settings toggle, ≤ 4 pending per session, Stop cancels).

### Handles and ownership (gateway, ephemeral)
- When `open_session` succeeds (`AgentToolDone { opened: Some(child) }`) the gateway creates a **handle** `s-<8 hex>`
  (OS-random, unique within the gateway's lifetime) → `ChildSession { opener_root: PathBuf (the request's `root`,
  canonical), key: SessionKey (child.key), file: Option<PathBuf> (learned when the child's controller / ctl `hello`
  first reports its session file), last: Option<Baseline> }`. This registry replaces `opened_by`; `ompdeck_sessions`'
  "opened by this session" flag comes from it. The open_session result text gains "\nHandle: s-…: use it with
  ompdeck_send_prompt and ompdeck_wait_session." (only when ≥ 1 of those two tools is enabled for the opener).
- A request naming a handle is accepted only when the request's `root` equals `opener_root` (else `ok:false` "Unknown
  session handle"; also for handles that never existed or were lost when the gateway restarted). A child is valid while
  its backend session `key` is alive and, once `file` is known, its current session file equals `file` (else `ok:false`
  "That session has exited or switched conversations; open a new one"). Controller generation changes alone (tab
  closed/re-attached, gateway re-attach) keep the handle valid. Sending to oneself is impossible (a child is never its
  own opener's session).
- If no managed controller exists for `key` (its tab was closed; omp keeps running), send/wait attach one headlessly
  through the existing attach path used by the phone (no GUI tab opened).
- `Baseline { offset: u64, prompt: String }`: for open_session with a prompt, `{0, prompt}` (the child's file is new);
  for send_prompt, the child's session-file length (0 when it has no file yet) read immediately before submitting.
  `last` is replaced by every successful send.

### `ompdeck_send_prompt` (`exec`)
- Params `{session: string (handle), prompt: string 1..=16 KiB, mode?: "send"|"follow_up"|"steer" (default "send")}`.
- Gateway: `Command::Compose` through the same submit path as the device `Op::Compose` (Send needs Idle; FollowUp/Steer
  need Busy; existing refusals apply). An existing human draft in the child's composer is never confirmed away: the
  outcome that would need the draft confirmation fails the tool with "The session has unsent text in its composer; ask
  the user to send or clear it". Waits for the controller outcome (≤ 30 s): `Delivered` → "Sent to <title> (<~cwd>).
  Use ompdeck_wait_session to get the reply."; refusals → `ok:false` with a plain reason (busy → "The session is busy;
  use mode follow_up or steer, or wait for it first"; idle with follow_up/steer → "The session is idle; use mode send";
  dialog open → "The session is waiting on a question or approval for the user").

### `ompdeck_wait_session` (`read`)
- Params `{session: string (handle), timeout_seconds?: integer 1..=3600 (default 600)}`.
- Waits for the turn of `last` (the most recent prompt this opener gave the child). With no `last`: answers at once
  with the status line and the child's last reply (`SessionStatsReader::last_assistant_text`, same 32 KiB cap).
  Calling it again after the turn ended answers at once with the same result (idempotent).
- Done when the scan (below) has the turn's end **and** (the child is not Busy and has no pending injection, or a later
  prompt already started). Not required: ever observing Busy (short turns).
- Early answers (not errors): child Attention → "<title> needs the user's attention: <question/approval title when the
  ctl `pending_ui` has one>"; child exited → "<title> exited (code N)" + the reply if the turn ended; timeout → "<title>
  is still working after N s" (+ "no reply yet"). Stale handle / session switched → `ok:false` as above. Stop →
  `tool_cancel` → the waiter is dropped.
- Result: "<title> finished (completed|error: <message>|aborted) in <~cwd>.\n\n<reply>" where reply = the turn's final
  assistant text, capped at 32 KiB (chars cut on a boundary) + "\n[… N more characters; full text in <session file>]".
- Polling: the scan runs on a worker at most every 500 ms per waiter (incremental, never on the engine loop); activity/
  exit/attention are read from the controller each engine tick. Waiters end with the child, the opener's session, the
  request's cancel, or gateway shutdown (`ok:false` "OmpDeck is shutting down").

### deck-core: `status::TurnWatch` (jsonl turn scan)
- `TurnWatch::new(path: PathBuf, from: u64, prompt: Option<String>) -> TurnWatch`; `poll(&mut self) -> io::Result<
  TurnScan>` reads only complete lines appended since its last poll (a truncated last line is kept for the next poll;
  lines are streamed, bounded memory; the title line's in-place rewrite never moves past `from`). File shorter than
  the scanned position → `Err(InvalidData)` ("rewritten").
- `TurnScan { prompt_seen: bool, end: Option<TurnOutcome>, reply: Option<String>, reply_more: usize, later_prompt:
  bool }` (`TurnOutcome` = the existing enum of `status::last_turn`; `Error(Some(msg))` carries the error text).
- The turn's user entry = the first user message after `from` whose trimmed text equals the trimmed `prompt`; if none
  matches, the first user message after `from` (slash commands, transformed prompts). The turn's end = an assistant
  message after that entry, before the next user message, whose stop reason is terminal (anything but `toolUse`;
  error/aborted carry their message). `reply` = text of the last assistant message with text in that span, capped at
  32 KiB chars (`reply_more` = cut count). `later_prompt` = a user message exists after the turn's entry.

### Config / Settings
- `AgentTools` gains `send_prompt: bool`, `wait_session: bool` (default true; `#[serde(default)]` keeps old configs);
  `env_value()` short names `send_prompt`, `wait_session` (after `sessions`); extension `TOOL_NAMES` in the same order.
- Settings → General "Agent tools": two more toggles ("Send prompts to sessions it opened", "Wait for a session's
  reply"). `ompdeck_sessions` rows show `handle: s-…` for the caller's children. Phone: unchanged.
- Tool descriptions (extension): open_session mentions the handle; send_prompt and wait_session name their modes and
  limits. Rewritten 2026-12-02 (section "omp 19.4.1 drift, booldeck and declinable dialogs"): every child-session tool
  takes a handle or the session's ref.

### As built (send/wait)
- deck-core: `status::{TurnWatch, TurnScan}` in `status/turn.rs`; `CtlClient::tools() -> Vec<String>` (the `hello`'s
  tool names, cleared on reset like `features()`) gates the handle text on the opener's enabled tools.
- deck-service: registry in `gateway/engine/agent_tools/children.rs`. Headless reattach of a tab-less child waits for
  the restored program metadata before admitting Compose. `controller::compose_job` no longer requires bracketed paste
  for a plain **Send** without attachments when the program supports TSP `send` (atomic native send; a restored TSP
  session may lack the terminal mode); steer, follow-up, attachments and terminal-mode compose still require it.
- Handle validity uses the child's **live** conversation (ctl snapshot `session_file` overrides the controller's cached
  path; snapshot interest is pinned while a tool needs it); a mismatch invalidates the handle for good.
- Completion: `TurnWatch::matched_exactly()` — `later_prompt` may end a wait early only for an exact prompt match; any
  idle completion needs a scan started after idle was observed (short turns, stale fallback scans).
- Tool-initiated headless attachments are owned by the operations targeting the child, by tool requests the child itself
  issued, and by their queued `ToolResult` acks; abandoned queued/in-flight attaches are dropped; an unowned controller
  keeps ticking until `can_close()` (a started injection finishes) and is then detached (omp keeps running), never
  written to the managed-session manifest unless a frontend adopted it.
- Controller injections of every kind (`Requires::Any` included, e.g. device `action rename`) stay queued until the
  initial TSP readiness above, for at most 30 s per request from enqueue; on expiry they settle without writing a byte
  (`Refused(DialogOpen)` when an initial screen/dialog is shown, else `Stalled`). Non-TSP terminals are unaffected.
- Gate: `deck-service/tests/agent_tools_live.rs` drives every tool from a real omp turn (scripted model calls): open with
  prompt → wait → send → wait → busy follow-up → draft refusal → close the child's controller → headless send → re-wait
  → stale handle after the child is killed.

## Background wait_session (user, 2026-11-12)

User asked for a non-blocking `ompdeck_wait_session`: the orchestrator keeps working and is told when the child's turn
ends. omp's AsyncJobManager is not reachable from extension tools (jobs are `bash|task|eval` only); delivery uses the
extension API `pi.sendMessage(msg, { deliverAs: "aside", triggerTurn: true })` (installed 18.19.0 has the `aside`
path): injected at the next step boundary without interrupting the in-flight tool batch, starts a turn when idle.

### Tool
- `ompdeck_wait_session` gains `background?: boolean` (default false). With `background: true`, `timeout_seconds` is
  optional with no default (no timeout), max 86400.
- If the turn of `last` has already ended (or there is no `last`), the tool answers at once with the normal blocking
  result. Otherwise it answers at once: "Watching <title> (s-…) in the background; its result will arrive as a message."
- The watch is bound to the `last` baseline at the time of the call (a later `send_prompt` does not move it). One watch
  per handle; a new background call replaces the previous watch (no message for the replaced one). A blocking wait on the
  same handle is independent. ≤ 8 background watches per opener (else `ok:false` "Too many background waits").
- Fires once with the same text the blocking form would return (finished/error/aborted + reply ≤ 32 KiB, needs
  attention, exited, timeout), titled "Background wait: <title> (s-…)". A handle that becomes invalid before the turn
  ends (child exited / switched conversation) fires once with that status text.
- Dropped (no message) when the opener's session ends (its process exits or its conversation switches away from
  `opener_root`). Background waits can survive a gateway restart (see Orchestration command center).

### ctl: `deliver` op (deck-core)
- Client op `{"t":"deliver","root":str,"title":str ≤ 200,"text":str ≤ 40 KiB,"details"?:obj}` on the existing
  request/reply framing; accepted only from a connection subscribed with `tools:true` (else `ok:false` "not a tools
  client"). `root` = the opener's `opener_root`; immediately before injecting, the extension applies the same
  `sameRoot` check its tool requests use against the main session's current root file, and on mismatch replies
  `ok:false` with `code:"root_mismatch"` without injecting (the gateway then drops the result: the opener switched away).
  The extension calls the **main** session's `api.sendMessage({ customType: "ompdeck-wait", content: "<title>\n\n<text>",
  display: true, details: { title, ...details } }, { deliverAs: "aside", triggerTurn: true })` and replies `{ok:true}`;
  a throw → `ok:false` with the message. Rust: `CtlCommand::Deliver { root: PathBuf, title: String, text: String,
  details: Option<serde_json::Value> }`; `hello.features` gains `"deliver"`.

### Gateway (deck-service)
- Watches live in the children registry (`ChildSession.background: Option<BackgroundWatch>`), reuse the blocking
  completion logic (TurnWatch on a worker ≤ every 500 ms, fresh-scan rule, attention/exit/timeout), and are not pending
  tool requests (the ≤ 4 pending cap and tool cancel don't apply; Stop on the call that registered it is moot since it
  already returned).
- Delivery: `CtlCommand::Deliver` on the opener's live ctl link (the managed session whose current conversation is
  `opener_root`, features ⊇ `deliver`). No such link right now → the result is held (gateway memory) and delivered when
  one appears; dropped when the opener's session ends as above. `ok:false` → logged, dropped. A headless child attachment
  is retained while a background watch needs it (same ownership rules as blocking waits).
- `ompdeck_sessions` rows of the caller's children show "background wait pending" while a watch is armed.
- A direct-PTY opener (no mux name) whose controller is gone has ended: its watches are dropped.

### Not changed
- No new Settings toggle (covered by `wait_session`), no GUI or phone change; omp renders the custom message itself.

## Forwarded child questions (user, 2026-11-12)

User: a child session's questions should reach the parent orchestrator (opt-out parameter) so the parent can answer
them when the user asks it to. User picked: approvals are forwarded too, but the parent may only **Approve once** or
**Deny** (never "for this session"/"always" grants).

### Facts (omp source + installed 18.19.0, scout 2026-11-12)
- Subagents run headless (`hasUI: false`, `task/executor.ts:4611–4665`): `ask` is not in their toolset
  (`tools/ask.ts:580`), approval-required calls fail without an interactive runner (`wrapper.ts:422–439`). So the
  child's **main** session is the only asker; its `ctx.ui` calls are already the ctl `pendingUi` entries (ask/form,
  select, confirm, input, editor, approve). omp's own TUI dialogs (`cfg://` approvals, tool feedback, `/login`
  prompts, plan-mode exit confirm) are not `ctx.ui` calls: since 2026-12-02 they are listed too (controller hook,
  `PendingUi.internal`, see `mobile-pwa.md` "Structured UI requests") but are the user's and never forwarded.
- 18.19.0's `ask` uses `formDialog(html)` (kind `form`); older omp uses `askDialog` (kind `ask`). Approvals use
  `ui.approve({full, compact, session?, grants?})` (kind `approve`); answers `"once" | "session" | "deny" | {grant, always}`.
- Answers already go through `ui_answer::value_for` + `CtlCommand::AnswerUi { id, value, root }` (first answer wins
  against the child's terminal and the phone; `"no such request"` = answered elsewhere / gone; `"session changed"`).
- **Atomic incarnation fence (deck-core):** `CtlCommand::AnswerUi` gains `pid: Option<u32>` (JSON `"pid"`, omitted when
  None). The extension's `answer_ui` handler replies `{ok:false, error:"no such request"}` without resolving anything
  when `cmd.pid` is present and `!== process.pid` (checked with the root check, before the pending lookup). The gateway
  always sends the token's pid for agent answers (the phone path may keep None).

### Tools
- `ompdeck_open_session` gains `forward_questions?: boolean` (default **true**). Stored on the child
  (`ChildSession.forward_questions`); forwarding stops when the handle becomes invalid.
- New tool **`ompdeck_answer_question`** (approval tier `exec`, main agent only, own toggle): `{ session: handle,
  question: string (the id from the forwarded text), choice?: string, choices?: string[], yes?: boolean, text?: string,
  decision?: "once" | "deny", fields?: [{ choices?: string[], text?: string }] }`. Same ownership rule as send_prompt
  (opener root must equal the handle's `opener_root`). The gateway validates against the question's current kind:
  select → `choice` (`choices` when multi); confirm → `yes`; input/editor → `text`; ask/form → `fields` in the listed
  order (choice fields: `choices` by option label; text fields: `text`; "other" text allowed where the field allows
  it); approve → `decision` (anything else, incl. session/always grants, is refused). An option may be named by its
  exact label (trimmed, case-insensitive) or its listed 1-based number. Results: "Answered." / "That question was
  already answered or is gone." / a refusal naming the expected shape. Form answers that omp's `fieldError` rejects
  return that error (the question stays pending).
- Extension-side validation like the other tools (`question` 1..32 bytes, strings ≤ 16 KiB, ≤ 40 fields/choices).

### Forwarding (deck-service)
- For every valid child with `forward_questions`, the gateway watches the child's live ctl snapshot `pending_ui`
  (needs `ui_hook`), whether or not the child has a tab, and whether or not a wait is active. A tab-less child keeps
  a gateway ctl link (not a terminal controller) while forwarding is on.
- Each pending question is forwarded **once** per child conversation as a `CtlCommand::Deliver` to the opener
  (same opener resolution, root fence, hold-until-reachable and drop rules as background waits). A held question that
  is no longer pending when the opener becomes reachable is dropped.
- The `question` token is gateway-assigned and opaque, bound to (child conversation root, the child's omp process
  incarnation = the ctl `pid` (hello and every snapshot carry `process.pid`; `LiveSnapshot.pid`), pending ui id). The
  extension's ids restart per process (they survive ctl reconnects and extension reloads: `globalThis.__ompdeckUi`), so
  dedupe and answers key on that triple; a token from an earlier incarnation is refused as gone (never matched to a new
  question with the same numeric id). A ctl reconnect to the same process neither re-forwards nor invalidates a question.
- Handle identity: the handle is invalid when **any** connected live snapshot of the child (managed controller link or
  the question link) reports a conversation file other than the recorded one.
- Message: title `Question from <title> (s-…)`; text renders the question for a model: kind, title/message, numbered
  options (recommended marked, multi stated), numbered form fields with their type and options, the approval's
  `compact` text with "allowed decisions: once, deny"; then `question: "<id>"` and the instruction: "The user can
  also answer it in that session; the first answer wins. Answer with ompdeck_answer_question only if the user asked
  you to answer this session's questions; otherwise tell the user about it." Capped at 32 KiB. `details`:
  `{handle, question, kind}`.
- Blocking `ompdeck_wait_session` on that child: a new forwarded question ends the wait early with the same rendered
  text (+ "answer it, then call ompdeck_wait_session again"), and the separate message for that question is skipped.
- Background wait on that child: a forwarded question does **not** end the watch (the turn continues once answered);
  the watch fires at turn end. Attention without a forwardable question, and children with `forward_questions: false`,
  keep today's behavior.
- `ompdeck_sessions` child rows add `forwarding questions` and the ids of questions pending right now.

### Config / Settings / GUI
- `AgentTools.answer_question: bool` (default true), env short name `answer_question` after `wait_session`; Settings →
  General "Agent tools" toggle "Answer questions of sessions it opened". No other GUI or phone change: the question still
  shows in the child's tab and on the phone.

### As built (forwarded questions)
- deck-service `gateway/engine/agent_tools/children/questions.rs`: per-child question monitor on a ctl-only
  `CtlClient` (tab-less children too), opaque tokens bound to (root, `LiveSnapshot.pid`, ui id), forwarding through the
  background-wait `Deliver` plumbing, answer validation/mapping onto `ui_answer::UiAnswer`; agent answers send
  `AnswerUi.pid`, the phone path keeps `pid: None`. A monitor retires when its opener ends (no further wakeups).
- A background watch whose attention is caused by a not-yet-snapshotted question is held until an ack-fenced fresh
  snapshot shows whether a forwardable question exists (native attention can arrive before ctl `pending_ui`).
- `host_remote.rs`: a Close queued before the host connection exists no longer cancels an accepted launch; it creates
  the session through creation-only `deck_host::start` (AlreadyRunning = success) without taking the host's single
  controlling attachment, so a quick close → reopen keeps the reopened tab attached. Known limit (pre-existing): a
  Close arriving after an attach is already in flight can still displace a reopened controller; fixing it needs a
  deck-host cancel/fenced-attach API.
- Gate: `deck-service/tests/agent_tools_live.rs` — a tab-less child's omp `ask` (formDialog on 18.19) is forwarded, the
  parent's `ompdeck_answer_question` resolves it and the child's turn finishes; an exec approval is forwarded,
  `decision:"session"` is refused and `"once"` runs the command; `forward_questions:false` forwards nothing. deck-core's
  live test covers the tool's visibility (main only), argument validation and the `AnswerUi.pid` fence.

## Worktree children, live progress, child reports (user, 2026-11-12)

User picked three follow-ups to the agent tools: (1) children in their own git worktree + parent-triggered Finish,
(3) live todo/goal progress mirrored everywhere, (6) child → parent reports. Sibling notes (the optional part of 6)
are not built.

### (1) Worktree children
Facts: `agent://WorktreeMap` scout map (2026-11-12): `engine/worktree.rs` `create_new` (`:2982`) = repo_info → has
commits → `check_branch_name` → base (given, else current branch, else `HEAD`) → `default_dest` (`<managed base>/
<slug(branch)>-<slug(primary)>`, `-2`…) → `check_destination` → `worktree::create` (`omp worktree add` with the
`clone: false` overlay) → `CfgOp::Unremove` + `CfgOp::RecordBase`. Finish = `Mutation::WorktreeFinish{worktree}` (finish
prompt injected idle-only into a session running inside the worktree, auto-remove when clean + merged, running sessions
`/move`d into the primary).
- `ompdeck_open_session` gains `worktree?: { branch?: string, base?: string }`. `cwd` (default: the opener's cwd) must be
  inside a git repo with commits; the child starts in a **new** worktree of that repo's primary. `branch` default
  `wt/<yyyymmdd-hhmm>` (+ `-2`, `-3`… while the branch exists); `base` default = the primary's current branch, else
  `HEAD`. Creation reuses `create_new` verbatim (same validation, default location, `RecordBase`, `Unremove`) on a
  gateway worker; on success the existing `AgentOpenSession` is emitted with `cwd = <worktree path>`; on failure the tool
  fails with the creation error and nothing is opened. The tool result adds `Worktree: <path> on branch <branch> (merges
  into <base>)`. No GUI or phone change: grouping, branch chip and Finish availability follow from the cwd as today.
- New tool **`ompdeck_finish_worktree { session }`** (approval `exec`, main agent only, own toggle `AgentTools.
  finish_worktree`, env short name `finish_worktree`): ownership like send_prompt; the child's current cwd must be a
  linked worktree (`worktree::resolve`), else "That session is not running in a worktree". Starts the gateway's
  `WorktreeFinish` job for it (same refusals: already finishing/retiring, unknown base). Returns once the finish prompt has
  been injected into the child: "Finish started: <title> was asked to commit and merge <branch> into <base>. OmpDeck
  removes the worktree once it is clean and merged; the outcome arrives as a message." (or the job's refusal/failure).
  The outcome is delivered to the opener like a background wait (`Deliver`, title `Worktree finish: <title> (s-…)`):
  removed (with where the session now runs), parked, failed (reason), cancelled; plus, once, the first blocker
  explanation the job reports while it keeps waiting ("not merged yet: …").
- A child relocated by OmpDeck's own worktree retire (`/move` into the primary) **keeps its handle**: the registry
  re-records the child's new conversation file when that relocation completes (the only sanctioned file change; any
  other change still invalidates).
- `ompdeck_sessions` child rows add `worktree <branch> → <base>` and `finishing` / `finish blocked: …` while the job runs.

### (6) Child → parent reports
- New tool **`ompdeck_report { text, kind? }`** (`kind`: `progress` (default) | `blocked` | `done`; `text` 1 B–4 KiB;
  approval `read`, main agent only, own toggle `AgentTools.report`, env short name `report`). Registered for every
  OmpDeck-launched session with tools on; when the session was not opened by another session's
  `ompdeck_open_session` (no live opener) the call fails "No session opened this one; nothing to report to" so the
  model learns to stop. The opener is the session that registered the child (`opener_root`); reports go only there.
- The gateway delivers via ctl `Deliver` to the opener (title `Report from <title> (s-…)`, text with `[blocked]`/`[done]`
  prefix for those kinds), same fencing as background waits (opener root current, otherwise the report is dropped and the
  tool returns "The session that opened this one has ended or moved on"). Reports do not end a wait.
- Flood guard per child: at most one delivered report per 10 s, burst 3; excess fails "Too many reports; send one when
  something changes" (no queueing).
- Tool result: "Reported to <opener title>." The opener's `ompdeck_sessions` child row adds `last report: <≤ 120 chars>`.

- Registration: `ompdeck_report` is offered only to sessions launched as agent children. `protocol::LaunchSpec` gains
  `#[serde(default)] agent_child: bool`; the GUI sets it in `on_agent_open_session`; the gateway adds the short name
  `report` to `OMPDECK_TOOLS` only when `agent_child && AgentTools.report` (and live control is on). A child restarted
  later without the flag simply has no report tool.

### (3) Live todo/goal progress
Facts: `agent://ProgressScout` (installed omp is now **18.20.0**): current todos = `AgentSession.getTodoPhases()` →
`[{name, tasks:[{content, status}]}]`, statuses on 18.20 `pending|in_progress|completed|abandoned` (source also has
`blocked`); restored on resume; no universal change event (`todo_reminder` is a nag, not a change). Goal =
`AgentSession.getGoalModeState()` → `{enabled, mode, goal:{id, objective, status: active|paused|budget-limited|complete|
dropped, tokenBudget?, tokensUsed, timeUsedSeconds}}` or `undefined`; event `goal_updated` (a dropped goal clears state
without a null event → read state, never cache events). Both read through `mainSession()` (as the ctl extension already
does). Late `pi.registerTool` works (not needed here).
- **Extension** (`ompdeck-ctl.ts`): the snapshot gains `progress` = `{ phases: [{name, tasks: [{content, status}]}],
  goal: {objective, status, tokensUsed, tokenBudget?, timeUsedSeconds} | null }`, or `null` when there are no tasks and
  no current goal. Caps: ≤ 16 phases, ≤ 80 tasks total (later ones dropped, `truncated: true`), task content ≤ 200
  chars, phase name ≤ 80, objective ≤ 400 (cut with `…`). Recomputed on `tool_execution_end` (any tool), `turn_end`,
  `agent_end`, `goal_updated`, `session_switch`, `session_tree`, `session_branch` and on every snapshot build; pushed
  only when it changed (stable JSON compare), through the existing debounced `schedule()`. The goal is included
  whenever `getGoalModeState()` returns one (active, paused, budget-limited, **complete** — omp keeps a completed goal
  with `enabled:false`); dropped goals are cleared upstream.
- **deck-core** `ctl.rs` (exact shared types, all `Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize`; enum
  defaults `Pending` / `Active`):
  ```rust
  pub struct Progress { pub phases: Vec<TodoPhase>, pub goal: Option<GoalInfo>, pub truncated: bool }
  pub struct TodoPhase { pub name: String, pub tasks: Vec<TodoTask> }
  pub struct TodoTask { pub content: String, pub status: TodoStatus }
  pub enum TodoStatus { Pending, InProgress, Completed, Abandoned, Blocked, #[serde(other)] Unknown } // snake_case
  pub struct GoalInfo { pub objective: String, pub status: GoalStatus, pub tokens_used: u64,
                        pub token_budget: Option<u64>, pub time_used_seconds: u64 }
  pub enum GoalStatus { Active, Paused, BudgetLimited, Complete, Dropped, #[serde(other)] Unknown } // kebab-case wire
  impl Progress {
      pub fn counts(&self) -> (usize, usize);   // (completed, total excluding abandoned)
      pub fn current(&self) -> Option<&TodoTask>; // first in_progress, else first pending
      pub fn is_empty(&self) -> bool;           // no tasks and no goal
  }
  ```
  `LiveSnapshot.progress: Option<Progress>` (lenient parse: a malformed `progress` → `None`, never a dropped snapshot).
  The Rust types serialize snake_case (`budget_limited`, `tokens_used`); only the ctl wire parse (`WireSnapshot`) maps
  omp's camelCase keys / kebab-case goal status into them.
- **Gateway**: `ControllerInfo.progress: Option<Progress>` (`#[serde(default)]`) from the session's latest live snapshot,
  so the GUI gets every managed session's progress from `Topic::Controllers`. To have it, the gateway keeps a ctl live
  link to **every** managed session with live control (not only those with a `Topic::Live` subscriber); a progress
  change marks controllers dirty. `ompdeck_sessions` rows (managed sessions) append ` | todos: 3/7 (now: <task ≤ 80>)`
  and ` | goal: <status> — <objective ≤ 80>` when present.
- **Desktop** (omp-deck), every surface reads `ControllerInfo.progress` (status bar may use the active tab's live
  snapshot, same value):
  - status bar: new segment `Seg::Progress` — checklist icon + `3/7` (goal only: target icon + goal status); dropped
    before Usage, after Cost (drop order path, tokens, cost, **progress**, git, usage, ctx). Hover card (`card.rs`):
    header "Progress", Goal block (objective, status badge, tokens used / budget, elapsed) and the phases with per-task
    status icons (in-progress accent, completed muted + check, abandoned struck, blocked warning), `+N more` when cut.
  - tabs: a 2 px progress line along the tab's bottom edge (accent, width = done/total) when the session has tasks.
  - sidebar session rows and Running dock rows: compact `3/7` badge left of the age (hidden while hover keys show);
    row hover card gains Todos (`3/7 · now: <task>`) and Goal rows.
  - agents dashboard cards: a Progress line (mini bar + `3/7` + current task, goal status/objective).
- **Phone**: new device feature `progress` (`api::FEATURE_PROGRESS`): `LiveSession.progress: Option<ProgressView>`
  (`#[serde(default, skip_serializing_if = "Option::is_none")]`, sent only to devices with the feature) with the same
  shape and caps (snake_case); vectors `api-progress.json` + `wire_freeze` pin, older vector files byte-identical; PWA
  `DEVICE_FEATURES` adds it. PWA shows it on Sessions live rows (`3/7`), Running rows, Agents cards and as a
  Conversation header pill opening a sheet with goal + phases.

### As built (worktree children, progress, reports)
- deck-core: `ompdeck-ctl.ts` `mainProgress` (caps, stable compare, completed goals kept), tool schemas for
  `worktree`, `ompdeck_finish_worktree`, `ompdeck_report` (omp 18.20 coerces a numeric `branch` to a string before
  execute); `ctl::Progress` family; `AgentTools.finish_worktree/report`.
- deck-service: `agent_tools/children/worktrees.rs` (creation on a worker via `create_new`, finish start + outcome
  delivery, monotonic epoch-fenced journal keys), relocation permit (handle survives only OmpDeck's own retire
  `/move`), reports (ACK-confirmed `Deliver`, root fence, rate limit), persistent ctl links for every live-control
  session → `ControllerInfo.progress`, device feature `progress`; `deck-host` client `AttachedRx::recv_timeout`.
- omp-deck: `progress_view.rs` (`ProgressIndex` cached on `App`, refreshed only when the Controllers `Arc` changes),
  `Seg::Progress`, tab progress line, sidebar/Running badges, dashboard row, two Settings toggles, `agent_child` on
  agent-opened launches; `app/split.rs` pane `id_salt(("pane", uid))` (fixes the split-view widget-ID clash).
- deck-remote/pwa: `ProgressView` (+ public `MAX_*` caps), `api-progress.json` vectors, PWA progress badge/sheet.
- Gates: `deck-core/tests/agent_tools_live.rs` (progress after omp's `todo`, completed goal, tool visibility/args);
  `deck-service/tests/agent_tools_live.rs` (worktree child created → report delivered → todo progress in
  `ompdeck_sessions`/Controllers → finish: real merge, worktree removed, outcome delivered, handle reused after
  relocation); screenshots `~/omp-deck-tools-smoke/60–62, 70–72, 80–81`.

### Host attach ordering (fix, 2026-11-12)
The close → reopen race (a Close arriving after a host attach is already in flight could let that stale attach
displace the reopened tab's controller) is fixed in deck-service `host_remote.rs`: one gate per (namespace, session)
is held from the attach until its first `Snapshot`/`Exited` (host has applied it) or a 10 s first-event deadline
(`deck_host` client `AttachedRx::recv_timeout`, additive); a cancelled attach that got its first event detaches before
the gate opens; a newer attach waits ≤ 15 s for the gate and is refused on timeout, never bypassing. Residual
(accepted): after a deadline drop the host may still apply the stale Attach late — only a daemon-side fenced attach
would rule that out; it needs a hung host to matter.

## Orchestration, fan-out, merge queue, checkpoints, Needs-you inbox (user, 2026-11-12)
User picked A–E from the "what next" list. Facts: omp 18.20 extension events (`tool_call` handlers awaited before
execution, 30 s per-handler timeout fails closed, `ctx.agent.kind === "main"` filter — never `depth`), `pi.exec` has
no `env` option, git temp-index snapshot/restore experiments (all verified in mktemp repos; agent://CheckpointScout of
2026-11-12). Owners: deck-core (extension, `checkpoints`, finish prompts, config), deck-service (gateway), omp-deck (UI).
No phone/protocol change in this wave (deck-remote/pwa untouched).

### (D) Checkpoints + rollback
- **Capture** (`ompdeck-ctl.ts`, only when env `OMPDECK_CHECKPOINTS=1`): `pi.on("tool_call")`, main agent only
  (`ctx.agent.kind === "main"`). Once per `agent_start` run, before the first tool call whose name is NOT in the
  read-only allowlist (`read grep glob find ast_grep web_search security_scan ask wait todo think yield goal` and
  every `ompdeck_*` tool except `ompdeck_finish_worktree`), await a snapshot; afterwards skip until the next
  `agent_start`. Fail open: any error/timeout (budget 15 s total) skips the checkpoint, logs once, never blocks the
  tool. Not a git repo → nothing. Git runs with an explicit env (`GIT_INDEX_FILE`) through `node:child_process`
  `execFile`/`Bun.spawn` (cross-platform; never `env` the binary, never mutate `process.env`).
- **Snapshot** (verified): index path = `git rev-parse --path-format=absolute --git-path index` (linked worktrees);
  copy to a temp file (missing index → empty temp index); `GIT_INDEX_FILE=tmp git add -A`; `write-tree`; skip when
  the tree equals the newest checkpoint of this session; `commit-tree <tree> [-p HEAD]` (unborn HEAD → no parent);
  `update-ref refs/ompdeck/checkpoints/<session-id>/<seq>` with `<seq>` zero-padded to 6 digits, max+1 of that
  session's refs. Commit message: first line `ompdeck checkpoint`, blank line, then `key: value` lines `session`,
  `entry` (latest persisted user message entry id from `sessionManager.getBranch()`, may be empty), `prompt` (its text,
  one line, ≤ 120 chars), `kind` (`turn` | `rollback`), `at` (unix ms). Keep the newest 50 per session (delete older
  refs). The user's real index and working tree are never touched by capture.
- **deck-core `checkpoints`** (new module, pure git via `std::process::Command`, typed errors):
  `list(repo: &Path, session_id: &str) -> Result<Vec<Checkpoint>>` newest first;
  `Checkpoint { seq: u32, commit: String, at_unix_ms: u64, prompt: String, entry: Option<String>, kind: CheckpointKind { Turn, Rollback } }`;
  `repo_root(cwd) -> Option<PathBuf>`; `diff_stat(repo, commit) -> Result<Vec<FileDelta { path, old_path: Option<String>, added: Option<u32>, removed: Option<u32>, status: char }>>`
  = current temp-index snapshot tree vs the checkpoint (tree-to-tree, so untracked files show), `create(repo,
  session_id, kind, prompt) -> Result<Option<Checkpoint>>` (same format as the extension; used for the rollback safety
  copy), `restore(repo, commit) -> Result<RestoreReport { changed: u32 }>` = the verified sequence: current snapshot in
  a temp index, refuse on ignored-path collisions with target paths and on any gitlink (submodule) entry that differs
  between current and target (typed errors, nothing touched), delete current snapshot's file/symlink paths deepest
  first + empty parents only, `read-tree <commit>` into a temp index, `checkout-index -a -f`. The user's real index is
  preserved (never `read-tree --reset`). Unit tests on temp repos (rename, file↔dir, symlink, exec bit, untracked,
  ignored untouched, ignored collision refused, linked worktree).
- **Gateway**: launch env `OMPDECK_CHECKPOINTS=1` when `AppConfig.checkpoints` (default true) and live control is
  on. `Topic::Checkpoints(PathBuf)` (session file; interest-driven; worker; refresh on the session's turn end and every
  5 s while subscribed) → `TopicValue::Checkpoints(CheckpointsView { repo: Option<PathBuf>, session_id: Option<String>,
  items: Vec<deck_core::checkpoints::Checkpoint>, error: Option<String> })`. `Query::CheckpointDiff { session:
  PathBuf, seq: u32 }` → `Answer::CheckpointDiff(Vec<FileDelta>)` (worker, capped 500 rows).
  `Mutation::CheckpointRestore { target: SessionTarget, session: PathBuf, seq: u32 }`: refused unless the session is
  idle (no turn running, no pending command); takes a `rollback` safety checkpoint first (its seq returned), then
  restores; `Done::CheckpointRestored { safety: Option<u32>, changed: u32 }`. Journaled like other mutations; never
  replayed when uncertain.
- **UI**: Changes panel gains a **Checkpoints** section (toggle beside the file list header): rows "Before turn: <prompt>"
  + relative time + kind badge (`rollback` = "Safety copy"), click → diff-stat preview list; row hover buttons
  Preview / **Roll back to here** (confirm modal: N files will change, a safety checkpoint is taken first, idle only;
  disabled with the reason while busy) + the same actions in a row context menu. Settings → General → Agent tools:
  "Checkpoint the repo before agent edits" (`AppConfig.checkpoints`, applies to sessions started afterwards).

### (B) `ompdeck_fan_out`
- Tool (`AgentTools.fan_out`, default true; short name `fan_out`): `{ tasks: [{ prompt (1..16 KiB), title? (≤ 80),
  model?, branch? }] (1..=8), worktree?: bool = true, base?: string, cwd?: string (absolute), forward_questions?: bool =
  true, timeout_seconds?: 1..=86400 }`. Opens one child per task (tabs, never splits), with `worktree: { branch, base }`
  when `worktree` (same creation path as open_session's worktree), each registered as an agent child with a handle
  (send_prompt/wait/finish/report all apply). One pending tool request regardless of N (not limited by the 4-pending
  cap); per child the 30 s open deadline starts at that child's own open event; worktree creation stays serialized.
- Returns once every child is opened or failed: one line per task `N. <handle> — <title> — <branch or cwd>` or
  `N. failed: <reason>`, plus "Their combined result arrives as one message when all have finished." Zero opened →
  tool error.
- Group watch (background, like `wait_session { background: true }`): each child's turn of its initial prompt; ends
  per child on done / failed / exited / timeout. A child needing attention does NOT end its entry; it delivers one
  short message "Fan-out <id>: <title> needs your attention" (skipped when its question is forwarded). When all
  entries ended: one `Deliver` titled `Fan-out <id> finished (<done>/<n> done)` with per child: handle, title, status,
  branch, final reply (≤ 2 KiB each, ≤ 16 KiB total, truncated with a marker). ≤ 2 active fan-outs per opener root;
  dropped with the opener like background waits. `ompdeck_sessions` rows show `fan-out <id>`.

### (C) Merge queue
- Gateway `worktree.finishing`: every finish (manual GUI, phone, agent `finish_worktree`) of the same primary repo runs
  one at a time, FIFO. A queued finish is `Queued { ahead }` and does nothing; its 90 s injection timeout and
  `started` count from release. The active finish holds the lane from release until its post-turn check: clean+merged
  → retire (lane freed); otherwise the lane is freed and, when the only blocker is "commits not merged", the finish is
  re-queued once at the back with the retry prompt; a second failure → Blocked as today (outcome delivered for agent
  finishes). Cancel/abort/exit frees the lane. `worktree_precheck` still refuses a duplicate for the same path.
- deck-core prompts: `finish_prompt` gains the update-first step for `MergeTarget::In`: commit remaining work, then
  bring the base into the branch inside the worktree (`git -C <wt> merge <base>`), resolve conflicts there and re-run
  the project's checks, then merge into the base checkout (`git -C <dir> merge <branch>`); `Nowhere` text unchanged in
  substance. New `finish_retry_prompt(branch, base, worktree, target)`: "<base> moved while you were finishing: update
  again from it in the worktree, resolve conflicts, re-run the checks, then merge" (same sanitizing/quoting helpers).
  Update the tests that pin the prompt text.
- Visible state: worktree finishing indicators show "Queued (N ahead)"; Orchestration nodes carry the finish state;
  `ompdeck_sessions` worktree line shows `finish: queued (N ahead)` / `merging` / `blocked: …`.

### (A) Orchestration view
- Gateway persists the opener → child links (`<data dir>/omp-deck/agent-children.json`, atomic write on change): per
  child `{ handle, opener_root, child_file, title, opened_at_unix_ms, fan_out: Option<String>, last_report: Option<{
  kind, text, at_unix_ms }> }`; restored at gateway start as registry entries (handles valid only after the normal
  identity validation, child file must exist; unmanaged restored children attach through a resume launch of their file
  like opening the session); pruned when the child file is gone or the link is older than 14 days with no live
  session. The command center also keeps restart state for plans, waits and finishes (below).
- `Topic::Orchestration` (interest-driven) → `TopicValue::Orchestration(OrchestrationView { roots: Vec<OrchNode> })`;
  roots = sessions that opened children and are not themselves children (nesting = children of children);
  `OrchNode { handle: Option<String>, target: Option<SessionTarget>, session_path: PathBuf, title: String, cwd: PathBuf,
  status: TabStatus, busy: bool, live: bool, model: Option<String>, thinking: Option<String>, progress:
  Option<Progress>, last_report: Option<OrchReport { kind, text, at_unix_ms }>, worktree: Option<OrchWorktree { path,
  branch: Option<String>, base: Option<String> }>, finish: Option<OrchFinish { Queued { ahead: u32 } | Merging | Blocked
  { reason } | Done { outcome } }>, fan_out: Option<String>, cost: Option<f64>, opened_at_unix_ms: u64, children:
  Vec<OrchNode> }`. Cost via incremental `SessionStatsReader`s on a worker while subscribed (≤ every 5 s).
- UI: agents dashboard tab **Orchestration** (Agents / Activity / Orchestration; Ctrl+Shift+A then the chip; palette
  "Agents: Orchestration"). Per root a card: title + model/thinking, tree total cost, counts by status; children as
  rows hanging off a rail (Branch Ledger elbows, status marker, title + model/thinking, branch chip, progress mini bar
  `3/7`, finish chip, cost, last report line with kind badge). Row hover buttons + context menu: Open (tab focus or
  open), Open in split right, Finish worktree (worktree children not finishing; same gated path as the sidebar),
  Stop session; card header: Stop all children… (confirm, lists them). Empty state explains `ompdeck_open_session` /
  `ompdeck_fan_out`.

### (E) Needs-you inbox
- Gateway: `ControllerInfo.pending_ui: Vec<deck_core::ctl::PendingUi>` (oldest first, ≤ 8, only when the live link has
  `ui_hook`; empty otherwise) published on `Topic::Controllers` on change.
- UI: title-bar **Needs you** button left of the bell (lucide `message-circle-question`), shown only while ≥ 1 request
  is pending, warn-coloured count badge; Ctrl+Shift+I and palette "Needs you: Open" open the popover even when empty
  ("Nothing is waiting for you"). Popover (card chrome, scroll): one card per request, newest session first:
  session title + model/thinking + project, kind badge, age, then native controls per kind — Select (single radio /
  multi checkbox toggling one label per answer, as omp), Confirm (Yes/No), Input (single line), Editor (multi-line,
  prefill), Ask (each question: options + custom text, recommended marked), Approve (Allow once / Allow for session
  when offered / Deny / grants with "always"), Form (sections' text/list/pre/table blocks + choice/text fields,
  required enforced) — and Cancel; "Open session" link. Answers go through `Mutation::AnswerUi` (`Answered(false)` →
  "Already answered"). Answering never focuses or switches tabs.

### As built (orchestration, fan-out, merge queue, checkpoints, Needs-you)
- deck-core: `checkpoints.rs` (+ `checkpoints/tests.rs`): restore preflights every ancestor of every path it deletes or
  writes and refuses symlink/reparse parents (`UnsafeParent`) before touching anything; ignored-collision checks are
  component-wise and case-insensitive on Windows; temporary indexes (Rust and `ompdeck-ctl.ts`) clear assume-unchanged
  before staging (skip-worktree untouched). `finish_prompt` update-first, `finish_retry_prompt`.
- deck-service: `agent_tools/children/{orchestration,fanout}.rs`, merge lanes in `engine/worktree.rs` (same-primary
  FIFO for manual/phone/agent finishes, queue time not counted, one tail re-queue when only "not merged"),
  `engine/checkpoints.rs` (restore fences target file/repo/sequence, fails closed when the safety capture fails, a
  restore reservation shows as `busy`), `ControllerInfo.pending_ui` + `current_thinking`. `Answer::CheckpointDiff {
  rows, total }` (total counted before the 500-row cap). Link pruning keeps an announced-but-not-yet-written child
  file while its child is live (regression found during this wave).
- omp-deck: `dashboard/orchestration.rs` + `app/orchestration.rs`, `needs_you.rs` + `needs_you_model.rs` (cards keyed
  by `push_id((session, request))`; answering never sets terminal focus), `checkpoints_view.rs` + `app/changes.rs`
  (rollback gate = busy or a non-final request; confirm fetches a fresh diff total; follows only while the panel is
  visible), "Queued (N ahead)" in the worktree UI.
- Gates: `deck-core/tests/agent_tools_live.rs` (checkpoint ref before a write with the real index unchanged; fan_out
  visible), `deck-service/tests/agent_tools_live.rs` (fan-out of worktree children → one combined message; two
  finishes serialized through the queue with the second shown queued; checkpoint restore).

## Orchestration command center

- `ompdeck_fan_out.tasks[].after` is an optional list of **one-based** task numbers in this call.
  Reject invalid graphs before starting any child. The tool returns after the initial opens with queued tasks listed;
  downstream opens use the same desktop launcher, permission and conversation fences. Only a normal end of every
  prerequisite's initial prompt turn releases a task. Attention keeps it waiting. A failed open, error, abort,
  timeout or lost child blocks that path, not unrelated paths. This is ordering, not a merge or a test assertion.
- `Topic::Orchestration` adds `plans` (task titles, edges, states, optional handles and bounded results) and
  `interrupted` (worktree, last phase and review guidance). Nodes add latest reply preview, decision count and
  worktree risk. No queued prompt bodies or patches on the topic. The dashboard keeps its parent tree and cost
  roll-ups; Needs you is still the single in-place dialog-answering flow.
- Worktree warnings compare linked checkouts within a primary repo, including committed and local edits.
  Same-path overlap, conflict risk and incomplete inspection are distinct. `ompdeck_child_changes {session}`
  is an independently gated, handle-only read of the child checkout, with identity checks before and after the
  worker. No attachment, terminal input or tab activation. A patch describes the checkout, not authorship.
- Private `agent-plans.json` contains the pending graph, turn baselines and background waits, not an instruction to
  reissue a tool call. Pending prompts are needed for later launches and to recognize the matching turn. Completed
  task previews are capped; retain up to eight recent finished plans. Rebinding a waiter requires the original
  conversation, not just a matching title, tab number or folder. Blocking tools remain connection-bound.
- Recovery does not replay uncertain commands. The private `finish-state.json` beside the gateway journal records
  the last phase and child handles, including queued positions, across desktop, phone and agent finishes.
  Journaled final outcomes override older in-flight snapshots. Interrupted jobs become review items, not live
  journal entries; only a new Finish may enqueue a new prompt. No automatic retry of a merge, move or removal on
  startup. History is kept for up to 14 days across restarts.

## Cross-session watch + messages (user, 2026-11-14)
Two independently running sessions (no opener/child link) can observe and talk to each other. User decisions: session
messages default **off**; watching default **on** and shown in the Orchestration tab; every OmpDeck agent tool has its
own Settings toggle.

- **Session refs**: every `ompdeck_sessions` row gains `ref: <LAST 8 hex of the session id>` (omp ids are UUIDv7: the
  first hex digits are a millisecond timestamp, so sessions started within ~65 s share their first 8 — the tail is
  random). Stable across `/move`, restarts, renames. Tools taking `session` accept a ref (8-hex suffix), the full id, or
  a unique id prefix of ≥ 8 hex (a pasted id); resolution over managed + scanned sessions; ambiguous / unknown → tool
  error listing the candidates. Child handles (`s-…`) keep working where they did. Rows also show
  `watching: <refs>` / `watched by: <refs>` when present.
- **`ompdeck_watch_session`** (`AgentTools.watch_session`, default **true**; short name `watch_session`):
  `{ session: ref, next?: bool = false, background?: bool = false, timeout_seconds? }` (timeouts as wait_session: 1..3600,
  default 600; background 1..86400, none by default). Read-only: never attaches a terminal/controller to the watched
  session, never types, never changes it. Semantics: watched busy → until its current turn ends; idle and `next` false →
  returns its last reply at once (state + reply); `next` true → waits for the next turn to start and end. Ends early on
  attention (returns the pending question's title) / exit / timeout, like wait_session. Result = title, ref, status,
  final reply (same capped renderer as wait_session). `background: true` returns at once and delivers the result later as
  `Deliver` titled `Watch: <title> (<ref>) …` (triggers a turn), counting toward the per-opener background cap (8).
  Refused: watching itself; a session that is not an OmpDeck/omp session file. Gateway re-checks the CURRENT toggle at
  call time (a toggle switched off mid-session refuses new calls; in-flight background watches end with "Watching was
  turned off" on the next step).
- **`ompdeck_message_session`** (`AgentTools.message_session`, default **false**; short name `message_session`):
  `{ session: ref, text: 1..8 KiB, wake?: bool = true }`. Delivered to the target's live-control link as `Deliver`
  (`title: "Message from <sender title> (<sender ref>)"`, body = text + one line "Reply with ompdeck_message_session to
  <sender ref>."; `CtlCommand::Deliver.trigger_turn` (serde default true): `wake: true` → omp `deliverAs: "aside"` (starts
  a turn when idle); `wake: false` → `deliverAs: "nextTurn"`, `triggerTurn: false` (held until the target's next turn —
  omp's aside starts idle turns regardless of `triggerTurn`, agent-session.ts:9733–9768); older extensions advertise
  `deliver` but ignore `triggerTurn: false`, so the extension's hello adds the capability `deliver_no_wake` and the
  gateway refuses `wake: false` to a target without it ("That session can't hold a message without waking; restart it
  to update OmpDeck's extension"); `wake: true` works with every `deliver` target); ACK required, same retention/ack rules as background deliveries; target without
  live control or without the `deliver` feature → tool error "That session can't receive messages". Refused: messaging
  itself. Rate limit per (sender, target): 1 / 10 s, burst 3. Re-checks the current toggle at send time. Never types into
  the composer (no draft clobbering). The extension accepts `deliver` from any authenticated, root-fenced ctl client
  (a snapshots-only client included — subscribing with `tools: true` would steal the recipient's tool requests);
  `tool_result`/`tool_cancel` stay tools-client only. Not an auth widening: any ctl client may already select tools.
- **Orchestration view**: `OrchestrationView.watches: Vec<OrchWatch { id: String, watcher: OrchEnd, watched: OrchEnd,
  since_unix_ms: u64, background: bool, next: bool }>` with `OrchEnd { session_path, title, target: Option<SessionTarget>,
  model: Option<String>, thinking: Option<String>, status: TabStatus, live: bool, ref_: String }` (serde name `ref`).
  Background watches participate in restart recovery. `Mutation::StopWatch { id }` ends a watch; the watcher gets the result
  "Stopped by the user" (blocking call returns that text; background delivers it).
- **UI**: Orchestration tab gains a **Watches** card above the trees (only when ≥ 1): one row per watch, watcher (title
  + model/thinking) → eye glyph → watched (title + model/thinking + status marker), since, Background/Waiting badge;
  row hover buttons + context menu: Open watcher, Open watched, Stop watching. Tree nodes that are watched get a small
  `watched` chip. Settings → General → Agent tools lists every tool incl. "Let agents watch any session" (on) and
  "Let sessions message each other" (off), each with a one-line explanation; the message toggle's explanation states that
  it lets one session's agent start turns in another.

### As built (2026-11-14)
- Gateway: `deck-service` `agent_tools/children/cross_sessions.rs` (refs, resolver, watches, messages, view endpoints);
  watches share the background cap (8 per opener root) and end on watcher exit / gateway stop / toggle off; ctl clients
  of finished watches and messages are retired off the actor. Missing first jsonl (omp writes it at the first turn's
  end) = empty baseline; exit before any file completes the watch. The baseline read returns offset, active-turn state
  and missing flag together (no second probe, no stale-snapshot override).
- Turn attribution: `deck_core::status::TurnWatch::any_turn(path, from)` (any turn, incl. delivery-started turns, which
  begin with a `custom_message` and count only once assistant output follows) and `TurnWatch::next_turn(path, from,
  first_start_pending)` (skips the known current turn without resetting the cursor); `TurnWatch::new` (wait_session's
  exact-prompt attribution) unchanged.
- `CtlCommand::Deliver.kind: DeliverKind { Wait (default), Watch, Message }` → customType `ompdeck-wait` /
  `ompdeck-watch` / `ompdeck-message` (the chat shows it as the block label). Delivery titles are capped at 200 chars
  (char-safe) in every envelope.
- `ompdeck_sessions` rows print the model plainly (no `Some(…)`); refs verified distinct for UUIDv7 ids created within
  the same second.
- Smoke (`~/omp-deck-tools-smoke/94*`, `95`, `96*`): two GUI-opened sessions, A background-watches B → Watches card
  (Background badge, hover buttons) → B's turn ends → A gets "Watch: Worker B (2a62879c) completed" and acts; Stop watching
  → "Stopped by the user"; B messages A → A wakes with "Message from Worker B (2a62879c)"; Settings shows 13 tool toggles.

### omp 19 cross-instance messaging follows the toggle (user, 2026-11-26)
omp ≥ 19 has its own same-folder agent messaging (`task.crossInstance`, default **on** since 19.2.0: "Let other omp
instances in this folder read agent outputs and send messages that can wake agents"; `irc/mesh.ts` joins an `agents`
unit of omp's per-user daemon scoped to `realpath(cwd)`, one lease per joined session, and starts/stops it live when the
setting changes). User decision: "Let sessions message each other" (`AgentTools.message_session`, default off) governs it
for the sessions OmpDeck launches.
omp 19.3 made the mesh global (one `agents` unit in the daemon's `global` scope; `agent://peers?all`, `agent://<pid>` reach
instances of any folder); the setting and the overlay are unchanged, the toggle now keeps sessions out of that wider mesh.
- Overlay `<gateway state dir>/omp-overlay.yml` (`deck_core::omp::overlay`, per profile so test gateways never touch the
  user's file): off adds `crossInstance: false` to `task`, on omits it (the user's own omp setting applies).
  Explicit memory profiles add two more keys to the same map, and "Honor configured subagent effort"
  (`AppConfig.honor_subagent_effort`, default on) adds `capEffortAtParent: false` (omp ≥ 19.8.7; off omits it).
  With no overrides the layer is `{}`.
  Written atomically (`platform::write_private`) only when the text differs, at startup and on policy changes.
- Every `SessionRole::Session` launch (`sessions.rs` `prepare`) gets `PI_CONFIG_FILES` = the gateway's inherited list
  (empties and the overlay removed) + the overlay last (last layer wins; omp passes it on to child omps). Tool runs get
  none. Headless `--mode rpc` helpers get the static helper overlay instead (omp ≥ 19.4 binds the mesh for rpc too; see
  "omp 19.4.1 drift, booldeck and declinable dialogs").
- The file always exists, so omp's config poll (`fs.watchFile`, 500 ms, includes `PI_CONFIG_FILES` layers) sees flips
  both ways: running sessions join/leave without a restart. Sessions launched before this change keep omp's default
  until restarted. Off also hides OmpDeck's sessions from `agent://peers` of omps started elsewhere in the folder.
- omp's `/settings` marks the key "A --config / PI_CONFIG_FILES overlay overrides this value for this process".
- Gate: `deck-core/tests/cross_instance_live.rs` (real omp; off at launch → 0 leases for 4 s, overlay on → joins, off →
  leaves; `omp ps --json`).

## Device memory profiles

- `AppConfig.memory` (`MemoryConfig`, one Device CAS field) defaults to Inherit. Legacy `park_idle_sessions`
  migrates to `inherit_parking`; the old five-minute switch remains in Inherit. Presets and pressure never
  overwrite the remembered Custom values. `policy(false)` is configured, `policy(GatewayStatus.memory_pressure)`
  effective. `0` independently disables the agent timer, count target or detached-session parking.
- The interactive overlay alone sets `task.agentIdleTtlMs` and `task.maxIdleAgents`, both omitted in Inherit.
  omp 19.5.1 captures the limits at task creation. Adoption updates the shared cap, not other timers.
  While publishing a result an agent can be idle but still owe IRC turns; omp excludes it from the cap and
  rechecks on adoption/idle transitions, not immediately on every delivery. Never force a park from an
  OmpDeck snapshot. `deck-core/tests/memory_live.rs` exercises refusal, timer, revival and accounting.
- Gateway samples available physical memory (`MemAvailable` / `GlobalMemoryStatusEx`) every five seconds only
  when enabled. Enter at ≤10%, recover at ≥15%. Pressure changes the overlay and the time limits, not the
  persisted config. A detached countdown stores its original eligible start on both clocks. The changed limit
  moves the due time relative to that start; readiness, refusal retry and normal omp shutdown still apply.
- Hidden chat views release layout, markdown, highlight and texture caches. Open tabs keep reader state;
  closed/superseded views retire. The terminal's document, scrollback and composer aren't evicted.
- **Idle runtime trim** (`MemoryPolicy.trim_secs`, 0 = off; Performance 0, Balanced 90, Saver 30, pressure
  `min(·, 20)`, Custom 0 or 15..=3600, Inherit always 0). Transport: `overlay::write` adds the comment line
  `overlay::RUNTIME_TRIM` + seconds to the interactive overlay; no ctl op, env var or omp setting. `ompdeck-ctl.ts`
  acts only when the last `PI_CONFIG_FILES` entry is `omp-overlay.yml` and `Bun.shrink` exists; it reads the line at
  start and when a quiet period ends (≤ 60 s apart while waiting), so a running session follows a rewrite. Work
  (main `agent_end`/`turn_end`/`session_compact`/`session_switch`, registry `registered`/`status_changed`/
  `removed`) marks the runtime dirty and starts the quiet period; one `Bun.shrink()` per quiet period, only when
  the main session is idle, not streaming/compacting/running bash or eval, no async job is `running` and no agent
  is `running`. A clean runtime has no timer. Never substitute `Bun.gc`: measured, it only brings forward by
  ≤ 30 s what omp's own collector does and leaves process memory where it was.
- With the line present the extension also replaces a disposed subagent's `agent.logContext.sessionId` getter by
  its value (inside `session.addRetainedMemoryRelease`, guarded: configurable getter, no setter, string id). omp's
  logger keeps that context in async frames; the getter otherwise pins the disposed `AgentSession`, its
  `SessionManager` and one job row per park/revival.
- Measured and rejected (omp 19.5.1, isolated scripted runs): in-memory packing of task results/`custom_message`
  (turns live journal properties into accessors; live sessions gain nothing because other holders keep the
  strings), Python `kernel.memory({releaseAboveBytes})` (clears `functools` caches and weakrefs), thinning job
  rows or wake sinks (few KiB each, have consumers). Each batch of main-thread subagents also leaves
  ~13–16 MiB per subagent in one native allocator arena that no extension call returns (upstream).

## ctl stream integrity + tool-result routing (user, 2026-11-14)

Cause (reproduced): on Unix the extension serves ctl with `Bun.listen`, whose `socket.write` is unbuffered and
non-blocking: it returns the bytes written and **drops the rest** (omp 18.20.2 embeds Bun 1.4.4; a 1 MiB write returned
219 264 bytes and the remainder never arrived; `drain` fired). The extension ignored the return value, so a snapshot
larger than the socket send buffer (a long session's `agents` list, ~220 KB) was cut without its newline; the next
line (a `tool` request) was glued on, the gateway dropped the unparsable line, and the tool call waited forever (seen:
a background `ompdeck_watch_session` never registered, `ctl: oversized line dropped` in gateway.log).

- **Extension (`deck-core/assets/ompdeck-ctl.ts`)**: every byte to a ctl client goes through one per-connection writer
  (hello + first snapshot, snapshots, replies, `tool`, `tool_cancel`). Unix: encode the line to bytes, write, keep the
  unsent tail in a per-connection FIFO, resume it from the socket's `drain` handler; while the FIFO is non-empty new
  lines are only appended (order preserved). A queued snapshot that has not started sending is replaced by the newer
  one (state, latest wins); hello, replies, `tool`, `tool_cancel` are never dropped or reordered. A connection whose
  backlog exceeds 64 MiB (client not reading) is destroyed (its pending tools resolve "OmpDeck disconnected" as today).
  Windows (`net` sockets buffer internally) uses the same writer API; pass-through is fine there.
- **deck-core `ctl.rs`**: `ToolRequest.connection: u64` = the client's connection serial (incremented on every accepted
  `hello`, first connection = 1). `CtlClient::send_on(connection: u64, cmd: CtlCommand) -> u64` queues like `send`, but
  the worker writes it only on that connection; otherwise the reply is `ok:false` "connection changed" (a stale
  `tool_result` can never reach another omp process whose tool ids restart at 1).
- **deck-service**: a pending agent tool remembers its request's `connection`; every `tool_result` (finish, route
  rejection, expiry, `stop_agent_tools`) is sent with `send_on(connection, …)` over the managed session's current live
  link (looked up by `target.key`), **regardless of the controller generation**. The generation/root fence still decides
  whether a request is valid (expiry "OmpDeck request expired or the session ended", "The session changed"), but it no
  longer suppresses the reply. No link / not connected: nothing can be sent; the extension already resolves the call
  "OmpDeck disconnected" on close (see "As built (agent tools)": buffered tool events are cleared on reset).

### As built (ctl writer, 2026-11-14)
- Extension: per-client byte FIFO resumed from Bun's `drain`, not-yet-started snapshot coalescing, 64 MiB backlog →
  disconnect. `ToolRequest.connection` / `CtlClient::send_on` implemented in `ctl.rs`.
- Bun 1.4.4 (embedded in omp 18.20.2) observed: first write = 219 264, next = 0, received = 219 264, `drain` fired once,
  write after terminate = −1.
- Live gate `deck-core/tests/agent_tools_live.rs::large_snapshot_preserves_utf8_and_the_following_tool_round_trip`:
  a 1 263 450-byte UTF-8 `ask` form in the snapshot, then a tool round trip. The pre-fix asset fails (timeout, 62 s);
  the fixed one passes (4 s).
- Gateway: `Pending.connection`; every result path (finish, rejections, expiry, `stop_agent_tools`) uses `send_on`;
  `reply_acks` retention is keyed by session key + connected link, no longer by generation. Live gate
  `deck-service/tests/tool_result_routing.rs::pending_tool_generation_change_still_returns_exactly_once`
  (`OMPDECK_TEST_OMP`): it fails with the old generation fence.

## omp 19 parity (0.33.5, 2026-11-19)

Cause: omp 19.0.0 (a) predicts the user's next message and draws it as ghost text in the empty composer
(`composer.predictions`, on by default), (b) redesigned `ask` as a card in the transcript that leaves the composer in
the dock. Four live gates failed; two were product bugs.

### Injection vs the prediction ghost (terminal view)
- Symptom: every injected command on a tmux/grid tab after a turn read the ghost as an unsent draft → "Clear your
  unsent message?" → Ctrl+C (which does not remove a ghost) → composer never reads empty → `Stalled`/`Aborted`
  (worktree `/move`, model switch, compact, …).
- The grid cannot decide: the ghost is drawn in the theme's `dim` colour (no on-screen reference; text is the
  terminal default in 96 of 100 bundled themes) with the cursor in the composer's first cell — the same picture as a
  one-row draft with the cursor at its start. So OmpDeck **asks omp**, and only for that one ambiguous picture.
- `composer::maybe_hint(&ScreenText) -> bool`: exactly one non-blank composer row, it is the cursor row, cursor at or
  before the first text cell.
- ctl op `editor_state` (extension `ompdeck-ctl.ts`): reply `{ok: true, value: {empty: bool}}` from
  `ctx.ui.getEditorText() === ""`; `{ok: false, error: "editor unavailable"}` without that API. No hello feature flag:
  an older loaded extension answers `unknown cmd`, which reads as "nobody could say".
  `CtlCommand::EditorState`, `CtlReply::editor_empty() -> Option<bool>`.
- `inject::Env.editor: &dyn Fn(Instant) -> Editor` (`Unknown | Asked | Empty | Text`): "what does omp say of its
  buffer, asked at or after this instant". Fences (review finding: an answer must never outlive a user edit):
  - time: only answers asked after the job began, and after its own Ctrl+C (`EditorCheck.asked_from`);
  - picture: an answer counts only for the ambiguous draft text the question was about (`EditorCheck.draft`); one
    changed picture gets a fresh question with a fresh `EDITOR_TIMEOUT` (1 s), a second change falls back;
  - input: while the job waits for omp's answer the user's input is held (`Active.waiting_for_editor` →
    `Poll.hold_for`) without counting as written bytes.
  Fallback (unknown, unanswered, timeout, fence failed): the grid's reading — draft → confirm before clearing; after
  the injector's own Ctrl+C an ambiguous picture without a matching `Empty` never asks again and the job stalls at
  `SHOW_TIMEOUT` (no confirm loop on tabs without live control). After the injector's own paste an ambiguous
  picture is never the paste (omp leaves the cursor behind inserted text), so Enter is never sent on a ghost alone.
- `SessionController::editor_question() -> Option<Instant>` / `editor_answered(asked, Option<bool>)`: the controller
  has no channel to omp besides the terminal; its owner relays. The gateway engine (`sessions.rs` `ask_editors`, after
  `drive_live`) sends `EditorState` on the session's connected live link (one in flight per question) and feeds the
  reply back; without live control it answers `None` at once. While the link may still be connecting (a session just
  started, the gateway just restarted) the question stays open for the injector's 1 s, and `CtlClient::connect_now`
  skips the reconnect pause. Answering `None` there took the ghost for a draft (fixed 2026-12-22; `worktree.rs` with a
  real omp failed in about half of its runs).
- User rule kept: commands still travel through the terminal; ctl is only asked a fact. omp's predictions are not
  disabled for OmpDeck sessions.
- Residual limits: a tab without live control (legacy session, extension older than this release still loaded)
  keeps the old behaviour on omp 19 (confirm, then stall while a ghost shows). With a typed prefix of the ghost the
  confirm text includes the ghost's tail.

### The ask card (chat view)
- Facts and roles: `docs/notes/tsp.md` "The ask card". No injector change: the composer reads `Missing` while the card
  holds the keys (focus rule), and is addressable when omp focuses it.
- `chat_view/ask_card.rs` draws the card natively; the pre-19 dock dialog (`omp.editor.ask`) is kept for omp < 19.
- The transcript brings the open question into view when the card arrives or omp opens another question
  (`Local.reveal`); while that holds the view away from the end, following is suspended (`Local.ask_hold`) until
  the reader scrolls, the end is reached or the card is gone.

### Live gates (test-only changes)
- `tsp_inject_live`: the rename is observed in the placeholder **or** the `omp.toast.status` toast (a ghost replaces
  the placeholder); the ask is awaited as `omp.ask.card` or `omp.editor.ask`.
- `agent_tools_live` (deck-service): the todo progress mirror is a 50 ms-debounced snapshot push that omp's idle
  signal can overtake; the test waits for `(3, 3)` instead of asserting it on the first idle read.

## Running lists ordered by recency (user, 2026-11-19)

Request: order the Running entries (sidebar dock, phone Sessions screen) by how recent each is, busy ones above
running-but-idle ones. Replaces "tabbed sessions first (strip order)" on the desktop and "managed first, desktop views
first" on the phone.

### One rule, every client
1. **Active first**: rows whose omp is in a turn (`Busy` or `Attention`; a question is a turn waiting on the user)
   before every other row.
2. **Newest first** by the session's *recency instant* (below); rows without one last.
3. Ties: desktop by mux session name; phone stable over its pre-order (managed sessions in `live` feed order, then
   the other processes newest-started first, then id). The pre-order is deterministic on purpose: it is the whole
   order below the active split when an older gateway sends no recency (review 2026-11-19: kept, the `running`
   feed's own order is not a contract).

### Recency instant (gateway-owned: `RunningSnapshot::recent_of(name) -> Option<SystemTime>`)
The metric is the last write to the session's `.jsonl` (omp appends every message and tool result), made stable for
running turns: a busy session writes continuously, so sorting busy rows by mtime would reshuffle them every poll.
- While the poller sees the session **active** (activity `Busy`/`Attention`, as `Activity::derive` gives it): the
  instant the turn was first seen, **held until the turn ends** (`Busy` ↔ `Attention` flips keep it). A turn the
  poller witnessed starting (the session was listed inactive before) takes the poll's wall clock; a session first
  seen already active (gateway start) takes its files' newest mtime, else the wall clock.
- Otherwise: the newest mtime of the session files it holds (`RunningSnapshot::files_of`). A session holding no
  readable file keeps its previous instant, except that the end of a turn and the first sight set the wall clock.
- So busy rows order by turn start (latest started on top), idle rows by turn end (latest finished on top), and the
  snapshot changes only on transitions and on writes to idle sessions (never per poll of a busy one).
- State lives in the poller thread (`gateway/running.rs`), dropped for names no longer alive. `recent` is part of the
  snapshot's equality, so a change publishes `Topic::Running`.
- Cadence: the poller runs every 3 s (`engine/mod.rs` `POLL_INTERVAL`). A managed session's own status flips at
  once, so the engine pokes the poller when a managed session's active class flips (verify 2026-11-19: without it a
  newly busy row sat below an older busy one for up to 3 s). Tab-less sessions get status and recency from the same
  snapshot, so they never disagree. Turns first seen in one poll share an instant (name order between them).
- Accepted limits: a wall clock stepping backwards between two turn starts can order those two turns wrongly until
  one ends; another process writing to a held session file moves an idle row (it is the file-mtime metric).

### Desktop (`omp-deck` `sidebar/running.rs`)
Group by the status the row shows (`status_of`: the tab's own status, else the snapshot's activity): `Busy` and
`Attention` are active. Key = `input.running.recent_of(name)`. The row cache key covers each row's active flag and
recency, so a turn starting or ending re-sorts without a session rescan. Strip order no longer matters.

### Phone (`RunningView`, additive, no gate; the decoder ignores unknown fields, older gateways omit them)
- `RunningView.recent_unix_ms?: u64` = `recent_of(name)`; `RunningView.activity?: Activity` (`idle`/`busy`/
  `attention`; omitted when unknown). Both `skip_serializing_if` none: `api-s4.json` stays byte-identical.
- `runningRows` (pwa `fleet/logic.ts`): one list under the rule above. A managed row's active flag is its
  `LiveSession` status (`busy` / `attention`), an unmanaged row's is `RunningView.activity`; recency comes from the
  matching `RunningView` (managed rows match by `live.key`). Rows without one (direct sessions, older gateway) last.
- An unmanaged row shows the working / needs-input indicator when `activity` says so (it sorts with the busy rows,
  so it must look busy).

Not changed: the session manager's Running view and the phone's Processes screen (sortable / by RAM).

## Phone tree jumps, branch-aware transcripts, forks that start (user, 2026-11-26)

User report: "tree jumping from phone doesn't work properly", then "fix all 3 … forking a session from phone … doesn't
automatically start the new forked session". Cause (verified on a real session: 6927 entries, 3816 on the active
path, 30 jumps): `TranscriptReader` replayed the jsonl top to bottom and ignored `parentId`, and a plain jump is in
omp's memory only, so the phone kept showing abandoned branches and appended new turns below them.

### 1. Transcripts follow the active branch (`deck_core::agents::transcript`)
- A transcript = the items of the entries on the root → leaf path, in path order. Lines without an `id` (header,
  title) are never items. Entries off the path contribute nothing.
- Leaf rules are omp's (`session-tree.md` §1), the same as `SessionTree::file_leaf`:
  `A(e) = e.activeLeafId if present else e.id`; initial load → `A(last line)` (an `activeLeafId` naming an entry that
  is not in the file → the last entry that selected itself; explicit `null` → no leaf); every line appended later →
  `leaf = A(line)` (omp's `insert`), except that an appended `activeLeafId` naming an entry that is not in the index
  leaves the leaf where it was (decided: an unreadable line must not blank a transcript).
- A reader never stores items of off-path entries (RAM). It keeps a compact index per entry (id, parent, line span)
  and reads lines by span when the path changes.
- Path extended (old path is a prefix of the new one) → the new entries' items are appended. Anything else →
  `TranscriptUpdate.reset = true` and the items replace everything.
- Live leaf: `LeafAnchor { leaf: Option<String>, tail: Option<String> }` = "the running omp says the leaf is `leaf`
  as of entry `tail` being the last one in its journal". `TranscriptReader::anchor(LeafAnchor)` /
  `TranscriptWatcher::anchor(LeafAnchor)` (wakes the watcher thread at once). `TranscriptWatcher::spawn_anchored(path,
  Option<LeafAnchor>, on_update)` starts with one, so the first published value is already on the right branch.
  - `tail: Some(t)`: applied once `t` has been read: `leaf = fold(anchor.leaf, lines after t, A)`. Exact, so a
    snapshot older than the file view never truncates the transcript.
  - `tail: None`: "as of everything in the file now" (a navigate reply of an older extension; omp is idle): read to
    EOF, then `leaf = anchor.leaf`. It is an event: applied every time it is given, never deduplicated (applying it
    when the leaf is already there changes nothing). Known race, self-healing at the next appended entry: a prompt
    written between the reply and the watcher's read is hidden until omp writes the next entry.
  - Equal consecutive anchors with `tail: Some` are no-ops (a state).
  - A leaf id that is not in the file is ignored (the anchor is dropped). A replaced / shrunken file drops anchors.
  - A pending initial anchor does not delay the first publication (its tail is on disk whenever the jump is not
    already durable through later entries).
- A watcher stops promptly: indexing and path replay observe the stop flag (`drop` runs on the gateway engine
  thread), and a cancelled refresh publishes nothing. The leaf fold is not cancellable (decided: it walks the
  in-memory index only, no I/O).
- `TranscriptWatcher::epoch() -> u64` bumps on every reset; consumers that keep a cursor compare it.
  `latest_with_epoch() -> (u64, Arc<Vec<TranscriptItem>>)` reads both under one lock (a reset is never seen with
  the old epoch); cursor keepers use it.
- Subagent transcripts have no anchor: file rules only.

### 2. ctl (`deck_core::ctl` + `ompdeck-ctl.ts`, additive)
- Snapshot `tail`: id of the last entry of `sessionManager.getEntries()` (`null` when none) →
  `LiveSnapshot.tail: Option<String>` (`None` from older extensions).
- Navigate / ask re-answer replies carry `tail` (the journal's last entry when `leaf` was read) →
  `CtlReply.tail: Option<String>` (`None` from older extensions): the gateway's anchor for them is exact.
- The extension never lets a coalesced snapshot overtake a reply queued after it (a replaced snapshot moves to the
  back of the outbound queue): wire order = the order of leaf facts.
- `CtlCommand::Navigate { …, take_editor: bool }` (`#[serde(default)]`; wire `takeEditor: true` only when set). With
  it, when the move landed before a prompt (leaf ≠ target), the reply's `value` is
  `{ "editorText": <the prompt's text>, "editorImages": <images of that prompt, count> }` and omp's editor is left
  empty (no hidden draft for the device's next send). Only the draft omp's own navigate restored is taken (recorded
  from omp's `composer.setDraft` during the call): a draft the user already had, or typed meanwhile, is never
  touched; the text then comes from the entry itself. A prompt longer than 64 KiB (`MAX_MOVED_TEXT`) stays in omp's
  editor and no `value` is sent. Ownership is checked against the editor's text right after omp's `setDraft` (omp
  normalises image markers). One navigate at a time per omp: a second one while one is in flight answers `busy`.
  Without a composer (an omp whose UI controller cannot be captured) a text-only prompt is cleared when the editor
  holds exactly the entry's text (decided: typing that very text during the redraw is not a case worth losing the
  transfer for). `NavigateOutcome::of(&CtlReply)` reads it. Desktop callers pass `false`
  (omp keeps the text in its editor, as before).
- `CtlClient::take_updates() -> LiveUpdates { snapshot, snapshot_arrival, replies, replies_before_snapshot,
  connection }`: the latest snapshot and the drained replies with their wire order kept
  (`replies[..replies_before_snapshot]` arrived before the snapshot, the rest after it; one arrival counter across
  both kinds). The drain and the snapshot read happen under the `replies` lock, so a reply is never reported by a
  later call than a snapshot that followed it: processing older replies → snapshot → newer replies is always wire
  order. `snapshot_arrival` (also the getter `CtlClient::snapshot_arrival()`) advances for every received snapshot,
  content-equal ones included (those keep the `Arc` and do not wake). `connection` = the client's connection serial
  (0 before the first hello). `latest()` / `take_replies()` stay.

### 3. Device api (`deck_remote::api`, additive; feature `tree_nav`, vectors `api-treenav.json`)
- `FEATURE_TREE_NAV = "tree_nav"` in `Welcome.features`; a device that understands the additions announces it.
- `Op::Tree { …, at_leaf: bool }` (default false, omitted when false; sent only when the gateway lists `tree_nav`):
  without a cursor, the page is the window of `limit` listed nodes ending `limit / 2` nodes after the active leaf
  (clamped; no leaf → from the start).
- `Resp::Tree { …, prev_cursor: Option<String>, total: Option<u64> }` (both omitted when `None`). Every page reports
  `prev_cursor` (`b-<start>`, the page that ends just before this one; `None` at the start) and `next_cursor`
  (`t-<end>`), and `total` = listed nodes under the filter. A `b-` cursor returns the `limit` nodes before it. A page
  cut to fit `MAX_REPLY` keeps the nodes next to its anchor (forward: the first; `b-`: the last; `at_leaf`: a run
  containing the leaf), with cursors computed from what was kept.
- `DoneView::Moved { leaf, before_prompt, editor_text, dropped_images, message }` = `navigate`'s result, sent only
  to devices that announced `tree_nav` (others keep `Unit`). `before_prompt`: the target was a prompt, the session
  stands on its parent (`message` absent and reply leaf ≠ target, a null leaf included = before the first prompt).
  `editor_text`: the prompt's text for the device's composer (`None`: omp kept it in its own
  editor — session started before this extension version). `dropped_images`: images of that prompt that were not
  carried over. `message`: omp's own status ("Already at this point": nothing moved).

### 4. Gateway (`deck-service`)
- `drive_live` processes `take_updates` in wire order. A successful `Navigate` / `ReanswerAsk` reply with `tail` →
  `watcher.anchor({ leaf, tail })`, kept as the session's anchor state exactly like a snapshot's (later watchers
  start from it and fold the entries appended since). A reply without `tail` (older extension) →
  `watcher.anchor({ leaf, tail: None })` on that session file's watcher (every time), remembered with the session
  file's length for a watcher created later. A new snapshot with `tail` → `watcher.anchor({ leaf, tail })` and it
  supersedes the remembered reply. A snapshot without `tail` (older extension) is never an anchor; it drops the
  remembered reply when its leaf differs. A new `connection` or another session file clears both; every cached
  leaf fact carries the ctl connection serial it was learned on (`CtlClient::connection_serial()`) and is ignored
  by any read made on another one.
- A watcher is created with `spawn_anchored`: the newest `{ leaf, tail }` state (snapshot or reply); else the
  remembered tail-less reply as `{ leaf, tail: None }` only while the file length is unchanged (nothing appended
  since); else none (the entries appended after the jump define the leaf).
- Device `tree` rows: `label` is cut like `text` (`TREE_TEXT_CHARS`); a non-empty tree whose next row cannot fit a
  reply fails with "a tree entry is too large to send" instead of returning the request's own cursor.
- Device `tree`: the leaf is the navigate reply's while no snapshot arrived after it (`snapshot_arrival`), else the
  snapshot's, else the file's. Device transcript cursors restart on a watcher epoch change (not only on a last-item
  hash mismatch).
- Device `navigate`: `take_editor = device announced tree_nav`; result `Moved` for those devices.
- Device `fork_at` / `copy_session`: the `File { session: Some(id) }` outcome is delivered only when a `resume` of
  that id resolves (no race with the session rescan; the outcome waits ≤ 5 s for the scan, then goes out as
  `File { session: None }`, never as a failure). `Done::Navigated` (gateway protocol, additive) carries the phone
  result of a device navigate; it is produced only for device requests.

### 5. Phone (`pwa/`)
- Conversation: a transcript `reset` replaces the list (and jumps to the bottom).
- Tree: opens on the page around "you are here" and scrolls to it; "Load earlier entries" above, "Load more entries"
  below; the count shows `total`. A window that starts mid-file lays out nodes whose parent is not loaded at depth 0.
- Go here → `Moved`: "Already at this point" keeps the tree open; otherwise the tree closes onto the session's
  conversation with a notice ("Moved there — new prompts continue from this point" / "Moved before that prompt — its
  text is in the composer" / "… its text is in omp's editor on the desktop" when `editor_text` is `None`), plus
  "N image(s) of that prompt were not carried over" when `dropped_images > 0`. The prompt text goes into the phone's
  composer; an existing phone draft is kept below it.
- Fork (tree "Fork here" and conversation "Fork session"): after the fork, the phone sends `resume` for the new
  session, opens its live conversation and requests a desktop tab for the same fork. A desktop-open failure
  leaves the phone conversation live. If the start fails the stopped conversation opens with its Resume button
  and the error is shown; no desktop open is requested.
- A request that finishes after the user left its screen (Go here, both forks) still reports its outcome and still
  prefills the composer, but changes the route only while the originating screen is mounted and on top.
- Composer drafts and the tree's prefill are keyed by the whole `LiveRef` (key + generation) within one gateway
  epoch (`Welcome.epoch`) of one desktop: `/new` on the desktop never shows the previous session's draft; a new
  epoch or a desktop switch drops them; the highest generation seen per key is remembered for the epoch, so a late
  outcome for a superseded generation is rejected even after its row left the live feed.
- Go here that completes after its controller was reused by another session opens the moved session by its session
  id (stopped conversation) and says the prompt text was not applied.
- Accepted limits: images of a re-edited prompt are not carried to the phone composer; sessions launched before this
  version (older extension in memory) follow jumps made from OmpDeck (reply anchor) but not jumps made in omp's own
  `/tree` until the next entry is written, and keep the prompt text in omp's editor.

## systemd scopes: one OOM kill takes one session (user, 2026-11-26)

Incident (2026-11-19): the kernel OOM-killed one tool run (`python3`, 23 GB) inside the KDE launcher unit
`app-omp\x2ddeck@….service` (`OOMPolicy=stop`, `KillMode=control-group`, `ExitType=cgroup`); systemd then stopped
the unit, and every process in it died: GUI, gateway, every session host and omp. systemd-oomd (this Fedora box: memory
pressure of `user@1000.service` and of its `app.slice`, `oomctl dump`) kills a whole cgroup the same way.

- `deck_host::scope::enter_own(role, description)` (Linux only) moves the calling process into a new transient scope
  `app-omp\x2ddeck-<role>_<pid>_<8 hex>.scope` (the XDG `app-<ApplicationID>-<RANDOM>.scope` scheme, so desktop
  tools attribute it to OmpDeck) with `busctl --user call … Manager.StartTransientUnit`: `Description`, `PIDs` (its
  own), `Slice` = the innermost slice it runs in now (`app.slice` when none), `CollectMode=inactive-or-failed`,
  `OOMPolicy=continue` (retried without it when systemd < 253 rejects the property; scopes there are never stopped on
  an OOM kill). The call returns once the start job is queued, so it waits ≤ 1 s until `/proc/self/cgroup` names the
  scope. Skipped (debug log; the process stays) without a cgroup v2 line or outside `…/user@<uid>.service/…` (login
  session scopes, system services, CI runners: that user manager cannot move them); a failed call logs a warning.
- Callers, once, before starting any child (children inherit the cgroup; processes started earlier stay behind):
  `omp-deck-host serve` after daemonizing and opening its log, before the program starts (role `host`,
  `OmpDeck session <name> (<ns>)`), and `omp-deck-gateway serve` after daemonizing and opening its log, before it
  serves (role `gateway`, `OmpDeck gateway (<ns>)`). Hosts the gateway starts inherit its scope, then move into
  their own. The GUI stays in the launcher's unit (it is that unit's main process).
- Effect: an OOM kill loses only the killed process (that session's omp sees its tool fail); oomd's whole-cgroup kill
  picks one session's scope. Not covered: tmux-backed sessions (one tmux server), omp's shared daemon (it lives in the
  scope of the session that first started it), and hosts or gateways started by an older version (they move only when
  restarted).
- Supervisor unit: `OOMPolicy=continue` (with `KillMode=process` an OOM stop only restarted the supervisor, still
  churn). `platform::gateway::refresh` (systemd only) rewrites an owned, outdated unit and runs `daemon-reload` (never
  enables, starts or stops; a failed reload restores the old text); `omp-deck-gateway supervise` calls it at start,
  because an in-place update replaces the programs, not the unit (install.sh's `resume` re-registers anyway), and the
  status would otherwise call the registration "(outdated)".

## Bookmarks follow their tab across omp 19.2 rewinds (user, 2026-11-26)

omp 19.2 moves a conversation onto a new session file (new id, header `parentSession`) on a rewind (Esc Esc,
`/branch`, `/rewind`), a turn's Edit & resend or Retry, a turn-menu/entry fork, a `/btw` "Branch into chat", `/fork`
and a continuation off a contested file; a rewind's Undo resumes the old file. Host tabs follow (breadcrumbs), but omp
never carries a pin. User decision (default of "move, copy or leave"): the bookmark **moves** with the tab.

- `deck_core::sessions::lineage(path) -> io::Result<Option<Lineage { id, parent }>>` (bounded header read; `None`
  while the file has no header with an id). `deck_core::pins::followed_bookmark((from, &Lineage), (to, &Lineage),
  &pinned) -> Option<(unpin, pin)>`: one file names the other as its parent (forward: rewind/fork/btw/`/fork`/
  continuation; backward: Undo or resuming the parent), compared as `parent == id` or by file name (the name carries
  the id: other spellings and a `/move`d parent still match); only one level; same id (`/move`) never; only when
  `from` is pinned and `to` is not.
- Owner: the gateway (`engine/bookmarks.rs`), so it works without a GUI. Hooked only in `follow_session_files` (a
  tab's backend files moved from one `Some` path to another); `SetSessionPath`, the fresh-file resolution and
  relocations keep the session id and are not hooked. Moves run one at a time, oldest first, on a worker: read
  `from`'s header (missing → nothing), read the pins (not pinned → done at once), wait ≤ 3 s (100 ms polls) for `to`'s
  header (`/fork` names its file before writing it), then `Omp::set_pinned(to, true)` before `set_pinned(from,
  false)`: a failure in between leaves both bookmarked, never none. Never writes the pins file directly.
- `SessionsView.pins_revision: u64` (`#[serde(default)]`) counts the gateway's pin writes (these moves, and the
  `SessionPin` mutation through `Post::Pins`); it is part of the Sessions topic's change key. The GUI re-reads the
  pins (`Query::SessionPins`) whenever it differs from the last one seen, so the sidebar, tabs and Session Manager
  show the moved mark.
- Limits: tmux tabs follow (and so move the bookmark) only once omp holds the new file open (its next write);
  direct-PTY tabs never follow. OmpDeck's own tree-view Fork (`fork_at`) leaves the live session in place: nothing
  moves.

## omp 19.4.1 drift, booldeck and declinable dialogs (user, 2026-12-02)

User: "Do 1 and 2" after the 19.3.0 → 19.4.1 drift report (1 = make OmpDeck correct on 19.4.1; 2 = clearer agent tool
descriptions, wording only, no tool consolidation). CI pins `OMP_VERSION: '19.4.1'`.

- **Dialogs.** omp 19.4 forms may hold `<booldeck>` swipe cards (`HtmlForm.cards`, `SwipeCard { name, blocks, yes, no }`;
  omp draws such a form as a deck of only its cards) and MCP elicitations use `ctx.ui.declinableFormDialog` (answer
  `{data}` or `"decline"`/`"cancel"`). `ompdeck-ctl.ts` wraps `showDeclinableFormDialog` (controller) and the optional
  `ctx.ui.declinableFormDialog`; summaries list `form.cards` (≤ 40; question via omp's `cardQuestion`; image/svg →
  `image{alt}`, mermaid → `pre{source}`) and set `declinable: true`. `answer_ui` takes `{fields, cards: [true|false|null]}`
  (exact count; `null` skips) and `"decline"` (declinable entries only; there `null` resolves `"cancel"`).
- `deck_core::ctl::{PendingUi.declinable, UiForm.cards, UiFormCard}` (serde default); `deck_service::ui_answer::UiAnswer::
  Form { fields, cards: Vec<Option<bool>> }` + `UiAnswer::Decline` (`AnswerError::{CardCount, NotDeclinable}`).
  `ompdeck_answer_question` takes `cards` and `decline: true`; its rendering lists `Card N (true: yes, false: no, null:
  skip)` and `declinable: true`. Desktop Needs-you and the phone (additive device feature) render cards and Decline.
- **fork_at keeps the source's time.** omp ≥ 19.4 appends a `session_activation` custom entry on every top-level open,
  rpc `--resume` included (no flag skips it). `Omp::fork_at` records the source's mtime and entry ids and, after the
  fork, puts the mtime back when every entry is still there and only `session_activation`/`session_exit` entries were
  added (metadata only, user-approved like the restore mtime; anything else keeps omp's time).
- **Helpers stay out of the mesh.** omp ≥ 19.4 binds the agent mesh for `--mode rpc` too. Every headless rpc helper
  (`rpc_exchange`, delete, `omp::auth`, `omp::sess`) appends `<data dir>/omp-deck/omp-helper-overlay.yml`
  (`task: {crossInstance: false}`, static, `overlay::exclude_helper`) last in its `PI_CONFIG_FILES`, regardless of the
  messaging toggle. The worktree overlay shares `overlay::data_file`/`ensure`.
- Canary: the job runs steps with `shell: bash` (`-eo pipefail`), so a failing suite piped into `tee` fails the run.
- Tests adapted to omp's change: entry-wise comparisons instead of byte prefixes (19.4.1 rewrites legacy files),
  `task.maxRecursionDepth: 2` where a subagent nests (default 1 since 19.4.0).

## Git chip follows the agent's worktree (user, 2026-12-04)

Problem (observed, session `…baf5cc80` in verity-frontend): an orchestrator started in the main checkout decided the
main checkout was busy, ran `git worktree add -b IVN-25210 /tmp/ivn25210/wt origin/master` and worked there with
`cd /tmp/ivn25210/wt && …`. omp's own folder (header `cwd`, breadcrumb, process cwd) stays the main checkout, so the
status bar's git chip and the Changes panel showed the main checkout. omp cannot run tools in another folder than its
own (`docs/notes/worktrees.md` "Relocation"), and moving the session (`/move`) is refused mid-turn; the user chose a
**display-only** follow, two sources, both **default off** (user, 2026-12-04):

1. **Heuristic** — setting `AppConfig.follow_agent_worktree: bool` (serde default false; `settings!` entry
   `FollowAgentWorktree(follow_agent_worktree: bool) = Shared`). Applies immediately (gateway pushes the policy).
2. **Tool** `ompdeck_follow_worktree` — `AgentTools.follow_worktree: bool` (default **false**, short name
   `follow_worktree`, last in `env_value` order). Registration is launch-bound like every tool; the gateway re-checks
   the toggle at call time, and the status worker ignores recorded tool results while the toggle is off.

Display only: omp, its tools, the session file, sidebar grouping, path chip, Finish/Remove/park, checkpoints,
agents-dashboard fleet git and the phone keep using omp's own folder. The phone does not follow (its Changes feed is
project-keyed; out of scope).

### deck-core
- `worktree`: `pub struct Checkout { pub root: PathBuf, pub primary: PathBuf, pub branch: Option<String> }` (`root` =
  working-tree root; `primary` = main checkout root; for the primary checkout `root == primary`; `branch` from HEAD,
  `None` detached); `pub fn checkout_of(dir: &Path) -> Option<Checkout>` (filesystem only like `resolve`: walk up for
  `.git`; a dir = primary checkout, a file = linked worktree via `linked_from_file`; spawns nothing);
  `pub fn sibling_checkout(home: &Path, dir: &Path) -> Option<Checkout>` = `checkout_of(dir)` when it is a **different
  working tree of the same repository** as `checkout_of(home)` (same `primary`, different `root`), comparing
  canonicalized paths (lexical fallback when canonicalize fails); `None` when `dir` is missing, not a repo, another
  repo, or the same working tree.
- `status`:
  - `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)] pub struct GitFollowPolicy { pub tool: bool, pub commands: bool }`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)] pub enum GitFollowSource { Tool, Commands }`.
  - `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct GitFollow { pub dir: PathBuf, pub source: GitFollowSource }`
    (`dir` = root of the followed working tree).
  - `SessionStatus.git_follow: Option<GitFollow>` (`#[serde(default)]`). `SessionStatus.cwd` stays omp's folder;
    `git` (incl. `worktree_of`) and the PR lookup key are computed in `git_follow.dir` when set, else in `cwd`.
  - `StatusWatcher::set_follow_policy(&self, GitFollowPolicy)`: no reset (no snapshot drop, reader kept), forces a
    refresh; equal policy = no-op. Default policy: both off.
  - `SessionStatsReader` records follow signals while parsing (private to the reader + worker; not in `SessionStats`):
    `{"type":"message",…,"message":{"role":"toolResult","toolName":…,"details":{…},"isError":…}}` lines (role and
    toolName in the first `ROLE_PEEK` bytes; parse with `IgnoredAny` for `content`, no full-value allocation):
    - `toolName == "bash"` with string `details.cwd` → push onto a ring of recent command folders (newest last,
      consecutive duplicates collapsed, at most 32). `isError` does not matter. No `details.cwd` → nothing.
    - `toolName == "ompdeck_follow_worktree"`, `isError` false, `details` has key `follow`: string → explicit
      `Some(dir)`, `null` → explicit "own folder"; latest wins. Other results ignored.
    A file reset (new identity / shrink) clears the signals with the stats.
  - Worker decision every tick (after `refresh_session`, before git), as a pure, unit-tested function of (policy,
    signals, `cwd`, a resolver):
    1. `policy.tool` and an explicit tool signal: `Some(dir)` → `sibling_checkout(cwd, dir)` → `GitFollow { dir:
       root, source: Tool }`; if that is `None` (worktree removed, …) continue with 2. Explicit "own folder" →
       no follow (heuristic not consulted).
    2. `policy.commands`: walk the ring newest → oldest; relative entries are joined to `cwd`; `checkout_of(entry)`:
       not a repo / another repository → skip; the same working tree as `cwd` → no follow (the agent went home);
       another working tree of the same repository → `GitFollow { dir: root, source: Commands }`.
    3. otherwise no follow.
    Checkout lookups are cached per path and the cache is dropped at every git refresh (3 s) and on target reset,
    so a removed worktree stops being followed within one git interval. A change of the effective git folder runs
    git at once (`git_cwd` comparison against the effective folder).
- `config`: `AgentTools.follow_worktree` (default false; `env_value` appends `follow_worktree` last);
  `AppConfig.follow_agent_worktree` (default false).
- Extension `assets/ompdeck-ctl.ts`: `ToolName` + `TOOL_NAMES` gain `"follow_worktree"` (last); `toolArgError`:
  `path` optional, string, absolute, ≤ 4096 bytes, no control characters; definition:
  label "Follow worktree in OmpDeck", approval "read", parameters `{ path?: string }`, description:
  "Point OmpDeck's git chip and Changes panel for this session at another git worktree of this repository, e.g. one
  you created with `git worktree add` to work in parallel. Display only: the session does not move and omp and your
  tools still run in this session's folder, so keep using `cd <worktree> && …` and absolute paths. Call without path
  to show this session's own folder again. Returns the folder now shown and its branch."
  Results go through the existing `tool_result` path; `details` are persisted by omp in the toolResult entry
  (observed: `ompdeck_notify` results carry `"details":{}`).

### deck-service (gateway)
- `route_agent_tool` arm `"follow_worktree"`: refuse when `self.cfg.agent_tools.follow_worktree` is off now ("Following
  a worktree is turned off in OmpDeck's settings"). Args `{ path?: String }` (unknown fields rejected like other arms).
  `home = m.current_cwd()`. No path, or `checkout_of(path).root == checkout_of(home).root` → ok, details
  `{"follow": null}`, text "OmpDeck shows this session's own folder <~home root> again.". Relative path → error.
  `checkout_of(path)` `None` → error "<path> is not an existing folder inside a git working tree OmpDeck can read
  (bare-repository, --separate-git-dir and symlinked .git layouts are not supported)". Other repository → error "<path>
  belongs to a different repository than this session (<~home root>)". Sibling → ok, details `{"follow": "<root>"}`,
  text "OmpDeck's git chip and Changes panel for this session now show <~root> (branch <b>|detached HEAD). Display
  only: omp and your tools still run in <~home>; keep using `cd <root> && …` and absolute paths there. Call
  ompdeck_follow_worktree without path to show <~home root> again.". Filesystem-only checks (no git spawn) may run on
  the actor. Answered directly (no GUI round trip, works without a GUI).
- Tool results carry details: `tool_result`/`finish_agent_tool` take `details: Option<serde_json::Map<String,
  Value>>` (every existing caller passes `None`); `CtlCommand::ToolResult.details` is filled from it.
- Policy: the engine calls `status.set_follow_policy(GitFollowPolicy { tool: cfg.agent_tools.follow_worktree,
  commands: cfg.follow_agent_worktree })` at start and in `refresh_settings`.
- Agent review reply (`agent_review_reply`, root today `managed.current_cwd()`): when `self.status.latest()` is this
  session's (same session file) and has `git_follow`, use `git_follow.dir` so quoted diffs come from the tree the
  user reviewed.

### omp-deck (GUI)
- Changes panel `ChangesUi` `target_of`: `s.git_follow.dir` when the status is this tab's and has `git_follow`, else
  `s.cwd`, else `tab.cwd`. (`retarget` already clears the listing on a folder change.)
- Palette `active_worktree`: the `bar_view.git.worktree_of` fallback is skipped while the bar has `git_follow`
  (Finish/Remove must never target a merely followed worktree).
- Status bar: `BarView` keeps `git_follow`; the git chip's hover card adds a row `▸ SHOWING  <~dir>` with a badge
  "set by agent" (Tool) / "from agent's commands" (Commands) and a row `▸ OMP RUNS IN  <~cwd>`. Chip content
  otherwise unchanged (the worktree icon already follows `worktree_of`).
- Settings → Agent tools (own OmpDeck subpage since 2026-12-04, no longer part of General): tool row "Let agents
  choose which worktree the git chip shows" (off), tagged `ompdeck_follow_worktree` like every tool row; under it, as
  an indented child on a rail elbow tagged "fallback · not a tool" (applies at once, works with the tool off):
  "Guess it from the agent's commands" (off). Checkpoints sit in their own card below the Tools card.
  (`SettingsInput`/`SettingsAction` gain the field; app applies to `cfg` + dirty.)

## Agent tool defaults + composer Ctrl+A (user, 2026-12-04)

- New defaults (user screenshot of Settings → General → Agent tools): `AgentTools.show_changes` and
  `request_review` **off**, `message_session` **on** (so omp's own `task.crossInstance` follows on too), `AppConfig.checkpoints`
  **off**; every other tool stays on, `follow_worktree` / `follow_agent_worktree` stay off. Supersedes the earlier
  "messages default off" and "checkpoints default true". Only configs that never stored the field change: `AgentTools`
  and `checkpoints` are persisted whole, so existing users keep their choices. Live tests enable what they exercise
  through `support::device::edit_settings` before launching.
- Chat view composer: Ctrl+A (Cmd+A) while the composer has omp's keys and holds text selects all of it as the view's own
  `ComposerSel` (caret `edit` to the end when editable), never reaching omp; typing, Backspace, Ctrl+X/V and copy then act
  on it like a drag selection. Empty composer, or keys elsewhere (ask, other field) → omp gets its Ctrl+A.
  (`select::plan` takes `Option<select::Composer>`.)
- Fixed with it: `AppConfig.checkpoints` was missing from `settings!`, so the Settings toggle never reached the gateway
  (edits dropped it). Now `Checkpoints(checkpoints: bool) = Shared`; test
  `every_scalar_config_field_is_an_editable_setting` requires every bool/number config field to be an editable setting.

## Chat transcript keeps the reader's place (issue #2, user, 2026-12-04)

Reported by @evilmash (issue #2, with a working drift-correction patch): scrolling up a long chat-view session jumped
toward newer content, because the transcript's scroll offset is in pixels and items off screen only have estimated (or
older-width) heights; an item above the reader measured for the first time moved everything under the reader.
- `Local.anchor: Option<(item id, dy)>` is the reader's place: the item at the view's top and the distance from its top
  to the view's top, recorded after each pass from the final (post-wheel) offset against the prefix sums that pass used.
  While not following, not held by an ask card and not drag-scrolling, the offset is `offsets[p] + dy` (set only when it
  differs by > 0.5 px), so settled heights above the item carry the view with them. Prefix sums are computed once,
  before the `ScrollArea` (`offsets[i]` = top of item `i`, `offsets[n]` = end).
- A pass that drew an item above the reader at another height than it was placed with calls
  `ctx.request_discard` (egui re-runs the frame before painting; `max_passes` 2), so the shifted frame is never shown.
  The redone pass shows the frame's wheel step one frame early (two steps at once, every line in place).
- Tests: `a_height_correction_above_the_reader_does_not_move_their_line` (from the issue; also asserts the very frame
  of the growth), `a_reader_scrolled_up_stays_there_when_a_reply_streams_in` (from the issue),
  `wheeling_up_after_a_resize_moves_the_text_steadily` (stale heights after a width change).

## Relay version + remote update; one-step OmpDeck update from the phone (user, 2026-12-05)

User decisions: the phone's OmpDeck card gets one **Update & restart** button (no separate Download/Apply); after an
install it says the installed version is waiting for the hand-over instead of "up to date". The relay's version, an
update check and **Update relay & restart** are shown on the desktop (Settings → OmpDeck → Updates) and the phone.
Mechanism (user-picked "option 2"): the relay never replaces itself; it only records a request, and a **host updater**
(systemd path unit + script shipped with the relay archive) installs the latest official release and restarts it.
Older release copies are not accumulated: the updater keeps exactly one previous copy for rollback and prunes dangling
images. Authorization (user-picked): off unless the relay operator enables it; then any enrolled room may request it;
from a phone it needs Manage.

### Relay (`crates/deck-relay`, `packaging/relay/`, `docs/relay.md`, relay archive in `release.yml`)
- `serve --update-dir <DIR>`: enables remote update; `DIR` must be writable by the relay user. Absent → disabled.
- `GET /status` (public, `Cache-Control: no-store`, JSON): `{"version":"<CARGO_PKG_VERSION>","remote_update":bool,
  "update":null|{"state":"idle|requested|running|done|failed","version":string|null,"message":string|null,
  "at_unix_ms":u64}}`. `update` comes from `<DIR>/status.json` (written by the host updater; size-capped, strings
  length-capped, unknown/invalid → ignored); a pending `<DIR>/request.json` with no `running` status reads `requested`.
- `POST /update`: authenticated with the gateway's room credentials (same key material the gateway uses in its relay
  `Hello`; `Authorization: Bearer <room key>`; constant-time hash compare as for the WebSocket). Disabled → 403
  `{"error":"remote update is off on this relay"}`; bad credentials → 401; more than one accepted request per 60 s →
  429. Accepted → atomically writes `<DIR>/request.json` `{"requested_at_unix_ms":…,"room":"<room id>",
  "current":"<relay version>"}` (mode 0644) and answers 202 `{"state":"requested"}`; an already pending request also
  answers 202. The client never names a version: the updater resolves the latest release itself.
- Host updater `packaging/relay/omp-deck-relay-update` (POSIX sh) + `omp-deck-relay-update.path`
  (`PathExists=<dir>/request.json`) + `omp-deck-relay-update.service` (oneshot), config in
  `/etc/default/omp-deck-relay-update` (`UPDATE_DIR`, `LAYOUT=compose|systemd`, `COMPOSE_DIR`, `BASE_URL` default
  `https://github.com/lavinhoque33/omp-deck`). Under `flock`: status `running`; latest version from the
  `<base>/releases/latest` redirect; not newer than `current` → status `done` "already up to date"; else download
  `omp-deck-relay-<v>-x86_64-linux.tar.gz` + `.sha256`, verify, install keeping exactly one previous copy
  (`compose`: `release` → `release.previous` (older previous removed), unpack, `docker compose up -d --build`,
  `docker image prune -f`; `systemd`: binary + web dir with one `.previous`, `systemctl restart omp-deck-relay`),
  failure restores the previous copy and writes `failed` + message; archives removed; request removed; status `done`
  with the installed version. status.json written atomically, mode 0644.

### Gateway + device api (`crates/deck-remote`, `crates/deck-service`, `pwa/src/remote` mirror)
- `protocol::AppUpdateView.relay: Option<RelayView>` (serde default): `RelayView { url, version: Option<String>,
  latest: Option<String> /* newer than version only */, remote_update: bool, update: Option<RelayUpdateStatus>,
  checked_unix_ms: Option<u64>, error: Option<String>, requesting: bool }`. Fetched from `https://<relay host>/status`
  (wss→https, ws→http) on the app-update schedule (with every app check, manual or scheduled) when a relay is
  configured; after a request, polled every 5 s for ≤ 3 min until the version changes or the state is done/failed.
- `Mutation::RelayUpdate` (journaled job): refused without a relay, when `remote_update` is off or no newer release
  is known; POSTs `/update`; outcome `Done::AppUpdate(view)`.
- `Mutation::AppUpdateInstall`: download + verify + apply as one job (refusals as download/apply); the desktop's
  "Update and restart" uses it too (clean cutover from its client-side download→apply chaining; cancel = cancel job).
- Device api feature `updates_v2` (`FEATURE_UPDATES_V2`, advertised by the gateway): `AppUpdateStep::Install`
  (Manage, journaled → `AppUpdateInstall`); `api::AppUpdateView.installed: Option<String>` (the applied version while
  it is newer than `current`; serde default, skipped when none); `Feed::Updates` payload gets
  `relay: Option<RelayUpdateView>` (`version`, `latest` (newer only), `remote_update`, `state` tag
  idle/requested/running/done/failed{message}, `installed: Option<String>`, `checked_unix_ms`, `error`);
  `Op::RelayUpdate {}` (Manage, journaled → `Mutation::RelayUpdate`). New vectors file `api-updates.json`; `api-v1.json`
  and `api-s4.json` byte-identical; `wire_freeze.rs` gains only the additive pin of `api-updates.json`.

### Clients
- Desktop Settings → Updates: Relay card (url, version, latest, checked, state, "Update relay & restart" when enabled
  and newer, else a note naming `--update-dir` and docs/relay.md).
- Phone Updates: OmpDeck card with one "Update & restart" (`install`) when the gateway has `updates_v2` (older gateways:
  download then apply in sequence); "<v> installed — switching when idle" while `installed` is set; Relay card as above.

## Phone bookmarks (user, 2026-12-10)

The phone shows and sets bookmarks (omp session pins, item 1/52) like the desktop. Additive under the freeze rules.

- **Device api feature `bookmarks`** (`api::FEATURE_BOOKMARKS`, offered in every gateway welcome; the PWA announces it):
  `bookmarked: bool` on `SessionSummary`, `InventoryView` and `LiveSession` (serde default, omitted when `false`), set
  only for a device that announced the feature. For such a device a `sessions` page and an `inventory` page hold the
  bookmarked sessions first (newest first among them), then the newest, so a short page never drops a bookmark;
  other devices keep newest-first. `Op::SetBookmark { session, bookmarked }` (`set_bookmark`, Control, journaled,
  desired state, not a toggle) → `Mutation::SessionPin` (written through omp; `Post::Pins` bumps `pins_revision`, so
  the desktop sidebar, tabs and Session Manager follow). A device sends it only when the welcome lists `bookmarks`.
  Vectors `api-bookmarks.json` (pinned in `wire_freeze.rs`); every earlier vector file byte-identical.
- **Gateway:** `Bookmarks.pins` is a copy of omp's `session-pins.json`, read on a worker (`Fin::Pins`) whenever the
  `(sessions generation, pins revision)` pair moves while a bookmarks device is connected (re-read for the next one
  that connects); a changed set marks `Topic::Sessions`, which refreshes the device `projects`/`sessions`/`live`
  feeds; inventory feeds read the same set.
- **Phone:** amber bookmark glyph before the title on project rows and Running rows; actions sheet **Bookmark** /
  **Remove bookmark** (plus a "bookmarked" chip); Session manager **Bookmarked** filter chip and card badge. Hidden
  against a gateway without the feature.
- **Gate:** `remote_device_s4.rs` `phone_bookmarks_pin_through_omp` (real omp: pin written, bookmarked session
  first with its flag, a device without the feature unchanged, unpin restores the order); unit tests of the page
  ordering (`summaries`, `inventory_page`); `pwa` `api-bookmarks-vectors.test.ts`.

## Phone conversations open from the end of the session file (user, 2026-12-10)

Problem (measured on this machine, release build, local relay): every phone open spawned a fresh transcript watcher
that indexed the whole session file and then rendered **every** entry of the active path, to send the last 120
items. Subscribe → first value: 0.2 s at 11 MiB, 1.2–1.7 s at 101 MiB, 2.8–3.3 s at 587 MiB, with up to +518 MiB of
gateway RSS (a 315 MiB session, 49 175 items) while the phone had it open. Nothing was reused between opens.

No device-protocol change (no new feature, op or field; every vector file byte-identical).

### deck-core (`agents::transcript`)
- **Window.** `TranscriptReader::set_window(items)` / `TranscriptWatcher::spawn_window(path, anchor, items, on_update)`
  + `set_window(items)`: only the newest `items` items of the active path are rendered and kept (whole entries, so
  slightly more; at least 16 entries per step). `usize::MAX` (the default; `spawn` / `spawn_anchored`) is the whole
  path, as before. Raising the window reports the missing older items as `TranscriptUpdate::earlier` (never with
  `reset`); lowering it drops nothing. A path change resets to the new path's newest items.
  `TranscriptReader::at_start()`: the items reported so far begin at the path's first entry. The index (one compact
  record per entry) is still built for the whole file.
- **Tail preview.** For a windowed watcher on a file of at least 8 MiB the watcher first reads only the last 4 MiB
  (then 32 MiB when that holds fewer than 24 items and the file is at least 64 MiB), indexes that region alone and
  publishes the newest items it yields. It is refused (the file is indexed first, as before) when the region cannot
  tell the active leaf: a pending anchor whose `tail` or `leaf` is not in the region, or a deciding entry whose
  `activeLeafId` is not in it. After the full index the reader **adopts** the preview when its entries (by file
  offset) are a consecutive run of the indexed path, and continues from it (appends, older items); otherwise the
  next update is a `reset`.
- **Positions.** `TranscriptWatcher::window() -> TranscriptWindow { epoch, first, items }` (read under one lock).
  `first` is the position of `items[0]`, stable while `epoch` is: **`0` exactly when the items begin at the
  transcript's first item**, otherwise a provisional `1 << 40` minus the older items read since (they cannot be
  counted without rendering everything in front). When a window reaches the first item its positions are renumbered
  from `0` and `epoch` bumps. `latest()` / `latest_with_epoch()` are unchanged for whole-transcript readers.

### Gateway
- `step_interest` gives each followed transcript the largest window any subscriber needs: a device feed's `tail`
  (`DeviceConn::transcript_window`), `usize::MAX` for a local client (`Topic::Transcript`: the desktop's subagent
  popup keeps the whole list).
- Device feed (`engine/device.rs` `transcript_step`): the cursor is in watcher positions (`from..sent`). `start` on
  the wire is that position, so **`start > 0` still means "older items exist"** and `start == 0` "nothing earlier".
  When older items come in for a subscription that holds fewer than its `tail` (preview shorter than the tail), the
  list is sent again from its new start with `reset: false`; an epoch change (path change, rewrite, renumbering) is
  `reset: true`.

### Phone (`client.ts` `#onFeed`)
- A value that starts before the held list and reaches into it is put in front (the newer items stay); the next
  part of a list being sent again keeps the items past it. A value that starts before the held list without
  reaching it replaces it (an older PWA always replaces: it shows the list's older part for a moment, then the rest).

### Measured (release build, this machine, the same real session files before and after)

| Session file | Subscribe → first value before | after | Reader alone, whole transcript | reader, window 120 |
|---|---|---|---|---|
| 13 MiB (2 437 items) | 0.2 s | 50–76 ms | 0.20 s | 40 ms |
| 101 MiB (17 459 items) | 1.2–1.7 s | 37–67 ms | 1.9 s | 0.16 s |
| 315 MiB (49 175 items) | — | — | 4.5 s, RSS +497 MiB | 0.43 s, RSS +14 MiB |
| 588 MiB (8 912 items) | 2.8–3.3 s | 52–65 ms | 3.9 s, RSS +149 MiB | 1.4 s, RSS +29 MiB |

"Subscribe → first value" is a paired device through a local relay and the real gateway. The watcher's first
publication through the preview takes 5–20 ms at every size. A tail of 500 on the 588 MiB file: first 146 items after
43 ms, the other 354 after 2.2 s (the index of the whole file), put in front without a reset.

### Gates
`deck-core` `transcript_branches.rs` (window grows backwards, branch jump in a window, watcher positions),
`transcript.rs` `preview_tests` (preview + adoption, short preview completed, refusals, wrong preview replaced,
position rules); `deck-service` `device.rs` `transcript_step` tests, `remote_device_s4.rs`
`a_large_session_opens_from_its_end` (10 MiB session through a real gateway + relay: newest 120, append, tail 500
reaches position 0); `pwa` `client.test.ts` (older items in front).

## GPUI desktop

`omp-deck-gpui` builds the desktop executable and both helpers. The `omp-deck` library owns
application state, not a second renderer. The window passes focus and close requests directly
into `Desktop::tick` and applies the resulting window effects. Terminal and gateway workers
wake the GPUI event loop even when the window is minimized. Window creation errors are fatal;
there is no alternate renderer or relaunch. Older renderer notes below and above are historical.

## Markdown and original source

- GPUI and the companion distinguish agent prose from machine output. Render messages,
  reports, thinking and summaries as Markdown. Use inline formatting in questions and short descriptions;
  keep choice values, commands, approvals, logs, errors, source and diffs literal. Rendering never changes
  the text sent, copied or edited. Preserve existing folds and media consent.
- Complete Markdown documents and prose results offer Preview / Raw. Explicit raw, ranged, numbered and
  truncated source starts literal. An IRC progress suffix belongs with the sender, not in the message.
- Compact phone lists keep excerpts. The `prose` feature adds a View-only `s4` request for selected tree
  text or the first user message; the expanded latest reply uses `last_reply`. Older peers keep excerpts.
  The inbox uses the optional `agent_message` flag to distinguish short prose from status diagnostics.

## Phone reply image previews

- Assistant text and `write out://` content retain their exact Markdown. Optional `previews`
  on the existing device items identify up to 16 images per block. `start..end` gives exact
  UTF-16 offsets in that text for Markdown images and HTML image tags, including in explicit
  HTML drawings. Ordinary code stays literal. `line` remains for standalone previews on older
  clients. Both Android and the PWA use the existing thumbnail and zoom viewer.
- One full-screen viewer for images and drawings (`pwa/src/app/ui/ZoomViewer.tsx`): it zooms itself, because the Android WebView has
  page zoom off. Android Back closes it (`dialog.zoom-viewer` in `App.tsx`).
- View permission, existing `blob` operation and download limits. No path parameter. The
  gateway matches each `p-` id against the requesting device's current session/subagent
  transcript subscription, not the whole store. Only regular, non-hidden PNG/JPEG/GIF/WebP
  files under the session project are eligible for automatic previews. No links, URLs or active content.
- For an outside local image (absolute path or leading parent steps), GPUI and the phone show
  a path warning before reading. `ReplyImage.outside` contains the decoded reply destination,
  never an expanded private path. The advertised `x-` id cannot be fetched. **Show image**
  requests `show-x-` plus its hash; this and every `dl-x-` chunk require Control, without
  journaling. The gateway re-derives the target from the same subscribed window as `p-`.
  File bytes are read on demand (not archived), at most 32 MiB, and must match the type's
  signature. Linux requires `openat2` and procfs; unsupported lookups fail closed.

## omp 19.5 — interrupts and editor drafts

- Stop still sends Escape. Since 19.5.1, before output this can move the live leaf back and restore the prompt,
  images and subsequent input. A forced resume consents to stopping the turn, **not** clearing that draft.
  A declined clear leaves the editor in place. A turn with output stays on the branch. An explicit OSC 7501
  `idle` rather than `done`/`error` is not a completion; a title-only session keeps the journal classifier.
- A TSP side-question or tangent recipient blocks injected input like subagent focus; direct user input stays
  with omp. `coverInline` requires the optional TSP `inline` feature; OmpDeck does not advertise it, so omp
  updates the current inline regions. Session leases still go through omp's storage API, not owner files.
- The host advertises `jobs`: the chat dock renders the state dots and branches and offers the row's
  details/cancel actions. Rewind `pick` highlights and scrolls into view, `drop` dims later turns.
  A click outside a focused tangent or side question sends its outside action, except on the composer.
- Additive device feature `editor_draft`, shared `api-editor-draft.json`. Control only, no sequence, no journal,
  no passive copy. One read per device connection, addressed to a live generation and a single ctl connection,
  rechecking permission and target before reply. The extension checks session file and idle state and returns
  clipboard text and image count without changing either. The phone keeps its own edits and attachments.

## Compatibility and Health

- Settings → OmpDeck → Health compares installed omp to this build's CI `OMP_VERSION`. Version
  skew and wire incompatibility are distinct. `GatewayStatus.control_revision` advertises
  `Query::Health` (private IPC v1); don't send it to older gateways. `HealthReport` is on demand.
  Compare the installed `omp-deck-host --version-json` and running host greetings independently to
  the gateway's host protocol. A failed probe is unknown, not an incompatible protocol.
- Control hello v1 optionally carries `extension_revision`, the embedded source digest stamped at
  installation, not read from the file after launch. Missing on a compatible hello means legacy.
  Inspect the managed connection or read just a detached endpoint's hello. A restart requires
  a mapped session, revalidation and confirmation; inspection never attaches, restarts or types.
- `RelayConnectionView.contact_unix_ms` records accepted hello and inbound relay traffic, coalesced
  while connected, retained on link loss and cleared on relay replacement. This is not the relay
  update probe. `DeviceHello.platform` can carry `Android app <version>`; refresh it on authenticated
  reconnect. Display metadata only, not an authorization or protocol decision.
- The latest-omp canary captures sandbox TSP screens and exercises GPUI chat input.
  Newly unsupported interactive controls block the run; cosmetic-only drift is informational.

## omp 19.8.4 — native input and phone audio

- GPUI uses omp's active session role settings, not only saved defaults. An included model's
  list rates are struck out, not shown as a new charge. Model selectors remain provider IDs.
- Composer status extras follow omp's order. `hold` belongs only to a focused field that offers
  the key. Releasing it or leaving the window stops push-to-talk. `doc` changes send `text`.
- `live_audio` is a negotiated Control operation without a sequence or journal. A phone offers
  one foreground `/live` call at a time. `live-audio` queries are ephemeral; no viewer endpoint
  exists until consent. The session generation, connection, visibility and permission fence
  signaling. The peer closes on disconnect, loss of visibility, leaving chat or explicit Stop.
  The provider and the phone are the media peers; only signaling goes over the encrypted relay.
- Desktop chat hands off the typed draft before a bracketed paste. Clipboard text is not persisted
  as a local draft. Mixed text and image clips keep their order; text thresholds apply per fragment.
- `ui_rich` carries option notes even for unselected answers, uploaded images for text answers,
  paged search and plan review. A search choice or plan response belongs to the revision shown.
  `tree_rich` adds optional branch summaries and prompt image recovery. Old clients retain text-only
  jumps and the missing-image notice.

## omp 19.8.9 — drift since 19.5.1 (2026-12-22)

CI pins `OMP_VERSION: '19.8.9'`. Sessions may still run 19.5.x: every item keeps the older form.

### Messages and secrets (`deck-service`)
- omp looks for tokens and passwords only in text pasted into its composer. OmpDeck's other routes ask for the same
  check over live control (`ompdeck-ctl.ts` `protectSecrets`):
  - **Idle send under TSP** (one `send` event; `gateway/engine/secret_check.rs`): ctl `check_secrets` first, for the
    desktop composer and the phone. Paste routes are left to omp's own question, so nobody is asked twice.
  - **Steer over live control** (`gateway/engine/steer_route.rs`, ctl `steer`) and **subagent chat**: checked inside
    the extension.
- Only the answers "Protect" and "Not a secret" let the message go. Cancel, 120 s without an answer, a changed session
  or a socket that does not answer send **nothing**, and the composer keeps the draft. There is no raw fallback.
  Unchecked sends remain only for an extension from before this check (`unknown cmd`) and for a session proven to run
  without live control. A session whose socket is still connecting waits (`Managed::may_have_live_control`).
- omp answers the check before its question has left the screen. The message is held while
  `SessionController::waits_for_the_user()`, looked at every 50 ms, for at most 2 s.
- The question is marked `USER_ONLY`: it reaches the user's inbox and phone, never a parent agent.
- Agent-written prompts to child sessions are not checked: that text already comes from a model.
- omp can also ask about a paste (secret, long paste). The inject job then waits up to 120 s (`inject.rs`
  `ASK_TIMEOUT`) with the input hold released, and sends what omp kept. A Steer whose turn ended meanwhile is not sent
  as a new prompt.
- `steeringTarget: aside` (19.8.2) answers a typed message in a side conversation. Steer promises to steer, so plain
  text goes through ctl `steer`, never both ways. `/`, `!`, `$` texts and follow-ups stay typed.
- A protected secret is only a chip in `richText`. Transcript, tree and titles label it "🔒 #n" (`deck_core::secret_chips`).
  A saved one keeps `@s:<name>`.

### Dialogs, approvals and the dock (chat view)
- omp ≥ 19.7 shows prompts as `omp.dock.dialog` over a folded composer. They are drawn whether or not they have the
  focus, and count as "waits for the user" (`Composer::Missing`).
- An approval shows the literal command from ctl `approve.command`: monospace, wrapped, no clickable links, and a
  scrollbar that stays in view when it overflows (`scrollbar::Area::pinned`).
- A timed dialog's countdown is an `elapsed` with a negative age.
- `compaction.cancel` moved from a composer mode chip to a mark on `omp.composer.context` (19.7). Both show as
  "Compact on send" with method and budget; ✕ or Backspace in the empty composer cancels.
- Jobs sheet: state, age and a cancel button per job, without a confirmation (as in omp).
- Empty `col`/`row` holders in omp's screens take no gap (`omp_screen::hollow`). Hover buttons of a clickable `row` sit
  on its own line at the right edge, not on a line above it.
- Actions inside a chat block are `chrome::compact`. omp's model picker without a title (19.8) is redirected too.

### Questions, links and replies
- Ask links follow omp: Markdown links and bare URLs in option labels and details, bare URLs only in the question.
  On the phone an option's links sit in a row below its button (`pwa/src/app/ui/links.ts`).
- The host advertises `links`: an extension's scheme is live only when the `md` node lists it in `links` (needs omp's
  `extensionRenderers.assistantText: true`); a click sends action `link` with the address.
- Math uses omp's delimiter rules and its one-line Unicode output (`live/math.rs`), so prices and shell variables stay
  text. `\textcolor`, `\colorbox` and `\fcolorbox` color prose.
- Mermaid (`preview/diagram.rs`, `mermaid-rs-renderer`) is drawn to SVG and still passes the SVG validator. Links are
  dropped. Kinds with fixed light colors use a white sheet. Source over 24 KiB or invalid stays code.

### Models and thinking
- `modelPreset`/`modelPresets` (19.6.1) sit above `modelRoles` and `defaultThinkingLevel`. `omp config` prints the plain
  settings, so OmpDeck applies the preset itself for new-session defaults (`deck_core::omp::presets`) and Settings marks
  the overridden key. Live sessions report effective roles and their preset name through ctl.
- `persistent` is an effort everywhere efforts are listed. "Off" is hidden only for the session's current model, when
  ctl reports `alwaysThinks`.

### Emoji (Linux)
- Fedora's Noto Color Emoji is COLRv1 only, which GPUI's rasterizer (swash) draws as blanks. `OmpDeckEmoji-Regular.ttf`
  (COLRv0) is bundled as the last fallback, `cfg(target_os = "linux")`. Windows keeps Segoe UI Emoji.
- It leaves out the characters replies use as plain text symbols (arrows, ▶, ✔, ™ …), which would turn into colored boxes.
- Made from `Twemoji.Mozilla.ttf` v0.7.0 (sha256 `6d90152ee0d29e82fe2a87793af5aa4b7ad13e6538360889e141e81ed299ee8e`)
  with fontTools: keep every mapped character above U+007F outside U+E000–F8FF except
  `©®™‼⁉ℹ↔↕↖↗↘↙↩↪⏏▪▫▶◀◻◼☑♠♣♥♦✔✖✳✴❇➡⤴⤵⬅⬆⬇〰〽㊗㊙Ⓜ`; all layout features; drop hinting, `FFTM` and `GDEF`; add a blank `m`
  (advance 512; GPUI refuses a face without one); hhea ascent 450, descent -105, line gap 0 (em 512); rename to
  "OmpDeck Emoji". Art CC-BY 4.0, `Twemoji-LICENSE.txt`.
- Text shaped by hand (composer, plan comment and search fields) inherits no font: it uses `chrome::ui_face()`, otherwise
  emoji are blank.

### Not drawn (cosmetic)
- `expansion`, meter `parts`/`hatch`, `typeahead`, effort `levels`, tray `switchModel`/`batch` (its menu entry works), and
  special styling for spoken messages, audio files and delegations. The phone has no Mermaid or colored text.

## Context limits, quick replies, GitHub runs, restart all idle (user, 2026-12-22)

### Gateway request level
- A gateway hangs up on a request it cannot decode, and a desktop that finds a busy gateway of the previous release
  keeps it. So `Welcome.level` (absent: 0) says what a gateway decodes, `Request::level()` what a request needs, and
  `GatewayClient` refuses a newer request locally with the reason. **Every added topic, query or mutation raises
  `protocol::LEVEL` and is listed in `Request::level`.** Level 1: `Topic::Ci`, `CiTell`, `RestartIdle`, `ModelLimit`.
  `PROTOCOL` stays 1.

### Context limits (model picker, Ctrl+L or "Edit limits")
- **Compact at** = the model's entry in omp's `compaction.modelThresholds`, set through omp's own setter by the headless
  helper `ompdeck-limits.ts` (`deck_core::omp::limits`). omp also answers with the point that really applies and what
  decides it; Rust computes nothing. Input is omp's: `600k`, `f600000`, `80%`. When omp asks first (a larger window opens
  and can cost more), nothing is written until the user confirms (`LimitSaved::Confirm`).
- **Context window** = one `contextWindow` value in omp's `models.yml`. omp has no command for it. **The user approved this
  direct write on 2026-12-22**: only that value, edited as text so comments and layout stay. The old file goes to
  `<data>/omp-deck/models-backups/` first (0600, newest 10). The file is replaced only when omp's parser reads the result as
  the old document plus this change and its schema accepts it; otherwise the user is told to edit it by hand. Reset removes
  what it added.
- Afterwards every running session gets ctl `refresh_limits`: settings and registry are re-read and only the window of
  the bound model moves. No provider session is reset, so it is safe during a turn. Older extensions follow on restart.

### Quick replies
- `deck_core::choices` finds the numbered options a reply ends with (2–8, at most 500 characters after the last one).
  `pwa/src/app/transcript/choices.ts` mirrors it line by line; both must answer
  `crates/deck-core/tests/vectors/choices.json` alike, so patterns stay within what both regex engines read the same way.
- Shown while the session is idle and the reply is the last thing said (omp's own `omp.turn.*` / `omp.marker.*` rows below it
  do not count). Hidden for a reply until the next one with ✕.
- One option sends `Do 1: <label>`. "Pick several" sends `Do 1, 2 and 3`, or `Do 3, then 1` when picked in another order.
  It goes out as its own prompt and **never touches the draft**.

### GitHub runs
- `deck_core::ci::CiWatcher` (gateway, one thread) reads the runs of the commit the branch's **remote-tracking ref**
  points at, through the user's own `gh run list --commit`. That covers Release runs of a tag on the same commit. Git is
  looked at every 10 s without network; GitHub every 30 s while runs are active, seldom otherwise. Without `gh`, a login
  or a GitHub remote there is nothing to see. `Topic::Ci` carries the repositories and which sessions work in them.
- Desktop: a chip of its own beside the git chip, with a hover card and a menu (open a run, tell this session); the git
  chip's hover card names the runs too.
- **News** (`ci::finished`) = a failure at once, or the end of the last active run. It notifies only for a push made from
  this machine (`CiRepo.pushed_here`, git's reflog), about the session that was working when the push showed.
- `NotifyConfig.github_runs` (default on) silences inbox, desktop pop-up and phone. On the phone it is opt-in: device
  feature `github_runs`, `PushPrefs.github_runs` absent = off (`docs/notes/mobile-pwa.md`).
- **Tell this session** (`Mutation::CiTell`): one waking ctl `deliver` when the runs of its branch end, whoever pushed.
  One-shot and in memory: a gateway or session restart forgets it. No agent tool was added.

### Restart all idle (Settings → Health)
- Restarts, one after another, the sessions Health marks for review (another control extension or host revision; the omp
  version does not count) that have live control and are not known to be working.
- `Mutation::RestartIdle` asks omp itself to end (`park_idle`), so omp's own check decides: working, a draft, a question,
  queued input, jobs, live subagents or an unsaved file keep it running, and the reason is listed under "Left alone". A
  session waiting for GitHub runs or opened by another agent is left alone too. No session-end notification.
- A session without a tab is attached, restarted and released again; no tab opens. Health is read again once the restarted
  sessions' control extensions answer (30 s at most). Sessions without live control keep their own "Restart…".

## Phone answers, lasting reviews, folded work, selections (user, 2026-12-22)

Gateway request level 2: `Topic::{Compared, Review}`, `Query::{History, ScopedDiff, ScopedPatch}`,
`Mutation::{ReviewEdit, ReviewSend}`, `ReviewReply::Saved`. Device features `push_answers`, `answer_only`,
`saved_review` (`docs/notes/mobile-pwa.md`).

### Quiet phone (`gateway/presence`, `gateway/engine/phone_push.rs`)
- `Presence` says Here, Away (since the last input or the lock) or Unknown. Only two facts are read: input still for 60 s, and
  the lock screen. Sources: `ext_idle_notifier_v1`, else GNOME's idle monitor, else the X server; `GetLastInputInfo` on
  Windows. It starts with the first phone that wants quiet.
- An event waits for a phone only while the state is Here **and** the computer can tell the user itself (desktop pop-ups work,
  or an OmpDeck window has the focus). Unknown never waits.
- When the user leaves, what waited goes out. News is dropped once it is 10 minutes old or was seen: the session was opened, or
  it was in view and the computer was still used. A question waits as long as it is asked.
- `PushPrefs.quiet` is per phone, absent = on. `false` gets every push at once.

### Answers on a notification
- `push/question.rs` states a pending dialog in at most 400 characters and 8 lines, and offers up to three answers:
  approvals (Allow, Deny), yes/no, and a single choice whose options all fit a button. Never a grant for the session or for good.
- **An answer that lets something happen is offered only when the notification shows all of what it is about.** Text that was
  cut, shortened by omp, or holds characters that do not print leaves only Deny or No. Do not relax this.
- Needs `PushPrefs.answers` (absent: follows `show_titles`, so off by default), Control permission, a phone app that announced the
  feature and live control with the dialog hook. Without one of these the push says what it said before.
- Each button carries a one-time 128-bit token bound to the device, session generation, exact dialog, omp process and conversation
  file. In memory, at most 256, for 12 h. A repeat gets the first result; an unknown token is `Expired`; a failed delivery
  leaves the button usable. Turning answers off ends its tokens.
- The answer travels on a connection of its own (`answer_only`): it neither replaces the app's connection nor can do anything but
  `answer_push` and `ping`.

### Lasting review comments (`deck_service::review::saved`, `gateway/engine/reviews.rs`)
- The gateway is the only writer of `<data>/omp-deck/reviews.json` (per repository root, at most 500 comments of 16 KiB). A change
  is published after it is on disk; a failed save fails the mutation. An unreadable file is put aside, never overwritten.
  Comments of a folder that is gone are kept for 90 days.
- A comment keeps its quote and three lines around it. While someone looks at the changes it follows its lines:
  the quote where the surroundings agree, else the gap between the surroundings. `Place` says `Exact`, `Edited` or `Gone`.
  Comments on deleted lines or on a commit never move. The user's text is never touched.
- `ReviewSend` builds the prompt at the lines as they are at that moment. Only `Delivery::Delivered` takes comments off the
  list. An agent's `ompdeck_request_review` answered with saved comments (`ReviewReply::Saved`) removes them too.
- The prompt's header says what was reviewed; an item names its commit, and says when its lines changed or are gone.

### Branch and commit scope (`deck_core::changes::scope`, `Topic::Compared`)
- **Branch** = everything since it left its base, uncommitted and untracked files included. Base: a linked worktree's recorded base,
  else the main checkout's branch; elsewhere the remote's default branch, else `main`/`master`/`trunk`/`develop`; on the
  default branch itself its upstream.
- **Commit** = one commit against its first parent, picked from the newest 100. Read-only: no staging, no discard.
- Uncommitted and branch reviews share their comments, a commit shows only its own. An agent's show or review request switches
  back to Uncommitted.

### Folded work (`live/work.rs`, `transcript/cards.rs` `Entry::part`; phone `transcript/work.ts`)
- Thoughts and tool calls up to the next words of the agent or the user are one run, folded once those words are there:
  `Worked for 39s · 12 steps · +40 −3 · 1 failed`. A run at the very end stays open, as does a lone thought.
- Always in sight: questions and their answers, results, embeds, pictures, errors, compaction and advisor notes.
- It never folds what the reader is looking at, and an opened or closed run stays as the reader left it. Find opens a run.
- `AppConfig.fold_work` (Appearance → Conversation, default on); the phone has its own switch.

### Selection to message (`omp-deck/src/quote.rs`, `selection_bar.rs`, `live/quote.rs`)
- Desktop only. A bar over a selection in the conversation or in the Changes diff offers Copy and **Add to message**
  (also Ctrl+Alt+Shift+L and the context menu).
- Whole lines go in: code under `path:lines` in a fence, changed lines as a patch with correct `@@` headers, prose as a
  Markdown quote. It is inserted at the caret of the active tab's composer and never sent.
- Into omp's own editor or a terminal it is a bracketed paste, refused where the program did not ask for one. The terminal
  view's own text selection has no path or lines and offers nothing.

## The agent's browser, live (user, 2026-12-23)
The desktop shows the page omp's browser tool has open and passes the user's input to it. Gate: `deck-service/tests/browser_live.rs`
(real omp, scripted model; Chromium, and WebKit when `PI_BROWSER_WEBKIT_PATH` names a host). Gateway request level 3:
`Topic::Browser`, `Request::Browser`, `Setting::BrowserView`. No device api: the phone does not show pages.

### Way to the page (`assets/ompdeck-browser.ts`, `deck_core::ctl::browser`)
- **Nothing sits between omp and its browser.** The control extension imports omp's own `tools/browser/tab-supervisor` and uses the
  connection omp has. omp keeps choosing, starting and updating the engine; `PI_BROWSER_WEBKIT_PATH` is never set.
- Optional: the hello lists the feature `browser` only when the running omp has what it needs. Without it the rest of
  live control works as before. Sessions started earlier need a restart.
- The open pages are in the control snapshot (`browserPages`: name, id, kind, address, title, subagent, `live`). An id names one
  opened page; one opened again under the same name has another. `live: false` = a page in the user's own browser
  (relay, connected, Tern): listed, never shown or driven.
- Pictures and input travel on two extra connections to the session's control endpoint, so neither delays the other or a command.
  Frames are a long poll (`after`, `shot`); a view ends 3 s after the last question, and nothing is pictured while nobody looks.
- Looking keeps a page from counting as idle. Input resumes a Chromium page omp froze between turns, and the view
  freezes it again when it ends.

### Gateway (`engine/browser.rs`)
- One watch per looked-at page, with a thread for pictures and one for input. Only a client subscribed to the page may act on it.
- Input is never journaled, repeated or sent again. `AppConfig.browser_view` (default on) off: no pages, no topic, no input.

### Engine facts (omp 19.8.10; each cost a bug)
- **WebKit has no push:** it is asked for a picture at most every 66 ms, down to twice a second on a still page. It draws nothing
  while a `confirm`/`prompt` is open, and the picture asked for arrives once it is answered.
- **WebKit questions are answered through omp** (`tab.dialog()`, then `tab.handleDialog()`). omp reads its events later than we do: a
  question it learns of only after the answer looks open to it, and it refuses every following call on the page.
- **Chromium drops changes** while three screencast frames are unacknowledged and never sends the last one later. A screenshot is
  taken once such a page rests.
- **Chromium opens no popups on a page that was frozen and resumed once**, and an open list is never in the pictures. OmpDeck draws the
  list of a focused `<select>` itself: opened by the user's own press on it, Space, F4 or Alt+Up/Down; a pick sets the option and
  sends `input` and `change`. Lists the page draws itself (`appearance: base-select`) are left to it.
- Chromium drops input sent before the page's first paint.
- A page that stopped at a question before anyone looked tells only omp's own session: it is read and answered through `runInTab`.
- What the page returns (selection, list) is read in an isolated world. A password field's selection is never copied.

### Desktop (`omp-deck/src/app/browser.rs`, `omp-deck-gpui/src/{browser,browser/keys,browser/page,side_pane}.rs`)
- Changes and the browser share one place beside the conversation (`SidePane`), one at a time, with one width.
- A click on the picture gives it the keyboard and reaches the page. Pointer moves are sent only then, so the agent's own hovering is
  left alone. The wheel works without it.
- The panel keeps Ctrl+C/X/V, Shift+Insert/Delete, Ctrl+L, Ctrl+R/F5 and Alt+Left/Right. Escape: address field → page; question →
  dismiss; page → the page; otherwise it closes the panel. Everything else goes to the page.
- Addresses: `http`, `https`, `file`, `about` only. New windows are offered (here, own browser, ignore), never opened unasked.
- Not covered: file choosers, date and color pickers (type the value), a page's own copy handlers, bare modifier presses, lists in
  frames of another origin.

## Project shell (user, 2026-12-23)
The user's own shells under the conversation, on the session host. Gates: `deck-core/tests/shells.rs` (real host: detach, reattach
with scrollback, background job, end, exit), the shell cases in `deck-service/tests/worktree.rs`, `deck_term::search` tests.

### Apart from omp sessions (`deck_core::shell`)
- **Own host namespace:** `sh-<24 hex of sha256(host namespace)>`. Everything that lists, stops, restarts or controls omp sessions
  enumerates the session namespace, so a shell can never appear in Running, the session manager, Health, agent tools or on the phone.
  Never list shells there, and never put an omp session here.
- The desktop attaches to a shell's daemon itself (`HostRemote::new_shell` / `running_shell`). The gateway has no topic, query or
  mutation for shells; it only looks at them when it removes a worktree and stores `Setting::ShellPanel` (request level 4).
- `running_shell` never starts anything: a shell that ended meanwhile is over, not replaced.
- The shell is `$SHELL` (else bash, `/bin/sh`), on Windows `pwsh`, `powershell`, `%COMSPEC%`. It gets the terminal identity and none of the
  variables OmpDeck gives its omp sessions, also when OmpDeck was started from inside one. AppImage variables are removed.
- A missing folder is an error, never another folder instead.

### Panel (`omp-deck/src/app/shell.rs`, `omp-deck-gpui/src/shell.rs`)
- It follows the active tab's folder, else the focused folder. **Switching tabs never starts a shell.** When the folder changes under the same
  tab after 5 s or more (the agent moved to a worktree), the shell on screen stays.
- Only the shown shell is attached. One out of sight for 60 s loses its view, never its process. A second window that shows it takes it over;
  the first says so and offers "Use it here".
- A shell that fails within 3 s of its start, or whose connection broke, stays on screen with its last output. Any other exit removes it, and
  the last one of a folder hides the panel. The panel comes back at launch only when the folder still has a running shell.
- "End" looks at what runs now and asks only then, or when the shell's host does not answer (nobody can tell).
- A shell asked for keeps its folder until it arrives (`ShellUi.starting`): it becomes that folder's shell, never the one on screen of a
  folder the user went to meanwhile, and takes the keyboard only when it is asked for, not when it arrives.
- **What a shell runs** (Linux, `platform::jobs`): the processes of its terminal session outside its own process group, those in it whose
  output is the terminal (`set +m`; a prompt's helper never writes there), what those started in sessions of their own, and the shell itself once
  it became another program (`exec`). Named after the oldest one that is not the shell's copy of itself. Elsewhere only the host's facts count.
- **Ending it** hangs up on every process of that session, again after two seconds by force: `dash` does not pass a hang-up on to its
  jobs, and a job may ignore one. The session is known by its number **and** the shell's start time, and signals go through pidfds, so
  they cannot reach a process that got a freed number. What made a session of its own (`setsid`) goes on.
- **A silent host is unknown, never idle and never gone.** `Namespace::infos` drops only daemons that are not running any more.
- View ids have the top bit set (`is_shell_view`), so they never meet a tab's uid.
- Keys without a chord and Alt+P go to the shell; the window's own shortcuts stay with the window. A terminal's line feed (Ctrl+J) is
  not Ctrl+Shift+J.
- The height (`AppConfig.shell_panel`, a share of the window) leaves the conversation 430 px, at least 130 px for the panel.

### Search (`deck_term::search`)
- Plain text in any letter case, across wrapped lines and wide characters. The current match is the terminal's selection, so Copy copies it.
- It covers the 10 000 lines a view keeps; the daemon keeps 50 000. A recount runs at most once a second (135 ms for a full
  scrollback in a debug build).

### Worktrees
- Removal is refused while a shell started in the worktree is busy, one from elsewhere runs something in it (any process of it, also in the
  background or behind another one), or a shell does not answer within 5 s. The second is Linux only: Windows does not tell another process's
  folder. Idle shells of the worktree end with it, after its sessions moved.

## Recorded changes, reviewed files, timeline, quota forecast, waiting sessions (user, 2026-12-23)
Gates: `omp-deck` lib `recorded`, `changes`, `dashboard`, `needs_you`; `deck-core` lib `changes::ids`, `usage::forecast`,
`agents::timeline`, test `agents`; `deck-service` lib `saved`, `waits`, tests `review`, `device_review`, `remote_device_s4`;
`deck-remote` `wire_freeze` (`api-review-marks.json`); `pwa` `bun e2e/run.ts --review`.

### Recorded changes (`omp-deck/src/recorded.rs`, `omp-deck-gpui/src/changes/recorded.rs`)
- "Review changes" on a "Worked for" line shows what the tools of that stretch recorded, in the conversation and in a
  subagent's transcript. It never reads the checkout; "Git changes" is the way to today's state. Keep the two apart.
- What a record leaves out is said (`Gap`), never guessed: a patch without its start, a cut argument, a whole file written over
  an unknown one, changes made by a subagent.
- A failed edit can have changed something: per file with several of them (`perFileResults`), in part with one (`rejected`). What went through
  is shown, a file that failed is not. A patch's own header lines (`---`, `+++`, `diff --git`) are not changes.
- Built when it is opened, one at a time, dropped when it is closed. Only the paths per editing step are kept (the count on
  the line). No second copy of patches.
- It shares the side place with Changes and the browser. Changes keeps its file and scroll place behind it.
- Selected lines go into the draft, never to omp by themselves.

### Reviewed files (`deck_service::review::saved::marks`, `deck_core::changes::ids`)
- A mark belongs to (comparison, path, change id). The id is made of the modes and blob ids of both sides, so staging a whole file
  keeps the mark and any other change voids it. It never depends on file times.
- A voided mark stays listed as "changed since", so the user sees which file to look at again. At most 5000 marks per
  repository, the oldest go first. They live in `reviews.json` beside the comments and touch neither comments nor staging.
- Whoever marks a file sends the id that was on screen (`seen`). The gateway refuses the mark when the file is another change by
  now. A file whose id cannot be told (more than 1 GiB, or an untracked folder of more than 2000 files) cannot be marked.
- A symlink's id is the one git gives it once it is staged. A content is taken from the cache only when it was read two seconds or more
  after the file's last change: a rewrite of the same size and time is not taken for the old content.
- Marks and taking them back end per repository in the order they were made.
- The listing never waits for marks: it is published first, the marked files are read by a worker afterwards. Clients show marks
  without a listing never, and a listing without its marks for that moment.
- Topic and mutation raise the request level to 5. A desktop asks for marks and shows boxes, keys and "Next" only once its gateway
  said that it is on that level (`ViewState.can_mark`): an older one hangs up on them.
- Keys in Changes: `R` marks and goes on, `N` goes on, `Shift+R` takes the mark back. **`R` and the button mark only a change that is on
  screen**, never one that loads, failed or cannot be told apart. The next file follows once the gateway saved the mark, and only if the user is
  still there. A held key marks one file (GPUI on X11 does not tell a repeat, hence `ReviewPanel.r_down`). The boxes in the list mark
  without a diff.
- **A section's buttons act on all of it or are not there**: with reviewed files hidden, or a search, the list does not show what they
  would reach. The count then reads "2 of 6".

### Timeline (`deck_core::agents::timeline`, `omp-deck/src/dashboard/timeline.rs`, `omp-deck-gpui/src/fleet/timeline.rs`)
- The source is omp's transcripts only: `tool_execution_start` and `toolResult` for calls, the launching call and `job_result`, a `wait`
  result or `async-result` for jobs. Never enable the TSP `tray` for it: that replaces omp's HUD.
- A time the file lacks is filled in from its neighbours, marked (`start_known` / `end_known`) and drawn dashed with "≈". Work of a
  process that is gone never counts as running.
- A subagent has a track of its own and is never also a job of its parent. A lane without a step in the shown stretch is left out.
- omp gives a job's id to another job after a restart (19 of 2500 transcripts): a job is known by its id and the call that started it, and a
  result belongs to the last job of that id.
- Another session is another watcher: steps, choice, counts and "earlier" of the one before are gone at once, also when both
  have an agent of the same name.
- The watcher runs only while the tab is shown (`agents::follow`, shared with Activity). It reads the last 4 MiB of a transcript and
  keeps 1000 steps and 400 jobs per track. Dropping it returns at once, also during a long read.
- A step opens where it was made: in the agent's transcript, or for the main session in the conversation (`Conversation::show_call`).
  A tool card carries its call id as `key`; grouped reads carry only the time their first read returned (`at`). See `tsp.md`.
- Activity finds a failed call the same way (`tail::result_end`): by the flag of the result itself, not one inside its details.

### Quota forecast (`deck_core::usage::forecast`)
- One reading gives the average since the window began and nothing else, so only a window of a fixed length with a real reset has a
  forecast. Rolling limits, calendar months, unused and exhausted limits have none.
- No estimate in the first 5 % of a window, nor from a reading older than an hour or a fifth of the window. Within 5 points
  of an even spread is "on pace". Only "ahead" has a time at which it runs out.
- Per account and limit, never summed over accounts. It never changes an account or a preference.

### Waiting sessions
- The gateway knows since when a session waits (`engine/waits.rs`), per dialog of omp, so every client shows the same age. An age
  under a minute is not shown. For a session joined later, a wait older than the gateway has no exact start.
- Ctrl+Shift+N goes to the next waiting session, longest first, and wraps. It moves only on the user's key, keeps the draft
  and a half-typed answer, and says so when nobody waits.
- An agent is "waiting" when all its open calls are waits, or its turn is over while agents it started still run. "Failed" is
  the agent's own end, not a failed step.

### Keyboard after an overlay
- An overlay (palette, picker, confirmation, …) over the dashboard, an agent's transcript or an expanded side page hands the
  keyboard back to that page (`was_covered` in `chrome.rs`); the composer is not on screen there.

## Headless runs on a session whose model is gone (2026-12-23)
- omp ≥ 18.6.3 opens no session without a UI when it cannot restore the session's saved model (provider logged out or in
  `disabledProviders`, model removed, model of an extension that is not loaded): exit 1 at start-up with
  `SessionModelRestoreError: Could not restore model <selector>`, before any request is handled.
- `Omp::fork_at` and `Omp::relocate_session` then run once more with `-e ompdeck-nomodel.ts --model ompdeck-placeholder/none`.
  Neither asks a model anything. omp (≥ 18.18.5) writes no `model_change` for an explicit `--model provider/id`, so the session and
  its fork keep the saved model. Never name a role alias there: that one is recorded.
- Only after that refusal, never by default: every other session keeps opening with its own model.
- `copy_session` needs none of it: omp writes the copy before it refuses, and a second run would make a second copy.
- `omp::failure` reads named error classes (`<Class>Error: …`) out of a crash dump, not only `error:` / `Error:`.

## Line staging, files, plan comments, going back, failed runs, session links, picture editor (user, 2026-12-23)
Tier 2 of the comparison with Tern. Gates: `deck-core` lib `changes::partial`, `source`, `ci`, `links`, `selfupdate`, test
`plan_comments_live` (real omp); `deck-service` lib `phone_work`, tests `session_link`, `gateway_app_update`, `worktree`,
`remote_device_s4`; `deck-remote` `wire_freeze` (`api-ongoing.json`); `omp-deck` lib `files`, `ci`, `changes`; `omp-deck-gpui`
`--bin omp-deck` (`files`, `plan`, `markup`, `links`, `questions`, `split`); Android `testDebugUnitTest`.
All gateway additions raise the request level to **6** (`OpenSessionLink`, `MoveLines`, `Commit`, `AppRollback`).

### Hunks, lines, commit (`deck_core::changes::partial`, `omp-deck-gpui/src/changes/commit.rs`)
- A pick is old and new line numbers of the diff that was on screen, sent with that diff's fingerprint. The gateway reads the diff again
  and refuses a pick made in another one. Never send patch text from a client.
- Only the index changes (`git apply --cached`), never the file. A file without lines to choose from (binary, mode only, rename
  only, conflict) says so and keeps its whole-file buttons.
- A commit sends back the listing's digest of the index: what is committed is what the form showed, or nothing. Hooks and signing run as
  the user set them. A failure keeps the message and shows what git or the hook said. No amend, no "commit all", no push.
- `git commit` runs on a private copy of that index (`GIT_INDEX_FILE`), so what an agent or a shell stages meanwhile stays staged and is not in
  the commit. What a hook stages is in the commit and is staged in the user's index too, except where that says something else by now.
  `GIT_EDITOR` checks that commit, branch and merge state are still those the form showed. Left over: a switch to another branch at the same
  commit while a signature is made puts the commit on that branch; that is git's own behaviour.
- Reading an untracked file never follows a link, waits on a pipe or reads past the limit. A fingerprint is taken from the bytes, so two
  files that are no valid UTF-8 never look the same.
- Desktop only.

### Files panel (`deck_core::source`, `app/files.rs`, `omp-deck-gpui/src/files/`)
- Read only, in the window's own process through `gw.native`; the gateway and the phone have no part in it. Names and text come from what
  git tracks or would track, outside a repository from the folder without hidden and build folders. Nothing a repository's config names is run
  (no textconv, external diff or fsmonitor).
- Limits: 8 MiB per file, 100 000 files, 2000 lines with hits. A cut search says so.
- A search belongs to the folder and the words it was asked for. Typing on, another folder or closing the panel calls it off, also inside a
  file; its results are never shown for anything else.
- The open file is read again unless its `FileStamp` (`deck_core::source::stamp`: identity, size, change time) is the same **and** older than
  two seconds. Size and modification time alone are not enough: both survive a rewrite.
- Lines are drawn from the file's text and never copied for all of it. Beyond about 800 000 lines the list scrolls in steps of several lines.
- It takes the shared side place, follows the active tab's folder unless pinned, and returns to a file at the first line that was visible.
- **Ctrl+Shift+F belongs to the shell while the keyboard is in it**, else to this panel. Ctrl+F and Escape reach the project
  shell through `controls.rs` `explorer_key`.
- A link in an answer is a file when it is `file:///…` or has no scheme (`docs/guide.md`, `src/app.rs#L12`). It resolves against the active
  tab's folder; a missing file is said. `//host`, `\\host`, `#x`, `?x` and other schemes never become files. Inline code is not
  a link.

### Plan comments (`omp-deck-gpui/src/omp_screen/plan.rs`)
- omp owns the comments: it is told the passage by the plan's own Markdown (`quote`) and place (`at`, UTF-16 units). A passage that is not
  where it was, or that occurs more than once, is refused and what the user wrote stays in the form. Never send a guessed quote.
- A saved comment is recognized by its id: it was not there when it was sent, stands at the same place (unless the plan changed) and says the same.
  Another comment with the same words closes nothing. Words typed while the form waits become a change of the comment that arrived.
- When the plan loses the passage a form is about, the form stays with its words, says so, and offers to copy them or to put the comment on the
  text that is selected now. When the comment being changed is gone, saving adds it again (omp ignores a change of a comment it does not have).
- After eight seconds without an answer the form can be saved again. If omp was only slow there are two comments then; both can be removed.
- Only dragging selects; a double click opens the section's editor as before. While a comment is unsaved, Refine, Approve, the options, close and
  Edit wait and say why.
- omp hides the outline once a plan has comments, and starts with the keyboard on the actions. Both are omp's.
- The Decision center opens by itself for the active tab only when it can answer: a plan review or a live search is
  answered where it is shown.

### Going back (`deck_core::selfupdate::previous`, `gateway::go_back`)
- An update keeps the files it replaces with their hashes, one release per installation, below `<local data>/omp-deck/previous/<id>`.
  They wait in `pending.json` until a newer release is in place: an update that fails, is declined or stops halfway leaves the way back as it was.
- **The kept release judges itself**: its gateway is run with `check --json` against today's files. A release without that command (0.42.0
  and older) is not kept. A damaged copy or a refusal changes nothing.
  A file of a newer format that cannot be read is named and blocks the way back. A session host that does not answer in two seconds also does.
- It is admitted once no work of the gateway is unfinished; running sessions go on. From then on the gateway starts nothing new
  (`Refusal::Maintenance`; windows wait and connect again once it is lifted), and the kept release is asked once more after the download.
- The replacement is all or nothing and uses the update's own barrier (drain, replace, hand over). Afterwards the kept copy is gone and the release
  that was left is `skipped_app_version` until the user checks for updates.
- `omp-deck-gateway rollback` does the same without a window. A package install keeps the package when it is known, else fetches it, and can end in a
  command for the user, which is not shown as a failure. `apt-get` and `rpm` refuse an older package unless told (`--allow-downgrades`,
  `--oldpackage`). The package stays in `package/` so the command works; it then replaces the files under a running gateway, which its supervisor
  notices.
- What only the newer release knows in `state.json` is lost once the older one saves. The confirmation says so.

### Failed runs (`deck_core::ci::failures`)
- Read with the user's `gh` when the user asks, in the window's process: at most 6 failed jobs, for each the names of its failed steps and
  the last 80 lines (8 KiB) up to the last error. Colours and GitHub's own markers are removed.
- A log that is missing says why: GitHub has none (404 and 410 only), it has no line of the failed step, or it could not be read and `gh`'s own
  words. Never call a login, network or rate limit problem "expired".
- It goes to the clipboard or into the draft, never to omp by itself. In the draft each log stands in a fenced block under the job's name.
- The draft is the one of the tab the run was opened from. It is refused when that tab shows another folder by now; a new conversation in the
  same folder is fine, since the text only lands in a draft the user sees.

### Session links (`deck_core::links`)
- `omp-deck://session/<id>` carries an id and nothing else. It can show a session that is already here, never start, prompt or create one.
- The link's process asks as `Role::Cli` and ends; the gateway gives it to the open window or starts one. The handler is registered for
  the user when a link is copied, never at start. **Tests never register in the real home** (`xdg-mime` writes there).
- With several windows it goes to the one that has the session in a tab, else the one in front, else the newest. "Open on desktop" from the phone
  does the same. A window opened for one folder still lists every project's sessions, so it can show any of them.
- The id is the one in the session file; the file's name counts only for a session the list does not know. A link of an empty or deleted session,
  or from another computer, says so.
- A window started for a notification or link takes its ticket itself (`AppInit.notified`). Before, a click with no window open did nothing.

### Pane zoom and answers
- Zoom is a view of the layout, not a layout: it is not persisted. Focusing another pane's tab shows that one; an empty pane or any change of
  the layout ends it, also when a hidden pane closes.
- The answer keys only scroll: to the start of each turn's answer (the last stretch of the agent's own words in it), never opening a fold. A
  subagent's `yield` is its answer. A reply that was cut off counts; a turn stopped without a word has none.

### Picture editor (`composer/{attachment,markup}.rs`)
- The attached file is never written. The export is made from the pixels that were on screen, and until it exists the message cannot be sent.
- **A redaction replaces pixels** with one opaque colour in the file that is sent: no blur, layer, transparency or metadata. Editing an edited
  picture edits the exported file.
- What is on screen is what is written: a mark that is still being drawn when Ctrl+Enter is pressed is part of it.
- A saved draft leaves out a picture with marks that are in no file yet. After a restart or crash it is missing and named, never back as the
  original. When the export fails (disk full, storage limit, too large) the editor stays open with its marks.

### Ongoing notification (Android)
- See `docs/android.md` and `docs/notes/mobile-pwa.md` "Ongoing work notification".

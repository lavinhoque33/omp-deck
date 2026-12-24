//! Native workspace shell. All views share one gateway client and one set of tabs.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod advanced;
mod backups;
mod browser;
mod changes;
mod choices;
mod chrome;
mod commands;
mod composer;
mod context_menu;
mod controls;
mod destination;
mod extensions;
mod feedback;
mod files;
mod fleet;
mod frame;
mod hold;
mod image_viewer;
mod inspector;
mod inventory;
mod links;
mod live;
mod omp_screen;
mod phone;
mod preferences;
mod preview;
mod projects;
mod questions;
mod scrollbar;
mod search;
mod selection_bar;
mod shell;
mod side_pane;
mod sidebar;
mod split;
mod terminal;
mod trails;
mod transcript;
mod updates;
mod usage;
mod welcome;
mod workspace;

use composer::Composer;
use deck_core::{
    agents::{TranscriptWatcher, TranscriptWindow},
    sessions::{SessionEntry, SessionsRoot},
};
use desktop::{Desktop, NativeAction, NativeTab};
use gpui::{prelude::*, *};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Instant,
};

const PAGE: usize = 64;
struct Reader {
    watch: TranscriptWatcher,
    snapshot: TranscriptWindow,
    list: ListState,
    expanded: HashSet<u64>,
    rich: transcript::WorkspaceRich,
    project_root: Option<std::path::PathBuf>,
}

struct Deck {
    sessions: projects::Projects,
    wake: async_channel::Sender<()>,
    desktop: Desktop,
    tabs: Vec<NativeTab>,
    drafts: HashMap<u64, Entity<Composer>>,
    hold: Option<hold::Hold>,
    detached_drafts: HashMap<composer::DraftKey, Entity<Composer>>,
    inserting: HashSet<u64>,
    live: live::Conversation,
    panes: split::Panes,
    terminal: terminal::TerminalPane,
    fleet: fleet::Fleet,
    action_field: Option<Entity<Composer>>,
    was_modal: bool,
    was_covered: bool,
    workspace_focus: FocusHandle,
    backups: backups::State,
    extensions: extensions::State,
    updates: Option<updates::Center>,
    phone: phone::Phone,
    advanced: advanced::Advanced,
    commands: Option<commands::Commands>,
    preferences: Option<preferences::Preferences>,
    menu: Option<context_menu::Menu>,
    title_press: Option<Point<Pixels>>,
    frame_override: bool,
    questions: questions::Inbox,
    choices: choices::QuickReplies,
    inventory: inventory::Inventory,
    trails: trails::Trails,
    review: changes::ReviewPanel,
    browser: browser::BrowserPane,
    files: files::FilesPane,
    /// Where `review`, `browser` or `files` is shown.
    side: side_pane::SidePane,
    shell: shell::ShellPane,
    selection_bars: selection_bar::Areas,
    destination: destination::Inputs,
    usage: usage::UsageUi,
    tools: Option<context_menu::Popup>,
    activity_fold: Option<u64>,
    picker: Option<controls::Picker>,
    closing: bool,
    geometry_changed: bool,
    restoring_maximized: bool,
    request_focus: bool,
    awaiting_open: Option<std::path::PathBuf>,
    timer: Option<(Instant, Task<()>)>,
    deadline: Arc<Mutex<Option<Instant>>>,
    caption: String,
    active: Option<usize>,
    nav: sidebar::Navigation,
    reader: Option<Reader>,
    history_visible: bool,
    raw_fallback: bool,
    inspector: Option<bool>,
    insights: controls::Insights,
    sidebar: bool,
    agent_list: inspector::AgentList,
}

fn wake(tx: &async_channel::Sender<()>) -> impl Fn() + Send + 'static {
    let tx = tx.clone();
    move || {
        let _ = tx.try_send(());
    }
}

impl Deck {
    fn new(init: desktop::AppInit, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let root = SessionsRoot::at(init.profile.sessions_root.clone());
        let restoring_maximized = init.cfg.window.is_some_and(|g| g.maximized);
        let frame_override = frame::frame_override(window, init.cfg.native_decorations);
        // One pending wake is enough: each watcher publishes its latest snapshot.
        let (tx, rx) = async_channel::bounded(1);
        cx.spawn_in(window, async move |this, cx| {
            while rx.recv().await.is_ok() {
                if cx
                    .update(|window, cx| {
                        this.update(cx, |deck, cx| {
                            deck.refresh(window, cx);
                            if !window.visibility().is_visible() {
                                deck.tick(window, cx);
                            }
                        })
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let deadline = Arc::new(Mutex::new(None));
        let pending = deadline.clone();
        let repaint = tx.clone();
        let mut desktop = Desktop::new(init, move |delay| {
            if delay.is_zero() {
                let _ = repaint.try_send(());
            } else if let Some(at) = Instant::now().checked_add(delay) {
                let mut next = pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if next.is_none_or(|old| at < old) {
                    *next = Some(at);
                    let _ = repaint.try_send(());
                }
            }
        });
        #[cfg(target_os = "linux")]
        desktop.attach_window(window);
        cx.observe_window_visibility(window, |d, v, w, cx| {
            if v == WindowVisibility::Hidden {
                d.tick(w, cx);
            }
            cx.notify();
        })
        .detach();
        cx.observe_window_activation(window, |deck, w, cx| {
            if !w.is_window_active() {
                deck.review.r_down = false;
                deck.end_hold(w, cx);
            }
            cx.notify();
        })
        .detach();
        // A configure event can precede the window manager's maximized-state
        // notification. Sample them together on the next draw, not mid-transition.
        cx.observe_window_bounds(window, |deck, _, cx| {
            deck.geometry_changed = true;
            cx.notify();
        })
        .detach();
        let weak = cx.weak_entity();
        links::attach(weak.clone(), cx);
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |deck, cx| deck.request_close(cx)).is_err()
        });
        cx.on_release(|deck, _| {
            if let Some(hold) = deck.hold.take()
                && hold.started
            {
                deck.stop_voice(&hold);
            }
            deck.desktop.shutdown();
        })
        .detach();
        Self {
            desktop,
            drafts: HashMap::new(),
            hold: None,
            detached_drafts: HashMap::new(),
            inserting: HashSet::new(),
            live: live::Conversation::default(),
            panes: Default::default(),
            terminal: Default::default(),
            fleet: Default::default(),
            action_field: None,
            was_modal: false,
            was_covered: false,
            workspace_focus: cx.focus_handle(),
            backups: Default::default(),
            extensions: Default::default(),
            updates: None,
            phone: Default::default(),
            advanced: Default::default(),
            preferences: None,
            commands: None,
            menu: None,
            title_press: None,
            frame_override,
            questions: Default::default(),
            choices: Default::default(),
            inventory: Default::default(),
            trails: Default::default(),
            review: Default::default(),
            browser: Default::default(),
            files: Default::default(),
            side: Default::default(),
            shell: shell::ShellPane::new(cx.focus_handle()),
            selection_bars: Default::default(),
            destination: Default::default(),
            usage: Default::default(),
            tools: None,
            activity_fold: None,
            picker: None,
            closing: false,
            geometry_changed: true,
            restoring_maximized,
            request_focus: false,
            awaiting_open: None,
            timer: None,
            deadline,
            sessions: projects::Projects::spawn(root, wake(&tx)),
            wake: tx,
            tabs: vec![],
            caption: String::new(),
            active: None,
            nav: sidebar::Navigation::new(cx),
            reader: None,
            history_visible: false,
            raw_fallback: false,
            inspector: None,
            insights: Default::default(),
            sidebar: true,
            agent_list: Default::default(),
        }
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = *self
            .deadline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(at) = at
            && self.timer.as_ref().is_none_or(|(due, _)| *due != at)
        {
            self.timer = Some((
                at,
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor()
                        .timer(at.saturating_duration_since(Instant::now()))
                        .await;
                    let _ = cx.update(|window, cx| {
                        this.update(cx, |deck, cx| {
                            let mut next = deck
                                .deadline
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if *next == Some(at) {
                                *next = None;
                                drop(next);
                                if !window.visibility().is_visible() {
                                    deck.tick(window, cx);
                                }
                                cx.notify();
                            }
                        })
                    });
                }),
            ));
        }
        if let Some(groups) = self.sessions.latest()
            && !Arc::ptr_eq(&self.nav.groups, &groups)
        {
            self.nav.set_groups(groups);
            if let Some(path) = self.awaiting_open.as_ref()
                && self.nav.lookup(path).is_some()
            {
                self.nav.follow(path, cx);
                self.awaiting_open = None;
            }
        }
        if let Some(reader) = &mut self.reader {
            reader.refresh();
        }
        cx.notify();
    }

    fn open(&mut self, entry: &SessionEntry, cx: &mut Context<Self>) {
        self.desktop.open(entry);
        self.shell.expanded = false;
        self.nav.follow(&entry.path, cx);
        self.request_focus = true;
        cx.notify();
    }

    fn select(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        if let Some(tab) = index.and_then(|i| self.tabs.get(i)) {
            self.desktop.activate(tab.uid);
            self.shell.expanded = false;
            // A switch follows the new path once in sync_workspace.
            if self.active == index
                && let Some(path) = &tab.path
                && self
                    .nav
                    .lookup(path)
                    .is_some_and(|(owner, _)| self.desktop.in_scope(&self.nav.groups[owner].path))
            {
                self.nav.follow(path, cx);
            }
            self.request_focus = true;
            cx.notify();
        }
    }

    fn preview_root(&self, session: &std::path::Path) -> Option<&std::path::Path> {
        self.tabs
            .iter()
            .find(|tab| tab.path.as_deref() == Some(session))
            .map(|tab| tab.cwd.as_path())
            .or_else(|| {
                self.nav
                    .lookup(session)
                    .map(|(_, entry)| entry.session.cwd.as_path())
            })
            .filter(|root| root.is_absolute() && root.parent().is_some())
    }

    fn read_path(&mut self, path: Option<std::path::PathBuf>, cx: &mut Context<Self>) {
        if let Some(old) = self.reader.take() {
            // TranscriptWatcher joins its indexer on drop. Never wait for it on the UI thread.
            cx.background_executor()
                .spawn(async move {
                    drop(old.watch);
                })
                .detach();
        }
        if let Some(path) = path {
            let project_root = self.preview_root(&path).map(std::path::Path::to_path_buf);
            let watch = TranscriptWatcher::spawn_window(path, None, PAGE, wake(&self.wake));
            let snapshot = watch.window();
            let list = ListState::new(snapshot.items.len(), ListAlignment::Bottom, px(250.));
            list.set_follow_mode(FollowMode::Tail);
            self.reader = Some(Reader {
                watch,
                snapshot,
                list,
                expanded: HashSet::new(),
                rich: transcript::WorkspaceRich::default(),
                project_root,
            });
        }
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use desktop::WindowEffect as E;
        let mut close = std::mem::take(&mut self.closing);
        let mut needs_you = false;
        let mut answer = None;
        let hidden = !window.visibility().is_visible();
        if self
            .hold
            .as_ref()
            .is_some_and(|h| hidden || close || self.desktop.active() != Some(h.uid))
        {
            self.end_hold(window, cx);
        }
        // A minimized X11 window reports is_maximized() == false. Never let an
        // off-screen update replace its last visible geometry with that value.
        if !hidden && self.geometry_changed {
            self.geometry_changed = false;
            self.save_geometry(window);
        }
        self.desktop.tick(
            window.is_window_active() && !hidden,
            close,
            |effect| match effect {
                E::Title(title) => window.set_window_title(&title),
                E::Restore => {
                    cx.activate(true);
                    window.activate_window();
                }
                E::Attention => window.request_attention(),
                E::NeedsYou => needs_you = true,
                E::Answer(up) => answer = Some(up),
                E::Focus => window.activate_window(),
                E::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                E::Close(want) => close = want,
            },
        );
        if needs_you {
            self.command(desktop::NativeAction::NeedsYou, cx);
        }
        if let Some(up) = answer {
            self.step_answer(up, window, cx);
        }
        if let Some(uid) = self.active.and_then(|i| self.tabs.get(i)).map(|t| t.uid)
            && (hidden || self.desktop.active() != Some(uid))
        {
            self.terminal.blur(uid, &mut self.desktop, window);
        }
        if hidden {
            self.sweep_readers(true);
        }
        self.terminal.sweep(&mut self.desktop, window, hidden);
        // The host can dismiss the reader even while the window is hidden.
        if !self.desktop.detail_open() {
            self.release_detail(cx);
        }
        if !self.desktop.trails_open() {
            self.release_trails(cx);
        }
        if close {
            if !hidden {
                self.save_geometry(window);
            }
            // GPUI still looks up this window to schedule presentation after render.
            let flush = Composer::flush_drafts(cx);
            cx.spawn_in(window, async move |_, cx| {
                flush.await;
                let _ = cx.update(|window, _| window.remove_window());
            })
            .detach();
        }
    }
    fn save_geometry(&mut self, window: &Window) {
        if window.is_fullscreen() {
            return;
        }
        let bounds = match window.window_bounds() {
            WindowBounds::Windowed(bounds) | WindowBounds::Maximized(bounds) => bounds,
            WindowBounds::Fullscreen(_) => return,
        };
        let maximized = window.is_maximized();
        // Ignore initial normal bounds until the WM acknowledges maximization.
        // After that, a normal window is an intentional Restore.
        if self.restoring_maximized && !maximized {
            return;
        }
        self.restoring_maximized = false;
        let previous = self.desktop.preferences().window;
        let geometry = if let Some(normal) = previous.filter(|_| maximized) {
            deck_core::config::WindowGeometry {
                maximized,
                ..normal
            }
        } else {
            deck_core::config::WindowGeometry {
                width: bounds.size.width.into(),
                height: bounds.size.height.into(),
                // X11 offsets are relative to the reparenting window manager's frame.
                x: cfg!(windows).then(|| bounds.origin.x.into()),
                y: cfg!(windows).then(|| bounds.origin.y.into()),
                maximized,
            }
        };
        self.desktop.geometry(geometry);
    }

    fn request_close(&mut self, cx: &mut Context<Self>) {
        self.closing = true;
        cx.notify();
    }

    fn close(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(i) {
            self.desktop.close(tab.uid);
            cx.notify();
        }
    }
}

fn main() {
    if let Err(error) = run() {
        desktop::report_fatal(&error);
        std::process::exit(1);
    }
}

fn desktop_fonts() -> Vec<Cow<'static, [u8]>> {
    // Keep the blank, positive-width U+0020 added to lucide-static when updating it.
    // GPUI 0.3 computes a DirectWrite tab stop even for a single icon with no tabs.
    let icons = include_bytes!("../../omp-deck/assets/fonts/lucide.ttf").as_slice();
    desktop::bundled_fonts()
        .chain([icons])
        .map(Cow::Borrowed)
        .collect()
}

fn run() -> anyhow::Result<()> {
    deck_host::configure_allocator();
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some(deck_service::gateway::GATEWAY_FLAG) {
        std::process::exit(deck_service::gateway::cli::main(args));
    }
    let Some(init) = desktop::startup()? else {
        return Ok(());
    };
    #[cfg(target_os = "linux")]
    let platform = gpui_platform_linux::current_platform(false);
    #[cfg(windows)]
    let platform = match gpui_platform_windows::WindowsPlatform::new(false) {
        Ok(platform) => std::rc::Rc::new(platform),
        Err(error) => anyhow::bail!("GPUI platform initialization failed: {error:#}"),
    };
    let failure = std::rc::Rc::new(std::cell::Cell::new(None));
    let window_error = failure.clone();
    Application::with_platform(platform).run(move |cx| {
        search::Search::bind(cx);
        Composer::bind(cx);
        if let Err(e) = cx.text_system().add_fonts(desktop_fonts()) {
            eprintln!("Bundled fonts: {e}");
        }
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let geometry = init.cfg.window.as_ref();
        let dimensions = geometry.map_or(size(px(1340.), px(850.)), |g| {
            size(px(g.width.max(720.)), px(g.height.max(485.)))
        });
        let bounds = match geometry.and_then(|g| g.x.zip(g.y)) {
            Some((x, y)) if x.is_finite() && y.is_finite() => {
                Bounds::new(point(px(x), px(y)), dimensions)
            }
            _ => Bounds::centered(None, dimensions, cx),
        };
        // GPUI 0.3 calls zoom before map_window. X11 sends a toggle to a WM
        // that may not manage the window yet. Send it exactly once, after map.
        let maximize = geometry.is_some_and(|w| w.maximized);
        let maximize_after_map = maximize && cx.compositor_name() == "X11";
        let bounds = if maximize && !maximize_after_map {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        };
        let open = cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                titlebar: Some(TitlebarOptions {
                    appears_transparent: !init.cfg.native_decorations,
                    ..Default::default()
                }),
                window_decorations: Some(if init.cfg.native_decorations {
                    WindowDecorations::Server
                } else {
                    WindowDecorations::Client
                }),
                app_id: Some("omp-deck".into()),
                window_min_size: Some(size(px(720.), px(485.))),
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title("OmpDeck");
                let deck = cx.new(|cx| Deck::new(init, window, cx));
                if maximize {
                    let weak = deck.downgrade();
                    window.on_next_frame(move |window, _| {
                        if maximize_after_map && !window.is_maximized() && !window.is_fullscreen() {
                            window.zoom_window();
                        }
                        // Resume tracking even if the WM declines the request or
                        // coalesces it with an immediate user Restore.
                        window.on_next_frame(move |_, cx| {
                            let _ = weak.update(cx, |deck, cx| {
                                deck.restoring_maximized = false;
                                deck.geometry_changed = true;
                                cx.notify();
                            });
                        });
                    });
                }
                deck
            },
        );
        cx.spawn(async move |cx| {
            if let Err(error) = open.await {
                // Window creation failed before Deck::new could start a gateway client.
                window_error.set(Some(error));
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.activate(true);
    });
    if let Some(error) = failure.take() {
        anyhow::bail!("GPUI could not open a window: {error:#}");
    }
    desktop::finish();
    Ok(())
}

#[cfg(test)]
mod font_tests {
    use gpui::{FontRun, font, px};

    #[test]
    fn window_controls_and_toolbar_icons_shape_as_standalone_lines() -> anyhow::Result<()> {
        #[cfg(target_os = "linux")]
        let platform = gpui_platform_linux::current_platform(true);
        // Windows' headless platform uses NoopTextSystem, not DirectWrite.
        #[cfg(windows)]
        use gpui::Platform;
        #[cfg(windows)]
        let platform = gpui_platform_windows::WindowsPlatform::new(false)?;
        let text = platform.text_system();
        text.add_fonts(super::desktop_fonts())?;
        let font_id = text.font_id(&font("lucide"))?;
        let space = text
            .glyph_for_char(font_id, ' ')
            .expect("missing Lucide space");
        assert_ne!(space.0, 0, "space must not resolve to .notdef");
        assert!(text.advance(font_id, space)?.width > 0.);

        // Each control starts its own run. A text prefix would mask a broken icon font.
        for ch in [
            '\u{e11c}', '\u{e167}', '\u{e09e}', '\u{e1b2}', '\u{e059}', '\u{e154}', '\u{e151}',
            '\u{e13d}', '\u{e3dd}', // Lucide's existing "space" icon is not U+0020.
        ] {
            let glyph = text.glyph_for_char(font_id, ch).expect("missing icon");
            assert_ne!(glyph.0, 0, "{ch:?}");
            assert_ne!(glyph, space, "blank icon for {ch:?}");
            let run = FontRun {
                font_id,
                len: ch.len_utf8(),
            };
            let line = text.layout_line(ch.encode_utf8(&mut [0; 4]), px(13.5), &[run]);
            assert!(line.width > px(0.), "empty icon layout for {ch:?}");
            assert!(
                line.runs
                    .iter()
                    .any(|r| r.font_id == font_id && r.glyphs.iter().any(|g| g.id == glyph)),
                "wrong glyph for {ch:?}"
            );
        }
        Ok(())
    }

    /// Whatever emoji face the system has: Fedora's (COLRv1) comes out blank.
    #[cfg(target_os = "linux")]
    #[test]
    fn emoji_are_drawn_in_colour_at_every_weight() -> anyhow::Result<()> {
        use gpui::{FontWeight, RenderGlyphParams, point};
        let text = gpui_platform_linux::current_platform(true).text_system();
        text.add_fonts(super::desktop_fonts())?;
        for weight in [FontWeight::NORMAL, FontWeight::SEMIBOLD, FontWeight::BOLD] {
            let mut face = font("Inter");
            face.weight = weight;
            face.fallbacks = Some(super::chrome::symbol_fallbacks());
            let font_id = text.font_id(&face)?;
            // A family, a flag and a skin tone are one glyph each.
            for emoji in ["🔒", "🚀", "✅", "🛠️", "👨‍👩‍👧", "🇫🇷", "👍🏽"]
            {
                let run = FontRun {
                    font_id,
                    len: emoji.len(),
                };
                let line = text.layout_line(emoji, px(14.), &[run]);
                let mut glyphs = 0;
                for run in &line.runs {
                    for glyph in run.glyphs.iter() {
                        let params = RenderGlyphParams {
                            font_id: run.font_id,
                            glyph_id: glyph.id,
                            font_size: px(14.),
                            subpixel_variant: point(0, 0),
                            scale_factor: 1.,
                            is_emoji: glyph.is_emoji,
                            subpixel_rendering: false,
                            dilation: 0,
                        };
                        let bounds = text.glyph_raster_bounds(&params)?;
                        if bounds.size.width.0 == 0 {
                            continue;
                        }
                        glyphs += 1;
                        let (_, pixels) = text.rasterize_glyph(&params, bounds)?;
                        let coloured = |p: &[u8; 4]| p[0] != p[1] || p[1] != p[2];
                        assert!(pixels.as_chunks::<4>().0.iter().any(coloured), "{emoji}");
                    }
                }
                assert_eq!(glyphs, 1, "{emoji} at {weight:?}");
            }
        }
        Ok(())
    }
}

//! Detects omp screens that the desktop handles natively, from typed commands,
//! autocomplete selections, or open TSP pages and overlays.

use std::time::{Duration, Instant};

use super::snap::{SNode, Snap};
use deck_core::omp::ForeignSource;

/// An omp screen answered by OmpDeck's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Redirect {
    /// `/settings`. `page` is omp's current settings page when the redirect saw one open.
    OmpSettings { page: Option<String> },
    /// Alt+P, `/switch` without an argument, the composer's model fact.
    ModelPicker,
    /// `/usage`, the composer's cost fact; `reset` for `/usage reset` without a target.
    Usage { reset: bool },
    /// `/resume`; `foreign` for `/resume @claude` / `@codex`.
    Resume { foreign: Option<ForeignSource> },
    /// `/tree`, double Esc with `doubleEscapeAction: tree`.
    Tree,
    /// omp's agents hub (Alt+A, Ctrl+S, `←←` on an empty composer, `/hub`, the HUD's agents
    /// segment); `activity` when it shows its Activity tab (`/hub`).
    AgentHub { activity: bool },
    /// `/login`, omp's provider picker; `provider` for `/login <provider>`.
    Login { provider: Option<String> },
    /// `/logout`, omp's stored-credential picker: Usage → Accounts.
    Logout,
}

// ---- typed ----------------------------------------------------------------------------------

/// The redirect `text` stands for when Enter submits it. `popup`: the name of the slash menu's
/// selected item while the menu is open (Enter accepts it); only valid while the menu was
/// drawn for exactly this `text`, i.e. when nothing was typed since.
pub(crate) fn command(text: &str, popup: Option<&str>) -> Option<Redirect> {
    let rest = text.strip_prefix('/')?;
    if rest.contains('\n') {
        return None;
    }
    let (token, args) = match rest.split_once(char::is_whitespace) {
        Some((token, args)) => (token, args.trim()),
        None => (rest, ""),
    };
    let name = match popup {
        // The menu of a command's arguments: Enter accepts the argument selected in it, which is
        // what is typed only when the selection (`configure `) names those very arguments.
        Some(selected) if rest.contains(char::is_whitespace) => {
            if selected.trim() != args {
                return None;
            }
            token
        }
        Some(selected) => selected,
        None => token,
    };
    match (name, args) {
        ("advisor", "configure") => Some(Redirect::OmpSettings {
            page: Some(ADVISOR_PAGE.to_owned()),
        }),
        ("settings", "") => Some(Redirect::OmpSettings { page: None }),
        ("switch", "") => Some(Redirect::ModelPicker),
        ("usage", "" | "show") => Some(Redirect::Usage { reset: false }),
        ("usage", "reset") => Some(Redirect::Usage { reset: true }),
        ("resume", "") => Some(Redirect::Resume { foreign: None }),
        ("resume", "@claude") => Some(Redirect::Resume {
            foreign: Some(ForeignSource::Claude),
        }),
        ("resume", "@codex") => Some(Redirect::Resume {
            foreign: Some(ForeignSource::Codex),
        }),
        ("tree", "") => Some(Redirect::Tree),
        ("hub", "") => Some(Redirect::AgentHub { activity: true }),
        ("login", "") => Some(Redirect::Login { provider: None }),
        // A manual OAuth callback belongs to the pending login in omp, not
        // to the provider picker (and may contain a short-lived credential).
        ("login", provider)
            if !provider.contains(char::is_whitespace) && !provider.contains("://") =>
        {
            Some(Redirect::Login {
                provider: Some(provider.to_owned()),
            })
        }
        ("logout", "") => Some(Redirect::Logout),
        _ => None,
    }
}

/// The name of the slash menu's selected item (`list/<name>`, the item's key after the list's own
/// id), while omp's autocomplete is open.
pub(crate) fn popup_item(snap: &Snap) -> Option<&str> {
    let layer = snap.region("layer")?;
    let popup = snap.kids(layer).find(|n| n.role() == "omp.autocomplete")?;
    let list = snap.find(popup, &|n| n.kind == "list")?;
    list.str("selected")?
        .strip_prefix(list.id.as_str())?
        .strip_prefix('/')
}

/// What a recognised omp surface is, to hide it while it closes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Surface {
    /// omp's settings page: the `screen` surface, not drawn in the session's place.
    Page(String),
    /// A node of the session's `layer`: skipped when the layer is drawn.
    Node(String),
}

/// An omp surface that has a counterpart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caught {
    pub redirect: Redirect,
    pub surface: Surface,
}

/// OmpDeck's Settings page for omp's advisor configuration (`/advisor configure`).
const ADVISOR_PAGE: &str = "advisor";

/// What omp's `prefs` sheet titled `title`, showing its page `page`, is, if it has a counterpart:
/// the settings sheet ("omp settings"; omp's current page, e.g. `plugins` for its Installed
/// tab, is OmpDeck's page of that id) or the advisor editor ("Advisors", "Advisors · unsaved").
fn prefs_screen(title: &str, page: Option<&str>) -> Option<Redirect> {
    match title {
        "omp settings" => Some(Redirect::OmpSettings {
            page: page.map(str::to_owned),
        }),
        "Advisors" | "Advisors · unsaved" => Some(Redirect::OmpSettings {
            page: Some(ADVISOR_PAGE.to_owned()),
        }),
        _ => None,
    }
}

/// omp's settings page or advisor editor: a `prefs` sheet on the page surface `page`.
pub fn catch_page(page: &Snap) -> Option<Caught> {
    let main = page.region("main")?;
    let redirect = page
        .find(main, &|n| {
            n.kind == "prefs"
                && n.str("title")
                    .is_some_and(|t| prefs_screen(t, None).is_some())
        })
        .and_then(|n| prefs_screen(n.str("title")?, n.str("page")))?;
    Some(Caught {
        redirect,
        surface: Surface::Page(page.sf.clone()),
    })
}

/// What the layer node `n` is, if one of the redirected screens: the session's model picker, the
/// usage overlay, the session picker of `/resume`, the tree picker, the agents hub, the provider
/// pickers of `/login` and `/logout`.
fn layer_screen(n: &SNode) -> Option<Redirect> {
    match n.kind.as_str() {
        "picker" => match (n.str("title"), n.str("noun"), n.str("icon")) {
            // Only the session's own picker offers roles; the ones for tasks and agents do not.
            // Since 19 omp titles it only while it shows an error.
            (Some("Switch model") | None, Some("models" | "roles"), Some("cpu"))
                if n.str("placeholder").is_some_and(|p| p.contains("@ for")) =>
            {
                Some(Redirect::ModelPicker)
            }
            (Some("Session tree"), ..) if n.str("layout") == Some("tree") => Some(Redirect::Tree),
            // Foreign import pickers (including /resume @agy) use the same
            // icon and noun, but only local sessions have management actions.
            (_, Some("sessions"), Some("history"))
                if n.arr("actions")
                    .iter()
                    .any(|a| matches!(a["id"].as_str(), Some("rename" | "delete" | "pin"))) =>
            {
                Some(Redirect::Resume { foreign: None })
            }
            (Some("Agents"), ..) if hub_tab(n).is_some() => Some(Redirect::AgentHub {
                activity: hub_tab(n) == Some(true),
            }),
            (Some("Sign in"), Some("providers"), Some("key-round")) => {
                Some(Redirect::Login { provider: None })
            }
            (Some("Sign out"), Some("providers"), Some("key-round")) => Some(Redirect::Logout),
            _ => None,
        },
        "overlay" if n.role() == "omp.overlay.usage" => Some(Redirect::Usage { reset: false }),
        _ => None,
    }
}

/// Whether the picker `n` is the agents hub (its tabs are `agents` and `activity`; omp's `/agents`
/// has none) and, if so, whether it shows its Activity tab.
fn hub_tab(n: &SNode) -> Option<bool> {
    let tabs = n.get("tabs")?.as_array()?;
    let has = |id: &str| tabs.iter().any(|t| t["id"].as_str() == Some(id));
    (has("agents") && has("activity")).then(|| n.str("tab") == Some("activity"))
}

/// The first redirected screen open in the session's `layer`.
pub fn catch_layer(session: &Snap) -> Option<Caught> {
    let layer = session.region("layer")?;
    session.kids(layer).filter(|n| !n.hidden()).find_map(|n| {
        Some(Caught {
            redirect: layer_screen(n)?,
            surface: Surface::Node(n.id.clone()),
        })
    })
}

/// How long omp gets to close a surface before the Esc is sent again.
const RETRY: Duration = Duration::from_millis(1500);

/// The surface being closed: omp needs a moment (a frame or two) to take the Esc, and the surface
/// stays in the snapshot until then. It is redirected once, hidden meanwhile, and its Esc repeated
/// if omp keeps it.
#[derive(Debug, Default)]
pub struct Latch {
    closing: Option<(Surface, Instant)>,
}

/// What this frame does about the surface omp has open.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    /// The surface not to draw.
    pub hide: Option<Surface>,
    /// The redirect to report (once per surface).
    pub redirect: Option<Redirect>,
    /// Send omp an Esc.
    pub esc: bool,
}

impl Latch {
    pub fn judge(&mut self, caught: Option<Caught>, now: Instant) -> Verdict {
        let Some(caught) = caught else {
            self.closing = None;
            return Verdict::default();
        };
        match &mut self.closing {
            Some((surface, sent)) if *surface == caught.surface => {
                let again = now.saturating_duration_since(*sent) >= RETRY;
                if again {
                    *sent = now;
                }
                Verdict {
                    hide: Some(caught.surface),
                    redirect: None,
                    esc: again,
                }
            }
            _ => {
                self.closing = Some((caught.surface.clone(), now));
                Verdict {
                    hide: Some(caught.surface),
                    redirect: Some(caught.redirect),
                    esc: true,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_resolve_from_the_text_or_the_menus_selection() {
        let none = |t: &str| command(t, None);
        assert_eq!(
            none("/settings"),
            Some(Redirect::OmpSettings { page: None })
        );
        assert_eq!(none("/switch"), Some(Redirect::ModelPicker));
        assert_eq!(none("/switch  "), Some(Redirect::ModelPicker));
        assert_eq!(none("/usage"), Some(Redirect::Usage { reset: false }));
        assert_eq!(none("/usage show"), Some(Redirect::Usage { reset: false }));
        assert_eq!(none("/usage reset"), Some(Redirect::Usage { reset: true }));
        assert_eq!(none("/resume"), Some(Redirect::Resume { foreign: None }));
        assert_eq!(
            none("/resume @codex"),
            Some(Redirect::Resume {
                foreign: Some(ForeignSource::Codex)
            })
        );
        assert_eq!(none("/tree"), Some(Redirect::Tree));
        assert_eq!(none("/login"), Some(Redirect::Login { provider: None }));
        assert_eq!(
            none("/login  anthropic "),
            Some(Redirect::Login {
                provider: Some("anthropic".into())
            })
        );
        assert_eq!(none("/logout"), Some(Redirect::Logout));
        assert_eq!(
            command("/lo", Some("login")),
            Some(Redirect::Login { provider: None })
        );
        // Arguments that make omp act directly pass through.
        for text in [
            "/switch fake/fake-2",
            "/switch @smol",
            "/resume 01a1712d",
            "/resume /tmp/a.jsonl",
            "/usage reset openai-codex/acct",
            "/tree now",
            "/model",
            "/settingsx",
            "settings",
            "/jobs",
            "/logout anthropic",
            "/login a b",
            "/login http://localhost:1234/oauth/callback?code=example",
            "/resume @agy",
            "/tree\n/usage",
        ] {
            assert_eq!(none(text), None, "{text}");
        }
        // Enter accepts the open menu's selection, which is not what was typed so far.
        assert_eq!(
            command("/set", Some("settings")),
            Some(Redirect::OmpSettings { page: None })
        );
        assert_eq!(command("/se", Some("security")), None);
        // The menu of a command's arguments is not a menu of commands: Enter takes its selection.
        assert_eq!(command("/switch ", Some("fake%2Ffake-1 ")), None);
        assert_eq!(command("/switch ", None), Some(Redirect::ModelPicker));
        assert_eq!(command("/resume x", Some("tree")), None);
    }

    #[test]
    fn the_advisor_editor_is_redirected_only_when_the_menu_selects_what_was_typed() {
        let advisor = Some(Redirect::OmpSettings {
            page: Some("advisor".into()),
        });
        assert_eq!(command("/advisor configure", None), advisor);
        // omp's menu of the argument names is open: `configure ` is selected and typed.
        assert_eq!(command("/advisor configure", Some("configure ")), advisor);
        // Another argument selected than typed: Enter takes the selected one, omp's.
        assert_eq!(command("/advisor conf", Some("configure ")), None);
        for text in ["/advisor", "/advisor on", "/advisor dump raw"] {
            assert_eq!(command(text, None), None, "{text}");
        }
    }

    #[test]
    fn omps_prefs_sheets_are_told_by_title_and_land_on_their_page() {
        let settings = |page: Option<&str>| {
            Some(Redirect::OmpSettings {
                page: page.map(str::to_owned),
            })
        };
        assert_eq!(
            prefs_screen("omp settings", Some("plugins")),
            settings(Some("plugins"))
        );
        assert_eq!(prefs_screen("omp settings", None), settings(None));
        // The advisor editor's pages (`advisor:0`, `shared`) are one OmpDeck page.
        for title in ["Advisors", "Advisors · unsaved"] {
            assert_eq!(
                prefs_screen(title, Some("advisor:1")),
                settings(Some("advisor"))
            );
        }
        assert_eq!(prefs_screen("Settings", Some("a")), None);
    }

    #[test]
    fn recorded_pages_and_layers_only_catch_deck_owned_screens() {
        use crate::chat_view::snap::{Follow, tests::sync_doc};
        use deck_tsp::mirror::Mirror;
        use deck_tsp::stream::{Verb, encode_message};
        use serde_json::{Value, json};

        let fixtures: Value = serde_json::from_str(include_str!("redirect-fixtures.json"))
            .expect("redirect fixtures");
        let cases = [
            ("alt-p", Some(Redirect::ModelPicker)),
            ("alt-m", None),
            (
                "settings-page",
                Some(Redirect::OmpSettings {
                    page: Some("appearance".to_owned()),
                }),
            ),
            ("usage-overlay", Some(Redirect::Usage { reset: false })),
            ("resume-picker", Some(Redirect::Resume { foreign: None })),
            ("tree-picker", Some(Redirect::Tree)),
        ];
        for (case, want) in cases {
            let mut mirror = Mirror::new();
            let now = Instant::now();
            for surface in fixtures["cases"][case]["surfaces"]
                .as_array()
                .expect("surfaces")
            {
                let open = &surface["open"];
                let frame = json!({"sf": open["id"], "s": 1, "ops": surface["ops"]});
                for (verb, body) in [(Verb::Open, open), (Verb::Frame, &frame)] {
                    let wire = encode_message(verb, &[], &serde_json::to_vec(body).expect("frame"));
                    mirror.feed(&wire, now);
                }
            }
            let mut session = Snap::default();
            let mut page = Snap::following(Follow::Page);
            sync_doc(&mut session, &mirror);
            sync_doc(&mut page, &mirror);
            let caught = catch_page(&page).or_else(|| catch_layer(&session));
            assert_eq!(caught.map(|hit| hit.redirect), want, "{case}");
        }
    }

    /// omp's pickers of a model for the session, for Task subagents and for selected agents.
    #[test]
    fn only_the_sessions_own_model_picker_is_redirected() {
        use crate::chat_view::snap::tests::{feed_frame, fixture_mirror, sync_doc};
        for (title, placeholder, want) in [
            (None, "Search, @ for roles…", Some(Redirect::ModelPicker)),
            (
                Some("Switch model"),
                "Search, @ for roles…",
                Some(Redirect::ModelPicker),
            ),
            (None, "Search Task models…", None),
            (Some("Switch model"), "Search models…", None),
        ] {
            let mut mirror = fixture_mirror(3);
            let mut picker = serde_json::json!({"id":"models", "k":"picker", "p":{
                "noun":"models", "icon":"cpu", "placeholder":placeholder
            }});
            if let Some(title) = title {
                picker["p"]["title"] = title.into();
            }
            feed_frame(
                &mut mirror,
                &serde_json::json!([["add", "models", "layer", null, picker]]),
            );
            let mut session = Snap::default();
            sync_doc(&mut session, &mirror);
            assert_eq!(
                layer_screen(session.get("models").unwrap()),
                want,
                "{title:?} {placeholder}"
            );
        }
    }

    #[test]
    fn foreign_session_import_stays_in_omp() {
        use crate::chat_view::snap::tests::{feed_frame, fixture_mirror, sync_doc};
        let mut mirror = fixture_mirror(3);
        feed_frame(
            &mut mirror,
            &serde_json::json!([
                ["add", "import", "layer", null, {"id":"import", "k":"picker", "p":{
                    "role":"omp.picker.sessions", "noun":"sessions", "icon":"history",
                    "actions":[{"id":"resume"},{"id":"scope"},{"id":"close"}]
                }}]
            ]),
        );
        let mut session = Snap::default();
        sync_doc(&mut session, &mirror);
        assert_eq!(layer_screen(session.get("import").unwrap()), None);
    }

    fn page(id: &str) -> Caught {
        Caught {
            redirect: Redirect::Tree,
            surface: Surface::Node(id.to_owned()),
        }
    }

    #[test]
    fn a_surface_is_redirected_once_hidden_while_it_stays_and_closed_again_only_after_a_wait() {
        let mut latch = Latch::default();
        let t0 = Instant::now();
        let first = latch.judge(Some(page("p")), t0);
        assert_eq!(first.redirect, Some(Redirect::Tree));
        assert!(first.esc && first.hide == Some(Surface::Node("p".into())));
        // omp still shows it a frame later: hidden, no second redirect, no second Esc.
        let next = latch.judge(Some(page("p")), t0 + Duration::from_millis(40));
        assert_eq!((next.redirect, next.esc), (None, false));
        assert_eq!(next.hide, Some(Surface::Node("p".into())));
        // omp ignored the Esc: it is sent again, still without a redirect.
        let retry = latch.judge(Some(page("p")), t0 + RETRY);
        assert_eq!((retry.redirect, retry.esc), (None, true));
        // The surface closes and a new one opens: a new redirect.
        assert_eq!(latch.judge(None, t0 + RETRY), Verdict::default());
        assert!(
            latch
                .judge(Some(page("p")), t0 + RETRY * 2)
                .redirect
                .is_some()
        );
    }
}

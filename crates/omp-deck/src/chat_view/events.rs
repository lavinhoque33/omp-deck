//! Gestures → TSP events. Pure: every clickable node sends exactly the event its `actions` (or
//! its kind) declares; `copy`/`open`/`zoom` stay local, `toggle` also flips the local fold.

use deck_tsp::wire::Event;

use super::snap::{SNode, Snap};

/// What a click on a node resolves to.
#[derive(Debug, Clone, PartialEq)]
pub enum Click {
    /// Fold toggle: the event carries the *new* `collapsed`.
    Toggle(Event),
    /// Copy the node's text.
    Copy,
    /// Open the node's `href` (or text).
    Open,
    /// Enlarge an image.
    Zoom,
    /// Send this event to omp.
    Send(Event),
}

pub fn toggle(sf: &str, id: &str, key: Option<&str>, collapsed: bool) -> Event {
    Event::Toggle {
        sf: sf.to_owned(),
        id: id.to_owned(),
        key: key.map(str::to_owned),
        collapsed,
    }
}

pub fn select(sf: &str, id: &str, item: &str) -> Event {
    Event::Select {
        sf: sf.to_owned(),
        id: id.to_owned(),
        item: item.to_owned(),
    }
}

pub fn activate(sf: &str, id: &str, item: &str) -> Event {
    Event::Activate {
        sf: sf.to_owned(),
        id: id.to_owned(),
        item: item.to_owned(),
    }
}

/// `act` may carry its value as `act=value`; the first `=` splits.
pub fn action(sf: &str, id: &str, act: &str) -> Event {
    match act.split_once('=') {
        Some((a, v)) => action_value(sf, id, a, Some(v)),
        None => action_value(sf, id, act, None),
    }
}

pub fn action_value(sf: &str, id: &str, act: &str, value: Option<&str>) -> Event {
    Event::Action {
        sf: sf.to_owned(),
        id: id.to_owned(),
        act: act.to_owned(),
        value: value.map(str::to_owned),
        mods: None,
    }
}

/// A primary press at `p` on the chat: the `actions.outside` of every node it starts outside of
/// (an active `/tan` card or `/btw` note gives the composer back to Main), where `drawn` holds
/// each such node's last drawn rect. A press on the dock's `composer` is outside nothing (the
/// draft being typed belongs to that card). Entries whose node no longer offers the action are
/// dropped from `drawn`.
pub fn outside(
    snap: &Snap,
    drawn: &mut std::collections::HashMap<String, egui::Rect>,
    composer: Option<egui::Rect>,
    p: egui::Pos2,
) -> Vec<Event> {
    let act = |id: &str| {
        snap.get(id)?
            .obj("actions")?
            .get("outside")?
            .as_str()
            .map(str::to_owned)
    };
    drawn.retain(|id, _| act(id).is_some());
    if composer.is_some_and(|c| c.contains(p)) {
        return Vec::new();
    }
    let mut hits: Vec<(&String, String)> = drawn
        .iter()
        .filter(|(_, r)| !r.contains(p))
        .filter_map(|(id, _)| act(id).map(|a| (id, a)))
        .collect();
    hits.sort();
    hits.into_iter()
        .map(|(id, a)| action(snap.sf.as_str(), id, &a))
        .collect()
}

/// The reader pressed into the editor or input `id`, which lacks omp's keys: omp focuses it.
pub fn focus_field(sf: &str, id: &str) -> Event {
    Event::Focus {
        sf: sf.to_owned(),
        id: id.to_owned(),
    }
}

/// The subagent omp's chat is retargeted at (the `omp.composer.agent` text of the composer's
/// `omp.composer.focus` row), `None` while it shows the main session.
pub fn viewing(snap: &Snap) -> Option<&str> {
    let dock = snap.region("dock")?;
    let focus = snap.by_role(dock, "omp.composer.focus")?;
    let agent = snap.by_role(focus, "omp.composer.agent")?;
    Some(agent.text())
}

/// How retargeting omp's chat at a subagent goes on.
#[derive(Debug, Clone, PartialEq)]
pub enum FocusStep {
    /// The chat already views it.
    Viewing,
    /// Send this event.
    Send(Event),
}

/// What it takes to retarget omp's chat at the subagent `agent`: omp's `focus:<id>` composer
/// action, the one its own agent hub fires (it revives a parked agent first; an unknown id only
/// toasts). Addressed to the composer's editor, which the editor component routes by node.
/// `None` while the composer is not on the surface.
pub fn focus(snap: &Snap, agent: &str) -> Option<FocusStep> {
    let composer = snap.composer()?;
    if viewing(snap) == Some(agent) {
        return Some(FocusStep::Viewing);
    }
    Some(FocusStep::Send(action_value(
        &snap.sf,
        &composer.id,
        &format!("focus:{agent}"),
        None,
    )))
}

/// A native edit: replace the UTF-16 range `[from, to)` with `text` and put the caret at
/// `cursor`; `len` is the text length (UTF-16) the terminal saw.
pub fn edit(sf: &str, id: &str, from: u32, to: u32, text: &str, cursor: u32, len: u32) -> Event {
    Event::Edit {
        sf: sf.to_owned(),
        id: id.to_owned(),
        from,
        to,
        text: text.to_owned(),
        cursor,
        len,
    }
}

/// The nearest ancestor-or-self that is a `list`, `tabs` or `picker` (the id `select`/`activate`
/// events address); `None` when `node` is not inside one.
pub fn list_of<'a>(snap: &'a Snap, node: &'a SNode) -> Option<&'a SNode> {
    if matches!(node.kind.as_str(), "list" | "tabs" | "picker") {
        return Some(node);
    }
    let mut cur = node;
    // Parents are not stored: find the owner by scanning up from the root only for items.
    while let Some(p) = snap.parent_of(&cur.id) {
        if matches!(p.kind.as_str(), "list" | "tabs" | "picker") {
            return Some(p);
        }
        cur = p;
    }
    None
}

/// Resolves the click action `name` declared on `node`. `collapsed` is the node's current
/// fold state (what `toggle` flips).
pub fn resolve_click(snap: &Snap, node: &SNode, name: &str, collapsed: bool) -> Click {
    let sf = snap.sf.as_str();
    match name {
        "toggle" => Click::Toggle(toggle(sf, &node.id, node.str("key"), !collapsed)),
        "copy" => Click::Copy,
        "open" => Click::Open,
        "zoom" => Click::Zoom,
        "select" | "activate" => {
            let list = list_of(snap, node).map_or(node.id.as_str(), |l| l.id.as_str());
            Click::Send(if name == "select" {
                select(sf, list, &node.id)
            } else {
                activate(sf, list, &node.id)
            })
        }
        custom => Click::Send(action(sf, &node.id, custom)),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn j(e: &Event) -> Value {
        serde_json::to_value(e).expect("event JSON")
    }

    #[test]
    fn toggle_carries_the_new_fold_state_and_the_nodes_key() {
        assert_eq!(
            j(&toggle("s:1", "7", Some("tool:7"), true)),
            json!({"ev":"toggle","sf":"s:1","id":"7","key":"tool:7","collapsed":true})
        );
        assert_eq!(
            j(&toggle("s:1", "7", None, false)),
            json!({"ev":"toggle","sf":"s:1","id":"7","collapsed":false})
        );
    }

    #[test]
    fn list_gestures_address_the_list_with_the_item_node_id() {
        assert_eq!(
            j(&select("s:1", "L", "L.2")),
            json!({"ev":"select","sf":"s:1","id":"L","item":"L.2"})
        );
        assert_eq!(
            j(&activate("s:1", "L", "L.2")),
            json!({"ev":"activate","sf":"s:1","id":"L","item":"L.2"})
        );
    }

    #[test]
    fn custom_actions_split_act_and_value_at_the_first_equals() {
        assert_eq!(
            j(&action("s:1", "b", "approve")),
            json!({"ev":"action","sf":"s:1","id":"b","act":"approve"})
        );
        assert_eq!(
            j(&action("s:1", "b", "scope=all=1")),
            json!({"ev":"action","sf":"s:1","id":"b","act":"scope","value":"all=1"})
        );
        assert_eq!(
            j(&action_value("s:1", "P", "tab", Some("t2"))),
            json!({"ev":"action","sf":"s:1","id":"P","act":"tab","value":"t2"})
        );
    }

    #[test]
    fn clicks_resolve_per_declared_action() {
        let m = crate::chat_view::snap::tests::fixture_mirror(usize::MAX);
        let mut s = Snap::default();
        crate::chat_view::snap::tests::sync_doc(&mut s, &m);
        let main = s.region("main").expect("main");
        let copy = s
            .find(main, &|n| n.click() == Some("copy-message"))
            .expect("user copy icon");
        assert_eq!(
            resolve_click(&s, copy, copy.click().unwrap_or_default(), false),
            Click::Send(action("s:1", &copy.id, "copy-message"))
        );
        assert_eq!(resolve_click(&s, copy, "copy", false), Click::Copy);
        assert_eq!(resolve_click(&s, copy, "open", false), Click::Open);
        assert_eq!(resolve_click(&s, copy, "zoom", false), Click::Zoom);
        assert_eq!(
            resolve_click(&s, copy, "toggle", false),
            Click::Toggle(toggle("s:1", &copy.id, None, true))
        );
        // `select` on a node outside any list addresses the node itself.
        assert_eq!(
            resolve_click(&s, copy, "select", false),
            Click::Send(select("s:1", &copy.id, &copy.id))
        );
    }

    #[test]
    fn a_press_outside_an_active_card_fires_its_outside_action_but_not_on_the_composer() {
        use crate::chat_view::snap::tests::{feed_frame, fixture_mirror, sync_doc};
        use egui::{Rect, pos2};

        let mut mirror = fixture_mirror(usize::MAX);
        feed_frame(
            &mut mirror,
            &json!([["add", "tan", "main", null, {"id": "tan", "k": "col", "p": {
                "role": "omp.tan.note.active",
                "actions": {"outside": "tan.blur=scout"}
            }}]]),
        );
        let mut snap = Snap::default();
        sync_doc(&mut snap, &mirror);
        let card = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 50.0));
        let composer = Rect::from_min_max(pos2(0.0, 200.0), pos2(100.0, 260.0));
        let mut drawn = std::collections::HashMap::from([("tan".to_owned(), card)]);

        assert!(outside(&snap, &mut drawn, Some(composer), pos2(10.0, 10.0)).is_empty());
        assert!(outside(&snap, &mut drawn, Some(composer), pos2(10.0, 230.0)).is_empty());
        let fired = outside(&snap, &mut drawn, Some(composer), pos2(10.0, 120.0));
        assert_eq!(
            fired.iter().map(j).collect::<Vec<_>>(),
            vec![json!({"ev":"action","sf":"s:1","id":"tan","act":"tan.blur","value":"scout"})]
        );

        // Blurred, the card no longer asks for presses outside it: nothing fires and it is forgotten.
        feed_frame(&mut mirror, &json!([["set", "tan", {"actions": {}}]]));
        sync_doc(&mut snap, &mirror);
        assert!(outside(&snap, &mut drawn, Some(composer), pos2(10.0, 120.0)).is_empty());
        assert!(drawn.is_empty());
    }

    #[test]
    fn focus_targets_the_composer_unless_already_viewing_the_agent() {
        use crate::chat_view::snap::tests::{feed_frame, fixture_mirror, sync_doc};

        let mut mirror = fixture_mirror(usize::MAX);
        let mut snap = Snap::default();
        sync_doc(&mut snap, &mirror);
        let composer = snap.composer().expect("recorded composer").id.clone();
        let sent = |snap: &Snap, agent: &str| {
            let Some(FocusStep::Send(event)) = focus(snap, agent) else {
                panic!("a different agent requires an action");
            };
            j(&event)
        };
        assert_eq!(viewing(&snap), None);
        assert_eq!(
            sent(&snap, "Agent"),
            json!({"ev": "action", "sf": "s:1", "id": composer, "act": "focus:Agent"})
        );

        // omp 18.17's focus row, kept independently of the old session recording.
        let row: Value =
            serde_json::from_str(include_str!("focus-fixtures.json")).expect("focus fixture");
        feed_frame(&mut mirror, &json!([["add", "3.focus", "dock", null, row]]));
        sync_doc(&mut snap, &mirror);
        assert_eq!(viewing(&snap), Some("Probe"));
        assert_eq!(focus(&snap, "Probe"), Some(FocusStep::Viewing));
        assert_eq!(
            sent(&snap, "Other"),
            json!({"ev": "action", "sf": "s:1", "id": composer, "act": "focus:Other"})
        );

        // The focus banner alone is not an input target.
        feed_frame(&mut mirror, &json!([["del", composer]]));
        sync_doc(&mut snap, &mirror);
        assert_eq!(viewing(&snap), Some("Probe"));
        assert_eq!(focus(&snap, "Probe"), None);
        assert_eq!(focus(&snap, "Other"), None);
        assert_eq!(viewing(&Snap::default()), None);
        assert_eq!(focus(&Snap::default(), "Agent"), None);
    }
}

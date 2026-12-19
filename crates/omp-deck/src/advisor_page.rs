//! Settings → Advisor: omp's `/advisor configure` (a `WATCHDOG.yml`). The shared instructions,
//! `maxNotesPerUpdate` and the advisor list are edited as a draft of the document omp read and
//! saved through omp's own advisor module (live in the open session when there is one, so omp
//! applies it at once). An empty document deletes the file, which is confirmed first.
//!
//! Pure UI: state in, [`AdvisorAction`]s out; `app/advisor.rs` runs them over the gateway.

use std::path::{Path, PathBuf};

use deck_core::omp::{AdvisorDoc, AdvisorEntry, AdvisorScope};
use deck_service::statusfmt::{short_model_name, thinking_short};

use crate::agent_config::AgentsAction;
use crate::model_picker::ModelsCache;
use crate::omp_settings::split_level;
use crate::summary::summarize;

pub(crate) mod native;

/// omp's built-in tool names (`BUILTIN_TOOL_NAMES`): what an advisor's `tools` may list.
pub const TOOLS: [&str; 30] = [
    "read",
    "bash",
    "edit",
    "ast_grep",
    "ast_edit",
    "ask",
    "debug",
    "ida",
    "eval",
    "github",
    "glob",
    "grep",
    "find",
    "lsp",
    "checkpoint",
    "rewind",
    "context_notes",
    "new_context",
    "security_scan",
    "task",
    "wait",
    "todo",
    "web_search",
    "write",
    "memory_edit",
    "retain",
    "recall",
    "reflect",
    "learn",
    "manage_skill",
];

const REVIEW_MODES: [&str; 2] = ["turn", "agent-end"];
const SYNC_BACKLOG: [&str; 5] = ["off", "1", "3", "5", "strict"];
const SCOPES: [&str; 3] = ["main", "subagent", "all"];
/// The setting that must be on for advisors to run at all.
pub const ENABLE_KEY: &str = "advisor.enabled";

#[derive(Debug, PartialEq)]
pub enum AdvisorAction {
    /// Read the document of `scope` (the project is the active tab's).
    Load { scope: AdvisorScope },
    /// Save `doc` as the document of `scope` of `project` (the folder the draft was read for;
    /// `None` for the user document); an empty one deletes the file.
    Save {
        scope: AdvisorScope,
        project: Option<PathBuf>,
        doc: AdvisorDoc,
    },
    /// The model dropdown's own controls (refresh, favourites, provider filter).
    Models(AgentsAction),
}

// ------------------------------------------------------------------ the draft

/// One advisor being edited. Every field omp's document has is here; text fields are buffers and
/// the rest keep exactly what omp read until the user changes it, so a value the editor has no
/// widget for (or does not know) survives a save.
pub struct EntryDraft {
    uid: u64,
    pub name: String,
    pub model: Option<String>,
    pub tools: Option<Vec<String>>,
    pub review_mode: Option<String>,
    pub review_interval: String,
    pub sync_backlog: Option<String>,
    pub instructions: String,
    pub enabled: Option<bool>,
    pub max_notes: String,
    pub scope: Option<String>,
    pub include_reasoning: Option<bool>,
    /// Fields of the entry that omp keeps and the editor has no widget for: written back as read.
    extra: serde_json::Map<String, serde_json::Value>,
    open: bool,
}

/// The advisor model's name and thinking level, preserving unsupported model expressions.
fn chip_text(model: Option<&str>, models: &ModelsCache) -> String {
    let Some(model) = model else {
        return "Default model".to_owned();
    };
    if model.contains(',') || model.starts_with('@') || model.starts_with("pi/") {
        return model.to_owned();
    }
    let (selector, level) = split_level(model);
    let name = models
        .get(selector)
        .map_or(selector, |m| short_model_name(&m.name));
    match level {
        Some(l) => format!("{name} · {}", thinking_short(l)),
        None => name.to_owned(),
    }
}

fn num_text(n: Option<u32>) -> String {
    n.map(|n| n.to_string()).unwrap_or_default()
}

/// Empty → unset; else a whole number.
fn parse_count(text: &str, what: &str) -> Result<Option<u32>, String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    t.parse::<u32>()
        .map(Some)
        .map_err(|_| format!("{what} must be a whole number"))
}

fn text_opt(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| text.to_owned())
}

impl EntryDraft {
    fn from_entry(entry: AdvisorEntry, uid: u64, open: bool) -> EntryDraft {
        EntryDraft {
            name: entry.name.clone(),
            model: entry.model.clone(),
            tools: entry.tools.clone(),
            review_mode: entry.review_mode.clone(),
            review_interval: num_text(entry.review_interval),
            sync_backlog: entry.sync_backlog.clone(),
            instructions: entry.instructions.clone().unwrap_or_default(),
            extra: entry.extra.clone(),
            enabled: entry.enabled,
            max_notes: num_text(entry.max_notes_per_update),
            scope: entry.scope.clone(),
            include_reasoning: entry.include_reasoning,
            uid,
            open,
        }
    }

    /// The entry as edited: what was read, with the edited fields replaced.
    pub fn to_entry(&self) -> Result<AdvisorEntry, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Every advisor needs a name".to_owned());
        }
        let label = |what: &str| format!("{name}: {what}");
        Ok(AdvisorEntry {
            extra: self.extra.clone(),
            name: name.to_owned(),
            model: self.model.clone(),
            tools: self.tools.clone(),
            review_mode: self.review_mode.clone(),
            review_interval: parse_count(&self.review_interval, "Review interval")
                .map_err(|e| label(&e))?,
            sync_backlog: self.sync_backlog.clone(),
            instructions: text_opt(&self.instructions),
            enabled: self.enabled,
            max_notes_per_update: parse_count(&self.max_notes, "Max notes per update")
                .map_err(|e| label(&e))?,
            scope: self.scope.clone(),
            include_reasoning: self.include_reasoning,
        })
    }

    /// Switch one tool of an explicit tool list (the default list becomes explicit first).
    pub fn set_tool(&mut self, tool: &str, on: bool) {
        let tools = self.tools.get_or_insert_with(Vec::new);
        let present = tools.iter().any(|t| t == tool);
        match (on, present) {
            (true, false) => tools.push(tool.to_owned()),
            (false, true) => tools.retain(|t| t != tool),
            _ => {}
        }
    }
}

/// The document being edited.
pub struct Draft {
    /// The document as read: its read-only parts (path, warnings) and the baseline for Revert.
    base: AdvisorDoc,
    pub instructions: String,
    pub max_notes: String,
    pub advisors: Vec<EntryDraft>,
    next_uid: u64,
    /// Something was edited since the document was read or saved.
    pub touched: bool,
}

impl Draft {
    pub fn from_doc(doc: AdvisorDoc) -> Draft {
        let mut next_uid = 0;
        let advisors = doc
            .advisors
            .iter()
            .map(|e| {
                next_uid += 1;
                EntryDraft::from_entry(e.clone(), next_uid, false)
            })
            .collect();
        Draft {
            instructions: doc.instructions.clone().unwrap_or_default(),
            max_notes: num_text(doc.max_notes_per_update),
            advisors,
            base: doc,
            next_uid,
            touched: false,
        }
    }

    /// The document as edited (read-only parts as read).
    pub fn to_doc(&self) -> Result<AdvisorDoc, String> {
        let mut advisors = Vec::with_capacity(self.advisors.len());
        for a in &self.advisors {
            advisors.push(a.to_entry()?);
        }
        let mut seen = std::collections::HashSet::new();
        if let Some(dup) = advisors.iter().find(|a| !seen.insert(a.name.as_str())) {
            return Err(format!("Two advisors are called “{}”", dup.name));
        }
        Ok(AdvisorDoc {
            extra: self.base.extra.clone(),
            instructions: text_opt(&self.instructions),
            max_notes_per_update: parse_count(&self.max_notes, "Max notes per update")?,
            advisors,
            warnings: self.base.warnings.clone(),
            path: self.base.path.clone(),
        })
    }

    /// A new, empty advisor at the end, opened for editing.
    pub fn add_advisor(&mut self) {
        self.next_uid += 1;
        self.advisors.push(EntryDraft::from_entry(
            AdvisorEntry::default(),
            self.next_uid,
            true,
        ));
        self.touched = true;
    }

    pub fn remove_advisor(&mut self, index: usize) {
        if index < self.advisors.len() {
            self.advisors.remove(index);
            self.touched = true;
        }
    }

    /// The document omp read had content (so an empty save deletes something).
    pub fn had_content(&self) -> bool {
        !self.base.is_empty()
    }
}

// ------------------------------------------------------------------ state

enum Load {
    Idle,
    Loading,
    Failed(String),
}

/// What omp said about the last save.
enum Note {
    Saved(String),
    Failed(String),
}

pub struct AdvisorState {
    scope: AdvisorScope,
    /// What the draft / the request in flight belongs to.
    key: Option<(AdvisorScope, Option<PathBuf>)>,
    load: Load,
    draft: Option<Draft>,
    saving: bool,
    note: Option<Note>,
    problem: Option<String>,
    confirm_delete: Option<AdvisorDoc>,
    /// The document of the save in flight.
    in_flight: Option<AdvisorDoc>,
}

impl Default for AdvisorState {
    fn default() -> Self {
        AdvisorState {
            scope: AdvisorScope::Project,
            key: None,
            load: Load::Idle,
            draft: None,
            saving: false,
            note: None,
            problem: None,
            confirm_delete: None,
            in_flight: None,
        }
    }
}

impl AdvisorState {
    /// The page is shown (again): read the document anew.
    pub fn opened(&mut self) {
        if !self.unsaved() {
            self.key = None;
        }
    }

    pub fn unsaved(&self) -> bool {
        self.draft.as_ref().is_some_and(|d| d.touched)
    }

    /// The document of `scope` / `project` was read.
    pub fn loaded(
        &mut self,
        scope: AdvisorScope,
        project: Option<&Path>,
        result: Result<AdvisorDoc, String>,
    ) {
        if self.key.as_ref().map(|(s, p)| (*s, p.as_deref())) != Some((scope, project)) {
            return;
        }
        match result {
            Ok(doc) => {
                self.draft = Some(Draft::from_doc(doc));
                self.load = Load::Idle;
            }
            Err(e) => {
                self.draft = None;
                self.load = Load::Failed(e);
            }
        }
    }

    /// The save finished: omp's reply message, or why it failed. The draft is marked saved (and
    /// read back) only when it is still what was sent; edits made while the save ran stay
    /// unsaved, so the reply can never wipe them.
    pub fn saved(&mut self, result: Result<String, String>) {
        self.saving = false;
        let sent = self.in_flight.take();
        match result {
            Ok(message) => {
                self.note = Some(Note::Saved(message));
                self.problem = None;
                let unchanged = match (&self.draft, &sent) {
                    (Some(d), Some(sent)) => d.to_doc().is_ok_and(|now| &now == sent),
                    (None, _) => true,
                    (Some(_), None) => false,
                };
                if unchanged {
                    // The file is read back: path, warnings and omp's normalised content.
                    self.key = None;
                    if let Some(d) = &mut self.draft {
                        d.touched = false;
                    }
                } else if let Some(d) = &mut self.draft {
                    d.touched = true;
                }
            }
            Err(e) => self.note = Some(Note::Failed(e)),
        }
    }

    fn effective_scope(&self, project: Option<&Path>) -> AdvisorScope {
        if project.is_some() {
            self.scope
        } else {
            AdvisorScope::User
        }
    }
}

/// The thinking level the advisor's model value carries.
fn level_of(a: &EntryDraft) -> Option<&str> {
    a.model.as_deref().and_then(|m| split_level(m).1)
}

/// Whether a saved document reaches the live session of the active tab: a project document
/// only if that tab is in the draft's own project, the user document any live tab.
pub fn apply_to_active(
    scope: AdvisorScope,
    project: Option<&Path>,
    tab_project: Option<&Path>,
) -> bool {
    match scope {
        AdvisorScope::User => true,
        AdvisorScope::Project => project.is_some() && project == tab_project,
    }
}
/// Sends `doc` to be saved as the document of `scope` / `project`, remembering what was sent so
/// the reply only settles the edits it contained.
fn begin_save(
    state: &mut AdvisorState,
    scope: AdvisorScope,
    project: Option<PathBuf>,
    doc: AdvisorDoc,
    actions: &mut Vec<AdvisorAction>,
) {
    state.problem = None;
    state.saving = true;
    state.note = None;
    state.in_flight = Some(doc.clone());
    actions.push(AdvisorAction::Save {
        scope,
        project,
        doc,
    });
}

/// The Save button: validates the draft, then saves, confirms a delete, or settles a no-op.
fn request_save(
    state: &mut AdvisorState,
    scope: AdvisorScope,
    project: Option<PathBuf>,
    actions: &mut Vec<AdvisorAction>,
) {
    let Some(draft) = &state.draft else { return };
    match draft.to_doc() {
        Err(e) => state.problem = Some(e),
        Ok(doc) if doc.is_empty() && !draft.had_content() => {
            // Nothing to write and nothing to delete.
            state.problem = None;
            if let Some(d) = &mut state.draft {
                d.touched = false;
            }
        }
        Ok(doc) if doc.is_empty() => {
            state.problem = None;
            state.confirm_delete = Some(doc);
        }
        Ok(doc) => begin_save(state, scope, project, doc, actions),
    }
}

/// Words for whose file a document is: "the user file" or "project <folder>".
fn owner_label(scope: AdvisorScope, project: Option<&Path>) -> String {
    match (scope, project) {
        (AdvisorScope::Project, Some(p)) => format!(
            "project {}",
            p.file_name().map_or_else(
                || p.display().to_string(),
                |n| n.to_string_lossy().into_owned()
            )
        ),
        _ => "the user file".to_owned(),
    }
}

/// The unsaved draft belongs to another file than the active tab shows: it must be saved to
/// its own file or discarded, never written to the file now in front of the user.
fn owner_mismatch(
    owner: Option<&(AdvisorScope, Option<PathBuf>)>,
    scope: AdvisorScope,
    project: Option<&Path>,
) -> bool {
    owner.is_some_and(|(s, p)| (*s, p.as_deref()) != (scope, project))
}

/// The validation problem and omp's last save reply, as `(is error, text)` lines.
fn issue_lines(state: &AdvisorState) -> Vec<(bool, String)> {
    let mut lines = Vec::new();
    if let Some(p) = &state.problem {
        lines.push((true, p.clone()));
    }
    match &state.note {
        Some(Note::Saved(m)) => lines.push((false, m.clone())),
        Some(Note::Failed(e)) => lines.push((true, summarize(e).0)),
        None => {}
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> AdvisorEntry {
        AdvisorEntry {
            name: name.to_owned(),
            ..AdvisorEntry::default()
        }
    }

    fn json_map(v: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        match v {
            serde_json::Value::Object(m) => m,
            _ => serde_json::Map::new(),
        }
    }

    fn full() -> AdvisorDoc {
        AdvisorDoc {
            extra: json_map(serde_json::json!({"futureTopLevel": {"a": [1, 2]}})),
            instructions: Some("Be terse.".into()),
            max_notes_per_update: Some(3),
            advisors: vec![
                AdvisorEntry {
                    extra: json_map(serde_json::json!({"futureField": "keep", "n": 2})),
                    name: "sec".into(),
                    model: Some("anthropic/claude-x:high".into()),
                    tools: Some(vec!["read".into(), "my_plugin_tool".into()]),
                    review_mode: Some("agent-end".into()),
                    review_interval: Some(4),
                    sync_backlog: Some("strict".into()),
                    instructions: Some("Look for secrets.".into()),
                    enabled: Some(false),
                    max_notes_per_update: Some(2),
                    scope: Some("subagent".into()),
                    include_reasoning: Some(true),
                },
                entry("plain"),
            ],
            warnings: vec!["advisor 3 dropped: no name".into()],
            path: Some(PathBuf::from("/p/WATCHDOG.yml")),
        }
    }

    #[test]
    fn an_untouched_document_round_trips_exactly() {
        let doc = full();
        assert_eq!(Draft::from_doc(doc.clone()).to_doc(), Ok(doc));
    }

    #[test]
    fn editing_one_field_changes_only_that_field() {
        let doc = full();
        let mut d = Draft::from_doc(doc.clone());
        d.advisors[0].name = "security".into();
        d.advisors[0].review_interval = "7".into();
        d.instructions = "Be thorough.".into();
        let out = d.to_doc().expect("valid");
        assert_eq!(out.advisors[0].name, "security");
        assert_eq!(out.advisors[0].review_interval, Some(7));
        assert_eq!(out.instructions.as_deref(), Some("Be thorough."));
        // Everything else, including a tool omp does not list and read-only parts, is kept.
        let mut expect = doc;
        expect.advisors[0].name = "security".into();
        expect.advisors[0].review_interval = Some(7);
        expect.instructions = Some("Be thorough.".into());
        assert_eq!(out, expect);
    }

    #[test]
    fn values_the_editor_does_not_know_survive_a_save() {
        let mut doc = full();
        doc.advisors[0].review_mode = Some("future-mode".into());
        doc.advisors[0].sync_backlog = Some("7".into());
        let d = Draft::from_doc(doc.clone());
        assert_eq!(d.to_doc(), Ok(doc));
    }

    #[test]
    fn clearing_a_field_unsets_it_and_bad_numbers_are_refused() {
        let mut d = Draft::from_doc(full());
        d.advisors[0].instructions.clear();
        d.advisors[0].max_notes.clear();
        d.max_notes = "  ".into();
        let out = d.to_doc().expect("valid");
        assert_eq!(out.advisors[0].instructions, None);
        assert_eq!(out.advisors[0].max_notes_per_update, None);
        assert_eq!(out.max_notes_per_update, None);

        d.advisors[0].review_interval = "often".into();
        let e = d.to_doc().expect_err("not a number");
        assert!(e.contains("sec") && e.contains("whole number"), "{e}");
        d.advisors[0].review_interval = "2".into();
        d.max_notes = "-1".into();
        assert!(d.to_doc().is_err());
    }

    #[test]
    fn advisors_can_be_added_removed_and_must_be_named_apart() {
        let mut d = Draft::from_doc(AdvisorDoc::default());
        assert!(!d.touched);
        d.add_advisor();
        assert!(d.touched);
        assert!(d.to_doc().expect_err("unnamed").contains("name"));
        d.advisors[0].name = "a".into();
        d.add_advisor();
        d.advisors[1].name = "a".into();
        assert!(d.to_doc().expect_err("duplicate").contains("“a”"));
        d.advisors[1].name = "b".into();
        assert_eq!(d.to_doc().expect("valid").advisors.len(), 2);
        d.remove_advisor(0);
        let doc = d.to_doc().expect("valid");
        assert_eq!(doc.advisors.len(), 1);
        assert_eq!(doc.advisors[0].name, "b");
    }

    #[test]
    fn a_draft_with_everything_removed_is_an_empty_document() {
        let mut doc = full();
        let unknown_top_level = std::mem::take(&mut doc.extra);
        let mut d = Draft::from_doc(doc);
        assert!(d.had_content());
        d.remove_advisor(1);
        d.remove_advisor(0);
        d.instructions = "   ".into();
        d.max_notes.clear();
        let doc = d.to_doc().expect("valid");
        assert!(doc.is_empty(), "saving it deletes the file");
        assert!(!Draft::from_doc(AdvisorDoc::default()).had_content());
        // Keys omp keeps that the editor does not know keep the file alive.
        let d = Draft::from_doc(AdvisorDoc {
            extra: unknown_top_level,
            ..AdvisorDoc::default()
        });
        assert!(d.had_content());
        assert!(!d.to_doc().expect("valid").is_empty());
    }

    #[test]
    fn the_tools_list_switches_one_tool_and_keeps_the_rest() {
        let mut e = EntryDraft::from_entry(entry("a"), 1, false);
        assert_eq!(e.tools, None, "unset = omp's default list");
        e.set_tool("bash", true);
        assert_eq!(e.tools, Some(vec!["bash".to_owned()]));
        e.set_tool("bash", true);
        e.set_tool("edit", true);
        assert_eq!(e.tools, Some(vec!["bash".to_owned(), "edit".to_owned()]));
        e.set_tool("bash", false);
        assert_eq!(e.tools, Some(vec!["edit".to_owned()]));
        e.set_tool("edit", false);
        assert_eq!(
            e.tools,
            Some(Vec::new()),
            "an explicit empty list means no tools"
        );
    }

    #[test]
    fn a_reply_for_another_file_is_ignored() {
        let mut st = AdvisorState {
            key: Some((AdvisorScope::User, None)),
            load: Load::Loading,
            ..AdvisorState::default()
        };
        st.loaded(AdvisorScope::Project, Some(Path::new("/p")), Ok(full()));
        assert!(st.draft.is_none());
        st.loaded(AdvisorScope::User, None, Ok(full()));
        assert!(st.draft.is_some());
        // A save's reply reads the file back and clears the unsaved mark.
        if let Some(d) = &mut st.draft {
            d.touched = true;
        }
        assert!(st.unsaved());
        send(&mut st, AdvisorScope::User, None);
        st.saved(Ok("Saved user WATCHDOG.yml".into()));
        assert!(!st.unsaved());
        assert!(st.key.is_none());
        assert!(matches!(st.note, Some(Note::Saved(_))));
        st.saved(Err("nope".into()));
        assert!(matches!(st.note, Some(Note::Failed(_))));
    }

    /// Sends the draft's own document, as the Save button does.
    fn send(st: &mut AdvisorState, scope: AdvisorScope, project: Option<PathBuf>) -> AdvisorDoc {
        let doc = st.draft.as_ref().expect("draft").to_doc().expect("valid");
        let mut actions = Vec::new();
        begin_save(st, scope, project.clone(), doc.clone(), &mut actions);
        assert_eq!(
            actions,
            vec![AdvisorAction::Save {
                scope,
                project,
                doc: doc.clone()
            }]
        );
        doc
    }

    #[test]
    fn a_draft_is_saved_where_it_was_read_not_where_the_tab_now_is() {
        let a = PathBuf::from("/work/a");
        let mut st = AdvisorState {
            key: Some((AdvisorScope::Project, Some(a.clone()))),
            draft: Some(Draft::from_doc(full())),
            ..AdvisorState::default()
        };
        if let Some(d) = &mut st.draft {
            d.touched = true;
        }
        // Same file in front: not foreign.
        let owner = st.key.as_ref();
        assert!(!owner_mismatch(
            owner,
            AdvisorScope::Project,
            Some(a.as_path())
        ));
        // Another project, the project tab closed (user file only), or the other scope: foreign.
        assert!(owner_mismatch(
            owner,
            AdvisorScope::Project,
            Some(Path::new("/work/b"))
        ));
        assert!(owner_mismatch(owner, AdvisorScope::User, None));
        assert!(owner_mismatch(owner, AdvisorScope::User, Some(a.as_path())));
        // No draft owner yet: nothing to protect.
        assert!(!owner_mismatch(None, AdvisorScope::User, None));
        // The Save the banner offers carries the draft's owner.
        let mut actions = Vec::new();
        let (scope, project) = st.key.clone().expect("owner");
        request_save(&mut st, scope, project, &mut actions);
        assert!(matches!(
            actions.as_slice(),
            [AdvisorAction::Save { scope: AdvisorScope::Project, project: Some(p), .. }] if *p == a
        ));
        // A live session gets the document only when it is the draft's own project (or user).
        let b = Path::new("/work/b");
        assert!(apply_to_active(
            AdvisorScope::Project,
            Some(a.as_path()),
            Some(a.as_path())
        ));
        assert!(!apply_to_active(
            AdvisorScope::Project,
            Some(a.as_path()),
            Some(b)
        ));
        assert!(!apply_to_active(
            AdvisorScope::Project,
            Some(a.as_path()),
            None
        ));
        assert!(apply_to_active(AdvisorScope::User, None, Some(b)));
    }

    #[test]
    fn a_save_reply_leaves_edits_made_while_it_ran_unsaved() {
        let mut st = AdvisorState {
            key: Some((AdvisorScope::User, None)),
            draft: Some(Draft::from_doc(full())),
            ..AdvisorState::default()
        };
        if let Some(d) = &mut st.draft {
            d.touched = true;
        }
        send(&mut st, AdvisorScope::User, None);
        assert!(st.saving);
        // The user keeps typing while omp writes the file.
        if let Some(d) = &mut st.draft {
            d.instructions = "Typed during the save".into();
        }
        st.saved(Ok("Saved".into()));
        assert!(st.unsaved(), "the newer edit is not marked saved");
        assert!(st.key.is_some(), "and the draft is not reloaded over");
        assert_eq!(
            st.draft.as_ref().map(|d| d.instructions.as_str()),
            Some("Typed during the save")
        );
        assert!(matches!(st.note, Some(Note::Saved(_))));
        // Saving that newer state then settles normally.
        send(&mut st, AdvisorScope::User, None);
        st.saved(Ok("Saved".into()));
        assert!(!st.unsaved());
        assert!(st.key.is_none());
    }
}

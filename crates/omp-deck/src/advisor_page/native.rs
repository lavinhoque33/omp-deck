//! What a native host shows and does for Settings → Advisor: the same draft, validation, save and
//! delete rules as the egui page (`super::show`), without any egui.

use std::path::{Path, PathBuf};

use deck_core::omp::AdvisorScope;

use super::{
    AdvisorAction, AdvisorState, Draft, EntryDraft, Load, REVIEW_MODES, SCOPES, SYNC_BACKLOG,
    TOOLS, begin_save, chip_text, issue_lines, level_of, owner_label, owner_mismatch, parse_count,
    request_save,
};
use crate::agent_config::AgentsAction;
use crate::agent_config::native::ModelPick;
use crate::model_picker::{self, ModelsCache};

/// A dropdown field of an advisor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    ReviewMode,
    SyncBacklog,
    Scope,
}

impl Choice {
    pub fn options(self) -> &'static [&'static str] {
        match self {
            Choice::ReviewMode => &REVIEW_MODES,
            Choice::SyncBacklog => &SYNC_BACKLOG,
            Choice::Scope => &SCOPES,
        }
    }
}

/// An optional yes / no field of an advisor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    Enabled,
    Reasoning,
}

/// A text field of an advisor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Text {
    Name,
    Interval,
    MaxNotes,
    Instructions,
}

pub struct ToolView {
    pub name: String,
    pub on: bool,
    /// Not one of omp's tools (kept, but omp may drop it).
    pub extra: bool,
}

pub struct EntryView<'a> {
    pub index: usize,
    pub uid: u64,
    pub open: bool,
    pub draft: &'a EntryDraft,
    pub title: String,
    /// What the model chip says.
    pub model: String,
    /// The selector and level the model dropdown marks.
    pub current: Option<String>,
    pub level: Option<String>,
    pub interval_invalid: bool,
    pub notes_invalid: bool,
    /// omp's default tool list applies.
    pub tools_default: bool,
    /// Every built-in tool (and unknown extras) with its state; empty for the default list.
    pub tools: Vec<ToolView>,
}

pub struct Foreign {
    pub theirs: String,
    pub ours: String,
}

pub struct DeleteView {
    pub scope: AdvisorScope,
    pub path: String,
}

pub struct AdvisorView<'a> {
    /// `advisor.enabled` as omp's catalog has it.
    pub enabled: Option<bool>,
    /// The document shown (the owner of the draft).
    pub scope: AdvisorScope,
    pub has_project: bool,
    pub dirty: bool,
    pub loading: bool,
    pub saving: bool,
    pub load_error: Option<&'a str>,
    /// A document is loaded and editable.
    pub ready: bool,
    pub path: Option<String>,
    /// The file does not exist yet.
    pub new_file: bool,
    pub warnings: &'a [String],
    pub foreign: Option<Foreign>,
    /// `(is error, text)` of the last validation and save.
    pub issues: Vec<(bool, String)>,
    pub live_tab: bool,
    pub instructions: &'a str,
    pub max_notes: &'a str,
    pub max_notes_invalid: bool,
    pub advisors: Vec<EntryView<'a>>,
    pub confirm_delete: Option<DeleteView>,
}

impl AdvisorState {
    /// The document the page edits: the draft's own file while it has unsaved changes for
    /// another one, else the active tab's.
    fn native_owner(&self, project: Option<&Path>) -> (AdvisorScope, Option<PathBuf>, bool) {
        let want = self.effective_scope(project);
        let foreign = self.unsaved() && owner_mismatch(self.key.as_ref(), want, project);
        match &self.key {
            Some((s, p)) if foreign => (*s, p.clone(), true),
            _ => (want, project.map(Path::to_path_buf), false),
        }
    }

    /// Per frame: the read the page owes (first visit, another project or scope, a reread).
    pub fn native_pump(&mut self, project: Option<&Path>) -> Option<AdvisorAction> {
        let want = self.effective_scope(project);
        let current = self.key.as_ref().map(|(s, p)| (*s, p.as_deref()));
        if current != Some((want, project)) && !self.unsaved() {
            self.key = Some((want, project.map(Path::to_path_buf)));
            self.load = Load::Loading;
            return Some(AdvisorAction::Load { scope: want });
        }
        None
    }

    /// The reread button (refused while there are unsaved changes) and the retry of a failure.
    pub fn native_reread(&mut self) {
        if self.unsaved() {
            self.problem = Some("Save or revert your changes before rereading".into());
        } else {
            self.key = None;
        }
    }

    pub fn native_set_scope(&mut self, scope: AdvisorScope, has_project: bool) {
        if has_project && !self.unsaved() {
            self.scope = scope;
            self.note = None;
        }
    }

    pub fn native_set_shared(&mut self, instructions: Option<&str>, max_notes: Option<&str>) {
        let Some(d) = &mut self.draft else { return };
        if let Some(t) = instructions
            && d.instructions != t
        {
            d.instructions = t.to_owned();
            d.touched = true;
        }
        if let Some(t) = max_notes
            && d.max_notes != t
        {
            d.max_notes = t.to_owned();
            d.touched = true;
        }
    }

    pub fn native_set_text(&mut self, index: usize, field: Text, text: &str) {
        let Some(d) = &mut self.draft else { return };
        let Some(a) = d.advisors.get_mut(index) else {
            return;
        };
        let slot = match field {
            Text::Name => &mut a.name,
            Text::Interval => &mut a.review_interval,
            Text::MaxNotes => &mut a.max_notes,
            Text::Instructions => &mut a.instructions,
        };
        if *slot != text {
            *slot = text.to_owned();
            d.touched = true;
        }
    }

    pub fn native_set_choice(&mut self, index: usize, field: Choice, value: Option<&str>) {
        let Some(d) = &mut self.draft else { return };
        let Some(a) = d.advisors.get_mut(index) else {
            return;
        };
        let slot = match field {
            Choice::ReviewMode => &mut a.review_mode,
            Choice::SyncBacklog => &mut a.sync_backlog,
            Choice::Scope => &mut a.scope,
        };
        if slot.as_deref() != value {
            *slot = value.map(str::to_owned);
            d.touched = true;
        }
    }

    pub fn native_set_flag(&mut self, index: usize, field: Flag, value: Option<bool>) {
        let Some(d) = &mut self.draft else { return };
        let Some(a) = d.advisors.get_mut(index) else {
            return;
        };
        let slot = match field {
            Flag::Enabled => &mut a.enabled,
            Flag::Reasoning => &mut a.include_reasoning,
        };
        if *slot != value {
            *slot = value;
            d.touched = true;
        }
    }

    /// "omp's default tools": off switches to an explicit read, grep, glob list.
    pub fn native_tools_default(&mut self, index: usize, default: bool) {
        let Some(d) = &mut self.draft else { return };
        let Some(a) = d.advisors.get_mut(index) else {
            return;
        };
        if a.tools.is_none() == default {
            return;
        }
        a.tools = if default {
            None
        } else {
            Some(vec!["read".into(), "grep".into(), "glob".into()])
        };
        d.touched = true;
    }

    pub fn native_tool(&mut self, index: usize, tool: &str, on: bool) {
        let Some(d) = &mut self.draft else { return };
        let Some(a) = d.advisors.get_mut(index) else {
            return;
        };
        if a.tools.is_some() {
            a.set_tool(tool, on);
            d.touched = true;
        }
    }

    pub fn native_pick_model(&mut self, index: usize, pick: ModelPick, models: &ModelsCache) {
        let Some(d) = &mut self.draft else { return };
        let Some(a) = d.advisors.get_mut(index) else {
            return;
        };
        match pick {
            ModelPick::Switch { selector, level } => {
                let level = level.or_else(|| {
                    models
                        .get(&selector)
                        .and_then(|m| model_picker::level_for_switch(m, level_of(a)))
                });
                a.model = Some(match level {
                    Some(l) => format!("{selector}:{l}"),
                    None => selector,
                });
            }
            ModelPick::Effort(level) => {
                let current = current_of(a).0;
                let Some(s) = current else { return };
                a.model = Some(format!("{s}:{level}"));
            }
            ModelPick::Clear => {
                if a.model.take().is_none() {
                    return;
                }
            }
        }
        d.touched = true;
    }

    pub fn native_toggle_entry(&mut self, index: usize) {
        if let Some(a) = self.draft.as_mut().and_then(|d| d.advisors.get_mut(index)) {
            a.open = !a.open;
        }
    }

    pub fn native_add(&mut self) {
        if let Some(d) = &mut self.draft {
            d.add_advisor();
        }
    }

    pub fn native_remove(&mut self, index: usize) {
        if let Some(d) = &mut self.draft {
            d.remove_advisor(index);
        }
    }

    /// The Save button (also the foreign banner's): validate, then save or confirm a delete.
    pub fn native_save(&mut self, project: Option<&Path>) -> Option<AdvisorAction> {
        if self.saving || self.draft.is_none() {
            return None;
        }
        let (scope, owner, _) = self.native_owner(project);
        let mut actions = Vec::new();
        request_save(self, scope, owner, &mut actions);
        actions.pop()
    }

    pub fn native_revert(&mut self) {
        if self.saving || !self.unsaved() {
            return;
        }
        if let Some(d) = self.draft.take() {
            self.draft = Some(Draft::from_doc(d.base));
            self.problem = None;
            self.note = None;
        }
    }

    /// Drops the draft of a file the active tab no longer shows, and loads the shown one.
    pub fn native_discard(&mut self) {
        if self.saving {
            return;
        }
        self.draft = None;
        self.key = None;
        self.problem = None;
        self.note = None;
        self.confirm_delete = None;
    }

    pub fn native_confirm_delete(&mut self, project: Option<&Path>) -> Option<AdvisorAction> {
        let (scope, owner, _) = self.native_owner(project);
        let doc = self.confirm_delete.take()?;
        let mut actions = Vec::new();
        begin_save(self, scope, owner, doc, &mut actions);
        actions.pop()
    }

    pub fn native_cancel_delete(&mut self) {
        self.confirm_delete = None;
    }

    pub fn native_copy_path(&self) -> Option<AdvisorAction> {
        let path = self.draft.as_ref()?.base.path.as_ref()?;
        Some(AdvisorAction::Models(AgentsAction::CopyPath(
            path.display().to_string(),
        )))
    }

    pub fn native_view<'a>(
        &'a self,
        project: Option<&Path>,
        enabled: Option<bool>,
        live_tab: bool,
        models: &ModelsCache,
    ) -> AdvisorView<'a> {
        let want = self.effective_scope(project);
        let (scope, owner, foreign) = self.native_owner(project);
        let draft = self.draft.as_ref();
        let loading = matches!(self.load, Load::Loading);
        let advisors = draft.map_or_else(Vec::new, |d| {
            d.advisors
                .iter()
                .enumerate()
                .map(|(index, a)| {
                    let (current, level) = current_of(a);
                    let tools_default = a.tools.is_none();
                    let tools = if a.open && !tools_default {
                        let extras: Vec<&str> = a
                            .tools
                            .iter()
                            .flatten()
                            .map(String::as_str)
                            .filter(|t| !TOOLS.contains(t))
                            .collect();
                        TOOLS
                            .iter()
                            .copied()
                            .chain(extras)
                            .map(|name| ToolView {
                                name: name.to_owned(),
                                on: a.tools.iter().flatten().any(|t| t == name),
                                extra: !TOOLS.contains(&name),
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    EntryView {
                        index,
                        uid: a.uid,
                        open: a.open,
                        draft: a,
                        title: if a.name.trim().is_empty() {
                            "New advisor".to_owned()
                        } else {
                            a.name.clone()
                        },
                        model: chip_text(a.model.as_deref(), models),
                        current,
                        level,
                        interval_invalid: parse_count(&a.review_interval, "").is_err(),
                        notes_invalid: parse_count(&a.max_notes, "").is_err(),
                        tools_default,
                        tools,
                    }
                })
                .collect()
        });
        AdvisorView {
            enabled,
            scope,
            has_project: project.is_some(),
            dirty: self.unsaved(),
            loading,
            saving: self.saving,
            load_error: match &self.load {
                Load::Failed(e) => Some(e.as_str()),
                _ => None,
            },
            ready: draft.is_some() && !matches!(self.load, Load::Failed(_)),
            path: draft
                .and_then(|d| d.base.path.as_deref())
                .map(|p| p.display().to_string()),
            new_file: draft.is_some_and(|d| !d.had_content()),
            warnings: draft.map_or(&[][..], |d| d.base.warnings.as_slice()),
            foreign: foreign.then(|| Foreign {
                theirs: owner_label(scope, owner.as_deref()),
                ours: owner_label(want, project),
            }),
            issues: issue_lines(self),
            live_tab,
            instructions: draft.map_or("", |d| d.instructions.as_str()),
            max_notes: draft.map_or("", |d| d.max_notes.as_str()),
            max_notes_invalid: draft.is_some_and(|d| parse_count(&d.max_notes, "").is_err()),
            advisors,
            confirm_delete: self.confirm_delete.as_ref().map(|_| DeleteView {
                scope,
                path: draft
                    .and_then(|d| d.base.path.as_ref())
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "WATCHDOG.yml".to_owned()),
            }),
        }
    }
}

/// The selector and level a model dropdown marks for the advisor's model (none for a role or a
/// fallback list).
fn current_of(a: &EntryDraft) -> (Option<String>, Option<String>) {
    use crate::omp_settings::split_level;
    match a.model.as_deref() {
        Some(m) if !m.contains(',') && !m.starts_with('@') && !m.starts_with("pi/") => {
            let (s, l) = split_level(m);
            (Some(s.to_owned()), l.map(str::to_owned))
        }
        _ => (None, None),
    }
}

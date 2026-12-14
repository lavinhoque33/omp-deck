//! What a native host shows and does for Settings → Agents: the same state, drafts, guards and
//! [`AgentsAction`]s as the egui page (`super::show`), without any egui. Views borrow the state;
//! every change returns the action the app runs over the gateway (or changes only the state).

use std::path::Path;

use deck_core::agent_defs::{AgentFile, DISABLED_KEY, Edit, NewAgent, OVERRIDES_KEY, Scope};
use deck_core::sessions::abbreviate_home;

use super::create::{self, CreateDialog};
use super::{
    AgentsAction, AgentsState, ChipLabel, Draft, Listing, Part, chip_label, delete_ask, model_for,
    scope_title,
};
use crate::model_picker::{ModelsCache, PickerAction};
use crate::omp_settings::split_level;

/// What a model dropdown choice asks for (shared by the agent and advisor editors).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelPick {
    Switch {
        selector: String,
        level: Option<String>,
    },
    /// Keep the model, change the thinking level.
    Effort(String),
    /// Remove the model (agents: run on the session's model / omp's default).
    Clear,
}

impl ModelPick {
    pub(crate) fn picker_action(&self) -> Option<PickerAction> {
        match self {
            ModelPick::Switch { selector, level } => Some(PickerAction::Switch {
                selector: selector.clone(),
                level: level.clone(),
            }),
            ModelPick::Effort(level) => Some(PickerAction::Effort(level.clone())),
            ModelPick::Clear => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Weak,
    Info,
    Danger,
}

/// The model chip of an agent: what it shows, and the selector the dropdown marks.
#[derive(Clone, Debug)]
pub struct ModelChip {
    pub name: String,
    pub level: Option<String>,
    pub tip: String,
    pub current: Option<String>,
    /// A model is set (an override for a built-in).
    pub set: bool,
}

fn chip(label: ChipLabel, set: bool) -> ModelChip {
    ModelChip {
        name: label.name,
        level: label.level,
        tip: label.tip,
        current: label.current,
        set,
    }
}

pub struct AgentRow<'a> {
    pub path: &'a Path,
    pub name: &'a str,
    /// The model line (an override of omp's config, the file's model or "session model").
    pub sub: String,
    pub selected: bool,
    pub dirty: bool,
    pub disabled: bool,
    pub overridden: bool,
    pub replaced: bool,
    pub issue: bool,
    /// Drawn dim: unusable, disabled or replaced everywhere.
    pub muted: bool,
    pub tip: String,
}

pub struct AgentGroup<'a> {
    pub scope: Scope,
    pub title: String,
    /// The folder, or "omp's own · read-only".
    pub caption: String,
    pub dir: &'a Path,
    /// Why the folder could not be listed.
    pub error: Option<String>,
    /// Nothing is defined here yet.
    pub empty: bool,
    /// The create dialog's target index for a "new agent here" button.
    pub create_target: Option<usize>,
    /// The folder exists and can be opened.
    pub openable: bool,
    pub rows: Vec<AgentRow<'a>>,
}

pub struct CustomizeTarget {
    pub index: usize,
    pub label: String,
    pub tip: String,
    /// The target already defines this agent.
    pub taken: bool,
}

pub struct Replaced<'a> {
    pub path: &'a Path,
    pub text: String,
}

pub struct PromptView<'a> {
    /// The draft text (what the editor shows).
    pub text: &'a str,
    pub dirty: bool,
    pub saving: bool,
    /// The file changed on disk under unsaved edits.
    pub disk_changed: bool,
}

pub struct AgentDetail<'a> {
    pub path: &'a Path,
    pub name: String,
    pub builtin: bool,
    pub scope: Scope,
    pub scope_title: String,
    pub description: Option<&'a str>,
    /// The file, home-abbreviated.
    pub location: String,
    pub issue: Option<String>,
    /// The last failed edit, worded for a banner.
    pub failure: Option<String>,
    pub disabled: bool,
    /// `Some(enabled)` once omp's agent settings are known.
    pub enabled: Option<bool>,
    pub setting_busy: bool,
    pub relation: Option<&'a str>,
    pub replaced: Option<Replaced<'a>>,
    pub overridden: Option<String>,
    pub settings_error: Option<&'a str>,
    pub model: ModelChip,
    pub model_editable: bool,
    pub model_hint: String,
    pub busy: Option<Part>,
    /// The file's system prompt as on disk (the built-in's read-only text).
    pub body: &'a str,
    /// Editable prompt of a definition file.
    pub prompt: Option<PromptView<'a>>,
    pub customize: Vec<CustomizeTarget>,
    pub customizing: bool,
    /// A file with no edit in flight can be deleted.
    pub deletable: bool,
}

pub struct TargetView {
    pub label: String,
    pub tip: String,
}

pub struct CreateView<'a> {
    pub targets: Vec<TargetView>,
    pub target: usize,
    pub note: String,
    pub tone: Tone,
    pub location_hint: &'static str,
    pub can_create: bool,
    pub busy: bool,
    pub error: Option<&'a str>,
}

pub struct DeleteView {
    pub title: String,
    pub body: String,
}

pub struct AgentsView<'a> {
    pub loading: bool,
    /// The load failed (the whole page, or a banner once something is listed).
    pub error: Option<&'a str>,
    /// Definitions are listed.
    pub ready: bool,
    pub filter: &'a str,
    pub groups: Vec<AgentGroup<'a>>,
    pub detail: Option<AgentDetail<'a>>,
    pub create: Option<CreateView<'a>>,
    pub delete: Option<DeleteView>,
}

impl AgentsState {
    /// Per frame: the load the page owes (first visit, a reread request).
    pub fn native_pump(&mut self) -> Option<AgentsAction> {
        let first = self.listing.is_none() && self.load_error.is_none();
        ((self.want_load || first) && !self.loading).then(|| {
            self.want_load = false;
            self.loading = true;
            AgentsAction::Load
        })
    }

    pub fn native_reload(&mut self) {
        self.want_load = true;
    }

    pub fn native_select(&mut self, path: &Path) {
        if self.selected.as_deref() != Some(path) {
            self.selected = Some(path.to_path_buf());
        }
    }

    pub fn native_filter(&mut self, text: &str) {
        if self.filter != text {
            self.filter = text.to_owned();
        }
    }

    /// The selected definition file gets its prompt draft (as the egui editor does on draw).
    pub fn native_ensure_draft(&mut self) {
        let (Some(path), Some(listing)) = (&self.selected, &self.listing) else {
            return;
        };
        let Some(file) = listing.file(path) else {
            return;
        };
        if listing
            .dir_of(path)
            .is_some_and(|d| d.scope != Scope::Bundled)
        {
            self.drafts
                .entry(path.clone())
                .or_insert_with(|| Draft::of(file));
        }
    }

    /// The editor's text, mirrored into the selected file's draft.
    pub fn native_draft_text(&mut self, text: &str) {
        if let Some(path) = &self.selected
            && let Some(d) = self.drafts.get_mut(path)
            && d.text != text
        {
            d.text = text.to_owned();
        }
    }

    pub fn native_save_prompt(&mut self) -> Option<AgentsAction> {
        let path = self.selected.clone()?;
        let saving = self
            .busy
            .as_ref()
            .is_some_and(|(p, part)| *p == path && *part == Part::Body);
        let d = self.drafts.get(&path)?;
        if !d.dirty() || saving || d.disk_revision.is_some() {
            return None;
        }
        let action = AgentsAction::Edit {
            path: path.clone(),
            revision: d.base_revision.clone(),
            edit: Edit::Body(d.text.trim().to_owned()),
        };
        self.busy = Some((path, Part::Body));
        Some(action)
    }

    fn selected_file(&self) -> Option<&AgentFile> {
        self.listing.as_ref()?.file(self.selected.as_deref()?)
    }

    pub fn native_revert_prompt(&mut self) {
        if let Some(path) = self.selected.clone()
            && let Some(file) = self.listing.as_ref().and_then(|l| l.file(&path))
        {
            self.drafts.insert(path, Draft::of(file));
        }
    }

    /// "Keep my edits" after the file changed on disk: the draft follows the disk's revision.
    pub fn native_keep_edits(&mut self) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        let Some(file) = self.listing.as_ref().and_then(|l| l.file(&path)) else {
            return;
        };
        if let Some(d) = self.drafts.get_mut(&path)
            && let Some(disk) = d.disk_revision.take()
        {
            d.base_revision = disk;
            d.base_body = file.body.clone();
        }
    }

    pub fn native_dismiss_failure(&mut self) {
        self.failure = None;
    }

    pub fn native_ask_delete(&mut self) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        let busy = self.busy.as_ref().is_some_and(|(p, _)| *p == path);
        let Some(listing) = &self.listing else {
            return;
        };
        let Some(file) = listing.file(&path) else {
            return;
        };
        if busy
            || listing
                .dir_of(&path)
                .is_none_or(|d| d.scope == Scope::Bundled)
        {
            return;
        }
        self.ask_delete = Some(delete_ask(file, listing));
    }

    pub fn native_cancel_delete(&mut self) {
        self.ask_delete = None;
    }

    pub fn native_confirm_delete(&mut self) -> Option<AgentsAction> {
        let ask = self.ask_delete.take()?;
        self.deleting = Some((ask.path.clone(), ask.then));
        Some(AgentsAction::Delete {
            path: ask.path,
            revision: ask.revision,
            name: ask.name,
        })
    }

    /// The `task.disabledAgents` switch of the selected agent.
    pub fn native_set_enabled(&mut self, on: bool) -> Option<AgentsAction> {
        if self.setting_busy {
            return None;
        }
        let listing = self.listing.as_ref()?;
        let name = self.selected_file()?.loaded_name()?;
        let settings = listing.settings()?;
        if on != settings.is_disabled(name) {
            return None;
        }
        let action = AgentsAction::SetSetting {
            key: DISABLED_KEY,
            value: settings.disabled_with(name, !on),
            done: format!("{} {name}", if on { "Enabled" } else { "Disabled" }),
        };
        self.setting_busy = true;
        Some(action)
    }

    pub fn native_remove_override(&mut self) -> Option<AgentsAction> {
        if self.setting_busy {
            return None;
        }
        let listing = self.listing.as_ref()?;
        let name = self.selected_file()?.loaded_name()?;
        let settings = listing.settings()?;
        settings.override_for(name)?;
        let action = AgentsAction::SetSetting {
            key: OVERRIDES_KEY,
            value: settings.overrides_with(name, None),
            done: format!("Removed the model override of {name}"),
        };
        self.setting_busy = true;
        Some(action)
    }

    /// A model dropdown choice for the selected agent: a definition file's `model`, or a
    /// built-in's override in omp's config.
    pub fn native_pick(&mut self, pick: ModelPick, models: &ModelsCache) -> Option<AgentsAction> {
        let path = self.selected.clone()?;
        let listing = self.listing.as_ref()?;
        let file = listing.file(&path)?;
        let settings = listing.settings();
        let builtin = listing
            .dir_of(&path)
            .is_some_and(|d| d.scope == Scope::Bundled);
        if builtin {
            let name = file.loaded_name()?;
            let settings = settings?;
            if self.setting_busy {
                return None;
            }
            let overridden = settings.override_for(name);
            let effective = overridden.as_deref().or(file.model.as_deref());
            let label = chip_label(
                effective,
                file.thinking_level.as_deref(),
                models,
                Some(settings),
            );
            let level = effective
                .and_then(|m| split_level(m).1)
                .or(file.thinking_level.as_deref());
            let write: Option<Option<String>> = match &pick {
                ModelPick::Clear => overridden.is_some().then_some(None),
                other => other
                    .picker_action()
                    .and_then(|a| model_for(&a, label.current.as_deref(), level, models))
                    .filter(|m| overridden.as_deref() != Some(m.as_str()))
                    .map(Some),
            };
            let model = write?;
            let action = AgentsAction::SetSetting {
                key: OVERRIDES_KEY,
                value: settings.overrides_with(name, model.as_deref()),
                done: match &model {
                    Some(m) => format!("{name} now runs on {m}"),
                    None => format!("{name} is back on omp's default model"),
                },
            };
            self.setting_busy = true;
            return Some(action);
        }
        let busy = self.busy.as_ref().is_some_and(|(p, _)| *p == path);
        if !file.frontmatter || busy {
            return None;
        }
        let label = chip_label(
            file.model.as_deref(),
            file.thinking_level.as_deref(),
            models,
            settings,
        );
        let level = file
            .model
            .as_deref()
            .and_then(|m| split_level(m).1)
            .or(file.thinking_level.as_deref());
        let edit: Option<String> = match &pick {
            ModelPick::Clear => {
                file.model.as_ref()?;
                None
            }
            other => Some(
                other
                    .picker_action()
                    .and_then(|a| model_for(&a, label.current.as_deref(), level, models))
                    .filter(|m| file.model.as_deref() != Some(m.as_str()))?,
            ),
        };
        let action = AgentsAction::Edit {
            path: path.clone(),
            revision: file.revision.clone(),
            edit: Edit::Model(edit),
        };
        self.busy = Some((path, Part::Model));
        Some(action)
    }

    /// "Customize": copy the selected built-in into target `index` of the create dialog's list.
    pub fn native_customize(&mut self, index: usize) -> Option<AgentsAction> {
        if self.customizing.is_some() {
            return None;
        }
        let path = self.selected.clone()?;
        let listing = self.listing.as_ref()?;
        let name = listing.file(&path)?.loaded_name()?;
        if listing
            .dir_of(&path)
            .is_none_or(|d| d.scope != Scope::Bundled)
        {
            return None;
        }
        let target = listing.targets.get(index)?;
        if create::existing(&listing.catalog, &target.dir, name).is_some() {
            return None;
        }
        let action = AgentsAction::Customize {
            dir: target.dir.clone(),
            name: name.to_owned(),
        };
        self.customizing = Some(path);
        Some(action)
    }

    // ------------------------------------------------------------- new agent

    pub fn native_new(&mut self, target: usize) {
        if self.listing.is_some() && self.create.is_none() {
            self.create = Some(CreateDialog::new(target));
        }
    }

    pub fn native_create_fields(&mut self, name: &str, description: &str, body: &str) {
        if let Some(d) = &mut self.create {
            if d.name != name {
                d.name = name.to_owned();
            }
            if d.description != description {
                d.description = description.to_owned();
            }
            if d.body != body {
                d.body = body.to_owned();
            }
        }
    }

    pub fn native_create_target(&mut self, index: usize) {
        if let (Some(d), Some(l)) = (&mut self.create, &self.listing)
            && index < l.targets.len()
        {
            d.target = index;
        }
    }

    pub fn native_create_cancel(&mut self) {
        if self.create.as_ref().is_some_and(|d| !d.busy) {
            self.create = None;
        }
    }

    pub fn native_create_open(&self) -> bool {
        self.create.is_some()
    }

    pub fn native_create_submit(&mut self) -> Option<AgentsAction> {
        let listing = self.listing.as_ref()?;
        let d = self.create.as_mut()?;
        let name = d.name.trim().to_owned();
        let target = listing.targets.get(d.target);
        if create::name_check(&name, target, &listing.catalog).is_err()
            || d.description.trim().is_empty()
            || d.busy
        {
            return None;
        }
        let target = target?;
        d.busy = true;
        d.error = None;
        Some(AgentsAction::Create {
            dir: target.dir.clone(),
            agent: NewAgent {
                name,
                description: d.description.trim().to_owned(),
                model: None,
                body: d.body.trim().to_owned(),
            },
        })
    }

    // ------------------------------------------------------------- view

    pub fn native_view<'a>(&'a self, models: &ModelsCache) -> AgentsView<'a> {
        let Some(listing) = &self.listing else {
            return AgentsView {
                loading: self.loading,
                error: self.load_error.as_deref(),
                ready: false,
                filter: &self.filter,
                groups: Vec::new(),
                detail: None,
                create: None,
                delete: None,
            };
        };
        let settings = listing.settings();
        let words: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut groups = Vec::new();
        for (di, dir) in listing.catalog.dirs.iter().enumerate() {
            let shown: Vec<_> = listing
                .entries
                .iter()
                .filter(|e| e.dir == di)
                .filter(|e| words.iter().all(|w| e.haystack.contains(w.as_str())))
                .collect();
            if !words.is_empty() && shown.is_empty() {
                continue;
            }
            let rows = shown
                .into_iter()
                .map(|e| {
                    let file = &dir.agents[e.idx];
                    let name = file.loaded_name();
                    let disabled = settings.is_some_and(|s| name.is_some_and(|n| s.is_disabled(n)));
                    let overridden = settings.and_then(|s| name.and_then(|n| s.override_for(n)));
                    let dirty = self.drafts.get(&file.path).is_some_and(Draft::dirty);
                    let replaced_everywhere = e.replaced_by.as_ref().is_some_and(|(_, all)| *all);
                    let mut tip = if deck_core::agent_defs::is_bundled(&file.path) {
                        "omp's built-in agent".to_owned()
                    } else {
                        file.path.display().to_string()
                    };
                    if let Some(i) = &file.issue {
                        tip.push_str(&format!("\nomp skips this file: {}", i.describe()));
                    }
                    if disabled {
                        tip.push_str("\nDisabled in omp (task.disabledAgents)");
                    }
                    if let Some(o) = &overridden {
                        tip.push_str(&format!("\nModel overridden in omp's config: {o}"));
                    }
                    if let Some(r) = &e.relation {
                        tip.push('\n');
                        tip.push_str(r);
                    }
                    if dirty {
                        tip.push_str("\nUnsaved prompt edits");
                    }
                    AgentRow {
                        path: &file.path,
                        name: &e.name,
                        sub: overridden.clone().unwrap_or_else(|| {
                            file.model
                                .clone()
                                .unwrap_or_else(|| "session model".to_owned())
                        }),
                        selected: self.selected.as_deref() == Some(file.path.as_path()),
                        dirty,
                        disabled,
                        overridden: overridden.is_some(),
                        replaced: e.replaced_by.is_some(),
                        issue: file.issue.is_some(),
                        muted: file.issue.is_some() || disabled || replaced_everywhere,
                        tip,
                    }
                })
                .collect();
            let error = dir.error.as_ref().map(|e| match dir.scope {
                Scope::Bundled => format!("omp did not list them: {e}"),
                _ => e.clone(),
            });
            groups.push(AgentGroup {
                scope: dir.scope,
                title: scope_title(dir),
                caption: match dir.scope {
                    Scope::Bundled => "omp's own · read-only".to_owned(),
                    _ => abbreviate_home(&dir.dir),
                },
                dir: &dir.dir,
                empty: error.is_none() && dir.agents.is_empty(),
                error,
                create_target: listing.targets.iter().position(|t| t.dir == dir.dir),
                openable: dir.scope != Scope::Bundled && dir.dir.is_dir(),
                rows,
            });
        }
        let detail = self
            .selected
            .as_deref()
            .and_then(|p| listing.file(p))
            .map(|f| self.detail(listing, f, models));
        AgentsView {
            loading: self.loading,
            error: self.load_error.as_deref(),
            ready: true,
            filter: &self.filter,
            groups,
            detail,
            create: self.create.as_ref().map(|d| create_view(d, listing)),
            delete: self.ask_delete.as_ref().map(|ask| DeleteView {
                title: format!("Delete {}?", ask.name),
                body: format!("Deletes {}. {}", abbreviate_home(&ask.path), ask.after),
            }),
        }
    }

    fn detail<'a>(
        &'a self,
        listing: &'a Listing,
        file: &'a AgentFile,
        models: &ModelsCache,
    ) -> AgentDetail<'a> {
        let settings = listing.settings();
        let name = file.loaded_name();
        let disabled = settings.is_some_and(|s| name.is_some_and(|n| s.is_disabled(n)));
        let overridden = settings.and_then(|s| name.and_then(|n| s.override_for(n)));
        let dir = listing.dir_of(&file.path);
        let scope = dir.map_or(Scope::User, |d| d.scope);
        let builtin = scope == Scope::Bundled;
        let entry = listing.entry(&file.path);
        let busy = self
            .busy
            .as_ref()
            .filter(|(p, _)| *p == file.path)
            .map(|(_, part)| *part);
        let (model, model_editable, model_hint) = if builtin {
            let effective = overridden.as_deref().or(file.model.as_deref());
            let label = chip_label(effective, file.thinking_level.as_deref(), models, settings);
            let default = file.model.as_deref().unwrap_or("the session's model");
            let hint = match &overridden {
                Some(_) => format!(
                    "Overridden in omp's config (task.agentModelOverrides) · omp's default: {default}"
                ),
                None => "omp's default · picking a model overrides it in omp's config".to_owned(),
            };
            (
                chip(label, overridden.is_some()),
                settings.is_some() && !self.setting_busy,
                hint,
            )
        } else {
            let label = chip_label(
                file.model.as_deref(),
                file.thinking_level.as_deref(),
                models,
                settings,
            );
            let hint = if !file.frontmatter {
                "Add frontmatter (name, description) to set a model".to_owned()
            } else {
                match (&file.model, &file.thinking_level) {
                    (Some(m), Some(t)) if split_level(m).1.is_none() => format!(
                        "Written to the file's model field · thinking {t} from thinkingLevel"
                    ),
                    (None, _) => {
                        "Unset: the agent runs on the model of the session that spawns it".into()
                    }
                    _ => "Written to the file's model field".into(),
                }
            };
            (
                chip(label, file.model.is_some()),
                file.frontmatter && busy.is_none(),
                hint,
            )
        };
        let replaced = entry.and_then(|e| {
            let (by, everywhere) = e.replaced_by.as_ref()?;
            Some(Replaced {
                path: by.as_path(),
                text: if *everywhere {
                    format!(
                        "Your user agent {} replaces this built-in in every session: edit that \
                         file, or delete it to come back to this one.",
                        by.file_name().unwrap_or_default().to_string_lossy()
                    )
                } else {
                    format!("{}.", e.relation.as_deref().unwrap_or_default())
                },
            })
        });
        let customize = match (builtin, name) {
            (true, Some(n)) => listing
                .targets
                .iter()
                .enumerate()
                .map(|(index, t)| {
                    let taken = create::existing(&listing.catalog, &t.dir, n);
                    CustomizeTarget {
                        index,
                        label: match t.scope {
                            Scope::User => "As your user agent".to_owned(),
                            _ => format!("In project {}", t.title),
                        },
                        tip: match taken {
                            Some(f) => {
                                format!("{} already defines {n} there", abbreviate_home(&f.path))
                            }
                            None => abbreviate_home(&t.dir.join(format!("{n}.md"))),
                        },
                        taken: taken.is_some(),
                    }
                })
                .collect(),
            _ => Vec::new(),
        };
        let prompt = (!builtin).then(|| {
            let saving = busy == Some(Part::Body);
            match self.drafts.get(&file.path) {
                Some(d) => PromptView {
                    text: &d.text,
                    dirty: d.dirty(),
                    saving,
                    disk_changed: d.disk_revision.is_some(),
                },
                None => PromptView {
                    text: &file.body,
                    dirty: false,
                    saving,
                    disk_changed: false,
                },
            }
        });
        AgentDetail {
            path: &file.path,
            name: file.display_name(),
            builtin,
            scope,
            scope_title: dir.map(scope_title).unwrap_or_default(),
            description: file.description.as_deref(),
            location: abbreviate_home(&file.path),
            issue: file
                .issue
                .as_ref()
                .map(|i| format!("omp skips this file: {}.", i.describe())),
            failure: self
                .failure
                .as_ref()
                .filter(|(p, _)| *p == file.path)
                .map(|(_, e)| {
                    format!(
                        "{} {e}",
                        if builtin {
                            "Not customized:"
                        } else {
                            "Not saved:"
                        }
                    )
                }),
            disabled,
            enabled: settings.map(|_| !disabled),
            setting_busy: self.setting_busy,
            relation: entry.and_then(|e| e.relation.as_deref()),
            replaced,
            overridden,
            settings_error: match &listing.catalog.settings {
                Some(Err(e)) => Some(e.as_str()),
                _ => None,
            },
            model,
            model_editable,
            model_hint,
            busy,
            body: &file.body,
            prompt,
            customize,
            customizing: self.customizing.as_deref() == Some(file.path.as_path()),
            deletable: !builtin && busy.is_none(),
        }
    }
}

fn create_view<'a>(d: &'a CreateDialog, listing: &'a Listing) -> CreateView<'a> {
    let name = d.name.trim();
    let target = listing.targets.get(d.target);
    let check = create::name_check(name, target, &listing.catalog);
    let (note, tone) = match (&check, name.is_empty()) {
        (_, true) => (
            "Lowercase letters, digits and hyphens: also the file name".to_owned(),
            Tone::Weak,
        ),
        (Err(e), false) => (e.clone(), Tone::Danger),
        (Ok(Some(n)), false) => (n.clone(), Tone::Info),
        (Ok(None), false) => (
            target
                .map(|t| abbreviate_home(&t.dir.join(format!("{name}.md"))))
                .unwrap_or_default(),
            Tone::Weak,
        ),
    };
    CreateView {
        targets: listing
            .targets
            .iter()
            .map(|t| TargetView {
                label: t.label(),
                tip: t.dir.display().to_string(),
            })
            .collect(),
        target: d.target,
        note,
        tone,
        location_hint: match target.map(|t| t.scope) {
            Some(Scope::User) => "Every session can use it",
            Some(_) => "Sessions in this project can use it",
            None => "",
        },
        can_create: check.is_ok() && !d.description.trim().is_empty() && !d.busy,
        busy: d.busy,
        error: d.error.as_deref(),
    }
}

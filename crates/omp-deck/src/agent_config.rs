//! Settings → Agents: the task agents omp offers (see [`deck_core::agent_defs`]): its built-ins,
//! the user's (`<agent dir>/agents`) and each known project's `.omp/agents` (its subfolders' too).
//!
//! - A definition file: its model (the status bar's model dropdown, written to the file's `model`
//!   entry) and system prompt (the file's body) are edited in place; it can be deleted.
//! - A built-in is read-only: its model is overridden in omp's config
//!   (`task.agentModelOverrides`), and "Customize" copies it into the user's or a project's
//!   agents, where the copy replaces it and is edited like any file.
//! - Any agent can be disabled (`task.disabledAgents`); "New agent" writes a new file.
//!
//! Pure UI: state in, [`AgentsAction`]s out; `app/agent_config.rs` runs them over the gateway.
//! Unsaved prompt edits are kept per file while the app runs; a file that changed on disk under
//! them is never overwritten silently (the editor asks which version to keep).

mod create;

pub(crate) mod native;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use deck_core::agent_defs::{
    self, AgentDir, AgentFile, AgentSettings, Catalog, Edit, NewAgent, Scope,
};
use deck_core::sessions::abbreviate_home;
use deck_service::statusfmt::short_model_name;

use self::create::{CreateDialog, Target};
use crate::model_picker::{self, ModelsCache, PickerAction};
use crate::omp_settings::split_level;

#[derive(Debug, PartialEq)]
pub enum AgentsAction {
    /// (Re)read the definitions, the built-ins and omp's agent settings.
    Load,
    Edit {
        path: PathBuf,
        revision: String,
        edit: Edit,
    },
    /// Write one of omp's agent settings (`task.agentModelOverrides`, `task.disabledAgents`)
    /// as `value`; `done` is the notice once written.
    SetSetting {
        key: &'static str,
        value: serde_json::Value,
        done: String,
    },
    /// Write a new definition into `dir`.
    Create {
        dir: PathBuf,
        agent: NewAgent,
    },
    /// Copy omp's built-in `name` into `dir`, where the copy replaces it.
    Customize {
        dir: PathBuf,
        name: String,
    },
    Delete {
        path: PathBuf,
        revision: String,
        name: String,
    },
    /// The model dropdown's own controls: reload the catalog, star a model, filter by provider,
    /// log in to a provider.
    ReloadModels,
    ToggleFavorite(String),
    ModelProvider(Option<String>),
    Login(Option<String>),
    OpenFile(PathBuf),
    OpenFolder(PathBuf),
    CopyPath(String),
}

/// Which part of a file an edit in flight changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Model,
    Body,
}

impl Part {
    pub fn of(edit: &Edit) -> Part {
        match edit {
            Edit::Model(_) => Part::Model,
            Edit::Body(_) => Part::Body,
        }
    }
}

/// A loaded catalog and what the list shows of it (computed once per load or edit).
struct Listing {
    catalog: Catalog,
    entries: Vec<ListEntry>,
    /// Where new and customized agents can go.
    targets: Vec<Target>,
}

struct ListEntry {
    dir: usize,
    idx: usize,
    name: String,
    /// Lowercase name, description, model and file name (the filter's haystack).
    haystack: String,
    /// How it relates to agents of the same name elsewhere.
    relation: Option<String>,
    /// A built-in: the file that replaces it (the user's, else a project's) and whether it
    /// does so in every session (a user file).
    replaced_by: Option<(PathBuf, bool)>,
}

impl Listing {
    fn new(catalog: Catalog) -> Listing {
        let roots: Vec<String> = catalog.dirs.iter().map(scope_title).collect();
        // Who declares which name: (name, dir index, file), in catalog order.
        let declared: Vec<(&str, usize, &Path)> = catalog
            .dirs
            .iter()
            .enumerate()
            .flat_map(|(di, d)| {
                d.agents
                    .iter()
                    .filter_map(move |a| a.loaded_name().map(|n| (n, di, a.path.as_path())))
            })
            .collect();
        let in_scope = |name: &str, scope: Scope| -> Vec<(usize, &Path)> {
            declared
                .iter()
                .filter(|(n, di, _)| *n == name && catalog.dirs[*di].scope == scope)
                .map(|(_, di, p)| (*di, *p))
                .collect()
        };
        let project_titles = |name: &str| {
            in_scope(name, Scope::Project)
                .iter()
                .map(|(di, _)| roots[*di].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut entries = Vec::new();
        for (di, dir) in catalog.dirs.iter().enumerate() {
            for (ai, a) in dir.agents.iter().enumerate() {
                let mut notes = Vec::new();
                let mut replaced_by = None;
                if let Some(name) = a.loaded_name() {
                    let builtin = !in_scope(name, Scope::Bundled).is_empty();
                    match dir.scope {
                        Scope::Project => {
                            if !in_scope(name, Scope::User).is_empty() {
                                notes.push(
                                    "Replaces your user agent of the same name in this project"
                                        .to_owned(),
                                );
                            }
                            if builtin {
                                notes.push(format!(
                                    "Replaces omp's built-in {name} in this project"
                                ));
                            }
                        }
                        Scope::User => {
                            let projects = project_titles(name);
                            if !projects.is_empty() {
                                notes.push(format!(
                                    "A project agent of the same name replaces it in {projects}"
                                ));
                            }
                            if builtin {
                                notes.push(format!("Replaces omp's built-in {name}"));
                            }
                        }
                        Scope::Bundled => {
                            if let Some(&(_, user)) = in_scope(name, Scope::User).first() {
                                notes.push(format!(
                                    "Your user agent {} replaces it",
                                    user.file_name().unwrap_or_default().to_string_lossy()
                                ));
                                replaced_by = Some((user.to_path_buf(), true));
                            } else if let Some(&(_, p)) = in_scope(name, Scope::Project).first() {
                                notes.push(format!(
                                    "A project agent replaces it in {}",
                                    project_titles(name)
                                ));
                                replaced_by = Some((p.to_path_buf(), false));
                            }
                        }
                    }
                }
                let file = a.path.file_name().unwrap_or_default().to_string_lossy();
                let haystack = format!(
                    "{} {} {} {file}{}",
                    a.display_name(),
                    a.description.as_deref().unwrap_or(""),
                    a.model.as_deref().unwrap_or(""),
                    if dir.scope == Scope::Bundled {
                        " built-in"
                    } else {
                        ""
                    },
                )
                .to_lowercase();
                entries.push(ListEntry {
                    dir: di,
                    idx: ai,
                    name: a.display_name(),
                    haystack,
                    relation: (!notes.is_empty()).then(|| notes.join("\n")),
                    replaced_by,
                });
            }
        }
        let targets = create::targets(&catalog);
        Listing {
            catalog,
            entries,
            targets,
        }
    }

    fn file(&self, path: &Path) -> Option<&AgentFile> {
        self.catalog
            .dirs
            .iter()
            .flat_map(|d| &d.agents)
            .find(|a| a.path == path)
    }

    fn dir_of(&self, path: &Path) -> Option<&AgentDir> {
        self.catalog
            .dirs
            .iter()
            .find(|d| d.agents.iter().any(|a| a.path == path))
    }

    fn entry(&self, path: &Path) -> Option<&ListEntry> {
        self.entries
            .iter()
            .find(|e| self.catalog.dirs[e.dir].agents[e.idx].path == path)
    }

    fn settings(&self) -> Option<&AgentSettings> {
        self.catalog.settings.as_ref().and_then(|r| r.as_ref().ok())
    }

    /// The first definition of `scope` that omp loads as `name`.
    fn declaring(&self, scope: Scope, name: &str) -> Option<&AgentFile> {
        self.catalog
            .dirs
            .iter()
            .filter(|d| d.scope == scope)
            .flat_map(|d| &d.agents)
            .find(|a| a.loaded_name() == Some(name))
    }

    /// Swaps in a re-read file (same path), keeping the rest.
    fn replace(self, file: AgentFile) -> Listing {
        let mut catalog = self.catalog;
        if let Some(slot) = catalog
            .dirs
            .iter_mut()
            .flat_map(|d| d.agents.iter_mut())
            .find(|a| a.path == file.path)
        {
            *slot = file;
        }
        Listing::new(catalog)
    }
}

/// `User` / the project folder's name / `Built-in`.
fn scope_title(dir: &AgentDir) -> String {
    match dir.scope {
        Scope::User => "User".to_owned(),
        Scope::Project => dir.root.file_name().map_or_else(
            || abbreviate_home(&dir.root),
            |n| n.to_string_lossy().into_owned(),
        ),
        Scope::Bundled => "Built-in".to_owned(),
    }
}

/// Unsaved prompt edits of one file.
struct Draft {
    text: String,
    /// The body and revision the text was started from (or last saved as).
    base_body: String,
    base_revision: String,
    /// The file changed on disk under unsaved edits: its revision now.
    disk_revision: Option<String>,
}

impl Draft {
    fn of(file: &AgentFile) -> Draft {
        Draft {
            text: file.body.clone(),
            base_body: file.body.clone(),
            base_revision: file.revision.clone(),
            disk_revision: None,
        }
    }

    fn dirty(&self) -> bool {
        self.text.trim() != self.base_body
    }
}

/// A delete waiting for the user's confirmation.
#[derive(Debug)]
struct DeleteAsk {
    path: PathBuf,
    revision: String,
    name: String,
    /// What applies once the file is gone.
    after: String,
    /// The definition to select afterwards (the one that applies again).
    then: Option<PathBuf>,
}

#[derive(Default)]
pub struct AgentsState {
    listing: Option<Listing>,
    loading: bool,
    load_error: Option<String>,
    /// Load on the next draw (the page was opened, or an edit found the file changed).
    want_load: bool,
    selected: Option<PathBuf>,
    /// Select this definition once a load lists it (one just created, or the built-in a
    /// deleted copy gives way to).
    select_after_load: Option<PathBuf>,
    filter: String,
    drafts: HashMap<PathBuf, Draft>,
    /// The file with an edit in flight.
    busy: Option<(PathBuf, Part)>,
    /// The last failed edit: file and message.
    failure: Option<(PathBuf, String)>,
    /// A write to omp's agent settings is in flight.
    setting_busy: bool,
    /// The built-in being copied by "Customize".
    customizing: Option<PathBuf>,
    /// The "New agent" dialog, when open.
    create: Option<CreateDialog>,
    ask_delete: Option<DeleteAsk>,
    /// The file being deleted and the built-in to select afterwards.
    deleting: Option<(PathBuf, Option<PathBuf>)>,
}

impl AgentsState {
    /// The page is being shown (again): reread the files so edits made elsewhere show up.
    pub fn opened(&mut self) {
        self.want_load = true;
    }

    pub fn loaded(&mut self, result: Result<Catalog, String>) {
        self.loading = false;
        let catalog = match result {
            Ok(c) => c,
            Err(e) => {
                self.load_error = Some(e);
                return;
            }
        };
        self.load_error = None;
        let listing = Listing::new(catalog);
        // Clean drafts follow the disk; dirty ones learn that it moved on under them.
        self.drafts.retain(|path, d| match listing.file(path) {
            None => false,
            Some(f) if f.revision == d.base_revision => {
                d.disk_revision = None;
                true
            }
            Some(f) if d.dirty() => {
                d.disk_revision = Some(f.revision.clone());
                true
            }
            Some(_) => false,
        });
        if let Some(p) = self.select_after_load.take()
            && listing.file(&p).is_some()
        {
            self.selected = Some(p);
        }
        if self
            .selected
            .as_deref()
            .is_none_or(|p| listing.file(p).is_none())
        {
            self.selected = listing
                .entries
                .first()
                .map(|e| listing.catalog.dirs[e.dir].agents[e.idx].path.clone());
        }
        self.listing = Some(listing);
    }

    /// An edit of `path` ended; `Ok` carries the file as now on disk.
    pub fn edit_done(&mut self, path: &Path, part: Part, result: Result<AgentFile, String>) {
        if self.busy.as_ref().is_some_and(|(p, _)| p == path) {
            self.busy = None;
        }
        let file = match result {
            Ok(f) => f,
            Err(e) => {
                let changed = agent_defs::is_changed_error(&e);
                if changed {
                    self.want_load = true;
                }
                // A prompt that lost the race gets the "changed on disk" choice after the reread.
                if !(changed && part == Part::Body) {
                    self.failure = Some((path.to_path_buf(), e));
                }
                return;
            }
        };
        if self.failure.as_ref().is_some_and(|(p, _)| p == path) {
            self.failure = None;
        }
        if let Some(d) = self.drafts.get_mut(path) {
            match part {
                Part::Body => {
                    d.base_body = file.body.clone();
                    d.base_revision = file.revision.clone();
                    d.disk_revision = None;
                }
                // The prompt on disk is still the one the draft started from: follow the revision.
                Part::Model if file.body == d.base_body => {
                    d.base_revision = file.revision.clone();
                }
                Part::Model => {}
            }
        }
        self.listing = self.listing.take().map(|l| l.replace(file));
    }

    /// A write to omp's agent settings ended (either way): reread them.
    pub fn setting_done(&mut self) {
        self.setting_busy = false;
        self.want_load = true;
    }

    /// A "New agent" or "Customize" ended; `Ok` carries the new file, selected once listed.
    pub fn created(&mut self, result: Result<AgentFile, String>) {
        let customized = self.customizing.take();
        match result {
            Ok(file) => {
                self.create = None;
                self.select_after_load = Some(file.path);
                self.want_load = true;
            }
            Err(e) => match (&mut self.create, customized) {
                (Some(d), _) if d.busy => {
                    d.busy = false;
                    d.error = Some(e);
                }
                (_, Some(builtin)) => self.failure = Some((builtin, e)),
                _ => {}
            },
        }
    }

    /// A delete of `path` ended.
    pub fn deleted(&mut self, path: &Path, result: Result<(), String>) {
        let then = match self.deleting.take() {
            Some((p, then)) if p == path => then,
            other => {
                self.deleting = other;
                None
            }
        };
        match result {
            Ok(()) => {
                self.drafts.remove(path);
                self.select_after_load = then;
                self.want_load = true;
            }
            Err(e) => {
                if agent_defs::is_changed_error(&e) {
                    self.want_load = true;
                }
                self.failure = Some((path.to_path_buf(), e));
            }
        }
    }

    /// Files with unsaved prompt edits.
    pub fn unsaved(&self) -> usize {
        self.drafts.values().filter(|d| d.dirty()).count()
    }
}

// ------------------------------------------------------------------ models

/// What the model chip shows for a `model` value.
struct ChipLabel {
    name: String,
    level: Option<String>,
    tip: String,
    /// The single catalog-style selector the dropdown marks as current.
    current: Option<String>,
}

/// `roles`: omp's model roles, to say what `@smol` stands for.
fn chip_label(
    model: Option<&str>,
    thinking: Option<&str>,
    models: &ModelsCache,
    roles: Option<&AgentSettings>,
) -> ChipLabel {
    let Some(model) = model else {
        return ChipLabel {
            name: "Session model".to_owned(),
            level: thinking.map(str::to_owned),
            tip: "No model set: the agent runs on the model of the session that spawns it".into(),
            current: None,
        };
    };
    if model.starts_with('@') || model.starts_with("pi/") {
        let role = model.trim_start_matches('@').trim_start_matches("pi/");
        let role = role.split_once(':').map_or(role, |(r, _)| r);
        return match roles.and_then(|s| s.role_model(model)) {
            Some(resolved) => {
                let (selector, level) = split_level(resolved);
                let short = models
                    .get(selector)
                    .map_or(selector, |m| short_model_name(&m.name));
                ChipLabel {
                    name: format!("{model} · {short}"),
                    level: split_level(model)
                        .1
                        .or(thinking)
                        .or(level)
                        .map(str::to_owned),
                    tip: format!(
                        "{model} is omp's {role} model role, now {resolved} \
                         (roles are set in Settings → omp → Model)"
                    ),
                    current: None,
                }
            }
            None => ChipLabel {
                name: model.to_owned(),
                level: split_level(model).1.or(thinking).map(str::to_owned),
                tip: format!("{model} is an omp model role (Settings → omp → Model)"),
                current: None,
            },
        };
    }
    let (selector, level) = split_level(model);
    let name = models
        .get(selector)
        .map_or(selector, |m| short_model_name(&m.name))
        .to_owned();
    ChipLabel {
        name,
        level: level.or(thinking).map(str::to_owned),
        tip: model.to_owned(),
        current: Some(selector.to_owned()),
    }
}

/// The `model` value a dropdown choice writes, `None` when the action is not about the model.
/// A model picked without a staged level keeps the agent's level when the new model has it.
fn model_for(
    action: &PickerAction,
    current: Option<&str>,
    current_level: Option<&str>,
    models: &ModelsCache,
) -> Option<String> {
    match action {
        PickerAction::Switch { selector, level } => {
            let level = level.clone().or_else(|| {
                models
                    .get(selector)
                    .and_then(|m| model_picker::level_for_switch(m, current_level))
            });
            Some(match level {
                Some(l) => format!("{selector}:{l}"),
                None => selector.clone(),
            })
        }
        PickerAction::Effort(level) => current.map(|s| format!("{s}:{level}")),
        _ => None,
    }
}

enum ChainEdit {
    Pick(usize, PickerAction),
    Remove(usize),
    Move(usize, usize),
    Reset,
}

/// Edit one position, preserving the other patterns (including roles and effort suffixes).
/// Outer None means no write; inner None removes the field or built-in override.
fn edit_chain(
    current: Option<&str>,
    thinking: Option<&str>,
    edit: ChainEdit,
    models: &ModelsCache,
) -> Option<Option<String>> {
    let mut entries: Vec<_> = agent_defs::model_patterns(current.unwrap_or_default()).collect();
    let replacement;
    match edit {
        ChainEdit::Reset => return current.map(|_| None),
        ChainEdit::Pick(index, action) if index <= entries.len() => {
            let pattern = entries.get(index).copied();
            let selector = pattern.map(|m| split_level(m).0);
            let level = pattern.and_then(|m| split_level(m).1).or(thinking);
            replacement = model_for(&action, selector, level, models)?;
            if replacement.is_empty() || replacement.contains([',', '\r', '\n']) {
                return None;
            }
            if index == entries.len() {
                entries.push(&replacement);
            } else {
                entries[index] = &replacement;
            }
        }
        ChainEdit::Remove(index) if index < entries.len() => {
            entries.remove(index);
        }
        ChainEdit::Move(from, to) if from < entries.len() && to < entries.len() => {
            let moved = entries.remove(from);
            entries.insert(to, moved);
        }
        _ => return None,
    }
    if entries
        .iter()
        .copied()
        .eq(agent_defs::model_patterns(current.unwrap_or_default()))
    {
        return None;
    }
    Some((!entries.is_empty()).then(|| entries.join(", ")))
}

/// The confirmation a delete of `file` asks for: what applies once it is gone.
fn delete_ask(file: &AgentFile, listing: &Listing) -> DeleteAsk {
    let name = file.display_name();
    let project = listing
        .dir_of(&file.path)
        .is_some_and(|d| d.scope == Scope::Project);
    let user = project
        .then(|| {
            file.loaded_name()
                .and_then(|n| listing.declaring(Scope::User, n))
        })
        .flatten();
    let builtin = file
        .loaded_name()
        .and_then(|n| listing.declaring(Scope::Bundled, n));
    let (then, after) = match (user, builtin) {
        (Some(u), _) => (
            Some(u.path.clone()),
            format!("Your user agent {name} applies again in this project."),
        ),
        (None, Some(b)) => (
            Some(b.path.clone()),
            format!("omp's built-in {name} applies again."),
        ),
        (None, None) => (None, "Sessions can no longer use this agent.".to_owned()),
    };
    DeleteAsk {
        path: file.path.clone(),
        revision: file.revision.clone(),
        name,
        after,
        then,
    }
}

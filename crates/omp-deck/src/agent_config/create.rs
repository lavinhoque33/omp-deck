//! Where new agents can go ([`Target`]) and the "New agent" dialog.

use std::path::{Path, PathBuf};

use deck_core::agent_defs::{self, AGENTS_DIR, AgentFile, Catalog, PROJECT_CONFIG_DIR, Scope};
use deck_core::sessions::abbreviate_home;

/// A directory a new (or customized) agent can be written to.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Target {
    pub scope: Scope,
    /// `User` / the project folder's name.
    pub title: String,
    /// The `agents` directory (a project's may not exist yet).
    pub dir: PathBuf,
}

impl Target {
    /// "User" / "Project omp-deck".
    pub fn label(&self) -> String {
        match self.scope {
            Scope::Project => format!("Project {}", self.title),
            _ => self.title.clone(),
        }
    }
}

/// The user directory, then every project folder (with an `.omp/agents` or not), by path.
pub(super) fn targets(catalog: &Catalog) -> Vec<Target> {
    let mut out: Vec<Target> = catalog
        .dirs
        .iter()
        .filter(|d| d.scope == Scope::User)
        .map(|d| Target {
            scope: Scope::User,
            title: "User".to_owned(),
            dir: d.dir.clone(),
        })
        .collect();
    let mut projects: Vec<(PathBuf, PathBuf)> = catalog
        .dirs
        .iter()
        .filter(|d| d.scope == Scope::Project)
        .map(|d| (d.root.clone(), d.dir.clone()))
        .chain(
            catalog
                .bare_roots
                .iter()
                .map(|r| (r.clone(), r.join(PROJECT_CONFIG_DIR).join(AGENTS_DIR))),
        )
        .collect();
    projects.sort();
    out.extend(projects.into_iter().map(|(root, dir)| Target {
        scope: Scope::Project,
        title: root.file_name().map_or_else(
            || abbreviate_home(&root),
            |n| n.to_string_lossy().into_owned(),
        ),
        dir,
    }));
    out
}

/// The file in `dir` that already declares `name` (omp would load only one of them).
pub(super) fn existing<'c>(catalog: &'c Catalog, dir: &Path, name: &str) -> Option<&'c AgentFile> {
    catalog
        .dirs
        .iter()
        .filter(|d| d.scope != Scope::Bundled && d.dir == dir)
        .flat_map(|d| &d.agents)
        .find(|a| a.loaded_name() == Some(name))
}

/// The "New agent" form.
#[derive(Debug, Default)]
pub(super) struct CreateDialog {
    pub name: String,
    pub description: String,
    pub body: String,
    /// Index into the page's [`targets`].
    pub target: usize,
    /// The last failed attempt.
    pub error: Option<String>,
    /// Created, waiting for the reply.
    pub busy: bool,
}

impl CreateDialog {
    pub fn new(target: usize) -> Self {
        CreateDialog {
            target,
            ..CreateDialog::default()
        }
    }
}

/// What the name field says: why the name cannot be used, else what it means.
pub(super) fn name_check(
    name: &str,
    target: Option<&Target>,
    catalog: &Catalog,
) -> Result<Option<String>, String> {
    agent_defs::check_name(name).map_err(|e| e.to_string())?;
    let Some(t) = target else {
        return Err("choose where it goes".to_owned());
    };
    if let Some(f) = existing(catalog, &t.dir, name) {
        return Err(format!(
            "{} already defines {name} here",
            f.path.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    let declared = |scope: Scope| {
        catalog
            .dirs
            .iter()
            .filter(|d| d.scope == scope)
            .flat_map(|d| &d.agents)
            .any(|a| a.loaded_name() == Some(name))
    };
    Ok(if t.scope == Scope::Project && declared(Scope::User) {
        Some(format!("Replaces your user agent {name} in this project"))
    } else if declared(Scope::Bundled) {
        Some(format!("Replaces omp's built-in {name} agent"))
    } else {
        None
    })
}

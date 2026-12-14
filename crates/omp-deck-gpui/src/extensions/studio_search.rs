use super::{
    advisor::advisor_modified,
    agents::agent_modified,
    plugins::{market_modified, npm_modified, plugin_setting_modified},
    *,
};
use crate::preferences::matches_text;
use deck_core::{agent_defs::Scope, omp::AdvisorScope};
use desktop::extensions::SettingsPane;
use std::path::PathBuf;

pub(crate) struct Hit {
    pub title: String,
    pub description: String,
    pub target: Target,
}

pub(crate) enum Target {
    Agent(PathBuf),
    Plugin {
        name: String,
        setting: Option<String>,
    },
    Advisor {
        uid: u64,
        title: String,
    },
}

impl Deck {
    pub(crate) fn pump_configuration_search(&mut self) {
        self.desktop.agents_pump();
        if self.desktop.extensions_omp_found() {
            self.desktop.plugins_pump();
            self.desktop.advisor_pump();
        }
    }

    pub(crate) fn search_agents(&mut self, words: &[String], modified: bool) -> Vec<Hit> {
        // The local agent filter is independent of Studio search. Borrow the unfiltered view without
        // losing the agent browser's filter (or its selection).
        let filter = self.desktop.agents_view().filter.to_owned();
        if !filter.is_empty() {
            self.desktop.agents_filter("");
        }
        let view = self.desktop.agents_view();
        let mut hits = Vec::new();
        for group in &view.groups {
            let scope = match group.scope {
                Scope::User => "Global",
                Scope::Project => "Project",
                Scope::Bundled => "Built-in",
            };
            for r in &group.rows {
                if modified && !agent_modified(group.scope, r) {
                    continue;
                }
                if matches_text(words, &[r.name, &r.sub, &r.tip, &group.title, scope]) {
                    hits.push(Hit {
                        title: r.name.to_owned(),
                        description: format!("{scope} · {}", r.sub),
                        target: Target::Agent(r.path.to_path_buf()),
                    });
                }
            }
        }
        if !filter.is_empty() {
            self.desktop.agents_filter(&filter);
        }
        hits
    }

    pub(crate) fn search_plugins(&self, words: &[String], modified: bool) -> Vec<Hit> {
        let view = self.desktop.plugins_view();
        let mut hits = Vec::new();
        for p in &view.npm {
            let description = p.description.unwrap_or(&p.summary);
            if (!modified || npm_modified(p))
                && matches_text(words, &[p.name, description, "npm plugin"])
            {
                hits.push(Hit {
                    title: p.name.to_owned(),
                    description: description.to_owned(),
                    target: Target::Plugin {
                        name: p.name.to_owned(),
                        setting: None,
                    },
                });
            }
            if modified && let Some(SettingsPane::Ready { rows, .. }) = &p.settings {
                for setting in rows {
                    if plugin_setting_modified(setting)
                        && matches_text(
                            words,
                            &[setting.key, setting.description.unwrap_or(""), p.name],
                        )
                    {
                        hits.push(Hit {
                            title: setting.key.to_owned(),
                            description: p.name.to_owned(),
                            target: Target::Plugin {
                                name: p.name.to_owned(),
                                setting: Some(setting.key.to_owned()),
                            },
                        });
                    }
                }
            }
        }
        if !modified {
            for (pkg, key, description) in self.desktop.plugin_setting_index() {
                if matches_text(words, &[pkg, key, description.unwrap_or("")]) {
                    hits.push(Hit {
                        title: key.to_owned(),
                        description: pkg.to_owned(),
                        target: Target::Plugin {
                            name: pkg.to_owned(),
                            setting: Some(key.to_owned()),
                        },
                    });
                }
            }
        }
        for p in &view.marketplace {
            if (!modified || market_modified(p))
                && matches_text(words, &[p.id, "marketplace plugin", p.scope.as_str()])
            {
                hits.push(Hit {
                    title: p.id.to_owned(),
                    description: "Marketplace plugin".into(),
                    target: Target::Plugin {
                        name: p.id.to_owned(),
                        setting: None,
                    },
                });
            }
        }
        hits
    }

    pub(crate) fn search_advisors(&self, words: &[String], modified: bool) -> Vec<Hit> {
        let v = self.desktop.advisor_view();
        if modified && !advisor_modified(&v) {
            return Vec::new();
        }
        let scope = match v.scope {
            AdvisorScope::Project => "Project",
            AdvisorScope::User => "Global",
        };
        v.advisors
            .iter()
            .filter(|e| matches_text(words, &[&e.title, &e.model, "advisor watchdog", scope]))
            .map(|e| Hit {
                title: e.title.clone(),
                description: format!("{scope} · {}", e.model),
                target: Target::Advisor {
                    uid: e.uid,
                    title: e.title.clone(),
                },
            })
            .collect()
    }

    pub(crate) fn reveal_extension_hit(&mut self, target: &Target, cx: &mut Context<Self>) {
        match target {
            Target::Agent(path) => self.reveal_agent(path),
            Target::Plugin { name, setting } => {
                let view = self.desktop.plugins_view();
                if view
                    .npm
                    .iter()
                    .any(|p| p.name == name.as_str() && p.expandable && !p.open)
                {
                    self.desktop.plugins_toggle_open(name);
                }
                self.extensions.plugin_focus = Some(name.clone());
                self.extensions.plugin_setting_focus.clone_from(setting);
            }
            Target::Advisor { uid, title } => {
                self.extensions.advisor_reveal = Some((*uid, title.clone()));
            }
        }
        cx.notify();
    }
}

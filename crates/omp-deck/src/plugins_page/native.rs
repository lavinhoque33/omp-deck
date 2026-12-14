//! What a native host shows and does for Settings → Plugins: the same state, guards and
//! [`PluginsAction`]s as the egui page (`super::show`), without any egui.

use deck_core::omp::{PluginScope, PluginSetting};
use serde_json::Value;

use super::{
    Editor, Modal, PluginsAction, PluginsState, Sent, Shown, commit_number, commit_text, editor_of,
    resolve_features, scope_default, secret_value, shown, toggled_features,
};
use crate::summary::summarize;

pub struct FeatureView<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub on: bool,
}

pub struct SettingView<'a> {
    pub key: &'a str,
    pub description: Option<&'a str>,
    pub env: Option<&'a str>,
    pub secret: bool,
    /// A value is stored (the manifest default no longer applies).
    pub has_value: bool,
    pub editor: Editor<'a>,
    pub shown: Shown,
    /// The text being edited, when it differs from the stored value.
    pub buf: Option<&'a str>,
    pub pending: bool,
    pub error: Option<String>,
}

pub enum SettingsPane<'a> {
    Loading,
    Failed(String),
    Ready {
        refreshing: bool,
        rows: Vec<SettingView<'a>>,
    },
}

pub struct NpmView<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub enabled: bool,
    pub description: Option<&'a str>,
    pub path: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
    pub expandable: bool,
    pub open: bool,
    /// "2 features · 3 settings".
    pub summary: String,
    pub features: Vec<FeatureView<'a>>,
    pub settings: Option<SettingsPane<'a>>,
}

pub struct MarketView<'a> {
    pub id: &'a str,
    pub index: usize,
    pub version: Option<&'a str>,
    pub path: Option<String>,
    pub badges: Vec<String>,
    pub enabled: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub scope: PluginScope,
}

pub enum ModalView<'a> {
    Secret {
        pkg: &'a str,
        key: &'a str,
        error: Option<&'a str>,
    },
    ClearSecret {
        pkg: &'a str,
        key: &'a str,
    },
}

pub struct PluginsView<'a> {
    pub loading: bool,
    pub error: Option<&'a str>,
    pub ready: bool,
    pub installed: usize,
    pub npm: Vec<NpmView<'a>>,
    pub marketplace: Vec<MarketView<'a>>,
    pub modal: Option<ModalView<'a>>,
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

impl PluginsState {
    /// Searching the installed manifests must not open cards, start config
    /// reads or expose configured values (including credentials).
    pub(crate) fn setting_index(&self) -> Vec<(&str, &str, Option<&str>)> {
        self.list
            .iter()
            .flat_map(|list| &list.npm)
            .flat_map(|plugin| {
                plugin.manifest.settings.iter().map(move |(key, setting)| {
                    (
                        plugin.name.as_str(),
                        key.as_str(),
                        setting.description.as_deref(),
                    )
                })
            })
            .collect()
    }

    /// Per frame: the reads the page owes (the list, the settings of every open plugin).
    pub fn native_pump(&mut self) -> Vec<PluginsAction> {
        let mut out = Vec::new();
        if self.want_load || (self.list.is_none() && !self.loading && self.load_error.is_none()) {
            self.want_load = false;
            self.loading = true;
            out.push(PluginsAction::Load);
        }
        if let Some(list) = &self.list {
            for p in &list.npm {
                let expandable = !p.manifest.features.is_empty() || !p.manifest.settings.is_empty();
                if !expandable || !self.open.contains(&p.name) || p.manifest.settings.is_empty() {
                    continue;
                }
                let d = self.details.entry(p.name.clone()).or_default();
                if ((d.config.is_none()) || d.stale) && !d.loading {
                    d.loading = true;
                    out.push(PluginsAction::LoadConfig {
                        pkg: p.name.clone(),
                    });
                }
            }
        }
        out
    }

    pub fn native_reload(&mut self) {
        self.want_load = true;
    }

    pub fn native_toggle_open(&mut self, name: &str) {
        if !self.open.remove(name) {
            self.open.insert(name.to_owned());
        }
    }

    pub fn native_enable_npm(&mut self, name: &str, on: bool) -> Option<PluginsAction> {
        let known = self.list.as_ref()?.npm.iter().any(|p| p.name == name);
        if !known || self.busy.contains(name) {
            return None;
        }
        self.busy.insert(name.to_owned());
        Some(PluginsAction::Enable {
            name: name.to_owned(),
            enabled: on,
            scope: PluginScope::User,
        })
    }

    fn market_scope(&self, index: usize, project_ok: bool) -> Option<(String, PluginScope)> {
        let p = self.list.as_ref()?.marketplace.get(index)?;
        let key = format!("{}#{index}", p.id);
        let scope = if project_ok {
            self.scopes
                .get(&key)
                .copied()
                .unwrap_or_else(|| scope_default(p))
        } else {
            PluginScope::User
        };
        Some((key, scope))
    }

    pub fn native_market_scope(&mut self, index: usize, scope: PluginScope, project_ok: bool) {
        if let Some((key, _)) = self.market_scope(index, project_ok) {
            let scope = if project_ok { scope } else { PluginScope::User };
            self.scopes.insert(key, scope);
        }
    }

    pub fn native_enable_market(
        &mut self,
        index: usize,
        on: bool,
        project_ok: bool,
    ) -> Option<PluginsAction> {
        let (_, scope) = self.market_scope(index, project_ok)?;
        let id = self.list.as_ref()?.marketplace.get(index)?.id.clone();
        if self.busy.contains(&id) {
            return None;
        }
        self.busy.insert(id.clone());
        Some(PluginsAction::Enable {
            name: id,
            enabled: on,
            scope,
        })
    }

    pub fn native_feature(&mut self, pkg: &str, feature: &str, on: bool) -> Option<PluginsAction> {
        let p = self.list.as_ref()?.npm.iter().find(|p| p.name == pkg)?;
        if self.busy.contains(pkg) {
            return None;
        }
        let selection = match self.features.get(pkg) {
            Some(over) => over.as_deref(),
            None => p.enabled_features.as_deref(),
        };
        let current = resolve_features(p, selection);
        let action = PluginsAction::Features {
            pkg: pkg.to_owned(),
            features: toggled_features(p, &current, feature, on),
        };
        self.busy.insert(pkg.to_owned());
        Some(action)
    }

    fn schema(&self, pkg: &str, key: &str) -> Option<&PluginSetting> {
        let config = self.details.get(pkg)?.config.as_ref()?.as_ref().ok()?;
        config.schema.iter().find(|(k, _)| k == key).map(|(_, s)| s)
    }

    fn send(&mut self, pkg: &str, key: &str, value: Option<Value>) -> PluginsAction {
        let f = self
            .details
            .entry(pkg.to_owned())
            .or_default()
            .fields
            .entry(key.to_owned())
            .or_default();
        f.pending = true;
        f.error = None;
        PluginsAction::SetConfig {
            pkg: pkg.to_owned(),
            key: key.to_owned(),
            value: Sent(value),
        }
    }

    fn field_pending(&self, pkg: &str, key: &str) -> bool {
        self.details
            .get(pkg)
            .and_then(|d| d.fields.get(key))
            .is_some_and(|f| f.pending)
    }

    /// A toggle, a choice or a reset: written at once (`None` deletes the setting).
    pub fn native_set(
        &mut self,
        pkg: &str,
        key: &str,
        value: Option<Value>,
    ) -> Option<PluginsAction> {
        if self.field_pending(pkg, key) || self.schema(pkg, key)?.secret {
            return None;
        }
        Some(self.send(pkg, key, value))
    }

    /// The text of a string or number field changed (validated for a number's bounds).
    pub fn native_field_edit(&mut self, pkg: &str, key: &str, text: &str) {
        let bounds = match self.schema(pkg, key).map(editor_of) {
            Some(Editor::Number { min, max }) => Some((min, max)),
            _ => None,
        };
        let Some(d) = self.details.get_mut(pkg) else {
            return;
        };
        let f = d.fields.entry(key.to_owned()).or_default();
        if f.pending || f.buf.as_deref() == Some(text) {
            return;
        }
        f.error = bounds.and_then(|(min, max)| commit_number(min, max, text).err());
        f.buf = Some(text.to_owned());
    }

    pub fn native_field_cancel(&mut self, pkg: &str, key: &str) {
        if let Some(f) = self
            .details
            .get_mut(pkg)
            .and_then(|d| d.fields.get_mut(key))
            && !f.pending
        {
            f.buf = None;
            f.error = None;
        }
    }

    /// The edited text is written when it is valid and differs from the stored value.
    pub fn native_field_commit(&mut self, pkg: &str, key: &str) -> Option<PluginsAction> {
        let setting = self.schema(pkg, key)?;
        let stored = {
            let config = self.details.get(pkg)?.config.as_ref()?.as_ref().ok()?;
            match shown(setting, config.settings.get(key)) {
                Shown::Text(t) | Shown::Number(t) => t,
                _ => return None,
            }
        };
        let bounds = match editor_of(setting) {
            Editor::Number { min, max } => Some((min, max)),
            _ => None,
        };
        let f = self.details.get_mut(pkg)?.fields.get_mut(key)?;
        if f.pending {
            return None;
        }
        let text = f.buf.clone()?;
        if text == stored {
            f.buf = None;
            f.error = None;
            return None;
        }
        let parsed = match bounds {
            Some((min, max)) => commit_number(min, max, &text),
            None => Ok(commit_text(&text)),
        };
        match parsed {
            Ok(value) => Some(self.send(pkg, key, value)),
            Err(e) => {
                f.error = Some(e);
                None
            }
        }
    }

    // ------------------------------------------------------------- secrets

    pub fn native_modal_open(&self) -> bool {
        self.modal.is_some()
    }

    pub fn native_secret_open(&mut self, pkg: &str, key: &str) {
        self.modal = Some(Modal::Secret {
            pkg: pkg.to_owned(),
            key: key.to_owned(),
            text: String::new(),
            error: None,
            focus: true,
        });
    }

    pub fn native_secret_clear_open(&mut self, pkg: &str, key: &str) {
        self.modal = Some(Modal::ClearSecret {
            pkg: pkg.to_owned(),
            key: key.to_owned(),
        });
    }

    pub fn native_modal_cancel(&mut self) {
        self.modal = None;
    }

    /// Writes the typed secret (it lives nowhere in the state but this call).
    pub fn native_secret_save(&mut self, typed: String) -> Option<PluginsAction> {
        let Some(Modal::Secret { pkg, key, .. }) = &self.modal else {
            return None;
        };
        if typed.is_empty() {
            return None;
        }
        let (pkg, key) = (pkg.clone(), key.clone());
        let value = match self.schema(&pkg, &key) {
            Some(s) => secret_value(s, &typed),
            None => Ok(Value::String(typed)),
        };
        match value {
            Ok(v) => {
                self.modal = None;
                Some(self.send(&pkg, &key, Some(v)))
            }
            Err(e) => {
                if let Some(Modal::Secret { error, .. }) = &mut self.modal {
                    *error = Some(e);
                }
                None
            }
        }
    }

    pub fn native_secret_clear_confirm(&mut self) -> Option<PluginsAction> {
        let Some(Modal::ClearSecret { pkg, key }) = &self.modal else {
            return None;
        };
        let (pkg, key) = (pkg.clone(), key.clone());
        self.modal = None;
        Some(self.send(&pkg, &key, None))
    }

    // ------------------------------------------------------------- view

    pub fn native_view<'a>(&'a self, project_ok: bool) -> PluginsView<'a> {
        let Some(list) = &self.list else {
            return PluginsView {
                loading: self.loading,
                error: self.load_error.as_deref(),
                ready: false,
                installed: 0,
                npm: Vec::new(),
                marketplace: Vec::new(),
                modal: self.modal_view(),
            };
        };
        let npm = list
            .npm
            .iter()
            .map(|p| {
                let expandable = !p.manifest.features.is_empty() || !p.manifest.settings.is_empty();
                let open = expandable && self.open.contains(&p.name);
                let selection = match self.features.get(&p.name) {
                    Some(over) => over.as_deref(),
                    None => p.enabled_features.as_deref(),
                };
                let current = resolve_features(p, selection);
                let (features, settings) = if open {
                    (
                        p.manifest
                            .features
                            .iter()
                            .map(|(name, meta)| FeatureView {
                                name,
                                description: meta.description.as_deref().filter(|d| !d.is_empty()),
                                on: current.contains(name),
                            })
                            .collect(),
                        (!p.manifest.settings.is_empty()).then(|| self.settings_pane(&p.name)),
                    )
                } else {
                    (Vec::new(), None)
                };
                NpmView {
                    name: &p.name,
                    version: &p.version,
                    enabled: p.enabled,
                    description: p.manifest.description.as_deref().filter(|d| !d.is_empty()),
                    path: p.path.as_deref().map(|p| p.display().to_string()),
                    busy: self.busy.contains(&p.name),
                    error: self.errors.get(&p.name).map(|e| summarize(e).0),
                    expandable,
                    open,
                    summary: format!(
                        "{} feature{} · {} setting{}",
                        p.manifest.features.len(),
                        plural(p.manifest.features.len()),
                        p.manifest.settings.len(),
                        plural(p.manifest.settings.len()),
                    ),
                    features,
                    settings,
                }
            })
            .collect();
        let marketplace = list
            .marketplace
            .iter()
            .enumerate()
            .map(|(index, p)| {
                let mut badges = Vec::new();
                if let Some(s) = p.scope {
                    badges.push(s.as_str().to_owned());
                }
                if let Some(s) = &p.shadowed_by {
                    badges.push(format!("shadowed by {s}"));
                }
                if !p.enabled() {
                    badges.push("disabled".to_owned());
                }
                MarketView {
                    id: &p.id,
                    index,
                    version: p.entries.first().and_then(|e| e.version.as_deref()),
                    path: p
                        .entries
                        .first()
                        .and_then(|e| e.install_path.as_deref())
                        .map(|p| p.display().to_string()),
                    badges,
                    enabled: p.enabled(),
                    busy: self.busy.contains(&p.id),
                    error: self.errors.get(&p.id).map(|e| summarize(e).0),
                    scope: self
                        .market_scope(index, project_ok)
                        .map_or(PluginScope::User, |(_, s)| s),
                }
            })
            .collect();
        PluginsView {
            loading: self.loading,
            error: self.load_error.as_deref(),
            ready: true,
            installed: list.npm.len() + list.marketplace.len(),
            npm,
            marketplace,
            modal: self.modal_view(),
        }
    }

    fn modal_view(&self) -> Option<ModalView<'_>> {
        Some(match self.modal.as_ref()? {
            Modal::Secret {
                pkg, key, error, ..
            } => ModalView::Secret {
                pkg,
                key,
                error: error.as_deref(),
            },
            Modal::ClearSecret { pkg, key } => ModalView::ClearSecret { pkg, key },
        })
    }

    fn settings_pane<'a>(&'a self, pkg: &str) -> SettingsPane<'a> {
        let Some(d) = self.details.get(pkg) else {
            return SettingsPane::Loading;
        };
        match &d.config {
            None => SettingsPane::Loading,
            Some(Err(e)) => SettingsPane::Failed(summarize(e).0),
            Some(Ok(config)) => SettingsPane::Ready {
                refreshing: d.loading,
                rows: config
                    .schema
                    .iter()
                    .map(|(key, setting)| {
                        let stored = config.settings.get(key);
                        let field = d.fields.get(key);
                        SettingView {
                            key,
                            description: setting.description.as_deref().filter(|d| !d.is_empty()),
                            env: setting.env.as_deref(),
                            secret: setting.secret,
                            has_value: stored.is_some_and(|v| !v.is_null()),
                            editor: editor_of(setting),
                            shown: shown(setting, stored),
                            buf: field.and_then(|f| f.buf.as_deref()),
                            pending: field.is_some_and(|f| f.pending),
                            error: field
                                .and_then(|f| f.error.as_deref())
                                .map(|e| summarize(e).0),
                        }
                    })
                    .collect(),
            },
        }
    }
}

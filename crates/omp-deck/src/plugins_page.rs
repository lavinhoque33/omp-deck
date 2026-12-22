//! Settings → Plugins: omp's "Installed" page (`/settings` → Plugins). Lists the npm / linked and
//! marketplace plugins `omp plugin list --json` reports, with each one's enabled switch (and a
//! User / Project scope choice for marketplace plugins), the features checklist and the settings
//! its manifest declares (string, number, boolean and enum editors; a secret shows set / not set
//! only and is written but never displayed).
//!
//! Pure UI: state in, [`PluginsAction`]s out; `app/plugins.rs` runs them over the gateway, which
//! also asks the active omp session to reload its plugins once it is idle.

use std::collections::{HashMap, HashSet};

use deck_core::omp::{
    MarketplacePlugin, NpmPlugin, PluginConfig, PluginFeatures, PluginList, PluginScope,
    PluginSetting, PluginSettingKind,
};
use serde_json::Value;

use crate::omp_settings::{parse_number, preview, value_text};

pub(crate) mod native;

/// A value on its way to omp that must never reach a log line: `Debug` hides it.
#[derive(PartialEq)]
pub struct Sent(pub Option<Value>);

impl std::fmt::Debug for Sent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Sent(..)"
        } else {
            "Sent(unset)"
        })
    }
}

#[derive(Debug, PartialEq)]
pub enum PluginsAction {
    /// (Re)read `omp plugin list`.
    Load,
    /// `omp plugin enable|disable <name> --scope <scope>`; `scope` only matters for marketplace
    /// plugins.
    Enable {
        name: String,
        enabled: bool,
        scope: PluginScope,
    },
    /// The enabled features of `pkg` become exactly `features`.
    Features { pkg: String, features: Vec<String> },
    /// Read the stored settings of `pkg` (with its manifest schema).
    LoadConfig { pkg: String },
    /// Set (`Some`) or delete (`None`) one setting of `pkg`.
    SetConfig {
        pkg: String,
        key: String,
        value: Sent,
    },
}

// ------------------------------------------------------------------ pure model

/// The editor a manifest setting gets.
#[derive(Debug, PartialEq)]
pub enum Editor<'a> {
    Text,
    Number {
        min: Option<f64>,
        max: Option<f64>,
    },
    Toggle,
    Choice(&'a [String]),
    /// Write-only: set or clear, never shown.
    Secret,
    /// A type this OmpDeck does not know.
    ReadOnly,
}

pub fn editor_of(setting: &PluginSetting) -> Editor<'_> {
    if setting.secret {
        return Editor::Secret;
    }
    match &setting.kind {
        PluginSettingKind::String { .. } => Editor::Text,
        PluginSettingKind::Number { min, max, .. } => Editor::Number {
            min: *min,
            max: *max,
        },
        PluginSettingKind::Boolean { .. } => Editor::Toggle,
        PluginSettingKind::Enum { values, .. } => Editor::Choice(values),
        PluginSettingKind::Unknown => Editor::ReadOnly,
    }
}

/// What an editor displays for the stored value of a setting.
#[derive(Debug, PartialEq)]
pub enum Shown {
    Text(String),
    Number(String),
    Bool(bool),
    Choice(Option<String>),
    /// Only whether a value is stored.
    Secret {
        set: bool,
    },
    Raw(String),
}

/// The manifest default of a setting as a JSON value.
fn default_value(setting: &PluginSetting) -> Option<Value> {
    match &setting.kind {
        PluginSettingKind::String { default } => default.clone().map(Value::String),
        PluginSettingKind::Number { default, .. } => default
            .and_then(|d| parse_number(&d.to_string()).ok())
            .or_else(|| default.and_then(|d| serde_json::Number::from_f64(d).map(Value::Number))),
        PluginSettingKind::Boolean { default } => default.map(Value::Bool),
        PluginSettingKind::Enum { default, .. } => default.clone().map(Value::String),
        PluginSettingKind::Unknown => None,
    }
}

/// The value an editor shows: the stored one, else the manifest default. A secret's content is
/// never read: only whether something is stored.
pub fn shown(setting: &PluginSetting, stored: Option<&Value>) -> Shown {
    let stored = stored.filter(|v| !v.is_null());
    match editor_of(setting) {
        Editor::Secret => Shown::Secret {
            set: stored.is_some(),
        },
        Editor::Text => Shown::Text(value_text(
            stored.cloned().or_else(|| default_value(setting)).as_ref(),
        )),
        Editor::Number { .. } => Shown::Number(value_text(
            stored.cloned().or_else(|| default_value(setting)).as_ref(),
        )),
        Editor::Toggle => Shown::Bool(
            stored
                .cloned()
                .or_else(|| default_value(setting))
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        ),
        Editor::Choice(_) => Shown::Choice(
            stored
                .cloned()
                .or_else(|| default_value(setting))
                .and_then(|v| v.as_str().map(str::to_owned)),
        ),
        Editor::ReadOnly => Shown::Raw(preview(stored, 40)),
    }
}

/// Text field → what to write: empty restores the default (`None` deletes the setting).
pub fn commit_text(text: &str) -> Option<Value> {
    (!text.is_empty()).then(|| Value::String(text.to_owned()))
}

/// Number field → what to write (empty deletes), checked against the manifest's bounds.
pub fn commit_number(
    min: Option<f64>,
    max: Option<f64>,
    text: &str,
) -> Result<Option<Value>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let value = parse_number(text)?;
    let n = value.as_f64().unwrap_or(f64::NAN);
    if let Some(min) = min
        && n < min
    {
        return Err(format!("At least {min}"));
    }
    if let Some(max) = max
        && n > max
    {
        return Err(format!("At most {max}"));
    }
    Ok(Some(value))
}

/// A secret typed into the dialog → what to write: numbers as numbers, everything else text.
pub fn secret_value(setting: &PluginSetting, text: &str) -> Result<Value, String> {
    match setting.kind {
        PluginSettingKind::Number { .. } => parse_number(text),
        _ => Ok(Value::String(text.to_owned())),
    }
}

/// The features a plugin has on: the explicit selection, else the manifest's defaults.
pub fn resolve_features(plugin: &NpmPlugin, selection: Option<&[String]>) -> Vec<String> {
    match selection {
        Some(on) => on.to_vec(),
        None => plugin
            .manifest
            .features
            .iter()
            .filter(|(_, f)| f.default)
            .map(|(name, _)| name.clone())
            .collect(),
    }
}

/// `current` with `feature` switched, in the manifest's order (omp's own order is kept for what
/// the manifest no longer declares: those are dropped).
pub fn toggled_features(
    plugin: &NpmPlugin,
    current: &[String],
    feature: &str,
    on: bool,
) -> Vec<String> {
    plugin
        .manifest
        .features
        .iter()
        .map(|(name, _)| name)
        .filter(|name| {
            if name.as_str() == feature {
                on
            } else {
                current.contains(name)
            }
        })
        .cloned()
        .collect()
}

/// Where a marketplace row's switch writes by default: the scope omp listed it under.
fn scope_default(plugin: &MarketplacePlugin) -> PluginScope {
    plugin.scope.unwrap_or(PluginScope::User)
}

// ------------------------------------------------------------------ state

/// One setting field's editing state.
#[derive(Default)]
struct Field {
    /// Text being edited; `None` = show the stored value.
    buf: Option<String>,
    error: Option<String>,
    pending: bool,
}

/// The expanded part of an npm plugin: its stored settings.
#[derive(Default)]
struct Detail {
    config: Option<Result<PluginConfig, String>>,
    loading: bool,
    /// A change landed: read the settings again.
    stale: bool,
    fields: HashMap<String, Field>,
}

enum Modal {
    /// Type a secret (shown as dots; the text lives only here until written or cancelled).
    Secret {
        pkg: String,
        key: String,

        error: Option<String>,
    },
    ClearSecret {
        pkg: String,
        key: String,
    },
}

#[derive(Default)]
pub struct PluginsState {
    list: Option<PluginList>,
    loading: bool,
    load_error: Option<String>,
    want_load: bool,
    open: HashSet<String>,
    scopes: HashMap<String, PluginScope>,
    /// Plugins with an enable / features change in flight.
    busy: HashSet<String>,
    errors: HashMap<String, String>,
    /// Feature selections omp reported after a change (until the list is read again).
    features: HashMap<String, Option<Vec<String>>>,
    details: HashMap<String, Detail>,
    modal: Option<Modal>,
}

impl PluginsState {
    /// The page is shown (again): read the list anew.
    pub fn opened(&mut self) {
        self.want_load = true;
    }

    /// `omp plugin list` answered.
    pub fn listed(&mut self, result: Result<PluginList, String>) {
        self.loading = false;
        match result {
            Ok(list) => {
                self.list = Some(list);
                self.load_error = None;
                self.features.clear();
            }
            Err(e) => self.load_error = Some(e),
        }
    }

    /// An enable / disable finished; the list is read again either way.
    pub fn enabled(&mut self, name: &str, result: Result<(), String>) {
        self.busy.remove(name);
        match result {
            Ok(()) => {
                self.errors.remove(name);
            }
            Err(e) => {
                self.errors.insert(name.to_owned(), e);
            }
        }
        self.want_load = true;
    }

    /// A features change finished: `Ok` carries the selection omp now has.
    pub fn features_done(&mut self, pkg: &str, result: Result<PluginFeatures, String>) {
        self.busy.remove(pkg);
        match result {
            Ok(state) => {
                self.errors.remove(pkg);
                self.features.insert(pkg.to_owned(), state.enabled_features);
            }
            Err(e) => {
                self.errors.insert(pkg.to_owned(), e);
            }
        }
    }

    pub fn config_loaded(&mut self, pkg: &str, result: Result<PluginConfig, String>) {
        let d = self.details.entry(pkg.to_owned()).or_default();
        d.loading = false;
        d.stale = false;
        d.config = Some(result);
    }

    /// One setting write finished.
    pub fn config_set_done(&mut self, pkg: &str, key: &str, result: Result<(), String>) {
        let d = self.details.entry(pkg.to_owned()).or_default();
        let f = d.fields.entry(key.to_owned()).or_default();
        f.pending = false;
        match result {
            Ok(()) => {
                f.buf = None;
                f.error = None;
                d.stale = true;
            }
            Err(e) => f.error = Some(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use deck_core::omp::{PluginFeature, PluginManifest};

    use super::*;

    fn setting(kind: PluginSettingKind, secret: bool) -> PluginSetting {
        PluginSetting {
            kind,
            description: None,
            secret,
            env: None,
        }
    }

    #[test]
    fn each_schema_kind_gets_its_own_editor() {
        let values = vec!["fast".to_owned(), "slow".to_owned()];
        let cases = [
            (
                setting(PluginSettingKind::String { default: None }, false),
                Editor::Text,
            ),
            (
                setting(
                    PluginSettingKind::Number {
                        default: None,
                        min: Some(1.0),
                        max: Some(9.0),
                        step: None,
                    },
                    false,
                ),
                Editor::Number {
                    min: Some(1.0),
                    max: Some(9.0),
                },
            ),
            (
                setting(PluginSettingKind::Boolean { default: None }, false),
                Editor::Toggle,
            ),
            (
                setting(
                    PluginSettingKind::Enum {
                        values: values.clone(),
                        default: None,
                    },
                    false,
                ),
                Editor::Choice(&values),
            ),
            (setting(PluginSettingKind::Unknown, false), Editor::ReadOnly),
        ];
        for (s, want) in &cases {
            assert_eq!(&editor_of(s), want);
        }
        // A secret is write-only whatever its type.
        let secret = setting(PluginSettingKind::String { default: None }, true);
        assert_eq!(editor_of(&secret), Editor::Secret);
        let secret_number = setting(
            PluginSettingKind::Number {
                default: None,
                min: None,
                max: None,
                step: None,
            },
            true,
        );
        assert_eq!(editor_of(&secret_number), Editor::Secret);
    }

    #[test]
    fn editors_show_the_stored_value_else_the_manifest_default() {
        let text = setting(
            PluginSettingKind::String {
                default: Some("dflt".into()),
            },
            false,
        );
        assert_eq!(shown(&text, None), Shown::Text("dflt".into()));
        assert_eq!(
            shown(&text, Some(&Value::from("mine"))),
            Shown::Text("mine".into())
        );
        let number = setting(
            PluginSettingKind::Number {
                default: Some(3.0),
                min: None,
                max: None,
                step: None,
            },
            false,
        );
        assert_eq!(shown(&number, None), Shown::Number("3".into()));
        assert_eq!(
            shown(&number, Some(&Value::from(7))),
            Shown::Number("7".into())
        );
        let flag = setting(
            PluginSettingKind::Boolean {
                default: Some(true),
            },
            false,
        );
        assert_eq!(shown(&flag, None), Shown::Bool(true));
        assert_eq!(shown(&flag, Some(&Value::Bool(false))), Shown::Bool(false));
        let choice = setting(
            PluginSettingKind::Enum {
                values: vec!["a".into(), "b".into()],
                default: Some("a".into()),
            },
            false,
        );
        assert_eq!(
            shown(&choice, Some(&Value::from("b"))),
            Shown::Choice(Some("b".into()))
        );
        assert_eq!(shown(&choice, None), Shown::Choice(Some("a".into())));
    }

    #[test]
    fn a_secret_never_shows_its_value_only_whether_it_is_set() {
        let secret = setting(
            PluginSettingKind::String {
                default: Some("hunter2".into()),
            },
            true,
        );
        // Neither the placeholder omp-deck stores nor a leaked clear value nor the manifest
        // default reaches what the editor shows.
        for stored in [
            Some(Value::from("********")),
            Some(Value::from("hunter2-real-token")),
        ] {
            let s = shown(&secret, stored.as_ref());
            assert_eq!(s, Shown::Secret { set: true });
            assert!(!format!("{s:?}").contains("hunter2"));
        }
        assert_eq!(shown(&secret, None), Shown::Secret { set: false });
        assert_eq!(
            shown(&secret, Some(&Value::Null)),
            Shown::Secret { set: false }
        );
        // The action carrying the new value cannot print it either.
        let action = PluginsAction::SetConfig {
            pkg: "p".into(),
            key: "token".into(),
            value: Sent(Some(Value::from("hunter2-real-token"))),
        };
        assert!(!format!("{action:?}").contains("hunter2"));
    }

    #[test]
    fn text_and_number_fields_commit_or_restore_the_default() {
        assert_eq!(commit_text(""), None);
        assert_eq!(commit_text("x"), Some(Value::from("x")));
        assert_eq!(commit_number(None, None, " "), Ok(None));
        assert_eq!(commit_number(None, None, "12"), Ok(Some(Value::from(12))));
        assert_eq!(commit_number(None, None, "1.5"), Ok(Some(Value::from(1.5))));
        assert!(commit_number(None, None, "abc").is_err());
        assert!(commit_number(Some(1.0), None, "0").is_err());
        assert!(commit_number(None, Some(10.0), "11").is_err());
        assert_eq!(
            commit_number(Some(1.0), Some(10.0), "10"),
            Ok(Some(Value::from(10)))
        );
        let n = setting(
            PluginSettingKind::Number {
                default: None,
                min: None,
                max: None,
                step: None,
            },
            true,
        );
        assert_eq!(secret_value(&n, "42"), Ok(Value::from(42)));
        assert!(secret_value(&n, "no").is_err());
        let s = setting(PluginSettingKind::String { default: None }, true);
        assert_eq!(secret_value(&s, "abc"), Ok(Value::from("abc")));
    }

    fn plugin_with_features() -> NpmPlugin {
        NpmPlugin {
            name: "p".into(),
            version: "1".into(),
            path: None,
            enabled: true,
            enabled_features: None,
            manifest: PluginManifest {
                description: None,
                features: vec![
                    (
                        "a".into(),
                        PluginFeature {
                            description: None,
                            default: true,
                        },
                    ),
                    (
                        "b".into(),
                        PluginFeature {
                            description: None,
                            default: false,
                        },
                    ),
                    (
                        "c".into(),
                        PluginFeature {
                            description: None,
                            default: true,
                        },
                    ),
                ],
                settings: Vec::new(),
            },
        }
    }

    #[test]
    fn the_features_checklist_starts_from_the_defaults_and_keeps_manifest_order() {
        let p = plugin_with_features();
        let now = resolve_features(&p, None);
        assert_eq!(now, ["a", "c"]);
        assert_eq!(toggled_features(&p, &now, "b", true), ["a", "b", "c"]);
        assert_eq!(toggled_features(&p, &now, "a", false), ["c"]);
        let explicit = vec!["b".to_owned()];
        assert_eq!(resolve_features(&p, Some(&explicit)), ["b"]);
        // An empty selection stays empty (it is not "the defaults").
        assert!(resolve_features(&p, Some(&[])).is_empty());
        assert!(toggled_features(&p, &["a".to_owned()], "a", false).is_empty());
    }

    #[test]
    fn results_settle_the_state_of_a_change() {
        let mut st = PluginsState::default();
        st.busy.insert("p".into());
        st.enabled("p", Err("boom".into()));
        assert!(!st.busy.contains("p"));
        assert_eq!(st.errors.get("p").map(String::as_str), Some("boom"));
        assert!(st.want_load, "the list is read again after a change");
        st.enabled("p", Ok(()));
        assert!(st.errors.is_empty());

        st.config_set_done("p", "k", Err("bad".into()));
        let d = &st.details["p"];
        assert_eq!(d.fields["k"].error.as_deref(), Some("bad"));
        assert!(!d.stale);
        st.config_set_done("p", "k", Ok(()));
        assert!(st.details["p"].stale, "the stored settings are read again");
        assert!(st.details["p"].fields["k"].error.is_none());
        st.config_loaded("p", Ok(PluginConfig::default()));
        assert!(!st.details["p"].stale);
    }
}

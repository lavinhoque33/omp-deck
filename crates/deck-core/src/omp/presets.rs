//! omp's model presets (omp ≥ 19.6.1): `modelPresets.<name>` holds roles and a thinking level that
//! sit above `modelRoles` and `defaultThinkingLevel`, and `modelPreset` names the one new sessions
//! start on. `omp config` prints the plain settings, without the preset's.

use serde_json::{Map, Value};

/// The setting naming the preset new sessions start on.
pub const PRESET_KEY: &str = "modelPreset";
/// The setting holding every preset.
pub const PRESETS_KEY: &str = "modelPresets";

/// The preset a new session starts on.
#[derive(Clone, Copy, Debug)]
pub struct StartPreset<'a> {
    pub name: &'a str,
    roles: &'a Map<String, Value>,
    pub level: Option<&'a str>,
}

impl<'a> StartPreset<'a> {
    /// From the values of [`PRESET_KEY`] and [`PRESETS_KEY`]. A preset that does not exist or that
    /// omp rejects (roles missing) leaves new sessions on the plain settings.
    pub fn from_config(name: Option<&'a Value>, presets: Option<&'a Value>) -> Option<Self> {
        let name = name?.as_str()?;
        let preset = presets?.get(name)?;
        Some(StartPreset {
            name,
            roles: preset.get("modelRoles")?.as_object()?,
            level: preset.get("defaultThinkingLevel").and_then(Value::as_str),
        })
    }

    /// Whether it decides any role.
    pub fn sets_roles(&self) -> bool {
        !self.roles.is_empty()
    }

    /// `base` (`modelRoles`) with this preset's roles on top; a `null` role is unset.
    pub fn roles_over(&self, base: Option<&Value>) -> Value {
        let mut roles = base.and_then(Value::as_object).cloned().unwrap_or_default();
        for (role, model) in self.roles {
            if model.is_null() {
                roles.remove(role);
            } else {
                roles.insert(role.clone(), model.clone());
            }
        }
        Value::Object(roles)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_preset_overrides_only_the_roles_it_names() {
        let presets = json!({
            "fast": {
                "modelRoles": {"default": "a/fast", "smol": null},
                "defaultThinkingLevel": "high",
            },
            "broken": {"defaultThinkingLevel": "low"},
        });
        let base = json!({"default": "a/base", "smol": "a/smol", "slow": "a/slow"});
        let name = json!("fast");
        let preset = StartPreset::from_config(Some(&name), Some(&presets)).unwrap();
        assert_eq!(preset.level, Some("high"));
        assert_eq!(
            preset.roles_over(Some(&base)),
            json!({"default": "a/fast", "slow": "a/slow"})
        );
        for name in [json!("gone"), json!("broken"), Value::Null] {
            assert!(StartPreset::from_config(Some(&name), Some(&presets)).is_none());
        }
        assert!(StartPreset::from_config(None, None).is_none());
    }
}

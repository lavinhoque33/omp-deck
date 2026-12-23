//! Model dropdown with thinking-effort pills, and the cached `omp models` catalog it browses.
//!
//! The dropdown only produces [`PickerAction`]s; the app turns them into `/switch` / `/effort`
//! injections. Row building and the pending-switch bookkeeping are pure and unit-tested.

use std::collections::HashMap;

use deck_core::omp::presets::{PRESET_KEY, PRESETS_KEY, StartPreset};
use deck_core::omp::{ModelInfo, ModelLimits, Pricing, SettingsCatalog};
use serde_json::Value;

use crate::agent_ctl::Link;
use deck_service::gateway::protocol::LimitChange;
use deck_service::statusfmt::{fmt_price, fmt_tokens};

// ------------------------------------------------------------------ catalog

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    NotLoaded,
    Loading,
    Ready,
    Failed(String),
}

/// The `Omp::models` catalog (with omp's metrics), loaded once on a worker and shared by every tab.
pub struct ModelsCache {
    pub state: LoadState,
    list: Vec<ModelInfo>,

    providers: Vec<(String, usize)>,
    index: HashMap<String, usize>,
    /// The quick roles of omp's `modelRoles` config (see [`roles_from_config`]).
    roles: Vec<RoleEntry>,
    session_roles: Option<Vec<RoleEntry>>,
    /// The model preset the session is on.
    session_preset: Option<String>,
    provider_names: HashMap<String, String>,
    included: std::collections::HashSet<String>,
    picker_request: u64,
    /// The task-agent model omp's config names (`task.agentModelOverrides.task`).
    task_model: Option<String>,
    /// Bumps whenever `list` or the roles change (invalidates cached rows and views).
    pub generation: u64,
}

impl Default for ModelsCache {
    fn default() -> Self {
        ModelsCache {
            state: LoadState::NotLoaded,
            list: Vec::new(),

            providers: Vec::new(),
            index: HashMap::new(),
            roles: Vec::new(),
            session_roles: None,
            session_preset: None,
            provider_names: HashMap::new(),
            included: Default::default(),
            picker_request: 0,
            task_model: None,
            generation: 0,
        }
    }
}

impl ModelsCache {
    pub fn begin(&mut self) {
        self.state = LoadState::Loading;
    }

    pub fn finish(&mut self, result: Result<Vec<ModelInfo>, String>) {
        match result {
            Ok(list) => {
                self.index = list
                    .iter()
                    .enumerate()
                    .map(|(i, m)| (m.selector.clone(), i))
                    .collect();

                {
                    self.providers = provider_counts(&list);
                }
                self.list = list;
                self.state = LoadState::Ready;
                self.generation += 1;
            }
            Err(e) => self.state = LoadState::Failed(e),
        }
    }

    pub fn get(&self, selector: &str) -> Option<&ModelInfo> {
        self.index.get(selector).and_then(|&i| self.list.get(i))
    }

    pub fn providers(&self) -> &[(String, usize)] {
        &self.providers
    }

    pub fn all(&self) -> &[ModelInfo] {
        &self.list
    }

    /// The limits omp reported after one was saved.
    pub(crate) fn apply_limits(&mut self, selector: &str, limits: ModelLimits) {
        if let Some(m) = self.index.get(selector).and_then(|&i| self.list.get_mut(i)) {
            m.context_window = limits.window.or(m.context_window);
            m.limits = Some(limits);
            self.generation += 1;
        }
    }

    /// Context window in tokens per `provider/id`, for the models that report one.
    pub fn context_windows(&self) -> HashMap<String, u64> {
        self.list
            .iter()
            .filter_map(|m| Some((m.selector.clone(), m.context_window?)))
            .collect()
    }

    pub fn is_loading(&self) -> bool {
        self.state == LoadState::Loading
    }

    /// The quick roles, `@default`, `@smol`, `@slow` first; empty until omp's settings are read.
    pub fn roles(&self) -> &[RoleEntry] {
        self.session_roles.as_deref().unwrap_or(&self.roles)
    }

    /// The heading above them, naming the session's model preset.
    pub fn roles_title(&self) -> String {
        match &self.session_preset {
            Some(preset) => format!("Roles · preset {preset}"),
            None => "Roles".to_owned(),
        }
    }

    pub(crate) fn reset_session(&mut self) -> u64 {
        self.picker_request = self.picker_request.wrapping_add(1);
        if self.session_roles.take().is_some() {
            self.session_preset = None;
            self.provider_names.clear();
            self.included.clear();
            self.generation += 1;
        }
        self.picker_request
    }

    pub(crate) fn apply_session(&mut self, request: u64, info: Value) {
        if request != self.picker_request || !info["roles"].is_object() {
            return;
        }
        self.session_roles = Some(roles_from_config(info.get("roles")));
        self.session_preset = info["preset"].as_str().map(str::to_owned);
        self.provider_names = info["providers"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect();
        self.included = info["included"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        self.generation += 1;
    }

    pub fn provider_label<'a>(&'a self, id: &'a str) -> &'a str {
        self.provider_names.get(id).map_or(id, String::as_str)
    }

    pub fn included(&self, model: &ModelInfo) -> bool {
        model.pricing == Some(Pricing::Included) || self.included.contains(&model.selector)
    }

    /// Takes the roles and the configured task-agent model of a freshly read settings catalog.
    pub fn set_roles(&mut self, catalog: &SettingsCatalog) {
        let (roles, task_model) = roles_from_catalog(catalog);
        if roles != self.roles || task_model != self.task_model {
            self.roles = roles;
            self.task_model = task_model;
            self.generation += 1;
        }
    }
}

// ------------------------------------------------------------------ pure logic

/// One line of the dropdown list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Header(String),
    /// Header of the starred models on top of the list.
    FavoritesHeader,
    /// Index into the catalog; a starred model listed under Favorites.
    Favorite(usize),
    /// Index into saved favorites; its provider/model is not currently available.
    UnavailableFavorite(usize),
    /// Index into the catalog.
    Model(usize),
    /// Header of the quick roles.
    RolesHeader,
    /// Index into the roles of the catalog.
    Role(usize),
    /// Task mode: the row that drops the session's task-agent override.
    ClearOverride,
}

/// A model matches when every query word occurs in its `provider name id` (case-insensitive).
fn matches_words(m: &ModelInfo, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let hay = format!("{} {} {}", m.provider, m.name, m.id).to_lowercase();
    words.iter().all(|w| hay.contains(w.as_str()))
}

// ------------------------------------------------------------------ quick roles

/// Roles that name no chat model (omp's media, search and judge kinds, the small helper roles):
/// switching the session to one makes no sense, so the picker leaves them out.
const NON_CHAT_ROLES: [&str; 7] = [
    "image",
    "web",
    "speech",
    "dictation",
    "judge",
    "tiny",
    "memory",
];
/// omp's quick roles, always offered and in this order.
const BUILTIN_ROLES: [&str; 3] = ["default", "smol", "slow"];

/// One quick role (`@smol`) and the model omp's config assigns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleEntry {
    pub role: String,
    /// The configured value, `:level` suffix kept; `None` = the role is not configured.
    pub model: Option<String>,
}

impl RoleEntry {
    /// What `/switch` takes for this role: omp resolves the alias itself.
    pub fn selector(&self) -> String {
        format!("@{}", self.role)
    }

    /// The configured model and its thinking level, the suffix split off.
    pub fn target(&self) -> Option<(&str, Option<&str>)> {
        self.model.as_deref().map(crate::omp_settings::split_level)
    }

    fn provider(&self) -> Option<&str> {
        self.target()
            .and_then(|(m, _)| m.split_once('/'))
            .map(|(p, _)| p)
    }
}

/// The quick roles from omp's `modelRoles` value: `@default`, `@smol`, `@slow` always (configured
/// or not), then every other chat role the config assigns a model, alphabetical. Each role once.
pub fn roles_from_config(value: Option<&Value>) -> Vec<RoleEntry> {
    let configured = value.and_then(Value::as_object);
    let model_of = |role: &str| {
        configured
            .and_then(|m| m.get(role))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let mut roles: Vec<RoleEntry> = BUILTIN_ROLES
        .iter()
        .map(|r| RoleEntry {
            role: (*r).to_owned(),
            model: model_of(r),
        })
        .collect();
    if let Some(map) = configured {
        // A name with whitespace or a colon cannot be typed as `/switch @name`.
        let mut custom: Vec<&str> = map
            .keys()
            .map(String::as_str)
            .filter(|k| {
                !BUILTIN_ROLES.contains(k)
                    && !NON_CHAT_ROLES.contains(k)
                    && !k.is_empty()
                    && !k.chars().any(|c| c.is_whitespace() || c == ':')
            })
            .collect();
        custom.sort_unstable();
        roles.extend(custom.into_iter().filter_map(|k| {
            model_of(k).map(|model| RoleEntry {
                role: k.to_owned(),
                model: Some(model),
            })
        }));
    }
    roles
}

/// The quick roles new sessions start with and the configured task-agent model (`task.agentModelOverrides.task`, first
/// pattern of a list) of omp's settings catalog.
pub fn roles_from_catalog(catalog: &SettingsCatalog) -> (Vec<RoleEntry>, Option<String>) {
    let value = |key: &str| {
        catalog
            .tabs
            .iter()
            .flat_map(|t| &t.settings)
            .find(|s| s.key == key)
            .and_then(|s| s.value.as_ref().or(s.default.as_ref()))
    };
    let task = value("task.agentModelOverrides")
        .and_then(|v| v.get("task"))
        .and_then(|t| match t {
            Value::String(s) => Some(s.as_str()),
            Value::Array(a) => a.first().and_then(Value::as_str),
            _ => None,
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let preset = StartPreset::from_config(value(PRESET_KEY), value(PRESETS_KEY));
    let roles = match preset {
        Some(preset) => roles_from_config(Some(&preset.roles_over(value("modelRoles")))),
        None => roles_from_config(value("modelRoles")),
    };
    (roles, task)
}

/// A search that starts with `@` browses the quick roles, as omp's picker does; the text after
/// the `@` narrows them.
pub fn role_query(query: &str) -> Option<&str> {
    query.trim_start().strip_prefix('@').map(str::trim)
}

/// The roles an `@` search shows: those whose name contains the text, name-prefix matches first.
fn role_rows(roles: &[RoleEntry], rest: &str) -> Vec<Row> {
    let rest = rest.to_lowercase();
    let mut hits: Vec<usize> = (0..roles.len())
        .filter(|&i| roles[i].role.to_lowercase().contains(&rest))
        .collect();
    hits.sort_by_key(|&i| !roles[i].role.to_lowercase().starts_with(&rest));
    if hits.is_empty() {
        return Vec::new();
    }
    let mut rows = vec![Row::RolesHeader];
    rows.extend(hits.into_iter().map(Row::Role));
    rows
}

/// The roles an ordinary search lists: every word occurs in `@role model`; a provider filter
/// keeps the roles whose model that provider serves.
fn role_hits(roles: &[RoleEntry], words: &[String], provider: Option<&str>) -> Vec<usize> {
    (0..roles.len())
        .filter(|&i| {
            let r = &roles[i];
            let hay = format!("@{} {}", r.role, r.model.as_deref().unwrap_or("")).to_lowercase();
            provider.is_none_or(|p| r.provider() == Some(p))
                && words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

/// Favorites first (in the order they were starred), then provider groups alphabetical with the
/// newest model first ([`deck_core::model_order`]). `provider` limits the list to one provider.
/// Favorites obey the provider filter and the search; groups without a match are omitted.
pub fn build_rows(
    models: &[ModelInfo],
    query: &str,
    provider: Option<&str>,
    favorites: &[String],
) -> Vec<Row> {
    build_rows_with_roles(models, &[], query, provider, favorites)
}

/// [`build_rows`] with the quick roles: a search starting with `@` lists only the matching roles;
/// otherwise the roles that match form a "Roles" group between the favorites and the providers.
pub fn build_rows_with_roles(
    models: &[ModelInfo],
    roles: &[RoleEntry],
    query: &str,
    provider: Option<&str>,
    favorites: &[String],
) -> Vec<Row> {
    if !roles.is_empty()
        && let Some(rest) = role_query(query)
    {
        return role_rows(roles, rest);
    }
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let wanted =
        |m: &ModelInfo| provider.is_none_or(|p| m.provider == p) && matches_words(m, &words);
    let mut rows = Vec::with_capacity(models.len() + roles.len() + 9);

    for (favorite, selector) in favorites.iter().enumerate() {
        let row = match models.iter().position(|m| m.selector == *selector) {
            Some(i) if wanted(&models[i]) => Row::Favorite(i),
            Some(_) => continue,
            None => {
                let favorite_provider = selector.split_once('/').map(|(p, _)| p);
                let searchable = selector.to_lowercase();
                if provider.is_some_and(|p| Some(p) != favorite_provider)
                    || !words.iter().all(|word| searchable.contains(word))
                {
                    continue;
                }
                Row::UnavailableFavorite(favorite)
            }
        };
        if rows.is_empty() {
            rows.push(Row::FavoritesHeader);
        }
        rows.push(row);
    }

    let hits = role_hits(roles, &words, provider);
    if !hits.is_empty() {
        rows.push(Row::RolesHeader);
        rows.extend(hits.into_iter().map(Row::Role));
    }

    // Rank within the provider's whole list, so a search never reshuffles what stays visible.
    let mut groups: Vec<(&str, Vec<usize>)> = Vec::new();
    for (i, m) in models.iter().enumerate() {
        if provider.is_some_and(|p| m.provider != p) {
            continue;
        }
        match groups.iter_mut().find(|(p, _)| *p == m.provider) {
            Some((_, v)) => v.push(i),
            None => groups.push((m.provider.as_str(), vec![i])),
        }
    }
    groups.sort_by_key(|(p, _)| p.to_lowercase());
    for (p, members) in groups {
        let pairs: Vec<(&str, &str)> = members
            .iter()
            .map(|&i| (models[i].id.as_str(), models[i].name.as_str()))
            .collect();
        let shown: Vec<usize> = deck_core::model_order::order(&pairs)
            .into_iter()
            .map(|k| members[k])
            .filter(|&i| matches_words(&models[i], &words))
            .collect();
        if shown.is_empty() {
            continue;
        }
        rows.push(Row::Header(p.to_owned()));
        rows.extend(shown.into_iter().map(Row::Model));
    }
    rows
}

/// Catalog indices in the order the palette lists models: starred first (in starring order, flagged
/// `true`), then the dropdown's provider groups without repeating the starred ones.
pub fn palette_models(models: &[ModelInfo], favorites: &[String]) -> Vec<(usize, bool)> {
    build_rows(models, "", None, favorites)
        .into_iter()
        .filter_map(|r| match r {
            Row::Favorite(i) => Some((i, true)),
            Row::Model(i) => Some((i, false)),
            Row::Header(_)
            | Row::FavoritesHeader
            | Row::UnavailableFavorite(_)
            | Row::RolesHeader
            | Row::Role(_)
            | Row::ClearOverride => None,
        })
        .fold(Vec::new(), |mut out, (i, star)| {
            if !out.iter().any(|(j, _)| *j == i) {
                out.push((i, star));
            }
            out
        })
}

/// The levels the pills offer: `off`, `auto` and the model's own; empty without thinking support.
pub fn level_options(model: Option<&ModelInfo>) -> Vec<String> {
    let Some(m) = model.filter(|m| !m.thinking.is_empty()) else {
        return Vec::new();
    };
    let mut v = vec!["off".to_owned(), "auto".to_owned()];
    v.extend(
        m.thinking
            .iter()
            .filter(|l| *l != "off" && *l != "auto")
            .cloned(),
    );
    v
}

/// The level to append to a `/switch`: only one the target model supports.
pub fn level_for_switch(target: &ModelInfo, staged: Option<&str>) -> Option<String> {
    let level = staged?;
    level_options(Some(target))
        .iter()
        .any(|l| l == level)
        .then(|| level.to_owned())
}

/// Tokens per second as omp's model browser prints them: whole from 10, one decimal below.
fn fmt_tps(tps: f64) -> String {
    if tps >= 10.0 {
        format!("{}", tps.round())
    } else {
        format!("{tps:.1}")
    }
}

/// omp's word for a rate card the `$` rates do not describe (`fixed` / unreported: `None`).
fn pricing_word(p: Option<Pricing>) -> Option<&'static str> {
    match p? {
        Pricing::Fixed => None,
        Pricing::Free => Some("free"),
        Pricing::Included => Some("included"),
        Pricing::Variable => Some("price varies"),
        Pricing::Unknown => Some("pricing unknown"),
    }
}

/// Only facts reported by omp, with the same units and precision in both pickers.
pub fn model_facts(m: &ModelInfo) -> Vec<(&'static str, String)> {
    let mut facts: Vec<(&str, String)> = Vec::new();
    if let Some(w) = m.context_window {
        facts.push(("Context", format!("{} tokens", fmt_tokens(w))));
    }
    if let Some(l) = &m.limits {
        facts.push(("Compacts at", compaction_text(m, l)));
    }
    if let Some(t) = m.max_tokens {
        facts.push(("Max output", format!("{} tokens", fmt_tokens(t))));
    }
    let list_price = m.pricing == Some(Pricing::Included)
        && m.cost_input
            .zip(m.cost_output)
            .is_some_and(|(i, o)| i > 0. || o > 0.);
    let price = match pricing_word(m.pricing).filter(|_| !list_price) {
        Some(word) => Some(word.to_owned()),
        None => m.cost_input.zip(m.cost_output).map(|(i, o)| {
            let mut s = format!("${} in · ${} out", fmt_price(i), fmt_price(o));
            if let Some(c) = m.cost_cache_read.filter(|c| *c > 0.0) {
                s.push_str(&format!(" · ${} cache read", fmt_price(c)));
            }
            s + " per M tokens"
        }),
    };
    if let Some(price) = price {
        facts.push(("Price", price));
    }
    if let Some(s) = &m.measured {
        let mut speed = format!("{} t/s", fmt_tps(s.tps));
        if let Some(tier) = &s.tier {
            speed.push_str(&format!(" ({tier} tier)"));
        }
        if let Some(ms) = s.ttft_ms {
            let secs = ms / 1000.0;
            if secs >= 10.0 {
                speed.push_str(&format!(" · {secs:.0} s to first token"));
            } else {
                speed.push_str(&format!(" · {secs:.1} s to first token"));
            }
        }
        let n = s.samples.round().max(1.0);
        speed.push_str(&format!(
            " · measured here, {n:.0} sample{}",
            if n == 1.0 { "" } else { "s" }
        ));
        facts.push(("Speed", speed));
    } else if let Some(tps) = m.catalog_tps {
        facts.push(("Speed", format!("~{} t/s (catalog estimate)", fmt_tps(tps))));
    }
    if let Some(iq) = m.intelligence {
        facts.push(("Intelligence", format!("{} (catalog score)", iq.round())));
    }
    if !m.input.is_empty() {
        facts.push(("Input", m.input.join(" · ")));
    }
    if let Some(r) = m.reasoning {
        facts.push(("Reasoning", if r { "yes" } else { "no" }.to_owned()));
    }
    facts
}

// ------------------------------------------------------------------ limits

/// The two limits a model can have of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    /// Where omp compacts (`compaction.modelThresholds`).
    Compact,
    /// The context window (`modelOverrides` in omp's `models.yml`).
    Window,
}

/// The last limit change of the model `selector` that has not simply succeeded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LimitWork {
    pub selector: String,
    pub limit: Limit,
    pub state: LimitState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LimitState {
    Saving,
    /// omp's warning; [`PickerAction::ConfirmLimit`] saves the same text anyway.
    Confirm {
        warning: String,
        text: String,
    },
    Failed(String),
}

/// `272K tokens · global setting`.
pub fn compaction_text(m: &ModelInfo, l: &ModelLimits) -> String {
    let by = match l.source.as_deref() {
        Some("global") => "global setting".to_owned(),
        Some(key) if key == m.selector => "set for this model".to_owned(),
        Some(key) if key != "default" => format!("rule {key}"),
        _ => "omp's default".to_owned(),
    };
    let Some(tokens) = l.tokens else {
        return "Auto-compaction is off".to_owned();
    };
    let basis = l
        .basis
        .as_deref()
        .filter(|b| *b != "fixed")
        .map_or_else(String::new, |b| format!("{b}, "));
    format!("{} tokens · {basis}{by}", fmt_tokens(tokens))
}

/// What a saved limit means now: `Claude Opus compacts at 600K`.
pub(crate) fn limit_saved(name: &str, limit: Limit, l: &ModelLimits) -> String {
    let tokens = |n: Option<u64>| n.map_or_else(|| "?".to_owned(), fmt_tokens);
    match limit {
        Limit::Compact if l.tokens.is_none() => {
            format!("Saved for {name}. Auto-compaction is off")
        }
        Limit::Compact => format!("{name} compacts at {}", tokens(l.tokens)),
        Limit::Window => format!(
            "{name} has a {} context window and compacts at {}",
            tokens(l.window),
            tokens(l.tokens)
        ),
    }
}

/// The text a limit's field starts with: the model's own value, empty when it has none that the
/// field can express (omp's scaled `400k` base).
pub fn limit_text(l: &ModelLimits, limit: Limit) -> String {
    match limit {
        Limit::Compact => match l.own.as_deref() {
            Some(own) if own.ends_with('%') => own.to_owned(),
            Some(own) => own.strip_prefix('f').unwrap_or_default().to_owned(),
            None => String::new(),
        },
        Limit::Window => match l.own_window {
            Some(n) if n % 1_000_000 == 0 => format!("{}m", n / 1_000_000),
            Some(n) if n % 1_000 == 0 => format!("{}k", n / 1_000),
            Some(n) => n.to_string(),
            None => String::new(),
        },
    }
}

/// `600k`, `1.5m`, `272,000 tokens` → a whole number of tokens.
pub fn parse_tokens(text: &str) -> Option<u64> {
    let text = text.trim().to_ascii_lowercase();
    let text = text.strip_suffix("tokens").unwrap_or(&text).trim_end();
    let (digits, scale) = match text.chars().last()? {
        'k' => (&text[..text.len() - 1], 1_000),
        'm' => (&text[..text.len() - 1], 1_000_000),
        _ => (text, 1),
    };
    let digits: String = digits
        .chars()
        .filter(|c| !matches!(c, ',' | '_' | ' '))
        .collect();
    let (whole, part) = digits.split_once('.').unwrap_or((&digits, ""));
    if whole.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let mut tokens = whole.parse::<u64>().ok()?.checked_mul(scale)?;
    let mut unit = scale;
    for digit in part.bytes() {
        // A second '.' is no digit; more places than the unit has are no whole token.
        let digit = u64::from(digit.checked_sub(b'0')?);
        if digit > 0 && unit % 10 != 0 {
            return None;
        }
        unit /= 10;
        tokens = tokens.checked_add(digit * unit)?;
    }
    // omp's numbers are JavaScript's.
    (1..=9_007_199_254_740_991)
        .contains(&tokens)
        .then_some(tokens)
}

/// The change `text` asks for; empty text drops the model's own value.
pub(crate) fn limit_change(limit: Limit, text: &str) -> Result<LimitChange, &'static str> {
    let text = text.trim();
    Ok(match limit {
        Limit::Window if text.is_empty() => LimitChange::Window(None),
        Limit::Window => LimitChange::Window(Some(
            parse_tokens(text).ok_or("Enter a token count, such as 400k or 1m")?,
        )),
        Limit::Compact => LimitChange::Compact {
            // omp reads a bare count as a base it scales; people mean "compact there".
            input: if text.is_empty() || text.ends_with('%') {
                text.to_owned()
            } else {
                let count = parse_tokens(text)
                    .ok_or("Enter a token count such as 600k, or a share such as 80%")?;
                format!("f{count}")
            },
            confirmed: false,
        },
    })
}

// ------------------------------------------------------------------ UI

#[derive(Default)]
pub struct PickerState {
    /// The last change of a model's limits, until it succeeded or another one started.
    limit: Option<LimitWork>,
    /// Open the popup on the next drawn frame (the command palette's "Switch model…", omp's own
    /// model picker redirected): asked at, so a request nobody drew for does not open it later.
    open_requested: Option<std::time::Instant>,
    /// The task-agent model each tab's last `TaskModelOverride` left in effect (omp has no read
    /// path for the session-only layer), keyed by the tab.
    task_overrides: HashMap<u64, Option<String>>,
}

impl PickerState {
    /// Ask for the dropdown to open as if its chip had been clicked.
    pub fn request_open(&mut self) {
        self.open_requested = Some(std::time::Instant::now());
    }

    /// What became of the last change of `selector`'s `limit`; `None`: nothing to report.
    pub fn limit_state(&self, selector: &str, limit: Limit) -> Option<&LimitState> {
        self.limit
            .as_ref()
            .filter(|w| w.selector == selector && w.limit == limit)
            .map(|w| &w.state)
    }

    pub fn limit_saving(&self) -> bool {
        matches!(&self.limit, Some(w) if w.state == LimitState::Saving)
    }

    /// The change [`LimitState::Confirm`] waits for.
    pub(crate) fn warned_limit(&self) -> Option<(String, Limit, String)> {
        match &self.limit {
            Some(LimitWork {
                selector,
                limit,
                state: LimitState::Confirm { text, .. },
            }) => Some((selector.clone(), *limit, text.clone())),
            _ => None,
        }
    }

    pub(crate) fn set_limit_work(&mut self, work: Option<LimitWork>) {
        self.limit = work;
    }

    /// Remember the model task agents of `tab` run on now (omp's reply to `TaskModelOverride`:
    /// the override, else the configured model; `None` = they inherit the session's).
    pub fn record_task_override(&mut self, tab: u64, effective: Option<String>) {
        self.task_overrides.insert(tab, effective);
    }

    /// The model task agents of `tab` run on: what omp last answered for the tab, else the
    /// configured one; `None` = they inherit the session's.
    pub(crate) fn task_now<'a>(
        &'a self,
        catalog: &'a ModelsCache,
        tab: Option<u64>,
    ) -> Option<&'a str> {
        tab.and_then(|t| self.task_overrides.get(&t))
            .unwrap_or(&catalog.task_model)
            .as_deref()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PickerAction {
    /// `/switch <selector>[:level]`; the selector is a model or a role alias (`@smol`).
    Switch {
        selector: String,
        level: Option<String>,
    },
    /// `/effort <level>`
    Effort(String),
    Refresh,
    /// Star / unstar a model (by selector).
    ToggleFavorite(String),
    /// Limit the list to one provider (`None` = all providers).
    SetProvider(Option<String>),
    /// Open the login wizard, preselected to a provider (`None`: the provider list).
    Login(Option<String>),
    /// Save the typed `text` as the model's own limit; empty text drops it.
    SetLimit {
        selector: String,
        limit: Limit,
        text: String,
    },
    /// Save what [`LimitState::Confirm`] warned about.
    ConfirmLimit,
    /// Forget the last limit change's error or warning.
    ForgetLimit,
}

/// Why task mode is unavailable for a tab whose live-control link is `link`.
pub fn task_unavailable(link: Link) -> Option<&'static str> {
    match link {
        Link::Live => None,
        Link::Connecting => Some("Live control is still connecting; try again in a moment"),
        Link::ReadOnly => Some("Needs live control; this tab runs without it"),
        Link::Lost => Some("Needs live control; the connection to this tab was lost"),
        Link::Ended => Some("omp has exited in this tab"),
    }
}

/// `(provider, models)` alphabetical (case-insensitive).
fn provider_counts(models: &[ModelInfo]) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for m in models {
        match counts.iter_mut().find(|(p, _)| *p == m.provider) {
            Some((_, n)) => *n += 1,
            None => counts.push((m.provider.clone(), 1)),
        }
    }
    counts.sort_by_key(|(p, _)| p.to_lowercase());
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(provider: &str, id: &str, name: &str, thinking: &[&str]) -> ModelInfo {
        ModelInfo {
            selector: format!("{provider}/{id}"),
            provider: provider.to_owned(),
            id: id.to_owned(),
            name: name.to_owned(),
            context_window: Some(100_000),
            thinking: thinking.iter().map(|s| (*s).to_owned()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn signed_out_provider_favorites_stay_visible() {
        let favorites = favs(&["anthropic/claude-opus-5-5"]);
        let rows = build_rows(&[], "", None, &favorites);
        assert_eq!(rows.first(), Some(&Row::FavoritesHeader));
        assert_eq!(
            rows.len(),
            2,
            "the saved favorite remains visible without its provider"
        );
        assert_eq!(favorites, ["anthropic/claude-opus-5-5"]);
        assert_eq!(
            build_rows(&[], "OPUS anthropic", Some("anthropic"), &favorites),
            rows
        );
        assert!(build_rows(&[], "sonnet", None, &favorites).is_empty());
        assert!(build_rows(&[], "", Some("other"), &favorites).is_empty());
        let mut config = deck_core::config::AppConfig {
            favorite_models: favorites,
            ..Default::default()
        };
        config.toggle_favorite("other/other-model");
        let returned = vec![model("anthropic", "claude-opus-5-5", "Opus", &[])];
        assert_eq!(
            &build_rows(&returned, "", None, &config.favorite_models)[..3],
            &[
                Row::FavoritesHeader,
                Row::Favorite(0),
                Row::UnavailableFavorite(1)
            ]
        );
        config.toggle_favorite("other/other-model");
        assert_eq!(config.favorite_models, ["anthropic/claude-opus-5-5"]);
    }

    #[test]
    fn palette_lists_starred_models_first_and_once() {
        let models = vec![
            model("beta", "b1", "B", &[]),
            model("alpha", "a1", "A", &[]),
            model("alpha", "a2", "A2", &[]),
        ];
        let favs = vec![
            "alpha/a2".to_owned(),
            "beta/b1".to_owned(),
            "gone/x".to_owned(),
        ];
        let list = palette_models(&models, &favs);
        assert_eq!(list[..2], [(2, true), (0, true)]);
        let mut rest: Vec<usize> = list[2..].iter().map(|(i, _)| *i).collect();
        assert!(list[2..].iter().all(|(_, star)| !star));
        rest.sort_unstable();
        assert_eq!(rest, vec![1], "a starred model is not listed again");
    }

    fn catalog() -> Vec<ModelInfo> {
        vec![
            model("zeta", "z1", "Zed One", &[]),
            model(
                "anthropic",
                "claude-opus-5-5",
                "Claude Opus 5.5",
                &["low", "high"],
            ),
            model("anthropic", "claude-haiku", "Claude Haiku", &["low"]),
        ]
    }

    fn favs(sels: &[&str]) -> Vec<String> {
        sels.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn rows_group_by_provider_newest_first() {
        let rows = build_rows(&catalog(), "", None, &[]);
        assert_eq!(
            rows,
            vec![
                Row::Header("anthropic".to_owned()),
                Row::Model(1),
                Row::Model(2),
                Row::Header("zeta".to_owned()),
                Row::Model(0),
            ]
        );
    }

    #[test]
    fn search_requires_every_word_and_drops_empty_groups() {
        let c = catalog();
        assert_eq!(
            build_rows(&c, "OPUS 5.5", None, &[]),
            vec![Row::Header("anthropic".to_owned()), Row::Model(1)]
        );
        assert_eq!(
            build_rows(&c, "zeta one", None, &[]),
            vec![Row::Header("zeta".to_owned()), Row::Model(0)]
        );
        assert!(build_rows(&c, "opus zed", None, &[]).is_empty());
    }

    #[test]
    fn provider_filter_limits_groups() {
        let c = catalog();
        assert_eq!(
            build_rows(&c, "", Some("zeta"), &[]),
            vec![Row::Header("zeta".to_owned()), Row::Model(0)]
        );
        assert!(build_rows(&c, "", Some("nobody"), &[]).is_empty());
        assert_eq!(
            provider_counts(&c),
            vec![("anthropic".to_owned(), 2), ("zeta".to_owned(), 1)]
        );
    }

    #[test]
    fn favorites_lead_in_star_order_and_obey_filter_and_search() {
        let c = catalog();
        let f = favs(&["zeta/z1", "anthropic/claude-haiku", "gone/missing"]);
        let rows = build_rows(&c, "", None, &f);
        assert_eq!(
            rows[..4],
            [
                Row::FavoritesHeader,
                Row::Favorite(0),
                Row::Favorite(2),
                Row::UnavailableFavorite(2),
            ]
        );
        // Still listed in their provider groups.
        assert_eq!(rows.len(), 4 + 5);
        // Provider filter hides other providers' favorites.
        assert_eq!(
            build_rows(&c, "", Some("anthropic"), &f)[..2],
            [Row::FavoritesHeader, Row::Favorite(2)]
        );
        // Search narrows the favorites; no match, no section.
        let rows = build_rows(&c, "zed", None, &f);
        assert_eq!(rows[..2], [Row::FavoritesHeader, Row::Favorite(0)]);
        assert!(!build_rows(&c, "opus", None, &f).contains(&Row::FavoritesHeader));
    }

    #[test]
    fn typed_token_counts_are_whole_and_bounded() {
        for (text, tokens) in [
            ("600k", Some(600_000)),
            (" 1.05M ", Some(1_050_000)),
            ("272,000 tokens", Some(272_000)),
            ("1.2345k", None),
            ("1.2340k", Some(1_234)),
            ("0", None),
            ("k", None),
            (".5m", None),
            ("1.2.3k", None),
            ("-5k", None),
            ("99999999999999999999", None),
            ("9007199254740992", None),
            ("80%", None),
        ] {
            assert_eq!(parse_tokens(text), tokens, "{text}");
        }
    }

    #[test]
    fn typed_limits_become_omps_exact_trigger_and_back() {
        let compact = |text| match limit_change(Limit::Compact, text) {
            Ok(LimitChange::Compact { input, .. }) => input,
            other => panic!("{other:?}"),
        };
        assert_eq!(compact("600k"), "f600000");
        assert_eq!(compact(" 80% "), "80%");
        assert_eq!(compact("  "), "");
        assert!(limit_change(Limit::Compact, "soon").is_err());
        assert_eq!(
            limit_change(Limit::Window, ""),
            Ok(LimitChange::Window(None))
        );
        assert!(limit_change(Limit::Window, "80%").is_err());
        let own = |own: &str| ModelLimits {
            own: Some(own.to_owned()),
            own_window: Some(1_048_576),
            ..Default::default()
        };
        assert_eq!(limit_text(&own("f600k"), Limit::Compact), "600k");
        // A scaled base is not where omp compacts: never shown as if it were.
        assert_eq!(limit_text(&own("400k"), Limit::Compact), "");
        assert_eq!(limit_text(&own("80%"), Limit::Window), "1048576");
    }

    #[test]
    fn level_options_add_off_and_auto() {
        let c = catalog();
        assert_eq!(level_options(Some(&c[1])), ["off", "auto", "low", "high"]);
        assert!(level_options(Some(&c[0])).is_empty());
        assert!(level_options(None).is_empty());
    }

    #[test]
    fn staged_level_only_applies_when_supported() {
        let c = catalog();
        assert_eq!(
            level_for_switch(&c[1], Some("high")).as_deref(),
            Some("high")
        );
        assert_eq!(level_for_switch(&c[1], Some("off")).as_deref(), Some("off"));
        assert_eq!(level_for_switch(&c[1], Some("xhigh")), None);
        assert_eq!(level_for_switch(&c[0], Some("high")), None);
        assert_eq!(level_for_switch(&c[1], None), None);
    }
}

#[cfg(test)]
mod roles_and_task_tests {
    use deck_core::omp::{Setting, SettingKind, SettingsTab};
    use serde_json::json;

    use super::*;

    fn role(name: &str, model: Option<&str>) -> RoleEntry {
        RoleEntry {
            role: name.to_owned(),
            model: model.map(str::to_owned),
        }
    }

    fn model(provider: &str, id: &str) -> ModelInfo {
        ModelInfo {
            selector: format!("{provider}/{id}"),
            provider: provider.to_owned(),
            id: id.to_owned(),
            name: id.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn a_late_preset_cannot_replace_the_current_sessions_roles_or_included_prices() {
        let mut cache = ModelsCache::default();
        let old = cache.reset_session();
        let current = cache.reset_session();
        cache.apply_session(current, json!({"roles":{"slow":"subq/fast:high"},"providers":{"subq":"SubQ"},"included":["subq/fast"]}));
        cache.apply_session(old, json!({"roles":{"slow":"other/model"}}));
        assert_eq!(
            cache
                .roles()
                .iter()
                .find(|r| r.role == "slow")
                .unwrap()
                .model
                .as_deref(),
            Some("subq/fast:high")
        );
        assert_eq!(cache.provider_label("subq"), "SubQ");
        let mut m = model("subq", "fast");
        assert!(cache.included(&m));
        cache.reset_session();
        assert!(!cache.included(&m));
        m.pricing = Some(Pricing::Included);
        m.cost_input = Some(1.);
        m.cost_output = Some(4.);
        assert!(
            model_facts(&m)
                .iter()
                .any(|(k, v)| *k == "Price" && v.contains("$1") && v.contains("$4"))
        );
    }

    fn catalog_with(settings: Vec<(&str, SettingKind, Value)>) -> SettingsCatalog {
        SettingsCatalog {
            tabs: vec![SettingsTab {
                id: "model".into(),
                label: "Model".into(),
                settings: settings
                    .into_iter()
                    .map(|(key, kind, value)| Setting {
                        key: key.into(),
                        kind,
                        value: Some(value),
                        default: None,
                        description: String::new(),
                        secret: false,
                    })
                    .collect(),
            }],
        }
    }

    /// The role names in list order.
    fn names(roles: &[RoleEntry]) -> Vec<&str> {
        roles.iter().map(|r| r.role.as_str()).collect()
    }

    #[test]
    fn role_list_is_the_builtins_then_custom_roles_without_duplicates() {
        let roles = roles_from_config(Some(&json!({
            "smol": "a/b:low",
            "review": "c/d",
            "default": "x/y",
            "commit": "e/f",
            // Not chat roles, not typable, or not configured: never offered.
            "image": "g/h",
            "tiny": "i/j",
            "bad name": "k/l",
            "a:b": "m/n",
            "blank": "  ",
            "number": 3,
        })));
        assert_eq!(
            names(&roles),
            ["default", "smol", "slow", "commit", "review"]
        );
        assert_eq!(roles[0].model.as_deref(), Some("x/y"));
        assert_eq!(roles[1].model.as_deref(), Some("a/b:low"));
        assert_eq!(
            roles[2].model, None,
            "an unconfigured built-in is still listed"
        );
        let mut unique = names(&roles);
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), roles.len());

        for nothing in [None, Some(&json!(null)), Some(&json!([1, 2]))] {
            let roles = roles_from_config(nothing);
            assert_eq!(names(&roles), ["default", "smol", "slow"]);
            assert!(roles.iter().all(|r| r.model.is_none()));
        }
    }

    #[test]
    fn roles_and_task_model_come_from_the_settings_catalog() {
        let mut cache = ModelsCache::default();
        let list = catalog_with(vec![
            (
                "modelRoles",
                SettingKind::Record,
                json!({"default": "a/b", "plan": "c/d:high"}),
            ),
            (
                "task.agentModelOverrides",
                SettingKind::Record,
                json!({"task": ["e/f", "g/h"], "explore": "i/j"}),
            ),
        ]);
        cache.set_roles(&list);
        assert_eq!(names(cache.roles()), ["default", "smol", "slow", "plan"]);
        assert_eq!(cache.task_model.as_deref(), Some("e/f"));
        let generation = cache.generation;
        cache.set_roles(&list);
        assert_eq!(
            cache.generation, generation,
            "unchanged roles keep the cached rows"
        );

        cache.set_roles(&catalog_with(vec![(
            "task.agentModelOverrides",
            SettingKind::Record,
            json!({"task": "k/l"}),
        )]));
        assert_eq!(names(cache.roles()), ["default", "smol", "slow"]);
        assert_eq!(cache.task_model.as_deref(), Some("k/l"));
        assert!(cache.generation > generation);
        cache.set_roles(&catalog_with(vec![]));
        assert_eq!(cache.task_model, None);
    }

    #[test]
    fn an_at_search_lists_only_the_matching_roles_prefix_matches_first() {
        let roles = vec![
            role("default", Some("a/b")),
            role("smol", Some("a/c")),
            role("slow", None),
            role("lint", Some("a/d")),
        ];
        let models = vec![model("a", "b"), model("a", "c")];
        let list = |q: &str| build_rows_with_roles(&models, &roles, q, None, &[]);
        assert_eq!(
            list("@"),
            [
                Row::RolesHeader,
                Row::Role(0),
                Row::Role(1),
                Row::Role(2),
                Row::Role(3)
            ],
            "roles lead in their list order and no model follows"
        );
        // `l` starts "lint" and only occurs inside the others.
        assert_eq!(
            list("@l"),
            [
                Row::RolesHeader,
                Row::Role(3),
                Row::Role(0),
                Row::Role(1),
                Row::Role(2)
            ]
        );
        assert_eq!(
            list("  @ S "),
            [Row::RolesHeader, Row::Role(1), Row::Role(2)]
        );
        assert_eq!(list("@SMOL"), [Row::RolesHeader, Row::Role(1)]);
        assert!(list("@nothing").is_empty());
        // Without roles an `@` query is an ordinary (empty) model search.
        assert!(build_rows_with_roles(&models, &[], "@", None, &[]).is_empty());
    }

    #[test]
    fn roles_form_a_group_between_favorites_and_providers() {
        let roles = vec![
            role("default", Some("a/b")),
            role("smol", Some("z/c:low")),
            role("slow", None),
        ];
        let models = vec![model("a", "b"), model("z", "c")];
        let favorites = vec!["z/c".to_owned()];
        let rows = build_rows_with_roles(&models, &roles, "", None, &favorites);
        assert_eq!(
            rows[..7],
            [
                Row::FavoritesHeader,
                Row::Favorite(1),
                Row::RolesHeader,
                Row::Role(0),
                Row::Role(1),
                Row::Role(2),
                Row::Header("a".to_owned()),
            ]
        );
        // Words match `@role model`, so a model name finds the roles that use it.
        assert_eq!(
            build_rows_with_roles(&models, &roles, "z/c", None, &[])[..2],
            [Row::RolesHeader, Row::Role(1)]
        );
        // A provider filter keeps the roles whose model that provider serves (an unset role has none).
        assert_eq!(
            build_rows_with_roles(&models, &roles, "", Some("a"), &[])[..2],
            [Row::RolesHeader, Row::Role(0)]
        );
        // The plain picker passes no roles.
        assert!(!build_rows(&models, "", None, &[]).contains(&Row::RolesHeader));
    }

    #[test]
    fn picking_sends_the_selector_strings_omp_takes() {
        assert_eq!(role("smol", Some("a/b:low")).selector(), "@smol");
        assert_eq!(role("review", None).selector(), "@review");
        assert_eq!(
            role("smol", Some("a/b:low")).target(),
            Some(("a/b", Some("low")))
        );
        assert_eq!(role("slow", Some("a/b")).target(), Some(("a/b", None)));
        assert_eq!(role("slow", None).target(), None);
        assert_eq!(role_query("@smol"), Some("smol"));
        assert_eq!(role_query("smol"), None);
    }

    #[test]
    fn task_agents_need_live_control() {
        assert_eq!(task_unavailable(Link::Live), None);
        for link in [Link::Connecting, Link::ReadOnly, Link::Lost, Link::Ended] {
            assert!(task_unavailable(link).is_some(), "{link:?}");
        }
    }

    #[test]
    fn the_task_model_in_effect_is_omps_last_answer_else_its_config() {
        let mut cache = ModelsCache::default();
        cache.set_roles(&catalog_with(vec![(
            "task.agentModelOverrides",
            SettingKind::Record,
            json!({"task": "cfg/m"}),
        )]));
        let mut state = PickerState::default();
        assert_eq!(state.task_now(&cache, Some(1)), Some("cfg/m"));
        state.record_task_override(1, Some("set/m".to_owned()));
        assert_eq!(state.task_now(&cache, Some(1)), Some("set/m"));
        // Another tab is unaffected; an answer of "nothing" is remembered too.
        assert_eq!(state.task_now(&cache, Some(2)), Some("cfg/m"));
        state.record_task_override(2, None);
        assert_eq!(state.task_now(&cache, Some(2)), None);
        assert_eq!(state.task_now(&cache, None), Some("cfg/m"));
    }
}

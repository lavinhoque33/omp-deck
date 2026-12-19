//! Usage → Accounts: the credentials omp has stored (from `Topic::OmpAccounts`), one card per
//! provider, with the usage state merged in and the login wizard's entry points: "Add account…",
//! "Log in again" on the accounts omp cannot use, "Log out…".

use deck_core::omp::auth::{LoginProvider, StoredAccount};

/// One credential store (aliases such as `devin-cli` / `devin-windsurf` share one): the login
/// id omp's logout takes, the name shown, the env/config origin and the stored accounts.
#[derive(Debug, PartialEq)]
pub struct StoreGroup<'a> {
    pub store: &'a str,
    pub login_id: &'a str,
    pub name: &'a str,
    /// An environment variable or config entry omp also reads (never logged out here).
    pub external: Option<String>,
    pub accounts: &'a [StoredAccount],
}

/// The stores signed in, in omp's order: stored accounts or an env/config key.
pub fn store_groups(providers: &[LoginProvider]) -> Vec<StoreGroup<'_>> {
    let mut out: Vec<StoreGroup<'_>> = Vec::new();
    for p in providers {
        if out.iter().any(|g| g.store == p.store) {
            continue;
        }
        // The alias listing the stored accounts is the one omp's logout takes; the entry that
        // owns the store names the group.
        let same = || providers.iter().filter(|q| q.store == p.store);
        let owner = same().find(|q| !q.accounts.is_empty());
        let main = same().find(|q| q.id == p.store).or(owner).unwrap_or(p);
        let external = same().filter_map(|q| q.origin.as_ref()).find_map(|o| {
            match (o.kind.as_str(), &o.env_var) {
                ("env", Some(v)) => Some(format!("env: {v}")),
                ("env", None) => Some("environment".to_owned()),
                // A stored credential is listed as an account already.
                ("oauth" | "api_key", _) => None,
                (other, _) => Some(other.to_owned()),
            }
        });
        if owner.is_none() && external.is_none() {
            continue;
        }
        out.push(StoreGroup {
            store: &p.store,
            login_id: &owner.unwrap_or(main).id,
            name: &main.name,
            external,
            accounts: owner.map_or(&[][..], |q| q.accounts.as_slice()),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use deck_core::omp::auth::AuthOrigin;

    use super::*;

    fn provider(id: &str, store: &str) -> LoginProvider {
        LoginProvider {
            id: id.into(),
            name: format!("{id} name"),
            available: true,
            store: store.into(),
            disabled: false,
            origin: None,
            accounts: Vec::new(),
        }
    }

    fn account(id: i64, label: &str) -> StoredAccount {
        StoredAccount {
            credential_id: id,
            label: label.into(),
            detail: String::new(),
            kind: "oauth".into(),
            active: id == 1,
        }
    }

    #[test]
    fn aliases_of_one_store_make_one_group_and_env_only_stores_cannot_log_out() {
        let mut devin_cli = provider("devin-cli", "devin");
        devin_cli.accounts.push(account(1, "a@x.test"));
        devin_cli.origin = Some(AuthOrigin {
            kind: "oauth".into(),
            env_var: None,
        });
        let mut devin_ws = provider("devin-windsurf", "devin");
        devin_ws.accounts.push(account(1, "a@x.test"));
        devin_ws.origin = Some(AuthOrigin {
            kind: "env".into(),
            env_var: Some("WINDSURF_KEY".into()),
        });
        let mut openai = provider("openai", "openai");
        openai.origin = Some(AuthOrigin {
            kind: "env".into(),
            env_var: Some("OPENAI_API_KEY".into()),
        });
        let mut zai = provider("zai-coding-plan", "zai");
        zai.accounts.push(account(2, "key"));
        zai.origin = Some(AuthOrigin {
            kind: "api_key".into(),
            env_var: None,
        });
        let list = vec![
            provider("anthropic", "anthropic"),
            devin_cli,
            devin_ws,
            openai,
            zai,
        ];
        let groups = store_groups(&list);
        let summary: Vec<_> = groups
            .iter()
            .map(|g| (g.store, g.login_id, g.accounts.len(), g.external.as_deref()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("devin", "devin-cli", 1, Some("env: WINDSURF_KEY")),
                ("openai", "openai", 0, Some("env: OPENAI_API_KEY")),
                ("zai", "zai-coding-plan", 1, None),
            ]
        );
        assert_eq!(groups[0].name, "devin-cli name");
    }
}

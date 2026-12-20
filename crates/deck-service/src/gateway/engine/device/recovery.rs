//! Recovery views only expose session/project IDs, relative deltas and account labels.
use super::{Canon, bad, cut, fit_feed, resolve_project, views};
use crate::gateway::protocol::{CheckpointsView, Mutation, OmpAccountsView};
use deck_core::{checkpoints::CheckpointKind, sessions::ProjectGroup, usage};
use deck_remote::api::{
    self, AccountChange, AccountView, ApiError, Feed, FeedValue, Op, ReplyResult, Resp,
};
use sha2::{Digest, Sha256};
use std::path::Path;

pub(super) fn requires_feature(op: &Op) -> bool {
    match op {
        Op::Subscribe { feed } | Op::Unsubscribe { feed } => {
            matches!(feed, Feed::Checkpoints { .. } | Feed::Accounts {})
        }
        Op::CheckpointPreview { .. }
        | Op::CheckpointRestore { .. }
        | Op::LocalBranches { .. }
        | Op::SwitchBranch { .. }
        | Op::AccountsRefresh {}
        | Op::AccountChange { .. } => true,
        _ => false,
    }
}

pub(super) fn checkpoints(feed: &Feed, view: CheckpointsView, canon: &Canon) -> Option<Vec<u8>> {
    if view.session_id.is_none() && view.error.is_none() {
        return None;
    }
    let repo = view.repo.map(|dir| canon.display(&dir));
    let error = view.error.map(|e| canon.scrub(&e));
    let items: Vec<_> = view
        .items
        .into_iter()
        .map(|item| api::CheckpointView {
            seq: item.seq,
            at_unix_ms: item.at_unix_ms,
            prompt: cut(&item.prompt, 512),
            safety: item.kind == CheckpointKind::Rollback,
        })
        .collect();
    fit_feed(feed, &items, |items, truncated| FeedValue::Checkpoints {
        items,
        repo: repo.clone(),
        error: error.clone(),
        truncated,
    })
}

pub(super) fn preview(session: &Path, seq: u32) -> ReplyResult {
    let Ok((preview, rows, total)) = super::super::checkpoints::preview(session, seq) else {
        return ReplyResult::Err(bad(
            "Checkpoint preview unavailable. Refresh the session and try again.",
        ));
    };
    let files: Vec<_> = rows
        .into_iter()
        .map(|f| api::FileDelta {
            path: f.path,
            old_path: f.old_path,
            added: f.added,
            removed: f.removed,
            status: f.status,
        })
        .collect();
    views::fit_reply(&files, |files, truncated| Resp::CheckpointPreview {
        preview: preview.clone(),
        truncated: truncated || files.len() < total as usize,
        files,
        total,
    })
}

pub(super) fn branches(dir: &Path) -> ReplyResult {
    let Ok((current, names)) = deck_core::worktree::local_branches(dir) else {
        return ReplyResult::Err(bad("Cannot list local branches for this project"));
    };
    views::fit_reply(&names, |branches, truncated| Resp::LocalBranches {
        current: current.clone(),
        branches,
        truncated,
    })
}

fn opaque(value: impl serde::Serialize) -> String {
    views::hex16(&Sha256::digest(
        serde_json::to_vec(&value).expect("account identity"),
    ))
}

fn stored_id(epoch: &str, provider: &str, account: &deck_core::omp::auth::StoredAccount) -> String {
    opaque((
        epoch,
        provider,
        account.credential_id,
        &account.label,
        &account.kind,
        &account.detail,
    ))
}

fn routing_id(epoch: &str, provider: &str, account: &usage::PolicyAccount) -> String {
    let policy = account
        .policy
        .as_ref()
        .map(|p| (p.priority, p.own_reserve(), p.reclaim_above_pct));
    opaque((epoch, provider, &account.identity, policy))
}

pub(super) fn providers(snapshot: Option<&usage::UsageSnapshot>) -> Vec<usage::PolicyProvider> {
    snapshot.map_or_else(Vec::new, |s| {
        usage::policy_providers(s, super::unix_ms(std::time::SystemTime::now()) as i64)
    })
}

pub(super) fn accounts(
    feed: &Feed,
    epoch: &str,
    auth: &OmpAccountsView,
    policies: Vec<usage::PolicyProvider>,
    fetching: bool,
) -> Option<Vec<u8>> {
    let mut list = Vec::new();
    let mut stores = std::collections::HashSet::new();
    let mut external = std::collections::HashSet::new();
    for p in &auth.providers {
        for a in p.accounts.iter().filter(|_| !stores.contains(&p.store)) {
            list.push(AccountView {
                id: stored_id(epoch, &p.id, a),
                provider: p.id.clone(),
                label: cut(&a.label, 256),
                kind: "stored".into(),
                active: a.active,
                manageable: true,
                reserve: None,
                reclaim: None,
                metered: false,
            });
        }
        if !p.accounts.is_empty() {
            stores.insert(&p.store);
        }
        if let Some(origin) = &p.origin
            && !matches!(origin.kind.as_str(), "oauth" | "api_key")
            && external.insert(&p.store)
        {
            list.push(AccountView {
                id: opaque((epoch, &p.id)),
                provider: p.id.clone(),
                label: cut(&origin.kind, 128),
                kind: "external".into(),
                active: !p.disabled,
                manageable: false,
                reserve: None,
                reclaim: None,
                metered: false,
            });
        }
    }
    for p in policies {
        for a in p.accounts {
            let policy = a.policy.as_ref();
            list.push(AccountView {
                id: routing_id(epoch, &p.provider, &a),
                provider: p.provider.clone(),
                label: cut(&a.label, 256),
                kind: "routing".into(),
                active: false,
                manageable: a.key.is_some(),
                reserve: policy.and_then(|v| v.own_reserve()).map(|n| n as u32),
                reclaim: policy.and_then(|v| v.reclaim_above_pct).map(|n| n as u32),
                metered: p.usage_capable,
            });
        }
    }
    fit_feed(feed, &list, |accounts, truncated| FeedValue::Accounts {
        accounts,
        loading: auth.loading || fetching,
        error: auth
            .error
            .as_ref()
            .map(|_| "Could not refresh saved accounts".into()),
        truncated,
    })
}

pub(super) fn change(
    epoch: &str,
    auth: &OmpAccountsView,
    policies: Vec<usage::PolicyProvider>,
    groups: &[ProjectGroup],
    change: AccountChange,
) -> Result<Mutation, ApiError> {
    let stale = || bad("Accounts changed. Refresh and review your selection.");
    if auth.loading || auth.error.is_some() {
        return Err(stale());
    }
    match change {
        AccountChange::Logout { id } => {
            for p in &auth.providers {
                if let Some(a) = p.accounts.iter().find(|a| stored_id(epoch, &p.id, a) == id) {
                    return Ok(Mutation::OmpLogout {
                        provider: p.id.clone(),
                        credential_id: a.credential_id,
                    });
                }
            }
            Err(stale())
        }
        AccountChange::Prefer { id, project } => {
            let project = project
                .map(|id| resolve_project(groups, &id).map(Path::to_owned))
                .transpose()?;
            for p in policies {
                if let Some(a) = p
                    .accounts
                    .into_iter()
                    .find(|a| routing_id(epoch, &p.provider, a) == id && a.key.is_some())
                {
                    return Ok(Mutation::PreferAccount {
                        provider: p.provider,
                        account: a.identity,
                        project,
                    });
                }
            }
            Err(stale())
        }
        AccountChange::Order { provider, rules } => {
            let p = policies
                .into_iter()
                .find(|p| p.provider == provider)
                .ok_or_else(stale)?;
            if rules.len() != p.accounts.len() {
                return Err(stale());
            }
            let mut keys: std::collections::HashMap<_, _> = p
                .accounts
                .into_iter()
                .map(|a| (routing_id(epoch, &provider, &a), a.key))
                .collect();
            let mut policies = Vec::new();
            for rule in rules {
                let account = keys.remove(&rule.id).flatten().ok_or_else(stale)?;
                if [rule.reserve, rule.reclaim]
                    .into_iter()
                    .flatten()
                    .any(|n| n > 100 || !p.usage_capable)
                    || rule.reclaim.is_some_and(|n| n <= rule.reserve.unwrap_or(0))
                {
                    return Err(bad("Invalid quota percentage"));
                }
                policies.push(usage::AccountPolicy {
                    provider: provider.clone(),
                    account,
                    priority: Some(keys.len() as i64 + 1),
                    reserve_pct: rule.reserve,
                    reclaim_above_pct: rule.reclaim,
                });
            }
            Ok(Mutation::AccountPolicies { provider, policies })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_projection_keeps_external_credentials_and_private_details_out_of_logout() {
        use deck_core::omp::auth::{AuthOrigin, LoginProvider, StoredAccount};
        let mut auth = OmpAccountsView::default();
        auth.providers.push(LoginProvider {
            id: "x".into(),
            name: "X".into(),
            available: true,
            store: "x".into(),
            disabled: false,
            origin: Some(AuthOrigin {
                kind: "env".into(),
                env_var: Some("PRIVATE_ENV".into()),
            }),
            accounts: vec![StoredAccount {
                credential_id: 123456789,
                label: "Account".into(),
                detail: "PRIVATE_DETAIL".into(),
                kind: "oauth".into(),
                active: true,
            }],
        });
        let bytes = accounts(&Feed::Accounts {}, "epoch", &auth, vec![], false).unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(!text.contains("PRIVATE") && !text.contains("123456789"));
        let api::Event::Feed {
            value: FeedValue::Accounts { accounts, .. },
            ..
        } = serde_json::from_slice(&bytes).unwrap()
        else {
            panic!("account inventory")
        };
        let logout = |idx: usize| AccountChange::Logout {
            id: accounts[idx].id.clone(),
        };
        assert!(matches!(
            change("epoch", &auth, vec![], &[], logout(0)),
            Ok(Mutation::OmpLogout {
                credential_id: 123456789,
                ..
            })
        ));
        assert!(change("epoch", &auth, vec![], &[], logout(1)).is_err());
        auth.providers[0].accounts[0].detail = "changed".into();
        assert!(change("epoch", &auth, vec![], &[], logout(0)).is_err());
    }

    #[test]
    fn only_current_unique_oauth_accounts_can_replace_global_order() {
        let snap: usage::UsageSnapshot = serde_json::from_str(
            r#"{"accountsWithoutUsage":[
            {"provider":"x","type":"oauth","email":"a@example.org"},
            {"provider":"x","type":"oauth","email":"b@example.org"}]}"#,
        )
        .unwrap();
        let roster = providers(Some(&snap));
        let ids: Vec<_> = roster[0]
            .accounts
            .iter()
            .map(|a| routing_id("epoch", "x", a))
            .collect();
        let auth = OmpAccountsView::default();
        let apply = |op| change("epoch", &auth, roster.clone(), &[], op);
        let prefer = |id, project| AccountChange::Prefer { id, project };
        assert!(
            matches!(apply(prefer(ids[1].clone(), None)), Ok(Mutation::PreferAccount { account, .. }) if account.email.as_deref() == Some("b@example.org"))
        );
        assert!(apply(prefer("stale".into(), None)).is_err());
        assert!(apply(prefer(ids[0].clone(), Some("/tmp".into()))).is_err());
        let order = |idx: &[usize], reserve| AccountChange::Order {
            provider: "x".into(),
            rules: idx
                .iter()
                .map(|&i| api::RoutingRule {
                    id: ids[i].clone(),
                    reserve,
                    reclaim: None,
                })
                .collect(),
        };
        assert!(apply(order(&[0, 0], None)).is_err());
        assert!(apply(order(&[1], None)).is_err());
        assert!(apply(order(&[1, 0], Some(101))).is_err());
        assert!(apply(order(&[1, 0], Some(10))).is_err());
        assert!(
            matches!(apply(order(&[1, 0], None)), Ok(Mutation::AccountPolicies { policies, .. }) if policies[0].account.email.as_deref() == Some("b@example.org") && policies[0].priority > policies[1].priority)
        );
    }
}

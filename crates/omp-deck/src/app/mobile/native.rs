use super::*;
use crate::app::native_host::Desktop;
pub use crate::mobile_view::{
    MobileAction as Action, QrGrid, can_reconnect, countdown, link_label, pair_block, presence_text,
};
use std::sync::Arc;
pub const EXPLANATIONS: [&str; 3] = [VIEW_TEXT, CONTROL_TEXT, MANAGE_TEXT];
#[derive(Clone, PartialEq, Eq)]
pub enum Form {
    Relay,
    Rename(String),
    Permissions(String),
    Revoke(String),
    Clear,
    Pair(PairingView),
}
pub struct Panel<'a> {
    pub form: Form,
    pub title: &'a str,
    pub value: &'a str,
    pub error: Option<&'a str>,
    pub busy: bool,
    pub permissions: Option<Permissions>,
    pub grid: Option<&'a QrGrid>,
}
impl Desktop {
    pub fn mobile_state(&self) -> (Option<Arc<MobileView>>, bool, bool, u64) {
        (
            self.app.gw.mobile(),
            self.app.mobile_mode_off(),
            self.app.gw.is_up(),
            now_ms(),
        )
    }
    pub fn mobile_action(&mut self, a: Action) {
        self.app.apply_mobile_action(a);
    }
    pub fn mobile_track(&mut self) {
        let a = &mut self.app;
        a.track_pairing(a.gw.mobile().as_deref());
    }
    pub fn mobile_restore(&mut self) {
        self.app.mobile.restore();
    }
    pub fn mobile_form(&self) -> Option<Panel<'_>> {
        let m = &self.app.mobile;
        let mut out = Panel {
            form: Form::Relay,
            title: "Set relay",
            value: "",
            error: None,
            busy: false,
            permissions: None,
            grid: None,
        };
        if let Some(f) = &m.relay {
            out.value = &f.url;
            out.busy = f.busy;
            out.error = f.error.as_deref();
        } else if let Some(f) = &m.rename {
            out.form = Form::Rename(f.id.clone());
            out.title = "Rename device";
            out.value = &f.name;
            out.busy = f.busy;
            out.error = f.error.as_deref();
        } else if let Some(f) = &m.perms {
            out.form = Form::Permissions(f.id.clone());
            out.title = "Device permissions";
            out.value = &f.name;
            out.busy = f.busy;
            out.error = f.error.as_deref();
            out.permissions = Some(f.perms);
        } else if let Some((id, q)) = &m.revoke {
            out.form = Form::Revoke(id.clone());
            out.title = &q.title;
            out.value = &q.body;
        } else if let Some(q) = &m.clear {
            out.form = Form::Clear;
            out.title = &q.title;
            out.value = &q.body;
        } else {
            let p = self
                .app
                .gw
                .mobile()?
                .pairing
                .clone()
                .filter(|p| m.shows(p))?;
            out.busy = m.deciding;
            if in_approval(&p) {
                out.title = "Approve this device?";
                out.permissions = Some(m.approve);
            } else {
                out.title = "Pair a device";
                if let Some(s) = m.started.as_ref().filter(|s| s.pairing == p.pairing) {
                    match &s.qr {
                        Ok(grid) => out.grid = Some(grid),
                        Err(e) => out.error = Some(e),
                    }
                } else {
                    out.value = "Pairing started in another window.";
                }
            }
            out.form = Form::Pair(p);
        }
        Some(out)
    }
    pub fn mobile_toggle(&mut self, expected: &Form, manage: bool) {
        if !self
            .mobile_form()
            .is_some_and(|p| &p.form == expected && !p.busy)
        {
            return;
        }
        let m = &mut self.app.mobile;
        let perms = match expected {
            Form::Permissions(_) => m.perms.as_mut().map(|f| &mut f.perms),
            Form::Pair(_) => Some(&mut m.approve),
            _ => None,
        };
        if let Some(p) = perms {
            if manage {
                p.manage = !p.manage;
            } else {
                p.control = !p.control;
            }
        }
    }
    pub fn mobile_reply(&mut self, expected: &Form, ok: Option<bool>, value: &str, key: &str) {
        if !self
            .mobile_form()
            .is_some_and(|p| &p.form == expected && !p.busy)
        {
            return;
        }
        let a = &mut self.app;
        let confirm = Some(ok.unwrap_or(false));
        match expected {
            Form::Relay => {
                if let Some(f) = &mut a.mobile.relay {
                    value.clone_into(&mut f.url);
                    key.clone_into(&mut f.key);
                }
                a.relay_reply(confirm);
            }
            Form::Rename(_) => {
                if let Some(f) = &mut a.mobile.rename {
                    value.clone_into(&mut f.name);
                }
                a.rename_reply(confirm);
            }
            Form::Permissions(_) => a.perm_reply(confirm),
            Form::Revoke(_) => a.revoke_reply(confirm),
            Form::Clear => a.clear_reply(confirm),
            Form::Pair(p) => match ok {
                None => a.mobile.hide(p),
                Some(yes) if in_approval(p) => a.decide_pairing(&p.pairing, yes),
                Some(false) => a.cancel_pairing(),
                Some(true) => {
                    if let Some(s) = a
                        .mobile
                        .started
                        .as_ref()
                        .filter(|s| s.pairing == p.pairing && s.expires_ms > now_ms())
                    {
                        a.clipboard.set_text(s.link.expose());
                        a.toasts.success(&a.ctx, "Copied pairing link");
                    }
                }
            },
        }
    }
}

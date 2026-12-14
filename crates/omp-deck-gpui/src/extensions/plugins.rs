//! Settings → Plugins: omp's npm plugins (features and settings) and marketplace plugins.

use deck_core::omp::PluginScope;
use desktop::extensions::{
    Editor, MarketView, ModalView, NpmView, SettingView, SettingsPane, Shown,
};
use gpui::{prelude::*, *};
use serde_json::Value;

use super::*;
use crate::chrome::ink as rgb;

const SECRET: &str = "plugin-secret";

fn eid(prefix: &str, a: &str, b: &str) -> SharedString {
    format!("{prefix}:{a}:{b}").into()
}

fn field_key(pkg: &str, key: &str) -> String {
    format!("plugin:{pkg}:{key}")
}

impl Deck {
    pub(super) fn plugins_sync(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.desktop.extensions_omp_found() {
            return;
        }
        self.desktop.plugins_pump();
        let mut pushes: Vec<Push> = Vec::new();
        {
            let view = self.desktop.plugins_view();
            let fields = &mut self.extensions.fields;
            for p in &view.npm {
                let Some(SettingsPane::Ready { rows, .. }) = &p.settings else {
                    continue;
                };
                for s in rows {
                    if !matches!(s.editor, Editor::Text | Editor::Number { .. }) {
                        continue;
                    }
                    let stored = match &s.shown {
                        Shown::Text(t) | Shown::Number(t) => t.as_str(),
                        _ => "",
                    };
                    let key = field_key(p.name, s.key);
                    if let Some(t) =
                        fields.sync(&key, Some(s.buf.unwrap_or(stored)), Kind::Line("Value"), cx)
                    {
                        let (pkg, setting) = (p.name.to_owned(), s.key.to_owned());
                        pushes.push(Box::new(move |d| d.plugins_field_edit(&pkg, &setting, &t)));
                    }
                }
            }
            if matches!(view.modal, Some(ModalView::Secret { .. })) {
                fields.sync(SECRET, None, Kind::Secret, cx);
                if fields.fresh(SECRET) {
                    fields.focus(SECRET, w, cx);
                }
            }
        }
        self.extensions_push(pushes);
    }

    pub(super) fn plugins_body(&self, cx: &Context<Self>) -> Div {
        let mut root = column().relative().flex_1().gap_2();
        if !self.desktop.extensions_omp_found() {
            return root.child(banner(
                "omp was not found: plugins are managed by omp, install it to use this page.",
                GOLD,
            ));
        }
        let v = self.desktop.plugins_view();
        let project = self.desktop.extensions_project().is_some();
        let mut head = row()
            .gap_2()
            .child(heading("Plugins"))
            .child(label(if v.ready {
                format!("{} installed", v.installed)
            } else {
                String::new()
            }))
            .child(div().flex_1());
        if v.loading {
            head = head.child(label("Loading…"));
        }
        head = head.child(
            button("ext-plugins-reload")
                .child("Reload")
                .on_click(cx.listener(|d, _, _, cx| {
                    d.desktop.plugins_reload();
                    cx.notify();
                })),
        );
        root = root.child(head);
        if self.desktop.plugins_live() {
            root = root.child(label(
                "Changes apply to the open omp session once it is idle.",
            ));
        }
        if let Some(e) = v.error {
            root = root.child(banner(format!("Could not read the plugins: {e}"), DANGER));
        }
        let mut list = column()
            .id("ext-plugins-list")
            .overflow_y_scroll()
            .flex_1()
            .gap_2();
        if v.ready && v.npm.is_empty() && v.marketplace.is_empty() {
            list = list.child(label("No plugins are installed."));
        }
        if !v.npm.is_empty() {
            list = list.child(caption("npm plugins"));
        }
        for p in &v.npm {
            list = list.child(self.plugin_npm_card(p, cx));
        }
        if !v.marketplace.is_empty() {
            list = list.child(caption("Marketplace plugins"));
        }
        for p in &v.marketplace {
            list = list.child(plugin_market_card(p, project, cx));
        }
        root = root.child(list);
        match &v.modal {
            Some(ModalView::Secret { pkg, key, error }) => {
                let mut d = dialog("ext-plugin-secret", 460.)
                    .child(heading(format!("Set {key}")))
                    .child(label(format!(
                        "Stored by omp for {pkg}. The value is never shown again."
                    )))
                    .child(self.extensions.fields.element(SECRET));
                if let Some(e) = error {
                    d = d.child(banner((*e).to_owned(), DANGER));
                }
                root = root.child(overlay(
                    d.child(
                        row()
                            .justify_end()
                            .child(
                                button("ext-secret-no")
                                    .child("Cancel")
                                    .on_click(cx.listener(|d, _, _, cx| {
                                        d.desktop.plugins_modal_cancel();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button("ext-secret-yes")
                                    .child("Save")
                                    .text_color(rgb(TEAL))
                                    .on_click(cx.listener(|d, _, _, cx| {
                                        let typed = d.extensions.fields.get(SECRET, cx).to_owned();
                                        d.desktop.plugins_secret_save(typed);
                                        cx.notify();
                                    })),
                            ),
                    ),
                ));
            }
            Some(ModalView::ClearSecret { pkg, key }) => {
                root = root.child(overlay(
                    dialog("ext-plugin-clear", 440.)
                        .child(heading(format!("Clear {key}?")))
                        .child(label(format!("The stored value for {pkg} is deleted.")))
                        .child(
                            row()
                                .justify_end()
                                .child(button("ext-clear-no").child("Cancel").on_click(
                                    cx.listener(|d, _, _, cx| {
                                        d.desktop.plugins_modal_cancel();
                                        cx.notify();
                                    }),
                                ))
                                .child(
                                    button("ext-clear-yes")
                                        .child("Clear")
                                        .text_color(rgb(DANGER))
                                        .on_click(cx.listener(|d, _, _, cx| {
                                            d.desktop.plugins_secret_clear();
                                            cx.notify();
                                        })),
                                ),
                        ),
                ));
            }
            None => {}
        }
        root
    }

    fn plugin_npm_card(&self, p: &NpmView, cx: &Context<Self>) -> Div {
        let name = p.name.to_owned();
        let on = p.enabled;
        let mut head = row()
            .gap_2()
            .child(heading(p.name.to_owned()))
            .child(label(p.version.to_owned()))
            .child(div().flex_1());
        if p.busy {
            head = head.child(label("Working…"));
        }
        if p.expandable {
            let n = name.clone();
            head = head.child(
                button(eid("ext-pl-open", p.name, ""))
                    .child(if p.open { "Hide" } else { "Details" })
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.plugins_toggle_open(&n);
                        cx.notify();
                    })),
            );
        }
        let busy = p.busy;
        head = head.child(
            inactive_when(busy, switch(eid("ext-pl-on", p.name, ""), on)).on_click(cx.listener(
                move |d, _, _, cx| {
                    if !busy {
                        d.desktop.plugins_enable_npm(&name, !on);
                    }
                    cx.notify();
                },
            )),
        );
        let mut card = column()
            .p_3()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .child(head);
        if let Some(t) = p.description {
            card = card.child(div().child(t.to_owned()));
        }
        card = card.child(label(match &p.path {
            Some(path) => format!("{} · {path}", p.summary),
            None => p.summary.clone(),
        }));
        if let Some(e) = &p.error {
            card = card.child(banner(e.clone(), DANGER));
        }
        if p.open {
            if !p.features.is_empty() {
                card = card.child(caption("Features"));
            }
            for f in &p.features {
                let (pkg, feature, on) = (p.name.to_owned(), f.name.to_owned(), f.on);
                card = card.child(
                    row()
                        .gap_2()
                        .child(
                            inactive_when(busy, switch(eid("ext-pl-feature", p.name, f.name), on))
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    if !busy {
                                        d.desktop.plugins_feature(&pkg, &feature, !on);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            column()
                                .flex_1()
                                .child(div().child(f.name.to_owned()))
                                .when_some(f.description, |c, t| c.child(label(t.to_owned()))),
                        ),
                );
            }
            match &p.settings {
                None => {}
                Some(SettingsPane::Loading) => {
                    card = card.child(label("Loading settings…"));
                }
                Some(SettingsPane::Failed(e)) => {
                    card = card.child(banner(format!("Could not read the settings: {e}"), DANGER));
                }
                Some(SettingsPane::Ready { refreshing, rows }) => {
                    card = card.child(caption(if *refreshing {
                        "Settings · refreshing…"
                    } else {
                        "Settings"
                    }));
                    for s in rows {
                        card = card.child(self.plugin_setting(p.name, s, cx));
                    }
                }
            }
        }
        card
    }

    fn plugin_setting(&self, pkg: &str, s: &SettingView, cx: &Context<Self>) -> Div {
        let mut head = row().gap_2().child(div().child(s.key.to_owned()));
        if let Some(env) = s.env {
            head = head.child(tag(format!("${env}"), MUTED));
        }
        let mut cell = column()
            .gap_1()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE));
        cell = cell.child(head);
        if let Some(t) = s.description {
            cell = cell.child(label(t.to_owned()));
        }
        let (package, key) = (pkg.to_owned(), s.key.to_owned());
        let reset = |cx: &Context<Self>| {
            let (package, key) = (package.clone(), key.clone());
            button(eid("ext-ps-reset", pkg, s.key))
                .child("Reset to default")
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.desktop.plugins_set(&package, &key, None);
                    cx.notify();
                }))
        };
        match (&s.editor, &s.shown) {
            (Editor::Text | Editor::Number { .. }, _) => {
                let fk = field_key(pkg, s.key);
                cell = cell.child(self.extensions.fields.element(&fk));
                if s.buf.is_some() {
                    let (p1, k1) = (pkg.to_owned(), s.key.to_owned());
                    let (p2, k2) = (p1.clone(), k1.clone());
                    let can = s.error.is_none() && !s.pending;
                    cell = cell.child(
                        row()
                            .child(
                                inactive_when(
                                    !can,
                                    button(eid("ext-ps-save", pkg, s.key))
                                        .child("Save")
                                        .text_color(rgb(if can { TEAL } else { MUTED })),
                                )
                                .on_click(cx.listener(
                                    move |d, _, _, cx| {
                                        if can {
                                            d.desktop.plugins_field_commit(&p1, &k1);
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                button(eid("ext-ps-cancel", pkg, s.key))
                                    .child("Cancel")
                                    .on_click(cx.listener(move |d, _, _, cx| {
                                        d.desktop.plugins_field_cancel(&p2, &k2);
                                        cx.notify();
                                    })),
                            ),
                    );
                } else if s.has_value {
                    cell = cell.child(row().child(reset(cx)));
                }
            }
            (Editor::Toggle, shown) => {
                let on = matches!(shown, Shown::Bool(true));
                let (package, key, pending) = (package.clone(), key.clone(), s.pending);
                cell = cell.child(
                    row()
                        .child(
                            inactive_when(pending, switch(eid("ext-ps-toggle", pkg, s.key), on))
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    if !pending {
                                        d.desktop.plugins_set(
                                            &package,
                                            &key,
                                            Some(Value::Bool(!on)),
                                        );
                                    }
                                    cx.notify();
                                })),
                        )
                        .when(s.has_value, |r| r.child(reset(cx))),
                );
            }
            (Editor::Choice(options), shown) => {
                let current = match shown {
                    Shown::Choice(c) => c.as_deref(),
                    _ => None,
                };
                let items = options
                    .iter()
                    .map(|o| {
                        (
                            SharedString::from(o.clone()),
                            current == Some(o.as_str()),
                            o.clone(),
                        )
                    })
                    .collect();
                let (package, key) = (package.clone(), key.clone());
                cell = cell
                    .child(chips(
                        eid("ext-ps-choice", pkg, s.key),
                        items,
                        cx,
                        move |d, v: String, _| {
                            d.desktop
                                .plugins_set(&package, &key, Some(Value::String(v)));
                        },
                    ))
                    .when(s.has_value, |c| c.child(row().child(reset(cx))));
            }
            (Editor::Secret, shown) => {
                let set = matches!(shown, Shown::Secret { set: true });
                let (p1, k1) = (pkg.to_owned(), s.key.to_owned());
                let (p2, k2) = (p1.clone(), k1.clone());
                let mut r = row().gap_2().child(tag(
                    if set { "set" } else { "not set" },
                    if set { TEAL } else { MUTED },
                ));
                r = r.child(
                    button(eid("ext-ps-secret", pkg, s.key))
                        .child(if set { "Replace…" } else { "Set…" })
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.desktop.plugins_secret_open(&p1, &k1);
                            cx.notify();
                        })),
                );
                if set {
                    r = r.child(
                        button(eid("ext-ps-clear", pkg, s.key))
                            .child("Clear…")
                            .text_color(rgb(DANGER))
                            .on_click(cx.listener(move |d, _, _, cx| {
                                d.desktop.plugins_secret_clear_open(&p2, &k2);
                                cx.notify();
                            })),
                    );
                }
                cell = cell.child(r);
            }
            (Editor::ReadOnly, shown) => {
                cell = cell.child(label(match shown {
                    Shown::Raw(t) => format!("{t} (edit in omp's own config)"),
                    _ => "Not editable here".to_owned(),
                }));
            }
        }
        if s.pending {
            cell = cell.child(label("Saving…"));
        }
        if let Some(e) = &s.error {
            cell = cell.child(label(e.clone()).text_color(rgb(DANGER)));
        }
        cell
    }
}

fn plugin_market_card(p: &MarketView, project: bool, cx: &Context<Deck>) -> Div {
    let (index, on, busy) = (p.index, p.enabled, p.busy);
    let mut head = row()
        .gap_2()
        .child(heading(p.id.to_owned()))
        .when_some(p.version, |r, v| r.child(label(v.to_owned())));
    for b in &p.badges {
        head = head.child(tag(b.clone(), MUTED));
    }
    head = head.child(div().flex_1());
    if busy {
        head = head.child(label("Working…"));
    }
    if project {
        let items = [PluginScope::User, PluginScope::Project]
            .into_iter()
            .map(|s| (SharedString::from(s.as_str()), p.scope == s, s))
            .collect();
        head = head.child(chips(
            format!("ext-pm-scope-{index}"),
            items,
            cx,
            move |d, s: PluginScope, _| d.desktop.plugins_market_scope(index, s),
        ));
    }
    head = head.child(
        inactive_when(busy, switch(("ext-pm-on", index), on)).on_click(cx.listener(
            move |d, _, _, cx| {
                if !busy {
                    d.desktop.plugins_enable_market(index, !on);
                }
                cx.notify();
            },
        )),
    );
    let mut card = column()
        .p_3()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(rgb(LINE))
        .child(head);
    if let Some(path) = &p.path {
        card = card.child(label(path.clone()));
    }
    if let Some(e) = &p.error {
        card = card.child(banner(e.clone(), DANGER));
    }
    card
}

use super::*;
use crate::inventory::tip;

impl Deck {
    fn bulk_key(&self, section: Section, destructive: bool, cx: &Context<Self>) -> Stateful<Div> {
        let (glyph, title, color) = match (section, destructive) {
            (Section::Staged, _) => ("\u{e11c}", "Unstage all", GOLD),
            (Section::Conflicted, _) => ("\u{e06c}", "Mark all resolved (stage)", TEAL),
            (Section::Changes, true) => ("\u{e148}", "Discard all unstaged changes…", RED),
            (Section::Untracked, true) => {
                ("\u{e18e}", "Delete all untracked files and folders…", RED)
            }
            _ => ("\u{e13d}", "Stage all", TEAL),
        };
        let uid = self.desktop.active();
        let revision = self.desktop.changes().map(|v| v.listing_revision);
        button(title)
            .px_1()
            .py_0()
            .tooltip(tip(title))
            .child(icon(glyph).text_color(rgb(color)))
            .on_click(cx.listener(move |d, _, _, cx| {
                let Some(v) = d.desktop.changes() else { return };
                if d.desktop.active() != uid
                    || Some(v.listing_revision) != revision
                    || v.busy.is_some()
                {
                    return;
                }
                let Some(group) = v.groups.iter().find(|g| g.section == section) else {
                    return;
                };
                let action = match (section, destructive) {
                    (Section::Staged, _) => Act::Unstage(group.files.clone()),
                    (Section::Changes, true) => Act::Discard(group.files.clone()),
                    (Section::Untracked, true) => Act::DeleteUntracked(group.files.clone()),
                    _ => Act::Stage(group.files.clone()),
                };
                d.desktop.changes_action(action);
                cx.notify();
            }))
    }

    pub(super) fn file_row(&self, mut pos: usize, cx: &Context<Self>) -> Div {
        let slot = column().w_full().h(px(33.)).pb_1();
        let Some(v) = self.desktop.changes() else {
            return slot;
        };
        for group in &v.groups {
            let section = group.section;
            let closed = self.review.folded.contains(&section);
            if pos == 0 {
                let mut header = row()
                    .id(section.label())
                    .h_full()
                    .gap_1()
                    .rounded_md()
                    .bg(rgb(0x142238))
                    .px_1()
                    .child(
                        button("toggle")
                            .py_0()
                            .px_1()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(BLUE))
                            .child(icon(if closed { "\u{e06f}" } else { "\u{e06d}" }))
                            .child(div().truncate().child(section.label()))
                            .child(label(group.files.len().to_string()))
                            .on_click(cx.listener(move |d, _, _, cx| {
                                if !d.review.folded.remove(&section) {
                                    d.review.folded.insert(section);
                                }
                                cx.notify();
                            })),
                    );
                if v.busy.is_none() {
                    if matches!(section, Section::Changes | Section::Untracked) {
                        header = header.child(self.bulk_key(section, true, cx));
                    }
                    header = header.child(self.bulk_key(section, false, cx));
                }
                return slot.child(header);
            }
            pos -= 1;
            if closed {
                continue;
            }
            let Some(&i) = group.files.get(pos) else {
                pos -= group.files.len();
                continue;
            };
            let f = &v.files[i];
            let letter = desktop::change_letter(f, section);
            let color = match letter {
                'D' | '!' => RED,
                '?' => GOLD,
                'R' | 'C' => BLUE,
                _ => TEAL,
            };
            let selected = v
                .selected
                .as_ref()
                .is_some_and(|k| k.section == section && k.path == f.path);
            let key = FileKey {
                section,
                path: f.path.clone(),
            };
            let (folder, name) = f
                .path
                .trim_end_matches('/')
                .rsplit_once('/')
                .unwrap_or(("", &f.path));
            let path_tip = f
                .orig_path
                .as_ref()
                .map(|old| format!("{old} → {}", f.path));
            let requested = v.ask.as_ref().is_some_and(|a| a.requests(&f.path));
            return slot.child(
                button((section.label(), i))
                    .h_full()
                    .min_w_0()
                    .py_0()
                    .gap_2()
                    .tooltip(tip(path_tip.as_deref().unwrap_or(&f.path)))
                    .when(selected, |s| s.bg(rgb(SELECT)).border_color(rgb(BLUE)))
                    .child(
                        heading(letter.to_string())
                            .text_color(rgb(color))
                            .w(px(14.)),
                    )
                    .child(div().text_color(rgb(INK)).truncate().child(if f.is_dir {
                        format!("{name}/")
                    } else {
                        name.to_owned()
                    }))
                    .child(label(folder.to_owned()).truncate().min_w_0().flex_1())
                    .when(requested, |s| {
                        s.child(label("Requested").text_color(rgb(GOLD)))
                    })
                    .on_click(cx.listener(move |d, _, _, cx| {
                        d.desktop.changes_action(Act::Select(key.clone()));
                        cx.notify();
                    })),
            );
        }
        slot
    }
}

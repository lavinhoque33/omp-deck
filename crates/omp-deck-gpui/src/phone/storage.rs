use super::{Tab, focusable};
use crate::{
    Deck,
    chrome::{ink as rgb, *},
    inventory::{checkbox, tip},
    preferences::widgets::{action, warn},
};
use deck_service::{
    attachments::{AttachError, AttachmentStore, MobileAttachment, quota_bytes},
    gateway::protocol::DeviceView,
};
use desktop::backups::human_size;
use gpui::{prelude::*, *};
use std::{collections::HashSet, ops::Range, time::SystemTime};

const DANGER: u32 = 0xff7b86;
const ROW_HEIGHT: Pixels = px(36.);

type DeleteRequest = (Vec<MobileAttachment>, HashSet<usize>);

pub(super) struct Storage {
    scroll: UniformListScrollHandle,
    listing: Option<Result<Snapshot, String>>,
    picked: HashSet<usize>,
    picked_bytes: u64,
    confirming: bool,
    deleting: bool,
    result: Option<Result<(), AttachError>>,
    _work: Option<Task<()>>,
}

struct Snapshot {
    files: Vec<MobileAttachment>,
    groups: Vec<Group>,
}

struct Group {
    row: usize,
    files: Range<usize>,
    bytes: u64,
}

enum StorageRow<'a> {
    Device(&'a Group),
    File(usize, &'a MobileAttachment),
}

impl Snapshot {
    // AttachmentStore::mobile_files returns files grouped by owner, newest first.
    fn new(files: Vec<MobileAttachment>) -> Self {
        let mut groups = Vec::new();
        let mut start = 0;
        for group in files.chunk_by(|a, b| a.owner == b.owner) {
            let end = start + group.len();
            groups.push(Group {
                row: start + groups.len(),
                files: start..end,
                bytes: group.iter().map(|file| file.bytes).sum(),
            });
            start = end;
        }
        Self { files, groups }
    }

    fn row_count(&self) -> usize {
        self.files.len() + self.groups.len()
    }

    fn row(&self, row: usize) -> StorageRow<'_> {
        let group = &self.groups[self.groups.partition_point(|group| group.row <= row) - 1];
        if row == group.row {
            StorageRow::Device(group)
        } else {
            let index = group.files.start + row - group.row - 1;
            StorageRow::File(index, &self.files[index])
        }
    }
}

impl Storage {
    pub(super) fn load(cx: &mut Context<Deck>) -> Self {
        let mut storage = Self {
            scroll: UniformListScrollHandle::new(),
            listing: None,
            picked: HashSet::new(),
            picked_bytes: 0,
            confirming: false,
            deleting: false,
            result: None,
            _work: None,
        };
        storage.work(None, cx);
        storage
    }

    pub(super) fn confirming(&self) -> bool {
        self.confirming
    }

    pub(super) fn deleting(&self) -> bool {
        self.deleting
    }

    pub(super) fn locked(&self) -> bool {
        self.confirming || self.deleting
    }

    fn clear_selection(&mut self) {
        self.picked.clear();
        self.picked_bytes = 0;
    }

    fn work(&mut self, delete: Option<DeleteRequest>, cx: &mut Context<Deck>) {
        let deleting = delete.is_some();
        self.deleting = deleting;
        self.confirming = false;
        let previous = self.listing.take();
        self.result = None;
        self.clear_selection();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        let work = cx.background_executor().spawn(async move {
            drop(previous);
            let store = match AttachmentStore::open() {
                Ok(store) => store,
                Err(err) => {
                    let message = if deleting {
                        "Could not open storage; no attachments were deleted"
                    } else {
                        "Could not open mobile attachment storage"
                    };
                    return (Err(format!("{message}: {err}")), None);
                }
            };
            let result = delete.map(|(mut files, picked)| {
                let mut index = 0;
                files.retain(|_| {
                    let keep = picked.contains(&index);
                    index += 1;
                    keep
                });
                store.delete_mobile(&files)
            });
            let listing = store
                .mobile_files()
                .map(Snapshot::new)
                .map_err(|err| format!("Could not load mobile attachments: {err}"));
            (listing, result)
        });
        self._work = Some(cx.spawn(async move |this, cx| {
            let (listing, result) = work.await;
            let _ = this.update(cx, |deck, cx| {
                if let Some(storage) = deck.mobile_storage_mut() {
                    storage.listing = Some(listing);
                    storage.result = result;
                    storage.deleting = false;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}

impl Deck {
    fn mobile_storage_mut(&mut self) -> Option<&mut Storage> {
        self.phone.storage.as_mut()
    }

    pub(super) fn cancel_mobile_delete(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(storage) = self.mobile_storage_mut()
            && storage.confirming
        {
            storage.confirming = false;
            self.focus_phone(w, cx);
            cx.notify();
        }
    }

    fn confirm_mobile_delete(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(storage) = self.mobile_storage_mut() else {
            return;
        };
        if !storage.confirming {
            return;
        }
        let Some(Ok(snapshot)) = storage.listing.take() else {
            return;
        };
        let picked = std::mem::take(&mut storage.picked);
        storage.work(Some((snapshot.files, picked)), cx);
        self.focus_phone(w, cx);
    }

    pub(super) fn mobile_storage_body(
        &self,
        storage: &Storage,
        cx: &Context<Self>,
    ) -> crate::scrollbar::Area {
        let count = storage.picked.len();
        let controls = row()
            .flex_shrink_0()
            .flex_wrap()
            .gap_2()
            .child(
                action(
                    "mobile-storage-refresh",
                    Some("\u{e145}"),
                    "Refresh",
                    storage.listing.is_some(),
                )
                .on_click(cx.listener(|d, _, w, cx| {
                    if let Some(storage) = d.mobile_storage_mut()
                        && storage.listing.is_some()
                    {
                        storage.work(None, cx);
                        d.focus_phone(w, cx);
                    }
                })),
            )
            .child(div().flex_1())
            .when(count > 0, |r| {
                r.child(label(format!("{count} selected")))
                    .child(
                        action("mobile-storage-clear", None, "Clear selection", true).on_click(
                            cx.listener(|d, _, w, cx| {
                                if let Some(storage) = d.mobile_storage_mut() {
                                    storage.clear_selection();
                                    d.focus_phone(w, cx);
                                    cx.notify();
                                }
                            }),
                        ),
                    )
                    .child(
                        focusable(toned_button("mobile-storage-review-delete", DANGER))
                            .child("Delete selected…")
                            .on_click(cx.listener(|d, _, w, cx| {
                                if let Some(storage) = d.mobile_storage_mut()
                                    && !storage.picked.is_empty()
                                {
                                    storage.confirming = true;
                                    d.focus_phone(w, cx);
                                    cx.notify();
                                }
                            })),
                    )
            });
        // At large UI scales the quota and wrapped actions can fill the window.
        // Keep several file rows usable and let the controls scroll out of the way.
        let mut body = column()
            .id("mobile-storage-body")
            .map(crate::scrollbar::vertical)
            .p_3()
            .gap_2()
            .flex_1()
            .min_h_0()
            .child(
                panel()
                    .flex_shrink_0()
                    .child(self.mobile_preference_rows(Tab::Storage, cx)),
            )
            .child(controls);
        if let Some(result) = &storage.result {
            body = body.child(match result {
                Ok(()) => {
                    label("Deletion complete. Attachments that changed since listing were kept.")
                        .text_color(rgb(TEAL))
                        .whitespace_normal()
                }
                Err(err) => warn(format!("Could not delete all selected attachments: {err}"))
                    .whitespace_normal(),
            });
        }
        match &storage.listing {
            None => body.child(label(if storage.deleting {
                "Deleting selected attachments…"
            } else {
                "Reading mobile attachment storage…"
            })),
            Some(Err(err)) => body.child(warn(err.clone()).whitespace_normal()),
            Some(Ok(snapshot)) if snapshot.files.is_empty() => {
                body.child(label("No stored mobile attachments."))
            }
            Some(Ok(snapshot)) => {
                let items = uniform_list(
                    "mobile-storage-files",
                    snapshot.row_count(),
                    cx.processor(|d, range: Range<usize>, _, cx| {
                        let Some(storage) = &d.phone.storage else {
                            return Vec::new();
                        };
                        let Some(Ok(snapshot)) = &storage.listing else {
                            return Vec::new();
                        };
                        let (mobile, _, _, _) = d.desktop.mobile_state();
                        let devices = mobile
                            .as_ref()
                            .map_or(&[][..], |view| view.devices.as_slice());
                        let now = SystemTime::now();
                        let limit = quota_bytes(d.desktop.preferences().attachment_quota_gib);
                        range
                            .map(|row| match snapshot.row(row) {
                                StorageRow::Device(group) => device_row(
                                    &snapshot.files[group.files.start].owner,
                                    group,
                                    devices,
                                    limit,
                                )
                                .into_any_element(),
                                StorageRow::File(index, file) => attachment_row(
                                    index,
                                    file,
                                    storage.picked.contains(&index),
                                    now,
                                    cx,
                                )
                                .into_any_element(),
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&storage.scroll)
                .flex_1()
                .min_h_0();
                body.child(label("Check the attachments you want to delete.").flex_shrink_0())
                    .child(
                        crate::scrollbar::uniform("mobile-storage-bar", &storage.scroll, items)
                            .min_h(ROW_HEIGHT * 4.),
                    )
            }
        }
    }

    pub(super) fn mobile_delete_confirmation(&self, cx: &Context<Self>) -> Div {
        let storage = self.phone.storage.as_ref().unwrap();
        super::card()
            .gap_3()
            .child(heading("Delete selected attachments?"))
            .child(label(format!(
                "{} selected · {}",
                storage.picked.len(),
                human_size(storage.picked_bytes)
            )))
            .child(
                warn("This permanently deletes the selected files. Links or references to them in past sessions may stop working.")
                    .whitespace_normal(),
            )
            .child(
                row()
                    .justify_end()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        action("mobile-storage-delete-cancel", None, "Cancel", true)
                            .on_click(cx.listener(|d, _, w, cx| d.cancel_mobile_delete(w, cx))),
                    )
                    .child(
                        focusable(toned_button("mobile-storage-delete-confirm", DANGER))
                            .child("Delete attachments")
                            .on_click(cx.listener(|d, _, w, cx| d.confirm_mobile_delete(w, cx))),
                    ),
            )
    }
}

fn device_row(owner: &str, group: &Group, devices: &[DeviceView], limit: u64) -> Stateful<Div> {
    let device = devices
        .iter()
        .find(|device| device.id == owner && !device.name.trim().is_empty());
    let name = device.map_or(owner, |device| device.name.as_str());
    let files = group.files.len();
    let noun = if files == 1 { "file" } else { "files" };
    row()
        .id(("mobile-storage-device", group.row))
        .h(ROW_HEIGHT)
        .w_full()
        .gap_2()
        .px_2()
        .pr_4()
        .rounded_md()
        .bg(rgb(SELECT))
        .child(heading(name.to_owned()).min_w_0().flex_1().truncate())
        .child(label(format!("{files} {noun}")).flex_shrink_0())
        .child(
            crate::chrome::info_badge(format!("{} used", human_size(group.bytes))).flex_shrink_0(),
        )
        .child(
            label(format!(
                "{} free",
                human_size(limit.saturating_sub(group.bytes))
            ))
            .flex_shrink_0(),
        )
        .tooltip(tip(&format!("{name} · {owner}")))
}

fn attachment_row(
    index: usize,
    file: &MobileAttachment,
    picked: bool,
    now: SystemTime,
    cx: &Context<Deck>,
) -> Stateful<Div> {
    let age = crate::sidebar::age_label(
        now.duration_since(file.modified)
            .unwrap_or_default()
            .as_secs(),
    );
    focusable(button(("mobile-storage-file", index)))
        .h(ROW_HEIGHT)
        .w_full()
        .gap_2()
        .pr_4()
        .aria_selected(picked)
        .when(picked, crate::chrome::chosen_row)
        .child(checkbox(if picked { 2 } else { 0 }).flex_shrink_0())
        .child(div().min_w_0().flex_1().truncate().child(file.name.clone()))
        .child(label(age).flex_shrink_0())
        .child(label(human_size(file.bytes)).flex_shrink_0())
        .tooltip(tip(&file.name))
        .on_click(cx.listener(move |d, _, _, cx| {
            let Some(storage) = d.mobile_storage_mut() else {
                return;
            };
            let Some(Ok(snapshot)) = &storage.listing else {
                return;
            };
            let Some(file) = snapshot.files.get(index) else {
                return;
            };
            if storage.picked.remove(&index) {
                storage.picked_bytes -= file.bytes;
            } else {
                storage.picked.insert(index);
                storage.picked_bytes += file.bytes;
            }
            cx.notify();
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn virtual_rows_keep_same_named_files_with_their_own_device_and_usage() {
        let dir = tempfile::tempdir().unwrap();
        let store = AttachmentStore::at(dir.path().join("attachments"));
        let one = "d-0000000000000001";
        let two = "d-0000000000000002";
        store.store(two, "notes.txt", b"other").unwrap();
        store.store(one, "notes.txt", b"same name").unwrap();
        store.store(two, "image.png", b"image bytes").unwrap();
        let snapshot = Snapshot::new(store.mobile_files().unwrap());
        assert!(matches!(snapshot.row(0), StorageRow::Device(group) if group.bytes == 9));
        assert!(
            matches!(snapshot.row(1), StorageRow::File(_, file) if file.owner == one && file.name == "notes.txt")
        );
        assert!(matches!(snapshot.row(2), StorageRow::Device(group) if group.bytes == 16));
        for row in 3..snapshot.row_count() {
            assert!(matches!(snapshot.row(row), StorageRow::File(_, file) if file.owner == two));
        }
    }
}

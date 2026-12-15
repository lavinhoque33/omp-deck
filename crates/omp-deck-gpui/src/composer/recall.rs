//! Prompt recall is separate from editor undo. omp owns and updates the persistent history.

use std::{mem, path::PathBuf};

use gpui::{Context, Pixels, SharedString, Task, Window, px};

use super::{Composer, Revision, area, text::normalize};

const LIMIT: u32 = 100; // omp seeds its composer with the same number of recent prompts.

pub(super) struct Recall {
    db: PathBuf,
    load: Option<Task<()>>,
    browse: Option<Box<Browse>>,
}

struct Browse {
    prompts: Vec<SharedString>,
    index: usize,
    draft: Draft,
}

type DraftSnapshot<'a> = (Revision, &'a [PathBuf], &'a [Revision], &'a [Revision]);

struct Draft {
    revision: Revision,
    attachments: Vec<PathBuf>,
    undo: Vec<Revision>,
    redo: Vec<Revision>,
    scroll: Pixels,
}

enum Next {
    Show(SharedString),
    Draft(Draft),
    Stay,
}

impl Browse {
    fn navigate(slot: &mut Option<Box<Self>>, older: bool) -> Option<Next> {
        let browse = slot.as_mut()?;
        if older {
            if browse.index + 1 == browse.prompts.len() {
                return Some(Next::Stay);
            }
            browse.index += 1;
        } else if browse.index == 0 {
            return slot.take().map(|browse| Next::Draft(browse.draft));
        } else {
            browse.index -= 1;
        }
        Some(Next::Show(browse.prompts[browse.index].clone()))
    }
}

impl Recall {
    pub(super) fn new(db: PathBuf) -> Self {
        Self {
            db,
            load: None,
            browse: None,
        }
    }
}

impl Composer {
    pub(super) fn browsing_recall(&self) -> bool {
        self.recall
            .as_ref()
            .is_some_and(|recall| recall.browse.is_some())
    }

    pub(super) fn recall_draft(&self) -> Option<DraftSnapshot<'_>> {
        let draft = &self.recall.as_ref()?.browse.as_ref()?.draft;
        Some((
            draft.revision.clone(),
            &draft.attachments,
            &draft.undo,
            &draft.redo,
        ))
    }

    pub(super) fn cancel_recall_load(&mut self) {
        if let Some(recall) = &mut self.recall {
            recall.load = None;
        }
    }

    /// Editing a recalled prompt makes it the new draft, not an undo of the previous draft.
    pub(super) fn end_recall(&mut self) {
        if let Some(recall) = &mut self.recall {
            recall.load = None;
            recall.browse = None;
        }
    }

    /// Plain arrows first move within the editor. Only an edge with no selection can browse;
    /// Down while not browsing never replaces the draft.
    pub(super) fn recall_arrow(
        &mut self,
        older: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.marked.is_some()
            || self.inflight.is_some()
            || self.handoff.is_some()
            || self.attaching != 0
            || self.anchor != self.caret
        {
            return false;
        }
        let at_edge = self.text.is_empty()
            || self.layout().is_some_and(|layout| {
                let row = layout.row_of(self.caret, self.downstream);
                if older {
                    row == 0
                } else {
                    row + 1 == layout.rows.len()
                }
            });
        if !at_edge {
            return false;
        }
        let Some(recall) = &mut self.recall else {
            return false;
        };
        match Browse::navigate(&mut recall.browse, older) {
            Some(Next::Show(text)) => self.show_recalled(text, older, window, cx),
            Some(Next::Draft(draft)) => {
                self.attachments = draft.attachments;
                self.history = draft.undo;
                self.future = draft.redo;
                self.scroll = draft.scroll;
                self.restore(draft.revision, window, cx);
            }
            Some(Next::Stay) => {}
            None if older => {
                if recall.load.is_none() {
                    Self::load_recall(recall, window, cx);
                }
            }
            None => {
                recall.load = None;
                return false;
            }
        }
        true
    }

    fn load_recall(recall: &mut Recall, window: &Window, cx: &mut Context<Self>) {
        let db = recall.db.clone();
        let read = cx.background_executor().spawn(async move {
            match deck_core::sessions::recent_prompts(&db, LIMIT) {
                Ok(prompts) => prompts
                    .into_iter()
                    .filter_map(|prompt| {
                        let text = match normalize(&prompt) {
                            std::borrow::Cow::Borrowed(_) => prompt,
                            std::borrow::Cow::Owned(text) => text,
                        };
                        (!text.trim().is_empty()).then(|| SharedString::from(text))
                    })
                    .collect::<Vec<_>>(),
                Err(error) => {
                    // Missing history is ordinary in a new profile. Never create the DB.
                    if db.is_file() {
                        eprintln!("Could not read omp prompt history: {error}");
                    }
                    Vec::new()
                }
            }
        });
        recall.load = Some(cx.spawn_in(window, async move |weak, cx| {
            let prompts = read.await;
            let _ = cx.update(|window, cx| {
                weak.update(cx, |composer, cx| {
                    composer.cancel_recall_load();
                    if !composer.focused(window) || composer.marked.is_some() {
                        return;
                    }
                    let Some(text) = prompts.first().cloned() else {
                        return;
                    };
                    let draft = Draft {
                        revision: composer.snapshot(),
                        attachments: mem::take(&mut composer.attachments),
                        undo: mem::take(&mut composer.history),
                        redo: mem::take(&mut composer.future),
                        scroll: composer.scroll,
                    };
                    composer.recall.as_mut().unwrap().browse = Some(Box::new(Browse {
                        prompts,
                        index: 0,
                        draft,
                    }));
                    composer.show_recalled(text, true, window, cx);
                })
            });
        }));
    }

    fn show_recalled(
        &mut self,
        text: SharedString,
        older: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let caret = if older && area::is_multiline(self, &text, window) {
            0
        } else {
            text.len()
        };
        self.scroll = px(0.);
        self.restore(
            Revision {
                text,
                anchor: caret,
                caret,
                downstream: true,
            },
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsing_keeps_the_unsent_draft_out_of_prompt_history() {
        let mut browse = Some(Box::new(Browse {
            prompts: vec!["recent".into(), "older\nprompt".into()],
            index: 0,
            draft: Draft {
                revision: Revision {
                    text: "écho\nunsent".into(),
                    anchor: 2,
                    caret: 2,
                    downstream: false,
                },
                attachments: vec![PathBuf::from("attachment.txt")],
                undo: vec![Revision {
                    text: "écho".into(),
                    anchor: 5,
                    caret: 5,
                    downstream: true,
                }],
                redo: Vec::new(),
                scroll: px(0.),
            },
        }));
        assert!(
            matches!(Browse::navigate(&mut browse, true), Some(Next::Show(s)) if s.as_ref() == "older\nprompt")
        );
        assert!(matches!(
            Browse::navigate(&mut browse, true),
            Some(Next::Stay)
        ));
        assert!(
            matches!(Browse::navigate(&mut browse, false), Some(Next::Show(s)) if s.as_ref() == "recent")
        );
        let Some(Next::Draft(draft)) = Browse::navigate(&mut browse, false) else {
            panic!("one Down past the newest prompt must restore the draft");
        };
        assert_eq!(draft.revision.text.as_ref(), "écho\nunsent");
        assert_eq!(draft.revision.caret, 2);
        assert_eq!(draft.attachments, [PathBuf::from("attachment.txt")]);
        assert_eq!(draft.undo[0].text.as_ref(), "écho");
        assert!(Browse::navigate(&mut browse, false).is_none());
    }
}

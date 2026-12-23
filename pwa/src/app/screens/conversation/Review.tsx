// Review comments in the changes view: a numbered diff where a tap selects a line and a second tap
// extends it to a range, an inline comment editor, and the review sheet (comment list with edit and
// delete, general comments, then Insert into omp or Send).

import { type ReactNode, useMemo, useState, useSyncExternalStore } from 'react';
import type { api } from '../../../remote/index.ts';
import { perform, statusLabel, succeeded } from '../../ui/format.ts';
import { InlineProse, Prose } from '../../ui/Prose.tsx';
import { useCan, useClient, useFeed } from '../../ui/hooks.ts';
import { ConfirmSheet, Sheet, useS4, useSavedReview } from '../../ui/kit.tsx';
import { SettingIcon } from '../settings/common.tsx';
import { type DiffView, commentNotes, diffRows, isIn, lineOf, locate, rangeLabel, reviewPayload, reviews, selectLines } from './review.ts';

/** A project's review comments: the desktop's own, or this phone's for a desktop that keeps none. */
export interface Review {
  comments: readonly api.SavedComment[];
  /** The desktop keeps them; else they end with this browser tab. */
  saved: boolean;
  /** Not every comment fit. */
  truncated: boolean;
  /** Comments can be written, changed and removed now. */
  writable: boolean;
  /** Those whose lines may be in `view`. */
  on(view: DiffView): readonly api.SavedComment[];
  /** Whether it was saved. `at: null`: a comment on the whole change. */
  add(at: api.CommentAt | null, listed: api.DiffSide | null, text: string): Promise<boolean>;
  edit(id: number, text: string): Promise<boolean>;
  remove(ids: readonly number[]): Promise<boolean>;
  /** Hands every comment to a session; delivered ones leave the list. */
  submit(live: api.LiveRef, send: boolean): Promise<boolean>;
}

export function useReview(project: string): Review {
  const client = useClient();
  const can = useCan();
  const s4 = useS4();
  const saved = useSavedReview();
  const feed = useFeed(saved ? { feed: 'review', project } : null, 'review');
  const draft = useSyncExternalStore(reviews.subscribe, () => reviews.get(project));
  const comments = saved ? (feed?.comments ?? []) : draft;
  const label = (send: boolean) => `${send ? 'Send' : 'Insert'} review (${comments.length})`;
  const told = (send: boolean) => (send ? 'Review sent to omp.' : 'Review inserted into omp’s input.');
  if (!saved) {
    return {
      comments,
      saved,
      truncated: false,
      writable: s4,
      on: (view) => draft.filter((entry) => entry.listed === view.listed && isIn(entry, view)),
      add: async (at, listed, text) => {
        reviews.dispatch(project, { type: 'add', at, listed, text });
        return true;
      },
      edit: async (id, text) => {
        reviews.dispatch(project, { type: 'edit', id, text });
        return true;
      },
      remove: async (ids) => {
        reviews.dispatch(project, { type: 'remove', ids });
        return true;
      },
      submit: async (live, send) => {
        const ok = succeeded(await perform(client, { op: 'review', live, ...reviewPayload(draft), send }, label(send), told(send)));
        if (ok) reviews.dispatch(project, { type: 'remove', ids: draft.map((entry) => entry.id) });
        return ok;
      },
    };
  }
  const change = async (op: api.Op, what: string) => succeeded(await perform(client, op, what));
  return {
    comments,
    saved,
    truncated: feed?.truncated === true,
    writable: can({ op: 'review_remove', project, comments: [] }),
    on: (view) => comments.filter((entry) => isIn(entry, view)),
    add: (at, _listed, text) => change({ op: 'review_add', project, at, text }, 'Add comment'),
    edit: (id, text) => change({ op: 'review_text', project, comment: id, text }, 'Change comment'),
    remove: (ids) => change({ op: 'review_remove', project, comments: [...ids] }, ids.length === 1 ? 'Delete comment' : `Delete ${ids.length} comments`),
    submit: async (live, send) =>
      succeeded(await perform(client, { op: 'review_send', live, comments: comments.map((entry) => entry.id), send }, label(send), told(send))),
  };
}

/** Where a comment is: its lines, the branch or commit, and what became of the lines. */
function CommentPlace({ comment }: { comment: api.SavedComment }): ReactNode {
  const { about, moved } = commentNotes(comment);
  return (
    <>
      {comment.at !== null && (
        <span className="chip accent">
          <SettingIcon name="edit" size={15} />
          {comment.at.side === 'old' ? 'old ' : ''}
          {rangeLabel(comment.at)}
        </span>
      )}
      {about !== null && <span className="chip where">{about}</span>}
      {moved !== null && <span className="chip warn">{moved}</span>}
    </>
  );
}

function CommentText({
  value,
  isNew,
  busy,
  onChange,
  onSave,
  onCancel,
}: {
  value: string;
  isNew: boolean;
  busy: boolean;
  onChange: (text: string) => void;
  onSave: () => void;
  onCancel: () => void;
}): ReactNode {
  return (
    <>
      <textarea
        className="input"
        rows={3}
        autoFocus
        aria-label="Comment"
        value={value}
        placeholder="What should change here?"
        onChange={(event) => onChange(event.target.value)}
      />
      <div className="buttons">
        <button type="button" className="button primary" disabled={busy || value.trim().length === 0} onClick={onSave}>
          {isNew ? 'Add comment' : 'Save'}
        </button>
        <button type="button" className="button" disabled={busy} onClick={onCancel}>
          Cancel
        </button>
      </div>
    </>
  );
}

export function ReviewDiff({ review, view, text }: { review: Review; view: DiffView; text: string }): ReactNode {
  const rows = useMemo(() => diffRows(text), [text]);
  const [anchor, setAnchor] = useState<number | null>(null);
  const [focus, setFocus] = useState<number | null>(null);
  const [editing, setEditing] = useState<{ id: number | null; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const { writable, saved } = review;
  /** Shown comments under the last row of their lines, and every row those lines are on. */
  const placed = useMemo(() => {
    const ends = new Map<number, api.SavedComment[]>();
    const marked = new Set<number>();
    for (const comment of review.on(view)) {
      const at = comment.at === null ? null : locate(rows, comment.at, comment.place);
      if (at === null) continue;
      ends.set(at.to, [...(ends.get(at.to) ?? []), comment]);
      for (let row = at.from; row <= at.to; row += 1) if (lineOf(rows[row])?.side === comment.at?.side) marked.add(row);
    }
    return { ends, marked };
    // `on` answers from the comments and the view alone.
  }, [review.comments, rows, view]);
  const from = anchor === null ? null : Math.min(anchor, focus ?? anchor);
  const to = anchor === null ? null : Math.max(anchor, focus ?? anchor);
  const lines = from === null || to === null ? null : selectLines(rows, from, to);

  // A desktop that keeps no comments takes line numbers of the new file only.
  const selectable = (index: number): boolean => {
    const at = writable ? lineOf(rows[index]) : null;
    return at !== null && (saved || at.side === 'new');
  };
  const tap = (index: number) => {
    if (editing !== null) return;
    if (index === anchor && focus === null) {
      setAnchor(null);
    } else if (anchor === null || focus !== null || selectLines(rows, anchor, index) === null) {
      setAnchor(index);
      setFocus(null);
    } else {
      setFocus(index);
    }
  };
  const clear = () => {
    setAnchor(null);
    setFocus(null);
    setEditing(null);
  };
  const save = async () => {
    if (editing === null) return;
    const body = editing.text.trim();
    let saving: Promise<boolean>;
    if (editing.id !== null) saving = review.edit(editing.id, body);
    else if (lines !== null) saving = review.add({ file: view.file, about: view.about, ...lines }, view.listed, body);
    else return;
    setBusy(true);
    const ok = await saving;
    setBusy(false);
    // A refused comment stays in the editor.
    if (ok) clear();
  };
  const remove = async (id: number) => {
    setBusy(true);
    const ok = await review.remove([id]);
    setBusy(false);
    if (ok) clear();
  };
  const editor = (place: ReactNode, comment: number | null) =>
    editing !== null && (
      <div className="comment-editor">
        <header>
          {place}
          <span className="grow" />
          {comment === null ? (
            <span className="muted small">New comment</span>
          ) : (
            <button type="button" className="icon-btn danger" disabled={busy} onClick={() => void remove(comment)} aria-label="Delete comment">
              <SettingIcon name="delete" />
            </button>
          )}
        </header>
        <CommentText
          value={editing.text}
          isNew={comment === null}
          busy={busy}
          onChange={(value) => setEditing({ ...editing, text: value })}
          onSave={() => void save()}
          onCancel={clear}
        />
      </div>
    );

  return (
    <>
      {writable && (
        <p className="muted small review-hint">
          {lines === null ? 'Tap a line to comment; tap a second line for a range.' : `Lines ${rangeLabel(lines)} selected.`}
        </p>
      )}
      <div className="diff-view review-diff" role="list">
        {rows.map((row, index) => {
          const inSelection = from !== null && to !== null && index >= from && index <= to && lineOf(row)?.side === lines?.side;
          const pick = selectable(index);
          const Row = pick ? 'button' : 'div';
          return (
            <div key={index} role="listitem">
              <Row
                type={pick ? 'button' : undefined}
                aria-pressed={pick ? inSelection : undefined}
                disabled={pick && editing !== null}
                className={`drow ${row.kind}${inSelection ? ' selected' : ''}${placed.marked.has(index) ? ' commented' : ''}`}
                onClick={pick ? () => tap(index) : undefined}
              >
                <span className="gutter">{row.oldLine ?? ''}</span>
                <span className="gutter">{row.newLine ?? ''}</span>
                <span className="code">{row.text.length === 0 ? ' ' : row.text}</span>
              </Row>
              {placed.ends.get(index)?.map((comment) =>
                comment.id === editing?.id ? (
                  <div key={comment.id}>{editor(<CommentPlace comment={comment} />, comment.id)}</div>
                ) : (
                  <button
                    key={comment.id}
                    type="button"
                    className="inline-comment"
                    disabled={!writable || editing !== null}
                    onClick={() => {
                      clear();
                      setEditing({ id: comment.id, text: comment.text });
                    }}
                  >
                    <CommentPlace comment={comment} />
                    <span className="grow"><InlineProse text={comment.text} /></span>
                  </button>
                ),
              )}
              {index === to && editing?.id === null && lines !== null && editor(
                <span className="chip accent">
                  {view.file}:{rangeLabel(lines)}
                </span>,
                null,
              )}
            </div>
          );
        })}
      </div>
      {lines !== null && editing === null && (
        <div className="selection-bar">
          <span className="chip accent">Lines {rangeLabel(lines)}</span>
          <span className="grow" />
          <button type="button" className="button" onClick={clear}>
            Clear
          </button>
          <button type="button" className="button primary" onClick={() => setEditing({ id: null, text: '' })}>
            ✎ Comment
          </button>
        </div>
      )}
    </>
  );
}

function ReviewItem({ comment, review }: { comment: api.SavedComment; review: Review }): ReactNode {
  const [text, setText] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const run = async (work: Promise<boolean>) => {
    setBusy(true);
    const ok = await work;
    setBusy(false);
    if (ok) setText(null);
  };
  return (
    <div className="review-item">
      <div className="line">
        <CommentPlace comment={comment} />
        {review.writable && (
          <span className="actions">
            {text === null && (
              <button type="button" className="icon-btn" onClick={() => setText(comment.text)} aria-label="Edit comment">
                <SettingIcon name="edit" />
              </button>
            )}
            <button type="button" className="icon-btn danger" disabled={busy} onClick={() => void run(review.remove([comment.id]))} aria-label="Delete comment">
              <SettingIcon name="delete" />
            </button>
          </span>
        )}
      </div>
      {comment.at !== null && comment.at.quote.length > 0 && (
        <pre className="review-quote">
          {comment.at.quote.join('\n')}
          {comment.at.more ? '\n…' : ''}
        </pre>
      )}
      {text === null ? (
        <Prose text={comment.text} />
      ) : (
        <CommentText
          value={text}
          isNew={false}
          busy={busy}
          onChange={setText}
          onSave={() => void run(review.edit(comment.id, text.trim()))}
          onCancel={() => setText(null)}
        />
      )}
    </div>
  );
}

export function ReviewSheet({
  review,
  project,
  display,
  onClose,
}: {
  review: Review;
  project: string;
  display: string;
  onClose: () => void;
}): ReactNode {
  const can = useCan();
  const live = useFeed({ feed: 'live' }, 'live');
  const targets = (live?.sessions ?? []).filter((entry) => entry.project === project && entry.status.state !== 'exited' && entry.kind === 'session');
  const [targetKey, setTargetKey] = useState<string | null>(null);
  const target = targets.find((entry) => entry.live.key === targetKey) ?? targets[0] ?? null;
  const [general, setGeneral] = useState('');
  const [busy, setBusy] = useState(false);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const [preview, setPreview] = useState(false);
  const { comments } = review;
  const count = comments.length;
  const targetBusy = target !== null && (target.busy || target.status.state === 'busy');
  const unsaved = general.trim().length > 0;

  const submit = async (send: boolean) => {
    if (target === null) return;
    setBusy(true);
    const ok = await review.submit(target.live, send);
    setBusy(false);
    if (ok) onClose();
  };
  const addGeneral = async () => {
    setBusy(true);
    const ok = await review.add(null, null, general.trim());
    setBusy(false);
    if (ok) {
      setGeneral('');
      setPreview(false);
    }
  };
  const allowed = target !== null && count > 0 && !unsaved && !busy && can({ op: 'review', live: target.live, comments: [], send: false });

  const byFile = new Map<string, api.SavedComment[]>();
  for (const comment of comments) {
    if (comment.at !== null) byFile.set(comment.at.file, [...(byFile.get(comment.at.file) ?? []), comment]);
  }
  const whole = comments.filter((comment) => comment.at === null);

  if (confirmDiscard) {
    return (
      <ConfirmSheet
        title={`Discard ${count} review comment${count === 1 ? '' : 's'}?`}
        message={review.saved ? 'They are deleted on the desktop too; nothing reaches omp.' : 'They are thrown away; nothing reaches omp.'}
        facts={[
          ['Line comments', count - whole.length],
          ['Files', byFile.size],
          ['General comments', whole.length],
        ]}
        confirm="Discard"
        busy={busy}
        onConfirm={() => {
          setBusy(true);
          void review.remove(comments.map((comment) => comment.id)).then(() => {
            setBusy(false);
            setConfirmDiscard(false);
          });
        }}
        onCancel={() => setConfirmDiscard(false)}
      />
    );
  }

  return (
    <Sheet title={`Review · ${count} comment${count === 1 ? '' : 's'}`} icon={<SettingIcon name="edit" />} onClose={onClose}>
      <div className="review-sheet">
        <p className="muted small">
          {byFile.size === 0 && 'No line comments yet: open a file’s diff and tap a line. '}
          {review.saved && 'Comments are kept on the desktop until omp has them.'}
          {review.truncated && ' Only the first ones fit here; send or delete some to see the rest.'}
        </p>
        {[...byFile].map(([file, list]) => (
          <section key={file} className="review-file">
            <header className="mono">{file}</header>
            {list.map((comment) => (
              <ReviewItem key={comment.id} comment={comment} review={review} />
            ))}
          </section>
        ))}
        {whole.length > 0 && (
          <section className="review-file">
            <header>General</header>
            {whole.map((comment) => (
              <ReviewItem key={comment.id} comment={comment} review={review} />
            ))}
          </section>
        )}
        {review.writable && (
          <div className="field">
            <div className="line spread">
              <span>General comment</span>
              <button type="button" className="button" disabled={!preview && !unsaved} onClick={() => setPreview(!preview)}>
                {preview ? 'Edit' : 'Preview'}
              </button>
            </div>
            {preview ? <Prose text={general} /> : (
              <textarea
                aria-label="General comment"
                className="input"
                rows={3}
                value={general}
                placeholder="Anything not tied to a line"
                onChange={(event) => setGeneral(event.target.value)}
              />
            )}
            {unsaved && (
              <button type="button" className="button" disabled={busy} onClick={() => void addGeneral()}>
                <SettingIcon name="plus" size={16} />Add general comment
              </button>
            )}
          </div>
        )}
        <div className="field">
          <span>Session</span>
          {targets.length === 0 ? (
            <p className="muted small">No omp session runs in {display}; start or resume one to hand it the review.</p>
          ) : (
            <div className="option-list">
              {targets.map((entry) => (
                <button
                  key={entry.live.key}
                  type="button"
                  className="option"
                  aria-pressed={target?.live.key === entry.live.key}
                  onClick={() => setTargetKey(entry.live.key)}
                >
                  <span className="grow">
                    {entry.title ?? entry.label}
                    <small>{statusLabel(entry)}</small>
                  </span>
                  {target?.live.key === entry.live.key && <span className="chip accent">✓</span>}
                </button>
              ))}
            </div>
          )}
        </div>
        <div className="buttons pair">
          <button type="button" className="button" disabled={!allowed} onClick={() => void submit(false)}>
            ⇥ Insert into omp
          </button>
          <button
            type="button"
            className="button primary"
            disabled={!allowed || targetBusy}
            title={targetBusy ? 'omp is working; send once it is idle, or insert now.' : undefined}
            onClick={() => void submit(true)}
          >
            ↑ Send
          </button>
        </div>
        {unsaved && <p className="muted small">Add the general comment first, or clear it.</p>}
        {targetBusy && <p className="muted small">omp is working: Send waits for idle; Insert puts the review in its input now.</p>}
        {count > 0 && review.writable && (
          <button type="button" className="button ghost danger-text" onClick={() => setConfirmDiscard(true)}>
            Discard all comments
          </button>
        )}
      </div>
    </Sheet>
  );
}

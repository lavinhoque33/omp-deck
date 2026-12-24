// A project's git changes: the uncommitted ones, everything since the branch left its base, or one
// commit; diffs with review comments (line, range, general → insert or send to omp), and
// stage/unstage/discard/delete untracked with confirmation sheets for the destructive ones.

import { type ReactNode, useEffect, useMemo, useRef, useState } from 'react';
import type { api } from '../../remote/index.ts';
import { type Client, ClientError } from '../client.ts';
import { DetailHeader } from '../ui/DetailHeader.tsx';
import type { DiffView } from './conversation/review.ts';
import { type FileDiff, nextUnreviewed, sides, standing } from './conversation/reviewed.ts';
import { SettingIcon } from './settings/common.tsx';
import { age, perform, succeeded } from '../ui/format.ts';
import { useCan, useClient, useFeed, useNow, useProjectDisplay } from '../ui/hooks.ts';
import { ConfirmSheet, Empty, Sheet, StaleBanner, useReviewMarks, useS4, useSavedReview } from '../ui/kit.tsx';
import '../../styles/convo.css';
import { type Review, ReviewDiff, ReviewSheet, useReview } from './conversation/Review.tsx';

/** Which changes the screen shows. */
type Shown = { type: 'uncommitted' } | { type: 'branch' } | { type: 'commit'; commit: api.CommitView };
const UNCOMMITTED: Shown = { type: 'uncommitted' };

function comparedWith(shown: Shown): api.CompareWith | null {
  return shown.type === 'uncommitted' ? null : shown.type === 'branch' ? { type: 'branch' } : { type: 'commit', id: shown.commit.id };
}

const KIND_LETTER: Record<api.ChangeKind, string> = {
  modified: 'M',
  added: 'A',
  deleted: 'D',
  renamed: 'R',
  copied: 'C',
  type_changed: 'T',
};

const NO_MARKS: readonly api.FileMark[] = [];

/** Marks diffs of listed files, or takes their marks back; whether the desktop did it. */
async function markFiles(
  client: Client,
  project: string,
  shown: Shown,
  files: api.MarkFile[],
  reviewed: boolean,
): Promise<boolean> {
  const op: api.Op = { op: 'review_mark', project, with: comparedWith(shown), files, reviewed };
  return succeeded(await perform(client, op, reviewed ? 'Mark as reviewed' : 'Take the mark back'));
}

export function ChangesScreen({ project, display: routeDisplay }: { project: string; display: string }): ReactNode {
  const { text: display, resolved } = useProjectDisplay(project, routeDisplay);
  const client = useClient();
  const can = useCan();
  const feed = useFeed({ feed: 'changes', project }, 'changes');
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const [diffOf, setDiffOf] = useState<FileDiff | null>(null);
  const [confirm, setConfirm] = useState<'discard' | 'delete' | null>(null);
  const [busy, setBusy] = useState(false);
  const [reviewOpen, setReviewOpen] = useState(false);
  const s4 = useS4();
  const review = useReview(project);
  const comments = review.comments.length;
  const saved = useSavedReview();
  const [picked, setPicked] = useState<{ project: string; shown: Shown } | null>(null);
  const [picking, setPicking] = useState(false);
  const shown = saved && picked?.project === project ? picked.shown : UNCOMMITTED;
  const wanted = comparedWith(shown);
  const compared = useFeed(wanted === null ? null : { feed: 'compared', project, with: wanted }, 'compared');
  const files = feed?.changes?.files ?? [];

  // Drop selections of files that left the list.
  useEffect(() => {
    const present = new Set(files.map((file) => file.path));
    if ([...selected].some((path) => !present.has(path))) setSelected(new Set([...selected].filter((path) => present.has(path))));
  }, [feed]);

  const toggle = (path: string) => {
    const next = new Set(selected);
    if (next.has(path)) next.delete(path);
    else next.add(path);
    setSelected(next);
  };
  const run = async (op: api.Op, label: string) => {
    setBusy(true);
    const view = await perform(client, op, label);
    setBusy(false);
    setConfirm(null);
    if (succeeded(view)) setSelected(new Set());
  };
  const paths = (list: readonly api.ChangedFile[]) => list.map((file) => file.path);
  const permitted = can({ op: 'stage', project, files: [] });
  const listing = wanted === null ? feed && { error: feed.error, files, truncated: feed.truncated } : compared;
  const marking = useReviewMarks();
  const marks = useFeed(marking ? { feed: 'marks', project, with: wanted } : null, 'marks')?.files ?? NO_MARKS;
  const [hideReviewed, setHideReviewed] = useState(false);
  const isCompared = wanted !== null;
  const all = listing?.files ?? [];
  const standingOf = (file: api.ChangedFile) => standing(marks, file.path, sides(file, isCompared));
  const reviewed = all.filter((file) => standingOf(file) === 'reviewed').length;
  const visible = hideReviewed ? all.filter((file) => standingOf(file) !== 'reviewed') : all;
  // Actions reach only what the list shows.
  const chosen = isCompared ? [] : visible.filter((file) => selected.has(file.path));
  const tracked = chosen.filter((file) => !file.untracked);
  const untracked = chosen.filter((file) => file.untracked);
  const next = nextUnreviewed(all, marks, isCompared, null);
  const open = (file: api.ChangedFile) => {
    const own = sides(file, isCompared);
    // The part of it that is still to be looked at, if one is.
    const side = own.find((entry) => standing(marks, file.path, [entry]) !== 'reviewed') ?? own[0] ?? 'unstaged';
    setDiffOf({ file, side });
  };
  const mark = async (file: api.ChangedFile) => {
    const asked = sides(file, isCompared).map((side) => ({ file: file.path, side, seen: null }));
    setBusy(true);
    await markFiles(client, project, shown, asked, standingOf(file) !== 'reviewed');
    setBusy(false);
  };
  const markButton = (file: api.ChangedFile) => {
    if (!marking) return null;
    const at = standingOf(file);
    return (
      <button
        type="button"
        className={`check-btn mark-btn${at === null ? '' : ` ${at}`}`}
        role="checkbox"
        aria-checked={at === 'changed' ? 'mixed' : at === 'reviewed'}
        aria-label={`Reviewed ${file.path}`}
        disabled={!permitted || busy}
        onClick={() => void mark(file)}
      >
        <span className="check"><SettingIcon name="check" size={15} /></span>
      </button>
    );
  };

  return (
    <div className="screen pushed changes">
      <DetailHeader section="Changes" title={<h2 className={resolved ? undefined : 'muted'}>{display}</h2>}>
        <div className="line spread change-tools">
          {feed?.changes?.branch != null && <span className="pill"><SettingIcon name="branch" size={16} />{feed.changes.branch}</span>}
          {saved && (
            <button type="button" className="pill scope-pill" aria-haspopup="dialog" onClick={() => setPicking(true)}>
              <SettingIcon name="layers" size={16} />
              <span>
                {shown.type === 'uncommitted'
                  ? 'Uncommitted'
                  : shown.type === 'branch'
                    ? `Since ${compared?.base ?? 'base'}`
                    : `${shown.commit.short} ${shown.commit.subject}`}
              </span>
            </button>
          )}
          {s4 && (
            <button type="button" className={`pill review-pill${comments > 0 ? ' has' : ''}`} onClick={() => setReviewOpen(true)}>
              <SettingIcon name="edit" size={16} />Review{comments > 0 ? ` · ${comments}` : ''}
            </button>
          )}
        </div>
      </DetailHeader>
      <div className="body">
        <StaleBanner />
        {marking && all.length > 0 && listing?.error === null && (
          <div className="line spread review-progress">
            <span className={reviewed === all.length ? 'done' : 'muted'}>
              {reviewed} of {all.length} reviewed
            </span>
            <span className="line">
              {(reviewed > 0 || hideReviewed) && (
                <button type="button" className="chip" aria-pressed={hideReviewed} onClick={() => setHideReviewed(!hideReviewed)}>
                  {hideReviewed ? 'Show reviewed' : 'Hide reviewed'}
                </button>
              )}
              {next !== null && (
                <button type="button" className="chip accent" onClick={() => setDiffOf(next)}>
                  {reviewed === 0 ? 'Start review' : 'Next'}
                </button>
              )}
            </span>
          </div>
        )}
        {listing === undefined ? (
          <Empty title="Loading changes…" />
        ) : listing.error !== null ? (
          <Empty title="No changes available">{listing.error}</Empty>
        ) : listing.files.length === 0 ? (
          wanted === null ? (
            <Empty title="Working tree clean">Nothing to stage or discard.</Empty>
          ) : (
            <Empty title="No changes">
              {shown.type === 'branch' ? `Nothing changed since ${compared?.base ?? 'the base'}.` : 'This commit changed no files here.'}
            </Empty>
          )
        ) : visible.length === 0 ? (
          <Empty title="Everything here is reviewed">A file shows up again once it changes.</Empty>
        ) : wanted !== null ? (
          visible.map((file) => (
            <div key={file.path} className={`session compared${standingOf(file) === 'reviewed' ? ' is-reviewed' : ''}`}>
              <button type="button" className="copy" style={{ textAlign: 'left' }} disabled={file.is_dir} onClick={() => open(file)}>
                <b className="mono">{file.path}</b>
                {file.orig_path !== null && <small>from {file.orig_path}</small>}
              </button>
              <span className="line">
                {file.unstaged !== null && <span className="chip warn">{KIND_LETTER[file.unstaged]}</span>}
                {file.untracked && <span className="chip accent">new</span>}
              </span>
              {markButton(file)}
            </div>
          ))
        ) : (
          visible.map((file) => {
            const isSelected = selected.has(file.path);
            const done = standingOf(file) === 'reviewed';
            return (
              <div key={file.path} className={`session${isSelected ? ' selected' : ''}${file.conflicted ? ' attention' : ''}${done ? ' is-reviewed' : ''}`}>
                <button type="button" className="check-btn" aria-pressed={isSelected} onClick={() => toggle(file.path)} aria-label={`Select ${file.path}`}>
                  <span className="check">{isSelected && <SettingIcon name="check" size={15} />}</span>
                </button>
                <button type="button" className="copy" style={{ textAlign: 'left' }} onClick={() => open(file)}>
                  <b className="mono">{file.path}</b>
                  {file.orig_path !== null && <small>from {file.orig_path}</small>}
                </button>
                <span className="line">
                  {file.conflicted && <span className="chip danger">conflict</span>}
                  {file.staged !== null && <span className="chip ok">S·{KIND_LETTER[file.staged]}</span>}
                  {file.unstaged !== null && <span className="chip warn">W·{KIND_LETTER[file.unstaged]}</span>}
                  {file.untracked && <span className="chip accent">new</span>}
                </span>
                {markButton(file)}
              </div>
            );
          })
        )}
        {listing?.truncated === true && <p className="muted small">The list was cut; only the first files are shown.</p>}
      </div>
      {chosen.length > 0 && <div className="fab bulk-bar" role="toolbar" aria-label="Selected files">
        <span>{chosen.length} selected</span>
        <button
          type="button"
          className="button"
          disabled={chosen.length === 0 || !permitted || busy}
          onClick={() => void run({ op: 'stage', project, files: paths(chosen) }, `Stage ${chosen.length} file${chosen.length === 1 ? '' : 's'}`)}
        >
          Stage
        </button>
        <button
          type="button"
          className="button"
          disabled={chosen.every((file) => file.staged === null) || !permitted || busy}
          onClick={() =>
            void run(
              { op: 'unstage', project, files: paths(chosen.filter((file) => file.staged !== null)) },
              'Unstage files',
            )
          }
        >
          Unstage
        </button>
        <button type="button" className="button danger" disabled={tracked.length === 0 || !permitted || busy} onClick={() => setConfirm('discard')}>
          Discard
        </button>
        <button type="button" className="button danger" disabled={untracked.length === 0 || !permitted || busy} onClick={() => setConfirm('delete')}>
          Delete
        </button>
      </div>}
      {confirm === 'discard' && (
        <ConfirmSheet
          title={`Discard changes in ${tracked.length} file${tracked.length === 1 ? '' : 's'}?`}
          message="Their uncommitted edits are thrown away on the desktop. This cannot be undone."
          facts={[
            ['Files', tracked.length],
            ...tracked.slice(0, 5).map((file, index) => [`#${index + 1}`, file.path] as const),
            ...(tracked.length > 5 ? [['More', `${tracked.length - 5} others`] as const] : []),
          ]}
          confirm="Discard"
          busy={busy}
          onConfirm={() => void run({ op: 'discard', project, files: paths(tracked) }, 'Discard changes')}
          onCancel={() => setConfirm(null)}
        />
      )}
      {confirm === 'delete' && (
        <ConfirmSheet
          title={`Delete ${untracked.length} untracked file${untracked.length === 1 ? '' : 's'}?`}
          message="They are removed from disk on the desktop. This cannot be undone."
          facts={[
            ['Files', untracked.length],
            ...untracked.slice(0, 5).map((file, index) => [`#${index + 1}`, file.path] as const),
            ...(untracked.length > 5 ? [['More', `${untracked.length - 5} others`] as const] : []),
          ]}
          confirm="Delete"
          busy={busy}
          onConfirm={() => void run({ op: 'delete_untracked', project, files: paths(untracked) }, 'Delete untracked files')}
          onCancel={() => setConfirm(null)}
        />
      )}
      {diffOf !== null && (
        <DiffSheet
          key={JSON.stringify([project, wanted, diffOf.file.path, diffOf.side])}
          project={project}
          file={diffOf.file}
          side={diffOf.side}
          shown={shown}
          base={compared?.base ?? null}
          review={review}
          marks={marking && permitted ? marks : null}
          onSide={(side) => setDiffOf({ ...diffOf, side })}
          onNext={() => {
            const after = nextUnreviewed(all, marks, isCompared, diffOf);
            if (after === null) {
              const folders = all.some((file) => file.is_dir && standingOf(file) !== 'reviewed');
              client.notify(folders ? 'Only folders are left: tick them in the list' : 'No other file is left to review');
            }
            setDiffOf(after);
          }}
          onClose={() => setDiffOf(null)}
          onReview={() => {
            setDiffOf(null);
            setReviewOpen(true);
          }}
        />
      )}
      {reviewOpen && (
        <ReviewSheet review={review} project={project} display={resolved ? display : 'this folder'} onClose={() => setReviewOpen(false)} />
      )}
      {picking && (
        <ScopeSheet
          project={project}
          shown={shown}
          onPick={(next) => {
            setPicked({ project, shown: next });
            setPicking(false);
          }}
          onClose={() => setPicking(false)}
        />
      )}
    </div>
  );
}

/** Picks what the screen shows: uncommitted changes, everything since the base, or a commit. */
function ScopeSheet({
  project,
  shown,
  onPick,
  onClose,
}: {
  project: string;
  shown: Shown;
  onPick: (shown: Shown) => void;
  onClose: () => void;
}): ReactNode {
  const client = useClient();
  const now = useNow(60_000);
  const [history, setHistory] = useState<Extract<api.Resp, { type: 'history' }> | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    client.request({ op: 'review_history', project }).then(
      (resp) => {
        if (live && resp.type === 'history') setHistory(resp);
      },
      (reason: unknown) => {
        if (live) setError(reason instanceof Error ? reason.message : String(reason));
      },
    );
    return () => {
      live = false;
    };
  }, [client, project]);
  const commits = (title: string, list: readonly api.CommitView[]) =>
    list.length > 0 && (
      <>
        <p className="eyebrow">{title}</p>
        {list.map((commit) => (
          <button
            key={commit.id}
            type="button"
            className="option"
            aria-pressed={shown.type === 'commit' && shown.commit.id === commit.id}
            onClick={() => onPick({ type: 'commit', commit })}
          >
            <span className="grow">
              {commit.subject}
              <small>
                <span className="mono">{commit.short}</span> · {commit.author} · {age(commit.at_unix_ms, now)}
              </small>
            </span>
          </button>
        ))}
      </>
    );
  return (
    <Sheet title="Show changes" icon={<SettingIcon name="layers" />} onClose={onClose}>
      <div className="option-list scope-list">
        <button type="button" className="option" aria-pressed={shown.type === 'uncommitted'} onClick={() => onPick(UNCOMMITTED)}>
          <span className="grow">
            Uncommitted
            <small>Stage, unstage or discard them</small>
          </span>
        </button>
        {(history === null || history.base !== null) && (
          <button
            type="button"
            className="option"
            disabled={history === null}
            aria-pressed={shown.type === 'branch'}
            onClick={() => onPick({ type: 'branch' })}
          >
            <span className="grow">
              Everything since {history?.base ?? 'the base branch'}
              <small>Commits of this branch and uncommitted work together</small>
            </span>
          </button>
        )}
        {error !== null ? (
          <p>{error}</p>
        ) : history === null ? (
          <p className="muted small">Loading commits…</p>
        ) : (
          <>
            {commits('Commits on this branch', history.commits.filter((commit) => commit.own))}
            {commits(history.commits.some((commit) => commit.own) ? 'Earlier commits' : 'Commits', history.commits.filter((commit) => !commit.own))}
          </>
        )}
      </div>
    </Sheet>
  );
}

function DiffSheet({
  project,
  file,
  side,
  shown,
  base,
  review,
  marks,
  onSide,
  onNext,
  onClose,
  onReview,
}: {
  project: string;
  file: api.ChangedFile;
  side: api.DiffSide;
  shown: Shown;
  /** The branch {@link Shown} `branch` is compared with. */
  base: string | null;
  review: Review;
  /** `null`: this phone or desktop cannot mark files as reviewed. */
  marks: readonly api.FileMark[] | null;
  onSide: (side: api.DiffSide) => void;
  /** Shows the next file that is not reviewed. */
  onNext: () => void;
  onClose: () => void;
  onReview: () => void;
}): ReactNode {
  const s4 = useS4();
  const comments = review.comments.length;
  const client = useClient();
  const commit = shown.type === 'commit' ? shown.commit : null;
  const available = shown.type === 'uncommitted' ? sides(file, false) : [];
  const [diff, setDiff] = useState<api.Diff | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [reads, setReads] = useState(0);
  const at = marks === null ? null : standing(marks, file.path, [side]);
  // Goes on from this diff, by the marks as they are by then; null once the user has left it.
  const next = useRef<(() => void) | null>(null);
  useEffect(() => {
    next.current = onNext;
    return () => {
      next.current = null;
    };
  });
  const mark = async (reviewed: boolean) => {
    setBusy(true);
    const done = await markFiles(client, project, shown, [{ file: file.path, side, seen: diff?.change ?? null }], reviewed);
    setBusy(false);
    if (!done) {
      // It may have changed while it was on screen.
      setReads((count) => count + 1);
    } else if (reviewed) {
      next.current?.();
    }
  };
  const view = useMemo<DiffView>(() => {
    if (shown.type === 'uncommitted') return { file: file.path, about: { type: 'uncommitted' }, listed: side };
    const about: api.CommentAbout =
      shown.type === 'branch'
        ? { type: 'branch', base: base ?? '' }
        : { type: 'commit', id: shown.commit.id, short: shown.commit.short, subject: shown.commit.subject };
    return { file: file.path, about, listed: null };
  }, [file.path, shown, base, side]);
  useEffect(() => {
    let live = true;
    setDiff(null);
    setError(null);
    const wanted = comparedWith(shown);
    client.request(wanted === null ? { op: 'diff', project, file: file.path, side } : { op: 'compared_diff', project, file: file.path, with: wanted }).then(
      (resp) => {
        if (live && resp.type === 'diff') setDiff(resp.diff);
      },
      (reason: unknown) => {
        if (live) setError(reason instanceof ClientError || reason instanceof Error ? reason.message : String(reason));
      },
    );
    return () => {
      live = false;
    };
  }, [client, project, file.path, side, shown, reads]);
  return (
    <Sheet title={file.path} icon={<SettingIcon name="branch" />} onClose={onClose}>
      {shown.type !== 'uncommitted' && (
        <p className="muted small">{commit !== null ? `In ${commit.short} ${commit.subject}` : `Everything since ${base ?? 'the base'}`}</p>
      )}
      {available.length > 1 && (
        <div className="segmented" style={{ marginBottom: 10 }}>
          {available.map((entry) => (
            <button key={entry} type="button" aria-pressed={side === entry} onClick={() => onSide(entry)}>
              {entry}
            </button>
          ))}
        </div>
      )}
      {error !== null ? (
        <p>{error}</p>
      ) : diff === null ? (
        <p>Loading the diff…</p>
      ) : diff.binary ? (
        <p>Binary file; no text diff.</p>
      ) : (
        <>
          <div className="line" style={{ marginBottom: 8 }}>
            <span className="chip ok">+{diff.added}</span>
            <span className="chip danger">−{diff.removed}</span>
            {diff.truncated && <span className="chip warn">cut</span>}
            <span className="grow" />
            {s4 && (
              <button type="button" className="chip" onClick={onReview}>
                <SettingIcon name="edit" size={16} />Review · {comments}
              </button>
            )}
          </div>
          <ReviewDiff review={review} view={view} text={diff.text} />
        </>
      )}
      {marks !== null && diff !== null && (
        <div className="line mark-actions">
          {at === 'changed' && <span className="chip warn">Changed since you reviewed it</span>}
          <span className="grow" />
          {at === 'reviewed' ? (
            <>
              <button type="button" className="button" disabled={busy} onClick={() => void mark(false)}>
                Take mark back
              </button>
              <button type="button" className="button primary" disabled={busy} onClick={onNext}>
                Next file
              </button>
            </>
          ) : (
            <>
              <button type="button" className="button" disabled={busy} onClick={onNext}>
                Skip
              </button>
              <button type="button" className="button primary" disabled={busy} onClick={() => void mark(true)}>
                Mark reviewed
              </button>
            </>
          )}
        </div>
      )}
    </Sheet>
  );
}

// Transcript images: thumbnails fetched with `blob` + `download` (transfer.ts) into the shared
// object-URL cache, a tap-to-load state for large images, and a full-screen viewer.

import { type ReactNode, useEffect, useState } from 'react';
import type { api } from '../../../remote/index.ts';
import { download, rasterBlob } from '../../transfer.ts';
import { useClient, useClientState, useDesktopsState, useOnline } from '../../ui/hooks.ts';
import { fileSize } from './compose.ts';
import { autoLoads, imageKey, imageLoads, transcriptImages } from './images.ts';

export interface ImageSource {
  session: string;
  agent: string | null;
}

export function ImageStrip({ images, source }: { images: readonly api.ImageRef[]; source: ImageSource | null }): ReactNode {
  if (images.length === 0) return null;
  return (
    <div className="img-strip">
      {images.map((image, index) => (
        <BlobImage key={`${image.blob}:${index}`} image={image} source={source} />
      ))}
    </div>
  );
}

/**
 * An image line of a reply, shown in its place: the same thumbnail, tap-to-load and full-screen
 * viewer as a message image, with the Markdown alt as a caption. A failed or unavailable image
 * keeps the caption and the retry tap; a tap on a long caption opens it in full.
 */
export function ReplyPreview({ preview, source }: { preview: api.ReplyImage; source: ImageSource | null }): ReactNode {
  const [full, setFull] = useState(false);
  const alt = preview.alt.trim();
  return (
    <figure className="reply-img">
      <BlobImage image={preview.image} source={source} alt={alt} outside={preview.outside} />
      {alt !== '' && (
        <figcaption>
          <button type="button" className={`reply-alt${full ? ' open' : ''}`} aria-expanded={full} onClick={() => setFull((value) => !value)}>
            {alt}
          </button>
        </figcaption>
      )}
    </figure>
  );
}

type Phase = { state: 'idle' } | { state: 'loading' } | { state: 'ready'; url: string } | { state: 'failed'; message: string };

interface ImageProps {
  image: api.ImageRef;
  source: ImageSource | null;
  alt?: string | undefined;
}

function BlobImage({ outside, ...props }: ImageProps & { outside?: string | undefined }): ReactNode {
  const desktop = useDesktopsState((state) => state.activeId);
  const control = useClientState((state) => state.welcome?.permissions.control ?? false);
  const { image, source } = props;
  const scoped = source === null ? null : imageKey(source.session, source.agent, image.blob);
  const key = JSON.stringify([desktop, scoped, image.mime, image.bytes, outside]);
  if (outside !== undefined || image.blob.startsWith('x-') || image.blob.startsWith('show-x-')) {
    // Keep the loader (including its cache lookup) unmounted unless this occurrence was approved.
    return <OutsideImage key={`${key}:${control}`} {...props} cacheKey={key} outside={outside} control={control} />;
  }
  return <ImageThumbnail key={key} {...props} cacheKey={key} blob={image.blob} />;
}

function OutsideImage({ cacheKey, outside, control, ...props }: ImageProps & {
  cacheKey: string;
  outside: string | undefined;
  control: boolean;
}): ReactNode {
  const online = useOnline();
  const [shown, setShown] = useState(false);
  const { image, source } = props;
  const valid = outside !== undefined && outside !== '' && image.blob.length === 18 && /^x-[0-9a-f]{16}$/.test(image.blob);
  if (shown && valid && control) return <ImageThumbnail {...props} cacheKey={cacheKey} blob={`show-${image.blob}`} loadImmediately />;
  const blocked = !valid || source === null
    ? 'This image cannot be verified.'
    : !online
      ? 'Connect to the desktop to show this image.'
      : !control
        ? 'Showing this image requires Control permission.'
        : null;
  return (
    <div className="reply-img-warning">
      <strong>Image outside the project</strong>
      {outside && <code dir="auto">{outside}</code>}
      {blocked && <small>{blocked}</small>}
      <button type="button" className="button" disabled={blocked !== null} onClick={() => setShown(true)}>Show image</button>
    </div>
  );
}

function ImageThumbnail({ image, source, alt, cacheKey, blob, loadImmediately = autoLoads(image) }: ImageProps & {
  cacheKey: string;
  blob: string;
  loadImmediately?: boolean;
}): ReactNode {
  const client = useClient();
  const online = useOnline();
  const session = source?.session;
  const agent = source?.agent;
  const key = session === undefined ? null : cacheKey;
  const [phase, setPhase] = useState<Phase>(() => {
    const cached = key === null ? undefined : transcriptImages.peek(key);
    return cached === undefined ? { state: 'idle' } : { state: 'ready', url: cached };
  });
  const [wanted, setWanted] = useState(loadImmediately);
  /** Bumped by a tap to retry a failed load. */
  const [attempt, setAttempt] = useState(0);
  const [open, setOpen] = useState(false);

  useEffect(() => {
    if (key === null || session === undefined || !wanted) return;
    let alive = true;
    let retained = false;
    const hit = transcriptImages.peek(key);
    if (hit === undefined && !online) return;
    if (hit === undefined) setPhase({ state: 'loading' });
    transcriptImages
      .load(key, async () => {
        const file = await imageLoads.run(() => download(client, { op: 'blob', session, agent: agent ?? null, blob }));
        const raster = rasterBlob(file);
        if (raster === null) throw new Error('not a PNG, JPEG, GIF or WebP image');
        return raster;
      })
      .then(
        (url) => {
          if (!alive) return;
          transcriptImages.retain(key);
          retained = true;
          setPhase({ state: 'ready', url });
        },
        (error: unknown) => {
          if (alive) setPhase({ state: 'failed', message: error instanceof Error ? error.message : String(error) });
        },
      );
    return () => {
      alive = false;
      if (retained) transcriptImages.release(key);
    };
  }, [client, key, session, agent, blob, wanted, online, attempt]);

  const label = `${image.mime.replace('image/', '').toUpperCase()}${image.bytes > 0 ? ` · ${fileSize(image.bytes)}` : ''}`;
  const described = alt !== undefined && alt !== '' ? alt : `Image, ${label}`;
  if (phase.state === 'ready') {
    return (
      <>
        <button type="button" className="img-thumb" onClick={() => setOpen(true)} aria-label={alt !== undefined && alt !== '' ? `Open image: ${alt} (${label})` : `Open image (${label})`}>
          <img src={phase.url} alt={described} />
        </button>
        {open && (
          <div className="img-viewer" role="dialog" aria-modal="true" aria-label="Image" onClick={() => setOpen(false)}>
            <header>
              <span className="chip accent">{label}</span>
              <button type="button" className="icon-btn" onClick={() => setOpen(false)} aria-label="Close">
                ✕
              </button>
            </header>
            <img src={phase.url} alt={described} />
          </div>
        )}
      </>
    );
  }
  return (
    <button
      type="button"
      className={`img-thumb placeholder${phase.state === 'failed' ? ' failed' : ''}`}
      disabled={source === null || phase.state === 'loading' || !online}
      onClick={() => {
        setPhase({ state: 'idle' });
        setWanted(true);
        setAttempt((value) => value + 1);
      }}
      title={phase.state === 'failed' ? phase.message : undefined}
    >
      <span className="img-glyph">{phase.state === 'loading' ? <span className="busy" /> : '▣'}</span>
      <small>{label}</small>
      <small className="muted">
        {source === null
          ? 'Not available'
          : phase.state === 'loading'
            ? 'Loading…'
            : phase.state === 'failed'
              ? 'Failed · tap to retry'
              : !online
                ? 'Offline'
                : 'Tap to load'}
      </small>
    </button>
  );
}

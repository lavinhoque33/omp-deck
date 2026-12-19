/** Wire-trimmed output isn't a complete document, even after expanding the card. */
export function isTruncatedText(text: string): boolean {
  return /^(?:\[… (?:\d+ more characters; full text in .*|truncated)\]|\[output truncated[^\]]*\]|\[truncated[^\]]*\])\s*$/im.test(text);
}

/** Compound read selectors can be ordered `:raw:2-3` or `:2-3:raw`. */
export function splitReadPath(rawPath: string): { path: string; sel: string | null } {
  let path = rawPath;
  let sel: string | null = null;
  for (let count = 0; count < 2; count++) {
    const colon = path.lastIndexOf(':');
    if (colon <= 0) break;
    const suffix = path.slice(colon + 1);
    if (!/^(?:raw|conflicts|-?\d+(?:[-+]\d*)?(?:,-?\d+(?:[-+]\d*)?)*)$/i.test(suffix)) break;
    // A URL with only a port isn't a line selector.
    if (/^https?:\/\/[^/?#]+$/i.test(path) && /^\d+$/.test(suffix)) break;
    sel = sel === null ? suffix : `${suffix}:${sel}`;
    path = path.slice(0, colon);
  }
  return { path, sel };
}

/** Some prose-returning tools can also return machine text on success. */
export function isLiteralResult(text: string): boolean {
  const start = text.trimStart();
  if (isTruncatedText(text) || /^(?:diff --git |--- [^\n]*\n\+\+\+ |Traceback \(most recent call last\):|(?:Error|Exception): |kind: approve\b)/.test(start)) return true;
  if (start[0] !== '{' && start[0] !== '[') return false;
  try {
    JSON.parse(start);
    return true;
  } catch {
    return false;
  }
}

/** Wait/watch replies prefix the turn's Markdown with a literal session/status line. */
export function forwardedReply(text: string): { header: string; body: string } | null {
  let split = text.indexOf('\n\n');
  if (split < 0) return null;
  const title = text.slice(0, split);
  // Background notifications prepend a delivery title to the same status envelope returned by the tool.
  if (title.startsWith('Background wait: ') || title.startsWith('Watch: ')) {
    split = text.indexOf('\n\n', split + 2);
    if (split < 0) return null;
  }
  const body = text.slice(split + 2);
  // A forwarded question is a protocol block (and may contain verbatim approval commands).
  if (!body.trim() || /(?:^|\n)kind: (?:approve|ask|select|confirm|form|input|editor)\b/.test(text)) return null;
  // A combined fan-out report is split below, where each child's cut marker applies only to its reply.
  if (!title.startsWith('Fan-out ') && isLiteralResult(body)) return null;
  return { header: text.slice(0, split), body };
}

/** The gateway joins child results with a fixed identity/status row; only successful reply bodies are prose. */
export function fanOutReplies(text: string): { header: string; body: string; prose: boolean }[] {
  const boundary = /^(?:s-[a-f0-9]{8}|\(not opened\)) — [^\n]+ — (done|pending|failed|timeout|exited|blocked|interrupted) — [^\n]+$/gm;
  const headers = [...text.matchAll(boundary)];
  if (headers[0]?.index !== 0) return [];
  return headers.map((match, i) => {
    const body = text.slice(match.index + match[0].length + 1, headers[i + 1]?.index).replace(/\n{2}$/, '');
    return { header: match[0], body, prose: match[1] === 'done' && !isLiteralResult(body) };
  });
}

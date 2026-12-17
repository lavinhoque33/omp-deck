const MAX_PIXELS = 16 * 1024 * 1024;
export const MAX_DRAWING_BYTES = 128 * 1024;

/** Decode into markup for the drawing sanitizer, never into a DOM resource URL. */
export function svgDataSource(value: string): string | null {
  if (value.length > MAX_DRAWING_BYTES) return null;
  const match = /^data:image\/svg\+xml(?:;charset=utf-8|;utf8)?(;base64)?,([\s\S]+)$/i.exec(value.trim());
  if (!match) return null;
  try {
    const payload = decodeURIComponent(match[2]!);
    if (!match[1]) return payload;
    const binary = atob(payload);
    return new TextDecoder('utf-8', { fatal: true }).decode(Uint8Array.from(binary, char => char.charCodeAt(0)));
  } catch {
    return null;
  }
}

/** Only a bounded, recognized raster can acquire a browser image src. */
export function rasterDataUri(value: string): string | null {
  if (value.length > MAX_DRAWING_BYTES) return null;
  const match = /^data:(image\/(?:png|jpeg|gif|webp))(;base64)?,([\s\S]+)$/i.exec(value.trim());
  if (!match) return null;
  const mime = match[1]!.toLowerCase();
  let data: string, bytes: string;
  try {
    if (match[2]) {
      data = decodeURIComponent(match[3]!).replace(/[\t\n\f\r ]+/g, '');
      if (!/^[a-zA-Z0-9+/]+={0,2}$/.test(data)) return null;
      bytes = atob(data);
    } else {
      const payload = match[3]!;
      if (/%(?![a-f0-9]{2})|[^\x20-\x7e]/i.test(payload)) return null;
      bytes = payload.replace(/%([a-f0-9]{2})/gi, (_, hex) => String.fromCharCode(Number.parseInt(hex, 16)));
      data = btoa(bytes);
    }
  } catch {
    return null;
  }
  const size = dimensions(mime, bytes);
  if (!size || size[0] <= 0 || size[1] <= 0 || size[0] * size[1] > MAX_PIXELS) return null;
  return `data:${mime};base64,${data}`;
}

function dimensions(mime: string, bytes: string): [number, number] | null {
  const b = (i: number) => bytes.charCodeAt(i);
  const le = (i: number) => b(i) + 256 * b(i + 1);
  const be = (i: number) => b(i) * 256 + b(i + 1);
  const le24 = (i: number) => le(i) + 65536 * b(i + 2);
  if (mime === 'image/png' && bytes.length >= 24 && bytes.startsWith('\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR')) {
    return [be(16) * 65536 + be(18), be(20) * 65536 + be(22)];
  }
  if (mime === 'image/gif' && bytes.length >= 10 && /^GIF8[79]a/.test(bytes)) return [le(6), le(8)];
  if (mime === 'image/webp' && bytes.startsWith('RIFF') && bytes.startsWith('WEBP', 8)) {
    switch (bytes.slice(12, 16)) {
      case 'VP8X':
        if (bytes.length >= 30) return [le24(24) + 1, le24(27) + 1];
        break;
      case 'VP8L':
        if (bytes.length >= 25 && b(20) === 0x2f) return [(le(21) & 0x3fff) + 1, ((b(22) >> 6) | (le(23) << 2 & 0x3ffc)) + 1];
        break;
      case 'VP8 ':
        if (bytes.length >= 30 && bytes.startsWith('\x9d\x01\x2a', 23)) return [le(26) & 0x3fff, le(28) & 0x3fff];
        break;
    }
  }
  if (mime === 'image/jpeg' && bytes.startsWith('\xff\xd8')) {
    for (let i = 2; i + 3 < bytes.length;) {
      if (b(i++) !== 0xff) break;
      while (b(i) === 0xff) i++;
      const marker = b(i++);
      const length = be(i);
      if (marker === 0xda || marker === 0xd9 || length < 2 || i + length > bytes.length) break;
      if (length >= 8 && marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) {
        return [be(i + 5), be(i + 3)];
      }
      i += length;
    }
  }
  return null;
}

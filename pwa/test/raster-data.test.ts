import { expect, test } from 'bun:test';
import { MAX_DRAWING_BYTES, rasterDataUri, svgDataSource } from '../src/app/transcript/raster-data.ts';

const PNG = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jBuoAAAAASUVORK5CYII=';

test('raster data must name a supported raster and have a matching, bounded header', () => {
  const canonical = `data:image/png;base64,${PNG}`;
  expect(rasterDataUri(`DATA:IMAGE/PNG;BASE64,${PNG.slice(0, 40)}\n${PNG.slice(40)}`)).toBe(canonical);
  const percent = Array.from(atob(PNG), char => `%${char.charCodeAt(0).toString(16).padStart(2, '0')}`).join('');
  expect(rasterDataUri(`data:image/png,${percent}`)).toBe(canonical);
  const huge = atob(PNG);
  const hugeDimensions = `${huge.slice(0, 16)}\x00\x01\x00\x00\x00\x01\x00\x00${huge.slice(24)}`;
  for (const source of [
    `data:image/png;base64,${btoa(hugeDimensions)}`,
    `data:image/jpeg;base64,${PNG}`,
    `data:image/png;base64,${btoa('<svg><script>bad()</script></svg>')}`,
    `data:image/png;base64,${PNG}x`,
    `data:image/png;base64,${'A'.repeat(MAX_DRAWING_BYTES)}`,
    'file:///outside/image.png',
    'https://example.invalid/image.png',
  ]) expect(rasterDataUri(source)).toBeNull();
});

test('SVG data becomes UTF-8 markup, never a raster resource', () => {
  const source = '<svg><text>Δ 🌈</text></svg>';
  const percent = `data:image/svg+xml;charset=UTF-8,${encodeURIComponent(source)}`;
  const base64 = `data:image/svg+xml;base64,${Buffer.from(source).toString('base64')}`;
  expect(svgDataSource(percent)).toBe(source);
  expect(svgDataSource(base64)).toBe(source);
  expect(svgDataSource('data:image/svg+xml,%zz')).toBeNull();
  expect(svgDataSource('data:image/svg+xml;base64,/w==')).toBeNull();
  expect(rasterDataUri(base64)).toBeNull();
});

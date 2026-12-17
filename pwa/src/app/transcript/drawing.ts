// A drawing is a new, inert tree, not a document or a browsing context. Parse in a
// template (no resource loads), then copy only supported paint/layout primitives.
// Shadow DOM scopes IDs and CSS; it is NOT the sanitizer.
import { MAX_DRAWING_BYTES, rasterDataUri, svgDataSource } from './raster-data.ts';
import { replySlotPattern, type ReplySlots } from './reply-slots.ts';

const SVG = 'http://www.w3.org/2000/svg';
export const DRAWING_HTML_TAGS = new Set('div section main header footer article aside nav figure figcaption h1 h2 h3 h4 h5 h6 p span b i em strong a small mark s u sub sup code pre kbd samp br hr blockquote ol ul li dl dt dd table caption colgroup col thead tbody tfoot tr th td button label time address bdi bdo wbr img'.split(' '));
const svgTags = 'svg g defs title desc path line polyline polygon rect circle ellipse text tspan linearGradient radialGradient stop clipPath mask marker'.split(' ');
const svgAttrs = ('viewBox preserveAspectRatio x y x1 y1 x2 y2 cx cy fx fy r rx ry width height d points dx dy rotate transform pathLength ' +
  'fill fill-opacity fill-rule stroke stroke-width stroke-opacity stroke-linecap stroke-linejoin stroke-dasharray stroke-dashoffset stroke-miterlimit opacity color ' +
  'font-family font-size font-weight font-style text-anchor textLength lengthAdjust dominant-baseline alignment-baseline letter-spacing vector-effect paint-order ' +
  'offset stop-color stop-opacity gradientUnits gradientTransform spreadMethod markerWidth markerHeight markerUnits orient refX refY marker-start marker-mid marker-end ' +
  'clip-path clip-rule clipPathUnits mask maskUnits maskContentUnits').split(' ');
const unsupported = 'Unsupported or unsafe markup. Showing source.';
const limit = 'Drawing exceeds the preview limits. Showing source.';
const paint = ['fill', 'stroke', 'marker-start', 'marker-mid', 'marker-end', 'clip-path', 'mask'];

// Exclude resource-bearing CSS syntax (including escaped identifiers, imports,
// image-set strings and comments). Only same-drawing fragment paints can use url().
function checkValue(name: string, value: string): void {
  if (paint.includes(name) && /^url\(\s*["']?#[\w.-]+["']?\s*\)$/i.test(value.trim())) return;
  if (/[\\@]|\/\*/.test(value)) throw new Error(unsupported);
  for (const fn of value.matchAll(/([-\w]+)\s*\(/g)) {
    if (!/^(?:var|calc|min|max|clamp|rgba?|hsla?|oklch|oklab|color|color-mix|(?:linear|radial|conic)-gradient|repeat|minmax|fit-content|translate[xy]?|scale[xy]?|rotate|skew[xy]?|matrix)$/i.test(fn[1]!)) throw new Error(unsupported);
  }
}

function cleanStyle(style: CSSStyleDeclaration): void {
  for (const property of Array.from(style)) {
    const value = style.getPropertyValue(property);
    checkValue(property, value);
    if (!/^(?:--[\w-]+|(?:min-|max-)?(?:width|height)|box-sizing|display|position|inset|top|right|bottom|left|z-index|overflow|float|clear|color|opacity|background(?:-color|-image|-size|-position|-repeat)?|box-shadow|gap|row-gap|column-gap|order|aspect-ratio|white-space|line-height|letter-spacing|word-spacing|vertical-align|transform|transform-origin|object-fit|(?:padding|margin|border|flex|grid|align|justify|place|font|text|stroke|fill|stop)(?:-[a-z-]+)?)$/.test(property)
      || (property === 'position' && !['static', 'relative', 'absolute'].includes(value))) {
      style.removeProperty(property);
    }
  }
}

function styles(css: string): CSSStyleSheet {
  if (/[\\@]|\/\*/.test(css)) throw new Error(unsupported);
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(css);
  if (sheet.cssRules.length > 256) throw new Error(limit);
  for (const rule of sheet.cssRules) {
    if (!(rule instanceof CSSStyleRule) || rule.cssRules?.length || /:host|::|:has\(/i.test(rule.selectorText)) throw new Error(unsupported);
    cleanStyle(rule.style);
  }
  return sheet;
}

export interface Drawing {
  content: HTMLElement;
  sheets: CSSStyleSheet[];
  width: number | null;
  imageIndices: number[];
}

export function parseDrawing(source: string, svg: boolean, replySlots?: ReplySlots, budget = { nodes: 1000, sheets: 16 }): Drawing {
  if (source.length > MAX_DRAWING_BYTES || new TextEncoder().encode(source).length > MAX_DRAWING_BYTES) throw new Error(limit);
  const template = document.createElement('template');
  template.innerHTML = source;
  const content = document.createElement('div');
  const sheets: CSSStyleSheet[] = [];
  const imageIndices: number[] = [];
  const slotPattern = replySlots && source.includes(replySlots.prefix) ? replySlotPattern(replySlots) : null;
  function copy(node: Node, parent: Element, depth: number): void {
    if (--budget.nodes < 0 || depth > 32) throw new Error(limit);
    if (node.nodeType === Node.TEXT_NODE) {
      let text = node.textContent ?? '';
      if (slotPattern && replySlots && text.includes(replySlots.prefix)) {
        const literal = node.parentElement?.closest('pre,code,kbd,samp,svg');
        text = text.replace(slotPattern, (match, rawIndex) => {
          const index = Number(rawIndex);
          const image = replySlots.original.get(index);
          if (!image) return match;
          if (literal) return image.source;
          imageIndices.push(index);
          return image.alt || 'Image';
        });
      }
      parent.append(text);
      return;
    }
    if (!(node instanceof Element)) return;
    const tag = node.localName;
    if (tag === 'style') {
      if (--budget.sheets < 0) throw new Error(limit);
      sheets.push(styles(node.textContent ?? ''));
      return;
    }
    if (tag === 'title' && node.namespaceURI !== SVG) return;
    if (tag === 'meta' && !node.hasAttribute('http-equiv')) return;
    const vector = node.namespaceURI === SVG;
    if (!(vector ? svgTags.includes(tag) : DRAWING_HTML_TAGS.has(tag))) throw new Error(unsupported);
    const imageSource = tag === 'img' ? node.getAttribute('src') ?? '' : null;
    const embeddedSvg = imageSource === null ? null : svgDataSource(imageSource);
    const el = vector ? document.createElementNS(SVG, tag) : document.createElement(embeddedSvg === null ? tag : 'span');
    if (embeddedSvg !== null) {
      // SVG data images go through the same sanitizer; no resource URL is created.
      if (svg) throw new Error(unsupported);
      const nested = parseDrawing(embeddedSvg, true, undefined, budget);
      sheets.push(...nested.sheets);
      el.append(nested.content);
      el.setAttribute('role', 'img');
      el.setAttribute('aria-label', node.getAttribute('alt') ?? '');
      el.style.display = 'block';
      el.style.maxWidth = `${nested.width ?? 2048}px`;
    } else if (el instanceof HTMLImageElement) {
      const src = rasterDataUri(imageSource!);
      if (src === null) throw new Error(unsupported);
      el.alt = node.getAttribute('alt') ?? '';
      el.src = src;
      el.decoding = 'async';
      el.style.maxWidth = '100%';
      el.style.height = 'auto';
    }
    if (el instanceof HTMLButtonElement) el.disabled = true;
    for (const { name, value } of node.attributes) {
      if (name === 'style') {
        if (/[\\@]|\/\*/.test(value)) throw new Error(unsupported);
        const style = (node as HTMLElement | SVGElement).style;
        cleanStyle(style);
        el.style.cssText = style.cssText;
      } else if (name === 'class' || name === 'id' || name === 'aria-label' || name === 'role' || (!vector && (name === 'colspan' || name === 'rowspan'))) {
        el.setAttribute(name, value);
      } else if (vector && svgAttrs.includes(name)) {
        checkValue(name, value);
        el.setAttribute(name, value);
      } else if (/^(on|src|href|xlink:|background|action|formaction|poster)/i.test(name) && !(tag === 'a' && name === 'href') && !(tag === 'img' && name === 'src')) {
        throw new Error(unsupported);
      }
    }
    for (const child of node.childNodes) copy(child, el, depth + 1);
    parent.append(el);
  }
  for (const child of template.content.childNodes) copy(child, content, 0);
  let width: number | null = null;
  if (svg) {
    const root = content.firstElementChild;
    if (!(root instanceof SVGSVGElement) || content.childElementCount !== 1 || !/<\/svg\s*>\s*$/i.test(source.trim())) throw new Error('Incomplete SVG. Showing source.');
    const box = root.viewBox.baseVal;
    const w = parseFloat(root.getAttribute('width') ?? '') || box.width || 300;
    const h = parseFloat(root.getAttribute('height') ?? '') || box.height || 150;
    if (w <= 0 || h <= 0 || !Number.isFinite(w + h)) throw new Error(unsupported);
    if (!root.hasAttribute('viewBox')) root.setAttribute('viewBox', `0 0 ${w} ${h}`);
    width = Math.min(2048, w);
    root.style.width = '100%';
    root.style.height = 'auto';
    root.style.display = 'block';
  } else if (!content.childElementCount && !content.textContent?.trim()) {
    throw new Error('No visible content. Showing source.');
  }
  return { content, sheets, width, imageIndices };
}

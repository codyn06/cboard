/**
 * Graph-view look from the owner-approved board design ("03 / Knowledge graph", 2026-11-04):
 * pastel cards tinted by layer, a type glyph and small uppercase type label, the title below,
 * and labelled relationship arrows. Cytoscape cannot style two text sizes in one label, so each
 * card is drawn as an SVG image; the legend reuses the same glyphs.
 */
/** Light values; the live ones come from the CSS tokens (Cytoscape and SVG images cannot use var()). */
const LIGHT = {
  ink: "#202535",
  muted: "#5b6375",
  line: "#dfe3eb",
  bg: "#f5f6fa",
  surface: "#ffffff",
  accent: "#5046d8",
  tint: "#eeecff",
  green: "#176e54",
  greenBg: "#eaf6ef",
  amber: "#8a590b",
  amberBg: "#fff4d9",
  blue: "#28579d",
  blueBg: "#ebf3ff",
  red: "#aa3c50",
  edge: "#8a93a5",
};
const TOKEN: Record<keyof typeof LIGHT, string> = {
  ink: "--ink",
  muted: "--muted",
  line: "--line",
  bg: "--bg",
  surface: "--surface",
  accent: "--accent",
  tint: "--tint",
  green: "--green",
  greenBg: "--green-bg",
  amber: "--amber",
  amberBg: "--amber-bg",
  blue: "--blue",
  blueBg: "--blue-bg",
  red: "--red",
  edge: "--edge",
};
let cached: { theme: string | undefined; colors: typeof LIGHT } | null = null;
/** The token colours of the current theme, read once per theme change. */
function colors(): typeof LIGHT {
  if (typeof document === "undefined") return LIGHT;
  const theme = document.documentElement.dataset["theme"];
  if (cached && cached.theme === theme) return cached.colors;
  const style = getComputedStyle(document.documentElement);
  const read = (key: keyof typeof LIGHT) => style.getPropertyValue(TOKEN[key]).trim() || LIGHT[key];
  const fresh = Object.fromEntries(
    (Object.keys(LIGHT) as (keyof typeof LIGHT)[]).map((key) => [key, read(key)]),
  ) as typeof LIGHT;
  // Tokens not applied yet (empty reads): use the fallback without caching it for this theme.
  if (style.getPropertyValue(TOKEN.ink).trim()) cached = { theme, colors: fresh };
  return fresh;
}
export const PALETTE = new Proxy(LIGHT, {
  get: (_target, key: keyof typeof LIGHT) => colors()[key],
});

export interface Tone {
  fill: string;
  text: string;
}
const layerTones = (): Record<string, Tone> => ({
  research: { fill: PALETTE.amberBg, text: PALETTE.amber },
  planning: { fill: PALETTE.tint, text: PALETTE.accent },
  project_context: { fill: PALETTE.blueBg, text: PALETTE.blue },
  handoff: { fill: PALETTE.greenBg, text: PALETTE.green },
  whiteboard: { fill: PALETTE.bg, text: PALETTE.muted },
});
export function layerTone(layer: string): Tone {
  return layerTones()[layer] ?? { fill: PALETTE.bg, text: PALETTE.muted };
}
export function typeTone(type: string, layer: string): Tone {
  return type === "acceptance_criterion"
    ? { fill: PALETTE.greenBg, text: PALETTE.green }
    : layerTone(layer);
}
export const layerName = (layer: string) =>
  layer
    .split("_")
    .map((w, i) => (i === 0 ? (w[0]?.toUpperCase() ?? "") + w.slice(1) : w))
    .join(" ");
export const typeName = (type: string) => layerName(type);

type Glyph = "dot" | "ring" | "diamond" | "square" | "check" | "triangle" | "bar" | "doc";
const GLYPHS: Record<string, Glyph> = {
  question: "dot",
  source: "doc",
  excerpt: "bar",
  claim: "ring",
  hypothesis: "triangle",
  idea: "dot",
  requirement: "square",
  acceptance_criterion: "check",
  decision: "diamond",
  plan: "bar",
  milestone: "diamond",
  task: "check",
  risk: "triangle",
  open_issue: "ring",
  status_update: "bar",
  handoff_note: "doc",
  board_interpretation: "square",
  repository: "doc",
  module: "square",
  file: "doc",
  symbol: "bar",
  dependency: "ring",
  config: "square",
};
export const glyphOf = (type: string): Glyph => GLYPHS[type] ?? "dot";

/** The glyph drawn in a 10×10 box at (x, y). */
function glyphSvg(glyph: Glyph, x: number, y: number, color: string): string {
  const s = `stroke="${color}" stroke-width="1.3" fill="none"`;
  switch (glyph) {
    case "dot":
      return `<circle cx="${String(x + 5)}" cy="${String(y + 5)}" r="3.2" fill="${color}"/>`;
    case "ring":
      return `<circle cx="${String(x + 5)}" cy="${String(y + 5)}" r="3.6" ${s}/>`;
    case "diamond":
      return `<path d="M${String(x + 5)} ${String(y)}L${String(x + 10)} ${String(y + 5)}L${String(x + 5)} ${String(y + 10)}L${String(x)} ${String(y + 5)}Z" ${s}/>`;
    case "square":
      return `<rect x="${String(x + 1)}" y="${String(y + 1)}" width="8" height="8" rx="1" ${s}/>`;
    case "check":
      return `<path d="M${String(x)} ${String(y + 5)}L${String(x + 3.5)} ${String(y + 8.5)}L${String(x + 10)} ${String(y + 1.5)}" ${s}/>`;
    case "triangle":
      return `<path d="M${String(x + 5)} ${String(y + 0.5)}L${String(x + 10)} ${String(y + 9.5)}L${String(x)} ${String(y + 9.5)}Z" ${s}/>`;
    case "bar":
      return `<path d="M${String(x)} ${String(y + 2)}H${String(x + 10)}M${String(x)} ${String(y + 5)}H${String(x + 10)}M${String(x)} ${String(y + 8)}H${String(x + 6)}" ${s}/>`;
    case "doc":
      return `<path d="M${String(x + 1.5)} ${String(y)}H${String(x + 6.5)}L${String(x + 9)} ${String(y + 2.5)}V${String(y + 10)}H${String(x + 1.5)}Z" ${s}/>`;
  }
}

const escape = (text: string) =>
  text.replace(
    /[&<>"']/g,
    (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c] ?? c,
  );

/** Word-wraps to at most `lines` lines of about `width` characters, ending with an ellipsis. */
export function wrap(text: string, width: number, lines: number): string[] {
  const fit = (w: string) => (w.length > width ? w.slice(0, width - 1) + "…" : w);
  const out: string[] = [];
  let current = "";
  for (const word of text.split(/\s+/).filter(Boolean)) {
    if (current && `${current} ${word}`.length > width) {
      out.push(current);
      current = fit(word);
    } else current = current ? `${current} ${word}` : fit(word);
  }
  if (current) out.push(current);
  if (out.length <= lines) return out;
  const kept = out.slice(0, lines);
  const last = kept[lines - 1] ?? "";
  kept[lines - 1] = (last.length >= width ? last.slice(0, width - 1) : last) + "…";
  return kept;
}

export const CARD = { width: 210, height: 84 } as const;
const FONT = "system-ui, -apple-system, Segoe UI, Roboto, sans-serif";

/** A card image (data URI) for one node; decisions get the accent border as in the design. */
export function cardImage(node: { type: string; layer: string; title: string }): string {
  const tone = typeTone(node.type, node.layer);
  const border = node.type === "decision" ? PALETTE.accent : PALETTE.line;
  const lines = wrap(node.title, 27, 2);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${String(CARD.width)}" height="${String(CARD.height)}" viewBox="0 0 ${String(CARD.width)} ${String(CARD.height)}">
<rect x="0.75" y="0.75" width="${String(CARD.width - 1.5)}" height="${String(CARD.height - 1.5)}" rx="9" fill="${tone.fill}" stroke="${border}" stroke-width="${node.type === "decision" ? "1.5" : "1"}"/>
${glyphSvg(glyphOf(node.type), 14, 13, tone.text)}
<text x="30" y="22" font-family="${FONT}" font-size="9" letter-spacing="0.4" fill="${tone.text}">${escape(node.type.replaceAll("_", " ").toUpperCase())}</text>
${lines.map((l, i) => `<text x="14" y="${String(47 + i * 18)}" font-family="${FONT}" font-size="13" fill="${PALETTE.ink}">${escape(l)}</text>`).join("")}
</svg>`;
  return "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
}

/** A 14×14 legend icon (data URI) with the same glyph and colour as the cards. */
export function glyphImage(type: string, layer: string): string {
  const tone = typeTone(type, layer);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 14 14">${glyphSvg(glyphOf(type), 2, 2, tone.text)}</svg>`;
  return "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
}

/**
 * The zoomed-out form of a node: a circle in the layer colour with the type glyph (level of
 * detail; cards are unreadable below about half size).
 */
export function dotImage(type: string, layer: string): string {
  const tone = typeTone(type, layer);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="28" height="28" viewBox="0 0 28 28"><circle cx="14" cy="14" r="12.5" fill="${tone.fill}" stroke="${tone.text}" stroke-width="1.5"/>${glyphSvg(glyphOf(type), 9, 9, tone.text)}</svg>`;
  return "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
}

/**
 * Relationship colours. Most links are neutral grey so the cards carry the colour; only links
 * that change meaning stand out: tests green, contradicts red (and dashed), supersedes amber.
 */
export function edgeColor(type: string): string {
  return type === "tests"
    ? PALETTE.green
    : type === "contradicts"
      ? PALETTE.red
      : type === "supersedes"
        ? PALETTE.amber
        : PALETTE.edge;
}

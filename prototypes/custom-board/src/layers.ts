import type { BoardCamera } from "./camera.js";
import type { CardView } from "./cardview.js";
import type { Rect } from "./grid.js";
import type { InkLayer } from "./ink-layer.js";
import type { Scene, SceneNode } from "./scene.js";

const SVG = "http://www.w3.org/2000/svg";
/** Board-space margin kept materialized around the viewport so panning does not pop. */
const MARGIN = 96;

interface Live {
  dom: HTMLElement | null;
  svg: SVGElement | null;
  rev: number;
  cardEpoch: number;
  inkVersion: number;
}

export interface NodeLayerParts {
  scene: Scene;
  camera: BoardCamera;
  ink: InkLayer;
  cards: CardView;
  selection: () => ReadonlySet<string>;
  /** Layer 2: SVG frame outlines and connectors. */
  base: SVGSVGElement;
  /** Layer 3: DOM cards, text and frame labels. */
  dom: HTMLElement;
  /** Layer 4: SVG selection controls. */
  overlay: SVGSVGElement;
  surface: HTMLElement;
}

const svgEl = <K extends keyof SVGElementTagNameMap>(tag: K): SVGElementTagNameMap[K] =>
  document.createElementNS(SVG, tag);

/**
 * Layers 2-4. Fixed order, bottom to top: Canvas 2D ink (InkLayer), SVG frames and
 * connectors, DOM cards and text, SVG selection, then the live overlay canvas. Interleaving
 * across layers (a card under an ink stroke, ink over a card) is not supported: this is a
 * documented limitation of the hybrid approach.
 *
 * All three share the camera matrix: SVG groups and the DOM world take the same transform,
 * and only nodes near the viewport (found through the scene's grid) exist as elements.
 */
export class NodeLayers {
  private readonly live = new Map<string, Live>();
  private readonly baseG = svgEl("g");
  private readonly selG = svgEl("g");
  private current: string | null = null;
  private focused: string | null = null;
  private editing: string | null = null;
  private marquee: Rect | null = null;

  constructor(private readonly p: NodeLayerParts) {
    p.base.append(this.baseG);
    p.overlay.append(this.selG);
    p.dom.addEventListener("focusin", (e) => {
      const id = this.idOf(e.target);
      if (id) {
        this.current = id;
        this.focused = id;
        this.refreshTabindex();
      }
    });
    p.dom.addEventListener("focusout", () => {
      this.focused = null;
    });
  }

  setMarquee(rect: Rect | null): void {
    this.marquee = rect;
  }

  setEditing(id: string | null): void {
    this.editing = id;
  }

  /** Node id of the focused element, if focus is inside the DOM layer. */
  focusedId(): string | null {
    return this.focused ?? this.idOf(document.activeElement);
  }

  currentId(): string | null {
    return this.current;
  }

  elementOf(id: string): HTMLElement | null {
    return this.live.get(id)?.dom ?? null;
  }

  visibleCount(): number {
    return this.live.size;
  }

  private idOf(target: EventTarget | null): string | null {
    if (!(target instanceof Element)) return null;
    const el = target.closest<HTMLElement>("[data-node-id]");
    return el && this.p.dom.contains(el) ? (el.dataset["nodeId"] ?? null) : null;
  }

  /** Brings a node into the DOM and focuses it, panning the camera if it is off screen. */
  focusNode(id: string, reveal = true): void {
    const box = this.p.scene.rect(id);
    if (!box) return;
    const cam = this.p.camera;
    const w = this.p.surface.clientWidth / cam.zoom;
    const h = this.p.surface.clientHeight / cam.zoom;
    const c = cam.get();
    const inside =
      box.x >= c.x && box.y >= c.y && box.x + box.w <= c.x + w && box.y + box.h <= c.y + h;
    if (reveal && !inside)
      cam.set({ x: box.x + box.w / 2 - w / 2, y: box.y + box.h / 2 - h / 2, zoom: c.zoom });
    this.focused = id;
    this.current = id;
    this.update();
    this.live.get(id)?.dom?.focus({ preventScroll: true });
  }

  update(): void {
    const { scene, camera, surface } = this.p;
    const m = camera.matrix();
    const transform = `matrix(${m.join(",")})`;
    this.baseG.setAttribute("transform", transform);
    this.selG.setAttribute("transform", transform);
    this.p.dom.style.transform = transform;

    const z = camera.zoom;
    const c = camera.get();
    const view: Rect = {
      x: c.x - MARGIN,
      y: c.y - MARGIN,
      w: surface.clientWidth / z + 2 * MARGIN,
      h: surface.clientHeight / z + 2 * MARGIN,
    };
    const wanted = scene.query(view);
    for (const id of [this.focused, this.editing]) if (id && scene.get(id)) wanted.add(id);

    for (const [id, l] of this.live) {
      if (wanted.has(id)) continue;
      l.dom?.remove();
      l.svg?.remove();
      this.live.delete(id);
    }
    for (const id of wanted) {
      const node = scene.get(id);
      if (!node) continue;
      let l = this.live.get(id);
      if (!l) {
        l = { dom: null, svg: null, rev: -1, cardEpoch: -1, inkVersion: -1 };
        this.live.set(id, l);
        this.create(node, l);
      }
      this.sync(node, l);
    }
    this.ensureCurrent();
    this.drawSelection();
  }

  private create(node: SceneNode, l: Live): void {
    const { dom } = this.p;
    if (node.kind === "connector") {
      l.svg = svgEl("line");
      l.svg.classList.add("connector");
      l.svg.setAttribute("vector-effect", "non-scaling-stroke");
      this.baseG.append(l.svg);
      return;
    }
    if (node.kind === "frame") {
      l.svg = svgEl("rect");
      l.svg.classList.add("frame-outline");
      this.baseG.append(l.svg);
    }
    const el = document.createElement(node.kind === "card" ? "button" : "div");
    el.className = node.kind;
    el.dataset["nodeId"] = node.id;
    el.tabIndex = -1;
    if (node.kind === "card") (el as HTMLButtonElement).type = "button";
    el.setAttribute("role", node.kind === "card" ? "button" : "group");
    // Declared reading order for assistive tech, independent of DOM insertion order.
    el.setAttribute("aria-setsize", String(this.p.scene.count));
    el.setAttribute("aria-posinset", String(this.p.scene.orderOf(node.id) + 1));
    l.dom = el;
    dom.append(el);
  }

  private sync(node: SceneNode, l: Live): void {
    const { scene, cards, ink } = this.p;
    const rev = scene.revOf(node.id);
    const cardEpoch = node.kind === "card" ? cards.epoch : l.cardEpoch;
    const inkVersion = node.kind === "frame" ? ink.version : l.inkVersion;
    if (l.rev === rev && l.cardEpoch === cardEpoch && l.inkVersion === inkVersion) return;
    l.rev = rev;
    l.cardEpoch = cardEpoch;
    l.inkVersion = inkVersion;
    const state = `${node.locked ? ", locked" : ""}${this.p.selection().has(node.id) ? ", selected" : ""}`;

    if (node.kind === "connector") {
      const line = scene.line(node.id);
      if (line && l.svg) {
        l.svg.setAttribute("x1", String(line.ax));
        l.svg.setAttribute("y1", String(line.ay));
        l.svg.setAttribute("x2", String(line.bx));
        l.svg.setAttribute("y2", String(line.by));
      }
      return;
    }
    const el = l.dom;
    if (!el) return;
    const { x, y, w, h } = node.box;
    el.style.left = `${String(x)}px`;
    el.style.top = `${String(y)}px`;
    el.style.width = `${String(w)}px`;
    el.style.height = `${String(h)}px`;
    el.setAttribute("aria-posinset", String(scene.orderOf(node.id) + 1));
    el.dataset["locked"] = String(node.locked);
    if (node.kind === "frame") {
      const n = ink.countIn(node.box);
      el.replaceChildren();
      const name = document.createElement("span");
      name.className = "frame-name";
      name.textContent = node.name;
      const count = document.createElement("span");
      count.className = "ink-count";
      count.dataset["inkCount"] = String(n);
      count.textContent = `${String(n)} ink`;
      el.append(name, count);
      el.setAttribute(
        "aria-label",
        `Frame ${node.name}, ${String(n)} ink ${n === 1 ? "stroke" : "strokes"}${state}`,
      );
      l.svg?.setAttribute("x", String(x));
      l.svg?.setAttribute("y", String(y));
      l.svg?.setAttribute("width", String(w));
      l.svg?.setAttribute("height", String(h));
      l.svg?.setAttribute("vector-effect", "non-scaling-stroke");
    } else if (node.kind === "card") {
      const d = cards.display(node.id);
      el.replaceChildren();
      const title = document.createElement("span");
      title.className = "card-title";
      title.textContent = d.title;
      const rev = document.createElement("span");
      rev.className = "card-rev";
      if (d.revision !== null) rev.textContent = `r${String(d.revision)}`;
      const mode = document.createElement("span");
      mode.className = "card-mode";
      mode.textContent = d.mode === "pinned" ? "pinned" : "following";
      el.append(title, rev, mode);
      el.setAttribute(
        "aria-label",
        `Card: ${d.title}${d.revision === null ? "" : `, revision ${String(d.revision)}`}, ${d.mode === "pinned" ? "pinned" : "following"}${state}`,
      );
    } else {
      el.textContent = node.text;
      el.setAttribute("aria-label", `Text: ${node.text}${state}`);
    }
  }

  /** Selection state shows in labels and in layer 4; refresh labels of selected nodes. */
  refreshLabels(): void {
    for (const l of this.live.values()) l.rev = -1;
  }

  private ensureCurrent(): void {
    if (this.current && this.live.get(this.current)?.dom) {
      this.refreshTabindex();
      return;
    }
    let best: string | null = null;
    let bestIndex = Infinity;
    for (const [id, l] of this.live) {
      if (!l.dom) continue;
      const i = this.p.scene.orderOf(id);
      if (i < bestIndex) {
        bestIndex = i;
        best = id;
      }
    }
    this.current = best;
    this.refreshTabindex();
  }

  /** Roving tabindex: one stop in the Tab order for the whole DOM layer. */
  private refreshTabindex(): void {
    for (const [id, l] of this.live) {
      if (l.dom) l.dom.tabIndex = id === this.current ? 0 : -1;
    }
  }

  private drawSelection(): void {
    this.selG.replaceChildren();
    const sel = this.p.selection();
    const add = (r: Rect, cls: string) => {
      const e = svgEl("rect");
      e.setAttribute("x", String(r.x));
      e.setAttribute("y", String(r.y));
      e.setAttribute("width", String(r.w));
      e.setAttribute("height", String(r.h));
      e.setAttribute("vector-effect", "non-scaling-stroke");
      e.classList.add(cls);
      this.selG.append(e);
    };
    for (const id of sel) {
      const r = this.p.scene.rect(id) ?? this.p.ink.bounds(id);
      if (!r) continue;
      const locked = this.p.scene.get(id)?.locked ?? true;
      add({ x: r.x - 3, y: r.y - 3, w: r.w + 6, h: r.h + 6 }, locked ? "sel-locked" : "sel");
    }
    if (this.marquee) add(this.marquee, "marquee");
  }

  /** Reads what a card shows back out of the rendered DOM, never from the model. */
  cardOutput(cardId: string): { title: string; revision: number | null } | null {
    const el = this.live.get(cardId)?.dom;
    if (!el) return null;
    const title = el.querySelector(".card-title")?.textContent ?? "";
    const rev = /^r(\d+)$/.exec(el.querySelector(".card-rev")?.textContent ?? "");
    return { title, revision: rev?.[1] === undefined ? null : Number(rev[1]) };
  }
}

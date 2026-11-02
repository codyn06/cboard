import {
  FAST_TEST_LIMITS,
  FaultyChunkStore,
  InkSession,
  PenTestLog,
  SaveStatusView,
  StubResolver,
  checkCardRef,
  detectCapabilities,
  installTestHook,
  journalDevConfig,
  journalDevWiring,
  mountPenTestPanel,
  prototypeFlags,
  type AppTestHooks,
  type InkPrototypeHook,
  type InkSessionOptions,
} from "@cboard/ink-core";
import { BoardCamera } from "./camera.js";
import { CardView } from "./cardview.js";
import { BoardController } from "./controller.js";
import { installBoardTestHook } from "./dev-hook.js";
import { TextEditor } from "./editor.js";
import { Gestures } from "./gestures.js";
import { InkLayer } from "./ink-layer.js";
import { NodeLayers } from "./layers.js";
import { Scene } from "./scene.js";
import { seedObjects } from "./seed.js";
import { UndoStack } from "./undo.js";
import "./styles.css";

const SVG = "http://www.w3.org/2000/svg";

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className: string,
  parent?: HTMLElement,
): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  e.className = className;
  parent?.append(e);
  return e;
}

function svg(className: string, parent: HTMLElement): SVGSVGElement {
  const e = document.createElementNS(SVG, "svg");
  e.setAttribute("class", className);
  parent.append(e);
  return e;
}

function start(): void {
  const root = document.getElementById("app");
  if (!root) throw new Error("#app missing");
  const flags = prototypeFlags(import.meta.env.DEV);

  // Fixed layer order, bottom to top: ink canvas, SVG frames/connectors, DOM cards/text,
  // SVG selection, live-ink overlay canvas.
  const surface = el("div", "board", root);
  surface.dataset["inkSurface"] = "";
  const inkCanvas = el("canvas", "layer ink", surface);
  const baseSvg = svg("layer base", surface);
  const domClip = el("div", "layer dom", surface);
  const world = el("div", "world", domClip);
  world.setAttribute("aria-label", "Board objects");
  const selSvg = svg("layer selection", surface);
  const overlay = el("canvas", "layer overlay", surface);
  const controls = el("div", "controls", root);
  controls.dataset["inkIgnore"] = "";
  const toolbar = el("div", "toolbar", controls);
  toolbar.setAttribute("role", "toolbar");
  toolbar.setAttribute("aria-label", "Board tools");
  const message = el("div", "message", controls);
  message.setAttribute("aria-live", "polite");
  message.dataset["testid"] = "board-message";
  const hint = el("div", "hint", controls);

  let session: InkSession | null = null;
  const camera = new BoardCamera(() => session?.controller.inking ?? false);
  const scene = new Scene();
  const resolver = new StubResolver();
  const cards = new CardView(scene, resolver);
  const ink = new InkLayer(inkCanvas, camera);
  const undo = new UndoStack();
  const board = new BoardController(scene, ink, undo, (m) => {
    message.textContent = m;
  });
  const layers = new NodeLayers({
    scene,
    camera,
    ink,
    cards,
    selection: () => board.selection,
    base: baseSvg,
    dom: world,
    overlay: selSvg,
    surface,
  });

  let queued = false;
  const render = (): void => {
    ink.draw();
    layers.update();
  };
  const invalidate = (): void => {
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      render();
    });
  };
  camera.onChange(invalidate);
  scene.onChange(invalidate);
  ink.onChange(invalidate);
  cards.onChange(invalidate);
  board.onChange(() => {
    layers.refreshLabels();
    invalidate();
  });
  new ResizeObserver(invalidate).observe(surface);

  const editor = new TextEditor(
    surface,
    camera,
    board,
    () => {
      layers.setEditing(null);
      invalidate();
    },
    (id) => {
      layers.setEditing(id);
    },
  );

  const toCanvas = (clientX: number, clientY: number) => {
    const r = surface.getBoundingClientRect();
    return camera.toBoard(clientX - r.left, clientY - r.top);
  };

  const gestures = new Gestures({
    surface,
    camera,
    scene,
    ink,
    board,
    layers,
    mode: () => session?.controller.mode ?? "draw",
    edit: (id) => editor.open(id),
    undo: () => {
      doUndo();
    },
  });

  const penLog =
    flags.pentest || flags.test
      ? new PenTestLog("custom-board", detectCapabilities(), () => active().recorder.flushes)
      : null;
  const active = (): InkSession => {
    if (!session) throw new Error("session not started");
    return session;
  };
  const saveView = new SaveStatusView(controls, {
    retry: () => {
      active().recorder.retry();
    },
    exportUnsaved: () => active().recorder.unsaved(),
  });
  controls.prepend(saveView.element);

  const faulty: { current: FaultyChunkStore | null } = { current: null };
  const sessionOptions: Omit<InkSessionOptions, "store" | "captured"> = {
    surface,
    overlayCanvas: overlay,
    adapter: ink,
    toCanvas,
    toScreen: (x, y) => camera.toScreen(x, y),
    handover: (pointers) => {
      gestures.startPinch(pointers);
    },
    ...(flags.fast ? { limits: FAST_TEST_LIMITS } : {}),
    onStatus: (s) => {
      saveView.update(s);
    },
    ...(penLog
      ? {
          onStroke: (s) => {
            penLog.stroke(s);
          },
          onInput: (t) => {
            penLog.input(t);
          },
        }
      : {}),
  };
  // Dev builds with ?journal=1 write through the durable ink journal (see journal-dev.ts).
  const journalConfig = journalDevConfig(import.meta.env.DEV);
  const created = journalConfig
    ? (() => {
        const wiring = journalDevWiring(journalConfig);
        return InkSession.withJournal(sessionOptions, wiring.open, wiring.onJournal);
      })()
    : InkSession.withIdb(sessionOptions, (inner) => {
        if (!import.meta.env.DEV || !flags.test) return inner;
        faulty.current = new FaultyChunkStore(inner);
        return faulty.current;
      });
  session = created.session;
  const { store } = created;

  const doUndo = (): void => {
    const label = undo.undo();
    board.announce(label === null ? "Nothing to undo" : `Undid ${label}`);
  };

  // Cleanup steps join the one chronological stack (they still run through ink-core's
  // CleanupSession; undoing one only changes which layer is shown, never stored chunks).
  const base = session.hook();
  const pushCleanup = (): void => {
    undo.push({
      label: "cleanup",
      undo: () => {
        const undone = active().cleanup.undo();
        active().render(undone === null ? null : new Set([undone]));
      },
    });
  };
  const hook: InkPrototypeHook = Object.assign(Object.create(base) as InkPrototypeHook, {
    applyCleanup: async (id: string) => {
      await base.applyCleanup(id);
      pushCleanup();
    },
    showOriginal: async (id: string) => {
      const wasFitted = active().cleanup.of(id).active === "fitted";
      await base.showOriginal(id);
      if (wasFitted) pushCleanup();
    },
    undo: () => {
      doUndo();
      return Promise.resolve();
    },
    setMode: (mode: Parameters<InkPrototypeHook["setMode"]>[0]) => {
      base.setMode(mode);
      syncModeButtons();
    },
  });
  // Exposed at once: capture works (over a pending buffer) even while storage is blocked.
  if (import.meta.env.DEV) window.__ink = hook;

  // Toolbar.
  const modeButtons = new Map<string, HTMLButtonElement>();
  const button = (label: string, action: () => void): HTMLButtonElement => {
    const b = el("button", "tool", toolbar);
    b.type = "button";
    b.textContent = label;
    b.addEventListener("click", action);
    return b;
  };
  const syncModeButtons = (): void => {
    for (const [mode, b] of modeButtons)
      b.setAttribute("aria-pressed", String(hook.mode() === mode));
  };
  for (const [mode, label] of [
    ["draw", "Draw"],
    ["navigate", "Navigate"],
  ] as const) {
    modeButtons.set(
      mode,
      button(label, () => {
        hook.setMode(mode);
      }),
    );
  }
  syncModeButtons();
  button("Add text", () => {
    const r = surface.getBoundingClientRect();
    const at = camera.toBoard(r.width / 2 - 50, r.height / 2);
    const id = board.addText("Text", at);
    layers.update();
    board.select([id]);
    editor.open(id);
  });
  button("Connect cards", () => {
    const cardsSelected = [...board.selection].filter((id) => scene.get(id)?.kind === "card");
    const [a, b] = cardsSelected;
    if (cardsSelected.length !== 2 || a === undefined || b === undefined) {
      board.announce("Select exactly two cards to connect");
      return;
    }
    board.connect(a, b);
  });
  button("Lock", () => {
    const n = board.setLocked(board.selection, true);
    board.announce(n > 0 ? `Locked ${String(n)}` : "Nothing to lock (ink is always locked)");
  });
  button("Unlock", () => {
    const n = board.setLocked(board.selection, false);
    board.announce(n > 0 ? `Unlocked ${String(n)}` : "Nothing to unlock");
  });
  button("Undo", doUndo);

  const caps = hook.capabilities;
  hint.textContent =
    `coalesced: ${caps.coalesced ? "supported" : "fallback"} · predicted: ${caps.predicted ? "supported" : "fallback"}. ` +
    "Navigate mode: drag to move or pan, shift+drag to select, wheel to zoom. Tab walks objects, arrows move the selection.";
  if (flags.pentest && penLog) mountPenTestPanel(document.body, penLog);

  if (import.meta.env.DEV && flags.test && faulty.current && penLog) {
    const app: AppTestHooks = {
      seedObjects: (workload) => {
        seedObjects(scene, resolver, workload);
        return Promise.resolve();
      },
      objectCount: () => scene.count,
      camera: () => camera.get(),
      setCamera: (c) => {
        camera.set(c);
      },
      addCard: (ref, at) => {
        checkCardRef(ref);
        resolver.resolve(ref);
        return board.addCard(ref, at);
      },
      cardDisplay: (id) => {
        render();
        return layers.cardOutput(id);
      },
      cardRecord: (id) => scene.record(id),
    };
    installTestHook({
      faulty: faulty.current,
      store,
      refresh: () => active().fullRefresh(),
      penLog,
      resolver,
      app,
    });
    installBoardTestHook({ scene, camera, board, ink, layers, editor, surface, render });
  }

  active()
    .start(store)
    .catch((error: unknown) => {
      console.error(error);
      message.textContent = `start failed: ${error instanceof Error ? error.message : String(error)}`;
    });
  invalidate();
}

start();

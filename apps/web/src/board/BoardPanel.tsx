import { useEffect, useRef, useState } from "react";
import { createBoard, type Identity } from "../lib/envelopes.js";
import { CSRF_HEADER, type ApiClient } from "../lib/http.js";
import { BoardInk, type BoardInkStatus } from "./board-ink.js";

const WIDTH = 760;
const HEIGHT = 280;

/** Finds the workspace board, creating the first one through CreateBoard (one board per workspace for now). */
async function ensureBoard(api: ApiClient, who: Identity): Promise<string> {
  const existing = await api.list<unknown>(who.workspaceId, "boards");
  const first = existing[0];
  if (first) return first.id;
  const created = createBoard(who, "Research board");
  // A fixed key per principal and workspace: two tabs racing here replay one receipt.
  const keyed = {
    ...created.envelope,
    idempotency_key: `web-board-${who.workspaceId}-${who.principalId}`,
  };
  const result = await api.submit(keyed);
  if (result.kind === "receipt" && result.receipt.outcome === "ACCEPTED") return created.boardId;
  const again = await api.list<unknown>(who.workspaceId, "boards");
  const found = again[0];
  if (found) return found.id;
  throw new Error("could not create a board");
}

/** Pen-first board ink that persists in IndexedDB and syncs over HTTP. */
export function BoardPanel(props: { api: ApiClient; who: Identity }) {
  const { api, who } = props;
  const [boardId, setBoardId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<BoardInkStatus | null>(null);
  const surface = useRef<HTMLDivElement | null>(null);
  const canvas = useRef<HTMLCanvasElement | null>(null);
  const ink = useRef<BoardInk | null>(null);

  useEffect(() => {
    const alive = { current: true };
    setBoardId(null);
    ensureBoard(api, who).then(
      (id) => {
        if (alive.current) setBoardId(id);
      },
      (e: unknown) => {
        if (alive.current) setError(e instanceof Error ? e.message : String(e));
      },
    );
    return () => {
      alive.current = false;
    };
  }, [api, who]);

  useEffect(() => {
    const csrf = api.csrf;
    if (boardId === null || !surface.current || !canvas.current || csrf === null) return;
    const board = new BoardInk(
      surface.current,
      canvas.current,
      {
        dbName: `cboard-ink-${who.principalId}-${who.workspaceId}-${boardId}`,
        baseUrl: "",
        workspaceId: who.workspaceId,
        boardId,
        principalId: who.principalId,
        csrf: { header: CSRF_HEADER, token: csrf },
      },
      setStatus,
    );
    ink.current = board;
    const dispose = board.start();
    return () => {
      ink.current = null;
      dispose();
    };
  }, [api, who, boardId]);

  if (error)
    return (
      <section aria-label="Board">
        <p className="problem">{error}</p>
      </section>
    );
  return (
    <section aria-label="Board">
      <h2>Board ink</h2>
      <p>
        Draw with a pen, finger or mouse. Strokes are saved on this device first, then sent to the
        server; original points are never rewritten.
      </p>
      <div
        ref={surface}
        data-ink-surface=""
        data-testid="ink-surface"
        className="ink-surface"
        style={{ width: WIDTH, height: HEIGHT }}
      >
        <canvas ref={canvas} width={WIDTH} height={HEIGHT} data-testid="ink-canvas" />
      </div>
      <p role="status" data-testid="ink-status" data-store={status?.store ?? "opening"}>
        Store {status?.store ?? "opening"}; {status?.local ?? 0} stroke(s) on this device,{" "}
        <span data-testid="ink-synced">{status?.synced ?? 0}</span> synced to the server,{" "}
        <span data-testid="ink-pending">{status?.pending ?? 0}</span> pending,{" "}
        {status?.quarantined ?? 0} quarantined.{" "}
        {status?.save && status.save.state !== "saved" ? `Local save ${status.save.state}. ` : ""}
        {status?.lastError ? `Error: ${status.lastError}` : ""}
      </p>
      <button
        type="button"
        onClick={() => {
          void ink.current?.syncNow();
        }}
      >
        Sync now
      </button>
    </section>
  );
}

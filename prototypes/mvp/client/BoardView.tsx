import { CaptureUpdateAction, Excalidraw, reconcileElements } from "@excalidraw/excalidraw";
import "@excalidraw/excalidraw/index.css";
import type { Collaborator, ExcalidrawImperativeAPI, SocketId } from "@excalidraw/excalidraw/types";
import { useCallback, useEffect, useRef, useState } from "react";
import type {
  ClientMessage,
  DerivedFrom,
  ElementMeta,
  ExcalidrawElement,
  PresenceUser,
  ServerMessage,
} from "../shared/types";

window.EXCALIDRAW_ASSET_PATH = "/";

export interface AgentItem {
  id: string;
  type: string;
  label: string;
  derivedFrom: DerivedFrom[];
}

type Remote = Parameters<typeof reconcileElements>[1];
type Status = "connecting" | "connected" | "reconnecting";

interface Props {
  boardId: string;
  onPresence: (users: PresenceUser[], you: PresenceUser | null) => void;
  onAgentItems: (items: AgentItem[]) => void;
  onReadOnly: (readOnly: boolean) => void;
}

const UI_OPTIONS = {
  canvasActions: { loadScene: false, saveToActiveFile: false, export: false },
} as const;

function labelOf(el: ExcalidrawElement, boundText?: string): string {
  const text = boundText ?? (typeof el.text === "string" ? el.text : "");
  const flat = text.replace(/\s+/g, " ").trim();
  return flat ? flat.slice(0, 40) : el.type;
}

export function BoardView({ boardId, onPresence, onAgentItems, onReadOnly }: Props) {
  const [api, setApi] = useState<ExcalidrawImperativeAPI | null>(null);
  const [status, setStatus] = useState<Status>("connecting");
  const [readOnly, setReadOnly] = useState(true);
  const [notice, setNotice] = useState("");
  const readOnlyRef = useRef(true);
  const wsRef = useRef<WebSocket | null>(null);
  const sent = useRef(new Map<string, number>());
  const sentAt = useRef(new Map<string, number>());
  const flushTimer = useRef<number | undefined>(undefined);
  const agentItems = useRef(
    new Map<string, { el: ExcalidrawElement; derivedFrom: DerivedFrom[] }>(),
  );
  const collaborators = useRef(new Map<SocketId, Collaborator>());
  const lastCursor = useRef(0);
  const cb = useRef({ onPresence, onAgentItems, onReadOnly });
  cb.current = { onPresence, onAgentItems, onReadOnly };

  const flush = useCallback(() => {
    flushTimer.current = undefined;
    const ws = wsRef.current;
    if (!api || ws?.readyState !== WebSocket.OPEN || readOnlyRef.current) return;
    const changed = api
      .getSceneElementsIncludingDeleted()
      .filter((el) => sent.current.get(el.id) !== el.version);
    if (changed.length === 0) return;
    const now = Date.now();
    for (const el of changed) {
      sent.current.set(el.id, el.version);
      sentAt.current.set(el.id, now);
    }
    const msg: ClientMessage = { type: "ops", elements: changed as unknown as ExcalidrawElement[] };
    ws.send(JSON.stringify(msg));
  }, [api]);

  const schedule = useCallback(() => {
    flushTimer.current ??= window.setTimeout(flush, 40);
  }, [flush]);

  useEffect(() => {
    if (!api) return;
    let closed = false;
    let retry = 0;
    let lastSeq = 0;
    let timer: number | undefined;
    let closedAt = Infinity;

    const refreshAgentItems = (
      elements: ExcalidrawElement[],
      meta: Record<string, ElementMeta>,
    ): void => {
      let touched = false;
      const emit = (): void => {
        // Containers (rectangles etc.) are labelled with their bound text; the text element itself is folded into it.
        const textOf = new Map<string, string>();
        for (const { el } of agentItems.current.values()) {
          if (
            el.type === "text" &&
            typeof el.containerId === "string" &&
            typeof el.text === "string"
          )
            textOf.set(el.containerId, el.text);
        }
        const items: AgentItem[] = [];
        for (const { el, derivedFrom } of agentItems.current.values()) {
          if (
            el.type === "text" &&
            typeof el.containerId === "string" &&
            agentItems.current.has(el.containerId)
          )
            continue;
          items.push({
            id: el.id,
            type: el.type,
            label: labelOf(el, textOf.get(el.id)),
            derivedFrom,
          });
        }
        cb.current.onAgentItems(items);
      };
      for (const el of elements) {
        const m = meta[el.id];
        if (el.isDeleted) {
          touched = agentItems.current.delete(el.id) || touched;
        } else if (m?.createdByKind === "agent") {
          agentItems.current.set(el.id, { el, derivedFrom: m.derivedFrom ?? [] });
          touched = true;
        }
      }
      if (touched) emit();
    };

    /** Record scene versions for ids the server already has (so they are not echoed back as edits). */
    const markSynced = (ids: Iterable<string>): void => {
      const byId = new Map(api.getSceneElementsIncludingDeleted().map((e) => [e.id, e] as const));
      for (const id of ids) {
        const el = byId.get(id);
        if (el) sent.current.set(id, el.version);
      }
    };

    const applyRemote = (
      elements: ExcalidrawElement[],
      meta: Record<string, ElementMeta>,
    ): void => {
      const local = new Map(api.getSceneElementsIncludingDeleted().map((e) => [e.id, e] as const));
      // Same rule as Excalidraw's reconcile: the remote element wins when it is newer, or ties with a lower nonce.
      const remoteWins: string[] = [];
      for (const r of elements) {
        const l = local.get(r.id);
        if (
          !l ||
          r.version > l.version ||
          (r.version === l.version && r.versionNonce < l.versionNonce)
        )
          remoteWins.push(r.id);
        else if (r.version === l.version) sent.current.delete(r.id); // local won a tie the server has not seen: resend it
      }
      const merged = reconcileElements(
        api.getSceneElementsIncludingDeleted(),
        elements as unknown as Remote,
        api.getAppState(),
      );
      api.updateScene({ elements: merged, captureUpdate: CaptureUpdateAction.NEVER });
      // Reconcile may bump version (for example repairing a missing fractional index) without a real edit;
      // record the post-reconcile version so that is not echoed back as a human edit.
      markSynced(remoteWins);
      refreshAgentItems(elements, meta);
    };

    const applySnapshot = (
      elements: ExcalidrawElement[],
      meta: Record<string, ElementMeta>,
    ): void => {
      api.updateScene({
        elements: elements as unknown as Remote,
        captureUpdate: CaptureUpdateAction.NEVER,
      });
      sent.current.clear();
      markSynced(elements.map((e) => e.id));
      agentItems.current.clear();
      cb.current.onAgentItems([]);
      refreshAgentItems(elements, meta);
    };

    const setRO = (ro: boolean): void => {
      readOnlyRef.current = ro;
      setReadOnly(ro);
      cb.current.onReadOnly(ro);
    };

    const connect = (): void => {
      const proto = location.protocol === "https:" ? "wss" : "ws";
      const ws = new WebSocket(`${proto}://${location.host}/ws/boards/${boardId}`);
      wsRef.current = ws;
      ws.onopen = () => {
        retry = 0;
        // Anything sent shortly before the drop may never have arrived: forget it so it is re-diffed
        // (the server drops stale versions, and the hello reply updates `sent` for anything newer there).
        const cutoff = closedAt - 10_000;
        for (const [id, at] of sentAt.current) if (at >= cutoff) sent.current.delete(id);
        setStatus("connected");
        const hello: ClientMessage = lastSeq > 0 ? { type: "hello", lastSeq } : { type: "hello" };
        ws.send(JSON.stringify(hello));
        schedule();
      };
      ws.onmessage = (ev: MessageEvent<string>) => {
        const msg = JSON.parse(ev.data) as ServerMessage;
        switch (msg.type) {
          case "snapshot":
            setRO(msg.readOnly);
            lastSeq = msg.seq;
            cb.current.onPresence([], msg.you);
            applySnapshot(msg.elements, msg.meta);
            schedule();
            break;
          case "permissions":
            setRO(msg.readOnly);
            if (!msg.readOnly) setNotice("");
            break;
          case "delta":
            if (msg.readOnly !== undefined) setRO(msg.readOnly);
            if (msg.you) cb.current.onPresence([], msg.you);
            lastSeq = Math.max(lastSeq, msg.seq);
            applyRemote(msg.elements, msg.meta);
            schedule();
            break;
          case "presence": {
            const ids = new Set(msg.users.map((u) => u.connId));
            for (const k of [...collaborators.current.keys()])
              if (!ids.has(k)) collaborators.current.delete(k);
            api.updateScene({ collaborators: new Map(collaborators.current) });
            cb.current.onPresence(msg.users, null);
            break;
          }
          case "cursor": {
            collaborators.current.set(msg.connId as SocketId, {
              pointer: { x: msg.x, y: msg.y, tool: "pointer" },
              username: msg.name,
              color: { background: msg.color, stroke: msg.color },
            });
            api.updateScene({ collaborators: new Map(collaborators.current) });
            break;
          }
          case "error":
            if (msg.code === "READ_ONLY") {
              setRO(true);
              setNotice("You have view-only access; your changes were not saved.");
              // Resync from scratch so local-only edits do not linger.
              if (ws.readyState === WebSocket.OPEN)
                ws.send(JSON.stringify({ type: "hello" } satisfies ClientMessage));
            } else setNotice(`${msg.code}: ${msg.message}`);
            break;
        }
      };
      ws.onclose = () => {
        if (closed) return;
        closedAt = Date.now();
        setStatus("reconnecting");
        retry += 1;
        timer = window.setTimeout(connect, Math.min(5000, 300 * 2 ** retry));
      };
    };
    connect();
    return () => {
      closed = true;
      window.clearTimeout(timer);
      window.clearTimeout(flushTimer.current);
      flushTimer.current = undefined;
      wsRef.current?.close();
      wsRef.current = null;
    };
  }, [api, boardId, schedule]);

  const onPointer = useCallback((p: { pointer: { x: number; y: number } }) => {
    const now = Date.now();
    const ws = wsRef.current;
    if (now - lastCursor.current < 50 || ws?.readyState !== WebSocket.OPEN) return;
    lastCursor.current = now;
    const msg: ClientMessage = { type: "cursor", x: p.pointer.x, y: p.pointer.y };
    ws.send(JSON.stringify(msg));
  }, []);

  return (
    <div className="board" data-testid="board" data-readonly={String(readOnly)}>
      <div className="board-badges">
        <span className={`pill ${status}`} data-testid="conn-status">
          {status}
        </span>
        {readOnly && status === "connected" && (
          <span className="pill viewonly" data-testid="view-only">
            View only
          </span>
        )}
      </div>
      {notice && (
        <div
          className="notice"
          onClick={() => {
            setNotice("");
          }}
        >
          {notice}
        </div>
      )}
      <Excalidraw
        excalidrawAPI={setApi}
        viewModeEnabled={readOnly}
        UIOptions={UI_OPTIONS}
        onPointerUpdate={onPointer}
        onChange={() => {
          if (!readOnlyRef.current) schedule();
        }}
      />
    </div>
  );
}

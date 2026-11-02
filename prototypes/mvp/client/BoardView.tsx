import { CaptureUpdateAction, Excalidraw, reconcileElements } from "@excalidraw/excalidraw";
import "@excalidraw/excalidraw/index.css";
import type { Collaborator, ExcalidrawImperativeAPI, SocketId } from "@excalidraw/excalidraw/types";
import { useCallback, useEffect, useRef, useState } from "react";
import type { ClientMessage, DerivedFrom, ElementMeta, ExcalidrawElement, PresenceUser, ServerMessage } from "../shared/types";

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

const UI_OPTIONS = { canvasActions: { loadScene: false, saveToActiveFile: false, export: false } } as const;

function labelOf(el: ExcalidrawElement): string {
  const text = typeof el.text === "string" ? el.text : "";
  return text ? text.slice(0, 40) : el.type;
}

export function BoardView({ boardId, onPresence, onAgentItems, onReadOnly }: Props) {
  const [api, setApi] = useState<ExcalidrawImperativeAPI | null>(null);
  const [status, setStatus] = useState<Status>("connecting");
  const [readOnly, setReadOnly] = useState(true);
  const [notice, setNotice] = useState("");
  const readOnlyRef = useRef(true);
  const wsRef = useRef<WebSocket | null>(null);
  const sent = useRef(new Map<string, number>());
  const flushTimer = useRef<number | undefined>(undefined);
  const agentItems = useRef(new Map<string, AgentItem>());
  const collaborators = useRef(new Map<SocketId, Collaborator>());
  const lastCursor = useRef(0);
  const cb = useRef({ onPresence, onAgentItems, onReadOnly });
  cb.current = { onPresence, onAgentItems, onReadOnly };

  const flush = useCallback(() => {
    flushTimer.current = undefined;
    const ws = wsRef.current;
    if (!api || ws?.readyState !== WebSocket.OPEN || readOnlyRef.current) return;
    const changed = api.getSceneElementsIncludingDeleted().filter((el) => sent.current.get(el.id) !== el.version);
    if (changed.length === 0) return;
    for (const el of changed) sent.current.set(el.id, el.version);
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

    const applyRemote = (elements: ExcalidrawElement[], meta: Record<string, ElementMeta>): void => {
      for (const el of elements) sent.current.set(el.id, el.version);
      const merged = reconcileElements(api.getSceneElementsIncludingDeleted(), elements as unknown as Remote, api.getAppState());
      api.updateScene({ elements: merged, captureUpdate: CaptureUpdateAction.NEVER });
      let touched = false;
      for (const el of elements) {
        const m = meta[el.id];
        if (el.isDeleted) {
          touched = agentItems.current.delete(el.id) || touched;
        } else if (m?.createdByKind === "agent") {
          agentItems.current.set(el.id, { id: el.id, type: el.type, label: labelOf(el), derivedFrom: m.derivedFrom ?? [] });
          touched = true;
        }
      }
      if (touched) cb.current.onAgentItems([...agentItems.current.values()]);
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
            applyRemote(msg.elements, msg.meta);
            schedule();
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
            for (const k of [...collaborators.current.keys()]) if (!ids.has(k)) collaborators.current.delete(k);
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
            } else setNotice(`${msg.code}: ${msg.message}`);
            break;
        }
      };
      ws.onclose = () => {
        if (closed) return;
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

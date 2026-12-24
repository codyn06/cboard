import {
  BATCH_INTERVAL_MS,
  boardSocketPath,
  CLOSE,
  encode,
  LIMITS,
  parseServerMessage,
  PROTOCOL_VERSION,
  type ClientMessage,
  type FileMimeType,
  type Mode,
  type PresencePeer,
  type ServerMessage,
  type Surface,
  type WireElement,
} from "@cboard/board-protocol";
import {
  CaptureUpdateAction,
  hashElementsVersion,
  reconcileElements,
  restoreElements,
} from "@excalidraw/excalidraw";
import type { RemoteExcalidrawElement } from "@excalidraw/excalidraw/data/reconcile";
import type {
  ExcalidrawElement,
  OrderedExcalidrawElement,
} from "@excalidraw/excalidraw/element/types";
import type {
  BinaryFileData,
  BinaryFiles,
  Collaborator,
  ExcalidrawImperativeAPI,
  SocketId,
} from "@excalidraw/excalidraw/types";
import {
  checkImage,
  dataUrlToBytes,
  downloadFile,
  FileHttpError,
  sha256Hex,
  uploadFile,
} from "./files.js";

/**
 * Client binding between one Excalidraw scene and one board socket (board-protocol index.ts).
 *
 * Local edits: every scene change schedules a flush at most every BATCH_INTERVAL_MS. A flush
 * sends each element whose (version, versionNonce) differs from the last copy this client
 * sent or received (`known`). Sent elements stay in `unacked` until an `ack` covers their
 * version; after a reconnect they are resent from the current scene.
 *
 * Known limitation (no protocol change now): after a reconnect the server answers with
 * everything newer than `lastSeq`, and the client MERGES it into the scene; the protocol has no
 * "removed" marker other than tombstones. If the server compacted tombstones past our cursor it
 * sends a full snapshot, which is still merged (to keep unacknowledged local edits), so elements
 * deleted and compacted while we were offline can remain as local "ghosts" until reload. A
 * reload gets a clean `replace-all` snapshot.
 *
 * Remote changes: snapshot and delta elements are restored and merged with
 * `reconcileElements`; `ack.rejected[].current` and tie-bumped `ack.accepted[].element` replace
 * the local copy outright (the server is authoritative there). After every remote apply, the
 * versions now in the scene are recorded as `known` unless the local copy won the merge, so a
 * remote or agent element is never echoed back as a local edit, even when reconciliation
 * repaired its fractional index.
 */
export type ConnectionState = "connecting" | "open" | "reconnecting" | "closed";

/** Server-recorded author kinds of one element (board-protocol ElementMeta without `seq`). */
export interface ElementAuthor {
  authorKind: "human" | "agent";
  lastEditorKind: "human" | "agent";
}

export interface SyncStatus {
  connection: ConnectionState;
  mode: Mode;
  surface: Surface | null;
  peers: PresencePeer[];
  /** Non-deleted elements in the scene. */
  elementCount: number;
  unacked: number;
  /** Permanent failure (close code 4400-4499) or the latest non-fatal problem. */
  error: string | null;
}

export interface SyncMetrics {
  /** Per acknowledged ops batch: size and send-to-ack milliseconds. */
  acks: { clientOpId: string; size: number; ms: number }[];
  /** Epoch ms (performance.timeOrigin based) when a remote version of an element arrived. */
  received: { id: string; version: number; at: number }[];
  opsSent: number;
  elementsSent: number;
}

type Known = { version: number; versionNonce: number };
type Socket = Pick<WebSocket, "send" | "close" | "readyState"> & {
  onopen: ((ev: Event) => void) | null;
  onclose: ((ev: CloseEvent) => void) | null;
  onmessage: ((ev: MessageEvent) => void) | null;
  onerror: ((ev: Event) => void) | null;
};

const METRIC_CAP = 20_000;
const PING_MS = 25_000;
const PRESENCE_MS = 50;
const RATE_LIMIT_RETRY_MS = 1000;

const epochNow = () => performance.timeOrigin + performance.now();

function closeMessage(code: number): string | null {
  switch (code) {
    case CLOSE.unauthenticated:
      return "Sign in to open this board.";
    case CLOSE.forbidden:
      return "You no longer have access to this board.";
    case CLOSE.boardNotFound:
      return "This board does not exist or was archived.";
    case CLOSE.tooLarge:
      return "A change was too large to sync.";
    case CLOSE.rateLimited:
      return "Too many changes at once; reload to continue.";
    case CLOSE.badRequest:
    case CLOSE.helloTimeout:
      return "The board connection was refused; reload to retry.";
    default:
      return code >= 4400 && code <= 4499 ? "The board connection was refused." : null;
  }
}

export interface BoardSyncOptions {
  boardId: string;
  api: ExcalidrawImperativeAPI;
  initialMode: Mode;
  csrf: () => string | null;
  /** Reads the session again, so `csrf` returns a current token. */
  refreshSession: () => Promise<unknown>;
  onStatus: (status: SyncStatus) => void;
  /** Test seam; defaults to the browser WebSocket on the page's own origin. */
  socketUrl?: string;
}

export class BoardSync {
  private socket: Socket | null = null;
  private stopped = false;
  private ready = false;
  private retryMs = 500;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private pingTimer: ReturnType<typeof setInterval> | null = null;
  private flushTimer: ReturnType<typeof setTimeout> | null = null;
  private presenceTimer: ReturnType<typeof setTimeout> | null = null;
  private pendingPresence: ClientMessage | null = null;
  private lastSeq: number | null = null;
  private retryFlushTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly fileTimers = new Set<ReturnType<typeof setTimeout>>();
  private lastHash = 0;
  private lastFiles: BinaryFiles | null = null;
  private opCounter = 0;
  private readonly connectionNonce = Math.random().toString(36).slice(2, 10);
  private readonly known = new Map<string, Known>();
  private readonly unacked = new Map<string, WireElement>();
  private readonly inflight = new Map<
    string,
    { at: number; size: number; versions: Map<string, number> }
  >();
  /** Local files: uploading → uploaded | upload-failed (| rekeyed). Remote: fetching → fetched. */
  private readonly fileState = new Map<
    string,
    "uploading" | "uploaded" | "upload-failed" | "rekeyed" | "fetching" | "fetched" | "fetch-failed"
  >();
  private readonly status: SyncStatus;
  readonly metrics: SyncMetrics = { acks: [], received: [], opsSent: 0, elementsSent: 0 };

  constructor(private readonly options: BoardSyncOptions) {
    this.status = {
      connection: "connecting",
      mode: options.initialMode,
      surface: null,
      peers: [],
      elementCount: 0,
      unacked: 0,
      error: null,
    };
  }

  get mode(): Mode {
    return this.status.mode;
  }

  /** Copy of the current status (for tests and measurements). */
  currentStatus(): SyncStatus {
    return { ...this.status, unacked: this.unacked.size, peers: [...this.status.peers] };
  }

  start(): void {
    this.connect();
  }

  stop(): void {
    this.stopped = true;
    for (const timer of [
      this.retryTimer,
      this.flushTimer,
      this.presenceTimer,
      this.retryFlushTimer,
    ]) {
      if (timer !== null) clearTimeout(timer);
    }
    if (this.pingTimer !== null) clearInterval(this.pingTimer);
    for (const timer of this.fileTimers) clearTimeout(timer);
    this.fileTimers.clear();
    const socket = this.socket;
    this.socket = null;
    socket?.close(1000);
  }

  /** Excalidraw onChange: cheap hash check, then a batched flush. */
  sceneChanged(elements: readonly OrderedExcalidrawElement[], files: BinaryFiles): void {
    if (!this.ready) return;
    const hash = hashElementsVersion(elements);
    if (hash === this.lastHash && files === this.lastFiles) return;
    this.lastHash = hash;
    this.lastFiles = files;
    this.uploadNewFiles(elements, files);
    this.scheduleFlush();
  }

  /** Excalidraw onPointerUpdate: volatile presence, throttled. */
  pointerMoved(pointer: { x: number; y: number }): void {
    const appState = this.options.api.getAppState();
    this.pendingPresence = {
      type: "presence",
      pointer: { x: pointer.x, y: pointer.y },
      selection: Object.keys(appState.selectedElementIds).slice(0, LIMITS.maxSelection),
      tool: appState.activeTool.type.slice(0, 64),
    };
    if (this.presenceTimer !== null) return;
    this.presenceTimer = setTimeout(() => {
      this.presenceTimer = null;
      if (this.pendingPresence) this.send(this.pendingPresence);
      this.pendingPresence = null;
    }, PRESENCE_MS);
  }

  /** Runs a pending flush now (tests and page hide). */
  flushNow(): void {
    if (this.flushTimer !== null) clearTimeout(this.flushTimer);
    this.flushTimer = null;
    this.flush();
  }

  private emit(patch: Partial<SyncStatus> = {}): void {
    Object.assign(this.status, patch);
    this.status.unacked = this.unacked.size;
    this.options.onStatus({ ...this.status, peers: [...this.status.peers] });
  }

  private connect(): void {
    if (this.stopped) return;
    const url =
      this.options.socketUrl ??
      `${location.protocol === "https:" ? "wss" : "ws"}://${location.host}${boardSocketPath(
        this.options.boardId,
      )}`;
    const socket = new WebSocket(url) as Socket;
    this.socket = socket;
    socket.onopen = () => {
      this.retryMs = 500;
      this.send({ type: "hello", protocol: PROTOCOL_VERSION, lastSeq: this.lastSeq });
      if (this.pingTimer !== null) clearInterval(this.pingTimer);
      this.pingTimer = setInterval(() => {
        this.send({ type: "ping" });
      }, PING_MS);
    };
    socket.onmessage = (event) => {
      if (typeof event.data !== "string") return;
      const parsed = parseServerMessage(event.data);
      if (parsed.ok) this.handle(parsed.message);
    };
    socket.onclose = (event) => {
      if (this.socket !== socket) return;
      this.socket = null;
      this.ready = false;
      this.inflight.clear();
      if (this.pingTimer !== null) clearInterval(this.pingTimer);
      const permanent = closeMessage(event.code);
      if (permanent !== null || this.stopped) {
        this.emit({ connection: "closed", error: permanent, peers: [] });
        return;
      }
      this.emit({ connection: "reconnecting", peers: [] });
      this.retryTimer = setTimeout(() => {
        this.connect();
      }, this.retryMs);
      this.retryMs = Math.min(this.retryMs * 2, 5000);
    };
    socket.onerror = () => {
      // onclose follows and decides about retrying.
    };
  }

  private send(message: ClientMessage): boolean {
    const socket = this.socket;
    if (!socket || socket.readyState !== WebSocket.OPEN) return false;
    socket.send(encode(message));
    return true;
  }

  private handle(message: ServerMessage): void {
    switch (message.type) {
      case "snapshot": {
        const full = this.lastSeq === null;
        this.recordMeta(message.meta, full);
        this.applyRemote(message.elements, full ? "replace-all" : "merge");
        this.lastSeq = message.seq;
        this.ready = true;
        this.lastHash = hashElementsVersion(this.options.api.getSceneElementsIncludingDeleted());
        // Images added while disconnected have not been uploaded yet.
        if (message.mode === "edit")
          this.uploadNewFiles(
            this.options.api.getSceneElementsIncludingDeleted(),
            this.options.api.getFiles(),
          );
        this.emit({ connection: "open", mode: message.mode, surface: message.surface });
        this.resendUnacked();
        // Edits made while disconnected are not in `unacked` yet.
        this.scheduleFlush();
        return;
      }
      case "delta":
        this.recordMeta(message.meta, false);
        this.applyRemote(message.elements, "merge");
        this.lastSeq = Math.max(this.lastSeq ?? 0, message.seq);
        this.emit();
        return;
      case "ack":
        this.handleAck(message);
        return;
      case "perm":
        this.emit({ mode: message.mode });
        if (message.mode === "edit") this.scheduleFlush();
        return;
      case "presence":
        this.applyPresence(message.peers);
        return;
      case "error":
        this.emit({ error: message.message });
        return;
      case "pong":
        return;
    }
  }

  /** Server-assigned author kinds per element (never taken from client payloads). */
  private readonly meta = new Map<string, ElementAuthor>();

  private recordMeta(meta: Record<string, ElementAuthor>, replace: boolean): void {
    if (replace) this.meta.clear();
    for (const [id, m] of Object.entries(meta))
      this.meta.set(id, { authorKind: m.authorKind, lastEditorKind: m.lastEditorKind });
  }

  /** Who made and who last changed an element, as the server recorded it. */
  elementAuthor(id: string): ElementAuthor | null {
    return this.meta.get(id) ?? null;
  }

  private handleAck(message: Extract<ServerMessage, { type: "ack" }>): void {
    const sent = this.inflight.get(message.clientOpId);
    if (sent) {
      this.inflight.delete(message.clientOpId);
      if (this.metrics.acks.length < METRIC_CAP)
        this.metrics.acks.push({
          clientOpId: message.clientOpId,
          size: sent.size,
          ms: performance.now() - sent.at,
        });
    }
    // A later batch may already carry a newer local version of the same element; then this ack
    // is history and the newer version's own ack decides (no rollback of newer local edits).
    const superseded = (id: string) => {
      const pending = this.unacked.get(id);
      const version = sent?.versions.get(id);
      return pending !== undefined && version !== undefined && pending.version > version;
    };
    const replace: WireElement[] = [];
    const remove: string[] = [];
    let retry = false;
    const scene = message.accepted.some((a) => a.element) ? this.sceneById() : null;
    for (const accepted of message.accepted) {
      if (superseded(accepted.id)) continue;
      this.unacked.delete(accepted.id);
      // This client is a person: an accepted edit makes a person the last editor.
      const known = this.meta.get(accepted.id);
      this.meta.set(accepted.id, {
        authorKind: known?.authorKind ?? "human",
        lastEditorKind: "human",
      });
      // A tie-bumped server copy replaces ours unless we edited it again since sending.
      const local = scene?.get(accepted.id);
      const sentVersion = sent?.versions.get(accepted.id);
      if (accepted.element && !(local && sentVersion !== undefined && local.version > sentVersion))
        replace.push(accepted.element);
    }
    for (const rejected of message.rejected) {
      if (superseded(rejected.id)) continue;
      if (rejected.reason === "rate_limited") {
        // Not a verdict on the element (`current` is null): keep it and resend later.
        this.known.delete(rejected.id);
        retry = true;
        continue;
      }
      this.unacked.delete(rejected.id);
      if (rejected.reason === "stale") {
        // The user may have edited the element again after this batch was sent (a newer,
        // not yet flushed version). Keep that edit: it is unknown to the server, so the next
        // flush resends it; if it loses again its own rejection decides.
        const local = this.sceneById().get(rejected.id);
        const sentVersion = sent?.versions.get(rejected.id);
        if (local && sentVersion !== undefined && local.version > sentVersion) {
          this.scheduleFlush();
          continue;
        }
      }
      if (rejected.current) replace.push(rejected.current);
      else remove.push(rejected.id);
    }
    if (retry && this.retryFlushTimer === null) {
      this.retryFlushTimer = setTimeout(() => {
        this.retryFlushTimer = null;
        this.scheduleFlush();
      }, RATE_LIMIT_RETRY_MS);
    }
    if (replace.length > 0 || remove.length > 0) this.applyAuthoritative(replace, remove);
    this.emit();
  }

  private applyPresence(peers: PresencePeer[]): void {
    const collaborators = new Map<SocketId, Collaborator>();
    for (const peer of peers) {
      collaborators.set(peer.connectionId as SocketId, {
        id: peer.connectionId,
        socketId: peer.connectionId as SocketId,
        username: peer.userId ? `User ${peer.userId.slice(0, 8)}` : "Guest",
        selectedElementIds: Object.fromEntries(peer.selection.map((id) => [id, true])),
        ...(peer.pointer ? { pointer: { ...peer.pointer, tool: "pointer" as const } } : {}),
      });
    }
    this.options.api.updateScene({ collaborators });
    this.emit({ peers });
  }

  private sceneById(): Map<string, OrderedExcalidrawElement> {
    const map = new Map<string, OrderedExcalidrawElement>();
    for (const el of this.options.api.getSceneElementsIncludingDeleted()) map.set(el.id, el);
    return map;
  }

  /**
   * Fractional indices compare as plain strings; the scene must be in index order or Excalidraw
   * re-assigns indices (bumping versions). Elements without an index go last.
   */
  private restore(remote: readonly WireElement[]): OrderedExcalidrawElement[] {
    const sorted = [...remote].sort((a, b) =>
      a.index === b.index
        ? 0
        : a.index === null
          ? 1
          : b.index === null
            ? -1
            : a.index < b.index
              ? -1
              : 1,
    );
    return restoreElements(sorted as unknown as ExcalidrawElement[], null);
  }

  /** Snapshot or delta: merge with reconcileElements (a full snapshot replaces the scene). */
  private applyRemote(remote: readonly WireElement[], how: "replace-all" | "merge"): void {
    const at = epochNow();
    if (this.metrics.received.length < METRIC_CAP)
      for (const el of remote) this.metrics.received.push({ id: el.id, version: el.version, at });
    const api = this.options.api;
    const before = this.sceneById();
    const restored = this.restore(remote);
    const next =
      how === "replace-all" && this.unacked.size === 0
        ? restored
        : reconcileElements(
            api.getSceneElementsIncludingDeleted(),
            restored as RemoteExcalidrawElement[],
            api.getAppState(),
          );
    api.updateScene({ elements: next, captureUpdate: CaptureUpdateAction.NEVER });
    this.recordKnown(remote, before);
    this.fetchMissingFiles(restored);
  }

  /** ack corrections: the server copy replaces the local one, whatever its version. */
  private applyAuthoritative(replace: readonly WireElement[], remove: readonly string[]): void {
    const api = this.options.api;
    const restored = this.restore(replace);
    const replaced = new Set(restored.map((el) => el.id));
    const byId = new Map(restored.map((el) => [el.id, el]));
    const drop = new Set(remove);
    const next: ExcalidrawElement[] = [];
    for (const el of api.getSceneElementsIncludingDeleted()) {
      if (drop.has(el.id)) continue;
      const replacement = byId.get(el.id);
      next.push(replacement ?? el);
      byId.delete(el.id);
    }
    next.push(...byId.values());
    api.updateScene({ elements: next, captureUpdate: CaptureUpdateAction.NEVER });
    for (const id of remove) this.known.delete(id);
    // Authoritative copies always become known, even if the local one had a higher version.
    for (const el of api.getSceneElementsIncludingDeleted())
      if (replaced.has(el.id))
        this.known.set(el.id, { version: el.version, versionNonce: el.versionNonce });
    this.fetchMissingFiles(restored);
  }

  private recordKnown(
    remote: readonly WireElement[],
    before: Map<string, OrderedExcalidrawElement>,
  ): void {
    const scene = this.sceneById();
    for (const sent of remote) {
      const now = scene.get(sent.id);
      if (!now) continue;
      const local = before.get(sent.id);
      const localWon =
        local !== undefined &&
        local.version === now.version &&
        local.versionNonce === now.versionNonce &&
        !(sent.version === now.version && sent.versionNonce === now.versionNonce);
      if (!localWon)
        this.known.set(now.id, { version: now.version, versionNonce: now.versionNonce });
    }
    this.lastHash = hashElementsVersion([...scene.values()]);
    this.status.elementCount = countLive(scene.values());
  }

  private scheduleFlush(): void {
    if (this.flushTimer !== null || this.status.mode !== "edit") return;
    this.flushTimer = setTimeout(() => {
      this.flushTimer = null;
      this.flush();
    }, BATCH_INTERVAL_MS);
  }

  private flush(): void {
    if (!this.ready || this.status.mode !== "edit") return;
    const changed: WireElement[] = [];
    let live = 0;
    for (const el of this.options.api.getSceneElementsIncludingDeleted()) {
      if (!el.isDeleted) live++;
      const known = this.known.get(el.id);
      if (known && known.version === el.version && known.versionNonce === el.versionNonce) continue;
      // A local image is sent only once its bytes are on the server (elements reference them).
      if (el.type === "image" && el.fileId) {
        const state = this.fileState.get(el.fileId);
        if (
          state === undefined ||
          state === "uploading" ||
          state === "upload-failed" ||
          state === "rekeyed"
        )
          continue;
      }
      changed.push(el);
    }
    this.status.elementCount = live;
    if (changed.length === 0) {
      this.emit();
      return;
    }
    if (!this.sendElements(changed)) {
      // Socket down: these stay unknown and are picked up after the next snapshot.
      this.emit();
      return;
    }
    for (const el of changed)
      this.known.set(el.id, { version: el.version, versionNonce: el.versionNonce });
    this.emit();
  }

  private resendUnacked(): void {
    if (this.unacked.size === 0 || this.status.mode !== "edit") return;
    const scene = this.sceneById();
    const resend = [...this.unacked.values()].map((pending) => {
      const current = scene.get(pending.id);
      return current && current.version >= pending.version ? current : pending;
    });
    this.sendElements(resend);
    for (const el of resend)
      this.known.set(el.id, { version: el.version, versionNonce: el.versionNonce });
  }

  /** Splits into ops frames within LIMITS; returns false when the socket is not open. */
  private sendElements(elements: readonly WireElement[]): boolean {
    if (!this.socket || this.socket.readyState !== WebSocket.OPEN) return false;
    const budget = LIMITS.maxMessageBytes - 1024;
    let batch: WireElement[] = [];
    let bytes = 0;
    const sendBatch = () => {
      if (batch.length === 0) return;
      const clientOpId = `${this.connectionNonce}-${String(++this.opCounter)}`;
      this.inflight.set(clientOpId, {
        at: performance.now(),
        size: batch.length,
        versions: new Map(batch.map((el) => [el.id, el.version])),
      });
      this.send({ type: "ops", clientOpId, elements: batch });
      this.metrics.opsSent++;
      this.metrics.elementsSent += batch.length;
      batch = [];
      bytes = 0;
    };
    for (const el of elements) {
      const size = new TextEncoder().encode(JSON.stringify(el)).length;
      if (size > LIMITS.maxElementBytes) {
        this.emit({ error: "An element is too large to sync and stays on this device only." });
        continue;
      }
      if (batch.length >= LIMITS.maxElementsPerOps || bytes + size > budget) sendBatch();
      batch.push(el);
      bytes += size + 1;
      this.unacked.set(el.id, el);
    }
    sendBatch();
    return true;
  }

  private uploadNewFiles(elements: readonly OrderedExcalidrawElement[], files: BinaryFiles): void {
    for (const el of elements) {
      if (el.type !== "image" || !el.fileId || el.isDeleted) continue;
      const fileId = el.fileId;
      if (this.fileState.has(fileId)) continue;
      const file = files[fileId];
      if (!file) continue;
      this.fileState.set(fileId, "uploading");
      void this.upload(fileId, file);
    }
  }

  /**
   * Excalidraw names a file before it resizes and re-encodes it, so the stored bytes can differ
   * from the hashed original. The server addresses files by the hash of the bytes it stores;
   * when they differ the file and its elements are re-keyed to that hash before upload.
   */
  private async upload(fileId: string, file: BinaryFileData): Promise<void> {
    let target = fileId;
    try {
      const { mime, bytes } = dataUrlToBytes(file.dataURL);
      const checked = checkImage(mime, bytes.byteLength);
      target = await sha256Hex(bytes.buffer as ArrayBuffer);
      if (target !== fileId) this.rekeyFile(fileId, target, checked, file);
      await this.putWithCsrf(target, checked, bytes);
      this.fileState.set(target, "uploaded");
      this.scheduleFlush();
    } catch (error) {
      this.fileState.set(target, "upload-failed");
      this.emit({
        error: `Image not shared: ${error instanceof Error ? error.message : String(error)}`,
      });
    }
  }

  /**
   * The CSRF token arrives with the session response, which may be a moment behind the socket:
   * wait briefly for it, and retry once with a freshly read token when the session was replaced.
   */
  private async putWithCsrf(sha256: string, mime: FileMimeType, bytes: Uint8Array): Promise<void> {
    for (let waited = 0; this.options.csrf() === null && waited < 3000; waited += 100)
      await new Promise((resolve) => setTimeout(resolve, 100));
    try {
      await uploadFile(this.options.boardId, sha256, mime, bytes, this.options.csrf());
    } catch (error) {
      if (!(error instanceof FileHttpError) || ![401, 403].includes(error.status)) throw error;
      await this.options.refreshSession();
      await uploadFile(this.options.boardId, sha256, mime, bytes, this.options.csrf());
    }
  }

  private rekeyFile(from: string, to: string, mime: FileMimeType, file: BinaryFileData): void {
    const api = this.options.api;
    this.fileState.set(to, "uploading");
    this.fileState.set(from, "rekeyed");
    api.addFiles([{ ...file, id: to as BinaryFileData["id"], mimeType: mime }]);
    const next = api.getSceneElementsIncludingDeleted().map((el) =>
      el.type === "image" && el.fileId === from
        ? {
            ...el,
            fileId: to as typeof el.fileId,
            version: el.version + 1,
            versionNonce: Math.floor(Math.random() * 2 ** 31),
            updated: Date.now(),
          }
        : el,
    );
    api.updateScene({ elements: next, captureUpdate: CaptureUpdateAction.NEVER });
  }

  private fetchMissingFiles(elements: readonly OrderedExcalidrawElement[]): void {
    const have = this.options.api.getFiles();
    for (const el of elements) {
      if (el.type !== "image" || !el.fileId || el.isDeleted) continue;
      const fileId = el.fileId;
      if (this.fileState.has(fileId)) continue;
      if (have[fileId]) {
        this.fileState.set(fileId, "fetched");
        continue;
      }
      this.fileState.set(fileId, "fetching");
      void this.fetchFile(fileId, 0);
    }
  }

  private async fetchFile(fileId: string, attempt: number): Promise<void> {
    try {
      const { mime, dataUrl } = await downloadFile(this.options.boardId, fileId);
      if (this.stopped) return;
      this.options.api.addFiles([
        {
          id: fileId as BinaryFileData["id"],
          mimeType: mime,
          dataURL: dataUrl as BinaryFileData["dataURL"],
          created: Date.now(),
        },
      ]);
      this.fileState.set(fileId, "fetched");
    } catch (error) {
      // The uploader may still be sending the bytes; retry a few times on 404.
      if (error instanceof FileHttpError && error.status === 404 && attempt < 5 && !this.stopped) {
        const timer = setTimeout(
          () => {
            this.fileTimers.delete(timer);
            void this.fetchFile(fileId, attempt + 1);
          },
          500 * 2 ** attempt,
        );
        this.fileTimers.add(timer);
        return;
      }
      this.fileState.set(fileId, "fetch-failed");
    }
  }
}

function countLive(elements: Iterable<ExcalidrawElement>): number {
  let n = 0;
  for (const el of elements) if (!el.isDeleted) n++;
  return n;
}

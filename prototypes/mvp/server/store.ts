import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import type {
  ActivityEntry,
  ActorRef,
  AgentToken,
  Board,
  ContributionReceipt,
  GraphEdge,
  GraphNode,
  Member,
  Project,
  StoredElement,
  User,
} from "../shared/types";

export interface State {
  users: Record<string, User>;
  projects: Record<string, Project>;
  members: Member[];
  tokens: Record<string, AgentToken>;
  boards: Record<string, Board>;
  elements: Record<string, Record<string, StoredElement>>;
  boardSeq: Record<string, number>;
  nodes: Record<string, GraphNode>;
  edges: Record<string, GraphEdge>;
  contributions: Record<string, { projectId: string; at: string; receipt: ContributionReceipt }>;
  activity: ActivityEntry[];
  seeded: boolean;
}

export interface BoardChange {
  boardId: string;
  elements: StoredElement[];
  by: ActorRef;
  /** Connection id of the sender, so sync does not echo to it. */
  originConnId?: string;
}

export interface AuditEntry {
  at: string;
  kind: string;
  detail: Record<string, unknown>;
}

export interface StoreOptions {
  /** Absolute path of the JSON state file. Omit for a pure in-memory store (tests). */
  file?: string;
  debounceMs?: number;
}

export function newId(prefix: string): string {
  return `${prefix}_${randomBytes(6).toString("hex")}`;
}

export function emptyState(): State {
  return {
    users: {},
    projects: {},
    members: [],
    tokens: {},
    boards: {},
    elements: {},
    boardSeq: {},
    nodes: {},
    edges: {},
    contributions: {},
    activity: [],
    seeded: false,
  };
}

export class Store {
  state: State;
  readonly file: string | undefined;
  readonly audit: AuditEntry[] = [];
  private readonly debounceMs: number;
  private timer: NodeJS.Timeout | undefined;
  private readonly boardListeners = new Set<(change: BoardChange) => void>();

  constructor(options: StoreOptions = {}) {
    this.file = options.file;
    this.debounceMs = options.debounceMs ?? 400;
    this.state = emptyState();
    if (this.file && existsSync(this.file)) {
      this.state = {
        ...emptyState(),
        ...(JSON.parse(readFileSync(this.file, "utf8")) as Partial<State>),
      };
      this.migrateBoards();
    }
  }

  /** State files from before multi-board support lack names; give them defaults. */
  private migrateBoards(): void {
    const at = new Date().toISOString();
    for (const b of Object.values(this.state.boards) as Partial<Board>[]) {
      b.name ||= b.surface === "human" ? "Human board" : "AI board";
      b.archived ??= false;
      b.createdBy ??= { kind: "system", id: "migration" };
      b.createdAt ||= at;
    }
  }

  // ---- persistence --------------------------------------------------------

  save(): void {
    if (!this.file) return;
    this.timer ??= setTimeout(() => {
      this.flush();
    }, this.debounceMs);
    this.timer.unref();
  }

  flush(): void {
    if (this.timer) clearTimeout(this.timer);
    this.timer = undefined;
    if (!this.file) return;
    mkdirSync(dirname(this.file), { recursive: true });
    const tmp = `${this.file}.tmp`;
    writeFileSync(tmp, JSON.stringify(this.state));
    renameSync(tmp, this.file);
  }

  log(kind: string, detail: Record<string, unknown>): void {
    this.audit.push({ at: new Date().toISOString(), kind, detail });
    if (this.audit.length > 500) this.audit.shift();
  }

  // ---- board change events -------------------------------------------------

  onBoardChange(fn: (change: BoardChange) => void): () => void {
    this.boardListeners.add(fn);
    return () => this.boardListeners.delete(fn);
  }

  emitBoardChange(change: BoardChange): void {
    for (const fn of this.boardListeners) fn(change);
  }

  // ---- lookups -------------------------------------------------------------

  getUser(id: string): User | undefined {
    return this.state.users[id];
  }

  getProject(id: string): Project | undefined {
    return this.state.projects[id];
  }

  getMember(projectId: string, userId: string): Member | undefined {
    return this.state.members.find((m) => m.projectId === projectId && m.userId === userId);
  }

  getToken(id: string): AgentToken | undefined {
    return this.state.tokens[id];
  }

  getTokenByValue(value: string): AgentToken | undefined {
    return Object.values(this.state.tokens).find((t) => t.token === value);
  }

  getBoard(id: string): Board | undefined {
    return this.state.boards[id];
  }

  boardsOf(projectId: string): Board[] {
    return Object.values(this.state.boards).filter((b) => b.projectId === projectId);
  }

  boardElements(boardId: string): Record<string, StoredElement> {
    return (this.state.elements[boardId] ??= {});
  }

  nextSeq(boardId: string): number {
    const next = (this.state.boardSeq[boardId] ?? 0) + 1;
    this.state.boardSeq[boardId] = next;
    return next;
  }

  boardSeq(boardId: string): number {
    return this.state.boardSeq[boardId] ?? 0;
  }

  nodesOf(projectId: string): GraphNode[] {
    return Object.values(this.state.nodes).filter((n) => n.projectId === projectId);
  }

  edgesOf(projectId: string): GraphEdge[] {
    return Object.values(this.state.edges).filter((e) => e.projectId === projectId);
  }
}

export function createStore(options: StoreOptions = {}): Store {
  return new Store(options);
}

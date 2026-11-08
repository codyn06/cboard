type Queryable = { query(sql: string, values?: unknown[]): Promise<{ rows: unknown[] }> };
type Row = Record<string, unknown> & { id: string; revision: number };
export interface LocalContribution {
  id: string;
  revision: number;
  nodes: Row[];
  edges: Row[];
}
export interface Receipt {
  status: string;
  conflicts?: { code: string }[];
  nodeIds: string[];
  edgeIds: string[];
  graphRevision?: number;
}
interface Item {
  id: string;
  [key: string]: unknown;
}
export interface Graph {
  nodes: Item[];
  edges: Item[];
}

export function loadContributions(
  client: Queryable,
  projectId: string,
  after: number,
): Promise<LocalContribution[]>;
export function remapIds<T>(value: T, map: Map<string, string>): T;
export function buildPayload(
  contribution: LocalContribution,
  map: Map<string, string>,
): { payload: Record<string, unknown>; createdNodes: string[]; createdEdges: string[] };
export function replay(
  contributions: LocalContribution[],
  submit: (payload: Record<string, unknown>) => Promise<Receipt>,
  options?: { onProgress?: (done: number, total: number) => void },
): Promise<{ map: Map<string, string>; results: { id: string; graphRevision: number }[] }>;
export function nodeKey(node: Item): Record<string, unknown>;
export function edgeKey(edge: Item): Record<string, unknown>;
export function compareGraphs(local: Graph, target: Graph, map: Map<string, string>): string[];
export function readGraph(
  call: (name: string, args: Record<string, unknown>) => Promise<unknown>,
  projectId: string,
): Promise<{
  nodes: (Item & { body: string; provenance: unknown[] })[];
  edges: Item[];
}>;

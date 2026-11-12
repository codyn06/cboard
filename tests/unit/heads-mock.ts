/** Adds the head reads reconcile makes to a hand-written ContextApi mock with all/allEdges. */
export function withHeads<
  T extends {
    all: (filters: Record<string, string>) => Promise<{ nodes: unknown[] }>;
    allEdges: (namespace: string) => Promise<unknown[]>;
  },
>(api: T) {
  return {
    ...api,
    nodeHeads: async (namespace: string) => (await api.all({ namespace })).nodes,
    edgeHeads: (namespace: string) => api.allEdges(namespace),
  };
}

/** Read-only graph HTTP API (`/v1/graph/...`), shared by the graph and document views. */
export async function graphGet<T>(path: string): Promise<T> {
  const response = await fetch(`/v1/graph/${path}`, { credentials: "same-origin" });
  if (!response.ok)
    throw new Error(
      response.status === 404
        ? "This project or node is unavailable."
        : `Request failed (${String(response.status)})`,
    );
  return response.json() as Promise<T>;
}

export const message = (e: unknown) => (e instanceof Error ? e.message : "Request failed");

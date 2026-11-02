import type { Receipt } from "@cboard/contracts";
import type { InkPoint } from "../types.js";
import type { InkServerPort, ServerChunk, ServerStrokeView } from "./types.js";

export interface HttpInkPortOptions {
  /** Origin and path prefix of the API, without a trailing slash (empty for same-origin). */
  baseUrl: string;
  workspaceId: string;
  /** Header name and value the API requires on state-changing requests. */
  csrf: { header: string; token: string };
  /** Defaults to the global `fetch`; the session cookie rides along as `same-origin`. */
  fetch?: typeof fetch;
}

/** The API answered with something other than a usable receipt or read; the caller retries. */
export class InkPortError extends Error {
  constructor(
    readonly status: number,
    detail: string,
  ) {
    super(`ink API ${String(status)}: ${detail}`);
    this.name = "InkPortError";
  }
}

interface ChunkPage {
  revision: number;
  board_id: string;
  pointer_type: ServerStrokeView["pointer_type"];
  coordinate_space: string;
  end_state: ServerStrokeView["end_state"];
  chunks: { idx: number; id: string; digest: string; points?: InkPoint[] }[];
  next_after_idx: number | null;
}

const PAGE = 500;

/**
 * `InkServerPort` over the authenticated API. Identity comes only from the session cookie and
 * every read is a workspace-membership-checked route, so a non-member gets 403 and an unknown
 * or foreign stroke gets 404; neither yields any ink. Nothing here touches the database.
 */
export class HttpInkPort implements InkServerPort {
  private readonly doFetch: typeof fetch;

  constructor(private readonly options: HttpInkPortOptions) {
    this.doFetch = options.fetch ?? ((...args) => fetch(...args));
  }

  async submit(body: string): Promise<Receipt> {
    const response = await this.doFetch(`${this.options.baseUrl}/v1/operations`, {
      method: "POST",
      credentials: "same-origin",
      headers: {
        "content-type": "application/json",
        [this.options.csrf.header]: this.options.csrf.token,
      },
      body,
    });
    const parsed = parse(await response.text()) as { receipt?: Receipt } | null;
    // A 503 carries a SERIALIZATION_RETRY_EXHAUSTED receipt the server never stored: it is
    // transient, so it counts as a transport failure and the same bytes are sent again.
    if (response.status >= 500 || !parsed?.receipt) {
      throw new InkPortError(response.status, "no receipt");
    }
    return parsed.receipt;
  }

  async stroke(strokeId: string): Promise<ServerStrokeView | null> {
    const chunks: ServerStrokeView["chunks"] = [];
    let after = -1;
    for (;;) {
      const page = await this.page(strokeId, "chunk-list", after, PAGE);
      if (page === null) return null;
      for (const c of page.chunks) chunks.push({ id: c.id, index: c.idx, digest: c.digest });
      if (page.next_after_idx === null) {
        // The last page was read last, so its head revision is the one a precondition must use.
        return {
          revision: page.revision,
          board_id: page.board_id,
          pointer_type: page.pointer_type,
          coordinate_space: page.coordinate_space,
          end_state: page.end_state,
          chunks,
        };
      }
      after = page.next_after_idx;
    }
  }

  async chunks(strokeId: string, from: number, to: number): Promise<ServerChunk[]> {
    const out: ServerChunk[] = [];
    let after = from - 1;
    while (out.length < to - from) {
      const limit = Math.min(PAGE, to - from - out.length);
      const page = await this.page(strokeId, "chunks", after, limit);
      if (page === null) throw new InkPortError(404, "stroke not found");
      for (const c of page.chunks) {
        if (c.points === undefined) throw new InkPortError(200, "chunk body missing");
        out.push({ id: c.id, index: c.idx, digest: c.digest, points: c.points });
      }
      if (page.next_after_idx === null) break;
      after = page.next_after_idx;
    }
    return out;
  }

  private async page(
    strokeId: string,
    route: "chunks" | "chunk-list",
    after: number,
    limit: number,
  ): Promise<ChunkPage | null> {
    const { baseUrl, workspaceId } = this.options;
    const query = `after=${String(after)}&limit=${String(limit)}`;
    const response = await this.doFetch(
      `${baseUrl}/v1/workspaces/${workspaceId}/strokes/${strokeId}/${route}?${query}`,
      { method: "GET", credentials: "same-origin" },
    );
    const text = await response.text();
    if (response.status === 404) return null;
    const parsed = parse(text) as ChunkPage | null;
    if (response.status !== 200 || parsed === null) {
      throw new InkPortError(response.status, "stroke read refused");
    }
    return parsed;
  }
}

function parse(text: string): unknown {
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return null;
  }
}

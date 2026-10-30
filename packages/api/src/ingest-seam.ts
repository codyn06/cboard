import type { HumanSession, Uuid } from "@cboard/contracts";

/**
 * Registration seam for the ingest package (add source by URL, DOI, paste, or upload).
 * The API owns authentication, workspace membership, cross-site protection and body
 * limits; a handler receives an already-verified context and the raw body bytes. No
 * ingest logic lives here and this package does not import @cboard/ingest.
 */
export type IngestRoute = "url" | "doi" | "paste" | "upload";

export interface IngestRequest {
  readonly route: IngestRoute;
  readonly workspaceId: Uuid;
  /** Built from the verified session cookie only. */
  readonly session: HumanSession;
  readonly contentType: string | null;
  /** Lower-cased request headers (single values); the upload route carries its metadata here. */
  readonly headers: Readonly<Record<string, string | undefined>>;
  /** Raw body, already bounded by the route's wire limit. May contain credentials: never log. */
  readonly body: Buffer;
}

export interface IngestResponse {
  readonly status: number;
  /** JSON-serializable body returned verbatim. */
  readonly body: unknown;
  readonly headers?: Readonly<Record<string, string>>;
}

export type IngestHandler = (request: IngestRequest) => Promise<IngestResponse>;

/** Routes without a registered handler answer 501 NOT_IMPLEMENTED. */
export type IngestHandlers = Partial<Record<IngestRoute, IngestHandler>>;

/** POST /v1/workspaces/:workspaceId/ingest/<route>, with the per-route body limit. */
export const INGEST_PATH_SEGMENTS: Readonly<Record<IngestRoute, string>> = {
  url: "url",
  doi: "doi",
  paste: "paste",
  upload: "upload",
};

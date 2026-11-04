/**
 * HTTP side of the board contract (served by the API server, T4; consumed by the web app, T5).
 *
 * - `GET  /v1/projects/{projectId}/boards` → BoardList (non-archived boards the caller can read;
 *   anonymous callers only for public projects).
 * - `GET  /v1/boards/{boardId}/files/{sha256}` → image bytes with the stored content type,
 *   `cache-control: private, max-age=31536000, immutable`, `x-content-type-options: nosniff`.
 * - `PUT  /v1/boards/{boardId}/files/{sha256}` → FileUploadResult; body is the raw image bytes,
 *   `content-type` one of FILE_MIME_TYPES, at most LIMITS.maxFileBytes. Edit permission
 *   required; the server recomputes the hash and rejects a mismatch (400), a quota overrun
 *   (413) or an unsupported type (415). Same CSRF/origin rules as other mutating routes.
 */
import { z } from "zod";
import { Mode, Surface } from "./enums.js";

export const FILE_MIME_TYPES = ["image/png", "image/jpeg", "image/webp", "image/gif"] as const;
export const FileMimeType = z.enum(FILE_MIME_TYPES);
export type FileMimeType = z.infer<typeof FileMimeType>;

export const BoardSummary = z.object({
  id: z.string(),
  projectId: z.string(),
  surface: Surface,
  name: z.string(),
  /** AI boards only; human boards of the same project (D-22). */
  sourceBoardIds: z.array(z.string()).nullable(),
  /** The caller's effective mode for this board. */
  mode: Mode,
});
export type BoardSummary = z.infer<typeof BoardSummary>;

export const BoardList = z.object({ projectId: z.string(), boards: z.array(BoardSummary) });
export type BoardList = z.infer<typeof BoardList>;

export const FileUploadResult = z.object({
  sha256: z.string().regex(/^[0-9a-f]{64}$/),
  mime: FileMimeType,
  byteSize: z.number().int().positive(),
  /** True when the same content already existed on this board (idempotent upload). */
  existed: z.boolean(),
});
export type FileUploadResult = z.infer<typeof FileUploadResult>;

export const boardFilePath = (boardId: string, sha256: string) =>
  `/v1/boards/${encodeURIComponent(boardId)}/files/${sha256}`;
export const projectBoardsPath = (projectId: string) =>
  `/v1/projects/${encodeURIComponent(projectId)}/boards`;
export const boardSocketPath = (boardId: string) => `/ws/boards/${encodeURIComponent(boardId)}`;

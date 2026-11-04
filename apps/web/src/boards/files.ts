import { boardFilePath, FILE_MIME_TYPES, LIMITS, type FileMimeType } from "@cboard/board-protocol";
import { CSRF_HEADER } from "../lib/http.js";

/**
 * Image bytes travel over HTTP, never over the socket (board-protocol http.ts). Excalidraw keys
 * files by `fileId`; this app makes that the lowercase hex sha256 of the bytes (via the
 * `generateIdForFile` prop), so an element's `fileId` is the server's content address.
 */
export const isFileMime = (value: string): value is FileMimeType =>
  (FILE_MIME_TYPES as readonly string[]).includes(value);

export async function sha256Hex(bytes: ArrayBuffer): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  return Array.from(digest, (b) => b.toString(16).padStart(2, "0")).join("");
}

/** Throws a user-facing message for a type or size the server would refuse anyway. */
export function checkImage(type: string, size: number): FileMimeType {
  if (!isFileMime(type)) throw new Error("Only PNG, JPEG, WebP and GIF images can be added.");
  if (size > LIMITS.maxFileBytes) throw new Error("Images must be 5 MB or smaller.");
  return type;
}

export function dataUrlToBytes(dataUrl: string): { mime: string; bytes: Uint8Array } {
  const comma = dataUrl.indexOf(",");
  const header = dataUrl.slice(5, comma);
  const mime = header.split(";")[0] ?? "";
  const binary = atob(dataUrl.slice(comma + 1));
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return { mime, bytes };
}

function blobToDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      resolve(typeof reader.result === "string" ? reader.result : "");
    };
    reader.onerror = () => {
      reject(reader.error ?? new Error("read failed"));
    };
    reader.readAsDataURL(blob);
  });
}

export class FileHttpError extends Error {
  constructor(readonly status: number) {
    super(
      status === 413
        ? "The project's image storage is full."
        : status === 415
          ? "That image type is not supported."
          : status === 403
            ? "You cannot add images to this board."
            : `Image request failed (${String(status)}).`,
    );
  }
}

export async function uploadFile(
  boardId: string,
  sha256: string,
  mime: FileMimeType,
  bytes: Uint8Array,
  csrf: string | null,
): Promise<void> {
  const response = await fetch(boardFilePath(boardId, sha256), {
    method: "PUT",
    credentials: "same-origin",
    headers: { "content-type": mime, ...(csrf === null ? {} : { [CSRF_HEADER]: csrf }) },
    body: new Blob([bytes as BlobPart], { type: mime }),
  });
  if (!response.ok) throw new FileHttpError(response.status);
}

export async function downloadFile(
  boardId: string,
  sha256: string,
): Promise<{ mime: FileMimeType; dataUrl: string }> {
  const response = await fetch(boardFilePath(boardId, sha256), { credentials: "same-origin" });
  if (!response.ok) throw new FileHttpError(response.status);
  const blob = await response.blob();
  const mime = (response.headers.get("content-type") ?? "").split(";")[0]?.trim() ?? "";
  if (!isFileMime(mime)) throw new FileHttpError(415);
  return { mime, dataUrl: await blobToDataUrl(new Blob([blob], { type: mime })) };
}

import { newId, type Uuid } from "@cboard/contracts";
import type { Db } from "@cboard/postgres";
import { HttpError } from "./http.js";

export type ProjectVisibility = "private" | "public";
// Keep in sync with cboard_create_project (migration 011) and NewProjectDialog's message.
export const MAX_OWNED_PROJECTS = 50;

export interface CreatedProject {
  id: Uuid;
  title: string;
  visibility: ProjectVisibility;
}

/** Maps the SQLSTATEs raised by migration 011 to fixed HTTP errors; rethrows anything else. */
function mapDbError(error: unknown): never {
  const code = (error as { code?: unknown } | null)?.code;
  if (code === "CB403") throw new HttpError(403, "FORBIDDEN", "not allowed");
  if (code === "CB400") throw new HttpError(400, "BAD_REQUEST", "invalid project request");
  if (code === "CB409") {
    throw new HttpError(
      409,
      "CONFLICT",
      `you can own at most ${String(MAX_OWNED_PROJECTS)} projects`,
    );
  }
  throw error;
}

/** Project creation (#77); limits are enforced by `cboard_create_project`. */
export class Projects {
  constructor(private readonly db: Db) {}

  async create(
    actor: Uuid,
    input: { title: string; visibility: ProjectVisibility },
  ): Promise<CreatedProject> {
    const id = newId();
    try {
      await this.db.pool.query("SELECT cboard_create_project($1, $2, $3, $4)", [
        actor,
        id,
        input.title,
        input.visibility,
      ]);
    } catch (error) {
      mapDbError(error);
    }
    const { rows } = await this.db.pool.query<CreatedProject>(
      "SELECT id, title, visibility FROM projects WHERE id = $1",
      [id],
    );
    const row = rows[0];
    if (!row) throw new HttpError(500, "INTERNAL", "internal error");
    return row;
  }
}

/** Validates `{title, visibility?}` for a new project. */
export function parseProjectRequest(body: unknown): {
  title: string;
  visibility: ProjectVisibility;
} {
  const record = typeof body === "object" && body !== null ? (body as Record<string, unknown>) : {};
  const title = typeof record["title"] === "string" ? record["title"].trim() : "";
  if (title.length < 1 || title.length > 200) {
    throw new HttpError(400, "BAD_REQUEST", "title must be 1 to 200 characters");
  }
  const visibility = record["visibility"] ?? "private";
  if (visibility !== "private" && visibility !== "public") {
    throw new HttpError(400, "BAD_REQUEST", "visibility must be private or public");
  }
  return { title, visibility };
}

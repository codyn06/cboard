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

/** Maps the SQLSTATEs raised by migration 013; the messages are fixed strings from the functions. */
function mapLifecycleError(error: unknown): never {
  const { code, message } = (error ?? {}) as { code?: unknown; message?: unknown };
  const text = typeof message === "string" ? message : "invalid request";
  if (code === "CB403") throw new HttpError(403, "FORBIDDEN", "not allowed");
  if (code === "CB404") throw new HttpError(404, "NOT_FOUND", "not found");
  if (code === "CB400") throw new HttpError(400, "BAD_REQUEST", text);
  if (code === "CB409") throw new HttpError(409, "CONFLICT", text);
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

  /** Owner-only lifecycle calls (#92); the database enforces ownership and state. */
  async archive(actor: Uuid, project: Uuid): Promise<void> {
    await this.lifecycle("SELECT cboard_archive_project($1, $2)", [actor, project]);
  }

  async restore(actor: Uuid, project: Uuid): Promise<void> {
    await this.lifecycle("SELECT cboard_restore_project($1, $2)", [actor, project]);
  }

  async delete(actor: Uuid, project: Uuid, confirmName: string): Promise<void> {
    await this.lifecycle("SELECT cboard_delete_project($1, $2, $3)", [actor, project, confirmName]);
  }

  /** Owner or admin; refused while archived. Returns the stored (trimmed) title. */
  async rename(actor: Uuid, project: Uuid, title: string): Promise<string> {
    return this.setting<string>("SELECT cboard_rename_project($1, $2, $3) AS v", [
      actor,
      project,
      title,
    ]);
  }

  /** Owner only; refused while archived. Setting the current value is a no-op. */
  async setVisibility(
    actor: Uuid,
    project: Uuid,
    visibility: ProjectVisibility,
  ): Promise<ProjectVisibility> {
    return this.setting<ProjectVisibility>(
      "SELECT cboard_set_project_visibility($1, $2, $3) AS v",
      [actor, project, visibility],
    );
  }

  /** A person changes their own display name. Returns the stored (trimmed) name. */
  async setDisplayName(actor: Uuid, name: string): Promise<string> {
    return this.setting<string>("SELECT cboard_set_display_name($1, $2) AS v", [actor, name]);
  }

  private async setting<T>(sql: string, params: unknown[]): Promise<T> {
    try {
      const { rows } = await this.db.pool.query<{ v: T }>(sql, params);
      if (!rows[0]) throw new HttpError(500, "INTERNAL", "internal error");
      return rows[0].v;
    } catch (error) {
      return mapLifecycleError(error);
    }
  }

  private async lifecycle(sql: string, params: unknown[]): Promise<void> {
    try {
      await this.db.pool.query(sql, params);
    } catch (error) {
      mapLifecycleError(error);
    }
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

/** Validates `{title}` for renaming a project; the database applies the same rule. */
export function parseRenameRequest(body: unknown): string {
  const title = asRecord(body)["title"];
  const trimmed = typeof title === "string" ? title.trim() : "";
  if (trimmed.length < 1 || trimmed.length > 200) {
    throw new HttpError(400, "BAD_REQUEST", "title must be 1 to 200 characters");
  }
  return trimmed;
}

/** Validates `{visibility}`: required, "private" or "public". */
export function parseVisibilityRequest(body: unknown): ProjectVisibility {
  const visibility = asRecord(body)["visibility"];
  if (visibility !== "private" && visibility !== "public") {
    throw new HttpError(400, "BAD_REQUEST", "visibility must be private or public");
  }
  return visibility;
}

/** Validates `{display_name}`: trimmed, 1 to 200 characters. */
export function parseDisplayNameRequest(body: unknown): string {
  const name = asRecord(body)["display_name"];
  const trimmed = typeof name === "string" ? name.trim() : "";
  if (trimmed.length < 1 || trimmed.length > 200) {
    throw new HttpError(400, "BAD_REQUEST", "display name must be 1 to 200 characters");
  }
  return trimmed;
}

function asRecord(body: unknown): Record<string, unknown> {
  return typeof body === "object" && body !== null ? (body as Record<string, unknown>) : {};
}

/** Validates `{confirmName}` for deleting a project. */
export function parseDeleteRequest(body: unknown): string {
  const record = typeof body === "object" && body !== null ? (body as Record<string, unknown>) : {};
  const name = record["confirmName"];
  if (typeof name !== "string" || name.length < 1 || name.length > 200) {
    throw new HttpError(400, "BAD_REQUEST", "confirmName must be the project name");
  }
  return name;
}

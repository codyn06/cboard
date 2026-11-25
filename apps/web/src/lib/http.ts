import type { OperationEnvelope, Receipt } from "@cboard/contracts";
import type { ParseIssue, Rec, RelationshipRevision, SnapshotStructure } from "./model.js";

export interface Session {
  principal_id: string;
  session_id: string;
  expires_at: string;
  csrf_token: string;
  /** Present for Supabase accounts (#29); null for development sessions. */
  email?: string | null;
  /** The person's chosen name; null until they set one. */
  display_name?: string | null;
}

/** Public sign-in settings (GET /v1/auth/config); null when Supabase sign-in is off. */
export interface AuthConfig {
  supabase_url: string;
  publishable_key: string;
  email_signin: boolean;
  dev_login: boolean;
}

export type MemberRole = "owner" | "admin" | "editor" | "viewer";
export type TokenScope =
  "graph:read" | "graph:contribute" | "graph:context" | "board:read" | "board:write";
export interface AccessToken {
  id: string;
  label: string;
  scopes: TokenScope[];
  created_at: string;
  expires_at: string;
  revoked_at: string | null;
  status: "active" | "expired" | "revoked";
}
export interface Members {
  your_role: MemberRole;
  members: {
    user_id: string;
    role: MemberRole;
    email: string | null;
    display_name?: string | null;
  }[];
  invitations: {
    id: string;
    email: string;
    role: MemberRole;
    created_at: string;
    expires_at: string;
  }[];
}

/** An MCP client connected through OAuth (#34). */
export interface OAuthConnection {
  id: string;
  client_id: string;
  client_name: string;
  project_id: string;
  project_title: string;
  scopes: TokenScope[];
  created_at: string;
  expires_at: string;
  revoked_at: string | null;
  status: "active" | "expired" | "revoked";
}

export interface DeviceProject {
  id: string;
  title: string;
  role: MemberRole;
}
export interface DeviceLookup {
  user_code: string;
  status: "pending" | "approved" | "denied" | "consumed" | "expired";
  expires_at: string;
}

export type JournalSide = "human" | "ai";
export const JOURNAL_KINDS = ["did", "plan", "idea", "note"] as const;
export type JournalKind = (typeof JOURNAL_KINDS)[number];
/** Mirrors packages/api journal limits (title, body, tags). */
export const JOURNAL_LIMITS = { title: 200, body: 20000, tags: 10, tag: 40 } as const;
export interface JournalEntry {
  id: string;
  project_id: string;
  journal: JournalSide;
  /** User id for people, agent client id for agents. */
  author_id: string;
  author_kind: "human" | "agent";
  kind: JournalKind;
  title: string;
  body_md: string;
  tags: string[];
  done_at: string | null;
  created_at: string;
  updated_at: string;
}

export const CSRF_HEADER = "x-cboard-csrf";

export type ProjectVisibility = "private" | "public";

export interface ProjectSummary {
  id: string;
  title: string;
  visibility: string;
  readContext: boolean;
  /** Owner of the project (only the owner may archive, restore or delete it). */
  owner_id: string;
  /** Archived projects stay readable for members and refuse every write (#92). */
  archived: boolean;
}

/** A refusal or failure that carries no usable receipt. */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "ApiError";
  }
}

export type OpResult =
  /** The server answered with a receipt (any outcome). */
  | { kind: "receipt"; status: number; receipt: Receipt }
  /** Refused before the operation ran (no session, not a member, CSRF, cross-site). */
  | { kind: "refused"; status: number; code: string; message: string }
  /** Outcome unknown or transient: resend the SAME envelope (same idempotency key). */
  | { kind: "transport_error"; message: string };

export interface IngestResponse {
  http: number;
  body: { status: string } & Record<string, unknown>;
}

export type IngestAttempt =
  ({ kind: "response" } & IngestResponse) | { kind: "transport_error"; message: string };

export type ReadSlug =
  | "sources"
  | "snapshots"
  | "excerpts"
  | "claims"
  | "claim-revisions"
  | "relationships"
  | "reviews"
  | "boards";

const describe = (error: unknown): string =>
  error instanceof Error ? error.message : String(error);

async function json(response: Response): Promise<unknown> {
  const text = await response.text();
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return null;
  }
}

function errorOf(status: number, body: unknown): ApiError {
  const error = (body as { error?: { code?: unknown; message?: unknown } } | null)?.error;
  return new ApiError(
    status,
    typeof error?.code === "string" ? error.code : "HTTP_ERROR",
    typeof error?.message === "string" ? error.message : `request failed (${String(status)})`,
  );
}

function ingestAttempt(status: number, body: unknown): IngestAttempt {
  if (typeof body === "object" && body !== null && "status" in body) {
    return { kind: "response", http: status, body: body as IngestResponse["body"] };
  }
  const error = errorOf(status, body);
  return {
    kind: "response",
    http: status,
    body: { status: "rejected", code: error.code, message: error.message },
  };
}

/**
 * The browser's whole view of the API. Identity is the HttpOnly session cookie only; the CSRF
 * token is sent on every POST. Nothing here chooses a principal.
 */
export class ApiClient {
  csrf: string | null = null;

  constructor(
    private readonly baseUrl = "",
    private readonly doFetch: typeof fetch = (...args) => fetch(...args),
  ) {}

  private async get(path: string): Promise<{ status: number; body: unknown }> {
    const response = await this.doFetch(`${this.baseUrl}${path}`, { credentials: "same-origin" });
    return { status: response.status, body: await json(response) };
  }

  private async getOk<T>(path: string): Promise<T> {
    const { status, body } = await this.get(path);
    if (status !== 200) throw errorOf(status, body);
    return body as T;
  }

  private post(path: string, body: BodyInit, headers: Record<string, string>): Promise<Response> {
    return this.doFetch(`${this.baseUrl}${path}`, {
      method: "POST",
      credentials: "same-origin",
      headers: { ...headers, ...(this.csrf === null ? {} : { [CSRF_HEADER]: this.csrf }) },
      body,
    });
  }

  /** Development-only minting (packages/api README); there is no production login yet. */
  async devLogin(principalId: string, mintToken: string): Promise<Session> {
    const response = await this.post(
      "/v1/dev/session",
      JSON.stringify({ principal_id: principalId }),
      {
        "content-type": "application/json",
        "x-cboard-dev-mint-token": mintToken,
      },
    );
    const body = await json(response);
    if (response.status !== 201) throw errorOf(response.status, body);
    const session = body as Session;
    this.csrf = session.csrf_token;
    return session;
  }

  /** The current session, or null when there is none. */
  async session(): Promise<Session | null> {
    const { status, body } = await this.get("/v1/session");
    if (status === 401) return null;
    if (status !== 200) throw errorOf(status, body);
    const session = body as Session;
    this.csrf = session.csrf_token;
    return session;
  }

  /** Supabase sign-in settings, or null when the server has none (development). */
  async authConfig(): Promise<AuthConfig | null> {
    const { status, body } = await this.get("/v1/auth/config");
    if (status === 404) return null;
    if (status !== 200) throw errorOf(status, body);
    return body as AuthConfig;
  }

  /** Exchanges a Supabase access token for the cboard session cookie (invite-only). */
  async exchange(accessToken: string): Promise<Session> {
    const response = await this.post(
      "/v1/auth/session",
      JSON.stringify({ access_token: accessToken }),
      { "content-type": "application/json" },
    );
    const body = await json(response);
    if (response.status !== 201) throw errorOf(response.status, body);
    const session = body as Session;
    this.csrf = session.csrf_token;
    return session;
  }

  /** Projects the viewer can read (members, plus public ones). */
  async listProjects(): Promise<ProjectSummary[]> {
    const { status, body } = await this.get("/v1/graph/projects");
    if (status !== 200) throw new Error(`Projects could not be loaded (${String(status)}).`);
    return (body as { projects: ProjectSummary[] }).projects;
  }

  /** Creates a project the signed-in person owns (#77). */
  createProject(input: {
    title: string;
    visibility: ProjectVisibility;
  }): Promise<{ id: string; title: string; visibility: ProjectVisibility }> {
    return this.postOk("/v1/projects", input);
  }

  /** Projects a device login may be approved for (#132): the viewer's memberships with roles. */
  async deviceProjects(): Promise<DeviceProject[]> {
    return (await this.getOk<{ projects: DeviceProject[] }>("/v1/device/projects")).projects;
  }

  createDeviceProject(input: {
    title: string;
    visibility?: ProjectVisibility;
  }): Promise<{ id: string; title: string; visibility: ProjectVisibility }> {
    return this.postOk("/v1/device/projects", input);
  }

  deviceLookup(userCode: string): Promise<DeviceLookup> {
    return this.postOk("/v1/device/lookup", { user_code: userCode });
  }

  deviceApprove(input: {
    user_code: string;
    project_id: string;
    days: number;
    scopes: TokenScope[];
  }): Promise<{ project_id: string; scopes: TokenScope[]; expires_at: string }> {
    return this.postOk("/v1/device/approve", input);
  }

  async deviceDeny(userCode: string): Promise<void> {
    await this.postOk("/v1/device/deny", { user_code: userCode });
  }

  /** The person's OAuth connections, or null when the server has MCP OAuth off (404). */
  async oauthConnections(): Promise<OAuthConnection[] | null> {
    const { status, body } = await this.get("/v1/oauth/grants");
    if (status === 404) return null;
    if (status !== 200) throw errorOf(status, body);
    return (body as { grants: OAuthConnection[] }).grants;
  }

  createOAuthConnection(input: {
    client_id: string;
    client_name: string;
    project_id: string;
    scopes: TokenScope[];
  }): Promise<{ id: string; expires_at: string }> {
    return this.postOk("/v1/oauth/grants", input);
  }

  async revokeOAuthConnection(id: string): Promise<void> {
    await this.postOk(`/v1/oauth/grants/${encodeURIComponent(id)}/revoke`);
  }

  members(project: string): Promise<Members> {
    return this.getOk(`/v1/projects/${encodeURIComponent(project)}/members`);
  }

  /** Renames a project; owner or admin, not while archived. Returns the stored title. */
  async renameProject(project: string, title: string): Promise<string> {
    const { title: stored } = await this.postOk<{ title: string }>(
      `/v1/projects/${encodeURIComponent(project)}/rename`,
      { title },
    );
    return stored;
  }

  /** Switches a project between private and public; owner only, not while archived. */
  async setProjectVisibility(
    project: string,
    visibility: ProjectVisibility,
  ): Promise<ProjectVisibility> {
    const { visibility: stored } = await this.postOk<{ visibility: ProjectVisibility }>(
      `/v1/projects/${encodeURIComponent(project)}/visibility`,
      { visibility },
    );
    return stored;
  }

  /** Changes the signed-in person's own display name. Returns the stored name. */
  async setDisplayName(displayName: string): Promise<string> {
    const { display_name: stored } = await this.postOk<{ display_name: string }>(
      "/v1/account/display-name",
      { display_name: displayName },
    );
    return stored;
  }

  /** Archives a project the signed-in person owns: it becomes read-only (#92). */
  async archiveProject(project: string): Promise<void> {
    await this.postOk(`/v1/projects/${encodeURIComponent(project)}/archive`);
  }

  async restoreProject(project: string): Promise<void> {
    await this.postOk(`/v1/projects/${encodeURIComponent(project)}/restore`);
  }

  /** Permanently deletes an archived project; the server checks the exact name (#92). */
  async deleteProject(project: string, confirmName: string): Promise<void> {
    const response = await this.doFetch(
      `${this.baseUrl}/v1/projects/${encodeURIComponent(project)}`,
      {
        method: "DELETE",
        credentials: "same-origin",
        headers: {
          "content-type": "application/json",
          ...(this.csrf === null ? {} : { [CSRF_HEADER]: this.csrf }),
        },
        body: JSON.stringify({ confirmName }),
      },
    );
    const parsed = await json(response);
    if (response.status !== 200) throw errorOf(response.status, parsed);
  }

  private async postOk<T>(path: string, body: unknown = {}): Promise<T> {
    const response = await this.post(path, JSON.stringify(body), {
      "content-type": "application/json",
    });
    const parsed = await json(response);
    if (response.status !== 200 && response.status !== 201) throw errorOf(response.status, parsed);
    return parsed as T;
  }

  invite(
    project: string,
    email: string,
    role: Exclude<MemberRole, "owner">,
  ): Promise<{
    invitation: Members["invitations"][number];
    /** Supabase account for the address: created now, already there, or not managed here. */
    account: "created" | "exists" | "unmanaged";
  }> {
    return this.postOk(`/v1/projects/${project}/invitations`, { email, role });
  }

  async revokeInvitation(project: string, invitation: string): Promise<void> {
    await this.postOk(`/v1/projects/${project}/invitations/${invitation}/revoke`);
  }

  async setMemberRole(
    project: string,
    user: string,
    role: Exclude<MemberRole, "owner">,
  ): Promise<void> {
    await this.postOk(`/v1/projects/${project}/members/${user}/role`, { role });
  }

  async removeMember(project: string, user: string): Promise<void> {
    await this.postOk(`/v1/projects/${project}/members/${user}/remove`);
  }

  /** The signed-in member's own personal access tokens for a project (#33). */
  accessTokens(project: string): Promise<{ your_role: MemberRole; tokens: AccessToken[] }> {
    return this.getOk(`/v1/projects/${encodeURIComponent(project)}/tokens`);
  }

  /** Issues a token; the secret is in the response only, never again. */
  issueAccessToken(
    project: string,
    input: { label: string; scopes: TokenScope[]; days: number },
  ): Promise<Omit<AccessToken, "status" | "revoked_at"> & { token: string }> {
    return this.postOk(`/v1/projects/${encodeURIComponent(project)}/tokens`, input);
  }

  async revokeAccessToken(project: string, token: string): Promise<void> {
    await this.postOk(
      `/v1/projects/${encodeURIComponent(project)}/tokens/${encodeURIComponent(token)}/revoke`,
    );
  }

  /** One page of a project's journal, newest first; `next_cursor` is null on the last page. */
  journalList(
    project: string,
    query: { journal: JournalSide; kind?: JournalKind; cursor?: string; limit?: number },
  ): Promise<{ entries: JournalEntry[]; next_cursor: string | null }> {
    const params = new URLSearchParams({ journal: query.journal });
    if (query.kind) params.set("kind", query.kind);
    if (query.cursor) params.set("cursor", query.cursor);
    if (query.limit) params.set("limit", String(query.limit));
    return this.getOk(`/v1/projects/${encodeURIComponent(project)}/journal?${params.toString()}`);
  }

  journalCreate(
    project: string,
    input: { kind: JournalKind; title: string; body_md: string; tags: string[] },
  ): Promise<JournalEntry> {
    return this.postOk(`/v1/projects/${encodeURIComponent(project)}/journal`, input);
  }

  journalUpdate(
    project: string,
    entry: string,
    patch: { title: string; body_md: string; tags: string[] },
  ): Promise<JournalEntry> {
    return this.sendOk("PATCH", this.journalPath(project, entry), patch);
  }

  /** "Deletes" by archiving: the entry is hidden from every list afterwards. */
  async journalDelete(project: string, entry: string): Promise<void> {
    await this.sendOk("DELETE", this.journalPath(project, entry));
  }

  journalSetDone(project: string, entry: string, done: boolean): Promise<JournalEntry> {
    return this.postOk(`${this.journalPath(project, entry)}/done`, { done });
  }

  /** Publish gate (#192): marks one hand-written node public or members-only. */
  setNodePublic(
    project: string,
    node: string,
    value: boolean,
  ): Promise<{ id: string; public: boolean }> {
    return this.sendOk(
      "PUT",
      `/v1/projects/${encodeURIComponent(project)}/nodes/${encodeURIComponent(node)}/visibility`,
      { public: value },
    );
  }

  private journalPath(project: string, entry: string): string {
    return `/v1/projects/${encodeURIComponent(project)}/journal/${encodeURIComponent(entry)}`;
  }

  /** PATCH and DELETE with the session cookie and the CSRF token, like every other write. */
  private async sendOk<T>(
    method: "PATCH" | "PUT" | "DELETE",
    path: string,
    body?: unknown,
  ): Promise<T> {
    const response = await this.doFetch(`${this.baseUrl}${path}`, {
      method,
      credentials: "same-origin",
      headers: {
        ...(body === undefined ? {} : { "content-type": "application/json" }),
        ...(this.csrf === null ? {} : { [CSRF_HEADER]: this.csrf }),
      },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    });
    const parsed = await json(response);
    if (response.status !== 200) throw errorOf(response.status, parsed);
    return parsed as T;
  }

  async logout(): Promise<void> {
    await this.post("/v1/session/logout", "{}", { "content-type": "application/json" });
    this.csrf = null;
  }

  async workspaces(): Promise<string[]> {
    return (await this.getOk<{ workspace_ids: string[] }>("/v1/workspaces")).workspace_ids;
  }

  /** Every record of a slug, following cursors (bounded). */
  async list<C>(
    workspace: string,
    slug: ReadSlug,
    filters: Record<string, string> = {},
  ): Promise<Rec<C>[]> {
    const out: Rec<C>[] = [];
    let after: string | null = null;
    for (let page = 0; page < 20; page++) {
      const query = new URLSearchParams({ limit: "500", ...filters });
      if (after !== null) query.set("after", after);
      const result: { records: Rec<C>[]; next_after: string | null } = await this.getOk(
        `/v1/workspaces/${workspace}/${slug}?${query.toString()}`,
      );
      out.push(...result.records);
      if (result.next_after === null) return out;
      after = result.next_after;
    }
    throw new ApiError(0, "TOO_MANY_PAGES", `${slug} has more than 20 pages`);
  }

  async record<C>(workspace: string, slug: ReadSlug, id: string): Promise<Rec<C>> {
    return (await this.getOk<{ record: Rec<C> }>(`/v1/workspaces/${workspace}/${slug}/${id}`))
      .record;
  }

  snapshotStructure(
    workspace: string,
    snapshotId: string,
  ): Promise<{ structure: SnapshotStructure | null; parse_issues: ParseIssue[] | null }> {
    return this.getOk(`/v1/workspaces/${workspace}/snapshots/${snapshotId}/structure`);
  }

  async relationshipHistory(
    workspace: string,
    relationshipId: string,
  ): Promise<RelationshipRevision[]> {
    return (
      await this.getOk<{ revisions: RelationshipRevision[] }>(
        `/v1/workspaces/${workspace}/relationships/${relationshipId}/history`,
      )
    ).revisions;
  }

  /** One operation. The envelope (and so its idempotency key) is the caller's, fixed per action. */
  async submit(envelope: OperationEnvelope): Promise<OpResult> {
    let response: Response;
    try {
      response = await this.post("/v1/operations", JSON.stringify(envelope), {
        "content-type": "application/json",
      });
    } catch (error) {
      return { kind: "transport_error", message: describe(error) };
    }
    const body = await json(response);
    // 5xx (including 503 SERIALIZATION_RETRY_EXHAUSTED, which stores no receipt): the same bytes retry.
    if (response.status >= 500) {
      return { kind: "transport_error", message: `server answered ${String(response.status)}` };
    }
    const receipt = (body as { receipt?: Receipt } | null)?.receipt;
    if (receipt) return { kind: "receipt", status: response.status, receipt };
    const error = errorOf(response.status, body);
    return { kind: "refused", status: error.status, code: error.code, message: error.message };
  }

  /** An ingest request exactly as given: ids and the client request id are never regenerated. */
  async ingest(workspace: string, route: "url" | "paste", fields: object): Promise<IngestAttempt> {
    try {
      const response = await this.post(
        `/v1/workspaces/${workspace}/ingest/${route}`,
        JSON.stringify(fields),
        { "content-type": "application/json" },
      );
      return ingestAttempt(response.status, await json(response));
    } catch (error) {
      return { kind: "transport_error", message: describe(error) };
    }
  }

  /** Upload sends raw bytes with metadata in headers; a retry sends identical bytes and ids. */
  async upload(
    workspace: string,
    file: { bytes: ArrayBuffer; filename: string; mediaType: string },
    ids: Record<string, string>,
  ): Promise<IngestAttempt> {
    try {
      const response = await this.post(`/v1/workspaces/${workspace}/ingest/upload`, file.bytes, {
        "content-type": file.mediaType,
        "x-cboard-client-request-id": ids["client_request_id"] ?? "",
        "x-cboard-operation-id": ids["operation_id"] ?? "",
        "x-cboard-source-id": ids["source_id"] ?? "",
        "x-cboard-snapshot-id": ids["snapshot_id"] ?? "",
        "x-cboard-filename": encodeURIComponent(file.filename),
      });
      return ingestAttempt(response.status, await json(response));
    } catch (error) {
      return { kind: "transport_error", message: describe(error) };
    }
  }
}

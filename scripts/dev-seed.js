/* global process, console */
import { existsSync } from "node:fs";
import { loadEnvFile } from "node:process";
import { createHash, randomBytes } from "node:crypto";
import pg from "pg";
import { newId } from "../packages/contracts/dist/index.js";

if (existsSync(".env")) loadEnvFile(".env");
// Reserved UUIDv7 namespace, shared with the startup README.
const ids = {
  owner: "019a4000-0000-7000-8000-000000000001",
  editor: "019a4000-0000-7000-8000-000000000002",
  viewer: "019a4000-0000-7000-8000-000000000003",
  private: "019a4000-0000-7000-8000-000000000011",
  public: "019a4000-0000-7000-8000-000000000012",
  client: "019a4000-0000-7000-8000-000000000021",
  grant: "019a4000-0000-7000-8000-000000000022",
};
async function main() {
  const connectionString = process.env.CBOARD_PG_OWNER_URL;
  if (!connectionString) throw new Error("CBOARD_PG_OWNER_URL is required");
  const pool = new pg.Pool({ connectionString, connectionTimeoutMillis: 5000 });
  const token = `cbp_${randomBytes(32).toString("base64url")}`;
  let client;
  try {
    client = await pool.connect();
    await client.query("BEGIN");
    // Serialize reruns so checking the reserved IDs and creating them is atomic.
    await client.query("SELECT pg_advisory_xact_lock(5394, 1)");
    // Account rows for the dev users, so account-backed actions (e.g. creating a project, #77)
    // work under dev login as they do after hosted sign-in.
    for (const role of ["owner", "editor", "viewer"]) {
      await client.query(
        "INSERT INTO users(id,email,display_name) VALUES($1,$2,$3) ON CONFLICT(id) DO NOTHING",
        [ids[role], `${role}@dev.cboard.local`, `Dev ${role}`],
      );
    }
    for (const visibility of ["private", "public"]) {
      const id = ids[visibility];
      const title = visibility === "private" ? "cboard" : "cboard dev public";
      const existing = await client.query("SELECT title, owner_id FROM projects WHERE id=$1", [id]);
      if (
        existing.rowCount &&
        (existing.rows[0].title !== title || existing.rows[0].owner_id !== ids.owner)
      ) {
        throw new Error("Reserved dev project ID belongs to unrelated data");
      }
      await client.query(
        "INSERT INTO projects(id,title,visibility,owner_id) VALUES($1,$2,$3,$4) ON CONFLICT(id) DO NOTHING",
        [id, title, visibility, ids.owner],
      );
      for (const role of ["owner", "editor", "viewer"]) {
        await client.query(
          "INSERT INTO project_members(project_id,user_id,role) VALUES($1,$2,$3) ON CONFLICT(project_id,user_id) DO NOTHING",
          [id, ids[role], role],
        );
        await client.query(
          "INSERT INTO workspace_members(workspace_id,principal_id,kind) VALUES($1,$2,'human') ON CONFLICT(workspace_id,principal_id) DO NOTHING",
          [id, ids[role]],
        );
      }
    }
    const existingClient = await client.query(
      "SELECT user_id,label FROM agent_clients WHERE id=$1",
      [ids.client],
    );
    if (
      existingClient.rowCount &&
      (existingClient.rows[0].user_id !== ids.owner ||
        existingClient.rows[0].label !== "cboard dev agent")
    ) {
      throw new Error("Reserved dev client ID belongs to unrelated data");
    }
    await client.query(
      "INSERT INTO agent_clients(id,user_id,label) VALUES($1,$2,$3) ON CONFLICT(id) DO NOTHING",
      [ids.client, ids.owner, "cboard dev agent"],
    );
    const existingGrant = await client.query(
      "SELECT client_id,project_id,user_id FROM agent_grants WHERE id=$1",
      [ids.grant],
    );
    if (
      existingGrant.rowCount &&
      (existingGrant.rows[0].client_id !== ids.client ||
        existingGrant.rows[0].project_id !== ids.private ||
        existingGrant.rows[0].user_id !== ids.owner)
    ) {
      throw new Error("Reserved dev grant ID belongs to unrelated data");
    }
    await client.query(
      "INSERT INTO agent_grants(id,client_id,project_id,user_id,scopes) VALUES($1,$2,$3,$4,$5) ON CONFLICT(id) DO NOTHING",
      [
        ids.grant,
        ids.client,
        ids.private,
        ids.owner,
        ["graph:read", "graph:contribute", "graph:context"],
      ],
    );
    const grant = await client.query("SELECT revoked_at FROM agent_grants WHERE id=$1", [
      ids.grant,
    ]);
    if (grant.rows[0].revoked_at !== null)
      throw new Error("Dev grant was revoked; seed will not reactivate it");
    await client.query(
      "INSERT INTO access_tokens(id,grant_id,token_hash,expires_at) VALUES($1,$2,$3,now()+interval '30 days')",
      [newId(), ids.grant, createHash("sha256").update(token).digest("hex")],
    );
    await client.query("COMMIT");
    console.log("New dev PAT (shown once; expires in 30 days):", token);
    console.log(
      "Existing tokens and revoked memberships are preserved. Each rerun issues one new PAT.",
    );
    console.log("Private project:", ids.private, "Public project:", ids.public);
    for (const role of ["owner", "editor", "viewer"]) {
      console.log(role + " principal_id:", ids[role]);
      console.log(
        role + " sign-in:",
        `${process.env.CBOARD_WEB_ORIGIN ?? "http://127.0.0.1:5393"}/?principal_id=${ids[role]}`,
      );
    }
    console.log(
      'Mint a browser session: POST http://127.0.0.1:5393/v1/dev/session with Content-Type: application/json, x-cboard-dev-mint-token: <CBOARD_API_DEV_MINT_TOKEN>, body {"principal_id":"<ID above>"}. Save Set-Cookie and csrf_token; mutations use x-cboard-csrf.',
    );
  } catch {
    if (client) await client.query("ROLLBACK").catch(() => {});
    throw new Error("Dev seed failed; check owner connection, migrations and reserved dev IDs");
  } finally {
    client?.release();
    await pool.end();
  }
}
void main().catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});

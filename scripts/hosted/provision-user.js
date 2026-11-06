/* global process, console */
// Binds an email address to a cboard user id, so that person's first Supabase sign-in maps to
// that account without an invitation (#29). Used for the owner of a hosted database: projects
// copied from local keep their owner's user id, and the owner signs in with this email.
//   node scripts/hosted/provision-user.js --email <address> [--user-id <uuidv7>]
// Needs CBOARD_PG_OWNER_URL (migrator credentials) and `npx tsc -b`. Prints no secrets.
// Without --user-id a new id is generated. An email that already exists is left unchanged.
import pg from "pg";
import { maskUrl } from "../supabase/lib.js";

function arg(name) {
  const index = process.argv.indexOf(`--${name}`);
  return index > 0 ? process.argv[index + 1] : undefined;
}

async function main() {
  const url = process.env.CBOARD_PG_OWNER_URL;
  if (!url) throw new Error("CBOARD_PG_OWNER_URL (migrator credentials) is required");
  const email = arg("email")?.trim().toLowerCase();
  if (!email || !/^[^@\s]+@[^@\s]+$/.test(email)) throw new Error("--email <address> is required");
  const { newId, isUuidV7 } = await import("../../packages/contracts/dist/index.js").catch(() => {
    throw new Error("packages/contracts/dist is missing; run `npx tsc -b` first");
  });
  const id = arg("user-id") ?? newId();
  if (!isUuidV7(id)) throw new Error("--user-id must be a UUIDv7");
  console.log(`database: ${maskUrl(url)}`);
  const pool = new pg.Pool({ connectionString: url, max: 1 });
  try {
    const inserted = await pool.query(
      "INSERT INTO users(id, email) VALUES ($1, $2) ON CONFLICT DO NOTHING RETURNING id",
      [id, email],
    );
    if (inserted.rowCount === 1) {
      console.log(`provisioned ${email} as user ${id}`);
      return;
    }
    const existing = await pool.query("SELECT id FROM users WHERE email = $1", [email]);
    const current = existing.rows[0]?.id;
    if (current === undefined) throw new Error(`user id ${id} already belongs to another email`);
    console.log(`${email} already exists as user ${current}; nothing changed`);
  } finally {
    await pool.end();
  }
}

main().catch((error) => {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
});

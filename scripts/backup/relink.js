/* global console */
// Owner-run relink (#51), after restoring a backup into a NEW Supabase project:
//   npm run backup:relink -- --url <cboard_migrator URL> --yes
// The backup holds the cboard database only, not Supabase Auth, so users sign in with a new
// Supabase `sub` and cboard_sign_in refuses them (their email already has a 'supabase' identity).
// This deletes every 'supabase' row in auth_identities, in one transaction. Users, memberships and
// data stay; each user's next sign-in links the new identity. The URL is never printed.
import { parseArgs } from "node:util";
import pg from "pg";
import { runCli } from "../supabase/run-migration.js";
import { relinkIdentities } from "./lib.js";

await runCli("backup:relink", async () => {
  const { values } = parseArgs({
    options: { url: { type: "string" }, yes: { type: "boolean", default: false } },
  });
  const url = values.url;
  if (!url) {
    throw new Error("usage: npm run backup:relink -- --url <cboard_migrator URL> --yes");
  }
  if (!values.yes) {
    throw new Error(
      "refusing without --yes. This deletes every 'supabase' row in auth_identities (users, " +
        "memberships and data stay) so each user can sign in again with their new Supabase id. " +
        "Run it only after restoring into a new Supabase project.",
    );
  }
  const client = new pg.Client({ connectionString: url });
  await client.connect();
  try {
    const cleared = await relinkIdentities(client);
    console.log(`relink: ${cleared} identities cleared; users sign in again to re-link`);
  } finally {
    await client.end().catch(() => undefined);
  }
});

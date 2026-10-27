import { execFileSync, spawn } from "node:child_process";
import { closeSync, existsSync, mkdtempSync, openSync, readFileSync, rmSync } from "node:fs";
import net from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import { fileURLToPath, URL } from "node:url";
import pg from "pg";

const root = fileURLToPath(new URL("../", import.meta.url));
const bin = process.env.CBOARD_PG_BIN;
if (!bin) throw new Error("CBOARD_PG_BIN must name the directory containing initdb and pg_ctl");
const executable = (name) => path.join(bin, `${name}${process.platform === "win32" ? ".exe" : ""}`);
for (const name of ["initdb", "pg_ctl"]) {
  if (!existsSync(executable(name))) throw new Error(`${name} is not available in CBOARD_PG_BIN`);
}
const npmCli = process.env.npm_execpath;
if (!npmCli) throw new Error("invoke this runner with npm run test:isolated");

// This directory did not exist before this process. Never accept an external data directory.
const temporary = mkdtempSync(path.join(tmpdir(), "cboard-pg-isolated-"));
const data = path.join(temporary, "data");
const log = path.join(temporary, "postgres.log");
const adminName = "cboard_isolated_admin";
let started = false;
function command(name, args) {
  // A Windows postmaster can inherit pipe handles and keep execFileSync waiting
  // after pg_ctl exits. File-backed output avoids waiting for those pipes' EOF.
  const output = openSync(path.join(temporary, "commands.log"), "a");
  try {
    process.stdout.write(`Disposable PostgreSQL: ${name} ${args.at(-1)}\n`);
    execFileSync(executable(name), args, { stdio: ["ignore", output, output], windowsHide: true });
  } finally {
    closeSync(output);
  }
}

function removeTemporary() {
  if (
    path.dirname(path.resolve(temporary)) !== path.resolve(tmpdir()) ||
    !path.basename(temporary).startsWith("cboard-pg-isolated-")
  ) {
    throw new Error("refusing cleanup outside the disposable instance directory");
  }
  rmSync(temporary, { recursive: true });
}

try {
  const port = await new Promise((resolve, reject) => {
    const socket = net.createServer();
    socket.on("error", reject);
    socket.listen(0, "127.0.0.1", () => {
      const address = socket.address();
      if (!address || typeof address === "string") {
        socket.close();
        reject(new Error("cannot reserve a disposable PostgreSQL port"));
        return;
      }
      socket.close((error) => (error ? reject(error) : resolve(address.port)));
    });
  });
  command("initdb", ["-D", data, "-U", adminName, "--auth=trust", "--no-locale", "-E", "UTF8"]);
  if (!existsSync(path.join(data, "PG_VERSION"))) {
    throw new Error("initdb did not create a disposable cluster");
  }
  // -D always refers to the freshly initialized directory; no shared server is contacted.
  command("pg_ctl", ["-D", data, "-l", log, "-o", `-h 127.0.0.1 -p ${port}`, "-w", "start"]);
  started = true;
  const url = (user) => `postgres://${user}@127.0.0.1:${port}/postgres`;
  const admin = new pg.Pool({ connectionString: url(adminName), max: 1 });
  try {
    const actual = await admin.query("SHOW data_directory");
    if (path.resolve(actual.rows[0].data_directory) !== path.resolve(data)) {
      throw new Error(
        "refusing role provisioning: connected cluster is not the fresh disposable instance",
      );
    }
    // Role mutation belongs only to this isolated instance, before normal test setup runs.
    await admin.query(
      "CREATE ROLE cboard_migrator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS",
    );
    await admin.query(
      "CREATE ROLE cboard_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS NOINHERIT",
    );
    process.stdout.write(`Disposable PostgreSQL instance ready on 127.0.0.1:${port}\n`);
  } finally {
    await admin.end();
  }
  const code = await new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [npmCli, "test", ...process.argv.slice(2)], {
      cwd: root,
      windowsHide: true,
      stdio: "inherit",
      env: {
        ...process.env,
        CBOARD_PG_ADMIN_URL: url(adminName),
        CBOARD_PG_OWNER_URL: url("cboard_migrator"),
        CBOARD_PG_RUNTIME_URL: url("cboard_runtime"),
      },
    });
    child.once("error", reject);
    child.once("exit", (status, signal) =>
      signal ? reject(new Error(`tests ended by ${signal}`)) : resolve(status ?? 1),
    );
  });
  process.exitCode = code;
} catch (error) {
  if (existsSync(path.join(temporary, "commands.log"))) {
    process.stderr.write(readFileSync(path.join(temporary, "commands.log"), "utf8"));
  }
  if (existsSync(log)) process.stderr.write(readFileSync(log, "utf8"));
  throw error;
} finally {
  // Stop only the postmaster identified by our fresh data directory. Retain data on stop failure.
  if (started || existsSync(path.join(data, "postmaster.pid"))) {
    command("pg_ctl", ["-D", data, "-m", "fast", "-w", "stop"]);
  }
  removeTemporary();
}

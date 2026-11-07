import { execFileSync } from "node:child_process";
import { closeSync, existsSync, mkdtempSync, openSync, readFileSync, rmSync } from "node:fs";
import net from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import pg from "pg";

const WINDOWS_DEFAULT_BIN = "C:\\Program Files\\PostgreSQL\\17\\bin";

/** CBOARD_PG_BIN, or the standard Windows install when it exists; otherwise fail clearly. */
function postgresBin() {
  const bin =
    process.env.CBOARD_PG_BIN ||
    (process.platform === "win32" && existsSync(WINDOWS_DEFAULT_BIN) ? WINDOWS_DEFAULT_BIN : "");
  if (!bin) throw new Error("CBOARD_PG_BIN must name the directory containing initdb and pg_ctl");
  return bin;
}

/**
 * Starts a brand-new PostgreSQL instance in a directory that did not exist before this call,
 * creates the two login roles the tests expect (on this instance only), runs `run` with the
 * three connection URLs, then stops and removes only that instance. Never touches a shared
 * server, shared roles, or an external data directory.
 */
export async function withDisposablePostgres(label, run) {
  const bin = postgresBin();
  const executable = (name) =>
    path.join(bin, `${name}${process.platform === "win32" ? ".exe" : ""}`);
  for (const name of ["initdb", "pg_ctl"]) {
    if (!existsSync(executable(name))) {
      throw new Error(`${name} is not available in ${bin} (set CBOARD_PG_BIN)`);
    }
  }
  const prefix = `cboard-pg-${label}-`;
  const temporary = mkdtempSync(path.join(tmpdir(), prefix));
  const data = path.join(temporary, "data");
  const log = path.join(temporary, "postgres.log");
  const adminName = "cboard_isolated_admin";
  let started = false;
  const command = (name, args) => {
    // A Windows postmaster can inherit pipe handles and keep execFileSync waiting
    // after pg_ctl exits. File-backed output avoids waiting for those pipes' EOF.
    const output = openSync(path.join(temporary, "commands.log"), "a");
    try {
      process.stdout.write(`Disposable PostgreSQL: ${name} ${args.at(-1)}\n`);
      execFileSync(executable(name), args, {
        stdio: ["ignore", output, output],
        windowsHide: true,
      });
    } finally {
      closeSync(output);
    }
  };
  const removeTemporary = () => {
    if (
      path.dirname(path.resolve(temporary)) !== path.resolve(tmpdir()) ||
      !path.basename(temporary).startsWith(prefix)
    ) {
      throw new Error("refusing cleanup outside the disposable instance directory");
    }
    rmSync(temporary, { recursive: true });
  };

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
    // Unix-socket builds (e.g. Debian/PGDG) default to /var/run/postgresql, which an
    // unprivileged user cannot write: keep the socket inside the instance directory.
    const socketDir = process.platform === "win32" ? "" : ` -k '${temporary}'`;
    command("pg_ctl", [
      "-D",
      data,
      "-l",
      log,
      "-o",
      `-h 127.0.0.1 -p ${port}${socketDir}`,
      "-w",
      "start",
    ]);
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
    return await run({
      CBOARD_PG_ADMIN_URL: url(adminName),
      CBOARD_PG_OWNER_URL: url("cboard_migrator"),
      CBOARD_PG_RUNTIME_URL: url("cboard_runtime"),
    });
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
}

import { once } from "node:events";
import { setTimeout as delay } from "node:timers/promises";
import http from "node:http";
import type { AddressInfo } from "node:net";
import { FetchFailure, safeFetch, type FetchPolicy, type ResolvedAddress } from "@cboard/ingest";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

interface Seen {
  url: string;
  headers: http.IncomingHttpHeaders;
}

let server: http.Server;
let base: string;
let port: number;
const seen: Seen[] = [];
let routes: Record<string, (res: http.ServerResponse) => void> = {};

beforeAll(async () => {
  server = http.createServer((req, res) => {
    seen.push({ url: req.url ?? "", headers: req.headers });
    const handler = routes[req.url ?? ""];
    if (handler) handler(res);
    else {
      res.writeHead(404, { "content-type": "text/plain" });
      res.end("missing");
    }
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  port = (server.address() as AddressInfo).port;
  base = `http://127.0.0.1:${String(port)}`;
});
afterAll(() => {
  server.closeAllConnections();
  server.close();
});

const loopbackOnly: Partial<FetchPolicy> = { isAddressAllowed: (a) => a === "127.0.0.1" };
const html = (res: http.ServerResponse, body = "<p>ok</p>", type = "text/html; charset=utf-8") => {
  res.writeHead(200, { "content-type": type });
  res.end(body);
};
async function failure(promise: Promise<unknown>): Promise<FetchFailure> {
  try {
    await promise;
  } catch (error) {
    expect(error).toBeInstanceOf(FetchFailure);
    return error as FetchFailure;
  }
  throw new Error("expected the fetch to fail");
}

describe("SRC_fetch_protections", () => {
  it("fetches an allowed address and returns the body", async () => {
    routes = {
      "/ok": (res) => {
        html(res);
      },
    };
    const result = await safeFetch(`${base}/ok`, loopbackOnly);
    expect(result.body.toString()).toBe("<p>ok</p>");
    expect(result.contentType).toBe("text/html");
    expect(result.finalUrl).toBe(`${base}/ok`);
  });

  it("blocks loopback, private and metadata addresses by default (no request is sent)", async () => {
    seen.length = 0;
    const targets = [
      `${base}/ok`,
      "http://10.0.0.1/",
      "http://169.254.169.254/latest/meta-data/",
      "http://[::1]/",
      "http://2130706433/",
      "http://0x7f.1/",
      "http://localhost/",
    ];
    for (const target of targets) {
      expect((await failure(safeFetch(target))).code).toBe("FETCH_BLOCKED");
    }
    expect(seen).toHaveLength(0);
  });

  it("refuses non-http schemes", async () => {
    for (const target of ["file:///etc/passwd", "ftp://example.com/x", "gopher://example.com/"]) {
      expect((await failure(safeFetch(target, loopbackOnly))).code).toBe("FETCH_BLOCKED");
    }
  });

  it("revalidates each redirect hop and blocks a redirect to a disallowed address", async () => {
    routes = {
      "/start": (res) => {
        res.writeHead(302, { location: "/hop" });
        res.end();
      },
      "/hop": (res) => {
        res.writeHead(302, { location: "http://169.254.169.254/latest/meta-data/" });
        res.end();
      },
    };
    seen.length = 0;
    const error = await failure(safeFetch(`${base}/start`, loopbackOnly));
    expect(error.code).toBe("FETCH_BLOCKED");
    expect(seen.map((s) => s.url)).toEqual(["/start", "/hop"]);
  });

  it("follows allowed redirects, reports the final URL and enforces the hop limit", async () => {
    routes = {
      "/a": (res) => {
        res.writeHead(301, { location: "/b" });
        res.end();
      },
      "/b": (res) => {
        html(res, "<p>b</p>");
      },
      "/loop": (res) => {
        res.writeHead(302, { location: "/loop" });
        res.end();
      },
    };
    const ok = await safeFetch(`${base}/a`, loopbackOnly);
    expect(ok.finalUrl).toBe(`${base}/b`);
    const error = await failure(safeFetch(`${base}/loop`, { ...loopbackOnly, maxRedirects: 3 }));
    expect(error.code).toBe("FETCH_BLOCKED");
    expect(error.message).toMatch(/redirects/);
  });

  it("never sends URL credentials, never logs them, and refuses a credentialed redirect", async () => {
    routes = {
      "/c": (res) => {
        html(res);
      },
      "/r": (res) => {
        res.writeHead(302, { location: `http://evil:hunter2@127.0.0.1:${String(port)}/c` });
        res.end();
      },
    };
    seen.length = 0;
    await safeFetch(`http://alice:hunter2@127.0.0.1:${String(port)}/c`, loopbackOnly);
    expect(seen[0]?.headers.authorization).toBeUndefined();
    expect(JSON.stringify(seen)).not.toContain("hunter2");
    expect(JSON.stringify(seen)).not.toContain("alice");
    const error = await failure(safeFetch(`${base}/r`, loopbackOnly));
    expect(error.code).toBe("FETCH_BLOCKED");
    expect(`${error.message}${error.stack ?? ""}`).not.toContain("hunter2");
    const blocked = await failure(safeFetch("http://alice:hunter2@10.0.0.1/"));
    expect(`${blocked.message}${blocked.stack ?? ""}`).not.toContain("hunter2");
  });

  it("connects to the validated address: DNS rebinding after validation cannot redirect the socket", async () => {
    routes = {
      "/ok": (res) => {
        html(res);
      },
    };
    let calls = 0;
    const lookup = (): Promise<ResolvedAddress[]> => {
      calls++;
      return Promise.resolve([
        { address: calls === 1 ? "127.0.0.1" : "169.254.169.254", family: 4 },
      ]);
    };
    // rebind.invalid has no real DNS record: only the pinned address can make this succeed.
    const result = await safeFetch(`http://rebind.invalid:${String(port)}/ok`, {
      ...loopbackOnly,
      lookup,
    });
    expect(result.body.toString()).toBe("<p>ok</p>");
    expect(calls).toBe(1);
  });

  it("refuses a name when any resolved address is disallowed", async () => {
    const lookup = (): Promise<ResolvedAddress[]> =>
      Promise.resolve([
        { address: "93.184.216.34", family: 4 },
        { address: "127.0.0.1", family: 4 },
      ]);
    seen.length = 0;
    const error = await failure(safeFetch(`http://mixed.invalid:${String(port)}/ok`, { lookup }));
    expect(error.code).toBe("FETCH_BLOCKED");
    expect(seen).toHaveLength(0);
  });

  it("enforces the size limit on Content-Length and on streamed bodies", async () => {
    routes = {
      "/declared": (res) => {
        res.writeHead(200, { "content-type": "text/plain", "content-length": "5000" });
        res.end("x".repeat(5000));
      },
      "/chunked": (res) => {
        res.writeHead(200, { "content-type": "text/plain" });
        res.write("x".repeat(600));
        res.end("x".repeat(600));
      },
    };
    const declared = await failure(
      safeFetch(`${base}/declared`, { ...loopbackOnly, maxBytes: 1000 }),
    );
    expect(declared.code).toBe("FETCH_TOO_LARGE");
    const chunked = await failure(
      safeFetch(`${base}/chunked`, { ...loopbackOnly, maxBytes: 1000 }),
    );
    expect(chunked.code).toBe("FETCH_TOO_LARGE");
    const within = await safeFetch(`${base}/chunked`, { ...loopbackOnly, maxBytes: 1200 });
    expect(within.body).toHaveLength(1200);
  });

  it("times out a slow response", async () => {
    routes = {
      "/slow": (res) => {
        res.writeHead(200, { "content-type": "text/plain" });
        res.write("a");
      },
    };
    const error = await failure(safeFetch(`${base}/slow`, { ...loopbackOnly, timeoutMs: 150 }));
    expect(error.code).toBe("FETCH_TIMEOUT");
  });

  it("maps statuses and unsupported media to stored failure codes", async () => {
    routes = {
      "/gone": (res) => {
        res.writeHead(410);
        res.end();
      },
      "/pdf": (res) => {
        html(res, "%PDF", "application/pdf");
      },
      "/gz": (res) => {
        res.writeHead(200, { "content-type": "text/html", "content-encoding": "gzip" });
        res.end("zip");
      },
    };
    const gone = await failure(safeFetch(`${base}/gone`, loopbackOnly));
    expect([gone.code, gone.status]).toEqual(["FETCH_STATUS", 410]);
    expect((await failure(safeFetch(`${base}/pdf`, loopbackOnly))).code).toBe("UNSUPPORTED_MEDIA");
    expect((await failure(safeFetch(`${base}/gz`, loopbackOnly))).code).toBe("UNSUPPORTED_MEDIA");
  });
});

describe("SRC_fetch_blocked_forms_never_reach_a_socket", () => {
  it.each([
    "http://[::ffff:7f00:1]/",
    "http://[::ffff:127.0.0.1]/",
    "http://[64:ff9b::7f00:1]/",
    "http://[2002:7f00:1::]/",
    "http://[2001::1]/",
    "http://[fc00::1]/",
    "http://0177.0.0.1/",
    "http://0x7f000001/",
    "http://127.1/",
    "http://017700000001/",
    "http://%31%32%37.0.0.1/",
    "http://127%2e0.0.1/",
    "http://１２７.0.0.1/",
    "http://user:pw@127.0.0.1/",
    "http://example.com@127.0.0.1/",
    "http://localhost./",
    "http://LOCALHOST/",
    "http://metadata.google.internal/",
    "http://169.254.169.254./",
  ])("refuses %s before connecting", async (target) => {
    seen.length = 0;
    const error = await failure(safeFetch(target));
    expect(error.code).toBe("FETCH_BLOCKED");
    expect(seen).toHaveLength(0);
  });

  it("refuses resolver answers that smuggle a private address in another notation", async () => {
    seen.length = 0;
    for (const address of [
      "::ffff:7f00:1",
      "::ffff:8.8.8.8",
      "0x7f.1",
      "127.1",
      "0177.0.0.1",
      "127.0.0.1%eth0",
      "localhost",
      "",
    ]) {
      const lookup = (): Promise<ResolvedAddress[]> => Promise.resolve([{ address, family: 4 }]);
      const error = await failure(
        safeFetch(`http://smuggle.invalid:${String(port)}/ok`, { lookup }),
      );
      expect(error.code).toBe("FETCH_BLOCKED");
    }
    expect(seen).toHaveLength(0);
  });
});

describe("SRC_fetch_pinned_connection", () => {
  const html200 = (res: http.ServerResponse): void => {
    html(res);
  };

  it("resolves once per hop and connects to the address it validated on every hop", async () => {
    routes = {
      "/start": (res) => {
        res.writeHead(302, { location: `http://second.invalid:${String(port)}/end` });
        res.end();
      },
      "/end": html200,
    };
    const calls: string[] = [];
    const lookup = (name: string): Promise<ResolvedAddress[]> => {
      calls.push(name);
      const first = calls.filter((c) => c === name).length === 1;
      return Promise.resolve([{ address: first ? "127.0.0.1" : "10.0.0.1", family: 4 }]);
    };
    seen.length = 0;
    const result = await safeFetch(`http://first.invalid:${String(port)}/start`, {
      ...loopbackOnly,
      lookup,
    });
    expect(result.finalUrl).toBe(`http://second.invalid:${String(port)}/end`);
    expect(calls).toEqual(["first.invalid", "second.invalid"]);
    expect(seen.map((s) => s.headers.host)).toEqual([
      `first.invalid:${String(port)}`,
      `second.invalid:${String(port)}`,
    ]);
  });

  it("a hop whose name now resolves to a private address is refused after the first hop was served", async () => {
    routes = {
      "/start": (res) => {
        res.writeHead(302, { location: `http://rebound.invalid:${String(port)}/end` });
        res.end();
      },
      "/end": html200,
    };
    const lookup = (name: string): Promise<ResolvedAddress[]> =>
      Promise.resolve([
        { address: name === "rebound.invalid" ? "10.0.0.5" : "127.0.0.1", family: 4 },
      ]);
    seen.length = 0;
    const error = await failure(
      safeFetch(`http://fine.invalid:${String(port)}/start`, { ...loopbackOnly, lookup }),
    );
    expect(error.code).toBe("FETCH_BLOCKED");
    expect(seen.map((s) => s.url)).toEqual(["/start"]);
  });

  it("tries the next validated address when one refuses the connection", async () => {
    routes = { "/ok": html200 };
    const lookup = (): Promise<ResolvedAddress[]> =>
      Promise.resolve([
        { address: "::1", family: 6 },
        { address: "127.0.0.1", family: 4 },
      ]);
    const result = await safeFetch(`http://dual.invalid:${String(port)}/ok`, {
      lookup,
      isAddressAllowed: (a) => a === "::1" || a === "127.0.0.1",
    });
    expect(result.body.toString()).toBe("<p>ok</p>");
  });

  it("connects to a bracketed IPv6 literal by the literal address", async (ctx) => {
    const v6 = http.createServer((_req, res) => {
      html(res, "<p>v6</p>");
    });
    v6.listen(0, "::1");
    try {
      await once(v6, "listening");
    } catch {
      ctx.skip();
      return;
    }
    try {
      const v6port = (v6.address() as AddressInfo).port;
      const result = await safeFetch(`http://[::1]:${String(v6port)}/`, {
        isAddressAllowed: (a) => a === "::1",
      });
      expect(result.body.toString()).toBe("<p>v6</p>");
    } finally {
      v6.closeAllConnections();
      v6.close();
    }
  });
});

describe("SRC_fetch_single_deadline", () => {
  it("aborts a resolver that never answers and reports a timeout", async () => {
    let aborted = false;
    const lookup = (_name: string, signal: AbortSignal): Promise<ResolvedAddress[]> =>
      new Promise(() => {
        signal.addEventListener("abort", () => {
          aborted = true;
        });
      });
    const started = Date.now();
    const error = await failure(safeFetch("http://hang.invalid/", { lookup, timeoutMs: 120 }));
    expect(error.code).toBe("FETCH_TIMEOUT");
    expect(Date.now() - started).toBeLessThan(1500);
    expect(aborted).toBe(true);
  });

  it("DNS time counts against the same budget as the request that follows", async () => {
    routes = {
      "/slow": (res) => {
        res.writeHead(200, { "content-type": "text/plain" });
        res.write("a");
      },
    };
    const lookup = async (): Promise<ResolvedAddress[]> => {
      await delay(200);
      return [{ address: "127.0.0.1", family: 4 }];
    };
    const started = Date.now();
    const error = await failure(
      safeFetch(`http://slowdns.invalid:${String(port)}/slow`, {
        ...loopbackOnly,
        lookup,
        timeoutMs: 400,
      }),
    );
    expect(error.code).toBe("FETCH_TIMEOUT");
    expect(Date.now() - started).toBeLessThan(900);
  });

  it("redirect hops share one budget instead of each getting a fresh one", async () => {
    const paths = ["/h0", "/h1", "/h2", "/h3", "/h4"];
    routes = Object.fromEntries(
      paths.map((path, i) => [
        path,
        (res: http.ServerResponse) => {
          setTimeout(() => {
            res.writeHead(302, { location: paths[i + 1] ?? "/h0" });
            res.end();
          }, 120);
        },
      ]),
    );
    const started = Date.now();
    const error = await failure(
      safeFetch(`${base}/h0`, { ...loopbackOnly, timeoutMs: 300, maxRedirects: 10 }),
    );
    expect(error.code).toBe("FETCH_TIMEOUT");
    expect(Date.now() - started).toBeLessThan(900);
  });

  it("destroys the socket when the budget expires", async () => {
    let closed: () => void = () => undefined;
    const closedPromise = new Promise<void>((resolve) => {
      closed = resolve;
    });
    routes = {
      "/hang": (res) => {
        res.writeHead(200, { "content-type": "text/plain" });
        res.write("a");
        res.on("close", closed);
      },
    };
    const error = await failure(safeFetch(`${base}/hang`, { ...loopbackOnly, timeoutMs: 100 }));
    expect(error.code).toBe("FETCH_TIMEOUT");
    await closedPromise;
  });
});

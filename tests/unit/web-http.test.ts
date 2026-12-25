import { describe, expect, it } from "vitest";
import { ApiClient } from "../../apps/web/src/lib/http.js";

describe("web_http (ApiClient)", () => {
  const json = (status: number, body: unknown) =>
    new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

  function client(handler: (url: string, init: RequestInit) => Response | Promise<Response>) {
    const calls: { url: string; init: RequestInit }[] = [];
    const api = new ApiClient("", (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      calls.push({ url, init: init ?? {} });
      return Promise.resolve(handler(url, init ?? {}));
    });
    return { api, calls };
  }

  it("sends the session's CSRF token on a write and never a principal in the body", async () => {
    const { api, calls } = client((url) =>
      url.endsWith("/v1/session")
        ? json(200, { principal_id: "p", session_id: "s", expires_at: "x", csrf_token: "tok" })
        : json(200, { title: "T" }),
    );
    await api.session();
    await api.renameProject("p1", "T");
    const write = calls[1]?.init;
    expect((write?.headers as Record<string, string>)["x-cboard-csrf"]).toBe("tok");
    expect(write?.body).toBe('{"title":"T"}');
  });

  /** A server whose session was replaced: only the token it hands out now is accepted. */
  function expiredSession(refusal: () => Response) {
    let current = "old";
    const made = client((url, init) => {
      if (url.endsWith("/v1/session"))
        return json(200, {
          principal_id: "p",
          session_id: "s",
          expires_at: "x",
          csrf_token: current,
        });
      const sent = (init.headers as Record<string, string>)["x-cboard-csrf"];
      return sent === current ? json(200, { title: "T", id: "j" }) : refusal();
    });
    return {
      ...made,
      expire: () => {
        current = "new";
      },
    };
  }

  it.each([
    ["403 CSRF_REJECTED", 403, "CSRF_REJECTED"],
    ["401", 401, "UNAUTHENTICATED"],
  ])("reads a fresh session and resends a write refused with %s", async (_name, status, code) => {
    const { api, calls, expire } = expiredSession(() =>
      json(status, { error: { code, message: "stale" } }),
    );
    await api.session();
    expire();
    await expect(api.renameProject("p1", "T")).resolves.toBe("T");
    expire();
    api.csrf = "old";
    await expect(api.journalDelete("p1", "j")).resolves.toBeUndefined();
    api.csrf = "old";
    await expect(api.deleteProject("p1", "T")).resolves.toBeUndefined();
    const renames = calls.filter((c) => c.url.endsWith("/rename"));
    expect(renames.map((c) => c.init.body)).toEqual(['{"title":"T"}', '{"title":"T"}']);
  });

  it("resends a refused write once at most, and never one refused for another reason", async () => {
    const stale = client((url) =>
      url.endsWith("/v1/session")
        ? json(200, { principal_id: "p", session_id: "s", expires_at: "x", csrf_token: "t" })
        : json(403, { error: { code: "CSRF_REJECTED", message: "stale" } }),
    );
    await expect(stale.api.renameProject("p1", "T")).rejects.toMatchObject({
      code: "CSRF_REJECTED",
    });
    expect(stale.calls.filter((c) => c.url.endsWith("/rename"))).toHaveLength(2);

    const forbidden = client(() => json(403, { error: { code: "FORBIDDEN", message: "no" } }));
    await expect(forbidden.api.renameProject("p1", "T")).rejects.toMatchObject({
      code: "FORBIDDEN",
    });
    expect(forbidden.calls).toHaveLength(1);
  });
});

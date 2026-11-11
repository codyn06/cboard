import { describe, expect, it } from "vitest";
import {
  assertTlsUrl,
  buildPoolerUrl,
  maskUrl,
  renderRolesSql,
  rolesSqlTemplate,
} from "../../scripts/supabase/lib.js";
import { scramVerifier } from "../../scripts/supabase/scram.js";

const base = {
  role: "cboard_migrator",
  password: "p@ss/word+1",
  projectRef: "abcdefghijklmnopqrst",
  host: "aws-0-eu-west-1.pooler.supabase.com",
  caPath: "/tmp/supabase-ca.crt",
};

describe("pooler URLs", () => {
  it("builds a session-mode, verify-full URL with <role>.<ref> as the user", () => {
    const url = new URL(buildPoolerUrl(base));
    expect(url.username).toBe("cboard_migrator.abcdefghijklmnopqrst");
    expect(decodeURIComponent(url.password)).toBe("p@ss/word+1");
    expect(url.port).toBe("5432");
    expect(url.pathname).toBe("/cboard");
    expect(url.searchParams.get("sslmode")).toBe("verify-full");
    expect(url.searchParams.get("sslrootcert")).toBe("/tmp/supabase-ca.crt");
  });

  it("refuses non-TLS or unverified URLs and non-pooler hosts", () => {
    expect(() => assertTlsUrl("postgres://u:p@h:5432/cboard")).toThrow(/TLS/);
    expect(() => assertTlsUrl("postgres://u:p@h:5432/cboard?sslmode=require")).toThrow(/TLS/);
    expect(() => assertTlsUrl("postgres://u:p@h/cboard?sslmode=verify-full")).toThrow(/CA/);
    expect(() => assertTlsUrl("https://h/cboard?sslmode=verify-full&sslrootcert=x")).toThrow();
    expect(() =>
      buildPoolerUrl({ ...base, host: "db.abcdefghijklmnopqrst.supabase.co" }),
    ).toThrow();
    expect(() => buildPoolerUrl({ ...base, caPath: "" })).toThrow();
  });

  it("masks the password", () => {
    const masked = maskUrl(buildPoolerUrl(base));
    expect(masked).not.toContain("word");
    expect(masked).toContain("***");
    expect(maskUrl("not a url with secret")).not.toContain("secret");
  });
});

describe("roles SQL template", () => {
  it("embeds only verifiers and rejects anything else", () => {
    const migratorVerifier = scramVerifier("one");
    const runtimeVerifier = scramVerifier("two");
    const readonlyVerifier = scramVerifier("three");
    const verifiers = { migratorVerifier, runtimeVerifier, readonlyVerifier };
    const sql = renderRolesSql(rolesSqlTemplate(), verifiers);
    expect(sql).toContain(migratorVerifier);
    expect(sql).toContain(runtimeVerifier);
    expect(sql).toContain(readonlyVerifier);
    expect(sql).not.toContain("{{");
    expect(() =>
      renderRolesSql(rolesSqlTemplate(), { ...verifiers, migratorVerifier: "plaintext" }),
    ).toThrow();
    expect(() =>
      renderRolesSql(rolesSqlTemplate(), {
        ...verifiers,
        migratorVerifier: `${migratorVerifier}'; DROP ROLE x; --`,
      }),
    ).toThrow();
    expect(() =>
      renderRolesSql(rolesSqlTemplate(), { ...verifiers, readonlyVerifier: "plaintext" }),
    ).toThrow();
  });
});

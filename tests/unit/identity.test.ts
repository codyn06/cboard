import { readFileSync } from "node:fs";
import {
  analyzeLocatorUrl,
  identitiesFromLocatorUrl,
  normalizeIdentity,
  type IdentityScheme,
} from "@cboard/contracts";
import { describe, expect, it } from "vitest";

interface Vector {
  scheme: IdentityScheme;
  raw: string;
  expected: string | null;
}

export const VECTORS = JSON.parse(
  readFileSync(new URL("../fixtures/identity-vectors.json", import.meta.url), "utf8"),
) as Vector[];

describe("NORM identity normalizer", () => {
  it.each(VECTORS)("NORM_vector $scheme $raw", ({ scheme, raw, expected }) => {
    expect(normalizeIdentity(scheme, raw)).toBe(expected);
  });

  it("NORM_locator_url_derives_doi_and_arxiv", () => {
    expect(identitiesFromLocatorUrl("https://doi.org/10.1000/ABC?x=1#y")).toEqual([
      { scheme: "url", value: "https://doi.org/10.1000/ABC?x=1" },
      { scheme: "doi", value: "10.1000/abc" },
    ]);
    expect(identitiesFromLocatorUrl("https://arxiv.org/pdf/2101.00001v2.pdf")).toEqual([
      { scheme: "url", value: "https://arxiv.org/pdf/2101.00001v2.pdf" },
      { scheme: "arxiv", value: "2101.00001" },
    ]);
    expect(identitiesFromLocatorUrl("https://example.com/x")).toEqual([
      { scheme: "url", value: "https://example.com/x" },
    ]);
    expect(analyzeLocatorUrl("https://doi.org/bad")).toEqual({
      valid: [{ scheme: "url", value: "https://doi.org/bad", field: "locator.value" }],
      invalid: [{ scheme: "doi", field: "locator.value#doi", raw: "https://doi.org/bad" }],
    });
    expect(analyzeLocatorUrl("https://example.com/doi.org/bad").invalid).toEqual([]);
  });

  it("NORM_url_matches_whatwg: valid vectors without dot segments equal WHATWG serialization", () => {
    let checked = 0;
    for (const { scheme, raw, expected } of VECTORS) {
      if (scheme !== "url" || expected === null) continue;
      if (/(^|\/)\.\.?(\/|$|\?|#)/.test(raw.trim())) continue;
      const u = new URL(raw.trim());
      u.username = "";
      u.password = "";
      u.hash = "";
      expect(expected, raw).toBe(u.href);
      checked++;
    }
    expect(checked).toBeGreaterThan(10);
  });

  it("NORM_url_equivalent_inputs: raw and encoded forms normalize equal", () => {
    const pairs: [string, string][] = [
      ["https://e.com/a{b}`c^d", "https://e.com/a%7Bb%7D%60c%5Ed"],
      ["https://e.com/?q='x'", "https://e.com/?q=%27x%27"],
      ["https://e.com/é", "https://e.com/%C3%A9"],
      ["https://user:pw@E.COM:443/p?q=1#frag", "https://e.com/p?q=1"],
      ["https://e.com/a\tb\nc\rd", "https://e.com/abcd"],
    ];
    for (const [a, b] of pairs) {
      const na = normalizeIdentity("url", a);
      expect(na, a).not.toBeNull();
      expect(na, a).toBe(normalizeIdentity("url", b));
    }
  });

  it("NORM_url_credentials_never_in_identity", () => {
    for (const raw of [
      "https://user:secret@example.com/x",
      "https://user@example.com/x",
      "http://a:b@c:d@example.com/x",
    ]) {
      const v = normalizeIdentity("url", raw);
      expect(v, raw).not.toBeNull();
      expect(v).not.toMatch(/secret|user|@|a:b/);
    }
    expect(identitiesFromLocatorUrl("https://user:secret@example.com/x")).toEqual([
      { scheme: "url", value: "https://example.com/x" },
    ]);
  });

  it("NORM_idn_host_boundary: non-ASCII host is null, punycode host is kept", () => {
    expect(normalizeIdentity("url", "https://bücher.de/x")).toBeNull();
    expect(normalizeIdentity("url", "https://xn--bcher-kva.de/x")).toBe(
      "https://xn--bcher-kva.de/x",
    );
  });

  it("NORM_input_bound: 8192 code points accepted, 8193 rejected; astral counts once", () => {
    const doiPrefix = "10.1000/";
    const urlPrefix = "https://e.com/";
    const doi = (n: number) => doiPrefix + "a".repeat(n - doiPrefix.length);
    const url = (n: number) => urlPrefix + "a".repeat(n - urlPrefix.length);
    expect(normalizeIdentity("doi", doi(8192))).not.toBeNull();
    expect(normalizeIdentity("doi", doi(8193))).toBeNull();
    expect(normalizeIdentity("url", url(8192))).not.toBeNull();
    expect(normalizeIdentity("url", url(8193))).toBeNull();
    const astral = "\u{1F600}";
    const urlAstral = (n: number) => urlPrefix + astral.repeat(n - urlPrefix.length);
    expect(normalizeIdentity("url", urlAstral(8192))).not.toBeNull();
    expect(normalizeIdentity("url", urlAstral(8193))).toBeNull();
    const doiAstral = (n: number) => doiPrefix + astral.repeat(n - doiPrefix.length);
    expect(normalizeIdentity("doi", doiAstral(8192))).not.toBeNull();
    expect(normalizeIdentity("doi", doiAstral(8193))).toBeNull();
  });

  it("NORM_doi_lone_surrogate_is_null", () => {
    expect(normalizeIdentity("doi", `10.1000/a${String.fromCharCode(0xd800)}b`)).toBeNull();
    expect(normalizeIdentity("doi", "10.1000/a😀b")).not.toBeNull();
  });

  it("NORM_idempotent: normalize(normalize(x)) === normalize(x) for every valid vector", () => {
    for (const { scheme, raw } of VECTORS) {
      const once = normalizeIdentity(scheme, raw);
      if (once !== null) expect(normalizeIdentity(scheme, once)).toBe(once);
    }
  });
});

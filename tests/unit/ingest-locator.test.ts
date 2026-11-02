import { normalizeIdentity } from "@cboard/contracts";
import { InvalidLocator, checkedDoi, locatorUrl, parseHttpUrl } from "@cboard/ingest";
import { describe, expect, it } from "vitest";

describe("SRC05_locator_normalization", () => {
  it("converts a Unicode host to ASCII before identity normalization", () => {
    const safe = locatorUrl("https://bücher.example/Path?q=1#frag");
    expect(safe.href).toBe("https://xn--bcher-kva.example/Path?q=1");
    expect(safe.hostname).toBe("xn--bcher-kva.example");
    expect(normalizeIdentity("url", "https://bücher.example/Path")).toBeNull();
    expect(normalizeIdentity("url", safe.href)).toBe("https://xn--bcher-kva.example/Path?q=1");
  });

  it("drops credentials and the fragment and reports that credentials were present", () => {
    const safe = parseHttpUrl("https://user:s3cret@Example.com:443/a#x");
    expect(safe.href).toBe("https://example.com/a");
    expect(safe.hadCredentials).toBe(true);
    expect(safe.href).not.toContain("s3cret");
  });

  it("rejects unsupported schemes and values without echoing them", () => {
    for (const bad of [
      "file:///etc/passwd",
      "ftp://example.com/",
      "javascript:alert(1)",
      "http://",
      "not a url",
    ]) {
      expect(() => parseHttpUrl(bad)).toThrow(InvalidLocator);
    }
    try {
      parseHttpUrl("ftp://user:topsecret@example.com/");
    } catch (error) {
      expect((error as Error).message).not.toContain("topsecret");
    }
  });

  it("bounds locators and identifiers at 8192 characters", () => {
    const ok = `https://example.com/${"a".repeat(8192 - "https://example.com/".length)}`;
    expect(ok).toHaveLength(8192);
    expect(() => locatorUrl(ok)).not.toThrow();
    expect(() => locatorUrl(`${ok}a`)).toThrow(InvalidLocator);
    expect(() => checkedDoi(`10.1234/${"a".repeat(8192)}`)).toThrow(InvalidLocator);
  });

  it("builds a resolver URL from a DOI in any accepted spelling", () => {
    for (const spelling of ["10.1234/Ab.C", "doi:10.1234/ab.c", "https://doi.org/10.1234/AB.C"]) {
      expect(checkedDoi(spelling)).toEqual({
        doi: "10.1234/ab.c",
        url: "https://doi.org/10.1234/ab.c",
      });
    }
    expect(() => checkedDoi("11.1/x")).toThrow(InvalidLocator);
  });
});

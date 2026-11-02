import { parseHtml, parsePlainText } from "@cboard/ingest";
import { describe, expect, it } from "vitest";

const html = (s: string) => Buffer.from(s, "utf8");

describe("SRC03_parse_structure", () => {
  it("extracts text and block spans that index the stored text", () => {
    const doc = parseHtml(
      html(
        "<html><body><h1>Title</h1><p>First  para <b>bold</b>.</p><div>Second</div></body></html>",
      ),
      null,
    );
    expect(doc.text).toBe("Title\n\nFirst para bold.\n\nSecond");
    const slices = doc.structure.blocks.map((b) => [b.type, doc.text.slice(b.start, b.end)]);
    expect(slices).toEqual([
      ["heading", "Title"],
      ["paragraph", "First para bold."],
      ["paragraph", "Second"],
    ]);
    expect(doc.structure.blocks[0]).toMatchObject({ level: 1 });
    expect(doc.issues).toEqual([]);
  });

  it("drops active content without executing it and says so", () => {
    const doc = parseHtml(
      html(
        '<p>Visible</p><script>globalThis.__ran = true; document.write("x")</script><style>p{}</style><iframe src="http://127.0.0.1/"></iframe><img src="http://127.0.0.1/x">',
      ),
      null,
    );
    expect(doc.text).toBe("Visible");
    expect(doc.issues).toEqual([{ code: "active_content_dropped", block_index: null, span: null }]);
    expect((globalThis as { __ran?: boolean }).__ran).toBeUndefined();
  });

  it("marks a table without header cells as uncertain and keeps cell spans exact", () => {
    const doc = parseHtml(
      html("<table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>"),
      null,
    );
    const table = doc.structure.blocks[0];
    expect(table?.type).toBe("table");
    if (table?.type !== "table") return;
    expect(table.rows.map((r) => r.cells.map((c) => doc.text.slice(c.start, c.end)))).toEqual([
      ["a", "b"],
      ["c", "d"],
    ]);
    expect(doc.issues).toEqual([
      {
        code: "table_header_uncertain",
        block_index: 0,
        span: { start: table.start, end: table.end },
      },
    ]);
  });

  it("does not flag a table whose first row has header cells", () => {
    const doc = parseHtml(html("<table><tr><th>h</th></tr><tr><td>v</td></tr></table>"), null);
    expect(doc.issues).toEqual([]);
    const table = doc.structure.blocks[0];
    expect(table?.type === "table" && table.rows[0]?.cells[0]?.header).toBe(true);
  });

  it("reports a guessed encoding for invalid UTF-8 and replaces NUL", () => {
    const doc = parseHtml(
      Buffer.from([0x3c, 0x70, 0x3e, 0xe9, 0x00, 0x3c, 0x2f, 0x70, 0x3e]),
      null,
    );
    expect(doc.issues.map((i) => i.code)).toContain("encoding_guessed");
    expect(doc.text).not.toContain("\0");
  });

  it("fails on a document with no readable text", () => {
    expect(() => parseHtml(html("<script>1</script>"), null)).toThrow(/no readable text/);
    expect(() => parsePlainText(html("   \n\n "), null)).toThrow(/no readable text/);
  });

  it("splits plain text into paragraphs with exact offsets", () => {
    const doc = parsePlainText(html("one\r\ntwo\n\n\nthree"), null);
    expect(doc.text).toBe("one\ntwo\n\n\nthree");
    expect(doc.structure.blocks.map((b) => doc.text.slice(b.start, b.end))).toEqual([
      "one\ntwo",
      "three",
    ]);
  });
});

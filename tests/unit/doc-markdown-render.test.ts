import { createElement, type FunctionComponent } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

// Loaded by path: the tests project does not compile the web app's JSX.
const { DocMarkdown } = (await import(
  /* @vite-ignore */ new URL("../../apps/web/src/docs/DocMarkdown.tsx", import.meta.url).href
)) as { DocMarkdown: FunctionComponent<Record<string, unknown>> };

const render = (markdown: string, props: { citationCount?: number; onCite?: () => void } = {}) =>
  renderToStaticMarkup(createElement(DocMarkdown, { markdown, projectId: "p", ...props }));

describe("DocMarkdown", () => {
  it("never renders an image element: remote images show their alt text", () => {
    const html = render(
      "![tracker pixel](https://evil.example/p.png?x=1) and ![](https://e.example/q.png)",
    );
    expect(html).not.toContain("<img");
    expect(html).not.toContain("evil.example");
    expect(html).toContain("tracker pixel");
  });

  it("renders a citation button only for a resolved number", () => {
    const onCite = () => undefined;
    const ok = render("A [1](cboard-cite:1)", { citationCount: 1, onCite });
    expect(ok).toContain("doc-cite");
    for (const href of ["cboard-cite:2", "cboard-cite:0", "cboard-cite:x"]) {
      expect(render(`A [z](${href})`, { citationCount: 1, onCite })).not.toContain("doc-cite");
    }
    expect(render("A [1](cboard-cite:1)", { citationCount: 1 })).not.toContain("doc-cite");
  });
});

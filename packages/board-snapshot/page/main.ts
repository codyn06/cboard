import { exportToSvg, restoreElements } from "@excalidraw/excalidraw";
import type { BinaryFiles } from "@excalidraw/excalidraw/types";

declare global {
  interface Window {
    EXCALIDRAW_ASSET_PATH?: string | string[];
    cboardRender?: (input: RenderInput) => Promise<RenderOutput>;
    cboardReady?: boolean;
  }
}
export interface RenderInput {
  elements: unknown[];
  files: { id: string; mimeType: string; dataURL: string }[];
  padding: number;
  background: string;
}
export interface RenderOutput {
  svg: string;
  element_count: number;
  width: number;
  height: number;
}

// Fonts are copied beside this page; the renderer serves only this origin.
window.EXCALIDRAW_ASSET_PATH = "/";

const SAFE_HREF = /^(#|data:image\/(png|jpeg|gif|webp|svg\+xml);base64,)/i;

/** Output is data for agents: no scripts, handlers, foreign content or outbound links. */
function sanitize(svg: SVGSVGElement) {
  for (const node of svg.querySelectorAll("script, foreignObject, iframe")) node.remove();
  for (const link of svg.querySelectorAll("a")) link.replaceWith(...link.childNodes);
  for (const node of svg.querySelectorAll("*"))
    for (const attr of [...node.attributes]) {
      const name = attr.name.toLowerCase();
      if (name.startsWith("on")) node.removeAttribute(attr.name);
      else if ((name === "href" || name === "xlink:href") && !SAFE_HREF.test(attr.value.trim()))
        node.removeAttribute(attr.name);
    }
}

window.cboardRender = async (input) => {
  const elements = restoreElements(input.elements as never, null).filter((e) => !e.isDeleted);
  const files: BinaryFiles = {};
  for (const f of input.files)
    files[f.id] = {
      id: f.id,
      mimeType: f.mimeType,
      dataURL: f.dataURL,
      created: 0,
    } as unknown as BinaryFiles[string];
  // The package's exportToSvg declaration does not resolve under typed lint; pin its shape.
  const render = exportToSvg as (opts: Parameters<typeof exportToSvg>[0]) => Promise<SVGSVGElement>;
  const svg = await render({
    elements,
    files,
    appState: { exportBackground: true, viewBackgroundColor: input.background },
    exportPadding: input.padding,
    renderEmbeddables: false,
  });
  sanitize(svg);
  return {
    svg: svg.outerHTML,
    element_count: elements.length,
    width: Number(svg.getAttribute("width") ?? 0),
    height: Number(svg.getAttribute("height") ?? 0),
  };
};
window.cboardReady = true;

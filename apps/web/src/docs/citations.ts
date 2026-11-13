/** Citation handling for document pages: `[[cite:<node id>]]` markers in the Markdown body. */

export interface DocumentCitation {
  number: number;
  nodeId: string;
  title: string;
  type: string | null;
  status: string | null;
  sources: string[];
  available: boolean;
}

/** Link scheme the preprocessed markers use, so the renderer can tell them from ordinary links. */
export const CITE_SCHEME = "cboard-cite:";

/** Node id (lower case) to citation number, as resolved by the server. */
export function citationNumbers(citations: readonly DocumentCitation[]): Map<string, number> {
  return new Map(citations.map((c) => [c.nodeId.toLowerCase(), c.number]));
}

/** Turns each known `[[cite:id]]` into a `[n](cboard-cite:n)` link; unknown ids render nothing. */
export function linkCitations(body: string, numbers: ReadonlyMap<string, number>): string {
  return body.replace(/\[\[cite:([^\]\s]*)\]\]/g, (_m, id: string) => {
    const n = numbers.get(id.toLowerCase());
    return n === undefined ? "" : `[${String(n)}](${CITE_SCHEME}${String(n)})`;
  });
}

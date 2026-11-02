import { useEffect, useMemo, useRef, useState } from "react";
import { anchorFor, anchorPayload, segments } from "../lib/anchor.js";
import { createExcerpt, type Identity } from "../lib/envelopes.js";
import type { ApiClient } from "../lib/http.js";
import { NUMBER_KIND_LABEL, numberTokens } from "../lib/labels.js";
import type { WorkspaceData } from "../lib/load.js";
import type { ParseIssue, Rec, SnapshotContent, SnapshotStructure } from "../lib/model.js";
import { OperationStatus } from "./OperationStatus.js";
import { useOperation } from "./useOperation.js";

interface Loaded {
  snapshot: Rec<SnapshotContent>;
  text: string;
  structure: SnapshotStructure | null;
  issues: ParseIssue[] | null;
}

/** Offset of a DOM position inside `root`, in characters of the rendered text. */
function offsetIn(root: Node, node: Node, offset: number): number {
  const range = document.createRange();
  range.selectNodeContents(root);
  range.setEnd(node, offset);
  return range.toString().length;
}

/**
 * The immutable snapshot text and its parsed structure. Nothing here edits the text: selecting
 * a span produces an anchored excerpt through CreateExcerpt, which the server resolves itself.
 */
export function SnapshotPanel(props: {
  api: ApiClient;
  who: Identity;
  data: WorkspaceData;
  snapshotId: string | null;
  onChanged: () => void;
}) {
  const { api, data, snapshotId } = props;
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selection, setSelection] = useState<{ start: number; end: number } | null>(null);
  const [anchorProblem, setAnchorProblem] = useState<string | null>(null);
  const container = useRef<HTMLPreElement | null>(null);
  const op = useOperation(api, () => {
    setSelection(null);
    props.onChanged();
  });

  useEffect(() => {
    setLoaded(null);
    setError(null);
    setSelection(null);
    if (snapshotId === null) return;
    const alive = { current: true };
    void (async () => {
      try {
        const [snapshot, structure] = await Promise.all([
          api.record<SnapshotContent>(props.who.workspaceId, "snapshots", snapshotId),
          api.snapshotStructure(props.who.workspaceId, snapshotId),
        ]);
        if (alive.current) {
          setLoaded({
            snapshot,
            text: snapshot.content.content?.text ?? "",
            structure: structure.structure,
            issues: structure.parse_issues,
          });
        }
      } catch (e) {
        if (alive.current) setError(e instanceof Error ? e.message : String(e));
      }
    })();
    return () => {
      alive.current = false;
    };
  }, [api, props.who.workspaceId, snapshotId]);

  useEffect(() => {
    const onChange = () => {
      const root = container.current;
      const selected = document.getSelection();
      if (!root || !selected || selected.rangeCount === 0 || selected.isCollapsed) return;
      const range = selected.getRangeAt(0);
      if (!root.contains(range.startContainer) || !root.contains(range.endContainer)) return;
      setSelection({
        start: offsetIn(root, range.startContainer, range.startOffset),
        end: offsetIn(root, range.endContainer, range.endOffset),
      });
    };
    document.addEventListener("selectionchange", onChange);
    return () => {
      document.removeEventListener("selectionchange", onChange);
    };
  }, []);

  const excerpts = useMemo(
    () =>
      data.excerpts.filter(
        (e) => e.content.snapshot_id === snapshotId && e.content.anchor_state === "resolved",
      ),
    [data.excerpts, snapshotId],
  );
  const parts = useMemo(
    () =>
      loaded
        ? segments(
            loaded.text.length,
            excerpts.map((e) => ({
              id: e.id,
              start: e.content.start_offset ?? 0,
              end: e.content.end_offset ?? 0,
            })),
          )
        : [],
    [loaded, excerpts],
  );

  if (snapshotId === null)
    return (
      <section aria-label="Snapshot">
        <p>Select a snapshot to read it.</p>
      </section>
    );
  if (error)
    return (
      <section aria-label="Snapshot">
        <p className="problem">{error}</p>
      </section>
    );
  if (!loaded)
    return (
      <section aria-label="Snapshot">
        <p>Loading snapshot</p>
      </section>
    );

  const source = data.sources.find((s) => s.id === loaded.snapshot.content.source_id);
  const createFromSelection = () => {
    if (!selection) return;
    const start = Math.min(selection.start, selection.end);
    const end = Math.max(selection.start, selection.end);
    const result = anchorFor(loaded.text, start, end);
    if (!result.ok) {
      setAnchorProblem(
        result.reason === "ambiguous"
          ? "This quote occurs more than once and cannot be anchored uniquely; select a longer span."
          : "Select non-empty text inside the snapshot.",
      );
      return;
    }
    setAnchorProblem(null);
    void op.run(createExcerpt(props.who, snapshotId, anchorPayload(result.anchor)).envelope);
  };

  return (
    <section aria-label="Snapshot" data-testid="snapshot-view">
      <h2>Snapshot (immutable)</h2>
      <dl data-testid="snapshot-meta">
        <dt>Snapshot</dt>
        <dd data-testid="snapshot-id">{loaded.snapshot.id}</dd>
        <dt>Snapshot revision</dt>
        <dd data-testid="snapshot-revision">
          {loaded.snapshot.revision} (snapshots are never revised; a changed page is a new snapshot)
        </dd>
        <dt>Source / source revision</dt>
        <dd data-testid="source-revision">
          {loaded.snapshot.content.source_id.slice(-8)} / r{source?.revision ?? "?"}
        </dd>
        <dt>Content hash</dt>
        <dd>{loaded.snapshot.content.content_hash}</dd>
        <dt>Parser</dt>
        <dd>{loaded.snapshot.content.parser_version}</dd>
      </dl>
      <pre data-testid="snapshot-text" ref={container} className="snapshot-text">
        {parts.map((p) => (
          <span
            key={p.start}
            data-start={p.start}
            className={p.excerpts.length > 0 ? "excerpted" : undefined}
            data-excerpts={p.excerpts.join(",")}
          >
            {loaded.text.slice(p.start, p.end)}
          </span>
        ))}
      </pre>
      <button type="button" disabled={!selection} onClick={createFromSelection}>
        Create excerpt from selection
      </button>
      {selection ? (
        <span data-testid="selection-range">
          {" "}
          selected {Math.min(selection.start, selection.end)}-
          {Math.max(selection.start, selection.end)}
        </span>
      ) : null}
      {anchorProblem ? <p className="problem">{anchorProblem}</p> : null}
      <OperationStatus
        op={op.state}
        canRetry={op.canRetry}
        onRetry={() => void op.retry()}
        label="Excerpt"
      />
      <h3>Structure</h3>
      {loaded.structure === null ? (
        <p>No parsed structure was stored for this snapshot.</p>
      ) : (
        <ol data-testid="structure-blocks">
          {loaded.structure.blocks.map((b, i) => (
            <li key={i}>
              {b.type}
              {b.level === undefined ? "" : ` h${String(b.level)}`} [{b.start}-{b.end}]{" "}
              {loaded.text.slice(b.start, b.end).slice(0, 60)}
            </li>
          ))}
        </ol>
      )}
      {loaded.issues && loaded.issues.length > 0 ? (
        <ul>
          {loaded.issues.map((issue, i) => (
            <li key={i}>Parse issue: {issue.code}</li>
          ))}
        </ul>
      ) : null}
      <h3>Excerpts</h3>
      <ul data-testid="excerpt-list">
        {data.excerpts
          .filter((e) => e.content.snapshot_id === snapshotId)
          .map((e) => (
            <li key={e.id} data-anchor-state={e.content.anchor_state}>
              &quot;{e.content.exact_quote}&quot; [{e.content.start_offset ?? "?"}-
              {e.content.end_offset ?? "?"}] anchor {e.content.anchor_state}
              {numberTokens(e.content.exact_quote, "excerpt").map((n) => (
                <span key={n.start} className="number" data-kind={n.kind}>
                  {" "}
                  {n.text}: {NUMBER_KIND_LABEL[n.kind]}
                </span>
              ))}
            </li>
          ))}
      </ul>
    </section>
  );
}

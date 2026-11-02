import { useRef, useState } from "react";
import type { ApiClient, IngestAttempt } from "../lib/http.js";
import {
  classifyIngest,
  newIngestDraft,
  pasteFields,
  urlFields,
  type IngestDraft,
  type IngestView,
} from "../lib/ingest.js";
import type { WorkspaceData } from "../lib/load.js";

type Mode = "paste" | "url" | "upload";

interface Held {
  signature: string;
  draft: IngestDraft;
}

/**
 * Ingests a source through the HTTP ingestion adapter. The draft (client request id and record
 * ids) is held until the request is final, so Retry resends the identical request; changing the
 * input starts a new request.
 */
export function SourcesPanel(props: {
  api: ApiClient;
  workspace: string;
  data: WorkspaceData;
  onIncorporated: (snapshotId: string) => void;
  onSelectSnapshot: (snapshotId: string) => void;
}) {
  const [mode, setMode] = useState<Mode>("paste");
  const [text, setText] = useState("");
  const [url, setUrl] = useState("");
  const [file, setFile] = useState<{
    bytes: ArrayBuffer;
    filename: string;
    mediaType: string;
  } | null>(null);
  const [view, setView] = useState<IngestView | null>(null);
  const [busy, setBusy] = useState(false);
  const held = useRef<Held | null>(null);

  const signature = (): string =>
    mode === "paste"
      ? `paste:${text}`
      : mode === "url"
        ? `url:${url}`
        : `upload:${file?.filename ?? ""}:${String(file?.bytes.byteLength ?? 0)}`;

  const submit = async () => {
    const sig = signature();
    // Same input as the unfinished request: reuse its ids and key unchanged.
    if (held.current?.signature !== sig) held.current = { signature: sig, draft: newIngestDraft() };
    const { draft } = held.current;
    setBusy(true);
    let attempt: IngestAttempt;
    if (mode === "paste") {
      attempt = await props.api.ingest(props.workspace, "paste", pasteFields(draft, { text }));
    } else if (mode === "url") {
      attempt = await props.api.ingest(props.workspace, "url", urlFields(draft, url));
    } else if (file) {
      attempt = await props.api.upload(props.workspace, file, { ...draft });
    } else {
      setBusy(false);
      return;
    }
    const next = classifyIngest(attempt);
    setView(next);
    setBusy(false);
    if (next.final) held.current = null;
    if (next.kind === "incorporated") props.onIncorporated(draft.snapshot_id);
  };

  return (
    <section aria-label="Sources">
      <h2>Sources</h2>
      <div role="tablist">
        {(["paste", "url", "upload"] as const).map((m) => (
          <button
            key={m}
            type="button"
            aria-pressed={mode === m}
            onClick={() => {
              setMode(m);
            }}
          >
            {m}
          </button>
        ))}
      </div>
      {mode === "paste" ? (
        <label>
          Pasted text
          <textarea
            rows={5}
            value={text}
            onChange={(e) => {
              setText(e.target.value);
            }}
          />
        </label>
      ) : null}
      {mode === "url" ? (
        <label>
          URL
          <input
            type="url"
            value={url}
            onChange={(e) => {
              setUrl(e.target.value);
            }}
          />
        </label>
      ) : null}
      {mode === "upload" ? (
        <label>
          File
          <input
            type="file"
            onChange={(e) => {
              const picked = e.target.files?.[0];
              if (!picked) return;
              void picked.arrayBuffer().then((bytes) => {
                setFile({ bytes, filename: picked.name, mediaType: picked.type || "text/plain" });
              });
            }}
          />
        </label>
      ) : null}
      {mode === "upload" && file ? (
        <p data-testid="upload-selected">
          Selected {file.filename} ({file.mediaType}, {file.bytes.byteLength} bytes)
        </p>
      ) : null}
      <button type="button" disabled={busy} onClick={() => void submit()}>
        {view?.retry ? "Retry same request" : "Ingest source"}
      </button>
      {view ? (
        <p role="status" data-testid="ingest-status" data-kind={view.kind}>
          <strong>{view.label}.</strong> {"detail" in view ? view.detail : null}
        </p>
      ) : null}
      <h3>Snapshots</h3>
      <ul data-testid="snapshot-list">
        {props.data.snapshots.map((s) => (
          <li key={s.id}>
            <button
              type="button"
              onClick={() => {
                props.onSelectSnapshot(s.id);
              }}
            >
              Snapshot {s.id.slice(-8)} of source {s.content.source_id.slice(-8)}
            </button>{" "}
            {s.content.parser_version}
          </li>
        ))}
      </ul>
    </section>
  );
}

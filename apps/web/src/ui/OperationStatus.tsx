import { describeOutcome } from "../lib/labels.js";
import type { OperationState } from "./useOperation.js";

/** Visible result of the last action, with a same-key retry only when the outcome is unknown. */
export function OperationStatus(props: {
  op: OperationState;
  canRetry: boolean;
  onRetry: () => void;
  label: string;
}) {
  const { op } = props;
  if (op.phase === "idle") return null;
  if (op.phase === "running") return <p role="status">{props.label}: working</p>;
  const outcome = op.result ? describeOutcome(op.result) : { ok: false, text: "No result." };
  return (
    <p role="status" data-ok={outcome.ok} className={outcome.ok ? "ok" : "problem"}>
      {props.label}: {outcome.text}{" "}
      {props.canRetry ? (
        <button type="button" onClick={props.onRetry}>
          Retry same request
        </button>
      ) : null}
    </p>
  );
}

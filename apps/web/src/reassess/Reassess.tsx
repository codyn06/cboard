import { useState } from "react";
import { assessRelationship, type Identity } from "../lib/envelopes.js";
import type { ApiClient } from "../lib/http.js";
import { OperationStatus } from "../ui/OperationStatus.js";
import { useOperation } from "../ui/useOperation.js";
import {
  assessmentOf,
  describeAssessment,
  reviewRowText,
  reviewSummary,
  revisionChoices,
  type AssessmentView,
  type RelationshipState,
} from "./model.js";

/**
 * The reassessment surface, kept apart from review. It shows the reassessment flag on its own
 * line, each review against the claim revision it was bound to, and one explicit action.
 */
export function Reassess(props: {
  api: ApiClient;
  who: Identity;
  state: RelationshipState;
  onChanged: () => void;
}) {
  const { state } = props;
  const [chosen, setChosen] = useState<number | null>(null);
  const [outcome, setOutcome] = useState<AssessmentView | null>(null);
  const op = useOperation(props.api, (result) => {
    // The next assessment starts from the current revision again, never from a stale choice.
    setChosen(null);
    if (result.kind === "receipt") {
      const assessment = assessmentOf(result.receipt);
      setOutcome(assessment ? describeAssessment(assessment) : null);
    }
    props.onChanged();
  });
  const summary = reviewSummary(state);
  const target = chosen ?? state.claimHead;
  const isCurrent = target === state.claimHead;

  return (
    <section aria-label="Reassessment" data-testid="reassess">
      <p
        data-testid="reassessment-flag"
        data-state={state.assessmentState}
        className={state.needsReassessment ? "flag problem" : "flag ok"}
      >
        {state.needsReassessment
          ? `NEEDS REASSESSMENT: the claim was reworded. This relationship is bound to claim revision ${String(state.boundClaimRevision)}; the claim is now at revision ${String(state.claimHead)}. ${state.assessedHistorically ? `A human recorded an assessment against claim revision ${String(state.boundClaimRevision)}, which is not the current revision and does not establish current support. ` : ""}Assessing the current revision is still required.`
          : `Assessment current: bound to claim revision ${String(state.boundClaimRevision)}.`}
      </p>
      <p data-testid="review-status" data-historical={summary.historical}>
        Review status: {summary.text}
      </p>
      {state.reviews.length === 0 ? (
        <p>No human review recorded.</p>
      ) : (
        <ul data-testid="review-bindings">
          {state.reviews.map((r) => (
            <li
              key={r.reviewId}
              data-covers-current={r.coversCurrentClaim}
              data-review-current={r.isCurrent}
            >
              {reviewRowText(r, state)}
            </li>
          ))}
        </ul>
      )}
      {state.needsReassessment ? (
        <div>
          <label>
            Assess against claim revision{" "}
            <select
              value={target}
              onChange={(e) => {
                setChosen(Number(e.target.value));
              }}
            >
              {revisionChoices(state.boundClaimRevision, state.claimHead).map((revision) => (
                <option key={revision} value={revision}>
                  {revision === state.claimHead ? `${String(revision)} (current)` : revision}
                </option>
              ))}
            </select>
          </label>{" "}
          <button
            type="button"
            disabled={op.state.phase === "running"}
            onClick={() => {
              setOutcome(null);
              void op.run(
                assessRelationship(props.who, {
                  relationshipId: state.relationshipId,
                  relationshipHead: state.relationshipHead,
                  claimId: state.claimId,
                  claimHead: state.claimHead,
                  assessedRevision: target,
                }),
              );
            }}
          >
            {isCurrent
              ? "Reassess against current revision"
              : `Record assessment against older revision ${String(target)} (does not clear the flag or establish current support)`}
          </button>
        </div>
      ) : null}
      <OperationStatus
        op={op.state}
        canRetry={op.canRetry}
        onRetry={() => void op.retry()}
        label="Reassess"
      />
      {outcome ? (
        <p data-testid="assessment-outcome" data-kind={outcome.kind}>
          {outcome.text}
        </p>
      ) : null}
    </section>
  );
}

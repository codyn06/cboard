import { useState } from "react";
import {
  createClaim,
  createRelationship,
  recordReview,
  reviseClaim,
  type Identity,
} from "../lib/envelopes.js";
import type { ApiClient } from "../lib/http.js";
import { NUMBER_KIND_LABEL, STRUCTURE_NOTE, numberTokens } from "../lib/labels.js";
import { claimText, type WorkspaceData } from "../lib/load.js";
import type { Rec, ClaimContent } from "../lib/model.js";
import { Reassess } from "../reassess/Reassess.js";
import { relationshipState } from "../reassess/model.js";
import { OperationStatus } from "./OperationStatus.js";
import { useOperation } from "./useOperation.js";

type EvidenceType = "supports" | "challenges" | "qualifies" | "contextualizes";
type Judgment = "reviewed" | "rejected" | "changes_requested";

function NumberKinds(props: { text: string; where: "excerpt" | "claim" }) {
  const tokens = numberTokens(props.text, props.where);
  return (
    <>
      {tokens.map((n) => (
        <span key={n.start} className="number" data-kind={n.kind}>
          {" "}
          {n.text}: {NUMBER_KIND_LABEL[n.kind]}
        </span>
      ))}
    </>
  );
}

function NewClaim(props: { api: ApiClient; who: Identity; onChanged: () => void }) {
  const [text, setText] = useState("");
  const op = useOperation(props.api, (result) => {
    if (result.kind === "receipt" && result.receipt.outcome === "ACCEPTED") setText("");
    props.onChanged();
  });
  return (
    <div>
      <label>
        New claim
        <input
          value={text}
          onChange={(e) => {
            setText(e.target.value);
          }}
        />
      </label>{" "}
      <button
        type="button"
        disabled={text.trim() === ""}
        onClick={() => void op.run(createClaim(props.who, text.trim()).envelope)}
      >
        Create claim
      </button>
      <OperationStatus
        op={op.state}
        canRetry={op.canRetry}
        onRetry={() => void op.retry()}
        label="Claim"
      />
    </div>
  );
}

function Reword(props: {
  api: ApiClient;
  who: Identity;
  claim: Rec<ClaimContent>;
  current: string;
  onChanged: () => void;
}) {
  const [text, setText] = useState(props.current);
  const op = useOperation(props.api, props.onChanged);
  return (
    <div>
      <label>
        Reword claim
        <input
          aria-label="Reworded claim text"
          value={text}
          onChange={(e) => {
            setText(e.target.value);
          }}
        />
      </label>{" "}
      <button
        type="button"
        disabled={text.trim() === "" || text === props.current}
        onClick={() =>
          void op.run(reviseClaim(props.who, props.claim.id, props.claim.revision, text.trim()))
        }
      >
        Revise claim
      </button>
      <OperationStatus
        op={op.state}
        canRetry={op.canRetry}
        onRetry={() => void op.retry()}
        label="Reword"
      />
    </div>
  );
}

function Bind(props: {
  api: ApiClient;
  who: Identity;
  claim: Rec<ClaimContent>;
  data: WorkspaceData;
  onChanged: () => void;
}) {
  const resolved = props.data.excerpts.filter((e) => e.content.anchor_state === "resolved");
  const [excerptId, setExcerptId] = useState("");
  const [type, setType] = useState<EvidenceType>("supports");
  const [explanation, setExplanation] = useState("");
  const op = useOperation(props.api, props.onChanged);
  const chosen = excerptId || resolved[0]?.id || "";
  return (
    <div>
      <p>
        Evidence is bound to claim revision {props.claim.revision} by an explicit operation. A drawn
        connector stays visual and never becomes an evidence relationship by itself (WB-09).
      </p>
      <label>
        Excerpt{" "}
        <select
          aria-label="Evidence excerpt"
          value={chosen}
          onChange={(e) => {
            setExcerptId(e.target.value);
          }}
        >
          {resolved.map((e) => (
            <option key={e.id} value={e.id}>
              {e.content.exact_quote.slice(0, 50)}
            </option>
          ))}
        </select>
      </label>{" "}
      <select
        aria-label="Evidence type"
        value={type}
        onChange={(e) => {
          setType(e.target.value as EvidenceType);
        }}
      >
        {(["supports", "challenges", "qualifies", "contextualizes"] as const).map((t) => (
          <option key={t}>{t}</option>
        ))}
      </select>{" "}
      <input
        aria-label="Explanation"
        placeholder="why this excerpt bears on the claim"
        value={explanation}
        onChange={(e) => {
          setExplanation(e.target.value);
        }}
      />{" "}
      <button
        type="button"
        disabled={chosen === "" || explanation.trim() === ""}
        onClick={() =>
          void op.run(
            createRelationship(props.who, {
              excerptId: chosen,
              claimId: props.claim.id,
              claimRevision: props.claim.revision,
              type,
              explanation: explanation.trim(),
            }).envelope,
          )
        }
      >
        Create evidence relationship
      </button>
      <OperationStatus
        op={op.state}
        canRetry={op.canRetry}
        onRetry={() => void op.retry()}
        label="Relationship"
      />
    </div>
  );
}

function Review(props: {
  api: ApiClient;
  who: Identity;
  relationshipId: string;
  relationshipRevision: number;
  onChanged: () => void;
}) {
  const [judgment, setJudgment] = useState<Judgment>("reviewed");
  const op = useOperation(props.api, props.onChanged);
  return (
    <div>
      <select
        aria-label="Review judgment"
        value={judgment}
        onChange={(e) => {
          setJudgment(e.target.value as Judgment);
        }}
      >
        <option value="reviewed">reviewed</option>
        <option value="rejected">rejected</option>
        <option value="changes_requested">changes requested</option>
      </select>{" "}
      <button
        type="button"
        onClick={() =>
          void op.run(
            recordReview(props.who, {
              relationshipId: props.relationshipId,
              relationshipRevision: props.relationshipRevision,
              judgment,
            }),
          )
        }
      >
        Record my review
      </button>
      <OperationStatus
        op={op.state}
        canRetry={op.canRetry}
        onRetry={() => void op.retry()}
        label="Review"
      />
    </div>
  );
}

/** Claims, their evidence relationships, human review, and reassessment after a reword. */
export function ClaimsPanel(props: {
  api: ApiClient;
  who: Identity;
  data: WorkspaceData;
  onChanged: () => void;
}) {
  const { data } = props;
  return (
    <section aria-label="Claims and evidence">
      <h2>Claims and evidence</h2>
      <p className="note" data-testid="structure-note">
        {STRUCTURE_NOTE} Review is a human judgment recorded by you; no AI reviews anything here.
      </p>
      <NewClaim api={props.api} who={props.who} onChanged={props.onChanged} />
      {data.claims.map((claim) => {
        const text = claimText(data, claim.id, claim.revision) ?? "";
        const relationships = data.relationships.filter((r) => r.content.claim_ref.id === claim.id);
        return (
          <article key={claim.id} data-testid="claim" data-claim-revision={claim.revision}>
            <h3>
              Claim <span data-testid="claim-text">{text}</span>{" "}
              <small data-testid="claim-revision">revision {claim.revision}</small>
              <NumberKinds text={text} where="claim" />
            </h3>
            <Reword
              key={`${claim.id}:${String(claim.revision)}`}
              api={props.api}
              who={props.who}
              claim={claim}
              current={text}
              onChanged={props.onChanged}
            />
            <Bind
              api={props.api}
              who={props.who}
              claim={claim}
              data={data}
              onChanged={props.onChanged}
            />
            <ul>
              {relationships.map((rel) => {
                const excerpt = data.excerpts.find((e) => e.id === rel.content.evidence_ref.id);
                const state = relationshipState(
                  rel,
                  claim.revision,
                  data.histories[rel.id] ?? [],
                  data.reviews,
                );
                return (
                  <li
                    key={rel.id}
                    data-testid="relationship"
                    data-assessment={state.assessmentState}
                  >
                    <p>
                      <strong>{rel.content.type}</strong> &quot;{excerpt?.content.exact_quote}
                      &quot; bound to claim revision {rel.content.claim_ref.revision}
                      {state.needsReassessment || rel.content.claim_ref.revision < claim.revision
                        ? ` (claim is now at revision ${String(claim.revision)}; not current)`
                        : ""}{" "}
                      (relationship revision {rel.revision}).
                    </p>
                    <p data-testid="structure-status">
                      Structure valid, not verified. The service checked shape and references only.
                    </p>
                    <Review
                      api={props.api}
                      who={props.who}
                      relationshipId={rel.id}
                      relationshipRevision={rel.revision}
                      onChanged={props.onChanged}
                    />
                    <Reassess
                      api={props.api}
                      who={props.who}
                      state={state}
                      onChanged={props.onChanged}
                    />
                  </li>
                );
              })}
            </ul>
          </article>
        );
      })}
    </section>
  );
}

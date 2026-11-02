import type { ApiClient } from "./http.js";
import type {
  ClaimContent,
  ClaimRevisionContent,
  ExcerptContent,
  Rec,
  RelationshipContent,
  RelationshipRevision,
  ReviewContent,
  SnapshotContent,
  SourceContent,
} from "./model.js";

/** Everything the evidence screens render, read for one workspace the session is a member of. */
export interface WorkspaceData {
  sources: Rec<SourceContent>[];
  snapshots: Rec<SnapshotContent>[];
  excerpts: Rec<ExcerptContent>[];
  claims: Rec<ClaimContent>[];
  claimRevisions: Rec<ClaimRevisionContent>[];
  relationships: Rec<RelationshipContent>[];
  reviews: Rec<ReviewContent>[];
  /** Every stored revision of each relationship, by relationship id. */
  histories: Record<string, RelationshipRevision[]>;
}

export async function loadWorkspace(api: ApiClient, workspace: string): Promise<WorkspaceData> {
  const [sources, snapshots, excerpts, claims, claimRevisions, relationships, reviews] =
    await Promise.all([
      api.list<SourceContent>(workspace, "sources"),
      api.list<SnapshotContent>(workspace, "snapshots"),
      api.list<ExcerptContent>(workspace, "excerpts"),
      api.list<ClaimContent>(workspace, "claims"),
      api.list<ClaimRevisionContent>(workspace, "claim-revisions"),
      api.list<RelationshipContent>(workspace, "relationships"),
      api.list<ReviewContent>(workspace, "reviews"),
    ]);
  const histories: Record<string, RelationshipRevision[]> = {};
  await Promise.all(
    relationships.map(async (r) => {
      histories[r.id] = await api.relationshipHistory(workspace, r.id);
    }),
  );
  return {
    sources,
    snapshots,
    excerpts,
    claims,
    claimRevisions,
    relationships,
    reviews,
    histories,
  };
}

/** Text of a claim at one of its revisions, or null if that revision is not loaded. */
export function claimText(data: WorkspaceData, claimId: string, revision: number): string | null {
  return (
    data.claimRevisions.find(
      (r) => r.content.claim_id === claimId && r.content.revision === revision,
    )?.content.text ?? null
  );
}

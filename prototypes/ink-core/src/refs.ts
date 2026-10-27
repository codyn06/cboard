import type { CanonicalRef, RecordKind } from "@cboard/contracts";

/**
 * Kinds stored with an (id, revision) history (the revision tables in 001_init.sql).
 * Everything else is immutable by ID, for example SourceSnapshot, Excerpt and Review.
 */
export const REVISIONED_KINDS: ReadonlySet<RecordKind> = new Set<RecordKind>([
  "Source",
  "Claim",
  "EvidenceRelationship",
  "Finding",
  "Decision",
  "Job",
  "Proposal",
  "AutoPolicy",
  "Board",
  "Frame",
  "Stroke",
  "Card",
]);

export class InvalidReferenceError extends Error {
  constructor(detail: string) {
    super(detail);
    this.name = "InvalidReferenceError";
  }
}

/**
 * Narrows the approved CanonicalRef by target kind without changing its schema: pinning a
 * revisioned object needs its revision; an immutable object is pinned by ID alone.
 */
export function checkCardRef(ref: CanonicalRef): CanonicalRef {
  if (ref.mode !== "pinned") return ref;
  const revisioned = REVISIONED_KINDS.has(ref.kind);
  if (revisioned && ref.revision === undefined) {
    throw new InvalidReferenceError(`pinned ${ref.kind} ${ref.id} needs a revision`);
  }
  if (!revisioned && ref.revision !== undefined) {
    throw new InvalidReferenceError(`${ref.kind} is immutable; pin it by ID without a revision`);
  }
  return ref;
}

/** What a card shows: a disposable display cache, never the only copy of anything. */
export interface ResolvedDisplay {
  kind: RecordKind;
  id: string;
  /** Revision shown, or null for an immutable object. */
  revision: number | null;
  title: string;
  mode: CanonicalRef["mode"];
}

/**
 * Stub canonical-object resolver for the prototypes (no product storage). A follow ref shows
 * the latest revision, a pinned ref keeps its revision, and immutable objects never change.
 */
export class StubResolver {
  private readonly objects = new Map<string, { kind: RecordKind; titles: string[] }>();
  private readonly listeners = new Set<() => void>();

  define(kind: RecordKind, id: string, title: string): void {
    this.objects.set(id, { kind, titles: [title] });
  }

  /** A new revision of a revisioned object, as if a revise operation committed elsewhere. */
  revise(id: string, title: string): number {
    const o = this.objects.get(id);
    if (!o) throw new InvalidReferenceError(`no object ${id}`);
    if (!REVISIONED_KINDS.has(o.kind)) throw new InvalidReferenceError(`${o.kind} is immutable`);
    o.titles.push(title);
    for (const l of this.listeners) l();
    return o.titles.length;
  }

  latest(id: string): number {
    return this.objects.get(id)?.titles.length ?? 0;
  }

  onChange(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  resolve(ref: CanonicalRef): ResolvedDisplay {
    checkCardRef(ref);
    const o = this.objects.get(ref.id);
    if (o?.kind !== ref.kind) throw new InvalidReferenceError(`no ${ref.kind} ${ref.id}`);
    if (!REVISIONED_KINDS.has(o.kind)) {
      return { kind: o.kind, id: ref.id, revision: null, title: o.titles[0] ?? "", mode: ref.mode };
    }
    const revision = ref.mode === "pinned" ? (ref.revision ?? 0) : o.titles.length;
    const title = o.titles[revision - 1];
    if (title === undefined) {
      throw new InvalidReferenceError(`${ref.id} has no revision ${String(revision)}`);
    }
    return { kind: o.kind, id: ref.id, revision, title, mode: ref.mode };
  }
}

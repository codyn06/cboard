/**
 * Client side of the existing anchor contract (CreateExcerpt): the quote plus enough prefix and
 * suffix that prefix+quote+suffix occurs exactly once in the snapshot text. The server resolves
 * the offsets itself and never picks a "nearest" candidate, so an ambiguous quote is refused
 * here instead of being stored as an unresolved anchor. Offsets are UTF-16 code units.
 */
export interface Anchor {
  exact_quote: string;
  prefix?: string;
  suffix?: string;
  start: number;
  end: number;
}

const CONTEXT_STEPS = [0, 8, 16, 32, 64, 128, 256];

function occurrences(text: string, needle: string): number {
  let count = 0;
  for (let at = text.indexOf(needle); at !== -1; at = text.indexOf(needle, at + 1)) {
    count++;
    if (count > 1) break;
  }
  return count;
}

export type AnchorResult =
  { ok: true; anchor: Anchor } | { ok: false; reason: "empty" | "out_of_range" | "ambiguous" };

export function anchorFor(text: string, start: number, end: number): AnchorResult {
  if (!Number.isInteger(start) || !Number.isInteger(end) || start < 0 || end > text.length) {
    return { ok: false, reason: "out_of_range" };
  }
  const quote = text.slice(start, end);
  if (end <= start || quote.trim() === "") return { ok: false, reason: "empty" };
  for (const context of CONTEXT_STEPS) {
    const prefix = text.slice(Math.max(0, start - context), start);
    const suffix = text.slice(end, end + context);
    if (occurrences(text, `${prefix}${quote}${suffix}`) === 1) {
      return {
        ok: true,
        anchor: {
          exact_quote: quote,
          ...(prefix === "" ? {} : { prefix }),
          ...(suffix === "" ? {} : { suffix }),
          start,
          end,
        },
      };
    }
  }
  return { ok: false, reason: "ambiguous" };
}

/** The payload fields of an anchor (offsets are the server's to derive). */
export function anchorPayload(anchor: Anchor) {
  return {
    exact_quote: anchor.exact_quote,
    ...(anchor.prefix === undefined ? {} : { prefix: anchor.prefix }),
    ...(anchor.suffix === undefined ? {} : { suffix: anchor.suffix }),
  };
}

export interface Segment {
  start: number;
  end: number;
  /** Excerpt ids covering the whole segment. */
  excerpts: string[];
}

/** Splits text offsets into segments so stored excerpts can be highlighted without altering it. */
export function segments(
  length: number,
  excerpts: readonly { id: string; start: number; end: number }[],
): Segment[] {
  const cuts = new Set<number>([0, length]);
  for (const e of excerpts) {
    cuts.add(Math.min(Math.max(e.start, 0), length));
    cuts.add(Math.min(Math.max(e.end, 0), length));
  }
  const sorted = [...cuts].sort((a, b) => a - b);
  const out: Segment[] = [];
  for (let i = 0; i + 1 < sorted.length; i++) {
    const start = sorted[i] as number;
    const end = sorted[i + 1] as number;
    if (end > start) {
      out.push({
        start,
        end,
        excerpts: excerpts.filter((e) => e.start <= start && e.end >= end).map((e) => e.id),
      });
    }
  }
  return out;
}

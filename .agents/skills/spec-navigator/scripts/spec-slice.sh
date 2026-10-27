#!/bin/sh
# spec-slice.sh — print a minimal slice of the cboard specs.
# Usage:
#   spec-slice.sh WB-01 | INV-27 | D5 | T21     one ID (row + table header + cross-refs)
#   spec-slice.sh prd:140-160 | research:371-408  line range (max 80 lines)
#   spec-slice.sh -s "Four layers of cleanup"   one section, heading to next heading
#   spec-slice.sh -g "getPredictedEvents"       grep both docs (file:line, truncated)
#   spec-slice.sh --toc                         heading list with line numbers
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../../../.." && pwd)
PRD="docs/cboard_prd.md"
RES="docs/cboard.research.md"
INV="docs/invariants.md"
MAX=80
cd "$ROOT"

usage() { sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
[ $# -ge 1 ] || usage

docfile() {
  case "$1" in
    prd) echo "$PRD" ;;
    research|res) echo "$RES" ;;
    invariants|inv) echo "$INV" ;;
    *) echo "unknown doc '$1' (use prd, research, or invariants)" >&2; exit 2 ;;
  esac
}

case "$1" in
  -h|--help) usage ;;
  --toc)
    for f in "$PRD" "$RES" "$INV"; do echo "== $f"; grep -n '^#' "$f"; done
    exit 0 ;;
  -g)
    [ $# -ge 2 ] || usage
    grep -n -- "$2" "$PRD" "$RES" "$INV" | cut -c1-220 || echo "no match: $2"
    exit 0 ;;
  -s)
    [ $# -ge 2 ] || usage
    for f in "$PRD" "$RES" "$INV"; do
      awk -v want="$2" -v f="$f" -v max="$MAX" '
        /^#/ { lvl = index($0, " ") - 1
               if (on && lvl <= onlvl) exit
               t = substr($0, lvl + 2)
               if (!on && index(tolower(t), tolower(want)) == 1) { on = 1; onlvl = lvl; print "== " f ":" NR } }
        on { if (++n > max) { print "... (truncated at " max " lines; use a line range)"; exit } print }
      ' "$f"
    done
    exit 0 ;;
  *:*)
    doc=${1%%:*}; range=${1#*:}
    f=$(docfile "$doc")
    a=${range%-*}; b=${range#*-}
    [ "$b" -ge "$a" ] 2>/dev/null || { echo "bad range: $range" >&2; exit 2; }
    [ $((b - a)) -lt "$MAX" ] || b=$((a + MAX - 1))
    echo "== $f:$a-$b"
    sed -n "${a},${b}p" "$f"
    exit 0 ;;
esac

# --- ID lookup -------------------------------------------------------------
id=$(echo "$1" | tr '[:lower:]' '[:upper:]')
case "$id" in
  WB-*|SRC-*|EV-*|AI-*|NB-*|COL-*|UND-*|EXP-*)
    pre=${id%%-*}; num=${id#*-}
    id=$(printf '%s-%02d' "$pre" "$num" 2>/dev/null) || { echo "bad ID: $1" >&2; exit 2; } ;;
  INV-[0-9]*|D[0-9]*|T[0-9]*) ;;
  *) echo "unrecognized ID: $1" >&2; usage ;;
esac

found=0
for f in "$PRD" "$RES" "$INV"; do
  out=$(awk -v id="$id" -v f="$f" '
    function cell1(s,  c) { c = s; sub(/^\| */, "", c); sub(/ *\|.*/, "", c); return c }
    /^#/ { sect = $0 }
    /^\| *-/ { hdr = prev }
    { c = cell1($0)
      if ($0 ~ /^\|/ && (c == id || index(c, id " ") == 1)) {
        print "== " f ":" NR "  (" sect ")"; print hdr; print $0; hit = 1
      }
      prev = $0 }
    END { exit hit ? 0 : 1 }
  ' "$f") && { echo "$out"; found=1; }
done

# Cross-references: other table rows / lines that cite this ID (exact token).
refs=$(awk -v id="$id" '
  { line = $0; hit = 0
    while ((i = index(line, id)) > 0) {
      nxt = substr(line, i + length(id), 1)
      prv = (i > 1) ? substr(line, i - 1, 1) : " "
      if (nxt !~ /[0-9]/ && prv !~ /[A-Z0-9-]/) { hit = 1; break }
      line = substr(line, i + length(id))
    }
    if (!hit) next
    c = $0; sub(/^\| */, "", c); sub(/ *\|.*/, "", c)
    if ($0 ~ /^\|/ && (c == id || index(c, id " ") == 1)) next
    label = ($0 ~ /^\|/) ? c : substr($0, 1, 60)
    printf "%s:%d [%s]\n", FILENAME, FNR, label
  }' "$PRD" "$RES" "$INV")

if [ "$found" -eq 0 ]; then
  case "$id" in
    INV-*) echo "$id: not defined in docs/ (defined in the v3/v4 references, which are not in this repo); inferred from citations below." ;;
    *) echo "$id: no definition row found." ;;
  esac
fi
[ -n "$refs" ] && { echo "-- cited by:"; echo "$refs"; }
[ "$found" -eq 1 ] || [ -n "$refs" ] || exit 1
exit 0

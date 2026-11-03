import type {
  AuthorKind,
  ContributionEdgeInput,
  ContributionNodeInput,
  Creator,
  DerivedFrom,
  ExcalidrawElement,
  Project,
  Role,
} from "../shared/types";
import { assignIndex, normalizeElement } from "./boards";
import { runContribution } from "./contributions";
import type { Store } from "./store";

export const SEED_TOKENS = {
  private: "cbp_dev_private_dana",
  public: "cbp_dev_public_dana",
  cboard: "cbp_dev_cboard_dana",
} as const;

export const SEED_IDS = {
  privateProject: "proj_field",
  publicProject: "proj_heat",
  privateHuman: "board_field_human",
  privateAi: "board_field_ai",
  publicHuman: "board_heat_human",
  publicAi: "board_heat_ai",
  privateHuman2: "board_field_human2",
  privateAi2: "board_field_ai2",
  cboardProject: "proj_cboard",
  cboardHuman: "board_cboard_human",
  cboardAi: "board_cboard_ai",
  cboardToken: "tok_seed_cboard",
  privateToken: "tok_seed_private",
  publicToken: "tok_seed_public",
} as const;

const SEED_AGENT: Creator = { tokenId: "tok_seed_agent", label: "Seed agent", userId: "dana" };

interface BoardSeed {
  humanBoardId: string;
  aiBoardId: string;
  prefix: string;
  labels: [string, string, string];
  note: string;
  aiLabel: string;
  humanOnAi: string;
}

function put(
  store: Store,
  boardId: string,
  partial: Partial<ExcalidrawElement> & { type: string; id: string },
  authorKind: AuthorKind,
  authorId: string,
  derivedFrom?: DerivedFrom[],
): ExcalidrawElement {
  const data = normalizeElement(partial);
  assignIndex(store.boardElements(boardId), data);
  const stored = {
    data,
    version: data.version,
    versionNonce: data.versionNonce,
    authorKind,
    authorId,
    createdByKind: authorKind,
    seq: store.nextSeq(boardId),
  };
  store.boardElements(boardId)[data.id] = derivedFrom ? { ...stored, derivedFrom } : stored;
  return data;
}

function wrapLabel(text: string, max: number): string[] {
  const lines: string[] = [];
  let cur = "";
  for (const w of text.split(" ")) {
    if (cur && cur.length + 1 + w.length > max) {
      lines.push(cur);
      cur = w;
    } else cur = cur ? `${cur} ${w}` : w;
  }
  if (cur) lines.push(cur);
  return lines.length ? lines : [""];
}

function labelled(
  store: Store,
  boardId: string,
  id: string,
  x: number,
  y: number,
  label: string,
  authorKind: AuthorKind,
  authorId: string,
  derivedFrom?: DerivedFrom[],
  type = "rectangle",
): void {
  // Wrap at ~16 chars/line (Excalifont 20px is ~13px per char) and size the container to fit.
  const lines = wrapLabel(label, 16);
  const longest = Math.max(...lines.map((l) => l.length));
  const textW = Math.round(longest * 13);
  const textH = lines.length * 25;
  const width = Math.max(200, textW + 40);
  const height = Math.max(90, textH + 40);
  put(
    store,
    boardId,
    {
      id,
      type,
      x,
      y,
      width,
      height,
      backgroundColor: authorKind === "agent" ? "#d0ebff" : "#fff3bf",
      roundness: { type: 3 },
      boundElements: [{ id: `${id}_t`, type: "text" }],
    },
    authorKind,
    authorId,
    derivedFrom,
  );
  put(
    store,
    boardId,
    {
      id: `${id}_t`,
      type: "text",
      x: x + Math.round((width - textW) / 2),
      y: y + Math.round((height - textH) / 2),
      width: textW,
      height: textH,
      text: lines.join("\n"),
      originalText: label,
      containerId: id,
      textAlign: "center",
      verticalAlign: "middle",
    },
    authorKind,
    authorId,
    derivedFrom,
  );
}

function seedBoards(store: Store, s: BoardSeed): void {
  const dana = "dana";
  const [a, b, c] = s.labels;
  const h = (n: string): string => `${s.prefix}_h_${n}`;
  labelled(store, s.humanBoardId, h("a"), 80, 80, a, "human", dana);
  labelled(store, s.humanBoardId, h("b"), 480, 80, b, "human", dana);
  labelled(store, s.humanBoardId, h("c"), 250, 280, c, "human", dana);
  put(
    store,
    s.humanBoardId,
    {
      id: h("arrow"),
      type: "arrow",
      x: 340,
      y: 125,
      width: 140,
      height: 0,
      points: [
        [0, 0],
        [140, 0],
      ],
      startBinding: { elementId: h("a"), focus: 0, gap: 4 },
      endBinding: { elementId: h("b"), focus: 0, gap: 4 },
      endArrowhead: "arrow",
    },
    "human",
    dana,
  );
  put(
    store,
    s.humanBoardId,
    {
      id: h("note"),
      type: "text",
      x: 80,
      y: 420,
      text: s.note,
      originalText: s.note,
      fontSize: 20,
    },
    "human",
    dana,
  );

  // AI board: two agent-created elements derived from human elements + one human-created element.
  const agentId = "tok_seed_agent";
  labelled(store, s.aiBoardId, `${s.prefix}_ai_1`, 80, 80, s.aiLabel, "agent", agentId, [
    { elementId: h("a"), version: 1 },
    { elementId: h("b"), version: 1 },
  ]);
  labelled(
    store,
    s.aiBoardId,
    `${s.prefix}_ai_2`,
    480,
    80,
    `Open question on: ${c}`,
    "agent",
    agentId,
    [{ elementId: h("c"), version: 1 }],
    "ellipse",
  );
  labelled(store, s.aiBoardId, `${s.prefix}_ai_human`, 250, 280, s.humanOnAi, "human", dana);
}

function contrib(
  store: Store,
  projectId: string,
  id: string,
  summary: string,
  nodes: ContributionNodeInput[],
  edges: ContributionEdgeInput[] = [],
  creator: Creator = SEED_AGENT,
): void {
  runContribution(store, creator, projectId, { contributionId: id, summary, nodes, edges });
}

type N = [ref: string, type: string, title: string, body: string, status?: string | undefined];
const node = (
  [ref, type, title, body, status]: N,
  extra: Partial<ContributionNodeInput> = {},
): ContributionNodeInput => ({
  ref,
  type,
  title,
  body,
  ...(status ? { status } : {}),
  ...extra,
});
const edge = (type: string, from: string, to: string): ContributionEdgeInput => ({
  type,
  from,
  to,
});

function seedFieldGraph(store: Store): void {
  const p = SEED_IDS.privateProject;
  const url = (
    u: string,
  ): { provenance: { kind: "url"; ref: string }[]; derivation: "extracted" } => ({
    provenance: [{ kind: "url", ref: u }],
    derivation: "extracted",
  });
  contrib(
    store,
    p,
    "seed-field-1",
    "Initial research on offline note capture",
    [
      node([
        "q1",
        "question",
        "How do field researchers capture notes offline?",
        "Scope: ethnographers and ecologists working without reliable connectivity.",
      ]),
      node(["q2", "question", "Which sync model fits unreliable rural connectivity?", ""]),
      node(
        [
          "s1",
          "source",
          "Interview study of ethnographers' note-taking habits",
          "Semi-structured interviews, n=14.",
          undefined,
        ],
        url("https://example.org/field-notes-study"),
      ),
      node(
        [
          "s2",
          "source",
          "Survey of CRDT-based sync approaches",
          "Overview of operation-based and state-based CRDTs.",
          undefined,
        ],
        url("https://example.org/crdt-survey"),
      ),
      node(
        [
          "ex1",
          "excerpt",
          "Excerpt: typing slows observation",
          '"I stop watching when I type." (participant 7)',
        ],
        { provenance: [{ kind: "excerpt", ref: "s1#p7" }] },
      ),
      node(
        [
          "c1",
          "claim",
          "Researchers prefer voice memos over typing in the field",
          "Reported by 9 of 14 interviewees.",
          "disputed",
        ],
        { derivation: "extracted" },
      ),
      node(
        [
          "c2",
          "claim",
          "Researchers prefer typed notes over voice memos in the field",
          "Reported by 5 of 14 interviewees; privacy concerns with audio.",
          "disputed",
        ],
        { derivation: "inferred" },
      ),
      node([
        "c3",
        "claim",
        "Last-write-wins sync loses edits on poor connections",
        "Documented in the CRDT survey, section 3.",
      ]),
      node([
        "h1",
        "hypothesis",
        "Offline-first with background sync improves note completeness",
        "To be tested in the pilot.",
      ]),
      node([
        "i1",
        "idea",
        "Photo-first capture with later annotation",
        "Take a photo, add text or voice later.",
      ]),
    ],
    [
      edge("supports", "s1", "c1"),
      edge("supports", "ex1", "c2"),
      edge("contradicts", "c1", "c2"),
      edge("supports", "s2", "c3"),
      edge("supports", "c3", "h1"),
      edge("answers", "c1", "q1"),
      edge("answers", "c3", "q2"),
      edge("derived_from", "ex1", "s1"),
    ],
  );
  // A returned (conflicting) contribution so the activity list shows both outcomes.
  contrib(
    store,
    p,
    "seed-field-dup",
    "Add claim about voice memos (retry)",
    [
      node([
        "dup",
        "claim",
        "Researchers prefer VOICE memos over typing in the field!",
        "Same claim, resubmitted.",
      ]),
    ],
    [],
    { tokenId: "tok_seed_private", label: "Claude Code (seed)", userId: "dana" },
  );
  contrib(
    store,
    p,
    "seed-field-2",
    "Requirements, decisions and plan",
    [
      node([
        "r1",
        "requirement",
        "Notes can be created without a connection",
        "Creating, editing and deleting a note must work fully offline.",
        "accepted",
      ]),
      node([
        "r2",
        "requirement",
        "Sync resumes automatically when connectivity returns",
        "",
        "accepted",
      ]),
      node([
        "d1",
        "decision",
        "Use a local SQLite store with a change log",
        "Options: SQLite + log, IndexedDB, CRDT library. Chosen for simplicity and debuggability.",
        "decided",
      ]),
      node([
        "k1",
        "risk",
        "Merge conflicts frustrate users",
        "Mitigate with per-field merge and a visible conflict inbox.",
        "open",
      ]),
      node([
        "o1",
        "open_issue",
        "Is voice transcription in scope for v1?",
        "Depends on the voice vs typing finding.",
        "open",
      ]),
      node(["p1", "plan", "Pilot plan: offline capture", "Two milestones over six weeks."]),
      node(["m1", "milestone", "M1: Local capture works offline", "", "in_progress"]),
      node(["m2", "milestone", "M2: Background sync", "", "todo"]),
      node(["t1", "task", "Implement local note store", "", "done"]),
      node(["t2", "task", "Implement change log", "", "in_progress"]),
      node(["t3", "task", "Implement sync worker", "", "todo"]),
    ],
    [
      edge("implements", "d1", "r1"),
      edge("part_of", "m1", "p1"),
      edge("part_of", "m2", "p1"),
      edge("part_of", "t1", "m1"),
      edge("part_of", "t2", "m1"),
      edge("part_of", "t3", "m2"),
      edge("depends_on", "t2", "t1"),
      edge("depends_on", "t3", "t2"),
      edge("implements", "t1", "r1"),
      edge("blocks", "k1", "m2"),
    ],
  );
  const r1 = store.state.contributions["seed-field-2"]?.receipt.createdNodeIds.r1 ?? "";
  contrib(
    store,
    p,
    "seed-field-3",
    "Handoff and whiteboard interpretation",
    [
      node([
        "u1",
        "status_update",
        "Status: M1 half done",
        "Local store finished; change log in progress.",
        "current",
      ]),
      node([
        "hn1",
        "handoff_note",
        "Handoff: next agent picks up the change log",
        "What changed: local store merged. Next: change log, then sync worker. Blockers: none.",
        "current",
      ]),
      node(
        [
          "bi1",
          "board_interpretation",
          "Human board: capture feeds sync feeds review",
          "Three boxes: Capture, Sync and Review, with an arrow from Capture to Sync.",
          undefined,
        ],
        {
          provenance: [
            { kind: "board_element", ref: `${SEED_IDS.privateHuman}/fld_h_a`, detail: "v1" },
            { kind: "board_element", ref: `${SEED_IDS.privateHuman}/fld_h_arrow`, detail: "v1" },
          ],
        },
      ),
    ],
    [edge("mentions", "bi1", r1)],
  );
}

function seedHeatGraph(store: Store): void {
  const p = SEED_IDS.publicProject;
  contrib(
    store,
    p,
    "seed-heat-1",
    "Initial research on urban heat islands",
    [
      node(["q1", "question", "Which interventions reduce street-level temperature most?", ""]),
      node(["q2", "question", "How is the urban heat island effect measured?", ""]),
      node(
        [
          "s1",
          "source",
          "Satellite land-surface temperature dataset",
          "Landsat-derived, 30 m resolution.",
          undefined,
        ],
        {
          provenance: [{ kind: "url", ref: "https://example.org/lst-dataset" }],
          derivation: "extracted",
        },
      ),
      node(
        [
          "s2",
          "source",
          "Review of green roof field trials",
          "Meta-analysis of 31 trials.",
          undefined,
        ],
        {
          provenance: [{ kind: "url", ref: "https://example.org/green-roofs" }],
          derivation: "extracted",
        },
      ),
      node(
        [
          "ex1",
          "excerpt",
          "Excerpt: tree canopy cooling",
          "Street trees reduced afternoon air temperature by 1-2 C on average.",
          undefined,
        ],
        { provenance: [{ kind: "excerpt", ref: "s2#table-4" }] },
      ),
      node([
        "c1",
        "claim",
        "Street trees cool neighbourhoods more than reflective roofs",
        "Based on pedestrian-level measurements.",
        "disputed",
      ]),
      node([
        "c2",
        "claim",
        "Reflective roofs cool neighbourhoods more than street trees",
        "Based on rooftop and satellite measurements.",
        "disputed",
      ]),
      node([
        "c3",
        "claim",
        "Satellite surface temperature overstates pedestrian-level heat",
        "Surface and air temperature differ.",
        undefined,
      ]),
      node([
        "h1",
        "hypothesis",
        "Canopy cover above 30 percent keeps blocks under the city heat threshold",
        "",
      ]),
      node(["i1", "idea", "Pair satellite data with a low-cost sensor network", ""]),
    ],
    [
      edge("supports", "ex1", "c1"),
      edge("supports", "s1", "c2"),
      edge("contradicts", "c1", "c2"),
      edge("supports", "s2", "c1"),
      edge("qualifies", "c3", "c2"),
      edge("supports", "c1", "h1"),
      edge("answers", "c1", "q1"),
      edge("answers", "c3", "q2"),
    ],
  );
  contrib(
    store,
    p,
    "seed-heat-dup",
    "Add canopy claim (retry)",
    [
      node([
        "dup",
        "claim",
        "street trees cool neighbourhoods more than reflective roofs",
        "Resubmitted.",
      ]),
    ],
    [],
    { tokenId: "tok_seed_public", label: "Claude Code (seed)", userId: "dana" },
  );
  contrib(
    store,
    p,
    "seed-heat-2",
    "Requirements, decisions and plan",
    [
      node([
        "r1",
        "requirement",
        "Report must compare at least three interventions",
        "",
        "accepted",
      ]),
      node(["r2", "requirement", "All figures cite a dataset", "", "accepted"]),
      node([
        "d1",
        "decision",
        "Use pedestrian-level measurements as the primary metric",
        "Surface temperature kept as a secondary metric.",
        "decided",
      ]),
      node(["k1", "risk", "Sensor data may be too sparse in some districts", "", "open"]),
      node(["o1", "open_issue", "Which districts to sample first?", "", "open"]),
      node(["p1", "plan", "Study plan", "Data gathering, analysis, report."]),
      node(["m1", "milestone", "M1: Data collected", "", "in_progress"]),
      node(["m2", "milestone", "M2: Draft report", "", "todo"]),
      node(["t1", "task", "Download satellite tiles", "", "done"]),
      node(["t2", "task", "Calibrate sensors", "", "in_progress"]),
      node(["t3", "task", "Write analysis notebook", "", "todo"]),
    ],
    [
      edge("implements", "d1", "r1"),
      edge("part_of", "m1", "p1"),
      edge("part_of", "m2", "p1"),
      edge("part_of", "t1", "m1"),
      edge("part_of", "t2", "m1"),
      edge("part_of", "t3", "m2"),
      edge("depends_on", "t3", "t2"),
      edge("depends_on", "t2", "t1"),
      edge("blocks", "k1", "m2"),
    ],
  );
  contrib(
    store,
    p,
    "seed-heat-3",
    "Handoff, whiteboard interpretation and repository context",
    [
      node([
        "u1",
        "status_update",
        "Status: data collection under way",
        "Satellite tiles downloaded; sensors being calibrated.",
        "current",
      ]),
      node([
        "hn1",
        "handoff_note",
        "Handoff: analysis notebook is next",
        "What changed: tiles ready. Next: notebook. Blockers: sensor calibration.",
        "current",
      ]),
      node(
        [
          "bi1",
          "board_interpretation",
          "Human board: sources feed analysis feeds report",
          "Three boxes with an arrow from Sources to Analysis.",
          undefined,
        ],
        {
          provenance: [
            { kind: "board_element", ref: `${SEED_IDS.publicHuman}/heat_h_a`, detail: "v1" },
          ],
        },
      ),
      node(
        [
          "repo",
          "repository",
          "heat-analysis (git)",
          "Private analysis repository; hidden from anonymous readers.",
          undefined,
        ],
        {
          provenance: [
            { kind: "repo", ref: "git@example.org:team/heat-analysis.git", detail: "abc1234" },
          ],
          derivation: "extracted",
        },
      ),
      node(["f1", "file", "analysis/notebook.py", "Entry point for the analysis.", undefined], {
        provenance: [{ kind: "repo", ref: "analysis/notebook.py", detail: "abc1234:1-120" }],
        derivation: "extracted",
      }),
      node(["f2", "file", "analysis/sensors.py", "Sensor calibration helpers.", undefined], {
        provenance: [{ kind: "repo", ref: "analysis/sensors.py", detail: "abc1234:1-80" }],
        derivation: "extracted",
      }),
    ],
    [edge("contains", "repo", "f1"), edge("contains", "repo", "f2"), edge("imports", "f1", "f2")],
  );
}

/**
 * Private dogfooding project "cboard" (Dana owner only). Idempotent and run on every start, so an
 * existing data/state.json gets it added without a reseed; the graph is filled by
 * scripts/import-docs.ts through MCP, never by the seed.
 */
function seedCboardProject(store: Store): void {
  const s = store.state;
  if (s.projects[SEED_IDS.cboardProject]) return;
  const now = new Date().toISOString();
  if (!("dana" in s.users)) s.users.dana = { id: "dana", name: "Dana", color: "#e03131" };
  s.projects[SEED_IDS.cboardProject] = {
    id: SEED_IDS.cboardProject,
    name: "cboard",
    description: "cboard's own requirements, decisions and plan, for dogfooding (private).",
    visibility: "private",
    createdAt: now,
  };
  s.members.push({ projectId: SEED_IDS.cboardProject, userId: "dana", role: "owner" });
  s.boards[SEED_IDS.cboardHuman] = {
    id: SEED_IDS.cboardHuman,
    projectId: SEED_IDS.cboardProject,
    surface: "human",
    name: "Product map",
    archived: false,
    createdBy: { kind: "human", id: "dana" },
    createdAt: now,
  };
  s.boards[SEED_IDS.cboardAi] = {
    id: SEED_IDS.cboardAi,
    projectId: SEED_IDS.cboardProject,
    surface: "ai",
    name: "AI: Product map",
    archived: false,
    createdBy: { kind: "agent", id: "tok_seed_agent" },
    createdAt: now,
    sourceBoardIds: [SEED_IDS.cboardHuman],
  };
  s.tokens[SEED_IDS.cboardToken] = {
    id: SEED_IDS.cboardToken,
    label: "Claude Code (cboard dogfood)",
    token: SEED_TOKENS.cboard,
    userId: "dana",
    projectId: SEED_IDS.cboardProject,
    scopes: ["read", "contribute"],
    createdAt: now,
    revokedAt: null,
  };
  store.save();
}

export function seedStore(store: Store): void {
  seedMainProjects(store);
  seedCboardProject(store);
}

function seedMainProjects(store: Store): void {
  if (store.state.seeded) return;
  const s = store.state;
  const now = new Date().toISOString();
  s.users = {
    dana: { id: "dana", name: "Dana", color: "#e03131" },
    marco: { id: "marco", name: "Marco", color: "#1971c2" },
    riya: { id: "riya", name: "Riya", color: "#2f9e44" },
  };
  const projects: Project[] = [
    {
      id: SEED_IDS.privateProject,
      name: "Field notes app",
      description: "Offline-first note capture for field researchers (private).",
      visibility: "private",
      createdAt: now,
    },
    {
      id: SEED_IDS.publicProject,
      name: "Urban heat islands study",
      description: "What cools cities most? (public, read-only for visitors).",
      visibility: "public",
      createdAt: now,
    },
  ];
  for (const p of projects) {
    s.projects[p.id] = p;
    const roles: [string, Role][] = [
      ["dana", "owner"],
      ["marco", "editor"],
      ["riya", "viewer"],
    ];
    for (const [userId, role] of roles) s.members.push({ projectId: p.id, userId, role });
  }
  const boards: [string, string, "human" | "ai"][] = [
    [SEED_IDS.privateHuman, SEED_IDS.privateProject, "human"],
    [SEED_IDS.privateAi, SEED_IDS.privateProject, "ai"],
    [SEED_IDS.publicHuman, SEED_IDS.publicProject, "human"],
    [SEED_IDS.publicAi, SEED_IDS.publicProject, "ai"],
  ];
  const names: Record<string, string> = {
    [SEED_IDS.privateHuman]: "Product flow",
    [SEED_IDS.privateAi]: "AI: Product flow",
    [SEED_IDS.publicHuman]: "Study design",
    [SEED_IDS.publicAi]: "AI: Study design",
    [SEED_IDS.privateHuman2]: "Interview notes",
    [SEED_IDS.privateAi2]: "AI: Interview notes",
  };
  const sources: Record<string, string> = {
    [SEED_IDS.privateAi]: SEED_IDS.privateHuman,
    [SEED_IDS.publicAi]: SEED_IDS.publicHuman,
    [SEED_IDS.privateAi2]: SEED_IDS.privateHuman2,
  };
  boards.push(
    [SEED_IDS.privateHuman2, SEED_IDS.privateProject, "human"],
    [SEED_IDS.privateAi2, SEED_IDS.privateProject, "ai"],
  );
  for (const [id, projectId, surface] of boards) {
    const src = sources[id];
    s.boards[id] = {
      id,
      projectId,
      surface,
      name: names[id] ?? id,
      archived: false,
      createdBy:
        surface === "human"
          ? { kind: "human", id: "dana" }
          : { kind: "agent", id: "tok_seed_agent" },
      createdAt: now,
      ...(src ? { sourceBoardIds: [src] } : {}),
    };
  }

  s.tokens[SEED_IDS.privateToken] = {
    id: SEED_IDS.privateToken,
    label: "Claude Code (seed)",
    token: SEED_TOKENS.private,
    userId: "dana",
    projectId: SEED_IDS.privateProject,
    scopes: ["read", "write_ai_board", "contribute"],
    createdAt: now,
    revokedAt: null,
  };
  s.tokens[SEED_IDS.publicToken] = {
    id: SEED_IDS.publicToken,
    label: "Claude Code (seed)",
    token: SEED_TOKENS.public,
    userId: "dana",
    projectId: SEED_IDS.publicProject,
    scopes: ["read", "write_ai_board", "contribute"],
    createdAt: now,
    revokedAt: null,
  };

  seedBoards(store, {
    humanBoardId: SEED_IDS.privateHuman,
    aiBoardId: SEED_IDS.privateAi,
    prefix: "fld",
    labels: ["Capture notes offline", "Sync when connected", "Review and share"],
    note: "Question: do researchers prefer voice or typing?",
    aiLabel: "Capture to sync pipeline",
    humanOnAi: "Dana: keep this box, it is mine",
  });
  seedBoards(store, {
    humanBoardId: SEED_IDS.publicHuman,
    aiBoardId: SEED_IDS.publicAi,
    prefix: "heat",
    labels: ["Sources", "Analysis", "Report"],
    note: "Compare trees, reflective roofs and green roofs.",
    aiLabel: "Sources to analysis",
    humanOnAi: "Dana: sampling districts TBD",
  });

  // Second board pair for the private project.
  const iv = (n: string): string => `fldiv_h_${n}`;
  const ivH = SEED_IDS.privateHuman2;
  labelled(
    store,
    ivH,
    iv("a"),
    80,
    80,
    "Participant 7 stops watching when typing",
    "human",
    "dana",
  );
  labelled(store, ivH, iv("b"), 480, 80, "Voice memos feel awkward in public", "human", "marco");
  labelled(store, ivH, iv("c"), 250, 280, "Photos are the fastest capture", "human", "dana");
  const iA = SEED_IDS.privateAi2;
  labelled(store, iA, "fldiv_ai_1", 80, 80, "Theme: capture friction", "agent", "tok_seed_agent", [
    { elementId: iv("a"), version: 1 },
    { elementId: iv("b"), version: 1 },
  ]);
  labelled(
    store,
    iA,
    "fldiv_ai_2",
    480,
    80,
    "Idea: photo-first capture",
    "agent",
    "tok_seed_agent",
    [{ elementId: iv("c"), version: 1 }],
    "ellipse",
  );

  seedFieldGraph(store);
  seedHeatGraph(store);
  s.seeded = true;
  store.save();
}

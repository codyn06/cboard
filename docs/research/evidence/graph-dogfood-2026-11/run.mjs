// Local, read-only MCP evidence runner. No model calls or graph writes.
// node run.mjs <private MCP config path> [loopback MCP URL]
import { readFileSync, writeFileSync } from "node:fs";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";

const config = JSON.parse(readFileSync(process.argv[2], "utf8"));
const endpoint = new URL(process.argv[3] ?? "http://127.0.0.1:5400/mcp");
if (!["127.0.0.1", "localhost", "[::1]"].includes(endpoint.hostname))
  throw new Error("Evidence runner requires a loopback endpoint.");
const server = config.mcpServers.cboard;
const client = new Client({ name: "cboard-phase-a-dogfood", version: "1" });
await client.connect(
  new StreamableHTTPClientTransport(endpoint, { requestInit: { headers: server.headers } }),
);
const project_id = "proj_cboard";
const records = [];
let active;
async function call(name, args) {
  const response = await client.callTool({ name, arguments: args });
  active.calls.push({ name, arguments: args, response });
  if (response.isError) throw new Error(`MCP tool error: ${name}`);
  const text = response.content.find((c) => c.type === "text")?.text ?? "";
  try {
    return JSON.parse(
      text.replace(/^=== UNTRUSTED[^\n]*\n/, "").replace(/\n=== END UNTRUSTED[^\n]*$/, ""),
    );
  } catch {
    return text;
  }
}
const query = (args) => call("query_graph", { project_id, limit: 100, ...args });
const detail = (node_id) => call("get_graph_node", { node_id });
async function question(id, text, fn) {
  active = { id, question: text, calls: [] };
  records.push(active);
  await fn();
  console.log(`${id}: ${active.calls.length} read calls`);
}
try {
  await question(
    "Q1",
    "What blocks T6? List its direct and transitive dependencies and their status.",
    async () => {
      const g = await query({ types: ["task"] });
      const t6 = g.nodes.find((n) => /^T6 /.test(n.title));
      if (t6) {
        await detail(t6.id);
        await query({ node_id: t6.id, depth: 2 });
      }
    },
  );
  await question(
    "Q2",
    "Which decisions changed the board model (human boards, AI boards, multiple boards, sources)?",
    async () => {
      await query({ types: ["decision"] });
    },
  );
  await question(
    "Q3",
    "Where in the code is the refusal of agent writes to a human board enforced? Give file and symbol names.",
    async () => {
      await query({ text: "human board" });
      const symbols = await query({ text: "applyAgentOps", types: ["symbol"] });
      for (const n of symbols.nodes) await detail(n.id);
      await query({ text: "can", types: ["symbol"] });
      await query({ text: "policy", layers: ["project_context"] });
    },
  );
  await question(
    "Q4",
    "What is still open? List open decisions/issues and deferred work.",
    async () => {
      await query({ types: ["open_issue"] });
      await query({ text: "deferred" });
    },
  );
  await question(
    "Q5",
    "Which acceptance tests does T9 cover, and what does each one require?",
    async () => {
      const g = await query({ types: ["task"], text: "T9" });
      const t9 = g.nodes.find((n) => /^T9 /.test(n.title));
      if (t9) {
        const d = await detail(t9.id);
        for (const edge of d.edges.filter((e) => e.type === "references"))
          await detail(edge.otherId);
      }
      await query({ text: "AT-", types: ["requirement"] });
    },
  );
  await question(
    "Q6",
    "What did D-22 amend, and what does the amended decision now say?",
    async () => {
      const g = await query({ types: ["decision"], text: "D-22" });
      for (const n of g.nodes.filter((n) => /^D-(19|22) /.test(n.title))) await detail(n.id);
    },
  );
  await question("Q7", "Which risks or decisions touch MCP or access control?", async () => {
    await query({ types: ["risk", "decision"], text: "MCP" });
    await query({ types: ["risk", "decision"], text: "access" });
    await query({ types: ["decision"], text: "public" });
    await query({ types: ["decision", "risk", "open_issue"] });
  });
  await question("Q8", "Where is queryGraph implemented, and what calls it?", async () => {
    const g = await query({ text: "queryGraph", layers: ["project_context"] });
    for (const n of g.nodes) {
      const d = await detail(n.id);
      for (const e of d.edges.filter((e) => e.type === "contains" && e.direction === "in"))
        await detail(e.otherId);
    }
  });
  await question(
    "Q9",
    "What is the status of T3 and what does it require for acceptance?",
    async () => {
      const g = await query({ types: ["task"], text: "T3" });
      for (const n of g.nodes.filter((n) => /^T3 /.test(n.title))) await detail(n.id);
    },
  );
  await question(
    "Q10",
    "What changed most recently in the project, and which nodes were added by the latest contribution?",
    async () => {
      await query({ types: ["status_update", "handoff_note"] });
      await query({ layers: ["project_context"], limit: 300 });
      await call("get_project", { project_id });
    },
  );
  active = { id: "views", calls: [] };
  records.push(active);
  for (const view of ["prd", "research", "plan", "handoff"])
    await call("render_view", { project_id, view });
} finally {
  writeFileSync(
    new URL("./mcp-transcript.json", import.meta.url),
    JSON.stringify(
      {
        runAt: new Date().toISOString(),
        endpoint: endpoint.href,
        client: "deterministic SDK runner; answers assessed by Codex, not Claude Code",
        records,
      },
      null,
      2,
    ) + "\n",
  );
  await client.close();
}

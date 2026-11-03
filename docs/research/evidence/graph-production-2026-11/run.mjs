// Local SDK dogfood only. The separate Claude Code/model-service check is deferred.
// CBOARD_PAT=<private env> node run.mjs [project UUID] [loopback endpoint]
import { readFileSync, writeFileSync } from "node:fs";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
const project_id = process.argv[2] ?? "019a4000-0000-7000-8000-000000000011";
const endpoint = new URL(process.argv[3] ?? "http://127.0.0.1:5394/mcp");
if (!["127.0.0.1", "localhost", "[::1]"].includes(endpoint.hostname))
  throw new Error("Local evidence requires loopback.");
if (!process.env.CBOARD_PAT) throw new Error("CBOARD_PAT is required.");
const client = new Client({ name: "cboard-production-dogfood", version: "1" });
await client.connect(
  new StreamableHTTPClientTransport(endpoint, {
    requestInit: { headers: { authorization: `Bearer ${process.env.CBOARD_PAT}` } },
  }),
);
const old = JSON.parse(
  readFileSync(new URL("../graph-dogfood-2026-11/mcp-transcript.json", import.meta.url), "utf8"),
);
const records = [];
let active;
let taskGraph;
async function call(name, args) {
  const response = await client.callTool({ name, arguments: args });
  active.calls.push({ name, arguments: args, response });
  if (response.isError) throw new Error(`Tool failed: ${name}`);
  return JSON.parse(response.content.find((c) => c.type === "text").text).data;
}
const query = (args) => call("query_graph", { project_id, limit: 100, ...args });
const node = (node_id) => call("get_graph_node", { project_id, node_id });
try {
  for (const original of old.records.filter((r) => r.id !== "views")) {
    active = { id: original.id, question: original.question, calls: [] };
    records.push(active);
    switch (original.id) {
      case "Q1": {
        taskGraph = await query({ types: ["task"] });
        const t6 = taskGraph.nodes.find((n) => /^T6 /.test(n.title));
        if (t6) {
          await node(t6.id);
          const t1 = taskGraph.nodes.find((n) => /^T1 /.test(n.title));
          if (t1) await call("graph_paths", { project_id, from: t6.id, to: t1.id, max_depth: 4 });
        }
        break;
      }
      case "Q2":
        await query({ types: ["decision"] });
        break;
      case "Q3": {
        const result = await query({ types: ["symbol"], text: "applyAgentOps" });
        for (const n of result.nodes.filter((n) => n.title.includes("#applyAgentOps")))
          await node(n.id);
        break;
      }
      case "Q4":
        await query({ types: ["open_issue"],statuses:["open"] });
        await query({ statuses: ["deferred"] });
        break;
      case "Q5": {
        const t9 = taskGraph.nodes.find((n) => /^T9 /.test(n.title));
        if (t9) {
          await node(t9.id);
          await query({ node_id: t9.id, depth: 1, types: ["acceptance_criterion"] });
        }
        break;
      }
      case "Q6": {
        const result = await query({ types: ["decision"], text: "D-22" });
        for (const n of result.nodes.filter((n) => /^D-(19|22) /.test(n.title))) await node(n.id);
        break;
      }
      case "Q7":
        await query({ types: ["risk", "decision", "open_issue"], text: "MCP" });
        break;
      case "Q8": {
        const result = await query({ types: ["symbol"], text: "queryGraph" });
        for (const n of result.nodes.filter(
          (n) => n.title.includes("#queryGraph") || n.title.includes("#GraphReader.queryGraph"),
        ))
          await node(n.id);
        break;
      }
      case "Q9": {
        const t3 = taskGraph.nodes.find((n) => /^T3 /.test(n.title));
        if (t3) await node(t3.id);
        break;
      }
      case "Q10": {
        const recent = await call("graph_activity", { project_id, limit: 3 });
        const latest = recent.items.find((i) => i.status === "applied");
        if (latest) {
          await call("graph_changed_since", {
            project_id,
            revision: Math.max(0, latest.revision - 1),
            limit: 100,
          });
        }
        break;
      }
    }
    console.log(`${active.id}: ${active.calls.length} read calls`);
  }
  active = { id: "handoff-and-duplicate", calls: [] };
  records.push(active);
  const contribution = {
    contributionId: "graph-first-production-handoff-v1",
    summary: "Graph-first production handoff",
    nodes: [
      {
        type: "handoff_note",
        title: "Graph-first production slice handoff",
        body: "Startup, agent access, typed graph, atomic Reviewer, bounded MCP reads, generated views and deterministic code context are implemented. Board waves remain next. Claude Code model-service validation is deferred by the owner.",
        provenance: [
          { kind: "url", ref: "https://github.com/codyn06/cboard/tree/feat/graph-first" },
        ],
      },
    ],
  };
  await call("submit_contribution", { project_id, contribution });
  await call("submit_contribution", {
    project_id,
    contribution: {
      ...contribution,
      contributionId: "graph-first-production-handoff-duplicate-v1",
    },
  });
} finally {
  writeFileSync(
    new URL("./mcp-transcript.json", import.meta.url),
    JSON.stringify(
      {
        runAt: new Date().toISOString(),
        client: "Local SDK; no Claude Code/model-service session",
        endpoint: endpoint.href,
        projectId: project_id,
        records,
      },
      null,
      2,
    ) + "\n",
  );
  await client.close();
}

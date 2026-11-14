import { describe, expect, it } from "vitest";
import {
  KNOWLEDGE_LAYERS,
  NODE_LAYERS,
  STATUS_VOCABULARY,
  guide,
  isKnowledgeType,
  knowledgeTypes,
  statusInVocabulary,
} from "@cboard/graph";

describe("graph guide vocabulary", () => {
  it("covers every knowledge type and no code type", () => {
    for (const type of Object.keys(NODE_LAYERS)) {
      if (type !== "excerpt") expect(Boolean(STATUS_VOCABULARY[type])).toBe(isKnowledgeType(type));
    }
    expect(KNOWLEDGE_LAYERS).toEqual(["research", "planning", "handoff", "whiteboard"]);
    expect(knowledgeTypes()).not.toContain("file");
  });
  it("accepts vocabulary, absent and code statuses; rejects free text", () => {
    expect(statusInVocabulary("task", "doing")).toBe(true);
    expect(statusInVocabulary("task", null)).toBe(true);
    expect(statusInVocabulary("file", "anything")).toBe(true);
    expect(statusInVocabulary("open_issue", "moot after owner decision")).toBe(false);
  });
  it("returns markdown and the vocabulary as JSON", () => {
    const g = guide();
    expect(g.markdown).toContain("ORPHAN_NODE");
    expect(g.statusVocabulary.decision).toContain("accepted");
    expect(() => JSON.stringify(g)).not.toThrow();
  });
  it("describes the research workflow", () => {
    const md = guide().markdown;
    expect(md).toContain("## Research workflow");
    expect(md).toContain("excerpt node part_of its source");
    expect(md).toContain("one claim per independently useful finding");
    expect(md).toContain('layers: ["research"] and search terms for the feature');
    expect(md).toContain("[[cite:<uuid>]]");
  });
});

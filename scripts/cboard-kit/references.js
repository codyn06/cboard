// Tests one reference project (a project of another cboard project read through its own token).
// Used by the connection check and the session brief; never throws and never prints the token.
import { describeWhoami, fetchWhoami, mcpCall } from "./mcp.js";
import { readReferenceToken } from "./config.js";

/**
 * @returns {Promise<{ name: string, ok: boolean, title?: string, readOnly?: boolean, message: string }>}
 *   `readOnly` is known only when the server answers `whoami`; a write-capable token makes `ok` true
 *   with a warning in `message` (the reference still works, it should just not be able to write).
 */
export async function checkReference(config, reference, { fetchImpl, timeoutMs = 5000 } = {}) {
  const { name, projectId } = reference;
  const token = readReferenceToken(reference);
  if (!token) {
    return {
      name,
      ok: false,
      message: `reference ${name}: token missing; create a graph:read token for project ${projectId} and save it to ${reference.tokenFileRel}`,
    };
  }
  const call = (tool) =>
    mcpCall({
      api: config.api,
      token,
      name: tool,
      timeoutMs,
      ...(fetchImpl ? { fetchImpl } : {}),
    });
  let projects;
  try {
    const listed = await call("list_projects");
    projects = Array.isArray(listed?.data) ? listed.data : [];
  } catch (error) {
    const rejected = error?.kind === "unauthorized";
    return {
      name,
      ok: false,
      message: rejected
        ? `reference ${name}: token rejected; create a new graph:read token for project ${projectId} and save it to ${reference.tokenFileRel}`
        : `reference ${name}: graph unreachable (${config.api}); retry later`,
    };
  }
  const project = projects.find((p) => p.id === projectId);
  if (!project) {
    return {
      name,
      ok: false,
      message: `reference ${name}: project ${projectId} is not visible to this token: the project owner must add you as a member`,
    };
  }
  const me = await fetchWhoami(() => call("whoami"));
  const info = me ? describeWhoami(me) : null;
  const title = String(project.title);
  if (info && !info.readOnly) {
    return {
      name,
      ok: true,
      title,
      readOnly: false,
      message: `reference ${name} ("${title}"): this token can write; use a graph:read token so the reference stays read-only`,
    };
  }
  return {
    name,
    ok: true,
    title,
    ...(info ? { readOnly: true } : {}),
    message: `reference ${name} ("${title}"): ${info ? "read-only" : "reachable (write access not checked: older server)"}`,
  };
}

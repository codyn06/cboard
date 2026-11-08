export const HOSTED_GRAPH: string;
export function graphTarget(
  env: Record<string, string | undefined>,
  root: string,
): { hosted: boolean; api: string; patFile: string };

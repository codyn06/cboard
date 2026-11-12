export function headersResult(
  env: Record<string, string | undefined>,
  cwd: string,
  importMetaUrl: string,
  referenceName?: string,
): { code: number; stdout?: string; stderr?: string };

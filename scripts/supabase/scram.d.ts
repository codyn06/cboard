export function scramVerifier(
  password: string,
  options?: { salt?: Buffer; iterations?: number },
): string;
export function isScramVerifier(value: string): boolean;

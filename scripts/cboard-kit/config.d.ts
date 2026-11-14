export const CONFIG_FILE: string;
export const DEFAULT_SERVER: string;
export const DEFAULT_TOKEN_FILE: string;
export const DEFAULT_TOKEN_ENV: string;
export const LOCAL_TOKEN_FILE: string;
export const DEFAULT_SYNC_COMMAND: string;
export function pinSyncCommand(command: string, version: unknown): string;
export function isStaleSyncCommand(command: unknown): boolean;
export class ConfigError extends Error {}
export interface CboardConfig {
  root: string;
  /** False when no .cboard.json exists (defaults only). */
  configured: boolean;
  hosted: boolean;
  api: string;
  projectId: string | undefined;
  tokenEnv: string;
  tokenFile: string;
  tokenFileRel: string;
  releaseBranch: string | undefined;
  goalNodeId: string | undefined;
  statusNodeFile: string | undefined;
  syncCommand: string;
  references: CboardReference[];
}
export interface CboardReference {
  name: string;
  projectId: string;
  tokenFile: string;
  tokenFileRel: string;
}
export const REFERENCE_NAME: RegExp;
export function referenceServer(name: string): string;
export function referenceTokenFile(name: string): string;
export function readReferenceToken(reference: CboardReference): string;
export function findRoot(start: string): string | null;
export function isGitRepo(start: string): boolean;
export function readConfigFile(root: string): Record<string, unknown> | null;
export function resolveConfig(
  env: Record<string, string | undefined>,
  root: string,
  options?: { required?: boolean },
): CboardConfig;
export function readToken(config: CboardConfig, env: Record<string, string | undefined>): string;
export function locateRoot(cwd: string, importMetaUrl: string): string;
export function isMain(importMetaUrl: string): boolean;
export function tokenFix(config: CboardConfig): string;
export const TOKEN_ENV_PATTERN: RegExp;
export function isLocalHost(url: URL): boolean;
export function isLocalOrHttps(url: URL): boolean;
export function isTrustedServer(origin: string, env: Record<string, string | undefined>): boolean;
export function validateTokenEnv(name: string): void;
export function validateRepoPath(root: string, path: string, key: string): void;

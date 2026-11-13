// Pure helpers for the project lifecycle UI (#92): which projects are listed, where a missing
// project sends the visitor, and the remembered last-used project.

interface Listed {
  id: string;
  archived: boolean;
}

export const LAST_PROJECT_KEY = "cboard.lastProject";

/** Active projects first-class; archived ones go to their own switcher group. */
export function partition<T extends Listed>(projects: T[]): { active: T[]; archived: T[] } {
  return {
    active: projects.filter((p) => !p.archived),
    archived: projects.filter((p) => p.archived),
  };
}

/** The most recently used active project, else the first active one, else none. */
export function landingProject(projects: Listed[], lastUsed: string | null): string | null {
  const active = projects.filter((p) => !p.archived);
  return active.find((p) => p.id === lastUsed)?.id ?? active[0]?.id ?? null;
}

export function readLastProject(): string | null {
  try {
    return localStorage.getItem(LAST_PROJECT_KEY);
  } catch {
    return null;
  }
}

export function rememberProject(id: string): void {
  try {
    localStorage.setItem(LAST_PROJECT_KEY, id);
  } catch {
    // Storage can be blocked; the first active project is the fallback.
  }
}

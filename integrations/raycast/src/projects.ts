// What `mojipad project list --json` prints, and what the commands show of it.
// This file imports nothing, so the tests can run it with plain Node.

export type Source = "saved" | "opened" | "git" | "vscode";

export interface Project {
  name: string;
  /** As Mojipad prints it: `~/…` for folders under the home folder. */
  path: string;
  tags: string[];
  source: Source;
  languages: string[];
  /** The folder is gone. */
  missing: boolean;
  /** Switched off in the project list. */
  disabled: boolean;
  /** 1 = the folder opened most recently in Mojipad. */
  openedRank?: number;
  /** Days since the last commit, checkout or pull. */
  gitActivityDays?: number;
}

const SOURCES: readonly Source[] = ["saved", "opened", "git", "vscode"];

const strings = (value: unknown): string[] =>
  Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];

const number = (value: unknown): number | undefined => (typeof value === "number" ? value : undefined);

/** Turn the command's output into projects. Entries that cannot be opened are skipped. */
export function parseProjects(output: string): Project[] {
  let data: unknown;
  try {
    data = JSON.parse(output);
  } catch {
    throw new Error(`mojipad output is not JSON: ${output.trim().slice(0, 120)}`);
  }
  if (!Array.isArray(data)) {
    throw new Error("mojipad did not print a list of projects");
  }
  return data.flatMap((raw): Project[] => {
    if (typeof raw !== "object" || raw === null) return [];
    const entry = raw as Record<string, unknown>;
    if (typeof entry.name !== "string" || typeof entry.path !== "string") return [];
    return [
      {
        name: entry.name,
        path: entry.path,
        tags: strings(entry.tags),
        // A source added by a newer Mojipad is shown with the saved projects, not lost.
        source: SOURCES.find((s) => s === entry.source) ?? "saved",
        languages: strings(entry.languages),
        missing: entry.missing === true,
        disabled: entry.disabled === true,
        openedRank: number(entry.opened_rank),
        gitActivityDays: number(entry.git_activity_days),
      },
    ];
  });
}

/** Folders the user switched off in the project list are not offered. */
export const visibleProjects = (projects: Project[]): Project[] => projects.filter((p) => !p.disabled);

export interface Group {
  title: string;
  projects: Project[];
}

const GROUPS: readonly { source: Source; title: string }[] = [
  { source: "saved", title: "Saved" },
  { source: "opened", title: "Recently opened" },
  { source: "git", title: "Git repositories" },
  { source: "vscode", title: "VS Code" },
];

/** Projects by where they came from, in a fixed order; empty groups are left out. */
export function groupProjects(projects: Project[]): Group[] {
  return GROUPS.map(({ source, title }) => {
    const members = projects.filter((p) => p.source === source);
    if (source === "opened") {
      members.sort((a, b) => (a.openedRank ?? Infinity) - (b.openedRank ?? Infinity));
    }
    return { title, projects: members };
  }).filter((group) => group.projects.length > 0);
}

/** `~/code/shop` → `/Users/me/code/shop`; any other path is returned as it is. */
export function expandHome(path: string, home: string): string {
  const base = home.replace(/\/+$/, "");
  if (path === "~") return base;
  return path.startsWith("~/") ? `${base}/${path.slice(2)}` : path;
}

/** How long ago a repository was last active, in words. */
export function activityLabel(days: number | undefined): string | undefined {
  if (days === undefined) return undefined;
  const plural = (n: number, unit: string) => `${n} ${unit}${n === 1 ? "" : "s"} ago`;
  if (days < 1) return "today";
  if (days < 2) return "yesterday";
  if (days < 7) return plural(days, "day");
  if (days < 30) return plural(Math.floor(days / 7), "week");
  if (days < 365) return plural(Math.floor(days / 30), "month");
  return plural(Math.floor(days / 365), "year");
}

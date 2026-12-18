// Running Mojipad from the extension. Only Node is used here (no Raycast
// API), so the tests can run it too.
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { promisify } from "node:util";

import { expandHome, parseProjects, type Project } from "./projects.ts";

const run = promisify(execFile);

export const BUNDLE_ID = "io.github.bjmayor.mojipad";

/** Where the mojipad command usually is: the app bundle, then Homebrew's link. */
const DEFAULT_COMMANDS = (home: string): string[] => [
  "/Applications/Mojipad.app/Contents/Resources/mojipad",
  `${home}/Applications/Mojipad.app/Contents/Resources/mojipad`,
  "/opt/homebrew/bin/mojipad",
  "/usr/local/bin/mojipad",
];

export type Resolved = { command: string } | { error: string };

/**
 * The command to run. A path set in the extension's preferences is used or
 * reported missing, never quietly replaced by another copy of Mojipad.
 */
export function resolveCommand(
  preference: string | undefined,
  home: string,
  exists: (path: string) => boolean = existsSync,
): Resolved {
  const configured = preference?.trim();
  if (configured) {
    const path = expandHome(configured, home);
    return exists(path)
      ? { command: path }
      : { error: `The Mojipad command in the extension preferences was not found: ${path}` };
  }
  const found = DEFAULT_COMMANDS(home).find(exists);
  return found
    ? { command: found }
    : {
        error:
          "Mojipad was not found in /Applications, ~/Applications or Homebrew. Install it from github.com/bjmayor/mojipad.",
      };
}

/** The projects Mojipad knows: the saved ones, or with `all` also recent folders, Git repositories and VS Code's list. */
export async function listProjects(
  command: string,
  all: boolean,
  env: NodeJS.ProcessEnv = process.env,
): Promise<Project[]> {
  const args = ["project", "list", "--json", ...(all ? ["--all"] : [])];
  try {
    const { stdout } = await run(command, args, { env, timeout: 30_000, maxBuffer: 16 * 1024 * 1024 });
    return parseProjects(stdout);
  } catch (error) {
    const stderr = (error as { stderr?: string }).stderr?.trim();
    if (stderr) throw new Error(`mojipad project list failed: ${stderr}`);
    throw error;
  }
}

/** The arguments for `/usr/bin/open`: these absolute paths, in Mojipad. */
export const openArgs = (paths: string[]): string[] => ["-b", BUNDLE_ID, ...paths];

/** Open files and folders in Mojipad (a folder opens as a project). */
export async function openInMojipad(paths: string[]): Promise<void> {
  await run("/usr/bin/open", openArgs(paths));
}

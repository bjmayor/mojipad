// The Raycast side of finding Mojipad: the preference, then the lookup.
import { getPreferenceValues } from "@raycast/api";
import { homedir } from "node:os";

import { resolveCommand } from "./cli.ts";

/** The mojipad command to run; throws a message the user can act on. */
export function mojipadCommand(): string {
  const resolved = resolveCommand(getPreferenceValues<Preferences>().mojipadCommand, homedir());
  if ("error" in resolved) throw new Error(resolved.error);
  return resolved.command;
}

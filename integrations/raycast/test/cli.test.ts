import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { BUNDLE_ID, listProjects, openArgs, resolveCommand } from "../src/cli.ts";

const HOME = "/Users/me";
const APP = "/Applications/Mojipad.app/Contents/Resources/mojipad";

test("uses the command in the app bundle first", () => {
  assert.deepEqual(resolveCommand(undefined, HOME, () => true), { command: APP });
  assert.deepEqual(resolveCommand("   ", HOME, () => true), { command: APP });
});

test("falls back to ~/Applications, then Homebrew", () => {
  assert.deepEqual(resolveCommand(undefined, HOME, (p) => p !== APP), {
    command: `${HOME}/Applications/Mojipad.app/Contents/Resources/mojipad`,
  });
  assert.deepEqual(resolveCommand(undefined, HOME, (p) => p === "/opt/homebrew/bin/mojipad"), {
    command: "/opt/homebrew/bin/mojipad",
  });
});

test("says so when Mojipad is not installed", () => {
  const resolved = resolveCommand(undefined, HOME, () => false);
  assert.ok("error" in resolved && /not found/.test(resolved.error));
});

test("a configured command is used, with ~ expanded", () => {
  assert.deepEqual(resolveCommand("~/bin/mojipad", HOME, (p) => p === `${HOME}/bin/mojipad`), {
    command: `${HOME}/bin/mojipad`,
  });
});

test("a configured command that is missing is reported, not replaced by another copy", () => {
  const resolved = resolveCommand("/opt/mine/mojipad", HOME, (p) => p === APP);
  assert.ok("error" in resolved && resolved.error.includes("/opt/mine/mojipad"));
});

test("opens the paths in Mojipad by its bundle id", () => {
  assert.deepEqual(openArgs(["/a/b", "/c d"]), ["-b", BUNDLE_ID, "/a/b", "/c d"]);
  assert.equal(BUNDLE_ID, "io.github.bjmayor.mojipad");
});

// Runs the real command on a throwaway data folder (MOJIPAD_DATA_DIR), so it
// never touches the user's projects. Skipped where Mojipad is not installed.
const installed = resolveCommand(undefined, homedir());
test("lists projects from the installed mojipad command", { skip: "error" in installed ? "Mojipad is not installed" : false }, async () => {
  if ("error" in installed) return;
  const root = mkdtempSync(join(tmpdir(), "mojipad-raycast-"));
  try {
    const data = join(root, "data");
    const folder = join(root, "shop");
    mkdirSync(data);
    mkdirSync(folder);
    const env = { ...process.env, MOJIPAD_DATA_DIR: data };
    execFileSync(installed.command, ["project", "add", folder, "--name", "test/shop", "--tag", "work"], { env });

    const projects = await listProjects(installed.command, false, env);
    assert.equal(projects.length, 1);
    assert.equal(projects[0].name, "test/shop");
    assert.equal(projects[0].source, "saved");
    assert.deepEqual(projects[0].tags, ["work"]);
    assert.ok(projects[0].path.endsWith("/shop"));
    assert.ok(existsSync(folder));

    // An empty list is `[]`, not the text the plain command prints.
    const empty = join(root, "empty");
    mkdirSync(empty);
    assert.deepEqual(await listProjects(installed.command, false, { ...process.env, MOJIPAD_DATA_DIR: empty }), []);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

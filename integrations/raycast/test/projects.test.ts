// The fixtures are the real output of `mojipad project list --json` and
// `list --all --json`, made from throwaway projects under ~/code (the
// `vscode` entries that `--all` reads from the developer's own VS Code list
// were removed).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { activityLabel, expandHome, groupProjects, parseProjects, visibleProjects } from "../src/projects.ts";

const fixture = (name: string) => readFileSync(new URL(`./fixtures/${name}`, import.meta.url), "utf8");

test("parses what `mojipad project list --json` prints", () => {
  const projects = parseProjects(fixture("list.json"));
  assert.deepEqual(
    projects.map((p) => [p.name, p.source]),
    [
      ["rs/shop", "saved"],
      ["go/api", "saved"],
      ["old/gone", "saved"],
      ["off/switched-off", "saved"],
    ],
  );
  const shop = projects[0];
  assert.equal(shop.path, "~/code/shop");
  assert.deepEqual(shop.tags, ["work", "rust"]);
  assert.deepEqual(shop.languages, ["Rust"]);
});

test("fields the CLI leaves out get defaults", () => {
  const [, api, gone, off] = parseProjects(fixture("list.json"));
  assert.deepEqual(api.tags, ["work"]);
  assert.deepEqual(gone.tags, []);
  assert.deepEqual(gone.languages, []);
  assert.equal(api.missing, false);
  assert.equal(gone.missing, true);
  assert.equal(off.disabled, true);
  assert.equal(api.disabled, false);
  assert.equal(api.openedRank, undefined);
});

test("reads the extra fields of `list --all --json`", () => {
  const projects = parseProjects(fixture("list-all.json"));
  const lib = projects.find((p) => p.name === "lib");
  assert.equal(lib?.source, "git");
  assert.equal(typeof lib?.gitActivityDays, "number");
  assert.deepEqual(lib?.languages, ["Go"]);
});

test("a folder switched off in the list is not offered", () => {
  const names = visibleProjects(parseProjects(fixture("list.json"))).map((p) => p.name);
  assert.deepEqual(names, ["rs/shop", "go/api", "old/gone"]);
});

test("groups by where a project came from, in a fixed order", () => {
  const groups = groupProjects(visibleProjects(parseProjects(fixture("list-all.json"))));
  assert.deepEqual(
    groups.map((g) => [g.title, g.projects.length]),
    [
      ["Saved", 3],
      ["Git repositories", 1],
    ],
  );
  assert.deepEqual(groupProjects([]), []);
});

test("recently opened folders come before the others in their group, by rank", () => {
  const base = { path: "~/x", tags: [], languages: [], missing: false, disabled: false };
  const groups = groupProjects([
    { ...base, name: "c", source: "opened", openedRank: 3 },
    { ...base, name: "a", source: "opened", openedRank: 1 },
    { ...base, name: "b", source: "opened", openedRank: 2 },
    { ...base, name: "v", source: "vscode" },
  ]);
  assert.deepEqual(groups[0].projects.map((p) => p.name), ["a", "b", "c"]);
  assert.equal(groups[0].title, "Recently opened");
  assert.equal(groups[1].title, "VS Code");
});

test("rejects output that is not a list of projects", () => {
  assert.throws(() => parseProjects("No saved projects. Add one with: mojipad project add <folder>"), /not JSON/);
  assert.throws(() => parseProjects('{"projects": []}'), /list of projects/);
});

test("skips entries that cannot be opened", () => {
  const projects = parseProjects(
    JSON.stringify([{ name: "ok", path: "~/ok", source: "saved" }, { name: "no path" }, 7, null, { path: "~/no-name" }]),
  );
  assert.deepEqual(
    projects.map((p) => p.name),
    ["ok"],
  );
});

test("an unknown source is shown with the saved ones rather than lost", () => {
  const [p] = parseProjects(JSON.stringify([{ name: "n", path: "~/n", source: "from-the-future" }]));
  assert.equal(p.source, "saved");
});

test("expands ~ to the home folder and leaves other paths alone", () => {
  assert.equal(expandHome("~/code/shop", "/Users/me"), "/Users/me/code/shop");
  assert.equal(expandHome("~", "/Users/me"), "/Users/me");
  assert.equal(expandHome("/srv/site", "/Users/me"), "/srv/site");
  assert.equal(expandHome("~other/x", "/Users/me"), "~other/x");
  assert.equal(expandHome("~/a", "/Users/me/"), "/Users/me/a");
});

test("says how long ago a repository was last active", () => {
  assert.equal(activityLabel(undefined), undefined);
  assert.equal(activityLabel(0), "today");
  assert.equal(activityLabel(1), "yesterday");
  assert.equal(activityLabel(6), "6 days ago");
  assert.equal(activityLabel(14), "2 weeks ago");
  assert.equal(activityLabel(45), "1 month ago");
  assert.equal(activityLabel(200), "6 months ago");
  assert.equal(activityLabel(400), "1 year ago");
  assert.equal(activityLabel(900), "2 years ago");
});

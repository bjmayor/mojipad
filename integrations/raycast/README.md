# Mojipad for Raycast

Find your Mojipad projects and open files in Mojipad without leaving Raycast.

## Commands

- **Search Projects** lists your projects, grouped by where they came from. Type to filter by name, path, tag or language. Press Return to open the project in Mojipad, ⌘⇧C to copy its path, or use the action menu (⌘K) to show it in Finder. The menu in the top right switches between your saved projects and "Saved, Recent, Git and VS Code", which also lists folders you opened in Mojipad, Git repositories under your base folders and your VS Code list. Projects you switched off in the list are not shown.
- **Open with Mojipad** opens the files and folders selected in Finder in Mojipad. A folder opens as a project.

The project list is what `mojipad project list --json` prints, so it is the same list as in Mojipad's project switcher. Manage it with `mojipad project add`, `remove` and `add-git-base` (see the main README).

## Install from source

You need Mojipad 0.13.2 or newer, Raycast and Node 22.

```sh
cd integrations/raycast
npm install
npm run dev
```

`npm run dev` adds the extension to Raycast. After you stop it with ⌃C, the extension stays in Raycast and its commands are in the root search. Run it again after you change the code.

The extension finds the command in `/Applications/Mojipad.app`, `~/Applications` or Homebrew. If Mojipad is somewhere else, set **Mojipad Command** in the extension's preferences to the full path of its `mojipad` launcher (`Contents/Resources/mojipad` inside the app).

## Develop

```sh
npm test            # parsing, command lookup and a run against an installed Mojipad
npm run typecheck
npm run lint
npm run build
```

`test/fixtures/` holds real output of `mojipad project list --json` and `list --all --json`, made from throwaway projects. `list --all` also reads your own VS Code project list: remove those `vscode` entries before you keep any output as a fixture.

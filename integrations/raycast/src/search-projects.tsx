import { Action, ActionPanel, Color, Icon, Keyboard, List, closeMainWindow, showToast, Toast } from "@raycast/api";
import { showFailureToast, usePromise } from "@raycast/utils";
import { homedir } from "node:os";
import { useState } from "react";

import { listProjects, openInMojipad } from "./cli.ts";
import { mojipadCommand } from "./mojipad.ts";
import { activityLabel, expandHome, groupProjects, visibleProjects, type Project } from "./projects.ts";

type Scope = "saved" | "all";

export default function Command() {
  const [scope, setScope] = useState<Scope>("saved");
  const { data, isLoading, error } = usePromise(
    async (all: boolean) => visibleProjects(await listProjects(mojipadCommand(), all)),
    [scope === "all"],
  );

  return (
    <List
      isLoading={isLoading}
      searchBarPlaceholder="Search projects by name, path, tag or language"
      searchBarAccessory={
        <List.Dropdown tooltip="Show" value={scope} onChange={(value) => setScope(value as Scope)}>
          <List.Dropdown.Item title="Saved Projects" value="saved" />
          <List.Dropdown.Item title="Saved, Recent, Git and VS Code" value="all" />
        </List.Dropdown>
      }
    >
      {error ? (
        <List.EmptyView
          icon={{ source: Icon.ExclamationMark, tintColor: Color.Red }}
          title="Could not read Mojipad's projects"
          description={error.message}
        />
      ) : (
        <List.EmptyView
          icon={Icon.Folder}
          title="No projects"
          description="Save a folder in Mojipad, or choose “Saved, Recent, Git and VS Code” in the menu above."
        />
      )}
      {groupProjects(data ?? []).map((group) => (
        <List.Section key={group.title} title={group.title} subtitle={String(group.projects.length)}>
          {group.projects.map((project) => (
            <ProjectItem key={project.path} project={project} />
          ))}
        </List.Section>
      ))}
    </List>
  );
}

function ProjectItem({ project }: { project: Project }) {
  const path = expandHome(project.path, homedir());
  const activity = activityLabel(project.gitActivityDays);
  return (
    <List.Item
      title={project.name}
      subtitle={project.path}
      icon={project.missing ? { source: Icon.ExclamationMark, tintColor: Color.Red } : Icon.Folder}
      keywords={[...project.tags, ...project.languages, project.path]}
      accessories={[
        ...(project.missing ? [{ tag: { value: "missing", color: Color.Red } }] : []),
        ...project.tags.map((tag) => ({ tag })),
        ...(activity ? [{ text: activity, tooltip: "Last Git activity" }] : []),
      ]}
      actions={
        <ActionPanel>
          <Action title="Open in Mojipad" icon={Icon.AppWindow} onAction={() => openProject(project, path)} />
          <Action.ShowInFinder path={path} />
          <Action.CopyToClipboard title="Copy Path" content={path} shortcut={Keyboard.Shortcut.Common.Copy} />
        </ActionPanel>
      }
    />
  );
}

async function openProject(project: Project, path: string) {
  if (project.missing) {
    await showToast({ style: Toast.Style.Failure, title: "Folder not found", message: project.path });
    return;
  }
  try {
    await openInMojipad([path]);
    await closeMainWindow({ clearRootSearch: true });
  } catch (error) {
    await showFailureToast(error, { title: "Could not open Mojipad" });
  }
}

import { getSelectedFinderItems, showHUD } from "@raycast/api";
import { showFailureToast } from "@raycast/utils";

import { openInMojipad } from "./cli.ts";

export default async function Command() {
  let paths: string[];
  try {
    paths = (await getSelectedFinderItems()).map((item) => item.path);
  } catch {
    // Finder is not the frontmost app, or nothing can be read from it.
    paths = [];
  }
  if (paths.length === 0) {
    await showHUD("Select files or folders in Finder first");
    return;
  }
  try {
    await openInMojipad(paths);
    await showHUD(`Opening ${paths.length === 1 ? "1 item" : `${paths.length} items`} in Mojipad`);
  } catch (error) {
    await showFailureToast(error, { title: "Could not open Mojipad" });
  }
}

import { check, Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";

/** Returns the available update, or null if this is the latest version. */
export async function findUpdate(): Promise<Update | null> {
  return await check();
}

/**
 * Downloads and installs an update (the signature is verified before
 * installing), reporting progress from 0 to 1, then restarts the app.
 */
export async function installUpdate(update: Update, onProgress: (fraction: number | null) => void) {
  let total = 0;
  let done = 0;
  await update.downloadAndInstall((event) => {
    if (event.event === "Started") {
      total = event.data.contentLength ?? 0;
      onProgress(total ? 0 : null);
    } else if (event.event === "Progress") {
      done += event.data.chunkLength;
      onProgress(total ? done / total : null);
    }
  });
  await relaunch();
}

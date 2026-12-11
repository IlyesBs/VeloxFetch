// Updating the app with one click, for the notice on every screen and Settings > Updates: download the package, which Rust
// checks against the publisher's signature, then install it. The new version opens by itself.

import { api, normalizeError } from "./api";
import { store } from "./hooks";
import type { UpdateStatus } from "./types";

/** What one click did: installing (the app is about to close), opened (the system's installer), or not done. */
export type UpdateResult = "restart" | "opened" | "cancelled" | "failed";

/** A newer version this copy can install by itself. */
export const canUpdate = (u: UpdateStatus | null): boolean => !!u?.supported && u.install !== "page" && (u.phase === "available" || u.phase === "ready" || u.phase === "downloading");

/** A newer version this copy only announces: the release page has it (the portable copy, or a release that is not signed). */
export const onPage = (u: UpdateStatus | null): boolean => !!u?.supported && (u.phase === "elsewhere" || (u.install === "page" && u.phase === "available"));

let running: Promise<UpdateResult> | null = null;

/** One update at a time, whichever button was pressed. Errors are shown where the update is (`status.error`). */
export function updateNow(): Promise<UpdateResult> {
  running ??= run().finally(() => (running = null));
  return running;
}

async function run(): Promise<UpdateResult> {
  try {
    let u = store.getState().update;
    if (u?.phase !== "ready") {
      u = await api.downloadUpdate();
      store.dispatch({ type: "update", update: u });
    }
    if (u.phase !== "ready") return "failed";
    return await api.installUpdate();
  } catch (e) {
    store.toast("error", normalizeError(e).message);
    return "failed";
  }
}

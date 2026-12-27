// "Look inside" a ZIP, UI side (crates/download-manager/src/manager/archive.rs). Pure, for tests.

import type { Key } from "./i18n";
import type { ArchiveEntry, ArchiveJob } from "./types";

/** The most rows drawn at once: a search narrows a big archive down. */
export const SHOWN = 400;

/** Does this link look like a ZIP (its path ends in .zip, whatever the query)? */
export function looksLikeZip(link: string): boolean {
  try {
    const u = new URL(link.trim());
    return (u.protocol === "https:" || u.protocol === "http:") && /\.zip$/i.test(decodeURIComponent(u.pathname));
  } catch {
    return false;
  }
}

/** The files whose name holds every word of `query` (any case), and how many there are in all. */
export function filterEntries(files: ArchiveEntry[], query: string): { shown: ArchiveEntry[]; matching: number } {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const all = words.length ? files.filter((f) => words.every((w) => f.name.toLowerCase().includes(w))) : files;
  return { shown: all.slice(0, SHOWN), matching: all.length };
}

/** What the chosen files weigh: their size, and the bytes fetched for them (what the download costs). */
export function chosenSize(files: ArchiveEntry[], chosen: ReadonlySet<number>): { count: number; size: number; fetched: number } {
  let [count, size, fetched] = [0, 0, 0];
  for (const f of files) {
    if (!chosen.has(f.index)) continue;
    count++;
    size += f.size;
    fetched += f.compressed;
  }
  return { count, size, fetched };
}

/** The folder part and the file name of an entry: "docs/a/readme.txt" -> ["docs/a/", "readme.txt"]. */
export function splitName(name: string): [string, string] {
  const i = name.lastIndexOf("/");
  return i < 0 ? ["", name] : [name.slice(0, i + 1), name.slice(i + 1)];
}

export const WHY_NOT: Record<NonNullable<ArchiveEntry["whyNot"]>, Key> = {
  encrypted: "arc.whyEncrypted",
  method: "arc.whyMethod",
  name: "arc.whyName",
};

/** The job's line: "2 of 5 files · README.txt", "Done: 5 files", or what went wrong. */
export function jobLine(j: ArchiveJob): { key: Key; vars?: Record<string, string | number> } {
  switch (j.status) {
    case "running":
      return { key: "arc.jobRunning", vars: { done: j.filesDone, total: j.filesTotal, name: j.current ? splitName(j.current)[1] : "" } };
    case "completed":
      return { key: "arc.jobDone", vars: { n: j.filesDone } };
    case "cancelled":
      return { key: "arc.jobCancelled", vars: { n: j.filesDone } };
    case "failed":
      if (j.fromComputer && j.errorCode !== "write") return { key: j.errorCode === "damaged" ? "home.errChanged" : "home.errNetwork", vars: { n: j.filesDone } };
      return j.errorCode === "damaged"
        ? { key: "arc.errDamaged", vars: { n: j.filesDone } }
        : j.errorCode === "write"
          ? { key: "arc.errWrite", vars: { n: j.filesDone } }
          : { key: "arc.errNetwork", vars: { n: j.filesDone } };
  }
}

/** 0..1 of the archive bytes fetched for the job. */
export function jobFraction(j: ArchiveJob): number {
  if (j.status === "completed") return 1;
  return j.bytesTotal > 0 ? Math.min(1, j.bytesDone / j.bytesTotal) : 0;
}

/** Ask the app to open the "Look inside" window for a link (App listens). */
export const OPEN_ARCHIVE = "velox:open-archive";
export const openArchive = (url: string) => window.dispatchEvent(new CustomEvent(OPEN_ARCHIVE, { detail: url }));

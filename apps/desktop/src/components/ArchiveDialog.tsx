import { useEffect, useMemo, useState } from "react";
import { api, normalizeError } from "../api";
import { chosenSize, filterEntries, splitName, WHY_NOT } from "../archive";
import { formatBytes } from "../format";
import { act } from "../hooks";
import { t, useT } from "../i18n";
import { MESSAGES } from "../messages";
import type { ArchiveListing } from "../types";
import { Icon } from "../ui/icons";
import { FileIcon } from "./FileIcon";

/** A refusal from the app as a sentence, in every language (English included: without the "invalid input:" prefix). */
function plain(message: string): string {
  const bare = message.replace(/^invalid input: /, "");
  const key = MESSAGES[bare];
  return key ? t(key) : bare;
}

/**
 * "Look inside" a ZIP before downloading it: its files are read from the end of the archive (a few KB, whatever its
 * size); the user ticks the ones they need and only those are downloaded. The app checks everything again in Rust: the
 * page names files only by their number in the list it was given.
 */
export function ArchiveDialog({ url, onClose }: { url: string; onClose: () => void }) {
  const t = useT();
  const [listing, setListing] = useState<ArchiveListing | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [chosen, setChosen] = useState<Set<number>>(new Set());
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let current = true;
    api.peekArchive(url).then(
      (l) => current && setListing(l),
      (e) => current && setError(plain(normalizeError(e).message)),
    );
    return () => {
      current = false;
    };
  }, [url]);

  useEffect(() => {
    const esc = (e: KeyboardEvent) => e.key === "Escape" && !busy && onClose();
    document.addEventListener("keydown", esc);
    return () => document.removeEventListener("keydown", esc);
  }, [busy, onClose]);

  const { shown, matching } = useMemo(() => (listing ? filterEntries(listing.files, query) : { shown: [], matching: 0 }), [listing, query]);
  const takeable = shown.filter((f) => f.whyNot === null);
  const allShownChosen = takeable.length > 0 && takeable.every((f) => chosen.has(f.index));
  const sum = listing ? chosenSize(listing.files, chosen) : { count: 0, size: 0, fetched: 0 };

  const toggle = (i: number) =>
    setChosen((c) => {
      const n = new Set(c);
      if (n.has(i)) n.delete(i);
      else n.add(i);
      return n;
    });
  const toggleShown = () =>
    setChosen((c) => {
      const n = new Set(c);
      for (const f of takeable) {
        if (allShownChosen) n.delete(f.index);
        else n.add(f.index);
      }
      return n;
    });
  const download = async () => {
    if (!listing || sum.count === 0) return;
    setBusy(true);
    const job = await act(() => api.extractFromArchive(listing.token, [...chosen]), t("arc.started", { n: sum.count, archive: listing.archive }));
    setBusy(false);
    if (job) onClose();
  };

  return (
    <div className="fixed inset-0 z-40 grid place-items-center bg-black/45 p-4" data-testid="archive-overlay" onClick={(e) => e.target === e.currentTarget && !busy && onClose()}>
      <div className="card rise flex max-h-[92vh] w-full max-w-2xl flex-col p-5 shadow-xl" role="dialog" aria-modal="true" aria-labelledby="archive-title" data-testid="archive-dialog">
        <h2 id="archive-title" className="flex min-w-0 items-center gap-2 text-[15px] font-semibold">
          <Icon name="archive" size={17} className="shrink-0 text-accent" />
          <span className="truncate" title={listing?.archive}>
            {listing ? t("arc.titleOf", { archive: listing.archive }) : t("arc.title")}
          </span>
        </h2>
        <p className="mt-1 text-xs text-dim">{t("arc.hint")}</p>

        {error ? (
          <p className="mt-4 rounded-lg bg-bad/10 px-3 py-2 text-xs text-bad" role="alert" data-testid="archive-error">
            {error}
          </p>
        ) : !listing ? (
          <p className="mt-4 text-xs text-dim" role="status" data-testid="archive-loading">
            {t("arc.reading")}
          </p>
        ) : (
          <>
            <p className="mt-3 text-xs" data-testid="archive-summary">
              {t("arc.summary", { n: listing.files.length, size: formatBytes(listing.totalSize) })}
            </p>
            <div className="mt-2 flex items-center gap-2">
              <input
                className="input h-9 flex-1"
                type="search"
                data-testid="archive-search"
                aria-label={t("arc.search")}
                placeholder={t("arc.search")}
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                autoFocus
              />
              <button className="btn h-9 shrink-0 px-3 text-xs" data-testid="archive-all" disabled={takeable.length === 0} onClick={toggleShown}>
                {allShownChosen ? t("arc.noneShown") : t("arc.allShown")}
              </button>
            </div>
            <ul className="mt-2 min-h-0 flex-1 divide-y divide-line overflow-y-auto rounded-xl border border-line" data-testid="archive-list" aria-label={t("arc.files")}>
              {shown.map((f) => {
                const [dir, file] = splitName(f.name);
                const off = f.whyNot !== null;
                return (
                  <li key={f.index}>
                    <label className={`flex items-center gap-3 px-3 py-2 ${off ? "opacity-60" : "cursor-pointer hover:bg-raised"}`} data-testid="archive-row" data-index={f.index}>
                      <input type="checkbox" disabled={off} checked={chosen.has(f.index)} onChange={() => toggle(f.index)} aria-label={f.name} />
                      <FileIcon kind={f.kind} size={28} />
                      <span className="min-w-0 flex-1">
                        <span className="block truncate text-[13px]" title={f.name}>
                          {dir && <span className="text-dim">{dir}</span>}
                          {file}
                        </span>
                        {off && (
                          <span className="block truncate text-xs text-warn" data-testid="archive-why">
                            {t(WHY_NOT[f.whyNot!])}
                          </span>
                        )}
                      </span>
                      <span className="num ltr shrink-0 text-xs text-dim">{formatBytes(f.size)}</span>
                    </label>
                  </li>
                );
              })}
              {shown.length === 0 && <li className="p-3 text-xs text-dim">{t("arc.noMatch")}</li>}
            </ul>
            {matching > shown.length && (
              <p className="mt-1.5 text-xs text-dim" data-testid="archive-more">
                {t("arc.more", { n: matching - shown.length })}
              </p>
            )}
          </>
        )}

        <div className="mt-4 flex flex-wrap items-center justify-end gap-2">
          {sum.count > 0 && listing && (
            <span className="me-auto text-xs" data-testid="archive-chosen">
              {t("arc.chosen", { n: sum.count, size: formatBytes(sum.size), total: formatBytes(listing.totalSize) })}
            </span>
          )}
          <button className="btn" onClick={onClose} disabled={busy}>
            {t("common.cancel")}
          </button>
          <button className="btn btn-primary" data-testid="archive-download" disabled={sum.count === 0 || busy} onClick={() => void download()}>
            <Icon name="download" size={15} /> {t("arc.download", { n: sum.count })}
          </button>
        </div>
      </div>
    </div>
  );
}

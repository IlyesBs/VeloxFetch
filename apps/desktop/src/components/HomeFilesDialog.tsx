import { useEffect, useMemo, useState } from "react";
import { api, normalizeError } from "../api";
import { splitName } from "../archive";
import { formatBytes, formatRelative } from "../format";
import { act } from "../hooks";
import { useT } from "../i18n";
import type { HomeFile, HomeFiles } from "../types";
import { Icon } from "../ui/icons";

/** The most rows drawn at once: a search narrows a long list down. */
export const SHOWN = 400;

/** The files whose path holds every word of `query` (any case), and how many there are in all. */
export function filterHomeFiles(files: HomeFile[], query: string): { shown: HomeFile[]; matching: number } {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const all = words.length ? files.filter((f) => words.every((w) => f.path.toLowerCase().includes(w))) : files;
  return { shown: all.slice(0, SHOWN), matching: all.length };
}

/**
 * Files on my other computers: what the other computers of this home share (the folders their users chose). The user
 * ticks files and they are copied into this computer's download folder, in a folder named after that computer. The app
 * checks everything again in Rust: the page names files only by their number in the list it was given.
 */
export function HomeFilesDialog({ onClose }: { onClose: () => void }) {
  const t = useT();
  const [lists, setLists] = useState<HomeFiles[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [which, setWhich] = useState(0);
  const [query, setQuery] = useState("");
  const [chosen, setChosen] = useState<Set<number>>(new Set());
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let current = true;
    api.listHomeFiles().then(
      (l) => current && setLists(l),
      (e) => current && setError(normalizeError(e).message),
    );
    return () => {
      current = false;
    };
  }, []);

  useEffect(() => {
    const esc = (e: KeyboardEvent) => e.key === "Escape" && !busy && onClose();
    document.addEventListener("keydown", esc);
    return () => document.removeEventListener("keydown", esc);
  }, [busy, onClose]);

  const list = lists?.[Math.min(which, lists.length - 1)] ?? null;
  const { shown, matching } = useMemo(() => (list ? filterHomeFiles(list.files, query) : { shown: [], matching: 0 }), [list, query]);
  const size = list ? list.files.filter((f) => chosen.has(f.index)).reduce((s, f) => s + f.size, 0) : 0;
  const allShownChosen = shown.length > 0 && shown.every((f) => chosen.has(f.index));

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
      for (const f of shown) {
        if (allShownChosen) n.delete(f.index);
        else n.add(f.index);
      }
      return n;
    });
  const copy = async () => {
    if (!list || chosen.size === 0) return;
    setBusy(true);
    const job = await act(() => api.copyHomeFiles(list.token, [...chosen]), t("homef.started", { n: chosen.size, computer: list.computer }));
    setBusy(false);
    if (job) onClose();
  };

  return (
    <div className="fixed inset-0 z-40 grid place-items-center bg-black/45 p-4" data-testid="homef-overlay" onClick={(e) => e.target === e.currentTarget && !busy && onClose()}>
      <div className="card rise flex max-h-[92vh] w-full max-w-2xl flex-col p-5 shadow-xl" role="dialog" aria-modal="true" aria-labelledby="homef-title" data-testid="homef-dialog">
        <h2 id="homef-title" className="flex min-w-0 items-center gap-2 text-[15px] font-semibold">
          <Icon name="network" size={17} className="shrink-0 text-accent" />
          <span className="truncate">{t("homef.title")}</span>
        </h2>
        <p className="mt-1 text-xs text-dim">{t("homef.hint")}</p>

        {error ? (
          <p className="mt-4 rounded-lg bg-bad/10 px-3 py-2 text-xs text-bad" role="alert" data-testid="homef-error">
            {error}
          </p>
        ) : !lists ? (
          <p className="mt-4 text-xs text-dim" role="status" data-testid="homef-loading">
            {t("homef.looking")}
          </p>
        ) : !list ? (
          <p className="mt-4 text-xs text-dim" role="status" data-testid="homef-none">
            {t("homef.none")}
          </p>
        ) : (
          <>
            <div className="mt-3 flex flex-wrap items-center gap-2 text-xs">
              {lists.length > 1 ? (
                <select
                  className="input h-8 w-auto text-xs"
                  data-testid="homef-computer"
                  aria-label={t("homef.computer")}
                  value={Math.min(which, lists.length - 1)}
                  onChange={(e) => {
                    setWhich(Number(e.target.value));
                    setChosen(new Set());
                  }}
                >
                  {lists.map((l, i) => (
                    <option key={l.token} value={i}>
                      {l.computer}
                    </option>
                  ))}
                </select>
              ) : (
                <span className="font-semibold" data-testid="homef-computer-name">
                  {list.computer}
                </span>
              )}
              <span className="text-dim" data-testid="homef-summary">
                {t("homef.summary", { n: list.files.length, size: formatBytes(list.files.reduce((s, f) => s + f.size, 0)) })}
              </span>
            </div>
            {list.files.length === 0 ? (
              <p className="mt-3 text-xs text-dim" data-testid="homef-empty">
                {t("homef.empty", { computer: list.computer })}
              </p>
            ) : (
              <>
                <div className="mt-2 flex items-center gap-2">
                  <input
                    className="input h-9 flex-1"
                    type="search"
                    data-testid="homef-search"
                    aria-label={t("arc.search")}
                    placeholder={t("arc.search")}
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    autoFocus
                  />
                  <button className="btn h-9 shrink-0 px-3 text-xs" data-testid="homef-all" disabled={shown.length === 0} onClick={toggleShown}>
                    {allShownChosen ? t("arc.noneShown") : t("arc.allShown")}
                  </button>
                </div>
                <ul className="mt-2 min-h-0 flex-1 divide-y divide-line overflow-y-auto rounded-xl border border-line" data-testid="homef-list" aria-label={t("arc.files")}>
                  {shown.map((f) => {
                    const [dir, file] = splitName(f.path);
                    return (
                      <li key={f.index}>
                        <label className="flex cursor-pointer items-center gap-3 px-3 py-2 hover:bg-raised" data-testid="homef-row" data-index={f.index} data-path={f.path}>
                          <input type="checkbox" checked={chosen.has(f.index)} onChange={() => toggle(f.index)} aria-label={f.path} />
                          <span className="min-w-0 flex-1">
                            <span className="block truncate text-[13px]" title={f.path}>
                              {dir && <span className="text-dim">{dir}</span>}
                              {file}
                            </span>
                            {f.modified > 0 && <span className="block text-xs text-dim">{formatRelative(f.modified)}</span>}
                          </span>
                          <span className="num ltr shrink-0 text-xs text-dim">{formatBytes(f.size)}</span>
                        </label>
                      </li>
                    );
                  })}
                  {shown.length === 0 && <li className="p-3 text-xs text-dim">{t("arc.noMatch")}</li>}
                </ul>
                {matching > shown.length && <p className="mt-1.5 text-xs text-dim">{t("arc.more", { n: matching - shown.length })}</p>}
                {list.more && (
                  <p className="mt-1.5 text-xs text-dim" data-testid="homef-more">
                    {t("homef.more")}
                  </p>
                )}
              </>
            )}
          </>
        )}

        <div className="mt-4 flex flex-wrap items-center justify-end gap-2">
          {chosen.size > 0 && (
            <span className="me-auto text-xs" data-testid="homef-chosen">
              {t("homef.chosen", { n: chosen.size, size: formatBytes(size) })}
            </span>
          )}
          <button className="btn" data-testid="homef-cancel" onClick={onClose} disabled={busy}>
            {t("common.cancel")}
          </button>
          <button className="btn btn-primary" data-testid="homef-copy" disabled={chosen.size === 0 || busy} onClick={() => void copy()}>
            <Icon name="download" size={15} /> {t("homef.copy", { n: chosen.size })}
          </button>
        </div>
      </div>
    </div>
  );
}

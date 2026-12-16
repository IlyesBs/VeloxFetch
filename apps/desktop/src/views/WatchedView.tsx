import { useEffect, useState, type FormEvent } from "react";
import { api, normalizeError } from "../api";
import { formatBytes, formatRelative } from "../format";
import { act, store, useStore } from "../hooks";
import { getLang, t as tr, useT, type Key } from "../i18n";
import type { Watch } from "../types";
import { Icon } from "../ui/icons";
import { EmptyState } from "../ui/primitives";

/** How often a link may be checked, in minutes (the engine's choices, in order). */
export const EVERY: { minutes: number; label: Key }[] = [
  { minutes: 15, label: "watch.every15" },
  { minutes: 60, label: "watch.every60" },
  { minutes: 360, label: "watch.every360" },
  { minutes: 1440, label: "watch.every1440" },
  { minutes: 10080, label: "watch.every10080" },
];
const DEFAULT_EVERY = 1440;

/** Why the last check failed, in the user's language (the engine says it with a short code). */
export function watchError(code: string): string {
  const status = /^status (\d{3})$/.exec(code);
  if (status) return tr("watch.err.status", { code: status[1]! });
  const known: Record<string, Key> = {
    timeout: "watch.err.timeout",
    unreachable: "watch.err.unreachable",
    not_page: "watch.err.not_page",
    now_page: "watch.err.now_page",
    unreadable: "watch.err.unreadable",
    invalid: "watch.err.invalid",
  };
  return tr(known[code] ?? "watch.err.unreachable");
}

/** A moment to come, short and local ("Thu 14:05"); "soon" for one already due. */
export function when(unixSecs: number, nowMs = Date.now()): string {
  if (unixSecs * 1000 <= nowMs + 30_000) return tr("watch.soon");
  const d = new Date(unixSecs * 1000);
  const sameDay = new Date(nowMs).toDateString() === d.toDateString();
  return d.toLocaleString(getLang(), sameDay ? { hour: "2-digit", minute: "2-digit" } : { weekday: "short", hour: "2-digit", minute: "2-digit" });
}

function EverySelect({ value, onChange, testId, disabled }: { value: number; onChange: (m: number) => void; testId: string; disabled?: boolean }) {
  const t = useT();
  return (
    <select className="input h-8 w-auto text-xs" data-testid={testId} aria-label={t("watch.every")} value={value} disabled={disabled} onChange={(e) => onChange(Number(e.target.value))}>
      {EVERY.map((e) => (
        <option key={e.minutes} value={e.minutes}>
          {t(e.label)}
        </option>
      ))}
    </select>
  );
}

function AddForm() {
  const t = useT();
  const [url, setUrl] = useState("");
  const [every, setEvery] = useState(DEFAULT_EVERY);
  const [filter, setFilter] = useState("");
  const [ask, setAsk] = useState(true);
  const [busy, setBusy] = useState(false);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!url.trim() || busy) return;
    setBusy(true);
    const added = await act(() => api.addWatch({ url: url.trim(), every, filter, ask }), t("watch.added"));
    setBusy(false);
    if (added) {
      setUrl("");
      setFilter("");
    }
  };

  return (
    <form className="card space-y-3 p-5" onSubmit={(e) => void submit(e)} data-testid="watch-form">
      <div>
        <h2 className="text-[14px] font-semibold">{t("watch.addTitle")}</h2>
        <p className="mt-0.5 text-xs text-dim">{t("watch.intro")}</p>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <input
          className="input h-9 min-w-[16rem] flex-1"
          data-testid="watch-url"
          type="url"
          inputMode="url"
          spellCheck={false}
          aria-label={t("watch.url")}
          placeholder={t("watch.urlPlaceholder")}
          value={url}
          onChange={(e) => setUrl(e.target.value)}
        />
        <button className="btn btn-primary h-9" data-testid="watch-add" type="submit" disabled={busy || !url.trim()}>
          <Icon name="eye" size={15} />
          {t("watch.add")}
        </button>
      </div>
      <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-[13px]">
        <label className="flex items-center gap-2">
          {t("watch.every")}
          <EverySelect value={every} onChange={setEvery} testId="watch-every" />
        </label>
        <label className="flex min-w-[14rem] flex-1 items-center gap-2">
          <span className="shrink-0">{t("watch.filter")}</span>
          <input
            className="input h-8 flex-1 text-xs"
            data-testid="watch-filter"
            spellCheck={false}
            maxLength={100}
            placeholder={t("watch.filterPlaceholder")}
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
          />
        </label>
      </div>
      <p className="text-xs text-dim">{t("watch.filterHint")}</p>
      <label className="flex cursor-pointer items-center gap-2 text-[13px]">
        <input type="checkbox" data-testid="watch-ask" checked={ask} onChange={(e) => setAsk(e.target.checked)} />
        {t("watch.ask")}
      </label>
    </form>
  );
}

function Row({ w }: { w: Watch }) {
  const t = useT();
  const [filter, setFilter] = useState(w.filter);
  useEffect(() => setFilter(w.filter), [w.filter]);
  const edit = (change: Omit<Parameters<typeof api.editWatch>[0], "id">) => void act(() => api.editWatch({ id: w.id, ...change }), t("watch.saved"));
  const saveFilter = () => {
    if (filter.trim().replace(/\s+/g, " ") !== w.filter) edit({ filter });
  };
  const check = async () => {
    const before = w.found;
    const after = await act(() => api.checkWatch(w.id));
    if (after && !after.error && after.found === before && after.kind !== null) store.toast("info", t("watch.nothingNew"));
  };

  // Not known before a first check that worked ("First check…" only until it is done).
  const kind = w.kind === "file" ? t("watch.kindFile") : w.kind === "page" ? t("watch.kindPage", { n: w.links ?? 0 }) : w.checkedAt === null ? t("watch.kindFirst") : null;
  return (
    <li className="card p-4" data-testid="watch-row" data-kind={w.kind ?? "unknown"} data-paused={w.paused}>
      <div className="flex items-start gap-3">
        <div className="grid h-9 w-9 shrink-0 place-items-center rounded-xl bg-accent-soft text-accent">
          <Icon name={w.kind === "page" ? "globe" : "file"} size={18} />
        </div>
        <div className="min-w-0 flex-1">
          <p className="truncate text-[13px] font-semibold" title={w.url} data-testid="watch-row-url">
            {w.url}
          </p>
          <p className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-xs text-dim" data-testid="watch-row-status">
            {kind && <span>{kind}</span>}
            {w.kind === "file" && w.size !== null && <span className="num">{formatBytes(w.size)}</span>}
            <span>{w.checking ? t("watch.checking") : w.checkedAt ? t("watch.checked", { when: formatRelative(w.checkedAt) }) : t("watch.never")}</span>
            {w.paused ? <span className="font-medium">{t("watch.paused")}</span> : w.nextAt !== null && !w.checking && <span>{t("watch.next", { when: when(w.nextAt) })}</span>}
          </p>
          {w.found > 0 && (
            <p className="mt-0.5 text-xs text-ok" data-testid="watch-row-found">
              {t("watch.found", { n: w.found })}
              {w.changedAt && ` · ${t("watch.changed", { when: formatRelative(w.changedAt) })}`}
            </p>
          )}
          {w.error && (
            <p className="mt-0.5 text-xs text-warn" role="status" data-testid="watch-row-error">
              {t("watch.failed", { why: watchError(w.error) })}
            </p>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <button className="btn h-8 text-xs" data-testid="watch-check" disabled={w.checking} onClick={() => void check()}>
            <Icon name="retry" size={14} className={w.checking ? "animate-spin" : ""} />
            {t("watch.check")}
          </button>
          <button
            className="btn btn-ghost btn-icon"
            data-testid="watch-pause"
            aria-label={w.paused ? t("watch.resume") : t("watch.pause")}
            title={w.paused ? t("watch.resume") : t("watch.pause")}
            onClick={() => edit({ paused: !w.paused })}
          >
            <Icon name={w.paused ? "play" : "pause"} size={15} />
          </button>
          <button
            className="btn btn-ghost btn-icon text-bad"
            data-testid="watch-remove"
            aria-label={t("watch.remove")}
            title={t("watch.remove")}
            onClick={() => void act(() => api.removeWatch(w.id), t("watch.removed"))}
          >
            <Icon name="trash" size={15} />
          </button>
        </div>
      </div>
      <div className="mt-3 flex flex-wrap items-center gap-x-5 gap-y-2 border-t border-line pt-3 text-xs">
        <label className="flex items-center gap-2">
          {t("watch.every")}
          <EverySelect value={w.every} onChange={(every) => edit({ every })} testId="watch-row-every" />
        </label>
        {w.kind !== "file" && (
          <label className="flex min-w-[12rem] flex-1 items-center gap-2">
            <span className="shrink-0">{t("watch.filterShort")}</span>
            <input
              className="input h-8 flex-1 text-xs"
              data-testid="watch-row-filter"
              spellCheck={false}
              maxLength={100}
              placeholder={t("watch.filterPlaceholder")}
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              onBlur={saveFilter}
              onKeyDown={(e) => e.key === "Enter" && saveFilter()}
            />
          </label>
        )}
        <label className="flex cursor-pointer items-center gap-2">
          <input type="checkbox" data-testid="watch-row-ask" checked={w.ask} onChange={(e) => edit({ ask: e.target.checked })} />
          {t("watch.askShort")}
        </label>
      </div>
    </li>
  );
}

/**
 * Watched links: a file or a download page checked every so often. When it changes, the new version is downloaded (by
 * default it waits for the user in the download popup, like a link from the browser).
 */
export function WatchedView() {
  const t = useT();
  const watches = useStore((s) => s.watches);
  useEffect(() => {
    api.listWatches().then(
      (list) => store.dispatch({ type: "watches", watches: list }),
      (e) => store.toast("error", normalizeError(e).message),
    );
  }, []);
  // "Checked 5 min ago" and "next check" stay true while the page is open.
  const [, setNow] = useState(0);
  useEffect(() => {
    const timer = window.setInterval(() => setNow((n) => n + 1), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  return (
    <div className="space-y-4" data-testid="watched-view">
      <AddForm />
      {watches === null ? (
        <p className="text-dim">{t("common.loading")}</p>
      ) : watches.length === 0 ? (
        <EmptyState icon="eye" title={t("watch.emptyTitle")} body={t("watch.emptyBody")} />
      ) : (
        <ul className="space-y-2.5" data-testid="watch-list">
          {watches.map((w) => (
            <Row key={w.id} w={w} />
          ))}
        </ul>
      )}
    </div>
  );
}

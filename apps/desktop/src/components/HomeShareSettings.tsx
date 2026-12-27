import { useCallback, useEffect, useState } from "react";
import { actions } from "../actions";
import { api, normalizeError } from "../api";
import { act, store } from "../hooks";
import { useT } from "../i18n";
import { formatBytes } from "../format";
import type { HomeComputer, HomeShare } from "../types";
import { Icon } from "../ui/icons";
import { Panel } from "../ui/primitives";
import { HomeFilesDialog } from "./HomeFilesDialog";

/** How often it is read again while Settings is open (what it saved, whether it answers). */
const REFRESH_MS = 5000;

/**
 * Download once for the whole house: off by default. A home code made on one computer and typed on the others; then each
 * computer chooses whether it shares its finished downloads, and whether it asks the others before the internet.
 */
export function HomeShareSettings() {
  const t = useT();
  const [state, setState] = useState<HomeShare | null>(null);
  const [busy, setBusy] = useState(false);
  const [typed, setTyped] = useState("");
  const [shown, setShown] = useState(false);
  const [name, setName] = useState<string | null>(null);
  const [found, setFound] = useState<HomeComputer[] | null>(null);
  const [browsing, setBrowsing] = useState(false);

  const refresh = useCallback(async (loud: boolean) => {
    try {
      setState(await api.getHomeShare());
    } catch (e) {
      if (loud) store.toast("error", normalizeError(e).message);
    }
  }, []);
  useEffect(() => {
    void refresh(true);
    const timer = window.setInterval(() => void refresh(false), REFRESH_MS);
    return () => window.clearInterval(timer);
  }, [refresh]);

  const run = async (fn: () => Promise<HomeShare>, done?: string) => {
    setBusy(true);
    const next = await act(fn, done);
    setBusy(false);
    if (next) {
      setState(next);
      setFound(null);
    }
    return next;
  };

  const saveName = () => {
    if (!state || name === null || name.trim() === state.computer) return setName(null);
    void run(() => api.setHomeShare({ computer: name.trim() }), t("home.nameSaved")).then((next) => next && setName(null));
  };

  const addFolder = async () => {
    setBusy(true);
    const next = await act(() => api.chooseHomeFolder());
    setBusy(false);
    if (next) {
      setState(next);
      store.toast("info", t("homef.folderAdded"));
    }
  };

  const find = async () => {
    setBusy(true);
    const list = await act(() => api.findHomeComputers());
    setBusy(false);
    if (list) setFound(list);
  };

  const code = state?.code ?? null;
  return (
    <Panel id="home-network" title={t("home.title")} hint={t("home.hint")}>
      {state && !code && (
        <div data-testid="home-no-code">
          <p className="text-xs text-dim">{t("home.noCode")}</p>
          <div className="mt-3 flex flex-wrap items-center gap-2">
            <button className="btn btn-primary" data-testid="home-make" disabled={busy} onClick={() => void run(() => api.newHomeCode(), t("home.made"))}>
              {t("home.make")}
            </button>
          </div>
          <form
            className="mt-3 flex flex-wrap items-center gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (typed.trim()) void run(() => api.joinHome(typed), t("home.joined")).then((next) => next && setTyped(""));
            }}
          >
            <input
              className="input w-full max-w-xs font-mono uppercase"
              data-testid="home-code-input"
              aria-label={t("home.enter")}
              placeholder={t("home.enter")}
              value={typed}
              maxLength={40}
              autoComplete="off"
              spellCheck={false}
              onChange={(e) => setTyped(e.target.value)}
            />
            <button className="btn" type="submit" data-testid="home-join" disabled={busy || !typed.trim()}>
              {t("home.join")}
            </button>
          </form>
        </div>
      )}

      {state && code && (
        <>
          <div className="flex flex-wrap items-center gap-2 text-[13px]">
            <span className="text-dim">{t("home.code")}</span>
            <code className="num rounded-md bg-raised px-2 py-1 font-mono tracking-wide" data-testid="home-code">
              {shown ? code : code.replace(/[0-9A-Z]/g, "•")}
            </code>
            <button className="btn" data-testid="home-show" onClick={() => setShown((s) => !s)}>
              {t(shown ? "home.hide" : "home.show")}
            </button>
            <button className="btn" data-testid="home-copy" onClick={() => void actions.copy(code).then((ok) => ok && store.toast("info", t("home.copied")))}>
              {t("home.copy")}
            </button>
          </div>
          {!state.codeKept && <p className="mt-1.5 text-xs text-warn">{t("home.notKept")}</p>}

          <div className="mt-4 space-y-2">
            <label className="flex cursor-pointer items-center gap-2 text-[13px]">
              <input
                type="checkbox"
                data-testid="home-share"
                checked={state.share}
                disabled={busy}
                onChange={(e) => void run(() => api.setHomeShare({ share: e.target.checked }), t("home.done"))}
              />
              {t("home.share")}
            </label>
            <label className="flex cursor-pointer items-center gap-2 text-[13px]">
              <input
                type="checkbox"
                data-testid="home-use"
                checked={state.useCopies}
                disabled={busy}
                onChange={(e) => void run(() => api.setHomeShare({ useCopies: e.target.checked }), t("home.done"))}
              />
              {t("home.use")}
            </label>
            <p className="text-xs text-dim">{t("home.useRules")}</p>
          </div>

          {state.share && state.listening && (
            <p className="mt-2 text-xs text-ok" role="status" data-testid="home-listening">
              {t("home.listening")}
            </p>
          )}
          {state.share && state.portBusy && (
            <p className="mt-2 text-xs text-warn" role="status" data-testid="home-port-busy">
              {t("home.portBusy")}
            </p>
          )}
          {state.savedBytes > 0 && (
            <p className="num mt-2 text-xs text-dim" data-testid="home-saved">
              {t("home.saved", { size: formatBytes(state.savedBytes) })}
            </p>
          )}

          <div className="mt-4" data-testid="home-folders">
            <p className="text-[13px] font-medium">{t("homef.folders")}</p>
            <p className="mt-0.5 text-xs text-dim">{t("homef.foldersHint")}</p>
            {state.folders.length > 0 && (
              <ul className="mt-2 divide-y divide-line rounded-xl border border-line bg-raised">
                {state.folders.map((f) => (
                  <li key={f} className="flex items-center gap-2 px-3 py-2 text-[13px]" data-testid="home-folder">
                    <Icon name="folder" size={15} className="shrink-0 text-accent" />
                    <span className="min-w-0 flex-1 truncate" title={f}>
                      {f}
                    </span>
                    <button
                      className="btn btn-ghost btn-icon shrink-0"
                      data-testid="home-folder-remove"
                      aria-label={t("homef.stop", { folder: f })}
                      title={t("homef.stop", { folder: f })}
                      disabled={busy}
                      onClick={() => void run(() => api.setHomeShare({ removeFolder: f }), t("homef.folderRemoved"))}
                    >
                      <Icon name="x" size={14} />
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {state.folders.length > 0 && !state.share && (
              <p className="mt-1.5 text-xs text-warn" data-testid="home-folders-off">
                {t("homef.notSharing")}
              </p>
            )}
            <div className="mt-2 flex flex-wrap items-center gap-2">
              <button className="btn" data-testid="home-add-folder" disabled={busy || state.folders.length >= 10} onClick={() => void addFolder()}>
                <Icon name="plus" size={14} /> {t("homef.add")}
              </button>
              <button className="btn" data-testid="home-browse" disabled={busy} onClick={() => setBrowsing(true)}>
                <Icon name="network" size={14} /> {t("homef.browse")}
              </button>
            </div>
          </div>

          <label className="mt-4 block text-xs text-dim">
            {t("home.name")}
            <input
              className="input mt-1 block w-full max-w-xs"
              data-testid="home-name"
              value={name ?? state.computer}
              maxLength={40}
              disabled={busy}
              onChange={(e) => setName(e.target.value)}
              onBlur={saveName}
              onKeyDown={(e) => e.key === "Enter" && saveName()}
            />
          </label>

          <div className="mt-4 flex flex-wrap items-center gap-2">
            <button className="btn" data-testid="home-find" disabled={busy} onClick={() => void find()}>
              {t("home.find")}
            </button>
            <button className="btn" data-testid="home-new-code" title={t("home.newCodeHint")} disabled={busy} onClick={() => void run(() => api.newHomeCode(), t("home.made"))}>
              {t("home.newCode")}
            </button>
            <button className="btn" data-testid="home-leave" disabled={busy} onClick={() => void run(() => api.leaveHome(), t("home.left"))}>
              {t("home.leave")}
            </button>
          </div>
          {found && found.length === 0 && (
            <p className="mt-2 text-xs text-dim" role="status" data-testid="home-none">
              {t("home.none")}
            </p>
          )}
          {found && found.length > 0 && (
            <div className="mt-2" data-testid="home-found">
              <p className="text-xs text-dim">{t("home.found", { n: found.length })}</p>
              <ul className="mt-1.5 divide-y divide-line rounded-xl border border-line bg-raised">
                {found.map((c) => (
                  <li key={c.name} className="flex items-center gap-2 px-3 py-2 text-[13px]" data-testid="home-computer">
                    <span className="min-w-0 flex-1 truncate font-medium">{c.name}</span>
                    {c.sharing && <span className="shrink-0 text-xs text-ok">{t("home.sharing")}</span>}
                  </li>
                ))}
              </ul>
            </div>
          )}
        </>
      )}
      <p className="mt-4 text-xs text-dim">{t("home.privacy")}</p>
      {browsing && <HomeFilesDialog onClose={() => setBrowsing(false)} />}
    </Panel>
  );
}

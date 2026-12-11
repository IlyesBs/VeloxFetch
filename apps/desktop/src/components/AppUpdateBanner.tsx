import { useState } from "react";
import { api } from "../api";
import { canUpdate, onPage, updateNow } from "../appUpdate";
import { formatBytes } from "../format";
import { act, useStore } from "../hooks";
import { useT } from "../i18n";
import { Icon } from "../ui/icons";
import { ProgressBar } from "../ui/primitives";
import { Rich } from "../ui/rich";
import { UPDATE_ERRORS, updateLine } from "./UpdateSettings";

/**
 * A newer VeloxFetch, on every screen: one click downloads it, checks it and installs it, and the app opens again by
 * itself. "Later" hides it until the next start, or until a newer version still.
 */
export function AppUpdateBanner() {
  const t = useT();
  const u = useStore((s) => s.update);
  const [later, setLater] = useState<string | null>(null);
  const [step, setStep] = useState<"idle" | "busy" | "opened">("idle");

  const page = onPage(u);
  if (!u || !(page || canUpdate(u)) || (later === u.version && step === "idle" && u.phase !== "downloading")) return null;

  const update = async () => {
    setStep("busy");
    const done = await updateNow();
    // "restart": the app is closing; the notice keeps saying so.
    if (done !== "restart") setStep(done === "opened" ? "opened" : "idle");
  };
  const downloading = u.phase === "downloading";
  const busy = step === "busy" || downloading;
  const v = u.version ?? "";

  return (
    <div className="border-b border-line bg-accent-soft" role="status" data-testid="app-update-banner" data-phase={u.phase}>
      <div className="mx-auto flex max-w-5xl flex-wrap items-center gap-3 px-5 py-2.5">
        <Icon name="download" size={16} className="shrink-0 text-accent" />
        <div className="min-w-0 flex-1 text-[13px]" data-testid="app-update-text">
          {step === "opened" ? (
            <p>{t("upd.openedHint")}</p>
          ) : downloading ? (
            <p className="num">{updateLine(t, u)}</p>
          ) : step === "busy" ? (
            <p>{t("updb.installing")}</p>
          ) : (
            <p>
              <Rich text={page ? t("updb.page", { v }) : t("updb.text", { v, size: formatBytes(u.size ?? 0) })} />
            </p>
          )}
          {downloading && u.total > 0 && <ProgressBar className="mt-1.5" value={u.received / u.total} label={t("upd.download")} live />}
          {!busy && u.error && (
            <p className="mt-0.5 text-xs text-bad" data-testid="app-update-error">
              {t(UPDATE_ERRORS[u.error])}
            </p>
          )}
        </div>
        {page ? (
          <button className="btn btn-primary h-8" data-testid="app-update-page" onClick={() => void act(() => api.openReleasePage())}>
            {t("upd.openPage")}
          </button>
        ) : (
          step !== "opened" && (
            <button className="btn btn-primary h-8" data-testid="app-update-now" disabled={busy} onClick={() => void update()}>
              {busy ? t("common.working") : t("updb.update")}
            </button>
          )
        )}
        {!busy && (
          <button
            className="btn btn-ghost h-8"
            data-testid="app-update-later"
            onClick={() => {
              setLater(u.version);
              setStep("idle");
            }}
          >
            {t("toolsu.later")}
          </button>
        )}
      </div>
    </div>
  );
}

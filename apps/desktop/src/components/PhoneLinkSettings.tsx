import { useCallback, useEffect, useState } from "react";
import { actions } from "../actions";
import { api, normalizeError } from "../api";
import { act, store } from "../hooks";
import { useT } from "../i18n";
import type { PhoneLink } from "../types";
import { Panel } from "../ui/primitives";

/** How often it is read again while Settings is open (whether the page is open, a network that came or went). */
const REFRESH_MS = 5000;

/** A QR code drawn from its rows ("1" dark), with the quiet margin around it that phones need to read it. */
export function QrCode({ rows, label }: { rows: string[]; label: string }) {
  const size = rows.length + 8;
  let d = "";
  rows.forEach((row, y) => {
    for (let x = 0; x < row.length; x++) if (row[x] === "1") d += `M${x + 4} ${y + 4}h1v1h-1z`;
  });
  return (
    <svg
      role="img"
      aria-label={label}
      data-testid="phone-qr"
      viewBox={`0 0 ${size} ${size}`}
      width={176}
      height={176}
      shapeRendering="crispEdges"
      className="shrink-0 rounded-lg"
    >
      <rect width={size} height={size} fill="#fff" />
      <path d={d} fill="#000" />
    </svg>
  );
}

/**
 * Send a link from your phone: off by default. Once on, the phone scans the code (its page on the home network), and a
 * link pasted there waits here for the user, or starts at once if they want.
 */
export function PhoneLinkSettings() {
  const t = useT();
  const [state, setState] = useState<PhoneLink | null>(null);
  const [busy, setBusy] = useState(false);
  const [which, setWhich] = useState(0);

  const refresh = useCallback(async (loud: boolean) => {
    try {
      setState(await api.getPhoneLink());
    } catch (e) {
      if (loud) store.toast("error", normalizeError(e).message);
    }
  }, []);
  useEffect(() => {
    void refresh(true);
    const timer = window.setInterval(() => void refresh(false), REFRESH_MS);
    return () => window.clearInterval(timer);
  }, [refresh]);

  const run = async (fn: () => Promise<PhoneLink>, done?: string) => {
    setBusy(true);
    const next = await act(fn, done);
    setBusy(false);
    if (next) setState(next);
  };

  const address = state?.addresses[Math.min(which, (state?.addresses.length ?? 1) - 1)] ?? null;
  return (
    <Panel id="phone-link" title={t("phone.title")} hint={t("phone.hint")}>
      {state && (
        <>
          <label className="flex cursor-pointer items-center gap-2 text-[13px]">
            <input
              type="checkbox"
              data-testid="phone-on"
              checked={state.on}
              disabled={busy}
              onChange={(e) => void run(() => api.setPhoneLink({ on: e.target.checked }), t(e.target.checked ? "phone.turnedOn" : "phone.turnedOff"))}
            />
            {t("phone.on")}
          </label>

          {state.on && state.portBusy && (
            <p className="mt-2 text-xs text-warn" role="status" data-testid="phone-port-busy">
              {t("phone.portBusy")}
            </p>
          )}
          {state.on && state.listening && state.addresses.length === 0 && (
            <p className="mt-2 text-xs text-warn" role="status" data-testid="phone-no-network">
              {t("phone.noNetwork")}
            </p>
          )}

          {state.on && state.listening && address && (
            <div className="mt-3 flex flex-wrap items-start gap-4" data-testid="phone-ready">
              <QrCode rows={address.qr} label={t("phone.qr")} />
              <div className="min-w-0 flex-1 space-y-2 text-[13px]">
                <p>{t("phone.scan")}</p>
                <code className="block break-all rounded-md bg-raised px-2 py-1 font-mono text-xs" data-testid="phone-url">
                  {address.url}
                </code>
                <div className="flex flex-wrap items-center gap-2">
                  <button
                    className="btn"
                    data-testid="phone-copy"
                    onClick={() => void actions.copy(address.url).then((ok) => ok && store.toast("info", t("phone.copied")))}
                  >
                    {t("phone.copy")}
                  </button>
                  {state.addresses.length > 1 && (
                    <select
                      className="input h-8 w-auto text-xs"
                      data-testid="phone-network"
                      aria-label={t("phone.network")}
                      value={Math.min(which, state.addresses.length - 1)}
                      onChange={(e) => setWhich(Number(e.target.value))}
                    >
                      {state.addresses.map((a, i) => (
                        <option key={a.url} value={i}>
                          {new URL(a.url).hostname}
                        </option>
                      ))}
                    </select>
                  )}
                </div>
                {state.portMoved && (
                  <p className="text-xs text-warn" role="status" data-testid="phone-moved">
                    {t("phone.moved")}
                  </p>
                )}
                {!state.keyKept && <p className="text-xs text-warn">{t("phone.notKept")}</p>}
                <p className="text-xs text-dim">{t("phone.sameNetwork")}</p>
              </div>
            </div>
          )}

          {state.on && (
            <div className="mt-4 space-y-2">
              <label className="flex cursor-pointer items-center gap-2 text-[13px]">
                <input
                  type="checkbox"
                  data-testid="phone-ask"
                  checked={state.ask}
                  disabled={busy}
                  onChange={(e) => void run(() => api.setPhoneLink({ ask: e.target.checked }), t("phone.saved"))}
                />
                {t("phone.ask")}
              </label>
              <p className="text-xs text-dim">{t(state.ask ? "phone.askOn" : "phone.askOff")}</p>
              <div className="flex flex-wrap items-center gap-2 pt-1">
                <button className="btn" data-testid="phone-new" title={t("phone.newHint")} disabled={busy} onClick={() => void run(() => api.newPhoneLink(), t("phone.renewed"))}>
                  {t("phone.new")}
                </button>
              </div>
            </div>
          )}
        </>
      )}
      <p className="mt-4 text-xs text-dim">{t("phone.privacy")}</p>
    </Panel>
  );
}

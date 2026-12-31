import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2, PlugZap, RefreshCw } from "lucide-react";
import { api } from "../lib/api";

const RETRY_MS = 2000;

export default function ServerOffline({ starting, onReachable }: {
  starting: boolean;
  onReachable: () => void | Promise<void>;
}) {
  const { t, i18n } = useTranslation();
  const [seconds, setSeconds] = useState(0);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const inFlight = useRef<symbol | null>(null);

  const check = useCallback(async () => {
    if (inFlight.current) return;
    const request = Symbol();
    inFlight.current = request;
    setChecking(true);
    try {
      const reachable = await api.serverReachable();
      if (inFlight.current !== request) return;
      setError(null);
      if (reachable) await onReachable();
    } catch (e) {
      if (inFlight.current === request) setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (inFlight.current === request) {
        inFlight.current = null;
        setChecking(false);
      }
    }
  }, [onReachable]);

  useEffect(() => () => { inFlight.current = null; }, []);

  useEffect(() => {
    const started = Date.now();
    const tick = window.setInterval(() => setSeconds(Math.round((Date.now() - started) / 1000)), 1000);
    const retry = window.setInterval(() => { void check(); }, RETRY_MS);
    return () => { window.clearInterval(tick); window.clearInterval(retry); };
  }, [check]);

  return (
    <div className={starting ? "flex-1 grid place-items-center px-6 py-10" : "px-4 py-2 border-b border-[var(--color-border)] bg-[var(--color-surface)]"}>
      <div className={starting ? "w-full max-w-md text-center" : "flex flex-wrap items-center justify-center gap-3 text-[13px]"}>
        <div role="status" className="flex items-center justify-center gap-2">
          {starting ? <Loader2 size={22} className="animate-spin text-[var(--color-muted)]" /> :
            <PlugZap size={18} className="text-[var(--color-warn)]" />}
          <h2 className="font-semibold">{starting ? t("uxoffline.starting") : t("uxoffline.lost")}</h2>
        </div>
        <details className="my-2 min-w-0 max-w-md text-[12px] text-[var(--color-muted)]">
          <summary className="cursor-pointer">{t("uxoffline.details")}</summary>
          <p className="mt-2">{t("uxoffline.help")}</p>
          <p className="mono tabnum">{t("offline.retrying", { seconds: seconds.toLocaleString(i18n.language) })}</p>
          {error && <p className="mono text-[var(--color-warn)] break-words">{error}</p>}
        </details>
        <button type="button" onClick={() => { void check(); }} disabled={checking}
          className="inline-flex items-center gap-2 px-4 py-2 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[13px] font-semibold hover:border-[var(--color-accent)] hover:text-[var(--color-accent)] disabled:opacity-60 transition-colors">
          <RefreshCw size={14} className={checking ? "animate-spin" : undefined} />{t("offline.retry")}
        </button>
      </div>
    </div>
  );
}

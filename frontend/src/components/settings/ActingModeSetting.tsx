import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Drama } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { ActingSettings, ActingSnapshot } from "../../acting-editor";
import { loadActing, requestRestart, updateActing } from "../../lib/performance/actingSettings";
import { useStore } from "../../store";
import SettingSwitch from "./SettingSwitch";

export default function ActingModeSetting() {
  const ready = useStore(state => state.stage === "ready" && state.mode === "speech");
  const [visit, setVisit] = useState(0);
  const [hidden, setHidden] = useState(false);
  useEffect(() => {
    const depart = () => setVisit(value => value + 1);
    const unsubscribe = useStore.subscribe((state, previous) => {
      if (state.stage !== previous.stage || state.mode !== previous.mode) depart();
    });
    const hide = () => { setHidden(true); depart(); };
    const show = () => setHidden(false);
    window.addEventListener("pagehide", hide);
    window.addEventListener("pageshow", show);
    return () => {
      unsubscribe();
      window.removeEventListener("pagehide", hide);
      window.removeEventListener("pageshow", show);
    };
  }, []);
  return ready && !hidden ? <ActingPreferences key={visit} /> : null;
}

type Action = "read" | "restart" | ActingSettings;

function ActingPreferences() {
  const { t } = useTranslation();
  const [snapshot, setSnapshot] = useState<ActingSnapshot | null>();
  const [busy, setBusy] = useState(true);
  const [outcome, setOutcome] = useState<"requested" | "cancelled" | null>(null);
  const [failure, setFailure] = useState<{
    key: "fk033Prefs.denied" | "fk033Prefs.read" | "fk033Prefs.write" | "fk033Prefs.blocked";
    retry: Action;
  } | null>(null);
  const request = useRef<AbortController | null>(null);
  const panel = useRef<HTMLElement>(null);
  const focused = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (busy || !focused.current) return;
    if (document.activeElement === document.body) {
      const button = focused.current;
      if (button.isConnected && !button.matches(":disabled")) button.focus();
      else panel.current?.querySelector<HTMLButtonElement>("button:enabled")?.focus();
    }
    focused.current = null;
  }, [busy]);

  async function run(action: Action) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    if (panel.current?.contains(document.activeElement)) focused.current = document.activeElement as HTMLElement;
    setBusy(true);
    setOutcome(null);
    setFailure(null);
    try {
      if (action === "restart") {
        const accepted = await requestRestart(signal);
        if (!signal.aborted) setOutcome(accepted ? "requested" : "cancelled");
      } else {
        const result = await (action === "read" ? loadActing(signal) : updateActing(action, signal));
        if (!signal.aborted) setSnapshot(result);
      }
    } catch (cause) {
      if (signal.aborted) return;
      const code = cause instanceof Error ? cause.message : cause;
      if (action === "read" && cause instanceof Error && cause.name === "ActingUnavailable") {
        setSnapshot(null);
        return;
      }
      const denied = code === "acting_window_only";
      setFailure({
        key: denied ? "fk033Prefs.denied" : action === "read" ? "fk033Prefs.read"
          : action === "restart" ? "fk033Prefs.blocked" : "fk033Prefs.write",
        retry: denied ? "read" : action,
      });
    } finally {
      if (!signal.aborted) {
        request.current = null;
        setBusy(false);
      }
    }
  }

  useLayoutEffect(() => {
    // eslint-disable-next-line react-hooks/set-state-in-effect
    void run("read");
    return () => {
      request.current?.abort();
      request.current = null;
    };
  }, []);

  if (snapshot === null) return null;
  const locked = busy || outcome === "requested" || failure?.retry === "read";
  return (
    <section ref={panel} data-settings-part={busy ? undefined : "acting"} aria-busy={busy}
      onKeyDownCapture={event => {
        if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault();
      }}
      onClickCapture={event => {
        if (event.detail > 1 && event.target instanceof Element && event.target.closest("button")) event.stopPropagation();
      }}
      className="min-w-0 max-w-2xl rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)]/40 wrap-anywhere">
      <h4 className="px-3 pt-2 text-[13px] font-medium">{t("fk033Prefs.title")}</h4>
      {snapshot && (["m1", "m2"] as const).map(mode => (
        <SettingSwitch key={mode} icon={Drama}
          label={t("fk033Prefs.next", { mode: mode.toUpperCase() })}
          hint={t("fk033Prefs.status", {
            support: t(snapshot.supported[mode] ? "fk033Prefs.available" : "fk033Prefs.unsupported"),
            current: t(snapshot.current[mode] ? "fk033Prefs.on" : "fk033Prefs.off"),
          })}
          on={snapshot.pending[mode]} disabled={locked || !snapshot.supported[mode]}
          // eslint-disable-next-line react-hooks/refs
          onToggle={() => void run({ ...snapshot.pending, [mode]: !snapshot.pending[mode] })} />
      ))}
      <div className="space-y-2 px-3 pb-2 text-[12px]">
        {busy && <p role="status">{t(snapshot ? "status.working" : "fk033Prefs.loading")}</p>}
        {snapshot?.restart_required && <>
          <p role="status">{t("fk033Prefs.restart")}</p>
          <button type="button" data-restart="" disabled={locked || (!!failure && failure.retry !== "restart")}
            className="rounded-lg border border-[var(--color-border)] px-3 py-1.5 hover:border-[var(--color-accent)] disabled:opacity-40"
            onClick={() => void run("restart")}>{t("fk033Prefs.action")}</button>
        </>}
        {outcome && <p role="status">{t(outcome === "requested" ? "fk033Prefs.requested" : "fk033Prefs.cancelled")}</p>}
        {failure && <p role="alert" className="text-[var(--color-warn)]">
          {t(failure.key)}{" "}
          {failure.retry !== "restart" && <button type="button" className="underline"
            onClick={() => void run(failure.retry)}>{t("url.retry")}</button>}
        </p>}
      </div>
    </section>
  );
}

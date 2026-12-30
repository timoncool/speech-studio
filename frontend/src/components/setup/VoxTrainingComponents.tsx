import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { SetupComponent, SetupStatus } from "../../lib/api";
import { SELECTION_CHANGED } from "../../lib/api";
import { SETTINGS_CHANGED, useChanged } from "../../lib/mcpBridge";
import { useStore } from "../../store";
import { fmtBytes } from "../../lib/format";
import { voxStatus, type VoxStatus } from "../../lib/voxTraining";
import { trainingInventory, trainingSnapshot, validProfiles, voxTrainingSetup } from "../../lib/voxTrainingSetup";
import { trainingModel, voxRunner } from "../../lib/componentUpdates";

export function VoxSummary({ status, setup, navigate }: {
  status: VoxStatus; setup: SetupStatus; navigate?: (target: string) => void;
}) {
  const { t } = useTranslation();
  const { components, availability } = voxTrainingSetup(status, setup);
  return <div className="space-y-1 text-xs [overflow-wrap:anywhere]">
    <div role="status">
      {!availability.length && t("voxsetup.absent")}
      {availability.map(({ profile, state, canCompare }) => <p key={profile.profile_id}>
        {profile.label} · {t(state)} · {t(canCompare ? "voxsetup.compare" : "voxsetup.noCompare")}
      </p>)}
    </div>
    {components.map(({ id, component, state, target }) => <div key={id} className="flex flex-wrap items-center gap-2">
      {navigate && target
        ? <button type="button" className="min-w-0 py-2 text-[var(--color-accent-2)] underline focus-visible:outline-2"
          onClick={() => navigate(target)}>{t("voxsetup.open", { name: component?.name ?? id })}</button>
        : component?.name ?? id}
      <span>{t(state)}</span>
    </div>)}
  </div>;
}

export default function VoxTrainingComponents({ revision, setup, visible, row, focus, refresh }: {
  revision: number; setup: SetupStatus; visible: Set<string>; focus: string;
  row: (component: SetupComponent, snapshot: string) => ReactNode;
  refresh: () => void;
}) {
  const { t } = useTranslation();
  const [requested, setRequested] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [answer, setAnswer] = useState<{ key: string; status: VoxStatus | null }>();
  const settings = useStore(state => state.overlay === "settings");
  const inventory = trainingInventory(setup);
  const enabled = settings || requested || !!focus || !!inventory || setup.components.some(c => !visible.has(c.id) && c.id !== "voxcpm2");
  useChanged(SETTINGS_CHANGED, () => { if (enabled) setAttempt(n => n + 1); });
  useChanged(SELECTION_CHANGED, () => { if (enabled) setAttempt(n => n + 1); });
  const key = JSON.stringify([revision, attempt, setup.gpu, setup.updates, setup.components.map(c => [c.id, c.installed, c.size, c.delivery]),
    inventory, setup.active?.status, setup.queue?.items.map(job => [job.id, job.status, job.attempt])]);
  useEffect(() => {
    if (!enabled) return;
    const controller = new AbortController();
    const signal = AbortSignal.any([controller.signal, AbortSignal.timeout(15000)]);
    voxStatus(signal).then(status => {
      if (!controller.signal.aborted) setAnswer({ key, status: validProfiles(status) ? status : null });
    }, () => {
      if (!controller.signal.aborted) setAnswer({ key, status: null });
    });
    return () => controller.abort();
  }, [enabled, key]);
  const root = useRef<HTMLElement>(null);
  const revealed = useRef("");
  const status = enabled && answer?.key === key ? answer.status : undefined;
  useLayoutEffect(() => {
    if (revealed.current !== focus) revealed.current = "";
    if (!focus || revealed.current === focus) return;
    const target = focus === voxRunner || (focus === trainingModel && inventory?.weights)
      ? root.current?.parentElement?.parentElement?.querySelector<HTMLElement>(`article[data-model="${focus}"]`)
      : Array.from(root.current!.querySelectorAll<HTMLElement>("[data-model]")).find(el => el.dataset.model === focus);
    target?.scrollIntoView({ block: "nearest" });
    target?.focus({ preventScroll: true });
    if (target) revealed.current = focus;
  });
  return <section ref={root} className="space-y-2 text-xs [overflow-wrap:anywhere]" aria-label={t("voxsetup.title")}>
    <button type="button" className="py-2 text-[var(--color-accent-2)] focus-visible:outline-2"
      onClick={() => { setRequested(true); setAttempt(n => n + 1); if (enabled) refresh(); }}>
      {t("voxsetup.title")}{enabled && <> · {t(status === null ? "url.retry" : "voxdata.refresh")}</>}
    </button>
    {enabled && (status === undefined ? <p role="status">{t("voxdata.loading")}</p>
      : !status ? <p role="alert">{t("voxsetup.error")}</p> : <>
        <VoxSummary status={status} setup={setup} />
        <p>{setup.freeBytes == null ? t("downloads.freeUnknown") : t("downloads.free", { size: fmtBytes(setup.freeBytes) })}</p>
        {voxTrainingSetup(status, setup).components.map(({ component }) => component && !visible.has(component.id)
          ? row(component, trainingSnapshot(status, setup)) : null)}
      </>)}
  </section>;
}

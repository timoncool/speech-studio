import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, SELECTION_CHANGED, type GpuReport } from "../../lib/api";
import { chooseDevice, useDeviceState, validTarget } from "../../lib/deviceTargets";
import { fmtBytes } from "../../lib/format";
import type { ModelRoute, Package } from "../../lib/modelRoutes";

const button = "rounded-md border border-border px-2 py-1 text-accent-2 focus-visible:outline-2 focus-visible:outline-accent disabled:text-muted";
const radio = "accent-[var(--color-accent)] focus-visible:outline-2 focus-visible:outline-accent";
const group = "min-w-0 space-y-1 rounded-lg border border-border p-2 text-xs wrap-anywhere";

function navigate(event: React.KeyboardEvent<HTMLFieldSetElement>) {
  if (event.target instanceof HTMLButtonElement && event.key === "Enter") {
    event.preventDefault();
    if (!event.repeat) event.target.click();
    return;
  }
  if (!(event.target instanceof HTMLInputElement) || event.target.type !== "radio") return;
  const items = Array.from(event.currentTarget.querySelectorAll<HTMLInputElement>("input:not(:disabled)"));
  const index = items.indexOf(event.target);
  const next = event.key === "Home" ? items[0] : event.key === "End" ? items.at(-1) : null;
  if (index >= 0 && next) {
    event.preventDefault();
    next.focus();
    next.click();
  }
}

function Feedback({ error }: { error?: string }) {
  const { t } = useTranslation();
  if (!error) return null;
  return <p role="alert" className="text-warn">{t(error === "busy" ? "up08.busy" : "up08.failed")} · {error}{" "}
    <button type="button" className={button} onClick={() => window.dispatchEvent(new Event(SELECTION_CHANGED))}>
      {t("url.retry")}
    </button>
  </p>;
}

export function LegacyDevice({ gpu, saved, disabled }: { gpu: GpuReport; saved: string; disabled: boolean }) {
  const { t, i18n } = useTranslation();
  const name = useId();
  const { state, run } = useDeviceState("gpu_index");
  const [draft, setDraft] = useState<{ from: string; to: string }>();
  const options = [{ id: "auto", label: t("settings.auto") }, ...gpu.cards.map(card => ({
    id: String(card.index),
    label: [card.index.toLocaleString(i18n.language),
      /^[\p{L}\d .()+-]{1,90}$/u.test(card.name) && !/GPU-|UUID|PCI|[a-f\d]{12}/i.test(card.name)
        ? card.name : t("queue84.unknown"), fmtBytes(card.memoryMb * 1024 * 1024)].join(" · "),
  }))];
  const selected = options.find(option => option.id === saved);
  const choice = draft?.from === saved && options.some(option => option.id === draft.to) ? draft.to : saved;
  const uncertain = !selected && /^\d+$/.test(saved) ? Number(saved).toLocaleString(i18n.language) : "";
  return <fieldset className={group} aria-busy={!!state.busy} onKeyDown={navigate}>
    <legend>{t("downloads.gpuCard")}</legend>
    <p role="status">{t("modelSettings.requested")}: {selected?.label || uncertain + " · " + t("deviceTargets.unknown")}</p>
    {options.map(option => <label key={option.id} className="flex items-center gap-2">
      <input type="radio" className={radio} name={name} checked={choice === option.id}
        disabled={disabled || !!state.busy || (!selected && option.id !== "auto")}
        onChange={() => setDraft({ from: saved, to: option.id })} />
      {option.label}
    </label>)}
    <p>{t("deviceTargets.auto")} {t("deviceTargets.restart")}</p>
    <button type="button" className={button} aria-disabled={disabled || !!state.busy || choice === saved}
      onClick={() => {
        if (disabled || state.busy || choice === saved) return;
        setDraft(undefined);
        void run(async () => { await api.setSelection("gpu_index", choice); });
      }}>{t("up08.confirm")}</button>
    <Feedback error={state.error} />
  </fieldset>;
}

export default function DeviceTargets({ route, pkg, disabled }: {
  route: ModelRoute; pkg?: Package; disabled: boolean;
}) {
  const { t, i18n } = useTranslation();
  const name = useId();
  const { state, run } = useDeviceState(route.route_id);
  const [draft, setDraft] = useState<{ revision: string; id: string }>();
  const targets = route.targets;
  if (!targets?.length) return null;
  const physical = targets.find(item => item.targetId === route.plannedTargetId);
  const label = (id?: string | null) => {
    const item = targets.find(target => target.targetId === id);
    if (!item) return t(id ? "deviceTargets.unknown" : "queue84.unknown");
    if (item.kind === "auto") return t("settings.auto");
    const safe = [item.backend, item.build, item.capability].filter(value => value && /^[a-z0-9_.]{1,24}$/i.test(value));
    const suffix = validTarget(item.targetId) && item.targetId.slice(3, 11);
    return [...safe, suffix].filter(Boolean).join(" · ") || t("deviceTargets.unknown");
  };
  const selected = draft && draft.revision === route.revision ? draft.id : route.requestedTargetId;
  const plan = state.plan;
  const ready = !!plan && plan.revision === route.revision && plan.requestedTargetId === route.requestedTargetId &&
    plan.targetId === selected && plan.release_id === pkg?.release_id && plan.generation === pkg.generation;
  const locked = disabled || state.busy || !pkg?.installed || pkg.busy || !route.revision || !physical ||
    !validTarget(physical.targetId) || physical.state !== "ready" || !!physical.reason ||
    new Set(targets.map(item => item.targetId)).size !== targets.length ||
    (physical.requiredBytes != null && (physical.availableBytes == null || physical.requiredBytes > physical.availableBytes));
  const allowed = (id?: string | null) => !locked && targets.some(item => item.targetId === id &&
    validTarget(item.targetId) && (item === physical || item.kind === "auto") && item.state === "ready" && !item.reason);
  const switchable = pkg && targets.length > 1 && targets.every(item => validTarget(item.targetId)) &&
    targets.some(item => item.kind !== "cpu" && item.kind !== "auto" ||
    item.kind === "auto" && item.state === "ready");
  const bytes = (size?: number | null) => size == null ? t("queue84.unknown") : fmtBytes(size);
  return <fieldset className={group} aria-busy={!!state.busy} onKeyDown={navigate}>
    <legend>{t("deviceTargets.title")} · {route.model} · {route.mode} · {route.task}</legend>
    <div role="status">
      <p>{t("modelSettings.requested")}: {label(route.requestedTargetId)}</p>
      <p>{t("modelSettings.planned")}: {label(route.plannedTargetId)}</p>
      {route.confirmedTargetId && <p>{t("deviceTargets.confirmed")}: {label(route.confirmedTargetId)}</p>}
      <p>{t("up08.running")}: {label(route.runningTargetId)} {route.runningReleaseId}</p>
      {route.pendingTargetId && <p>{t("deviceTargets.pending")}: {label(route.pendingTargetId)}</p>}
      {(route.restartRequired || (ready && plan.restartRequired)) && <p>{t("up08.restart")}</p>}
    </div>
    {targets.map(item => <label className="flex items-center gap-2" key={item.targetId}>
      {switchable && <input type="radio" className={radio} name={name} checked={item.targetId === selected}
        disabled={!allowed(item.targetId)} onChange={() => setDraft({ revision: route.revision!, id: item.targetId })} />}
      <span>{label(item.targetId)} · {item.reason && /^[a-z_]{1,48}$/.test(item.reason) ? item.reason :
        t(item.state === "ready" ? "deviceTargets.ready" : item.state === "missing" ? "up08.missing" : "up08.blocked")}
        {item.kind !== "auto" && <> · {t(item.kind === "cpu" ? "deviceTargets.ram" : "deviceTargets.vram")}{" "}
          {t("modelSettings.memory", { need: bytes(item.requiredBytes), free: bytes(item.availableBytes) })}</>}
        {item !== physical && item.kind !== "auto" && !item.reason && " · " + t("up08.blocked")}
      </span>
    </label>)}
    {pkg && <p>{t(pkg.installed ? "up08.installed" : pkg.downloadBytes ? "up08.missing" : "deviceTargets.local")}
      {" · "}{t("up08.size", { size: bytes(pkg.downloadBytes) })} ({pkg.downloadBytes.toLocaleString(i18n.language)})
      {pkg.files.filter(file => file.missing).map(file =>
        <span key={file.fileId}> · {/^[a-z0-9_.-]{1,64}$/i.test(file.fileId) ? file.fileId : t("up08.missing")}: {bytes(file.bytes)}</span>)}
    </p>}
    {switchable && <>
      <p>{t("deviceTargets.auto")} {t("deviceTargets.intent")}</p>
      {route.previousTargetId && <button type="button" className={button} disabled={!allowed(route.previousTargetId)}
        onClick={() => setDraft({ revision: route.revision!, id: route.previousTargetId! })}>
        {t("up08.rollback")} · {label(route.previousTargetId)}
      </button>}
      {plan && !ready && <p>{t("up08.changed")}</p>}
      <button type="button" className={button} aria-disabled={!allowed(selected)} onClick={() => {
        if (!allowed(selected)) return;
        setDraft(undefined);
        void run(() => chooseDevice(route, pkg, selected!, ready ? plan : undefined));
      }}>{t(ready ? "up08.confirm" : "deviceTargets.plan")}</button>
    </>}
    <Feedback error={state.error} />
  </fieldset>;
}

import { useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, SELECTION_CHANGED, type GpuReport } from "../../lib/api";
import { canChoose, chooseDevice, currentPreview, targetIssue, useDeviceState, validTarget } from "../../lib/deviceTargets";
import { fmtBytes } from "../../lib/format";
import type { ModelRoute, Package, Target } from "../../lib/modelRoutes";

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

function safeName(value?: string | null) {
  return typeof value === "string" && /^[\p{L}\d .()+®™-]{1,90}$/u.test(value) &&
    !/GPU-|UUID|PCI|token|secret|[a-z\d]{16}|[a-f\d]{12}|[a-f\d]{8}-|t1-|\.\./i.test(value) ? value.trim() : "";
}

function reasonKey(code: string) {
  switch (code) {
    case "busy": return "up08.busy";
    case "selection_changed": case "target_conflict": return "up08.changed";
    case "target_missing": case "identity_unknown": case "device_unknown": return "deviceTargets.unknown";
    case "device_missing": return "targetChoice.missing";
    case "device_selection_unsupported": return "targetChoice.unsupported";
    case "package_incompatible": case "build_mismatch": case "backend_conflict": case "backend_mismatch": return "targetChoice.build";
    case "insufficient_ram": case "insufficient_vram": return "targetChoice.memory";
    case "memory_unknown": return "targetChoice.unknownMemory";
    case "backend_not_automatic": return "targetChoice.manual";
    case "offline_missing": return "targetChoice.offline";
    case "artifact_missing": case "not_installed": return "up08.missing";
    default: return "up08.blocked";
  }
}

function Feedback({ error }: { error?: string }) {
  const { t } = useTranslation();
  if (!error) return null;
  return <p role="alert" className="text-warn">{t(reasonKey(error))}{" "}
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
      safeName(card.name) || t("queue84.unknown"), Number.isFinite(card.memoryMb) && card.memoryMb > 0
        ? fmtBytes(card.memoryMb * 1024 * 1024) : t("queue84.unknown")].join(" · "),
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
  const action = useRef<HTMLButtonElement>(null);
  const [draft, setDraft] = useState<{ route: string; revision: string; id: string; snapshot: typeof state }>();
  const targets = route.targets;
  if (!targets?.length) return null;
  const bytes = (size?: number | null) => size == null || !Number.isSafeInteger(size) || size < 0
    ? t("queue84.unknown") : fmtBytes(size);
  const describe = (item: Target) => {
    if (item.kind === "auto") return t("settings.auto");
    const backend = /^(cpu|cuda|vulkan|metal|rocm|directml)$/i.test(item.backend) ? item.backend : "";
    if (item.kind === "cpu") return backend || t("queue84.unknown");
    const slot = item.slot;
    const number = slot != null && Number.isSafeInteger(slot) && slot >= 0 &&
      targets.filter(other => other.slot === slot).length === 1
      ? t("targetChoice.slot", { n: slot.toLocaleString(i18n.language) })
      : t("targetChoice.option", { n: (targets.indexOf(item) + 1).toLocaleString(i18n.language) });
    return [number, safeName(item.displayName), backend, safeName(item.build),
      item.availableBytes != null && bytes(item.availableBytes)].filter(Boolean).join(" · ");
  };
  const label = (id?: string | null) => {
    const matches = targets.filter(target => target.targetId === id);
    return id && validTarget(id) && matches.length === 1 ? describe(matches[0])
      : t(id ? "deviceTargets.unknown" : "queue84.unknown");
  };
  const plan = state.plan;
  const reviewed = plan && pkg && currentPreview(route, pkg, plan) ? plan : undefined;
  const selected = draft && draft.route === route.route_id && (draft.snapshot === state || state.error) && draft.revision === route.revision
    ? draft.id : reviewed?.targetId ?? route.requestedTargetId;
  const ready = reviewed && reviewed.targetId === selected;
  const allowed = (id?: string | null) => !disabled && !state.busy && !!pkg && canChoose(route, pkg, id);
  const conflict = new Set(targets.map(item => item.targetId)).size !== targets.length ||
    targets.some(item => !validTarget(item.targetId));
  const switchable = pkg && targets.length > 1 &&
    targets.some(item => ["cuda", "vulkan", "metal", "rocm", "directml"].includes(item.kind) ||
    item.kind === "auto" && item.state === "ready");
  return <fieldset className={group} aria-busy={!!state.busy} onKeyDown={navigate}>
    <legend>{t("deviceTargets.title")} · {route.model} · {route.mode} · {route.task}</legend>
    <div role="status">
      <p>{t("modelSettings.requested")}: {label(route.requestedTargetId)}</p>
      <p>{t("modelSettings.planned")}: {label(route.plannedTargetId)}</p>
      {route.confirmedTargetId && <p>{t("deviceTargets.confirmed")}: {label(route.confirmedTargetId)}</p>}
      <p>{t("up08.running")}: {label(route.runningTargetId)} {route.runningReleaseId}</p>
      {route.pendingTargetId && <p>{t("deviceTargets.pending")}: {label(route.pendingTargetId)}</p>}
      {ready && <p>{t("targetChoice.preview")}: {label(reviewed.targetId)} → {label(reviewed.plannedTargetId)}</p>}
      {(route.restartRequired || (ready && reviewed.restartRequired)) && <p>{t("up08.restart")}</p>}
    </div>
    {targets.map((item, index) => {
      const issue = conflict ? "target_conflict" : targetIssue(route, item) ||
        (item.kind === "auto" && !targets.some(target => target.kind !== "auto" && !targetIssue(route, target))
          ? "device_missing" : null);
      return <label className="flex items-center gap-2" key={conflict ? index : item.targetId}>
      {switchable && <input type="radio" className={radio} name={name} checked={item.targetId === selected}
        disabled={!allowed(item.targetId)} onChange={() => setDraft({ route: route.route_id, revision: route.revision!, id: item.targetId, snapshot: state })} />}
      <span>{describe(item)} · {t(issue ? reasonKey(issue) : "deviceTargets.ready")}
        {item.kind !== "auto" && <> · {t(item.kind === "cpu" ? "deviceTargets.ram" : "deviceTargets.vram")}{" "}
          {t("modelSettings.memory", { need: bytes(item.requiredBytes), free: bytes(item.availableBytes) })}</>}
      </span>
    </label>;
    })}
    {pkg && <p>{t(pkg.installed ? "up08.installed" : pkg.downloadBytes ? "up08.missing" : "deviceTargets.local")}
      {" · "}{t("up08.size", { size: bytes(pkg.downloadBytes) })}
      {pkg.files.filter(file => file.missing).map(file =>
        <span key={file.fileId}> · {/^[a-z0-9_.-]{1,64}$/i.test(file.fileId) ? file.fileId : t("up08.missing")}: {bytes(file.bytes)}</span>)}
    </p>}
    {switchable && <>
      <p>{t("deviceTargets.auto")} {t("targetChoice.intent")}</p>
      {route.previousTargetId && <button type="button" className={button} disabled={!allowed(route.previousTargetId)}
        onClick={() => {
          if (!allowed(route.previousTargetId)) return;
          action.current?.focus();
          void run(() => chooseDevice(route, pkg, route.previousTargetId!));
        }}>
        {t("up08.rollback")} · {label(route.previousTargetId)}
      </button>}
      {plan && !ready && <p>{t("up08.changed")}</p>}
      <button ref={action} type="button" className={button} aria-disabled={!allowed(selected)} onClick={() => {
        if (!allowed(selected)) return;
        setDraft({ route: route.route_id, revision: route.revision!, id: selected!, snapshot: state });
        void run(() => chooseDevice(route, pkg, selected!, ready ? reviewed : undefined));
      }}>{t(ready ? "up08.confirm" : "deviceTargets.plan")}</button>
    </>}
    <Feedback error={state.error} />
  </fieldset>;
}

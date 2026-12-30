import { useSyncExternalStore } from "react";
import { ApiError, postCoded, SELECTION_CHANGED } from "./api";
import { refreshEngines } from "./engines";
import { openSettings } from "./settingsNav";
import i18n from "./i18n";
import { updateCode } from "./componentUpdates";
import { sameFields, type ModelRoute, type Package, type Target } from "./modelRoutes";

type Plan = Package & {
  plannedTargetId: string; requestedTargetId: string; planId: string;
  restartRequired: boolean; reason?: string;
};
type Preview = Plan & { originalRequest: ModelRoute["requestedTargetId"]; originalPlan: ModelRoute["plannedTargetId"] };
type State = { busy?: boolean; plan?: Preview; error?: string };
const idle: State = {};
const states = new Map<string, State>();
const listeners = new Set<() => void>();
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function useDeviceState(key: string) {
  const state = useSyncExternalStore(subscribe, () => states.get(key) || idle);
  function publish(next: State) {
    states.set(key, next);
    listeners.forEach(listener => listener());
  }
  async function run(operation: () => Promise<Preview | void>) {
    if (state.busy || (states.get(key) || idle) !== state) return;
    publish({ busy: true });
    try {
      const plan = navigator.locks
        ? await navigator.locks.request("speech-device:" + key, { ifAvailable: true }, lock => {
          if (!lock) throw new ApiError("busy", "");
          return operation();
        }) : await operation();
      publish(plan ? { plan } : {});
      if (key !== "gpu_index") {
        refreshEngines();
        window.dispatchEvent(new Event(SELECTION_CHANGED));
      }
    } catch (e) {
      const code = updateCode(e);
      publish({ error: /^[a-z_]{1,48}$/.test(code) ? code : "selection_failed" });
      window.dispatchEvent(new Event(SELECTION_CHANGED));
    }
  }
  return { state, run };
}

export const validTarget = (value: string) => /^t1-[a-f0-9]{64}$/.test(value);

let cancelNavigation: (() => void) | undefined;
export function openDeviceTargets(route: string) {
  cancelNavigation?.();
  openSettings("models");
  // ModelRouteSettings mounts after the setup response and owns the controlled select.
  function selectRoute() {
    const selector = Array.from(document.querySelectorAll<HTMLSelectElement>("select[aria-label]"))
      .find(item => item.getAttribute("aria-label") === i18n.t("modelSettings.title") &&
        Array.from(item.options).some(option => option.value === route));
    if (!selector) return;
    cancelNavigation?.();
    selector.value = route;
    selector.dispatchEvent(new Event("change", { bubbles: true }));
    selector.focus();
  }
  const observer = new MutationObserver(selectRoute);
  const timeout = window.setTimeout(() => cancelNavigation?.(), 10000);
  cancelNavigation = () => {
    observer.disconnect();
    window.clearTimeout(timeout);
    cancelNavigation = undefined;
  };
  observer.observe(document.body, { subtree: true, childList: true });
  selectRoute();
}

export function targetIssue(route: ModelRoute, item: Target) {
  const base = route.targets?.find(t => t.targetId === route.plannedTargetId);
  if (!validTarget(item.targetId)) return "target_missing";
  if (item.reason) return item.reason;
  if (item.state !== "ready") return item.state === "missing" ? "device_missing" : "target_unavailable";
  if (!base || base.kind === "auto" || !item.backend || item.backend !== route.planned_backend ||
    base.backend !== item.backend || (item.kind !== "auto" && item.kind !== base.kind) ||
    (item.build !== base.build && (item.kind !== "auto" || item.build != null)) ||
    (item !== base && item.kind !== "auto" && (!item.build?.trim() || item.kind === "cpu"))) {
    return "package_incompatible";
  }
  if (item.kind === "auto") return null;
  const { requiredBytes, availableBytes } = item;
  if (requiredBytes != null) {
    if (!Number.isSafeInteger(requiredBytes) || requiredBytes < 0 || availableBytes == null ||
      !Number.isSafeInteger(availableBytes) || availableBytes < 0) return "memory_unknown";
    if (requiredBytes > availableBytes) return item.kind === "cpu" ? "insufficient_ram" : "insufficient_vram";
  }
  return null;
}

export function canChoose(route: ModelRoute, pkg: Package, targetId?: string | null) {
  const targets = route.targets;
  const item = targets?.find(t => t.targetId === targetId);
  return !!targets && !!item && !!route.revision && pkg.revision === route.revision &&
    pkg.targetId === route.plannedTargetId && pkg.route_id === route.route_id &&
    pkg.installed && !pkg.busy && pkg.downloadBytes === 0 &&
    targets.every(t => validTarget(t.targetId)) && new Set(targets.map(t => t.targetId)).size === targets.length &&
    !targetIssue(route, item) && (item.kind !== "auto" ||
      targets.some(t => t.kind !== "auto" && !targetIssue(route, t)));
}

function matchesPlan(route: ModelRoute, pkg: Package, targetId: string, plan: Plan) {
  const physical = route.targets?.find(t => t.targetId === plan.plannedTargetId);
  const policy = route.targets?.find(t => t.targetId === targetId);
  return physical && physical.kind !== "auto" && !targetIssue(route, physical) &&
    (policy?.kind === "auto" || physical === policy) && plan.targetId === targetId &&
    plan.requestedTargetId === targetId && plan.route_id === route.route_id &&
    plan.release_id === pkg.release_id && plan.unitId === pkg.unitId && plan.variant === pkg.variant &&
    plan.generation === pkg.generation && plan.revision === route.revision && plan.downloadBytes === 0 &&
    typeof plan.planId === "string" && !!plan.planId.trim() && !plan.reason &&
    sameFields(pkg.session ?? {}, plan.session!) && sameFields(pkg.request ?? {}, plan.request!);
}

export function currentPreview(route: ModelRoute, pkg: Package, plan: Preview) {
  return plan.originalRequest === route.requestedTargetId && plan.originalPlan === route.plannedTargetId &&
    !!plan.targetId && canChoose(route, pkg, plan.targetId) && matchesPlan(route, pkg, plan.targetId, plan);
}

export async function chooseDevice(route: ModelRoute, pkg: Package, targetId: string, plan?: Preview) {
  const session = pkg.session ?? {};
  const request = pkg.request ?? {};
  if (!canChoose(route, pkg, targetId) || (plan && (plan.targetId !== targetId ||
    !currentPreview(route, pkg, plan)))) throw new ApiError("selection_changed", "");
  const reply = await postCoded<Plan>("/engine/select", {
    route_id: route.route_id, release_id: pkg.release_id, session, request, targetId,
    ...(plan ? { revision: plan.revision, planId: plan.planId } : { mode: "plan" }),
  });
  if (reply?.reason) throw new ApiError(reply.reason, "");
  if (!reply || !matchesPlan(route, pkg, targetId, reply) ||
    (plan && (reply.planId !== plan.planId || reply.plannedTargetId !== plan.plannedTargetId || reply.selected !== true))) {
    throw new ApiError("selection_changed", "");
  }
  if (!plan) return { ...reply, originalRequest: route.requestedTargetId, originalPlan: route.plannedTargetId };
}

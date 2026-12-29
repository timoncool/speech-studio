import { useSyncExternalStore } from "react";
import { ApiError, postCoded, SELECTION_CHANGED } from "./api";
import { refreshEngines } from "./engines";
import { openSettings } from "./settingsNav";
import i18n from "./i18n";
import { updateCode } from "./componentUpdates";
import { sameFields, type ModelRoute, type Package } from "./modelRoutes";

type Plan = Package & {
  plannedTargetId: string; requestedTargetId: string; planId: string;
  restartRequired: boolean; reason?: string;
};
type State = { busy?: boolean; plan?: Plan; error?: string };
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
  async function run(operation: () => Promise<Plan | void>) {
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

export async function chooseDevice(route: ModelRoute, pkg: Package, targetId: string, plan?: Plan) {
  const session = pkg.session ?? {};
  const request = pkg.request ?? {};
  if (!validTarget(targetId) || (plan && (plan.revision !== route.revision || plan.targetId !== targetId ||
    plan.generation !== pkg.generation || plan.release_id !== pkg.release_id ||
    plan.plannedTargetId !== route.plannedTargetId || !sameFields(session, plan.session!) ||
    !sameFields(request, plan.request!)))) throw new ApiError("selection_changed", "");
  const reply = await postCoded<Plan>("/engine/select", {
    route_id: route.route_id, release_id: pkg.release_id, session, request, targetId,
    ...(plan ? { revision: plan.revision, planId: plan.planId } : { mode: "plan" }),
  });
  if (reply?.reason) throw new ApiError(reply.reason, "");
  // Planning itself records intent, so the returned revision may differ from the input.
  if (!reply || reply.route_id !== route.route_id || reply.release_id !== pkg.release_id ||
    reply.unitId !== pkg.unitId || reply.variant !== pkg.variant || reply.generation !== pkg.generation ||
    reply.targetId !== targetId || reply.requestedTargetId !== targetId ||
    reply.plannedTargetId !== route.plannedTargetId || reply.downloadBytes !== 0 ||
    !sameFields(session, reply.session!) || !sameFields(request, reply.request!) ||
    typeof reply.planId !== "string" || !reply.planId || typeof reply.revision !== "string" || !reply.revision ||
    (plan && (reply.planId !== plan.planId || reply.revision !== plan.revision || reply.selected !== true))) {
    throw new ApiError("selection_changed", "");
  }
  if (!plan) return reply;
}

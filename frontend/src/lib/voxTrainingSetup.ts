import type { SetupStatus } from "./api";
import { matchesTarget, packagesFor, trainingModel, voxRunner } from "./componentUpdates";
import type { VoxStatus } from "./voxTraining";

export function trainingInventory(setup: SetupStatus) {
  if (!("packages" in setup) || !Array.isArray(setup.packages)) return;
  const offers = setup.packages.filter(row => row?.unitId === voxRunner || row?.unitId === trainingModel);
  if (!offers.length) return;
  // Detailed setup status carries the snapshot digest on each release, not on the envelope.
  const groups = packagesFor(setup, offers[0].digest);
  const runner = groups?.get(voxRunner);
  const weights = groups?.get(trainingModel);
  if ((runner?.length ?? 0) + (weights?.length ?? 0) !== offers.length) return null;
  return { runner, weights };
}

export function validProfiles(status: VoxStatus) {
  const ids = (value: unknown) => Array.isArray(value) && value.every(id => typeof id === "string" && id.length);
  return status.profiles.every(p => typeof p?.profile_id === "string" && typeof p.label === "string"
    && ids(p.component_ids) && ids(p.device_ids) && typeof p.ready === "boolean"
    && typeof p.can_train === "boolean" && typeof p.can_compare === "boolean"
    && (p.reason == null || typeof p.reason === "string"))
    && status.devices.every(d => typeof d?.device_id === "string" && typeof d.available === "boolean");
}

export function voxTrainingSetup(status: VoxStatus, setup: SetupStatus, profileId?: string, deviceId?: string) {
  const profiles = status.profiles.filter(p => profileId === undefined || p.profile_id === profileId);
  const ids = new Set(profiles.flatMap(p => p.component_ids));
  const inventory = trainingInventory(setup);
  const components = Array.from(ids, id => {
    const rows = id === voxRunner ? inventory?.runner : id === trainingModel ? inventory?.weights : undefined;
    const local = setup.components.filter(c => c.id === id);
    const outdated = setup.updates.some(update => update.id === id);
    if (id === voxRunner || rows) {
      const active = rows?.find(row => row.selected && matchesTarget(row, row.selected, null));
      const localWeights = id === trainingModel && rows?.every(row => row.selected === null && row.selectedReleaseId === null)
        && local.length === 1 && local[0].installed === true;
      const state = !rows ? "voxsetup.absent"
        : localWeights ? outdated ? "voxsetup.version" : "setup.installed"
        : !active || !rows.every(row => matchesTarget(active, row.selected, null))
          || active.installedReleaseId !== active.releaseId || active.damaged || active.reason
          || active.restartRequired ? "voxsetup.unverified"
        : active.busy ? "voxsetup.busy" : "setup.installed";
      return { id, component: undefined, state, target: rows ? `models:${id}` : null } as const;
    }
    const component = id !== "voxcpm2" && /^[a-zA-Z0-9_-][\w.-]*$/.test(id) && local.length === 1
      ? local[0] : undefined;
    const state = !component ? "voxsetup.absent" : outdated ? "voxsetup.version"
      : component.installed === true ? "setup.installed" : "settings.notInstalled";
    return { id, component, state, target: component ? `models:${id}` : null } as const;
  });
  const availability = profiles.map(profile => {
    const items = components.filter(c => profile.component_ids.includes(c.id));
    const reason = profile.reason || "";
    const signed = profile.component_ids.includes(voxRunner) || profile.component_ids.includes(trainingModel)
      || profile.profile_id === trainingModel;
    const device = status.devices.some(d => d.available === true && profile.device_ids.includes(d.device_id)
      && (deviceId === undefined || deviceId === d.device_id)
      && (!signed || (!d.reason && !!d.device_id.trim()
        && status.devices.filter(other => other.device_id === d.device_id).length === 1)));
    const known = profile.profile_id === trainingModel && profile.component_ids.length === 2
      && profile.component_ids.includes(voxRunner) && profile.component_ids.includes(trainingModel)
      && (!reason || reason === "render_unavailable")
      && new Set(profile.device_ids).size === profile.device_ids.length
      && status.profiles.filter(p => p.profile_id === profile.profile_id).length === 1;
    const readiness = items.some(c => c.state === "voxsetup.version") || /Mismatch|UnsupportedAbi|InvalidRelease|ProfileChanged/.test(reason)
      ? "voxsetup.version" : /busy/i.test(reason) || items.some(c => c.state === "voxsetup.busy") ? "voxsetup.busy"
      : !items.length || items.some(c => c.state === "voxsetup.absent") || /MissingRunnerComponent|MissingModelPin|MissingRelease/.test(reason)
        ? "voxsetup.absent" : items.some(c => c.state === "settings.notInstalled") ? "setup.missing"
        : signed && (!known || items.some(c => c.state !== "setup.installed")) ? "voxsetup.unverified"
        : !profile.ready && !device && !/Gpu|Device|Cpu|Memory|Driver|Cuda|Compute|Selector|Visibility/.test(reason)
          ? "voxsetup.unverified" : !device ? "voxsetup.device"
          : profile.ready !== true ? "voxsetup.unverified" : "voxsetup.ready";
    const state = readiness === "voxsetup.ready" && profile.can_train !== true ? "voxsetup.unverified" : readiness;
    const canCompare = profile.can_compare === true && device && (!signed || readiness === "voxsetup.ready");
    return { profile, state, canTrain: state === "voxsetup.ready", canCompare } as const;
  });
  return { components, availability };
}

export function trainingSnapshot(status: VoxStatus, setup: SetupStatus) {
  const ids = new Set(status.profiles.flatMap(profile => profile.component_ids));
  return JSON.stringify([status.profiles, status.devices.map(d => [d.device_id, d.available]),
    setup.components.filter(c => ids.has(c.id)), setup.updates, setup.gpu,
    (ids.has(voxRunner) || ids.has(trainingModel)) && trainingInventory(setup)]);
}

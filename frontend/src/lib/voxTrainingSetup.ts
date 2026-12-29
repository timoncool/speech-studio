import type { SetupStatus } from "./api";
import type { VoxStatus } from "./voxTraining";

export function validProfiles(status: VoxStatus) {
  const ids = (value: unknown) => Array.isArray(value) && value.every(id => typeof id === "string" && id.length);
  return status.profiles.every(p => typeof p?.profile_id === "string" && typeof p.label === "string"
    && ids(p.component_ids) && ids(p.device_ids) && typeof p.ready === "boolean"
    && typeof p.can_train === "boolean" && typeof p.can_compare === "boolean"
    && (p.reason === undefined || typeof p.reason === "string"))
    && status.devices.every(d => typeof d?.device_id === "string" && typeof d.available === "boolean");
}

export function voxTrainingSetup(status: VoxStatus, setup: SetupStatus, profileId?: string, deviceId?: string) {
  const profiles = status.profiles.filter(p => profileId === undefined || p.profile_id === profileId);
  const ids = new Set(profiles.flatMap(p => p.component_ids));
  const components = Array.from(ids, id => {
    const matches = setup.components.filter(c => c.id === id);
    const component = id !== "voxcpm2" && /^[a-zA-Z0-9_-][\w.-]*$/.test(id) && matches.length === 1
      ? matches[0] : undefined;
    const outdated = setup.updates.some(update => update.id === id);
    const state = !component ? "voxsetup.absent" : outdated ? "voxsetup.version"
      : component.installed ? "setup.installed" : "settings.notInstalled";
    return { id, component, state, target: component ? `models:${id}` : null } as const;
  });
  const availability = profiles.map(profile => {
    const items = components.filter(c => profile.component_ids.includes(c.id));
    const device = status.devices.some(d => d.available && profile.device_ids.includes(d.device_id)
      && (deviceId === undefined || deviceId === d.device_id));
    const reason = profile.reason || "";
    const state = items.some(c => c.state === "voxsetup.version") || /Mismatch|UnsupportedAbi|InvalidRelease|ProfileChanged/.test(reason)
      ? "voxsetup.version" : /busy/i.test(reason) ? "voxsetup.busy"
      : !items.length || items.some(c => !c.component) || /MissingRunnerComponent|MissingModelPin|MissingRelease/.test(reason)
        ? "voxsetup.absent" : items.some(c => !c.component?.installed) ? "setup.missing"
        : !profile.ready && !device && !/Gpu|Device|Cpu|Memory|Driver|Cuda|Compute|Selector|Visibility/.test(reason)
          ? "voxsetup.unverified" : !device ? "voxsetup.device"
          : !profile.ready || !profile.can_train ? "voxsetup.unverified" : "voxsetup.ready";
    return { profile, state, canTrain: state === "voxsetup.ready", canCompare: profile.can_compare && device } as const;
  });
  return { components, availability };
}

export function trainingSnapshot(status: VoxStatus, setup: SetupStatus) {
  const ids = new Set(status.profiles.flatMap(profile => profile.component_ids));
  return JSON.stringify([status.profiles, status.devices.map(d => [d.device_id, d.available]),
    setup.components.filter(c => ids.has(c.id)), setup.updates, setup.gpu]);
}

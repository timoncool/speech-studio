import { useEffect, useState } from "react";
import { MAT_CAM, speechApi, type EngineCaps } from "./speech";
import { getCoded, type SetupStatus, type VoiceEntry } from "./api";
import { packagesFor } from "./componentUpdates";
import type { SetupCatalogue } from "./useSetupStatus";
import { libraryVoiceName } from "./voices";

/** Engines that voice through a provider's servers: languages and voices are the chosen model's. */
export const CLOUD_ENGINES: readonly string[] = ["openrouter", "google", "fal", "runware"];

/** Whether an engine id (a take's tag such as `qwen3-tts:Q4_K_M` too) voices through a provider's servers. */
export const isCloudEngine = (id: string) => CLOUD_ENGINES.includes(id.split(":")[0]);

let cache: EngineCaps[] | null = null;
let loading: Promise<EngineCaps[]> | null = null;
let generation = 0;
const listeners = new Set<() => void>();

export function matWav(voice: VoiceEntry) {
  const seconds = voice.card.duration_s;
  return voice.card.kind !== "preset" && voice.size > 0 && voice.audio === "wav"
    && seconds != null && seconds >= 3 && seconds <= 10;
}

export function useMatCam(enabled: boolean) {
  const [state, setState] = useState<{ ready: boolean; error?: string }>();
  useEffect(() => {
    if (!enabled) return;
    let request = 0;
    const read = () => {
      const current = ++request;
      setState(undefined);
      Promise.all([getCoded<SetupStatus>("/setup/status"), getCoded<SetupCatalogue>("/setup/catalogue")])
        .then(([status, catalog]) => {
          if (current !== request) return;
          const rows = packagesFor(status, catalog.digest)?.get(MAT_CAM);
          setState({ ready: catalog.status !== "error" && !!rows?.some(row => row.variant === "campplus"
            && !row.reason && row.selectedReleaseId === row.releaseId && row.installedReleaseId === row.releaseId) });
        }, error => {
          if (current === request) setState({ ready: false, error: String(error) });
        });
    };
    read();
    const stop = subscribeEngines(read);
    return () => { request++; stop(); };
  }, [enabled]);
  return enabled ? state : undefined;
}

function load(): Promise<EngineCaps[]> {
  if (loading) return loading;
  const started = generation;
  const promise = speechApi.engines().then(
    (r) => {
      if (started === generation) cache = r.engines;
      if (loading === promise) loading = null;
      return r.engines;
    },
    (e: unknown) => {
      if (loading === promise) loading = null;
      throw e;
    },
  );
  loading = promise;
  return promise;
}

/** A picker that is already open follows the list: a download in Models can make an engine available. */
export function subscribeEngines(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/** Forget the answer and tell the open pickers to read it again — when a setup download settles or an engine is removed. */
export function refreshEngines(): void {
  cache = null;
  loading = null;
  generation += 1;
  for (const listener of listeners) listener();
}

/** The engines' manifests (languages, parameters, own voices, why one is unavailable): the last answer at once, read
 * again whenever a picker opens and whenever a download in Models changes what is installed. */
export function useEngines(): EngineCaps[] | null {
  const [engines, setEngines] = useState<EngineCaps[] | null>(cache);
  useEffect(() => {
    let mounted = true;
    const read = () => {
      const started = generation;
      if (!cache) setEngines(null);
      load().then((e) => { if (mounted && started === generation) setEngines(e); }, (error: unknown) => {
        if (!mounted || started !== generation) return;
        cache = null;
        setEngines(null);
        console.error("/engines", error);
      });
    };
    read();
    const stop = subscribeEngines(read);
    return () => { mounted = false; stop(); };
  }, []);
  return engines;
}

/** A voice as people read it: the engine's name for one of its own voices (`engine` is an engine id, or a take's
 * engine tag such as `qwen3-tts:Q4_K_M`), else the library voice's pretty name. */
export function voiceName(voice: string, engines: EngineCaps[] | null, engine?: string): string {
  const id = engine?.split(":")[0];
  return engines?.find((e) => e.id === id)?.presets.find((p) => p.id === voice)?.name ?? libraryVoiceName(voice);
}

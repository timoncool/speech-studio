import { useEffect, useState } from "react";
import { speechApi, type EngineCaps } from "./speech";
import { libraryVoiceName } from "./voices";

/** Engines that voice through a provider's servers: languages and voices are the chosen model's. */
export const CLOUD_ENGINES: readonly string[] = ["openrouter", "google", "fal", "runware"];

let cache: EngineCaps[] | null = null;
let loading: Promise<EngineCaps[]> | null = null;
const listeners = new Set<() => void>();

function load(): Promise<EngineCaps[]> {
  loading ??= speechApi.engines().then(
    (r) => { cache = r.engines; loading = null; return r.engines; },
    (e: unknown) => { loading = null; throw e; },
  );
  return loading;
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
  for (const listener of listeners) listener();
}

/** The engines' manifests (languages, parameters, own voices, why one is unavailable): the last answer at once, read
 * again whenever a picker opens and whenever a download in Models changes what is installed. */
export function useEngines(): EngineCaps[] | null {
  const [engines, setEngines] = useState<EngineCaps[] | null>(cache);
  useEffect(() => {
    let mounted = true;
    const read = () => {
      load().then((e) => { if (mounted) setEngines(e); }, () => undefined);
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

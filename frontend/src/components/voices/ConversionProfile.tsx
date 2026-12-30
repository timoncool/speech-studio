import { useEffect, useLayoutEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import Hint from "../Hint";
import ProfileSlot from "../ProfileSlot";
import { resolveProfile, type ModelRoute, type ProfileBinding } from "../../lib/modelRoutes";
import { api, type ConversionRequest, type EngineRoute, type SeedVCRequest, type VoiceEntry } from "../../lib/api";
import { errorText, useVoices, voiceLabel } from "../../lib/voices";
import { openSettings } from "../../lib/settingsNav";

type Props = {
  source: VoiceEntry; field: string; secondary: string; busy: boolean;
  onClose: () => void;
  change: (request: ConversionRequest | null) => void;
};

type SeedIdentity = Omit<SeedVCRequest, "options">;
type Method = EngineRoute & { binding?: ProfileBinding; seedIdentity?: SeedIdentity; meanIdentity?: SeedIdentity };
type Draft = { seed?: number; steps: string; intelligibility: string; similarity: string };
const defaults: Draft = { seed: 0, steps: "30", intelligibility: "0.7", similarity: "0.7" };
const drafts = new Map<string, Draft>();

function methodKey(method: Method) {
  return JSON.stringify([method.route_id, method.generation, method.seedIdentity, method.meanIdentity]);
}

function seedContract(route: ModelRoute) {
  const params: Record<string, { type: string; minimum?: number; maximum?: number; enum?: unknown[] }> =
    route.profile_params.request;
  return route.engine === "audio.cpp" && route.family === "seed_vc" && route.model === "seed_vc_mlx_q8_0"
    && !route.pendingTargetId && (!route.targets || route.targets.every(target =>
      (target.targetId !== route.requestedTargetId && target.targetId !== route.plannedTargetId) || target.state === "ready"))
    && params.route?.type === "string" && Array.isArray(params.route.enum)
    && params.route.enum.length === 1 && params.route.enum[0] === "v2_vc"
    && params.seed?.type === "integer" && params.seed.minimum === 0 && params.seed.maximum === Number.MAX_SAFE_INTEGER
    && params.seed.enum === undefined && params.num_inference_steps?.type === "integer"
    && params.num_inference_steps.minimum === 1 && params.num_inference_steps.maximum === 4294967295
    && params.num_inference_steps.enum === undefined && params.intelligibility_guidance_scale?.type === "number"
    && params.similarity_guidance_scale?.type === "number";
}

function methods(rows: EngineRoute[]): Method[] {
  const result: Method[] = [];
  for (const row of rows) {
    if (row.profile_stage !== "vc" || !row.profile_slug || typeof row.generation !== "string"
      || !row.generation.trim() || !row.route_id) continue;
    const route = row as ModelRoute;
    if (route.packages === undefined && route.task === undefined && route.mode === undefined
      && route.release_id === undefined) {
      if (row.profile_slug === "seed_vc" || row.profile_slug === "meanvc2") continue;
      // A transfer summary carries the server's verified stage, not a package selection.
      if (row.running === true && row.usable === true && row.selectable === true && !row.selection_reason
        && !row.packageReason && !route.reason && !route.identity_reason
        && rows.filter(other => other.route_id === row.route_id).length === 1
        && rows.filter(other => other.profile_slug === row.profile_slug && other.profile_stage === "vc").length === 1) {
        result.push({ ...row, binding: undefined });
      }
      continue;
    }
    if (route.task !== "vc" || route.mode !== "offline" || !Array.isArray(route.packages)
      || !/^r1-[a-f0-9]{64}$/.test(route.route_id) || route.restartRequired
      || route.packages.some(pkg => !pkg) || route.packages.filter(pkg => pkg.selected).length !== 1) continue;
    const pkg = route.packages.find(pkg => pkg.selected);
    if (!pkg || pkg.busy || pkg.restartRequired || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
      || (pkg.revision ?? null) !== (route.revision ?? null)) continue;
    const binding = resolveProfile(rows as ModelRoute[], route, pkg, "vc");
    if (!binding) continue;
    if (row.profile_slug === "meanvc2") {
      const seed = route.profile_params.request.seed;
      if (route.engine !== "audio.cpp" || route.family !== "meanvc2" || route.pendingTargetId
        || route.targets?.some(target => (target.targetId === route.requestedTargetId
          || target.targetId === route.plannedTargetId) && target.state !== "ready")
        || !["f32", "q4_k"].includes(pkg.variant) || pkg.unitId !== route.model
        || route.model !== `meanvc2_120ms_40ms_${pkg.variant}`
        || seed?.type !== "integer" || seed.minimum !== 0 || seed.maximum !== Number.MAX_SAFE_INTEGER
        || seed.enum !== undefined) continue;
      result.push({ ...row, meanIdentity: {
        release_id: binding.release_id, targetId: route.requestedTargetId ?? null,
        plannedTargetId: route.plannedTargetId ?? null, revision: route.revision ?? null,
      }, binding: { ...binding, rules: { session: {}, request: { seed } } } });
    } else if (row.profile_slug === "seed_vc") {
      if (pkg.unitId !== route.model || pkg.variant !== "q8_0" || !seedContract(route)) continue;
      result.push({ ...row, seedIdentity: {
        release_id: binding.release_id, targetId: route.requestedTargetId ?? null,
        plannedTargetId: route.plannedTargetId ?? null, revision: route.revision ?? null,
      }, binding: { ...binding, rules: { session: {}, request: { seed: route.profile_params.request.seed } } } });
    } else result.push({ ...row, binding });
  }
  return result;
}

function permitted(voice: VoiceEntry, voices: VoiceEntry[]) {
  const allowed = (entry: VoiceEntry) => entry.card.kind !== "preset"
    && ["own", "permitted", "public"].includes(entry.card.consent);
  return !!voice.revision && !!voice.audio_revision && allowed(voice)
    && (!voice.card.variant_of || voices.some(parent => parent.name === voice.card.variant_of && allowed(parent)));
}

export default function ConversionProfile({ source, field, secondary, busy, change, onClose }: Props) {
  const { t } = useTranslation();
  const { listing, error } = useVoices();
  const [routes, setRoutes] = useState<Method[]>();
  const [failure, setFailure] = useState("");
  const [target, setTarget] = useState<VoiceEntry>();
  const [method, setMethod] = useState<Method>();
  const [draft, setDraft] = useState(defaults);
  function draftKey(method: Method, voice?: VoiceEntry) {
    return JSON.stringify([methodKey(method), source.revision, voice?.revision]);
  }
  function edit(method: Method, patch: Partial<Draft>) {
    const next = { ...draft, ...patch };
    drafts.set(draftKey(method, target), next);
    setDraft(next);
  }
  const [start, setStart] = useState("0");
  const [end, setEnd] = useState("");
  useEffect(() => {
    let active = true;
    api.capabilities().then(({ engine_capabilities: caps }) => {
      if (!active) return;
      if (caps?.schema !== 1 || !Array.isArray(caps.routes) || caps.routes.some(row => !row) || caps.reason) {
        setRoutes([]);
        setFailure(t("conversion.unavailable"));
        return;
      }
      const verified = methods(caps.routes);
      setFailure(!verified.length && caps.routes.some(row => row.task === "vc" || row.profile_stage === "vc")
        ? t("conversion.unavailable") : "");
      setRoutes(verified);
    }).catch(problem => {
      if (active) {
        setRoutes([]);
        setFailure(errorText(problem));
      }
    });
    return () => { active = false; };
  }, [t]);
  const targets = listing?.voices.filter(voice => voice.name.toLowerCase() !== source.name.toLowerCase()
    && permitted(voice, listing.voices) && voice.audio_revision !== source.audio_revision);
  const selected = targets?.find(voice => target && voice.name === target.name && voice.revision === target.revision
    && voice.audio_revision === target.audio_revision);
  const route = routes?.find(row => method && row.route_id === method.route_id && row.generation === method.generation
    && row.binding?.release_id === method.binding?.release_id && methodKey(row) === methodKey(method));
  const current = listing?.voices.find(voice => voice.name === source.name);
  const allowed = !!listing && !!current && permitted(current, listing.voices)
    && current.revision === source.revision && current.audio_revision === source.audio_revision;
  const valid = start !== "" && Number.isSafeInteger(+start) && +start >= 0 &&
    (end === "" ? +start === 0 : Number.isSafeInteger(+end) && +end > +start);
  useLayoutEffect(() => {
    let seed_vc: SeedVCRequest | undefined;
    let meanvc2: ConversionRequest["meanvc2"];
    if (route?.meanIdentity) {
      if (draft.seed === undefined || !Number.isSafeInteger(draft.seed) || draft.seed < 0) {
        change(null);
        return;
      }
      meanvc2 = { ...route.meanIdentity, seed: draft.seed };
    }
    if (route?.seedIdentity) {
      if (draft.seed === undefined || !Number.isSafeInteger(draft.seed) || draft.seed < 0
        || !Number.isInteger(+draft.steps) || +draft.steps < 1 || +draft.steps > 4294967295
        || !draft.intelligibility || !draft.similarity || !Number.isFinite(+draft.intelligibility)
        || !Number.isFinite(+draft.similarity)) {
        change(null);
        return;
      }
      seed_vc = { ...route.seedIdentity, options: { route: "v2_vc", seed: draft.seed,
        num_inference_steps: +draft.steps, intelligibility_guidance_scale: +draft.intelligibility,
        similarity_guidance_scale: +draft.similarity } };
    }
    change(!error && !failure && valid && allowed && source.revision && selected?.revision && route?.generation ? {
      ...(seed_vc && { seed_vc }),
      ...(meanvc2 && { meanvc2 }),
      mode: "conversion", source: source.name, source_revision: source.revision,
      target: selected.name, target_revision: selected.revision, method: route.route_id, generation: route.generation,
      ...(end === "" ? {} : { span: { start: +start, end: +end } }),
    } : null);
  }, [change, error, failure, valid, allowed, source.name, source.revision, selected, route, start, end, draft]);

  return <fieldset disabled={busy} className="min-w-0 space-y-3 text-[13px] break-words">
    <legend>{voiceLabel(source)} <Hint text={t("conversion.hint")} /></legend>
    <p className="text-[var(--color-muted)]">{t("conversion.hint")}</p>
    {(failure || error) && <p role="alert">{failure || error}</p>}
    {(failure || routes?.length === 0) && <>
      {!failure && <p role="status" className="text-[var(--color-warn)]">{t("conversion.missing")}</p>}
      <button type="button" className={secondary} onClick={() => { onClose(); openSettings("models"); }}>
        {t("prefs.sections.models")}
      </button>
    </>}
    {listing && (!allowed || !targets?.length) && <p role="status">{t("conversion.consent")}</p>}
    {allowed && !!routes?.length && !!targets?.length && <>
      <label className="block">{t("conversion.target")}
        <select className={field} value={selected?.name ?? ""}
          onChange={e => {
            const next = targets.find(voice => voice.name === e.target.value);
            setTarget(next);
            if (route?.meanIdentity) setDraft(drafts.get(draftKey(route, next)) ?? { ...defaults, seed: 42 });
            if (route?.seedIdentity && target) setDraft(drafts.get(draftKey(route, next)) ?? defaults);
          }}>
          <option value="" disabled>{t("conversion.target")}</option>
          {targets.map(v => <option key={v.name} value={v.name}>{voiceLabel(v)}</option>)}
        </select>
      </label>
      <label className="block">{t("conversion.method")}
        <select className={field} value={route?.route_id ?? ""}
          onChange={e => {
            const next = routes.find(row => row.route_id === e.target.value);
            setMethod(next);
            if (next?.meanIdentity) setDraft(drafts.get(draftKey(next, target)) ?? { ...defaults, seed: 42 });
            else setDraft(next?.seedIdentity ? drafts.get(draftKey(next, target)) ?? defaults : defaults);
          }}>
          <option value="" disabled>{t("conversion.method")}</option>
          {routes.map(row => <option key={row.route_id} value={row.route_id}>{row.model} · {row.planned_backend}</option>)}
        </select>
      </label>
      {route?.binding && <ProfileSlot key={route.route_id} binding={route.binding}
        values={{ route_id: route.route_id, session: {}, request: (route.seedIdentity || route.meanIdentity) && draft.seed !== undefined
          ? { seed: draft.seed } : {} }} allowed={!!(route.seedIdentity || route.meanIdentity) && !busy}
        onChange={({ request }) => edit(route, { seed: typeof request.seed === "number" ? request.seed : undefined })} />}
      {route?.seedIdentity && (["steps", "intelligibility", "similarity"] as const).map(key =>
        <label key={key} className="block">{t(`seedVC.${key}`)}
          <input className={field} required type="number" value={draft[key]}
            {...(key === "steps" ? { min: 1, max: 4294967295, step: 1 } : { step: "any" })}
            onChange={e => edit(route, { [key]: e.target.value })} />
        </label>)}
      <div className="grid grid-cols-2 gap-2">
        <label>{t("clipCompare.start")}<input className={field} type="number" min={0} value={start}
          onChange={e => setStart(e.target.value)} /></label>
        <label>{t("clipCompare.end")}<input className={field} type="number" min={1} value={end}
          onChange={e => setEnd(e.target.value)} /></label>
      </div>
    </>}
  </fieldset>;
}

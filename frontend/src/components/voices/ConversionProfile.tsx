import { useEffect, useLayoutEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import Hint from "../Hint";
import ProfileSlot from "../ProfileSlot";
import { resolveProfile, type ModelRoute, type ProfileBinding } from "../../lib/modelRoutes";
import { api, type ConversionRequest, type EngineRoute, type VoiceEntry } from "../../lib/api";
import { errorText, useVoices, voiceLabel } from "../../lib/voices";
import { openSettings } from "../../lib/settingsNav";

type Props = {
  source: VoiceEntry; field: string; secondary: string; busy: boolean;
  onClose: () => void;
  change: (request: ConversionRequest | null) => void;
};

type Method = EngineRoute & { binding?: ProfileBinding };

function methods(rows: EngineRoute[]): Method[] {
  const result: Method[] = [];
  for (const row of rows) {
    if (row.profile_stage !== "vc" || !row.profile_slug || typeof row.generation !== "string"
      || !row.generation.trim() || !row.route_id) continue;
    const route = row as ModelRoute;
    if (route.packages === undefined && route.task === undefined && route.mode === undefined
      && route.release_id === undefined) {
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
    if (binding) result.push({ ...row, binding });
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
    && row.binding?.release_id === method.binding?.release_id);
  const current = listing?.voices.find(voice => voice.name === source.name);
  const allowed = !!listing && !!current && permitted(current, listing.voices)
    && current.revision === source.revision && current.audio_revision === source.audio_revision;
  const valid = start !== "" && Number.isSafeInteger(+start) && +start >= 0 &&
    (end === "" ? +start === 0 : Number.isSafeInteger(+end) && +end > +start);
  useLayoutEffect(() => {
    change(!error && !failure && valid && allowed && source.revision && selected?.revision && route?.generation ? {
      mode: "conversion", source: source.name, source_revision: source.revision,
      target: selected.name, target_revision: selected.revision, method: route.route_id, generation: route.generation,
      ...(end === "" ? {} : { span: { start: +start, end: +end } }),
    } : null);
  }, [change, error, failure, valid, allowed, source.name, source.revision, selected, route, start, end]);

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
          onChange={e => setTarget(targets.find(voice => voice.name === e.target.value))}>
          <option value="" disabled>{t("conversion.target")}</option>
          {targets.map(v => <option key={v.name} value={v.name}>{voiceLabel(v)}</option>)}
        </select>
      </label>
      <label className="block">{t("conversion.method")}
        <select className={field} value={route?.route_id ?? ""}
          onChange={e => setMethod(routes.find(row => row.route_id === e.target.value))}>
          <option value="" disabled>{t("conversion.method")}</option>
          {routes.map(row => <option key={row.route_id} value={row.route_id}>{row.model} · {row.planned_backend}</option>)}
        </select>
      </label>
      {route?.binding && <ProfileSlot key={route.route_id} binding={route.binding}
        values={{ route_id: route.route_id, session: {}, request: {} }} allowed={false}
        onChange={() => { throw new Error("unsupported_parameter"); }} />}
      <div className="grid grid-cols-2 gap-2">
        <label>{t("clipCompare.start")}<input className={field} type="number" min={0} value={start}
          onChange={e => setStart(e.target.value)} /></label>
        <label>{t("clipCompare.end")}<input className={field} type="number" min={1} value={end}
          onChange={e => setEnd(e.target.value)} /></label>
      </div>
    </>}
  </fieldset>;
}

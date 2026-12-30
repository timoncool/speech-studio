import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import Hint from "../Hint";
import { api, type ConversionRequest, type EngineRoute, type VoiceEntry } from "../../lib/api";
import { errorText, useVoices, voiceLabel } from "../../lib/voices";
import { openSettings } from "../../lib/settingsNav";

type Props = {
  source: VoiceEntry; field: string; secondary: string; busy: boolean;
  onClose: () => void;
  change: (request: ConversionRequest | null) => void;
};

export default function ConversionProfile({ source, field, secondary, busy, change, onClose }: Props) {
  const { t } = useTranslation();
  const { listing, error } = useVoices();
  const [routes, setRoutes] = useState<EngineRoute[]>();
  const [failure, setFailure] = useState("");
  const [target, setTarget] = useState("");
  const [method, setMethod] = useState("");
  const [start, setStart] = useState("0");
  const [end, setEnd] = useState("");
  useEffect(() => {
    let active = true;
    api.capabilities().then(({ engine_capabilities: caps }) => {
      if (!active) return;
      if (caps?.schema !== 1 || !Array.isArray(caps.routes) || caps.reason) {
        setFailure(t("conversion.unavailable"));
        return;
      }
      const verified = caps.routes.filter(row => row.profile_stage === "vc" && row.profile_slug &&
        row.running && row.usable && row.selectable && row.generation);
      if (!verified.length && caps.routes.some(row => row.task === "vc")) setFailure(t("conversion.unavailable"));
      setRoutes(verified);
    }, problem => { if (active) setFailure(errorText(problem)); });
    return () => { active = false; };
  }, [t]);
  const targets = listing?.voices.filter(voice => voice.name !== source.name && voice.card.kind !== "preset"
    && voice.card.consent && voice.revision && voice.audio_revision !== source.audio_revision);
  const selected = targets?.find(voice => voice.name === target);
  const route = routes?.find(row => row.route_id === method);
  const current = listing?.voices.find(voice => voice.name === source.name);
  const allowed = !!current?.card.consent && current.revision === source.revision;
  const valid = start !== "" && Number.isSafeInteger(+start) && +start >= 0 &&
    (end === "" ? +start === 0 : Number.isSafeInteger(+end) && +end > +start);
  useEffect(() => {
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
        <select className={field} value={target} onChange={e => setTarget(e.target.value)}>
          <option value="" disabled>{t("conversion.target")}</option>
          {targets.map(v => <option key={v.name} value={v.name}>{voiceLabel(v)}</option>)}
        </select>
      </label>
      <label className="block">{t("conversion.method")}
        <select className={field} value={method} onChange={e => setMethod(e.target.value)}>
          <option value="" disabled>{t("conversion.method")}</option>
          {routes.map(row => <option key={row.route_id} value={row.route_id}>{row.model} · {row.planned_backend}</option>)}
        </select>
      </label>
      <div className="grid grid-cols-2 gap-2">
        <label>{t("clipCompare.start")}<input className={field} type="number" min={0} value={start}
          onChange={e => setStart(e.target.value)} /></label>
        <label>{t("clipCompare.end")}<input className={field} type="number" min={1} value={end}
          onChange={e => setEnd(e.target.value)} /></label>
      </div>
    </>}
  </fieldset>;
}

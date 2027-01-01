import { useState } from "react";
import { useTranslation } from "react-i18next";
import { validRule, validValue, type ProfileModule, type ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

const field = "block w-full min-w-0 rounded-md bg-surface-2 text-text border border-border px-2 py-1.5 focus:border-accent";
const future = "gigaam_asr.future_context_ms";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "delta_giga_asr", stages: ["asr", "live"] },
  Renderer: function Renderer({ stage, model, selectedReleaseId, release_id, allowed, session, request, rules, onChange }: ProfileProps) {
    const { t, i18n } = useTranslation();
    const [partialNumber, setPartialNumber] = useState<string>();
    const base = model?.replace(/-live$/, "");
    const v4 = base === "gigaam-v4";
    const multilingual = base === "gigaam-multilingual";
    const live = stage === "live";
    if (!release_id || release_id !== selectedReleaseId || !allowed || (!live && stage !== "asr") || (!v4 && !multilingual)
      || !rules?.session || !rules.request || !session || !request) {
      return <p role="status" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    const context = rules.session[future];
    const chunk = rules.request.audio_chunk_mode;
    const key = live ? "endpoint_silence_ms" : "audio_chunk_duration_sec";
    const limit = rules.request[key];
    const requestKeys: string[] = live ? [key] : [key, "audio_chunk_mode", "return_timestamps"];
    const invalid = (["session", "request"] as const).some(scope => {
      const fields = scope === "session" ? session : request;
      return Object.entries(rules[scope]).some(([name, rule]) =>
        !(scope === "session" ? live && name === future : requestKeys.includes(name)) || !validRule(rule))
        || Object.entries(fields).some(([name, value]) => {
          const rule = rules[scope][name as keyof typeof fields];
          return !rule || !validValue(rule, value);
        });
    });
    if (invalid || (live && (context?.type !== "integer" || !context.enum
      || context.enum.some(ms => ![160, 320, 640].includes(ms))))
      || (chunk && (chunk.type !== "string" || chunk.text))
      || (limit && (live
        ? limit.type !== "integer" || limit.enum || limit.minimum !== 0 || limit.maximum !== 10000
        : limit.type !== "number" || limit.enum))
      || (rules.request.return_timestamps && rules.request.return_timestamps.type !== "boolean")) {
      return <p role="status" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    const vad = live ? !!limit : chunk?.type === "string" && chunk.enum.includes("vad");
    return <fieldset className="grid min-w-0 grid-cols-1 gap-2 text-xs text-muted wrap-anywhere">
      <legend className="max-w-full text-text">{v4 ? t("gigaProfile.v4") : t("gigaProfile.multilingual")}</legend>
      {live && context?.type === "integer" && context.enum && <label>
        {t("gigaProfile.context")} <Hint text={t("gigaProfile.delay")} />
        <select className={field} value={String(session[future] ?? (context.enum.includes(320) ? 320 : ""))}
          onChange={e => onChange("session", future, e.target.value === "" ? undefined : Number(e.target.value))}>
          <option value="">{t("gigaProfile.reset")}</option>
          {context.enum.map(ms => <option key={ms} value={ms}>{ms.toLocaleString(i18n.language)}</option>)}
        </select>
      </label>}
      {!live && chunk?.type === "string" && <label>
        {t("gigaProfile.chunk")} <Hint text={t("gigaProfile.explain")} />
        <select className={field} value={String(request.audio_chunk_mode ?? (chunk.enum.includes("auto") ? "auto" : ""))}
          onChange={e => onChange("request", "audio_chunk_mode", e.target.value || undefined)}>
          <option value="">{t("gigaProfile.reset")}</option>
          {chunk.enum.map(mode => <option key={mode} value={mode}>
            {mode === "auto" ? t("gigaProfile.auto") : t("gigaProfile.vad")}
          </option>)}
        </select>
      </label>}
      {!vad && (live || chunk) && <p role="status" className="text-warn">{t("gigaProfile.unavailable")}</p>}
      {(limit?.type === "number" || limit?.type === "integer") && <label>
        {live ? t("gigaProfile.silence") : t("gigaProfile.duration")}
        {" "}<Hint text={live ? t("gigaProfile.endpointHint") : t("gigaProfile.durationHint")} />
        <input className={field} type="number" min={limit.minimum} max={limit.maximum} step={live ? 1 : "any"}
          placeholder={t("gigaProfile.reset")} value={partialNumber ?? String(request[key] ?? "")}
          onBlur={() => setPartialNumber(undefined)}
          onChange={e => {
            if (!e.target.validity.valid) {
              setPartialNumber(e.target.value);
              return;
            }
            setPartialNumber(undefined);
            onChange("request", key, e.target.value === "" ? undefined : e.target.valueAsNumber);
          }} />
      </label>}
      {!live && rules.request.return_timestamps && <label>
        <input type="checkbox" checked={request.return_timestamps === true}
          onChange={e => onChange("request", "return_timestamps", e.target.checked || undefined)} /> {t("modelSettings.timestamps")}
        {" "}<Hint text={t("gigaProfile.timestampsHint")} />
      </label>}
    </fieldset>;
  },
};

import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

const field = "block w-full min-w-0 rounded-md bg-surface-2 text-text border border-border px-2 py-1.5 focus:border-accent";
const future = "gigaam_asr.future_context_ms";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "delta_giga_asr", stages: ["asr", "live"] },
  Renderer: function Renderer({ stage, session, request, rules, onChange }: ProfileProps) {
    const { t, i18n } = useTranslation();
    const live = stage === "live";
    const context = rules.session[future];
    const chunk = rules.request.audio_chunk_mode;
    const key = live ? "endpoint_silence_ms" : "audio_chunk_duration_sec";
    const limit = rules.request[key];
    const vad = live ? !!limit : chunk?.type === "string" && chunk.enum.includes("vad");
    return <div className="grid min-w-0 gap-2 text-xs text-muted">
      {live && context?.type === "integer" && context.enum && <label>
        {t("modelSettings.context")} <Hint text={t("gigaProfile.delay")} />
        <select className={field} value={String(session[future] ?? 320)}
          onChange={e => onChange("session", future, Number(e.target.value))}>
          {context.enum.map(ms => <option key={ms} value={ms}>{ms.toLocaleString(i18n.language)}</option>)}
        </select>
      </label>}
      {!live && chunk?.type === "string" && <label>
        {t("gigaProfile.chunk")} <Hint text={t("gigaProfile.explain")} />
        <select className={field} value={String(request.audio_chunk_mode ?? "auto")}
          onChange={e => onChange("request", "audio_chunk_mode", e.target.value)}>
          {chunk.enum.map(mode => <option key={mode} value={mode}>
            {mode === "auto" ? t("gigaProfile.auto") : t("gigaProfile.vad")}
          </option>)}
        </select>
      </label>}
      {!vad && <p role="status" className="text-warn">{t("gigaProfile.unavailable")}</p>}
      {(limit?.type === "number" || limit?.type === "integer") && <label>
        {live ? t("gigaProfile.silence") : t("gigaProfile.duration")}
        <input className={field} type="number" min={limit.minimum} max={limit.maximum} step={live ? 1 : "any"}
          placeholder={(live ? 0 : 25).toLocaleString(i18n.language)} value={String(request[key] ?? "")}
          onChange={e => onChange("request", key, e.target.value === "" ? undefined : e.target.valueAsNumber)} />
      </label>}
      {!live && rules.request.return_timestamps && <label>
        <input type="checkbox" checked={request.return_timestamps === true}
          onChange={e => onChange("request", "return_timestamps", e.target.checked)} /> {t("modelSettings.timestamps")}
      </label>}
    </div>;
  },
};

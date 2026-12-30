import { useTranslation } from "react-i18next";
import { parameters, type ProfileModule, type ProfileProps } from "../../lib/modelRoutes";

const field = "w-full min-w-0 rounded-md border border-border bg-surface px-2 py-1 focus-visible:outline-accent";
const modes = ["default", "tag_aware", "japanese", "endline"] as const;

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "neutts", stages: ["tts"] },
  Renderer: function Renderer({ stage, release_id, allowed, rules, session, request, onChange }: ProfileProps) {
    const { t, i18n } = useTranslation();
    const languages = new Intl.DisplayNames(i18n.language, { type: "language" });
    const voices = rules.request.voice_id;
    const langs = rules.request.language;
    if (stage !== "tts" || release_id || voices?.type !== "string" || langs?.type !== "string") {
      return <p role="status" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div className="grid min-w-0 gap-2 text-xs wrap-anywhere">
      <p role="status" className="text-warn">{t("neuTts.missing")}</p>
      <label>{t("neuTts.voice")}
        <select className={field} disabled={!allowed} value={String(request.voice_id ?? "")}
          onChange={e => onChange("request", "voice_id", e.target.value || undefined)}>
          <option value="">{t("neuTts.clone")}</option>
          {voices.enum.map(id => <option key={id} value={id}>{id}</option>)}
        </select>
      </label>
      <label>{t("neuTts.language")}
        <select className={field} disabled={!allowed} value={String(request.language ?? "")}
          onChange={e => onChange("request", "language", e.target.value || undefined)}>
          <option value="">{t("neuTts.inherit")}</option>
          {langs.enum.map(id => <option key={id} value={id}>{languages.of(id)}</option>)}
        </select>
      </label>
      <label>{t("neuTts.mode")}
        <select className={field} disabled={!allowed} value={String(request.text_chunk_mode ?? "default")}
          onChange={e => onChange("request", "text_chunk_mode", e.target.value)}>
          {modes.map(mode => <option key={mode} value={mode}>{t(`neuTts.${mode}`)}</option>)}
        </select>
      </label>
      {(["voice_cache_slots", "seed", "text_chunk_size"] as const).map(key => {
        const scope = key === "voice_cache_slots" ? "session" : "request";
        const rule = rules[scope][key];
        if (rule?.type !== "integer") return null;
        const value = (scope === "session" ? session : request)[key];
        const hint = key === "voice_cache_slots" ? 4 : key === "text_chunk_size" ? 240 : undefined;
        return <label key={key}>{t(key === "voice_cache_slots" ? "neuTts.cache" : parameters[key])}
          <input className={field} disabled={!allowed} type="number" step={1} min={rule.minimum} max={rule.maximum}
            placeholder={hint?.toLocaleString(i18n.language)} defaultValue={String(value ?? "")}
            key={String(value ?? "")} onBlur={event => {
              const input = event.currentTarget;
              if (!input.validity.valid) { input.reportValidity(); return; }
              const next = input.value ? input.valueAsNumber : undefined;
              if (next !== value && !onChange(scope, key, next)) input.value = String(value ?? "");
            }} />
        </label>;
      })}
    </div>;
  },
};

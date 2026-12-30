import { useTranslation } from "react-i18next";
import { parameters, validValue, type ProfileModule, type ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

const field = "min-w-0 w-full rounded-md border border-border bg-surface-2 px-2 py-1 text-text focus-visible:outline-accent";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "zonos_small", stages: ["asr", "tts"] },
  Renderer: function Renderer({ stage, rules, request, session, allowed, onChange }: ProfileProps) {
    const { t, i18n } = useTranslation();
    const speech = stage === "tts";
    const bytes = new Intl.NumberFormat(i18n.language).format;
    const helpers = 510290176 + 436806688 + 2199903264;
    if ((!speech && stage !== "asr") || (request.pauses && request.speaker_labels)
      || (request.language !== undefined && request.language !== "auto")) {
      return <p role="status" className="text-warn">{t("modelSpeech.unsupported")}</p>;
    }
    return <div className="grid min-w-0 gap-2 wrap-anywhere text-xs text-muted">
      <p>{t("zonosSmall.sizes", { q4: bytes(35588743744 + helpers), q8: bytes(65158586944 + helpers) })}
        <Hint text={t("zonosSmall.resources")} /></p>
      <p>{t(speech ? "zonosSmall.language" : "zonosSmall.offline")}</p>
      {(["session", "request"] as const).map(scope =>
        (Object.keys(rules[scope]) as (keyof typeof parameters)[]).map(key => {
          const rule = rules[scope][key];
          if (!rule || rule.type === "array" || key === "language") return null;
          const value = (scope === "session" ? session : request)[key];
          const conflict = key === "pauses" && request.speaker_labels === true
            || key === "speaker_labels" && request.pauses === true;
          return <label key={key} className="grid min-w-0 gap-1">
            {t(parameters[key])}
            {rule.type === "boolean"
              ? <input type="checkbox" name={key} className="accent-accent" checked={value === true} disabled={!allowed || conflict}
                  onChange={e => onChange(scope, key, e.currentTarget.checked)} />
              : <input className={field} disabled={!allowed} value={String(value ?? "")}
                  type={rule.type === "string" ? "text" : "number"}
                  min={rule.type === "string" ? undefined : rule.minimum}
                  max={rule.type === "string" ? undefined : rule.maximum}
                  step={rule.type === "integer" ? 1 : rule.type === "number" ? "any" : undefined}
                  onChange={e => {
                    const input = e.currentTarget;
                    if (input.validity.badInput) return;
                    if (!input.value) return void onChange(scope, key, undefined);
                    const next = rule.type === "string" ? input.value : input.valueAsNumber;
                    if (key === "target_language" && !/^[\p{L}][\p{L} -]*$/u.test(input.value)) return;
                    if (validValue(rule, next)) onChange(scope, key, next);
                  }} />}
          </label>;
        }))}
    </div>;
  },
};

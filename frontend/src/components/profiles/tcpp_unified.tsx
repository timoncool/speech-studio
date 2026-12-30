import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

const revision = "b4e9896606dea32ab54d35ad8751e54864fb1af2";
const presets = [
  ["70-1-1", 160], ["70-1-2", 240], ["70-1-3", 320],
  ["70-2-5", 560], ["70-7-7", 1120], ["70-13-13", 2080],
] as const;

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tcpp_unified", stages: ["asr", "live"] },
  Renderer: function Renderer({ stage, release_id, session, request, rules, allowed, onChange }: ProfileProps) {
    const { t, i18n } = useTranslation();
    const unavailable = <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    if (release_id !== revision || Object.keys(request).length) return unavailable;
    const language = <p className="text-xs text-muted">{t("unified.language")}</p>;
    if (stage === "asr") return Object.keys(session).length ? unavailable : language;
    const keys = Object.keys(rules.session) as (keyof typeof session)[];
    const key = keys.find(name => String(name) === "parakeet.lookahead_ms");
    if (stage !== "live" || !key || keys.length !== 1 || Object.keys(session).some(k => k !== key)) return unavailable;
    const rule = rules.session[key];
    const value = session[key] === undefined ? presets[5][1] : session[key];
    if (rule?.type !== "integer" || rule.enum?.length !== presets.length
      || !presets.every(([, ms]) => rule.enum?.includes(ms))
      || !presets.some(([, ms]) => ms === value)) return unavailable;
    const format = new Intl.NumberFormat(i18n.language, { style: "unit", unit: "millisecond" });
    return <div className="min-w-0 space-y-1 text-xs text-muted">
      <label className="block min-w-0">
        {t("unified.lookahead")}
        <select className="block w-full min-w-0 rounded-md border border-border bg-surface-2 px-2 py-1.5 text-text focus:border-accent"
          aria-label={t("unified.lookahead")} disabled={!allowed} value={Number(value)}
          onChange={event => {
            const selected = presets.find(([, ms]) => String(ms) === event.currentTarget.value);
            if (allowed && selected) onChange("session", key, selected[1]);
          }}>
          {presets.map(([name, ms]) => <option key={name} value={ms}>
            {t("unified.preset", { name, time: format.format(ms) })}
          </option>)}
        </select>
      </label>
      <p>{t("unified.delay")} <Hint text={t("unified.context")} /></p>
      {language}
    </div>;
  },
};

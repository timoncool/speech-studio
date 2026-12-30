import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

const revision = "b4e9896606dea32ab54d35ad8751e54864fb1af2";
const standard = 2080;
const presets = [160, 240, 320, 560, 1120, standard] as const;

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tcpp_unified", stages: ["asr", "live"] },
  Renderer: function Renderer({ stage, release_id, session, request, rules, allowed, onChange }: ProfileProps) {
    const { t, i18n } = useTranslation();
    const id = useId();
    const [rejected, setRejected] = useState(false);
    const unavailable = <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    if (release_id !== revision || [session, request, rules?.session, rules?.request].some(fields =>
      !fields || typeof fields !== "object" || Array.isArray(fields))
      || Object.keys(request).length || Object.keys(rules.request).length) return unavailable;
    const language = <p className="text-xs text-muted">{t("unified.language")}</p>;
    if (stage === "asr") {
      if (Object.keys(session).length || Object.keys(rules.session).length) return unavailable;
      return <div className="min-w-0 space-y-1 wrap-anywhere text-xs text-muted">
        {language}
        <p>{t("unified.file", { seconds: (120).toLocaleString(i18n.language) })}</p>
      </div>;
    }
    const keys = Object.keys(rules.session) as (keyof typeof session)[];
    const key = keys.find(name => String(name) === "parakeet.lookahead_ms");
    if (stage !== "live" || !key || keys.length !== 1 || Object.keys(session).some(k => k !== key)) return unavailable;
    const rule = rules.session[key];
    const saved = session[key];
    const value = saved === undefined ? standard : saved;
    if (rule?.type !== "integer" || !Array.isArray(rule.enum) || rule.enum.length !== presets.length
      || !presets.every(ms => rule.enum?.includes(ms))
      || typeof value !== "number" || !presets.some(ms => ms === value)) return unavailable;
    const format = new Intl.NumberFormat(i18n.language, { style: "unit", unit: "millisecond" });
    return <div className="min-w-0 space-y-1 wrap-anywhere text-xs text-muted">
      <label htmlFor={id}>{t("unified.lookahead")}</label>{" "}
      <Hint text={t("unified.context")} />
      <select id={id} className="block w-full min-w-0 rounded-md border border-border bg-surface-2 px-2 py-1.5 text-text focus:border-accent"
        aria-label={t("unified.lookahead")} aria-describedby={id + "-info"} disabled={!allowed} value={value}
        onChange={event => {
          const selected = presets.find(ms => String(ms) === event.currentTarget.value);
          if (allowed && selected !== undefined) setRejected(!onChange("session", key, selected));
        }}>
        {presets.map(ms => <option key={ms} value={ms}>{format.format(ms)}</option>)}
      </select>
      <div id={id + "-info"}>
        <p>{t("unified.standard", { time: format.format(standard) })}</p>
        <p>{t("unified.delay")}</p>
      </div>
      <button type="button" disabled={!allowed || saved === undefined}
        className="max-w-full whitespace-normal text-accent disabled:text-muted focus-visible:outline-accent"
        onClick={() => {
          if (allowed && saved !== undefined) setRejected(!onChange("session", key, undefined));
        }}>{t("unified.reset")}</button>
      {rejected && <p role="alert" className="text-warn">{t("unified.rejected")}</p>}
      {language}
    </div>;
  },
};

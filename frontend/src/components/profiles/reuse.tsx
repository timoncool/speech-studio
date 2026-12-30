import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "reuse", stages: ["live"] },
  Renderer: function Renderer({ stage, session, request, onChange, allowed }: ProfileProps) {
    const { t, i18n } = useTranslation();
    const format = new Intl.NumberFormat(i18n.language);
    const layer = session.exit_layer ?? 8;
    const frames = session.lookahead_frames ?? 0;
    if (stage !== "live" || Object.keys(request).length
      || Object.keys(session).some(key => key !== "exit_layer" && key !== "lookahead_frames")
      || typeof layer !== "number" || !Number.isInteger(layer) || layer < 3 || layer > 12
      || typeof frames !== "number" || !Number.isInteger(frames) || frames < 0 || frames > 2) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    const field = "w-full min-w-0 rounded border border-border bg-surface-2 px-2 py-1 text-text focus-visible:outline-accent";
    return <>
      <div className="flex items-center gap-1 text-muted">
        {t("modelReuse.session")}<Hint text={t("modelReuse.hint")} />
      </div>
      <label className="block">{t("modelReuse.layer")}
        <select className={field} disabled={!allowed} value={layer}
          onChange={event => onChange("session", "exit_layer", Number(event.currentTarget.value))}>
          {Array.from({ length: 10 }, (_, i) => i + 3).map(n =>
            <option key={n} value={n}>{format.format(n)}</option>)}
        </select>
      </label>
      <label className="block">{t("modelReuse.frames")}
        <select className={field} disabled={!allowed} value={frames}
          onChange={event => onChange("session", "lookahead_frames", Number(event.currentTarget.value))}>
          {[0, 1, 2].map(n => <option key={n} value={n}>
            {t("modelReuse.delay", { n: format.format(n), ms: format.format(n * 20) })}
          </option>)}
        </select>
      </label>
    </>;
  },
};

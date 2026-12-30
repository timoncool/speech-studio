import { createContext, useContext } from "react";
import { useTranslation } from "react-i18next";
import type { RvcRequest } from "../../lib/api";
import type { ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

type VoiceId = RvcRequest["options"]["voice_id"];
type RvcDraft = { voice_id: VoiceId | ""; semitone_shift: string; unvoiced_protection: string; retrieval_blend: string };

// eslint-disable-next-line react-refresh/only-export-components -- ProfileSlot requires both exports.
export const identity = { slug: "rvc", stages: ["vc"] } as const;

const Controls = createContext<{
  field: string; voices: VoiceId[]; draft: RvcDraft; edit: (patch: Partial<RvcDraft>) => void;
} | null>(null);

export function Renderer({ stage, allowed }: ProfileProps) {
  const { t } = useTranslation();
  const controls = useContext(Controls);
  if (!controls || stage !== "vc") return <p role="status" className="text-muted">{t("rvc.hint")}</p>;
  const { field, draft, voices, edit } = controls;
  return <>
    <p className="text-muted">{t("rvc.hint")} <Hint text={t("rvc.compare")} /></p>
    <label className="block">{t("rvc.voice")}
      <select className={field} disabled={!allowed} value={draft.voice_id} required onChange={event => {
        const voice = voices.find(id => id === event.target.value);
        if (voice) edit({ voice_id: voice });
      }}>
        <option disabled value="">{t("rvc.voice")}</option>
        {voices.map(id => <option key={id} value={id}>
          {t(id === "chocola" || id === "fraise" ? "rvc.v1" : "rvc.v2", { id })}
        </option>)}
      </select>
    </label>
    {(["semitone_shift", "unvoiced_protection", "retrieval_blend"] as const).map(key =>
      <label key={key} className="block">{t(`rvc.${key}`)}
        <input className={field} disabled={!allowed} type="number" required value={draft[key]}
          {...(key === "semitone_shift" ? { min: -24, max: 24, step: 1 } : { min: 0, max: 1, step: "any" })}
          onChange={event => edit({ [key]: event.target.value })} />
      </label>)}
  </>;
}

Renderer.Controls = Controls;

import { useTranslation } from "react-i18next";
import type { ProfileModule } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "fluid", stages: ["asr", "live"] },
  Renderer: function Fluid({ unavailableModel, stage, allowed, release_id }) {
    const { t } = useTranslation();
    const clean = unavailableModel === "fluid_speech_pro_clean_q8_0";
    if (allowed || release_id || (!clean && unavailableModel !== "fluid_speech_pro_q8_0")
      || (stage !== "asr" && stage !== "live")) {
      return <p role="status" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div role="status" className="space-y-1 rounded-md border border-border bg-surface p-2">
      <p className="font-semibold">{clean ? t("modelFluid.clean") : t("modelFluid.verbatim")}</p>
      <p className="text-warn">{t("modelFluid.unverified")}</p>
      <p className="text-muted">{stage === "live" ? t("modelFluid.live") : t("modelFluid.offline")}</p>
    </div>;
  },
};

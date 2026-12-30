import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "crisper", stages: ["asr"] },
  Renderer: function Renderer({ stage }: ProfileProps) {
    const { t } = useTranslation();
    return <p role="status" className="min-w-0 wrap-anywhere text-xs text-warn">
      {stage === "asr" ? t("modelCrisper.missingRelease") : t("speech.engineUnavailable")}
    </p>;
  },
};

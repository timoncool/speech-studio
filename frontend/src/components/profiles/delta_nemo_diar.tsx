import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "delta_nemo_diar", stages: ["asr"] },
  Renderer: function Renderer({ stage, release_id }: ProfileProps) {
    const { t } = useTranslation();
    if (stage !== "asr" || release_id !== "647d39feaa0e91dca5ce355a95403837b76dff56") {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <p role="status" className="text-warn wrap-anywhere">{t("nemoDiar.missingContract")}</p>;
  },
};

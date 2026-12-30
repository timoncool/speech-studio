import type { ProfileModule } from "../../lib/modelRoutes";
import NemoDiarControls from "../NemoDiarControls";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "delta_nemo_diar", stages: ["asr"] },
  Renderer: NemoDiarControls,
};

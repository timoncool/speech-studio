import type modelTcppTurn from "./model_tcpp_turn.json";

declare module "../additions" {
  interface LocaleAdditions {
    model_tcpp_turn: typeof modelTcppTurn.en;
  }
}

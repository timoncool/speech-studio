import type recordedEdit from "./recordedEdit.json";
declare module "../additions" {
  interface LocaleAdditions {
    recordedEdit: typeof recordedEdit.en;
  }
}

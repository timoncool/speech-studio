import type projectExportGuard from "./projectExportGuard.json";

declare module "../additions" {
  interface LocaleAdditions {
    projectExportGuard: typeof projectExportGuard.en;
  }
}

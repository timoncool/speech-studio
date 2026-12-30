import type { SetupStatus } from "./api";

export interface AudioSetupResult {
  status: SetupStatus;
  notice: string;
}

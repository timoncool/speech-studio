import type { historicalTake } from "./managedTake";

export type HistorySource = NonNullable<ReturnType<typeof historicalTake>>;
export type Preview = Awaited<ReturnType<HistorySource["preview"]>>;
export type Phase = "idle" | "loading" | "playing" | "planning" | "review" | "checking" | "confirmed" | "accepting" | "failed";

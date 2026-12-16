import { postCoded } from "./api";

export const HIGGS_QUANTS = ["q8_0", "q6_k", "q4_k_m"] as const;
export type HiggsQuant = typeof HIGGS_QUANTS[number];
export const HIGGS_MODES = ["delta_f32", "rankwise_f32", "rounded_bf16_delta"] as const;
export type HiggsMergeMode = typeof HIGGS_MODES[number];
export type HiggsMergeRequest = {
  quant: HiggsQuant;
  adapter: string;
  name: string;
  scale: number;
  mode: HiggsMergeMode;
};
export type HiggsMergeResult = { path: string; tensors: number };

export function validHiggsName(name: string): boolean {
  return /^[A-Za-z0-9_-]{1,80}$/.test(name) && !/^(con|prn|aux|nul|com[1-9]|lpt[1-9])$/i.test(name);
}

export function absoluteAdapterPath(path: string): boolean {
  return /^(?:[A-Za-z]:[\\/]|\/(?!\/))/.test(path.trim());
}

export function validHiggsScale(value: string): boolean {
  return value.trim() !== "" && Number.isFinite(Number(value)) && Math.abs(Number(value)) <= 2;
}

export const higgsMerge = {
  start: (body: HiggsMergeRequest) => postCoded<{ job_id: string }>("/engine/higgs/merge", body),
  pickFile: () => postCoded<{ file: string | null }>("/pick-file", {}),
};

import { trainingModel, voxRunner } from "./componentUpdates";

export const engineIds = ["higgs-engine", "audiocpp-cuda13", "audiocpp-cuda12", "audiocpp-vulkan", "audiocpp-cpu", "qwen3-tts-engine", "qwen3-tts-vulkan", "qwen3-tts-cuda", "bsroformer-engine", "bsroformer-engine-cpu", "bsroformer-engine-vulkan", "bsroformer-engine-cuda12", "llama"];
export const runtimeIds = ["onnxruntime", "onnxruntime-gpu", "cudnn", "ffmpeg", "cuda-runtime", "cuda12-runtime", "vcruntime"];

export function sectionFor(id: string) {
  if (engineIds.includes(id) || runtimeIds.includes(id) || ["ytdlp", voxRunner, trainingModel].includes(id)) return "engines";
  if (/^(tinyasr|parakeet|asr-|crisperwhisper|silero-vad|langid)/.test(id)) return "asr";
  if (/^(ruaccent|ipa-)/.test(id)) return "text";
  if (/^(roformer|dpdfnet)/.test(id)) return "sep";
  if (id === "sortformer") return "diar";
  if (id.startsWith("gemma")) return "mt";
  return "tts";
}

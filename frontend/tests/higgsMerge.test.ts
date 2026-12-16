import { describe, expect, it, vi } from "vitest";
import { postCoded } from "../src/lib/api";
import { absoluteAdapterPath, higgsMerge, validHiggsName, validHiggsScale, HIGGS_MODES, HIGGS_QUANTS } from "../src/lib/higgsMerge";

vi.mock("../src/lib/api", () => ({ postCoded: vi.fn() }));

it("submits only the merge parameters and leaves model selection to the user", async () => {
  const request = {
    quant: "q6_k", adapter: "D:/voices/a.gguf", name: "Narrator",
    scale: -0.5, mode: "rankwise_f32",
  } as const;
  const post = vi.mocked(postCoded);
  post.mockResolvedValueOnce({ file: null }).mockResolvedValueOnce({ job_id: "123456789abc" });
  expect(await higgsMerge.pickFile()).toEqual({ file: null });
  expect(await higgsMerge.start(request)).toEqual({ job_id: "123456789abc" });
  expect(post.mock.calls).toEqual([["/pick-file", {}], ["/engine/higgs/merge", request]]);
});

describe("Higgs merge inputs", () => {
  it("accepts portable model names and rejects device names and paths", () => {
    for (const name of ["Demo", "voice_1-2", "a".repeat(80)]) expect(validHiggsName(name)).toBe(true);
    for (const name of ["", "a".repeat(81), "CON", "nul", "Com9", "lpt1", "../voice", "голос", "a.b"]) {
      expect(validHiggsName(name)).toBe(false);
    }
  });
  it("requires absolute adapter paths", () => {
    for (const path of ["C:\\adapters\\voice.gguf", "D:/voice/adapter.safetensors", "/models/voice"]) {
      expect(absoluteAdapterPath(path)).toBe(true);
    }
    for (const path of ["", "adapter.safetensors", "./voice", "C:voice"]) expect(absoluteAdapterPath(path)).toBe(false);
  });
  it("bounds finite strength and lists only supported formats", () => {
    for (const value of ["-2", "0", "1.25", "2"]) expect(validHiggsScale(value)).toBe(true);
    for (const value of ["", "NaN", "Infinity", "-2.01", "2.01"]) expect(validHiggsScale(value)).toBe(false);
    expect(HIGGS_QUANTS).toEqual(["q8_0", "q6_k", "q4_k_m"]);
    expect(HIGGS_MODES).toEqual(["delta_f32", "rankwise_f32", "rounded_bf16_delta"]);
  });
});

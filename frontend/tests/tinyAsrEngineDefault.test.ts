import { expect, it } from "vitest";
import { defaultAsrEngine } from "../src/components/listening/engines";
import type { Capabilities } from "../src/lib/api";

const caps = (selection: Capabilities["selection"], asr_engines = ["parakeet", "tinyasr"]) => ({
  selection, asr_engines,
} as Capabilities);

it("defaults only a clean supported profile to TinyASR", () => {
  expect(defaultAsrEngine(caps({}))).toBe("tinyasr");
  expect(defaultAsrEngine(caps({}, ["parakeet"]))).toBe("parakeet");
});

it("keeps explicit, cloud and legacy ASR choices ahead of the TinyASR default", () => {
  expect(defaultAsrEngine(caps({ asr_engine: "parakeet" }))).toBe("parakeet");
  expect(defaultAsrEngine(caps({ asr_engine: "whisper", or_asr_on: "1" }))).toBe("openrouter");
  expect(defaultAsrEngine(caps({ asr: "gigaam" }))).toBe("gigaam");
  expect(defaultAsrEngine(caps({ asr: "ultra-int8" }))).toBe("parakeet");
  expect(defaultAsrEngine(caps({ asr: "int8", asr_engine: "tinyasr" }))).toBe("tinyasr");
});

it("does not let an English TinyASR package preference remove Russian engine support", () => {
  const capability = caps({ tinyasr_pack: "tinyasr-en-es-it-pt" }, ["tinyasr"]);
  expect(defaultAsrEngine(capability)).toBe("tinyasr");
  expect(capability.asr_engines).toContain("tinyasr");
});

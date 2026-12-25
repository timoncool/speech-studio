import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import DirectorCompare from "../src/components/speech/DirectorCompare";
import { directorApi } from "../src/lib/directorReview";
import { followJob } from "../src/lib/followJob";
import i18n from "../src/lib/i18n";
import type { Block } from "../src/lib/speech";

vi.mock("../src/lib/engines", () => ({ useEngines: () => [] }));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));

it("matches the preceding take, opens a blind comparison at the lead-in and leaves approval to the listener", async () => {
  const host = document.createElement("div");
  const root = createRoot(host);
  const button = (key: string) => [...host.querySelectorAll("button")].find(b => b.textContent === i18n.t(key))!;
  const block = { id: "b", speaker: "Reader", text: "Second line", active: 1, takes: [{ n: 1 }] } as Block;
  const candidate = vi.spyOn(directorApi, "candidate").mockResolvedValue({ job_id: "generate" });
  const compare = vi.spyOn(directorApi, "compare").mockResolvedValue({ job_id: "listen" });
  const accept = vi.spyOn(directorApi, "accept");
  vi.mocked(followJob).mockResolvedValueOnce({ candidate_take: 2 }).mockResolvedValueOnce({
    candidate_take: 2, duration_delta: 0, identical_audio: true, can_accept: false,
    sides: [1, 2].map(take => ({ take, reference: take === 1, playback_duration: 6, anchor: 2, audio_url: "/test.wav" })),
  });
  try {
    await act(async () => root.render(createElement(DirectorCompare, {
      block, pid: "book", previous: { block: "a", take: 4, text: "First line" }, engine: "drama3",
      language: "en", voices: [], flush: async () => {}, onClose: vi.fn(), onAccepted: vi.fn(), onRefresh: vi.fn(),
    })));
    await act(async () => button("directorReview.matchPrevious").click());
    expect(candidate).toHaveBeenCalledWith("book", "b", true, undefined, undefined, { block: "a", take: 4 });
    expect(compare).toHaveBeenCalledWith("book", "b", 2, "neighbors", undefined);
    expect(host.textContent).toContain(i18n.t("directorReview.identicalAudio"));
    expect(host.querySelector("input")?.value).toBe("-2");
    expect(button("directorReview.acceptCandidate")).toBeUndefined();
    await act(async () => button("directorReview.reveal").click());
    expect(button("directorReview.acceptCandidate").disabled).toBe(true);
    expect(accept).not.toHaveBeenCalled();
  } finally {
    await act(async () => root.unmount());
    vi.restoreAllMocks();
  }
});

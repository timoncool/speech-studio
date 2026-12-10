import { afterEach, describe, expect, it, vi } from "vitest";
import { getCoded, getCodedPeek, projectRev } from "../src/lib/api";

const answer = (rev: number) => new Response("{}", { headers: { "x-project-rev": String(rev) } });

afterEach(() => vi.restoreAllMocks());

describe("the revision a project read leaves the window at", () => {
  it("remembers the revision of a copy the window takes", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(answer(3));
    await getCoded("/projects/taken");
    expect(projectRev("taken")).toBe(3);
  });

  it("leaves the remembered revision alone for a read only looked at", async () => {
    // A peek decides playback from the server's copy without making it the window's: adopting its revision would let the
    // next save overwrite a take a job wrote meanwhile instead of merging it.
    vi.spyOn(globalThis, "fetch").mockResolvedValue(answer(9));
    await getCodedPeek("/projects/looked");
    expect(projectRev("looked")).toBeUndefined();
  });

  it("does not send the peek marker to the server", async () => {
    const sent: (string | null)[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (_input, init) => {
      sent.push(new Headers(init?.headers).get("x-speech-peek"));
      return answer(1);
    });
    await getCodedPeek("/projects/looked");
    expect(sent).toEqual([null]);
  });
});

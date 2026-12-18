import { afterEach, describe, expect, it, vi } from "vitest";
import { getCoded, getCodedPeek, projectRev, resetProjectRevisions } from "../src/lib/api";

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

  it("accepts a lower revision after the service revision sequence is reset", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(answer(8)).mockResolvedValueOnce(answer(1));
    await getCoded("/projects/restored");
    expect(projectRev("restored")).toBe(8);
    resetProjectRevisions();
    expect(projectRev("restored")).toBeUndefined();
    await getCoded("/projects/restored");
    expect(projectRev("restored")).toBe(1);
  });

  it("does not let a delayed response replace a newer revision", async () => {
    let resolveOld!: (response: Response) => void;
    const oldResponse = new Promise<Response>((resolve) => { resolveOld = resolve; });
    vi.spyOn(globalThis, "fetch").mockReturnValueOnce(oldResponse).mockResolvedValueOnce(answer(1));
    const oldRead = getCoded("/projects/racing");
    const restartedRead = getCoded("/projects/racing");
    await restartedRead;
    expect(projectRev("racing")).toBe(1);
    resolveOld(answer(9));
    await oldRead;
    expect(projectRev("racing")).toBe(1);
  });

  it("ignores malformed and unsafe revision headers", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response("{}", { headers: { "x-project-rev": "NaN" } }));
    await getCoded("/projects/malformed");
    expect(projectRev("malformed")).toBeUndefined();
    vi.restoreAllMocks();
    vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response("{}", { headers: { "x-project-rev": "9007199254740992" } }));
    await getCoded("/projects/unsafe");
    expect(projectRev("unsafe")).toBeUndefined();
  });
});

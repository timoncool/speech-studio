import { describe, expect, it } from "vitest";
import { rebaseProject } from "../src/lib/projectMerge";
import type { Block, SpeechProject, Take } from "../src/lib/speech";

const take = (n: number): Take => ({
  n, file: `take-${n}.flac`, duration: 2, seed: n, temperature: 1, key: `k${n}`, created: 0, source: "synth",
  synth_secs: 1, retried: [], qc: null, cost: null, estimate: null, text: "one", direction: "", fit_stretch: 1,
  fit_lead: 0, fit_over: false,
});

const block = (id: string, text: string, takes: Take[] = []): Block => ({
  id, speaker: "Анна", voice: null, text, direction: "", pause_ms: null, hidden: false, takes, active: takes.length ? 1 : null,
  pinned: null, error: null, note: "", marker: "", start: null, end: null,
});

function project(blocks: Block[], extra: Partial<SpeechProject> = {}): SpeechProject {
  return {
    kind: "speech", version: 1, name: "Книга", created: 0, settings: { lang: "ru", engine: "higgs", temperature: 1 } as never,
    cast: {}, chapters: [{ id: "c", title: "", blocks }], dictionary: [], ...extra,
  } as SpeechProject;
}

describe("the window's edits on top of a project a job saved meanwhile", () => {
  it("keeps the job's new take while the window's text change wins", () => {
    const base = project([block("a", "one", [take(1)])]);
    const local = project([block("a", "two", [take(1)])]);
    const server = project([block("a", "one", [take(1), take(2)])], { status: { a: { state: "ready", key: "k2" } } });
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[0].blocks[0].text).toBe("two");
    expect(merged.chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
    expect(merged.status?.a.state).toBe("ready");
  });

  it("lets a take the window chose win over the job's set", () => {
    const base = project([block("a", "one", [take(1)])]);
    const local = project([block("a", "one", [take(9)])]);
    const server = project([block("a", "one", [take(1), take(2)])]);
    expect(rebaseProject(base, local, server).chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([9]);
  });

  it("keeps a block the agent added and drops one the window deleted", () => {
    const base = project([block("a", "one"), block("b", "two")]);
    const local = project([block("a", "one (edited)")]);
    const server = project([block("a", "one"), block("b", "two"), block("c", "three")]);
    const merged = rebaseProject(base, local, server);
    expect(merged.chapters[0].blocks.map((b) => b.id)).toEqual(["a", "c"]);
    expect(merged.chapters[0].blocks[0].text).toBe("one (edited)");
  });

  it("takes the settings and the dictionary from whoever changed them", () => {
    const base = project([block("a", "one")], { settings: { lang: "ru", engine: "higgs", temperature: 1, pause_same_ms: 300 } as never });
    const local = project([block("a", "one")], {
      settings: { lang: "ru", engine: "higgs", temperature: 0.7, pause_same_ms: 300 } as never,
      dictionary: [{ id: "d1", enabled: true, kind: "word", find: "кот", say: "кот", case_sensitive: false, whole_word: true, lang: "", voice: "", engine: "", note: "", source: "" }],
    });
    const server = project([block("a", "one")], {
      settings: { lang: "ru", engine: "higgs", temperature: 1, pause_same_ms: 500 } as never,
    });
    const merged = rebaseProject(base, local, server);
    expect((merged.settings as unknown as { temperature: number }).temperature).toBe(0.7);
    expect((merged.settings as unknown as { pause_same_ms: number }).pause_same_ms).toBe(500);
    expect(merged.dictionary).toHaveLength(1);
  });

  it("leaves a project it did not change exactly as the server has it", () => {
    const base = project([block("a", "one")]);
    const server = project([block("a", "one", [take(1)])], { name: "renamed", status: { a: { state: "ready", key: "k1" } } });
    const merged = rebaseProject(base, base, server);
    expect(merged.name).toBe("renamed");
    expect(merged.chapters[0].blocks[0].takes).toHaveLength(1);
    expect(merged.status?.a.state).toBe("ready");
  });
});

/**
 * The save/merge/recovery scenarios of #69: the window's edits and a job's saves on one project, every save, merge,
 * recovery read and failed write driven by the test through the fake studio and fake timers. No sleeps.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../src/lib/i18n";
import type { ListenProject } from "../src/lib/listen";
import type { DictEntry, SpeechProject } from "../src/lib/speech";
import { block, chapter, line, listenProject, speechProject, take, word } from "./support/factories";
import { FakeStudio } from "./support/fakeStudio";
import { act_, mountListen, mountSpeech, settle } from "./support/mount";

const studio = new FakeStudio();
const speech = (project: Record<string, unknown>): SpeechProject => project as unknown as SpeechProject;
const listening = (project: Record<string, unknown>): ListenProject => project as unknown as ListenProject;
let mounted: { unmount: () => Promise<void> } | null = null;
let seq = 0;
const nextPid = () => `p${++seq}`;

const saved = <T = SpeechProject>(pid: string): T => studio.project<T>(pid);

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("fetch", studio.fetch);
});

afterEach(async () => {
  if (mounted) await mounted.unmount();
  mounted = null;
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** Mounts the speech hook on a project the studio holds. */
async function open(pid: string, project: object) {
  studio.install(pid, project);
  const editor = await mountSpeech(pid);
  mounted = editor;
  return editor;
}

/** Starts the save the debounce is to make, without waiting for it. */
type Flushable = { get: () => { flush: () => Promise<void> } };
async function startFlush(editor: Flushable): Promise<{ wait: Promise<void> }> {
  let flushing!: Promise<void>;
  await act_(async () => { flushing = editor.get().flush(); });
  await settle();
  return { wait: flushing };
}

/** An exchange the save waits on, answered inside act so the state it causes is applied. */
async function answer(flushing: Promise<void>, work: () => void): Promise<void> {
  await act_(async () => { work(); await flushing; });
  await settle();
}

/** Answers an exchange whose request is followed by another one the save will wait on; does not wait for the save. */
async function release(work: () => void): Promise<void> {
  await act_(async () => { work(); });
  await settle();
}

const blockWithTakes = (id: string, text: string, takes = [take(1)], over: Record<string, unknown> = {}) =>
  block(id, { text, takes, active: takes.length ? takes[takes.length - 1].n : null, ...over });

describe("#69 the window's edits and a job's save of the same project", () => {
  it("an autosave due while the job saves merges onto the job's take instead of overwriting it", async () => {
    const pid = nextPid();
    const base = speechProject({
      chapters: [chapter("c1", [blockWithTakes("a", "one")])],
      status: { a: { state: "ready", key: "key1" } },
    });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "two"; });
    // The job of this window voices the block while the window's typing waits for its debounce: the studio counts the
    // job's save as another author's, so the window's PUT on the revision it knew before must not be accepted.
    studio.jobSave(pid, (project) => {
      const p = speech(project);
      const b = p.chapters[0].blocks[0];
      b.takes = [take(1), take(2)];
      b.active = 2;
      p.status = { a: { state: "ready", key: "key2" } };
    });
    await settle(500);
    expect(studio.requests.filter((r) => r.method === "PUT").map((r) => r.base)).toEqual([0, 1]);
    expect(saved(pid).chapters[0].blocks[0].text).toBe("two");
    expect(saved(pid).chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
    expect(saved(pid).chapters[0].blocks[0].active).toBe(2);
    expect(studio.rev(pid)).toBe(2);
    expect(editor.get().error).toBeNull();
    expect(editor.get().saving).toBe(false);
    expect(editor.get().project!.chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
  });

  it("a save queued behind a held save still writes the typing and the job's take together", async () => {
    const pid = nextPid();
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "two"; });
    studio.hold({ method: "PUT" });
    const first = await startFlush(editor);
    const held = studio.next({ method: "PUT" });
    // The job saves the take while the window's PUT waits, and the reader types a third word.
    studio.jobSave(pid, (project) => {
      const p = speech(project);
      const b = p.chapters[0].blocks[0];
      b.takes = [take(1), take(2)];
      b.active = 2;
      p.status = { a: { state: "ready", key: "key2" } };
    });
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "three"; });
    // The held PUT was made on revision 0 while the studio is at revision 1: it is refused and the save merges.
    await answer(first.wait, () => held.respond());
    await settle(500);
    expect(saved(pid).chapters[0].blocks[0].text).toBe("three");
    expect(saved(pid).chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
    expect(editor.get().project!.chapters[0].blocks[0].text).toBe("three");
    expect(editor.get().error).toBeNull();
  });

  it("a failed save says why, keeps the working copy and does not move the revision", async () => {
    const pid = nextPid();
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "two"; });
    studio.hold({ method: "PUT" });
    const first = await startFlush(editor);
    await answer(first.wait, () => studio.next({ method: "PUT" }).failNetwork());
    expect(editor.get().error).toBe("Failed to fetch");
    expect(editor.get().project!.chapters[0].blocks[0].text).toBe("two");
    expect(studio.rev(pid)).toBe(0);
    // The next save goes out again on the same revision the window knew: the failed one changed nothing.
    await act_(async () => { await editor.get().flush(); });
    await settle();
    expect(editor.get().error).toBeNull();
    expect(saved(pid).chapters[0].blocks[0].text).toBe("two");
    expect(studio.rev(pid)).toBe(1);
  });

  it("a recovery read that fails surfaces the merge failure and the next save reads and merges again", async () => {
    const pid = nextPid();
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "two"; });
    studio.jobSave(pid, (project) => {
      const p = speech(project);
      const b = p.chapters[0].blocks[0];
      b.takes = [take(1), take(2)];
      b.active = 2;
      p.status = { a: { state: "ready", key: "key2" } };
    });
    studio.hold({ method: "GET" });
    const { wait: flushing } = await startFlush(editor);
    // The plain PUT meets the job's revision and asks for the answer; the read of it fails at the network.
    await answer(flushing, () => studio.next({ method: "GET" }).failNetwork());
    expect(editor.get().error).toBe(`${i18n.t("speech.changedElsewhere")}: Failed to fetch`);
    expect(editor.get().project!.chapters[0].blocks[0].text).toBe("two");
    // The working copy kept its text; the take the job saved is not known yet, but the next save reads and merges it.
    await act_(async () => { await editor.get().flush(); });
    await settle();
    expect(editor.get().error).toBeNull();
    expect(saved(pid).chapters[0].blocks[0].text).toBe("two");
    expect(saved(pid).chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
    expect(editor.get().project!.chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
  });

  it("a recovery answer lost after the studio committed it does not let the next save overwrite the merge", async () => {
    const pid = nextPid();
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "two"; });
    studio.jobSave(pid, (project) => {
      const p = speech(project);
      const b = p.chapters[0].blocks[0];
      b.takes = [take(1), take(2)];
      b.active = 2;
      p.status = { a: { state: "ready", key: "key2" } };
    });
    studio.hold({ method: "PUT" });
    studio.hold({ method: "PUT" });
    const { wait: flushing } = await startFlush(editor);
    // The first PUT meets the job's revision and is refused; the merge's own PUT reaches the studio and the answer is
    // lost: the studio holds the merged copy but the window saw a network failure.
    await release(() => studio.next({ method: "PUT" }).respond());
    await answer(flushing, () => studio.next({ method: "PUT" }).commitThenFail());
    expect(editor.get().error).toBe(`${i18n.t("speech.changedElsewhere")}: Failed to fetch`);
    expect(saved(pid).chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
    const revAfterLostAnswer = studio.rev(pid);
    // The next save must read and merge, not PUT the kept copy: the base moved to the answer the merge wrote.
    await act_(async () => { await editor.get().flush(); });
    await settle();
    expect(editor.get().error).toBeNull();
    expect(saved(pid).chapters[0].blocks[0].text).toBe("two");
    expect(saved(pid).chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
    expect(studio.rev(pid)).toBe(revAfterLostAnswer + 1);
    // The read that opens the second attempt is separate from the PUT it writes.
    expect(studio.requests.slice(-2).map((r) => r.method)).toEqual(["GET", "PUT"]);
  });

  it("an unsaved recovery is not replaced by a job's change notice; the notice asks for the retry that merges", async () => {
    const pid = nextPid();
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "two"; });
    studio.jobSave(pid, (project) => {
      const p = speech(project);
      const b = p.chapters[0].blocks[0];
      b.takes = [take(1), take(2)];
      b.active = 2;
      p.status = { a: { state: "ready", key: "key2" } };
    });
    studio.hold({ method: "PUT" });
    studio.hold({ method: "PUT" });
    const { wait: flushing } = await startFlush(editor);
    // The first PUT meets the job's revision and is refused; the merge's own PUT loses its answer on the way, so the
    // window keeps its unsaved text and the recovery flag.
    await release(() => studio.next({ method: "PUT" }).respond());
    await answer(flushing, () => studio.next({ method: "PUT" }).failNetwork());
    expect(editor.get().error).not.toBeNull();
    const getsBefore = studio.requests.filter((r) => r.method === "GET").length;
    // The job saves its next take: the notice must not read over the unsaved copy.
    studio.jobSave(pid, (project) => {
      const p = speech(project);
      const b = p.chapters[0].blocks[0];
      b.takes = [take(1), take(2), take(3)];
      b.active = 3;
      p.status = { a: { state: "ready", key: "key3" } };
    });
    await settle();
    expect(studio.requests.filter((r) => r.method === "GET").length).toBe(getsBefore);
    // The retry the notice scheduled reads the server and merges onto its takes.
    await settle(500);
    expect(editor.get().error).toBeNull();
    expect(saved(pid).chapters[0].blocks[0].text).toBe("two");
    expect(saved(pid).chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2, 3]);
  });

  it("a change by another author drops the history before the read that follows", async () => {
    const pid = nextPid();
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "two"; });
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "three"; });
    expect(editor.get().canUndo).toBe(true);
    // Another window voices the block: its notice makes every history snapshot predate the take.
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      const b = p.chapters[0].blocks[0];
      b.takes = [take(1), take(2)];
      b.active = 2;
      p.status = { a: { state: "ready", key: "key2" } };
    });
    await settle();
    expect(editor.get().canUndo).toBe(false);
    expect(editor.get().canRedo).toBe(false);
    await settle(500);
    expect(saved(pid).chapters[0].blocks[0].text).toBe("three");
    expect(saved(pid).chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
    expect(editor.get().canUndo).toBe(false);
  });

  it("undo and redo survive only until another author saves", async () => {
    const pid = nextPid();
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "two"; });
    await act_(async () => { editor.get().undo(); });
    expect(editor.get().canRedo).toBe(true);
    studio.foreignSave(pid, (project) => { speech(project).name = "Renamed by another window"; });
    await settle();
    expect(editor.get().canRedo).toBe(false);
    expect(editor.get().canUndo).toBe(false);
  });
});

describe("#69 approval, pin and take selection after a merge", () => {
  it("a pin the window just added keeps its take and clears the approval the job gave another take", async () => {
    const pid = nextPid();
    const base = speechProject({
      chapters: [chapter("c1", [block("a", { text: "one", takes: [take(1), take(2)], active: 1 })])],
      status: { a: { state: "ready", key: "key1" } },
    });
    const editor = await open(pid, base);
    await editor.edit((p) => { const b = p.chapters[0].blocks[0]; b.pinned = 1; });
    // Another author selects and approves take 2 meanwhile.
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      const b = p.chapters[0].blocks[0];
      b.active = 2;
      b.review = "approved";
      p.status = { a: { state: "ready", key: "key2" } };
    });
    await settle(500);
    const merged = saved(pid).chapters[0].blocks[0];
    expect(merged.pinned).toBe(1);
    expect(merged.active).toBe(1);
    expect(merged.review ?? "").toBe("");
    expect(editor.get().project!.chapters[0].blocks[0].active).toBe(1);
  });

  it("an approval the window gave stays on its take when the job selected another", async () => {
    const pid = nextPid();
    const base = speechProject({
      chapters: [chapter("c1", [block("a", { text: "one", takes: [take(1), take(2)], active: 1 })])],
      status: { a: { state: "ready", key: "key1" } },
    });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].review = "approved"; });
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      const b = p.chapters[0].blocks[0];
      b.active = 2;
      p.status = { a: { state: "ready", key: "key2" } };
    });
    await settle(500);
    const merged = saved(pid).chapters[0].blocks[0];
    expect(merged.active).toBe(1);
    expect(merged.review).toBe("approved");
  });
});

describe("#69 chapters, dictionary and deletions after a server change", () => {
  it("a block another author moved into a new chapter keeps the window's edit there", async () => {
    const pid = nextPid();
    const base = speechProject({
      chapters: [chapter("c1", [blockWithTakes("a", "one")])],
      status: { a: { state: "ready", key: "key1" } },
    });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "edited"; });
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      p.chapters = [{ id: "c1", title: "", blocks: [] }, { id: "c2", title: "", blocks: [p.chapters[0].blocks[0]] }];
    });
    await settle(500);
    const chapters = saved(pid).chapters;
    expect(chapters.map((c) => c.id)).toEqual(["c1", "c2"]);
    expect(chapters[1].blocks.map((b) => b.id)).toEqual(["a"]);
    expect(chapters[1].blocks[0].text).toBe("edited");
    expect(editor.get().project!.chapters.flatMap((c) => c.blocks).filter((b) => b.id === "a")).toHaveLength(1);
  });

  it("the server's order and added chapter survive while the window moved its blocks", async () => {
    const pid = nextPid();
    const base = speechProject({
      chapters: [chapter("c1", [blockWithTakes("a", "one"), blockWithTakes("b", "bee")]), chapter("c2", [blockWithTakes("c", "see")])],
      status: { a: { state: "ready", key: "key1" }, b: { state: "ready", key: "key1" }, c: { state: "ready", key: "key1" } },
    });
    const editor = await open(pid, base);
    // The window edits text only; the server reorders c1 and appends a chapter.
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "edited"; });
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      p.chapters[0].blocks = [p.chapters[0].blocks[1], p.chapters[0].blocks[0]];
      p.chapters.push({ id: "c3", title: "", blocks: [blockWithTakes("d", "dee")] });
    });
    await settle(500);
    const chapters = saved(pid).chapters;
    expect(chapters.map((c) => c.id)).toEqual(["c1", "c2", "c3"]);
    expect(chapters[0].blocks.map((b) => b.id)).toEqual(["b", "a"]);
    expect(chapters[0].blocks[1].text).toBe("edited");
    expect(chapters[2].blocks.map((b) => b.id)).toEqual(["d"]);
  });

  it("a block another author deleted is dropped, unless the window changed it meanwhile", async () => {
    const pid = nextPid();
    const base = speechProject({
      chapters: [chapter("c1", [blockWithTakes("a", "one"), blockWithTakes("b", "bee"), blockWithTakes("c", "see")])],
      status: { a: { state: "ready", key: "key1" }, b: { state: "ready", key: "key1" }, c: { state: "ready", key: "key1" } },
    });
    const editor = await open(pid, base);
    // The window trims b while the other author deletes b and c.
    await editor.edit((p) => { p.chapters[0].blocks[1].takes[0].cut = [0.5, 1.5]; });
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      p.chapters[0].blocks = [p.chapters[0].blocks[0]];
    });
    await settle(500);
    const blocks = saved(pid).chapters[0].blocks;
    expect(blocks.map((b) => b.id)).toEqual(["a", "b"]);
    expect(blocks[1].takes[0].cut).toEqual([0.5, 1.5]);
  });

  it("a chapter the server deleted does not come back empty when its blocks were moved out", async () => {
    const pid = nextPid();
    const base = speechProject({
      chapters: [chapter("c1", [blockWithTakes("a", "one"), blockWithTakes("b", "bee")]), chapter("c2", [blockWithTakes("c", "see")])],
      status: { a: { state: "ready", key: "key1" }, b: { state: "ready", key: "key1" }, c: { state: "ready", key: "key1" } },
    });
    const editor = await open(pid, base);
    // The window edits a's text; the other author deletes c1 and moves its blocks to c2.
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "edited"; });
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      const [a, b] = p.chapters[0].blocks;
      p.chapters = [{ id: "c2", title: "", blocks: [p.chapters[1].blocks[0], a, b] }];
    });
    await settle(500);
    const chapters = saved(pid).chapters;
    // The server's deletion of the chapter wins; the block the window edited follows the move with its edit.
    expect(chapters.map((c) => c.id)).toEqual(["c2"]);
    expect(chapters[0].blocks.map((b) => b.id)).toEqual(["c", "a", "b"]);
    expect(chapters[0].blocks[1].text).toBe("edited");
  });

  it("a block another author moved into a chapter the window deleted is not lost", async () => {
    const pid = nextPid();
    const base = speechProject({
      chapters: [chapter("c1", [blockWithTakes("a", "one")]), chapter("c2", [])],
      status: { a: { state: "ready", key: "key1" } },
    });
    const editor = await open(pid, base);
    // The window deletes the empty chapter; the other author had already moved a into it.
    await editor.edit((p) => { p.chapters = p.chapters.filter((c) => c.id === "c1"); });
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      p.chapters = [{ id: "c1", title: "", blocks: [] }, { id: "c2", title: "", blocks: [p.chapters[0].blocks[0]] }];
    });
    await settle(500);
    const chapters = saved(pid).chapters;
    const blocks = chapters.flatMap((c) => c.blocks);
    expect(blocks.map((b) => b.id)).toEqual(["a"]);
    expect(blocks[0].text).toBe("one");
  });
  it("a block the window deleted stays deleted although the server voiced it meanwhile", async () => {
    const pid = nextPid();
    const base = speechProject({
      chapters: [chapter("c1", [blockWithTakes("a", "one"), blockWithTakes("b", "bee")])],
      status: { a: { state: "ready", key: "key1" }, b: { state: "ready", key: "key1" } },
    });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks = p.chapters[0].blocks.filter((b) => b.id === "a"); });
    studio.foreignSave(pid, (project) => {
      const b = speech(project).chapters[0].blocks[1];
      b.takes = [take(1), take(2)];
      b.active = 2;
    });
    await settle(500);
    expect(saved(pid).chapters[0].blocks.map((b) => b.id)).toEqual(["a"]);
  });

  it("a dictionary reordered elsewhere is adopted, while the window's own order wins when it reordered", async () => {
    const pid = nextPid();
    const rule = (id: string, from: string): DictEntry => ({ id, enabled: true, kind: "word", find: from, say: from.toUpperCase(), case_sensitive: false, whole_word: false, lang: "en", voice: "", engine: "", note: "", source: "" });
    const base = speechProject({
      chapters: [chapter("c1", [blockWithTakes("a", "one")])],
      dictionary: [rule("r1", "one"), rule("r2", "two")],
      status: { a: { state: "ready", key: "key1" } },
    });
    const editor = await open(pid, base);
    // The window only changes the name; the other author reorders the rules and adds one.
    await editor.edit((p) => { p.name = "Renamed"; });
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      p.dictionary = [p.dictionary[1], p.dictionary[0], rule("r3", "three")];
    });
    await settle(500);
    expect(saved(pid).dictionary!.map((e) => e.id)).toEqual(["r2", "r1", "r3"]);
    // The window's own reorder wins, with the server's new rule after its nearest server neighbour.
    const pid2 = nextPid();
    const base2 = speechProject({
      chapters: [chapter("c1", [blockWithTakes("a", "one")])],
      dictionary: [rule("r1", "one"), rule("r2", "two")],
      status: { a: { state: "ready", key: "key1" } },
    });
    const editor2 = await open(pid2, base2);
    try {
      await editor2.edit((p) => {
        p.name = "Renamed";
        p.dictionary = [p.dictionary![1], p.dictionary![0]];
      });
      studio.foreignSave(pid2, (project) => {
        const p = speech(project);
        p.dictionary = [p.dictionary[0], rule("r3", "three"), p.dictionary[1]];
      });
      await settle(500);
      expect(saved(pid2).dictionary!.map((e) => e.id)).toEqual(["r2", "r1", "r3"]);
    } finally {
      await editor2.unmount();
      mounted = null;
    }
  });
});

describe("#69 a Listening conflict", () => {
  it("takes the studio's transcript, keeps no silent local copy and says what happened", async () => {
    const pid = nextPid();
    const base = listenProject({
      lines: [line("l1", "hello", [word("hello", 0, 0.4)])],
    });
    studio.install(pid, base, "listen");
    const editor = await mountListen(pid);
    mounted = editor;
    await editor.edit((p) => { p.lines[0].text = "hello there"; });
    studio.foreignSave(pid, (project) => {
      const p = listening(project);
      p.lines[0].text = "hello again";
      p.lines[0].words = [{ text: "hello", start: 0, end: 0.4, cut: false }, { text: "again", start: 0.4, end: 0.8, cut: false }];
    });
    // A Listening save carries no revision precondition of its own; the studio is the one that can refuse it as conflicted.
    studio.hold({ method: "PUT" });
    const { wait: flushing } = await startFlush(editor);
    await answer(flushing, () => studio.next({ method: "PUT" }).refuse("the recording was changed elsewhere"));
    await settle();
    // The save met the other author's revision and there is no merge for a Listening project: the studio's copy is
    // installed and the failure is shown instead of the local edit being written over it.
    expect(editor.get().project!.lines[0].text).toBe("hello again");
    expect(editor.get().error).toBe(i18n.t("speech.changedElsewhere"));
    expect(studio.project<ListenProject>(pid).lines[0].text).toBe("hello again");
    expect(studio.rev(pid)).toBe(1);
  });
});

describe("#69 settings, voices and tracks after a server change", () => {
  it("one changed QC option does not replace the options another author changed", async () => {
    const pid = nextPid();
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.settings.qc.takes = 3; });
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      p.settings.qc.strictness = "strict";
      p.settings.qc.asr_check = true;
      p.settings.params.temperature = 0.7;
    });
    await settle(500);
    const settings = saved(pid).settings;
    expect(settings.qc.takes).toBe(3);
    expect(settings.qc.strictness).toBe("strict");
    expect(settings.qc.asr_check).toBe(true);
    expect(settings.params.temperature).toBe(0.7);
  });

  it("a voice chosen under the project's engine goes when the merged project voices with another one", async () => {
    const pid = nextPid();
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    // The window switches the project to another engine; another author had cast a voice for the old one.
    await editor.edit((p) => { p.settings.engine = "supertonic"; });
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      p.cast = { Anna: "higgs-voice" };
      p.chapters[0].blocks[0].voice = "higgs-voice";
    });
    await settle(500);
    const project = saved(pid);
    expect(project.settings.engine).toBe("supertonic");
    expect(project.cast.Anna ?? null).toBeNull();
    expect(project.chapters[0].blocks[0].voice ?? null).toBeNull();
  });

  it("a track clip the window moved and a clip another author added both survive the merge", async () => {
    const pid = nextPid();
    const track = { id: "t1", name: "Music", gain_db: 0, muted: false, clips: [{ id: "k1", file: "one.flac", label: "one", start: 0, duration: 4, cut: null as [number, number] | null }] };
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], tracks: [track], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.tracks![0].clips[0].start = 2; });
    studio.foreignSave(pid, (project) => {
      const p = speech(project);
      p.tracks![0].clips.push({ id: "k2", file: "two.flac", label: "two", start: 4, duration: 2, cut: null });
    });
    await settle(500);
    const clips = saved(pid).tracks![0].clips;
    expect(clips.map((c) => c.id)).toEqual(["k1", "k2"]);
    expect(clips[0].start).toBe(2);
  });

  it("leaving the editor with a save waiting does not write the pre-job copy over the job's take", async () => {
    const pid = nextPid();
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "two"; });
    studio.jobSave(pid, (project) => {
      const p = speech(project);
      const b = p.chapters[0].blocks[0];
      b.takes = [take(1), take(2)];
      b.active = 2;
      p.status = { a: { state: "ready", key: "key2" } };
    });
    // The debounce has not run yet when the editor goes; its leaving flush still merges onto the job's answer.
    await act_(async () => { await editor.unmount(); });
    mounted = null;
    await settle();
    expect(saved(pid).chapters[0].blocks[0].text).toBe("two");
    expect(saved(pid).chapters[0].blocks[0].takes.map((t) => t.n)).toEqual([1, 2]);
  });

  it("a save answer keeps its status while newer typing waits for the next save", async () => {
    const pid = nextPid();
    const base = speechProject({ chapters: [chapter("c1", [blockWithTakes("a", "one")])], status: { a: { state: "ready", key: "key1" } } });
    const editor = await open(pid, base);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "two"; });
    studio.hold({ method: "PUT" });
    const first = await startFlush(editor);
    await editor.edit((p) => { p.chapters[0].blocks[0].text = "three"; });
    // The save's answer carries the state of the project it wrote; the typing made meanwhile stays and is saved next.
    await answer(first.wait, () => studio.next({ method: "PUT" }).respond((project) => { speech(project).status = { a: { state: "ready", key: "key2" } }; }));
    await settle(500);
    expect(saved(pid).chapters[0].blocks[0].text).toBe("three");
    expect(editor.get().project!.chapters[0].blocks[0].text).toBe("three");
    expect(editor.get().project!.status?.a.state).toBe("ready");
    expect(editor.get().error).toBeNull();
  });
});
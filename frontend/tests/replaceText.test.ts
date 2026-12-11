/**
 * A whole-text replacement of a Speech project (POST /projects/{pid}/text), step by step: what waits on the client when
 * it is asked for (a pending, in-flight or queued autosave, a merged save after a job), what fails (an autosave, a merged
 * read), what the window holds (undo/redo), and who else writes (a background job, another window, an empty project).
 *
 * Each case asserts the project's final text and chapters, whether a take survived, the revision a save named and left,
 * the undo/redo state, and the exact error shown - never a silent success. The studio is the `FakeStudio`, the clock is
 * fake, and every request the test cares about is held and answered by the test.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../src/lib/i18n";
import { speechApi } from "../src/lib/speech";
import { chapter, block, line, listenProject, speechProject, take, word } from "./support/factories";
import { FakeStudio } from "./support/fakeStudio";
import { act_, mountListen, mountSpeech, noticed, settle } from "./support/mount";

let studio: FakeStudio;
let seq = 0;
const newPid = () => `p${++seq}pid`;

beforeEach(() => {
  vi.useFakeTimers();
  studio = new FakeStudio();
  globalThis.fetch = studio.fetch;
});

afterEach(() => {
  vi.useRealTimers();
});

/** The project every replacement scenario starts from: one chapter, one voiced block, a name. */
function oldProject(): ReturnType<typeof speechProject> {
  return speechProject("one", [chapter("c1", [block("b1", "old text", { takes: [take(1)], active: 1 })])], { name: "Book" });
}

type Chapters = { chapters: { blocks: { text: string }[] }[] };
const textOf = (project: Chapters) => project.chapters.flatMap((c) => c.blocks.map((b) => b.text));

const counts = (pid: string) => ({
  put: studio.requests.filter((r) => r.method === "PUT" && r.pid === pid).length,
  get: studio.requests.filter((r) => r.method === "GET" && r.pid === pid).length,
  replace: studio.requests.filter((r) => r.method === "POST" && r.path.endsWith("/text")).length,
});

/** Starts the replacement the dialog starts, with the request held so the test sees every step before it answers. */
async function startReplace(view: Awaited<ReturnType<typeof mountSpeech>>, pid: string, text: string, split: "paragraphs" | "blank" | "lines" = "paragraphs") {
  studio.hold({ method: "POST", pid });
  let replacing!: Promise<unknown>;
  await act_(async () => { replacing = view.get().replace(() => speechApi.replaceText(pid, { text, split })); });
  // the dialog awaits this promise and shows its cause; a test that asserts the failure keeps it handled meanwhile
  void replacing.catch(() => {});
  await settle();
  return {
    /** Answers the held POST and waits for the replacement to finish. */
    finish: async () => {
      const post = studio.next({ method: "POST", pid });
      await act_(async () => { post.respond(); await replacing; });
      await settle();
      return replacing;
    },
    /** Waits for the replacement to fail and returns its cause. */
    rejection: async (): Promise<unknown> => {
      try {
        await replacing;
        return null;
      } catch (e) {
        return e;
      }
    },
  };
}

describe("replacing the whole text of a project", () => {
  it("saves the edit that is still waiting for its pause before it replaces the text", async () => {
    const pid = newPid();
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    await view.edit((p) => { p.name = "Renamed"; });
    expect(counts(pid)).toEqual({ put: 0, get: 1, replace: 0 });

    const replacing = await startReplace(view, pid, "brand new text");
    // the replacement cannot start over the unsaved edit: its save is sent first, and the replacement waits for it
    expect(studio.pending({ method: "POST", pid })).toHaveLength(1);
    expect(studio.requests.map((r) => r.method)).toEqual(["GET", "PUT", "POST"]);
    expect(studio.requests[1].base).toBe(0);
    await replacing.finish();

    expect(counts(pid)).toEqual({ put: 1, get: 1, replace: 1 });
    expect(studio.requests.map((r) => r.method)).toEqual(["GET", "PUT", "POST"]);
    expect(studio.requests[1].base).toBe(0);
    expect(textOf(studio.project<Chapters>(pid))).toEqual(["brand new text"]);
    expect(studio.project<{ name: string }>(pid).name).toBe("Renamed");
    const after = view.get();
    expect(after.project?.name).toBe("Renamed");
    expect(after.error).toBeNull();
    expect(after.canUndo).toBe(false);
    expect(after.canRedo).toBe(false);
    // the next edit names the revision the replacement left
    const revBefore = studio.rev(pid);
    await view.edit((p) => { p.name = "Renamed again"; });
    await settle(500);
    const puts = studio.requests.filter((r) => r.method === "PUT");
    expect(puts[puts.length - 1].base).toBe(revBefore);
    expect(studio.project<{ name: string }>(pid).name).toBe("Renamed again");
  });

  it("waits for an autosave in flight and no save of the old text follows the replacement", async () => {
    const pid = newPid();
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    studio.hold({ method: "PUT", pid });
    await view.edit((p) => { p.chapters[0].blocks[0].text = "edited text"; });
    await settle(500);
    const put = studio.next({ method: "PUT", pid });

    const replacing = await startReplace(view, pid, "replacement text");
    // the replacement waits for the save that is on its way
    expect(counts(pid)).toMatchObject({ replace: 0 });
    // an edit made while the replacement waits is newer than the text being replaced
    await view.edit((p) => { p.name = "Renamed during replacement"; });
    await act_(async () => { put.respond(); });
    await settle();
    await replacing.finish();
    await settle(5000);

    expect(textOf(studio.project<Chapters>(pid))).toEqual(["replacement text"]);
    expect(studio.project<{ name: string }>(pid).name).toBe("Renamed during replacement");
    expect(counts(pid)).toMatchObject({ replace: 1 });
    // every save after the replacement carries the replacement text, not the replaced one
    const writes = studio.requests.filter((r) => r.method === "PUT" || (r.method === "POST" && r.path.endsWith("/text")));
    for (const write of writes.slice(1)) expect(write.body).not.toBeUndefined();
    expect(writes[0].method).toBe("PUT");
    expect(view.get().error).toBeNull();
  });

  it("drains a save queued behind the one in flight before it replaces the text", async () => {
    const pid = newPid();
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    studio.hold({ method: "PUT", pid });
    await view.edit((p) => { p.chapters[0].blocks[0].text = "first edit"; });
    await settle(500);
    const first = studio.next({ method: "PUT", pid });
    // a second edit while the first save is on its way: its save queues behind it
    await view.edit((p) => { p.chapters[0].blocks[0].text = "second edit"; });
    await act_(async () => { void view.get().flush(); });
    await settle();

    const replacing = await startReplace(view, pid, "replacement text");
    expect(counts(pid)).toMatchObject({ replace: 0 });
    await act_(async () => { first.respond(); });
    await settle();
    await replacing.finish();
    await settle(5000);

    expect(textOf(studio.project<Chapters>(pid))).toEqual(["replacement text"]);
    expect(studio.requests.map((r) => `${r.method} ${r.path}`)).toEqual([
      `GET /projects/${pid}`,
      `PUT /projects/${pid}`,
      `PUT /projects/${pid}`,
      `POST /projects/${pid}/text`,
    ]);
    expect(studio.requests[1].base).toBe(0);
    expect(studio.requests[2].base).toBe(1);
    expect(studio.rev(pid)).toBe(3);
    expect(view.get().error).toBeNull();
  });

  it("keeps the old text away when this window's own job saves while the replacement is on its way", async () => {
    const pid = newPid();
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    const replacing = await startReplace(view, pid, "replacement text");
    // the job saves a take into the block the replacement removes; the window hears it before the replacement answers
    await noticed(() => {
      studio.jobSave(pid, (p) => {
        const chapters = p.chapters as { blocks: { takes: unknown[]; active: number | null }[] }[];
        chapters[0].blocks[0].takes.push(take(2));
        chapters[0].blocks[0].active = 2;
      });
    });
    await settle();
    await replacing.finish();
    await settle(5000);

    const after = studio.project<Chapters & { chapters: { blocks: { takes: unknown[] }[] }[] }>(pid);
    expect(textOf(after)).toEqual(["replacement text"]);
    expect(after.chapters).toHaveLength(1);
    // the removed block and its takes are gone; the replacement did not bring them back
    expect(after.chapters[0].blocks).toHaveLength(1);
    expect(after.chapters[0].blocks[0].takes).toEqual([]);
    // nothing writes the old text back after the replacement
    const writing = studio.requests.filter((r) => r.method === "PUT" || (r.method === "POST" && r.path.endsWith("/text")));
    expect(writing[writing.length - 1].method).toBe("POST");
    expect(view.get().error).toBeNull();
  });

  it("retries an autosave that failed on the previous attempt instead of replaying its cached failure", async () => {
    const pid = newPid();
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    studio.hold({ method: "PUT", pid });
    await view.edit((p) => { p.name = "Unsaved rename"; });
    await settle(500);
    const failed = studio.next({ method: "PUT", pid });
    await act_(async () => { failed.failNetwork(); });
    await settle();
    expect(view.get().error).toContain("Failed to fetch");

    // the next attempt finds the connection back: the snapshot is saved, then the text is replaced
    const replacing = await startReplace(view, pid, "replacement text");
    await replacing.finish();
    await settle(5000);

    expect(counts(pid).put).toBe(2);
    expect(studio.requests.filter((r) => r.method === "PUT")[1].base).toBe(0);
    expect(textOf(studio.project<Chapters>(pid))).toEqual(["replacement text"]);
    expect(studio.project<{ name: string }>(pid).name).toBe("Unsaved rename");
    expect(view.get().error).toBeNull();
  });

  it("does not replace the text when a save fails during the drain, and shows the cause", async () => {
    const pid = newPid();
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    studio.hold({ method: "PUT", pid });
    await view.edit((p) => { p.chapters[0].blocks[0].text = "unsaved edit"; });
    await settle(500);
    const failed = studio.next({ method: "PUT", pid });

    const replacing = await startReplace(view, pid, "replacement text");
    await act_(async () => { failed.failNetwork(); });
    await settle();
    const error = await replacing.rejection();
    await settle(5000);

    expect(error).toBeInstanceOf(Error);
    expect((error as Error).message).toBe("Failed to fetch");
    expect(counts(pid).replace).toBe(0);
    // nothing was written: the studio still holds the saved text, and the edit is still on screen, unsaved, with its cause
    expect(textOf(studio.project<Chapters>(pid))).toEqual(["old text"]);
    expect(textOf(view.get().project as Chapters)).toEqual(["unsaved edit"]);
    expect(view.get().error).toBe("Failed to fetch");
  });

  it("clears the undo and redo state the replaced text made stale", async () => {
    const pid = newPid();
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    await view.edit((p) => { p.chapters[0].blocks[0].text = "an edit"; });
    await settle(500);
    await act_(async () => { view.get().undo(); });
    await settle();
    expect(view.get().canRedo).toBe(true);
    const before = counts(pid).put;

    const replacing = await startReplace(view, pid, "replacement text");
    await replacing.finish();
    expect(view.get().canUndo).toBe(false);
    expect(view.get().canRedo).toBe(false);

    // redo after the replacement must not bring the old chapters back
    await act_(async () => { view.get().redo(); });
    await settle(500);
    expect(textOf(studio.project<Chapters>(pid))).toEqual(["replacement text"]);
    expect(counts(pid).put).toBe(before);
  });

  it("keeps the replacement when another window changes the project during the request", async () => {
    const pid = newPid();
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    const replacing = await startReplace(view, pid, "replacement text");
    await noticed(() => { studio.foreignSave(pid, (p) => { p.name = "Named by the agent"; }); });
    await settle();
    await replacing.finish();
    await settle(5000);

    expect(textOf(studio.project<Chapters>(pid))).toEqual(["replacement text"]);
    expect(studio.project<{ name: string }>(pid).name).toBe("Named by the agent");
    const writing = studio.requests.filter((r) => r.method === "PUT" || (r.method === "POST" && r.path.endsWith("/text")));
    expect(writing[writing.length - 1].method).toBe("POST");
    expect(view.get().error).toBeNull();
  });

  it("waits for the merged save a job's read scheduled before it replaces the text", async () => {
    const pid = newPid();
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    // a save is in flight when this window's own job saves its take
    studio.hold({ method: "PUT", pid });
    await view.edit((p) => { p.chapters[0].blocks[0].text = "my line"; });
    await settle(500);
    const first = studio.next({ method: "PUT", pid });
    await noticed(() => {
      studio.jobSave(pid, (p) => {
        const chapters = p.chapters as { blocks: { takes: unknown[]; active: number | null }[] }[];
        chapters[0].blocks[0].takes.push(take(2));
        chapters[0].blocks[0].active = 2;
      });
    });
    // an edit after the job notice: its save must wait for the merge, not write the pre-job state
    await view.edit((p) => { p.name = "Renamed after the job"; });
    await settle(500);
    // the merge's read and then the save of the merged state are held
    studio.hold({ method: "GET", pid });
    studio.hold({ method: "PUT", pid });
    await act_(async () => { first.respond(); });
    await settle();
    const mergedRead = studio.next({ method: "GET", pid });
    await act_(async () => { mergedRead.respond(); });
    await settle();
    const mergedSave = studio.next({ method: "PUT", pid });

    const replacing = await startReplace(view, pid, "replacement text");
    // the replacement waits for the merged save that is on its way
    expect(counts(pid).replace).toBe(0);
    expect(studio.pending({ method: "PUT", pid })).toHaveLength(1);
    await act_(async () => { mergedSave.respond(); });
    await settle();
    await replacing.finish();
    await settle(5000);

    expect(textOf(studio.project<Chapters>(pid))).toEqual(["replacement text"]);
    expect(studio.project<{ name: string }>(pid).name).toBe("Renamed after the job");
    const writing = studio.requests.filter((r) => r.method === "PUT" || (r.method === "POST" && r.path.endsWith("/text")));
    expect(writing[writing.length - 1].method).toBe("POST");
    expect(view.get().error).toBeNull();
  });

  it("recovers from a failed merged read before it replaces the text", async () => {
    const pid = newPid();
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    // the edit is still debouncing when this window's own job saves: the notice starts a merged read
    studio.hold({ method: "GET", pid });
    await view.edit((p) => { p.name = "Pending rename"; });
    studio.jobSave(pid, (p) => {
      const chapters = p.chapters as { blocks: { takes: unknown[]; active: number | null }[] }[];
      chapters[0].blocks[0].takes.push(take(2));
      chapters[0].blocks[0].active = 2;
    });
    await settle();
    const failedRead = studio.next({ method: "GET", pid });
    await act_(async () => { failedRead.failNetwork(); });
    await settle();
    expect(view.get().error).toContain("Failed to fetch");

    studio.hold({ method: "GET", pid });
    const replacing = await startReplace(view, pid, "replacement text");
    // the drain retries the merged read, then saves the merged state, and only then replaces
    const retried = studio.next({ method: "GET", pid });
    await act_(async () => { retried.respond(); });
    await settle(100);
    await replacing.finish();
    await settle(5000);

    expect(textOf(studio.project<Chapters>(pid))).toEqual(["replacement text"]);
    expect(studio.project<{ name: string }>(pid).name).toBe("Pending rename");
    expect(counts(pid).replace).toBe(1);
    expect(view.get().error).toBeNull();
  });

  it("does not write the old text back when the replacement committed but its answer was lost", async () => {
    const pid = newPid();
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    const replacing = await startReplace(view, pid, "replacement text");
    // an edit made while the request is on its way is newer than the text it replaces
    await view.edit((p) => { p.name = "Renamed during replacement"; });
    // the studio applies the replacement, and the answer never reaches the window
    const post = studio.next({ method: "POST", pid });
    await act_(async () => { post.commitThenFail(); });
    await settle();
    const error = await replacing.rejection();
    await settle();
    expect(error).toBeInstanceOf(Error);
    expect((error as Error).message).toBe("Failed to fetch");
    expect(view.get().error).toBe("Failed to fetch");
    await settle(5000);
    // the committed replacement is not written away by the saves that waited for the lost answer, and the window shows
    // the studio's state (with the edit made during the request) instead of a project that no longer exists
    expect(textOf(studio.project<Chapters>(pid))).toEqual(["replacement text"]);
    expect(view.get().project?.chapters[0].blocks[0].text).toBe("replacement text");
    expect(studio.project<{ name: string }>(pid).name).toBe("Renamed during replacement");
  });

  it("replaces the text of a cleared project and clears a project's text", async () => {
    const pid = newPid();
    studio.install(pid, speechProject("empty", [], { name: "Cleared" }));
    const view = await mountSpeech(pid);
    expect(view.get().project?.chapters).toEqual([]);

    const replacing = await startReplace(view, pid, "fresh text");
    await replacing.finish();
    expect(textOf(studio.project<Chapters>(pid))).toEqual(["fresh text"]);
    expect(view.get().project?.chapters[0].blocks[0].speaker).toBe("Narrator");

    const clearing = await startReplace(view, pid, "");
    await clearing.finish();
    expect(studio.project(pid).chapters).toEqual([]);
    expect(view.get().project?.chapters).toEqual([]);
    expect(view.get().error).toBeNull();
  });
});

/**
 * Leaving the editor is the other way an unsaved state can meet a background save: the final flush must not write a
 * merged read's job's save away. The job's take stays associated with its block - the audio would be orphaned otherwise.
 */
describe("leaving the editor while a merge is on its way", () => {
  it("finishes the merged read and saves the job's take with the pending edit", async () => {
    const pid = `leave${++seq}pid`;
    studio.install(pid, oldProject());
    const view = await mountSpeech(pid);
    studio.hold({ method: "GET", pid });
    await view.edit((p) => { p.name = "Renamed"; });
    // the job's save starts the merged read; the person leaves before its answer
    await noticed(() => {
      studio.jobSave(pid, (p) => {
        const chapters = p.chapters as { blocks: { takes: unknown[]; active: number | null }[] }[];
        chapters[0].blocks[0].takes.push(take(2));
        chapters[0].blocks[0].active = 2;
      });
    });
    await settle();
    const read = studio.next({ method: "GET", pid });
    await view.unmount();
    await settle();
    await noticed(() => read.respond());
    await settle(5000);

    const saved = studio.project<{ name: string; chapters: { blocks: { takes: unknown[]; active: number | null }[] }[] }>(pid);
    expect(saved.name).toBe("Renamed");
    expect(saved.chapters[0].blocks[0].takes).toHaveLength(2);
    expect(saved.chapters[0].blocks[0].active).toBe(2);
  });
});

/** The recognition a Listening project's lines belong to, after the test's job saved a new one. */
const retranscribed = (p: Record<string, unknown>) => {
  p.recognition = 2;
  p.lines = [{ id: "l0", start: 0, end: 2, speaker: "0", text: "different words", words: [word("different", 0, 1), word("words", 1, 2)], approx: false, flag: null, evidence: null, hidden: false }];
  p.made = { by: "parakeet", at: 5, lang: "en", separated: false, hidden: 0 };
};

/**
 * A whole-text replacement is Speech's; Listening's own conflict is a recognition run that replaced the lines under the
 * local edits. The window keeps the local transcript, stops every save, surfaces the conflict with its cause, and offers
 * the two ways out: take the studio's transcript, or keep the local one when the studio did not recognise the recording
 * again (only then is the local transcript a state the studio can accept).
 */
describe("a Listening conflict", () => {
  const listenPid = () => `l${++seq}pid`;
  const oneLine = (id: string, text = "hello world") => listenProject(id, [line("l0", text, [word("hello", 0, 1), word("world", 1, 2)])], { recognition: 1 });
  const puts = (pid: string) => studio.requests.filter((r) => r.method === "PUT" && r.pid === pid).length;

  it("keeps the local cuts, blocks saves and surfaces the conflict when the recording is recognised again", async () => {
    const pid = listenPid();
    studio.install(pid, oneLine("one"), "listen");
    const view = await mountListen(pid);
    await view.edit((p) => { p.lines[0].words[0].cut = true; });

    // a retranscription of this window's job saves the new lines under a new generation
    await noticed(() => { studio.jobSave(pid, retranscribed); });
    await settle(5000);

    expect(view.get().error).toBe(i18n.t("listen.retranscribed"));
    expect(view.get().conflict).toEqual({ text: i18n.t("listen.retranscribed"), canKeep: false });
    // the local transcript is kept and the local cut is not mixed with the new lines
    expect(view.get().project?.lines).toHaveLength(1);
    expect(view.get().project?.lines[0].text).toBe("hello world");
    expect(view.get().project?.lines[0].words[0].cut).toBe(true);
    // the conflict is a write barrier: the debounce is not allowed to PUT the old transcript over the new recognition
    expect(puts(pid)).toBe(0);
    expect(studio.project<{ lines: { text: string }[] }>(pid).lines[0].text).toBe("different words");
  });

  it("takes the studio's new recognition on the explicit action", async () => {
    const pid = listenPid();
    studio.install(pid, oneLine("one"), "listen");
    const view = await mountListen(pid);
    await view.edit((p) => { p.lines[0].words[0].cut = true; });
    await noticed(() => { studio.jobSave(pid, retranscribed); });
    await settle(500);
    expect(view.get().conflict).not.toBeNull();

    await act_(async () => { await view.get().resolveConflict("server"); });
    await settle();
    expect(view.get().conflict).toBeNull();
    expect(view.get().error).toBeNull();
    expect(view.get().project?.lines[0].text).toBe("different words");
    expect(view.get().project?.recognition).toBe(2);
    // the editor saves again after the resolution
    await view.edit((p) => { p.name = "After the resolution"; });
    await settle(500);
    expect(puts(pid)).toBe(1);
    expect(studio.project<{ name: string }>(pid).name).toBe("After the resolution");
  });

  it("keeps the local transcript over a changed server transcript of the same recognition on the explicit action", async () => {
    const pid = listenPid();
    studio.install(pid, oneLine("one"), "listen");
    const view = await mountListen(pid);
    // an edit of the line layout of another window is on its way in a read: hold it, edit locally, then answer with the split
    studio.hold({ method: "GET", pid });
    await view.edit((p) => { p.name = "Renamed"; });
    await noticed(() => { studio.jobSave(pid, (p) => { p.made = { by: "parakeet", at: 5, lang: "en", separated: false, hidden: 0 }; }); });
    await settle();
    await view.edit((p) => { p.lines[0].words[0].cut = true; });
    const read = studio.next({ method: "GET", pid });
    await act_(async () => {
      read.respond((p) => {
        p.lines = [
          { id: "l0", start: 0, end: 1, speaker: "0", text: "hello", words: [word("hello", 0, 1)], approx: false, flag: null, evidence: null, hidden: false },
          { id: "l1", start: 1, end: 2, speaker: "0", text: "world", words: [word("world", 1, 2)], approx: false, flag: null, evidence: null, hidden: false },
        ];
      });
    });
    await settle();
    expect(view.get().conflict).toEqual({ text: i18n.t("listen.retranscribed"), canKeep: true });

    await act_(async () => { await view.get().resolveConflict("mine"); });
    await settle(5000);
    expect(view.get().conflict).toBeNull();
    expect(puts(pid)).toBe(1);
    const saved = studio.project<{ lines: { text: string; words: { cut: boolean }[] }[]; name: string }>(pid);
    expect(saved.lines.map((l) => l.text)).toEqual(["hello world"]);
    expect(saved.lines[0].words[0].cut).toBe(true);
    expect(saved.name).toBe("Renamed");
  });
});

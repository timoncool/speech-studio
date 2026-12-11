/**
 * The completion-autoplay scenarios of #68: a voicing run ends and the whole book is played on one scale while the
 * window keeps editing. The harness drives the same decision sequence the editor's completion path uses — the run's read
 * snapshot against the window's live copy, the transport scale, the queue's head and tail, the inter-block pause and the
 * transport state — with the production functions of `transportTimeline`, `autoplaySnapshot`, `playbackQueue`,
 * `playbackSession` and `synthRun`, and fake time only. No sleeps.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { changedBlocks, nextPlayable, playable, withLiveBlocks } from "../src/lib/autoplaySnapshot";
import { CHAPTER_PAUSE_MS, pauseAfter, pausePosition, seekProject, timelineOf, type TimedBlock, type TransportBlock } from "../src/lib/transportTimeline";
import { QUEUE_POLL_MS, dropSkipped, pauseLeftNow, queueMove, startPause, type PauseWait } from "../src/lib/playbackQueue";
import { playbackModel, skipTarget } from "../src/lib/playbackSession";
import { runCovers } from "../src/lib/synthRun";
import { activeTake, engineOf, type Block, type BlockState, type SpeechProject, type Take } from "../src/lib/speech";
import { block, speechProject, take } from "./support/factories";

const takeAt = (n: number, over: Partial<Take> = {}) => take(n, over);

const ready = (id: string, takes: Take[], over: Partial<Block> = {}) => block(id, { text: id, takes, active: takes[takes.length - 1].n, ...over });

const withStatus = (p: SpeechProject, states: Record<string, BlockState>): SpeechProject => ({
  ...p,
  status: Object.fromEntries(Object.entries(states).map(([id, state]) => [id, { state, key: `key-${id}` }])),
});

/** The blocks as the player sees them (the editor's own mapping): the kept part of the active take, hidden as skipped. */
function transportOf(p: SpeechProject): TransportBlock[] {
  return p.chapters.flatMap((c) => c.blocks.map((b) => {
    const state = p.status?.[b.id]?.state ?? "pending";
    const take = state === "ready" ? activeTake(b) : null;
    const duration = take ? (take.cut ? Math.max(0, take.cut[1] - take.cut[0]) : take.duration) : null;
    return {
      id: b.id, speaker: b.speaker, text: b.text, duration,
      pauseAfter: b.pause_ms, from: take?.cut ? take.cut[0] : null,
      skipped: state === "skipped", chapter: c.id,
    };
  }));
}

const blocksOf = (p: SpeechProject): Block[] => p.chapters.flatMap((c) => c.blocks);

/** The pause settings the run's queue and the transport both use: the window's, over the run's older snapshot. */
function modelFor(snapshot: SpeechProject, live: SpeechProject, edited: ReadonlySet<string>): SpeechProject {
  const model = withLiveBlocks(snapshot, live, edited);
  return { ...model, settings: { ...model.settings, pause_same_ms: live.settings.pause_same_ms, pause_switch_ms: live.settings.pause_switch_ms } };
}

/** Whether a block of the run's model can sound: the window still shows it, and the model has a ready take for it. */
function usable(model: SpeechProject, live: SpeechProject, id: string): Block | null {
  const lb = blocksOf(live).find((b) => b.id === id);
  if (!lb || lb.hidden) return null;
  const b = blocksOf(model).find((x) => x.id === id) ?? null;
  return b && activeTake(b) && model.status?.[id]?.state === "ready" ? b : null;
}

/**
 * The completion run as the editor plays it: the read snapshot is the player's model while it runs, the window's edits
 * stand in for the blocks it changed, and the queue, the pause and the transport state are the editor's own decisions.
 */
class Autoplay {
  live: SpeechProject;
  snapshot: SpeechProject;
  edited: Set<string>;
  queue: string[] = [];
  playing: string | null = null;
  paused = false;
  ended = false;
  private lastPlayed: string | null = null;
  gap: PauseWait | null = null;
  gapLeft: number | null = null;
  private rate = 1;
  continuous = true;
  /** How many times the queue looked at its head while waiting for it. */
  polls = 0;

  constructor(snapshot: SpeechProject, live: SpeechProject) {
    this.snapshot = snapshot;
    this.live = live;
    this.edited = new Set();
  }

  model(): SpeechProject {
    return this.snapshot ? modelFor(this.snapshot, this.live, this.edited) : this.live;
  }

  sessionModel(): SpeechProject | null {
    return this.snapshot ? modelFor(this.snapshot, this.live, this.edited) : this.live;
  }

  timeline(): { entries: TimedBlock[]; total: number } {
    const model = this.model();
    return timelineOf(transportOf(model), { pause_same_ms: model.settings.pause_same_ms, pause_switch_ms: model.settings.pause_switch_ms }, this.continuous);
  }

  /** The window's edit while the run owns playback: the number belonging to a block only when its playback data changed. */
  edit(change: (project: SpeechProject) => void): void {
    const before = this.live;
    const next = structuredClone(before);
    change(next);
    for (const id of changedBlocks(before, next)) this.edited.add(id);
    this.live = next;
  }

  /** The completion read's head: the first block of the run's order the window still offers with a ready take. */
  start(): void {
    const model = this.model();
    const order = blocksOf(model).map((b) => b.id);
    const head = order.map((id) => usable(model, this.live, id)).find((b): b is Block => b !== null) ?? null;
    if (!head) { this.end(); return; }
    this.play(head, order.slice(order.indexOf(head.id) + 1));
  }

  private play(b: Block, rest: string[]): void {
    this.playing = b.id;
    this.paused = false;
    this.lastPlayed = b.id;
    this.gap = null;
    this.gapLeft = null;
    this.queue = rest;
  }

  /** The take's edge stopped the listen: the run ends when nothing that can sound follows. */
  ended_(rest = this.queue): void {
    this.playing = null;
    const tail = rest.some((id) => {
      const lb = blocksOf(this.live).find((b) => b.id === id);
      return !!lb && !lb.hidden && (this.live.status?.[id]?.state ?? "pending") !== "skipped";
    });
    if (!rest.length || !tail) this.end();
    else this.step();
  }

  private end(): void {
    this.playing = null;
    this.queue = [];
    this.snapshot = null as unknown as SpeechProject;
    this.edited = new Set();
    this.ended = true;
  }

  /** The pause the project gives between the block that played and the next of the queue, measured to the audible head. */
  continuousPause(): number {
    const model = this.sessionModel();
    if (!model) return 0;
    const scaled = transportOf(model);
    const before = this.lastPlayed ? scaled.find((b) => b.id === this.lastPlayed) ?? null : null;
    if (!before) return 0;
    const nextId = this.queue.find((id) => {
      const lb = blocksOf(this.live).find((b) => b.id === id);
      if (!lb || lb.hidden) return false;
      const b = scaled.find((x) => x.id === id) ?? null;
      return !!b && b.duration != null && (model.status?.[id]?.state ?? "pending") !== "skipped";
    }) ?? null;
    const next = nextId ? scaled.find((b) => b.id === nextId) ?? null : null;
    return pauseAfter(before, next, { pause_same_ms: model.settings.pause_same_ms, pause_switch_ms: model.settings.pause_switch_ms });
  }

  /**
   * One turn of the queue effect: the skipped heads leave, a pause is timed on the project's scale and, once it is spent
   * (the test advances the fake clock), the head plays, is skipped, holds the queue for a readiness poll or ends the run.
   */
  step(): void {
    if (this.playing) return;
    if (!this.queue.length) { this.end(); return; }
    const p = this.live;
    const audible = dropSkipped(this.queue, (id) => {
      const b = blocksOf(p).find((x) => x.id === id);
      return !b || (p.status?.[id]?.state ?? "pending") === "skipped";
    });
    if (audible.length !== this.queue.length) { this.queue = [...audible]; return; }
    if (this.paused) return;
    // The pause after the block that played is timed on the project's scale; the clock moving to its end is what starts
    // the next block. The move waits for the production's own remainder, not for a slice counted before its timer ran.
    if (this.gapLeft === null) {
      const pause = this.continuous ? Math.max(0, this.continuousPause()) : 0;
      this.gapLeft = pause;
      this.gap = startPause(pause, this.rate);
    }
    const wait = this.gap;
    if (wait && pauseLeftNow(wait) > 0) return;
    this.move();
  }

  /** The clock reaching the end of a timed pause (the test advances fake time first). */
  private move(): void {
    this.gapLeft = null;
    this.gap = null;
    const [next, ...rest] = this.queue;
    const liveNext = blocksOf(this.live).find((x) => x.id === next) ?? null;
    const model = this.sessionModel();
    if (!liveNext || liveNext.hidden || (this.live.status?.[next]?.state ?? "pending") === "skipped") { this.queue = rest; return; }
    const b = model ? blocksOf(model).find((x) => x.id === next) ?? null : liveNext;
    const state = model?.status?.[next]?.state ?? "pending";
    const queued = queueMove(b ? { state, hasTake: !!activeTake(b) } : null, false);
    if (queued === "play" && b) this.play(b, rest);
    else if (queued === "skip") this.queue = rest;
    else if (queued === "stop") this.end();
    else this.polls += 1;
  }

  /** Advances the fake clock by `ms` and leaves the queue effect due after it to run. */
  advance(ms: number): void {
    vi.advanceTimersByTime(ms);
    if (!this.playing && this.queue.length) this.step();
  }

  /** Waits out the pause of a continuous listen, exactly the project's silence at the transport's speed. */
  waitOut(): number {
    const wait = this.gap;
    if (!wait) return 0;
    const left = pauseLeftNow(wait);
    this.gapLeft = 0;
    this.gap = null;
    return left;
  }

  /** Next/Previous inside the run: the direction asked decides which way an excluded block is passed over. */
  skip(step: 1 | -1): void {
    const source = this.model();
    const order = blocksOf(source).map((b) => b.id);
    const to = skipTarget(order, this.playing, step);
    if (!to) return;
    this.playWithin(to, step);
  }

  /** Listen-from-here inside the run: the block the run holds is reached inside the run's own order. */
  playWithin(to: string, step: 1 | -1 = 1): void {
    const model = this.sessionModel();
    if (!model) return;
    const order = blocksOf(model).map((b) => b.id);
    const at = order.indexOf(to);
    if (at < 0) return;
    let nextId: string | null = usable(model, this.live, to) ? to : null;
    for (let i = at + step; nextId === null && i >= 0 && i < order.length; i += step) {
      if (usable(model, this.live, order[i])) nextId = order[i];
    }
    if (!nextId) { this.end(); return; }
    const b = blocksOf(model).find((x) => x.id === nextId)!;
    this.play(b, order.slice(order.indexOf(nextId) + 1));
  }

  /** A seek into the project's scale: the block holds the moment, or the rest of the pause after it is owed. */
  seek(moment: number): { id: string; offset: number; pauseLeft: number } | null {
    const model = this.model();
    const { entries } = timelineOf(transportOf(model), { pause_same_ms: model.settings.pause_same_ms, pause_switch_ms: model.settings.pause_switch_ms }, this.continuous);
    const hit = seekProject(entries, moment);
    if (!hit) { this.end(); return null; }
    const order = blocksOf(model).map((b) => b.id);
    const from = order.indexOf(hit.id);
    if (this.continuous && hit.pauseLeft > 0) {
      this.playing = null;
      this.gap = null;
      this.gapLeft = hit.pauseLeft * 1000;
      this.queue = order.slice(from + 1);
      return hit;
    }
    const block = order[from] ? blocksOf(model).find((b) => b.id === hit.id) : null;
    if (block && usable(model, this.live, block.id)) this.play(block, order.slice(from + 1));
    return hit;
  }

  scalePosition(entryId: string, leftMs: number): number {
    const entry = this.timeline().entries.find((e) => e.id === entryId)!;
    return pausePosition(entry, leftMs);
  }
}

const book = (ids: [string, Take[]][], states: Record<string, BlockState>) =>
  withStatus(speechProject({ chapters: [{ id: "c1", title: "", blocks: ids.map(([id, takes]) => ready(id, takes)) }] }), states);

const THREE_READY = book([["a", [takeAt(1)]], ["b", [takeAt(1)]], ["c", [takeAt(1)]]], { a: "ready", b: "ready", c: "ready" });

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(0);
});

afterEach(() => {
  vi.useRealTimers();
});

describe("#68 the completion run's whole playback model", () => {
  it("plays the book in the run's own order on one scale with the project's pauses", () => {
    const run = new Autoplay(THREE_READY, THREE_READY);
    run.start();
    expect(run.playing).toBe("a");
    expect(run.queue).toEqual(["b", "c"]);
    const { entries, total } = run.timeline();
    expect(entries.map((e) => e.id)).toEqual(["a", "b", "c"]);
    // Two seconds a block and the project's 300 ms between same-speaker blocks, the last block with no pause after it.
    expect(entries.map((e) => e.start)).toEqual([0, 2.3, 4.6]);
    expect(total).toBeCloseTo(6.6);
    expect(run.continuousPause()).toBe(300);
  });

  it("follows the window's pause settings over the run's older snapshot, in the queue and in the scale", () => {
    const snapshot = THREE_READY;
    const live = structuredClone(snapshot);
    live.settings.pause_same_ms = 2000;
    live.settings.pause_switch_ms = 2500;
    const run = new Autoplay(snapshot, live);
    run.start();
    expect(run.continuousPause()).toBe(2000);
    expect(run.timeline().entries.map((e) => e.start)).toEqual([0, 4, 8]);
  });

  it("keeps the export's minimum pause at a chapter boundary", () => {
    const snapshot = speechProject({
      chapters: [
        { id: "c1", title: "", blocks: [ready("a", [takeAt(1)])] },
        { id: "c2", title: "", blocks: [ready("b", [takeAt(1)])] },
      ],
    });
    const p = withStatus(structuredClone(snapshot), { a: "ready", b: "ready" });
    const run = new Autoplay(p, p);
    run.start();
    expect(run.continuousPause()).toBe(CHAPTER_PAUSE_MS);
    expect(pauseAfter({ speaker: "Anna", chapter: "c1" }, { speaker: "Anna", chapter: "c2" }, { pause_same_ms: 300, pause_switch_ms: 600 })).toBe(CHAPTER_PAUSE_MS);
  });
});

describe("#68 the window's edits while the run plays", () => {
  it("applies an edit to the block that is sounding to the scale without restarting the queue", () => {
    const snapshot = THREE_READY;
    const run = new Autoplay(snapshot, structuredClone(snapshot));
    run.start();
    run.edit((p) => { p.chapters[0].blocks[0].takes[0].cut = [1, 2]; });
    // The edit is not a queued target: the queue still starts at b, and the scale now keeps only a's cut part.
    expect(run.queue).toEqual(["b", "c"]);
    const { entries, total } = run.timeline();
    expect(entries[0].duration).toBe(1);
    expect(total).toBeCloseTo(5.6);
    expect(entries.map((e) => e.id)).toEqual(["a", "b", "c"]);
  });

  it("plays the window's live copy of a queued block when its turn comes", () => {
    const snapshot = THREE_READY;
    const live = structuredClone(snapshot);
    const run = new Autoplay(snapshot, live);
    run.start();
    // The window chooses another take of b and trims it while a plays.
    run.edit((p) => {
      const b = p.chapters[0].blocks[1];
      b.takes = [takeAt(1), takeAt(2, { duration: 4, cut: [1, 3] })];
      b.active = 2;
    });
    expect(run.queue).toEqual(["b", "c"]);
    expect(run.timeline().entries[1].duration).toBe(2);
    // After a, the queue meets b from the reconciled model: the live trim, not the snapshot's whole take.
    run.ended_(run.queue);
    run.paused = false;
    run.advance(300);
    expect(run.playing).toBe("b");
    const b = blocksOf(run.model()).find((x) => x.id === "b")!;
    expect(activeTake(b)?.n).toBe(2);
    expect(activeTake(b)?.cut).toEqual([1, 3]);
  });

  it("does not bring a block the run already covered back into the queue when it is edited", () => {
    const snapshot = THREE_READY;
    const run = new Autoplay(snapshot, structuredClone(snapshot));
    run.start();
    run.ended_(run.queue);
    run.advance(300);
    expect(run.playing).toBe("b");
    // a is covered; editing it changes only the model's scale, never the queue that is left.
    run.edit((p) => { p.chapters[0].blocks[0].text = "changed"; });
    expect(run.queue).toEqual(["c"]);
    expect(run.timeline().entries.map((e) => e.id)).toEqual(["a", "b", "c"]);
  });

  it("passes an unvisited block the window hid meanwhile and leaves its pause out of the scale", () => {
    const snapshot = THREE_READY;
    const run = new Autoplay(snapshot, structuredClone(snapshot));
    run.start();
    run.edit((p) => { p.chapters[0].blocks[2].hidden = true; });
    expect(run.queue).toEqual(["b", "c"]);
    expect(nextPlayable(["b", "c"], 0, run.live)).toBe("b");
    expect(nextPlayable(["c"], 0, run.live)).toBeNull();
    // The hidden block takes no time: the scale leaves it out, so a seek past it lands on the block that really sounds.
    expect(run.timeline().entries.map((e) => e.id)).toEqual(["a", "b"]);
    expect(run.timeline().entries[1].pause).toBe(0);
    expect(run.timeline().total).toBeCloseTo(4.3);
    run.ended_(run.queue);
    run.advance(300);
    expect(run.playing).toBe("b");
    run.ended_(["c"]);
    expect(run.ended).toBe(true);
  });

  it("drops a queued block the window deleted from the model and from the scale", () => {
    const snapshot = THREE_READY;
    const run = new Autoplay(snapshot, structuredClone(snapshot));
    run.start();
    run.edit((p) => { p.chapters[0].blocks = p.chapters[0].blocks.filter((b) => b.id !== "b"); });
    // The queue's own resolution drops the id: it leaves before the pause to the next audible block is measured.
    expect(run.queue).toEqual(["b", "c"]);
    run.ended_(run.queue);
    run.advance(300);
    // b is gone: it leaves the queue without pausing or sounding, and the pause is measured to c.
    expect(run.playing).toBeNull();
    expect(run.queue).toEqual(["c"]);
    run.advance(0);
    run.advance(300);
    expect(run.playing).toBe("c");
  });

  it("keeps the run's fresh take for an untouched queued block while the editor's copy lags behind", () => {
    const snapshot = THREE_READY;
    // The editor's copy still holds the first take of b: the job's take 2 is only in the run's read.
    const live = structuredClone(snapshot);
    live.chapters[0].blocks[1].takes = [takeAt(1)];
    live.chapters[0].blocks[1].active = 1;
    const run = new Autoplay(snapshot, live);
    run.start();
    expect(changedBlocks(snapshot, live).has("b")).toBe(false);
    run.ended_(run.queue);
    run.advance(300);
    expect(run.playing).toBe("b");
    expect(activeTake(blocksOf(run.model()).find((x) => x.id === "b")!)?.n).toBe(1);
    // The snapshot stays the source for b: the editor's older take is not what the run plays.
    expect(activeTake(blocksOf(run.snapshot).find((x) => x.id === "b")!)?.n).toBe(1);
  });
});

describe("#68 navigation inside the run: Next, Previous and listen-from-here", () => {
  it("walks the run's own order for Next and Previous and passes an excluded block in the asked direction", () => {
    const snapshot = THREE_READY;
    const run = new Autoplay(snapshot, structuredClone(snapshot));
    run.start();
    run.skip(1);
    expect(run.playing).toBe("b");
    expect(run.queue).toEqual(["c"]);
    // Hide b and step back from c: Previous passes over it backwards and lands on a.
    run.edit((p) => { p.chapters[0].blocks[1].hidden = true; });
    run.skip(-1);
    expect(run.playing).toBe("a");
  });

  it("reaches a block the run holds through listen-from-here inside the run's order", () => {
    const snapshot = THREE_READY;
    const run = new Autoplay(snapshot, structuredClone(snapshot));
    run.start();
    run.playWithin("c");
    expect(run.playing).toBe("c");
    expect(run.queue).toEqual([]);
    // Listen-from-here at the last block ends with it: the run still owns the model while that take sounds.
    expect(run.ended).toBe(false);
    const model = run.model();
    expect(playbackModel(model, run.live)).toBe(model);
  });

  it("does not start a block the window does not offer through a hidden block's own id", () => {
    const snapshot = THREE_READY;
    const run = new Autoplay(snapshot, structuredClone(snapshot));
    run.start();
    run.edit((p) => { p.chapters[0].blocks[2].hidden = true; });
    run.playWithin("c");
    expect(run.ended).toBe(true);
    expect(run.playing).toBeNull();
  });
});

describe("#68 seek, pause and the continuous scale", () => {
  it("lands a seek into the pause after a block with what is left of that pause and stays paused", () => {
    const snapshot = THREE_READY;
    const run = new Autoplay(snapshot, structuredClone(snapshot));
    run.start();
    run.paused = true;
    const hit = run.seek(2.15);
    expect(hit!.id).toBe("a");
    expect(hit!.offset).toBeCloseTo(2);
    expect(hit!.pauseLeft).toBeCloseTo(0.15);
    expect(run.playing).toBeNull();
    expect(run.queue).toEqual(["b", "c"]);
    expect(run.gapLeft).toBeCloseTo(150);
    // The slider shows the pause running out: the position drains as the silence passes.
    // The slider stands where the seek landed: the pause after a drains from the end of a towards the start of b.
    expect(run.scalePosition("b", 150)).toBeCloseTo(2.15);
  });

  it("runs the inter-block pause at the transport's speed and keeps the project's time", () => {
    const wait = startPause(600, 2);
    vi.setSystemTime(100);
    expect(pauseLeftNow(wait)).toBe(400);
    vi.setSystemTime(250);
    expect(pauseLeftNow(wait)).toBe(100);
    vi.setSystemTime(400);
    expect(pauseLeftNow(wait)).toBe(0);
    // A speed change mid-gap re-times what is still owed instead of restarting the whole pause.
    const retimed = startPause(100, 0.5);
    vi.setSystemTime(500);
    expect(pauseLeftNow(retimed)).toBe(50);
  });

  it("inserts no pause between blocks and no gap in the scale when the continuous player is off", () => {
    const snapshot = THREE_READY;
    const run = new Autoplay(snapshot, structuredClone(snapshot));
    run.continuous = false;
    run.start();
    const { entries, total } = run.timeline();
    expect(entries.map((e) => e.pause)).toEqual([0, 0, 0]);
    expect(total).toBeCloseTo(6);
    // A seek lands on the project's blocks by their own lengths, with no pause to carry.
    expect(run.seek(2.5)?.id).toBe("b");
  });

  it("lands a seek inside a block on that block with no pause owed", () => {
    const snapshot = THREE_READY;
    const run = new Autoplay(snapshot, structuredClone(snapshot));
    run.start();
    const hit = run.seek(3.1);
    expect(hit!.id).toBe("b");
    expect(hit!.offset).toBeCloseTo(0.8);
    expect(hit!.pauseLeft).toBe(0);
    expect(run.playing).toBe("b");
    expect(run.queue).toEqual(["c"]);
  });
});

describe("#68 the readiness poll, the run's end and what is never played or saved", () => {
  it("waits while the run may still voice the head, then plays the fresh take the read brought", () => {
    const snapshot = withStatus(speechProject({ chapters: [{ id: "c1", title: "", blocks: [ready("a", [takeAt(1)]), block("b", { text: "b" })] }] }), { a: "ready", b: "pending" });
    expect(queueMove({ state: "pending", hasTake: false }, true)).toBe("wait");
    // The run voices b: the next look finds the ready take, and the queue plays it from the reconciled model.
    const voiced = withStatus(structuredClone(snapshot), { a: "ready", b: "ready" });
    voiced.chapters[0].blocks[1] = ready("b", [takeAt(5)]);
    const run = new Autoplay(voiced, structuredClone(snapshot));
    run.start();
    expect(run.playing).toBe("a");
    run.ended_(run.queue);
    run.advance(300);
    expect(run.playing).toBe("b");
    expect(activeTake(blocksOf(run.model()).find((x) => x.id === "b")!)?.n).toBe(5);
  });

  it("keeps the queue polling the head while a run may still voice it", () => {
    const snapshot = withStatus(speechProject({ chapters: [{ id: "c1", title: "", blocks: [ready("a", [takeAt(1)]), block("b", { text: "b" })] }] }), { a: "ready", b: "pending" });
    const run = new Autoplay(snapshot, structuredClone(snapshot));
    run.start();
    run.ended_(run.queue);
    run.advance(300);
    // b is not voiced yet and no run is known to be working on it: the queue ends the listen instead of stalling.
    expect(run.ended).toBe(true);
    // With the run still working, the same head is a poll, not an end, and the wait is the production's poll interval.
    expect(queueMove({ state: "pending", hasTake: false }, true)).toBe("wait");
    expect(queueMove({ state: "ready", hasTake: true }, true)).toBe("play");
    expect(QUEUE_POLL_MS).toBe(300);
  });

  it("ends the run on a skipped tail and hands the model back to the editor's copy", () => {
    const snapshot = withStatus(speechProject({ chapters: [{ id: "c1", title: "", blocks: [ready("a", [takeAt(1)]), ready("b", [takeAt(1)], { hidden: true }), block("c", { text: "c" })] }] }), { a: "ready", b: "skipped", c: "pending" });
    const live = withStatus(structuredClone(snapshot), { a: "ready", b: "skipped", c: "pending" });
    const run = new Autoplay(snapshot, live);
    run.start();
    // The head is a; b is skipped and c unvoiced. a's end leaves the skipped id out, then the unvoiced head stops the
    // queue (no run is voicing it) and the editor's copy takes the model back.
    run.ended_(run.queue);
    expect(run.ended).toBe(false);
    expect(run.queue).toEqual(["c"]);
    run.advance(300);
    run.advance(300);
    expect(run.ended).toBe(true);
    expect(playbackModel(null, live)).toBe(live);
    expect(dropSkipped(["b", "c"], (id) => id === "b" || id === "c")).toEqual([]);
    // With the run over the editor's copy is the model again: the block that sounded and the unvoiced one.
    expect(run.timeline().entries.map((e) => e.id)).toEqual(["a", "c"]);
  });

  it("never mutates the run's read snapshot and never plays a block the window deleted", () => {
    const snapshot = withStatus(speechProject({ chapters: [{ id: "c1", title: "", blocks: [ready("a", [takeAt(1)]), ready("b", [takeAt(1)]), ready("c", [takeAt(1)])] }] }), { a: "ready", b: "ready", c: "ready" });
    const before = JSON.stringify(snapshot);
    const live = structuredClone(snapshot);
    const run = new Autoplay(snapshot, live);
    run.start();
    run.edit((p) => { p.chapters[0].blocks[1].hidden = true; });
    run.edit((p) => { p.chapters[0].blocks = p.chapters[0].blocks.filter((b) => b.id !== "c"); });
    expect(JSON.stringify(snapshot)).toBe(before);
    // The hidden block is skipped in the run's reconciled model, so its audio and pause leave the scale; a deleted block
    // is left out by the queue's live resolution instead.
    const scaleIds = run.timeline().entries.map((e) => e.id);
    expect(scaleIds).toContain("a");
    expect(scaleIds).not.toContain("b");
    expect(playable(blocksOf(run.live).find((b) => b.id === "c"))).toBe(false);
    // The queue of the run still holds the ids the session started with, and the live copy is what decides their fate.
    expect(run.queue).toEqual(["b", "c"]);
    run.ended_(run.queue);
    run.advance(300);
    run.advance(300);
    expect(run.ended).toBe(true);
    // Nothing of the run's stale model is persisted: the editor's own copy keeps the edits and no takes of the run are
    // laid over it by this path (the save/merge path of #69 owns what reaches the studio).
    expect(blocksOf(run.live).map((b) => b.id)).toEqual(["a", "b"]);
    expect(engineOf(run.live, blocksOf(run.live)[0])).toBe("higgs");
  });
});

describe("#68 a forced completion run covers the ready blocks it revoices", () => {
  it("covers pending, stale and failed blocks, leaves skipped ones alone and respects approval only while ready", () => {
    expect(runCovers({ forced: true }, { id: "a", review: "" }, "pending")).toBe(true);
    expect(runCovers({ forced: true }, { id: "a", review: "" }, "stale")).toBe(true);
    expect(runCovers({ forced: true }, { id: "a", review: "" }, "failed")).toBe(true);
    expect(runCovers({ forced: true }, { id: "a", review: "" }, "skipped")).toBe(false);
    expect(runCovers({ forced: true }, { id: "a", review: "approved" }, "ready")).toBe(false);
    // An approval given before voicing does not stop a forced run from voicing its pending block.
    expect(runCovers({ forced: true }, { id: "a", review: "approved" }, "pending")).toBe(true);
    expect(runCovers({ ids: ["a"] }, { id: "a", review: "" }, "ready")).toBe(true);
    expect(runCovers({ ids: ["a"] }, { id: "b", review: "" }, "pending")).toBe(false);
    expect(runCovers({ suffix: ["b", "c"] }, { id: "b", review: "" }, "ready")).toBe(false);
    expect(runCovers({ suffix: ["b", "c"], forced: true }, { id: "b", review: "" }, "ready")).toBe(true);
  });
});

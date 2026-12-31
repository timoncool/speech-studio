import "./support/initialLanguage";
import { afterEach, describe, expect, it, vi } from "vitest";
import { LivePlayer } from "../src/lib/livePlayback";

class Source {
  buffer!: { samples: Float32Array; duration: number };
  at = 0;
  stopped = false;
  onended!: () => void;
  connect() {}
  start(at: number) { this.at = at; }
  stop() { this.stopped = true; }
}

function playback(project: string | null = "p") {
  const nodes: Source[] = [];
  const ctx = {
    currentTime: 10,
    state: "running",
    destination: {},
    createAnalyser: () => ({ fftSize: 0, connect: (next: unknown) => next }),
    createGain: () => ({ gain: { value: 1 }, connect() {} }),
    createBuffer: (_channels: number, length: number, rate: number) => ({
      duration: length / rate,
      samples: new Float32Array(length),
      copyToChannel(samples: Float32Array) { this.samples.set(samples); },
    }),
    createBufferSource() {
      const node = new Source();
      nodes.push(node);
      return node;
    },
    close: vi.fn(),
  };
  const player = new LivePlayer(project, () => ctx as unknown as AudioContext);
  const queued = () => nodes.filter((node) => !node.stopped)
    .sort((a, b) => a.at - b.at).flatMap((node) => Array.from(node.buffer.samples));
  return { player, ctx, nodes, queued };
}

const block = { project: "p", block: "a" };
const chunk = (attempt: number, from: number, ...values: number[]) => ({
  kind: "chunk" as const, ...block, attempt, from, sr: 4,
  data: btoa(String.fromCharCode(...new Uint8Array(new Float32Array(values).buffer))),
});
const rewind = (attempt: number, from: number) => ({ kind: "rewind" as const, ...block, attempt, from });
const end = (attempt: number) => ({ kind: "end" as const, ...block, attempt, ok: true, first_ms: 0 });

afterEach(() => { vi.restoreAllMocks(); });

describe("live replay", () => {
  it("joins mid-block without padding and trims duplicate and overlapping samples", () => {
    const { player, nodes, queued } = playback();
    player.handle(chunk(7, 500, 1, 2));
    player.handle(chunk(7, 500, 1, 2));
    player.handle(chunk(7, 501, 2, 3));
    expect(nodes).toHaveLength(2);
    expect(nodes[0].at).toBeCloseTo(10.05);
    expect(nodes[1].at).toBeCloseTo(10.55);
    expect(queued()).toEqual([1, 2, 3]);
  });

  it("rewinds before playback, including across a prefix kept by an earlier rewind", () => {
    const { player, nodes, queued } = playback();
    player.handle(chunk(1, 40, 1, 2, 3, 4));
    player.handle(chunk(1, 44, 5));
    player.handle(rewind(2, 43));
    expect(nodes.slice(0, 2).every((node) => node.stopped)).toBe(true);
    player.handle(chunk(2, 43, 6));
    expect(queued()).toEqual([1, 2, 3, 6]);
    expect(nodes[3].at).toBeCloseTo(10.8);
    player.handle(rewind(9, 41));
    player.handle(chunk(9, 41, 7));
    expect(queued()).toEqual([1, 7]);
    expect(nodes.at(-1)?.at).toBeCloseTo(10.3);
  });

  it("keeps only the unheard valid prefix of a playing buffer at its own rate", () => {
    const { player, ctx, nodes, queued } = playback();
    player.handle({ ...chunk(1, 0, 1, 2, 3, 4), sr: 8 });
    ctx.currentTime = 10.3;
    player.handle(rewind(2, 3));
    player.handle(chunk(2, 3, 5));
    expect(nodes[0].stopped).toBe(true);
    expect(nodes[1].at).toBeCloseTo(10.3);
    expect(nodes[2].at).toBeCloseTo(10.425);
    expect(queued()).toEqual([3, 5]);
  });

  it("does not replay heard samples even across ended buffers and replacement boundaries", () => {
    const { player, ctx, nodes } = playback();
    player.handle(chunk(1, 0, 1, 2));
    player.handle(chunk(1, 2, 3, 4));
    ctx.currentTime = 10.8;
    nodes[0].onended();
    player.handle(rewind(2, 0));
    expect(player.speaking).toBe(false);
    player.handle(chunk(2, 0, 5, 6));
    player.handle(chunk(2, 2, 7, 8));
    expect(nodes).toHaveLength(3);
    expect(Array.from(nodes[2].buffer.samples)).toEqual([8]);
    expect(nodes[2].at).toBeCloseTo(10.85);
  });

  it("remembers a fully drained prefix when rewind is the next event", () => {
    const { player, nodes, ctx } = playback();
    player.handle(chunk(2, 100, 1, 2));
    ctx.currentTime = 11;
    nodes[0].onended();
    player.handle(rewind(3, 101));
    player.handle(chunk(3, 101, 3, 4));
    expect(Array.from(nodes[1].buffer.samples)).toEqual([4]);
    expect(nodes[1].at).toBeCloseTo(11.05);
  });

  it("rejects replayed attempts and duplicate controls without closing the current attempt", () => {
    const { player, nodes, queued } = playback();
    player.handle(rewind(50, 12));
    player.handle(chunk(50, 12, 1));
    player.handle(rewind(50, 12));
    player.handle(rewind(22, 0));
    player.handle({ kind: "start", ...block, attempt: 1 });
    player.handle({ kind: "restart", ...block, attempt: 17 });
    player.handle(chunk(49, 1000, 9));
    player.handle(end(25));
    player.handle(chunk(50, 13, 2));
    player.handle(end(50));
    player.handle(rewind(50, 12));
    player.handle({ kind: "start", ...block, attempt: 50 });
    player.handle(chunk(50, 14, 3));
    expect(queued()).toEqual([1, 2]);
    expect(player.speaking).toBe(true);
    nodes[0].onended();
    nodes[1].onended();
    expect(player.speaking).toBe(false);
    player.handle(chunk(50, 15, 4));
    expect(nodes).toHaveLength(2);
  });

  it("keeps a completed begin queued while replacing a later begin of the same block", () => {
    const { player, nodes, queued } = playback();
    player.handle(chunk(1, 0, 1));
    player.handle(end(1));
    player.handle({ kind: "start", ...block, attempt: 2 });
    player.handle(chunk(2, 0, 2, 3));
    player.handle({ kind: "restart", ...block, attempt: 3 });
    player.handle(chunk(3, 0, 4));
    player.handle({ kind: "restart", ...block, attempt: 3 });
    expect(nodes[1].stopped).toBe(true);
    expect(queued()).toEqual([1, 4]);
    expect(nodes[2].at).toBeCloseTo(10.3);
    nodes[0].onended();
    nodes[1].onended();
    expect(player.speaking).toBe(true);
    nodes[2].onended();
    expect(player.speaking).toBe(false);
  });

  it("rolls back one interleaved block without cutting its neighbor or overlapping it", () => {
    const { player, nodes, queued } = playback();
    player.handle(chunk(1, 0, 1));
    player.handle({ kind: "start", project: "p", block: "b", attempt: 8 });
    player.handle({ ...chunk(8, 0, 2, 3), block: "b" });
    player.handle(chunk(1, 1, 4, 5));
    player.handle(rewind(2, 1));
    player.handle(chunk(2, 1, 6));
    expect(nodes[1].stopped).toBe(false);
    expect(nodes[2].stopped).toBe(true);
    expect(nodes[3].at).toBeCloseTo(10.8);
    expect(queued()).toEqual([1, 2, 3, 6]);
  });

  it("stops project A only and keeps B with the same block id across player changes", async () => {
    const safetyFetch = globalThis.fetch;
    const requests: { path: string; body: unknown }[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(typeof input === "string" || input instanceof URL ? String(input) : input.url, location.href);
      const method = init?.method ?? (input instanceof Request ? input.method : "GET");
      if (["localhost", "127.0.0.1"].includes(url.hostname) && method === "POST"
        && ["/speech/live/archive/p/lease", "/speech/live/archive/other/lease"].includes(url.pathname)) {
        const body = JSON.parse(String(init?.body));
        expect(body).toEqual({ op: "acquire", kind: "player" });
        requests.push({ path: url.pathname, body });
        // These synthetic project IDs are ordinary sessions, not retained Live archives.
        return Response.json({ error: "no_live_session" }, { status: 404 });
      }
      return safetyFetch(input, init);
    });
    const { player, nodes, queued } = playback(null);
    const a = { aloud: true, player: 1 };
    const b = { aloud: true, project: "other", player: 2 };
    player.handle({ kind: "hello", id: 1 });
    player.handle({ ...chunk(1, 0, 1), ...a });
    player.handle({ kind: "hello", id: 2 });
    player.handle({ ...rewind(2, 0), ...a });
    player.handle({ ...chunk(1, 0, 2), ...b });
    expect(queued()).toEqual([1, 2]);
    player.handle({ kind: "stop", project: "p", aloud: true });
    expect(nodes[0].stopped).toBe(true);
    expect(nodes[1].stopped).toBe(false);
    nodes[0].onended();
    expect(player.speaking).toBe(true);
    player.handle({ ...chunk(1, 1, 3), aloud: true, player: 2 });
    player.handle({ ...chunk(1, 1, 4), ...b });
    expect(queued()).toEqual([2, 4]);
    expect(nodes[2].at).toBeCloseTo(nodes[1].at + 0.25);
    player.stop();
    expect(player.speaking).toBe(false);
    expect(queued()).toEqual([]);
    expect(requests).toEqual([
      { path: "/speech/live/archive/p/lease", body: { op: "acquire", kind: "player" } },
      { path: "/speech/live/archive/other/lease", body: { op: "acquire", kind: "player" } },
    ]);
    // Let the optional no_live_session responses and stop cleanup settle before restoring fetch.
    await new Promise<void>(resolve => setTimeout(resolve, 0));
  });

  it("releases all scheduled nodes and the context on unmount", () => {
    const { player, nodes, ctx } = playback();
    player.handle(chunk(1, 0, 1));
    player.handle({ ...chunk(1, 0, 2), block: "b" });
    player.close();
    expect(nodes.every((node) => node.stopped)).toBe(true);
    expect(ctx.close).toHaveBeenCalledOnce();
    expect(player.speaking).toBe(false);
    expect(player.level()).toBe(0);
  });
});

import { afterEach, expect, it, vi } from "vitest";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
});

async function setup(webAudio = true) {
  class Media {
    nativeVolume = 1;
    get volume() { return this.nativeVolume; }
    set volume(value: number) { this.nativeVolume = value; }
    play() { return Promise.resolve(); }
  }
  class Node {
    context: Offline;
    connections: unknown[][] = [];
    disconnections: unknown[][] = [];
    constructor(context: Offline) { this.context = context; }
    connect<T>(target: T, ...indices: number[]) {
      this.connections.push([target, ...indices]);
      return target instanceof Node ? target : undefined;
    }
    disconnect(...args: unknown[]) { this.disconnections.push(args); }
  }
  class Gain extends Node {
    gain = { value: 1 };
  }
  class Offline {
    destination = new Node(this);
    gains: Gain[] = [];
    createGain() {
      const gain = new Gain(this);
      this.gains.push(gain);
      return gain;
    }
  }
  class Context extends Offline {
    fail = false;
    createMediaElementSource(element: Media) {
      if (this.fail) throw new Error("source failed");
      return Object.assign(new Node(this), { mediaElement: element });
    }
  }
  vi.stubGlobal("HTMLMediaElement", Media);
  vi.stubGlobal("AudioNode", Node);
  vi.stubGlobal("AudioContext", webAudio ? Context : undefined);
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: vi.fn() });
  const { installMasterVolume, setMasterVolume } = await import("../src/lib/masterVolume");
  installMasterVolume();
  setMasterVolume(0.5);
  return { Media, Node, Context, Offline, installMasterVolume, setMasterVolume };
}

it("moves master attenuation from playing media to the shared output without changing agent gain", async () => {
  const { Media, Node, Context, installMasterVolume, setMasterVolume } = await setup();
  const connect = Node.prototype.connect;
  const play = Media.prototype.play;
  const create = Context.prototype.createMediaElementSource;
  installMasterVolume();
  expect(Node.prototype.connect).toBe(connect);
  expect(Media.prototype.play).toBe(play);
  expect(Context.prototype.createMediaElementSource).toBe(create);

  const ctx = new Context();
  const agent = ctx.createGain();
  agent.gain.value = 0.6;
  const meter = new Node(ctx);
  meter.connect(agent);
  expect(agent.connect(ctx.destination)).toBe(ctx.destination);
  const element = new Media();
  const other = new Media();
  element.volume = other.volume = 0.8;
  await element.play();
  await other.play();
  expect(element.nativeVolume).toBeCloseTo(0.4);
  const source = ctx.createMediaElementSource(element);
  expect(element.nativeVolume).toBe(0.8);
  source.connect(meter);
  await element.play();
  const master = ctx.gains[1];
  expect(agent.connections[0][0]).toBe(master);
  expect(master.connections[0][0]).toBe(ctx.destination);
  expect(element.nativeVolume * agent.gain.value * master.gain.value).toBeCloseTo(0.24);

  element.volume = 0.7;
  for (const level of [0.3, 0, 1]) {
    setMasterVolume(level);
    expect(element.volume).toBe(0.7);
    expect(element.nativeVolume).toBe(0.7);
    expect(other.volume).toBe(0.8);
    expect(other.nativeVolume).toBeCloseTo(0.8 * level);
    expect(agent.gain.value).toBe(0.6);
    expect(master.gain.value).toBe(level);
  }
});

it("only redirects after successful creation and handles a source created before play", async () => {
  const { Media, Context, setMasterVolume } = await setup();
  const ctx = new Context();
  const element = new Media();
  ctx.fail = true;
  expect(() => ctx.createMediaElementSource(element)).toThrow("source failed");
  await element.play();
  expect(element.nativeVolume).toBe(0.5);
  ctx.fail = false;
  const recording = new Media();
  ctx.createMediaElementSource(recording).connect(ctx.destination);
  await recording.play();
  setMasterVolume(0.25);
  expect(element.nativeVolume).toBe(0.25);
  expect(recording.nativeVolume).toBe(1);
  expect(ctx.gains[0].gain.value).toBe(0.25);
});

it("shares one real-time output across sources and preserves overloads and offline rendering", async () => {
  const { Context, Node, Offline } = await setup();
  const ctx = new Context();
  const buffer = new Node(ctx);
  const oscillator = new Node(ctx);
  buffer.connect(ctx.destination, 0, 0);
  oscillator.connect(ctx.destination);
  expect(ctx.gains).toHaveLength(1);
  const master = ctx.gains[0];
  expect(master.gain.value).toBe(0.5);
  expect(buffer.connections[0]).toEqual([master, 0, 0]);
  expect(oscillator.connections[0][0]).toBe(master);
  expect(buffer.connect(master.gain, 0)).toBeUndefined();
  buffer.disconnect(ctx.destination, 0, 0);
  buffer.disconnect(master.gain, 0);
  buffer.disconnect(0);
  buffer.disconnect();
  expect(buffer.disconnections).toEqual([[master, 0, 0], [master.gain, 0], [0], []]);
  const offline = new Offline();
  const input = new Node(offline);
  input.connect(offline.destination);
  expect(input.connections[0][0]).toBe(offline.destination);
  expect(offline.gains).toHaveLength(0);
});

it("scales ordinary playback without AudioContext", async () => {
  const { Media, setMasterVolume } = await setup(false);
  const element = new Media();
  await element.play();
  expect(element.nativeVolume).toBe(0.5);
  setMasterVolume(0);
  expect(element.nativeVolume).toBe(0);
});

// @vitest-environment happy-dom
import { act, createElement } from "react";
import { beforeAll, describe, expect, it, onTestFinished, vi } from "vitest";
import type { Capabilities, Selection, SetupStatus, VoiceListing } from "../src/lib/api";
import pr070 from "../src/locales/additions/pr070.json";
import { mount } from "./support/mounted";

let i18n: typeof import("../src/lib/i18n").default;
let LANGS: typeof import("../src/lib/i18n").LANGS;
let BASE: string;
let ModelsSection: typeof import("../src/components/setup/ModelsSection").default;

beforeAll(async () => {
  const fetch = vi.fn().mockResolvedValue(new Response());
  vi.stubGlobal("fetch", fetch);
  try {
    ({ default: i18n, LANGS } = await import("../src/lib/i18n"));
    ({ BASE } = await import("../src/lib/api"));
    ({ default: ModelsSection } = await import("../src/components/setup/ModelsSection"));
    expect(fetch).toHaveBeenCalledWith("/settings/ui-lang", expect.objectContaining({ method: "PUT" }));
  } finally {
    vi.unstubAllGlobals();
  }
});

const batch = "POST /audio-tools/fish/batch";
const select = "POST /engine/select";
const voiceListing: VoiceListing = {
  voices: ["Ольга", "Bob", "Chris"].map((name, index) => ({
    name, audio: name + ".wav", size: 2048, original: true, photo: null,
    transcript: ["Пример", null, "  "][index],
    card: {
      gender: "", age: "", lang: "ru", tags: [], source: "", consent: "", favorite: false, kind: "clone",
      transcript_auto: false, cleaned: false, variant_of: "", variant: "", license: "", rotate: false,
    },
  })),
  broken: [],
};
const neighbors = { tts_provider: "local", tts: "q6_k", drama_vram_gb: "6", tts_backend: "cpu" };

function http(installed: boolean | null = true, cudaBuild: SetupStatus["gpu"]["cudaBuild"] = "cuda12", engineReads = 1) {
  const ids = ["higgs", "higgs-q6_k", "drama3"];
  if (installed !== null) ids.push("fish-audio");
  const status: SetupStatus = {
    components: ids.map((id) => ({
      id, name: id, purpose: "", requirement: "optional", delivery: "download",
      size: 1024, installed: id !== "fish-audio" || !!installed, bytesOnDisk: 0, spaceNeeded: 1024, missing: [],
    })),
    ready: true, updates: [], downloadPending: 0, driverOk: true, llamaBuild: "cpu", llamaNote: null,
    modelsDir: "C:\\Models", freeBytes: 4096, active: null,
    gpu: { nvidia: true, cards: [], cuda13Ok: cudaBuild !== "cuda12", cudaBuild, minDriver: 580, minCompute: "7.5" },
  };
  const selection: Selection = { ...neighbors };
  const requests: { route: string; input: string; init: RequestInit; body: unknown }[] = [];
  const unexpected: string[] = [];
  let serial = 0;
  const server = {
    selection, status,
    calls: (route: string) => requests.filter((r) => r.route === route),
    posts: () => requests.filter((r) => r.route.startsWith("POST ")).map(({ route, body }) => ({ route, body })),
    voices: () => Response.json(voiceListing),
    write: (body: { key: string; value: string }) => {
      selection[body.key] = body.value;
      return Response.json(selection);
    },
    run: (): Response | Promise<Response> => { throw new Error("Unexpected batch"); },
    create: vi.spyOn(URL, "createObjectURL").mockImplementation(() => "blob:fish-" + ++serial),
    revoke: vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => undefined),
    pause: vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => undefined),
  };
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (input: string, init: RequestInit) => {
    const route = (init.method ?? "GET") + " " + new URL(input, window.location.href).pathname;
    if (route === "PUT /settings/ui-lang") return Response.json({ ok: true });
    const body = init.body ? JSON.parse(String(init.body)) : undefined;
    requests.push({ route, input, init, body });
    switch (route) {
      case "GET /engines": return Response.json({ engines: [] });
      case "GET /voices/voxcpm/status": return Response.json({ profiles: [], devices: [], datasets: [] });
      case "GET /setup/status": return Response.json(status);
      case "GET /setup/catalogue": return Response.json({
        revision: 1, updated_at: "2026-01-01", source: "built_in", can_rollback: false, status: "current",
        overrides_count: 0, built_in_revision: 1, checked_at: null, checked_url: null, refresh_error: null,
      });
      case "GET /engine/capabilities": return Response.json({
        device: "cpu", tts_quant: "q6_k", asr_model: "parakeet", asr_label: "Parakeet",
        ffmpeg: true, languages: ["ru"], voice_modes: ["clone"], selection,
      } satisfies Capabilities);
      case "GET /engine/google/settings": return Response.json({ configured: false, source: null, environment_variable: "GOOGLE_API_KEY" });
      case "GET /voices": return server.voices();
      case select: return server.write(body);
      case batch: return server.run();
      default:
        unexpected.push(route);
        throw new Error(route);
    }
  });
  onTestFinished(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    expect(unexpected).toEqual([]);
    expect(server.calls("GET /engines")).toHaveLength(engineReads);
    for (const { route, input, init } of requests) {
      const headers = new Headers(init.headers);
      expect(input, route).toBe(BASE + route.split(" ")[1]);
      expect(headers.get("x-speech-window"), route).toMatch(/\S/);
      expect(headers.has("x-dictionary-rev"), route).toBe(false);
      expect(headers.has("x-project-rev"), route).toBe(false);
      if (route.startsWith("GET ")) expect(init.body, route).toBeUndefined();
      if (route === select || route === batch) expect(headers.get("content-type")).toBe("application/json");
      if (route === batch) expect(init.signal).toBeInstanceOf(AbortSignal);
    }
  });
  return server;
}

function stream() {
  let controller!: ReadableStreamDefaultController<Uint8Array>;
  const cancel = vi.fn();
  const body = new ReadableStream<Uint8Array>({ start(c) { controller = c; }, cancel });
  return {
    body, cancel,
    response: () => new Response(body, { headers: { "Content-Type": "text/event-stream; charset=utf-8" } }),
    send: (data: string, bytewise = false) => act(async () => {
      const bytes = new TextEncoder().encode(data);
      if (bytewise) {
        for (const byte of bytes) controller.enqueue(Uint8Array.of(byte));
      } else controller.enqueue(bytes);
    }),
    end: () => act(async () => controller.close()),
  };
}

function wav(sample: number) {
  return btoa("RIFF&\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0" + String.fromCharCode(sample, 0));
}

function brokenWav(offset: number, value: number) {
  const bytes = Uint8Array.from(atob(wav(1)), (char) => char.charCodeAt(0));
  new DataView(bytes.buffer).setUint16(offset, value, true);
  return btoa(String.fromCharCode(...bytes));
}

const result = (index: number, audio = wav(index)) =>
  `data: {"type":"task.batch.result","index":${index},\r\ndata: "result":{"text":"Привет","audio":"${audio}"}}\r\n\r\n`;
const done = 'data: {"type":"task.batch.done"}\n\n';
const end = "data: [DONE]\n\n";

async function change(element: HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!.call(element, value);
    element.dispatchEvent(new Event(element instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}

type Label = keyof typeof pr070.en.settings.fishBatch;
const label = (key: Label, n = 1) => i18n.t(`settings.fishBatch.${key}`, { n });
async function models() {
  const { container, unmount } = await mount(createElement(ModelsSection, { part: "models" }));
  const panel = () => container.querySelector<HTMLElement>('section[data-settings-part="fish-audio"]')!;
  const button = (key: Label | "cancel", n = 1) => Array.from(panel().querySelectorAll("button"))
    .find((item) => item.textContent === (key === "cancel" ? i18n.t("common.cancel") : label(key, n)))!;
  const click = (key: Label | "cancel", n = 1) => act(async () => button(key, n).click());
  const text = (index = 0) => panel().querySelectorAll("textarea")[index];
  return {
    container, panel, unmount, button, click, text,
    row: container.querySelector<HTMLElement>('[data-model="fish-audio"]'),
    alert: () => panel().querySelector('[role="alert"]')?.textContent,
    status: () => panel().querySelector('[role="status"]')?.textContent,
    audio: () => Array.from(panel().querySelectorAll("audio")),
    seed: (index = 0) => panel().querySelectorAll<HTMLInputElement>('input[inputmode="numeric"]')[index],
    start: async (value = "Привет") => {
      await click("title");
      await change(text(), value);
      await click("start");
    },
  };
}

describe("Settings → Models → Fish S2 Pro", () => {
  it("does not invent a component or a download", async () => {
    const server = http(null);
    const ui = await models();
    expect(server.calls("GET /setup/status")).toHaveLength(1);
    expect(ui.container.querySelector('[data-model="drama3"]')).not.toBeNull();
    expect(ui.row).toBeNull();
    expect(ui.panel()).toBeNull();
    expect(server.posts()).toEqual([]);
  });

  it("keeps the setup VRAM restriction instead of offering an unavailable download", async () => {
    const server = http(false);
    server.status.components.find((item) => item.id === "fish-audio")!.fitsVram = false;
    const ui = await models();
    expect(ui.row?.textContent).toContain(i18n.t("setup.noVramShort"));
    expect(ui.row?.textContent).not.toContain(i18n.t("setup.downloadOne"));
    expect(server.posts()).toEqual([]);
  });

  it("offers the normal download confirmation only on demand and cancels it without a POST", async () => {
    const server = http(false, "cuda13");
    const ui = await models();
    expect(ui.panel().textContent).toContain(i18n.t("settings.notInstalled"));
    expect(ui.button("title")).toBeUndefined();
    expect(ui.panel().querySelector("a")?.href).toBe("https://huggingface.co/fishaudio/s2-pro/blob/1de9996b6be38b745688de084d87a5633f714e4e/LICENSE.md");
    const title = i18n.t("settings.dlTitle", { name: "fish-audio" });
    expect(document.body.textContent).not.toContain(title);
    const download = Array.from(ui.row!.querySelectorAll("button")).find((b) => b.textContent === i18n.t("setup.downloadOne"))!;
    await act(async () => download.click());
    expect(document.body.textContent).toContain(title);
    expect(server.posts()).toEqual([]);
    const cancel = Array.from(document.querySelectorAll("button")).find((b) => b.textContent === i18n.t("common.cancel"))!;
    await act(async () => cancel.click());
    expect(document.body.textContent).not.toContain(title);
    expect(server.posts()).toEqual([]);
    expect(server.calls("GET /voices")).toHaveLength(0);
  });

  it("does not equate NVIDIA or cuda13Ok with an available CUDA build", async () => {
    const server = http(true, null);
    const ui = await models();
    expect(ui.panel().textContent).toContain(i18n.t("setup.installed"));
    expect(ui.alert()).toBe(label("cudaMissing"));
    await ui.start();
    expect(ui.button("start").disabled).toBe(true);
    expect(server.posts()).toEqual([]);
  });

  it("persists only the three Fish slots, follows selection refresh and keeps the draft on refusal", async () => {
    const server = http(true, "cuda13");
    const ui = await models();
    expect(ui.row?.textContent).toContain(i18n.t("settings.redownload"));
    expect(server.calls("GET /voices")).toHaveLength(0);
    await ui.click("title");
    expect(ui.button("start").disabled).toBe(false);
    const [backend, codec] = ui.panel().querySelectorAll("select");
    const cache = ui.panel().querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    expect([backend.value, codec.value, cache.checked]).toEqual(["auto", "32", false]);
    expect(Array.from(backend.options, (o) => o.value)).toEqual(["auto", "gpu"]);
    expect(Array.from(codec.options, (o) => o.textContent)).toEqual(["0", "32", "64"]);
    await change(ui.text(), "Черновик");
    await change(backend, "gpu");
    await change(codec, "0");
    await act(async () => cache.click());
    expect([backend.value, codec.value, cache.checked]).toEqual(["gpu", "0", true]);
    expect(server.calls("GET /engine/capabilities")).toHaveLength(4);
    expect(server.calls("GET /setup/status")).toHaveLength(4);
    server.write = () => Response.json({ error: "rejected" }, { status: 409 });
    await change(codec, "64");
    expect(ui.alert()).toBe(label("saveFailed"));
    expect(ui.text().value).toBe("Черновик");
    expect(codec.value).toBe("0");
    expect(server.posts()).toEqual([
      { route: select, body: { key: "fish_audio_backend", value: "gpu" } },
      { route: select, body: { key: "fish_audio_codec_window", value: "0" } },
      { route: select, body: { key: "fish_audio_cache", value: "1" } },
      { route: select, body: { key: "fish_audio_codec_window", value: "64" } },
    ]);
    expect(server.selection).toMatchObject(neighbors);
    expect(ui.container.querySelector<HTMLSelectElement>('[data-model="higgs-q6_k"] select')?.value).toBe("higgs-q6_k");
    expect(ui.container.querySelector('[data-settings-part="higgs_model"]')).not.toBeNull();
    expect(ui.container.querySelector<HTMLSelectElement>("#drama-vram")?.value).toBe("6");
  });

  it("translates the mounted labels and an existing validation alert in all seven languages", async () => {
    http();
    const ui = await models();
    const previous = i18n.language;
    try {
      await ui.click("title");
      await ui.click("start");
      expect(LANGS).toContain("tr");
      for (const lang of LANGS) {
        await act(async () => { await i18n.changeLanguage(lang); });
        const strings = pr070[lang].settings.fishBatch;
        expect(ui.panel().textContent).toContain(strings.hint);
        expect(ui.button("title").textContent).toBe(strings.title);
        expect(ui.button("start").textContent).toBe(strings.start);
        expect(ui.text().parentElement?.textContent).toContain(strings.text.replace("{{n}}", "1"));
        expect(ui.alert()).toBe(strings.invalidText.replace("{{n}}", "1"));
      }
    } finally {
      await ui.unmount();
      await i18n.changeLanguage(previous);
    }
  });
});

describe("Fish batch through the real HTTP client", () => {
  it("checks Unicode limits and u32 seeds without truncating, renumbers fields and caps the batch at four", async () => {
    const server = http();
    const ui = await models();
    await ui.click("title");
    const limit = "Я".repeat(1199) + "𐍈";
    for (const value of ["", " \n ", "а\0б", limit + "я"]) {
      await change(ui.text(), value);
      await ui.click("start");
      expect(ui.alert()).toBe(label("invalidText"));
      expect(ui.text().value).toBe(value);
    }
    await change(ui.text(), limit);
    for (const seed of ["-1", "1.5", "1e4", "4294967296", " "]) {
      await change(ui.seed(), seed);
      await ui.click("start");
      expect(ui.alert()).toBe(label("invalidSeed"));
      expect(ui.seed().value).toBe(seed);
    }
    await change(ui.seed(), "4294967295");
    for (let i = 1; i < 4; i++) {
      await ui.click("add");
      await ui.click("start");
      expect(ui.alert()).toBe(label("invalidText", i + 1));
      await change(ui.text(i), String(i));
    }
    expect(ui.button("add").disabled).toBe(true);
    expect(server.posts()).toEqual([]);
    await ui.click("remove", 2);
    expect(ui.text(1).value).toBe("2");
    await ui.click("add");
    await change(ui.text(3), "четыре");
    server.run = stream().response;
    await ui.click("start");
    expect(server.posts()).toEqual([{ route: batch, body: { requests: [
      { text: limit, seed: 4294967295 }, { text: "2" }, { text: "3" }, { text: "четыре" },
    ] } }]);
    await ui.click("cancel");
  });

  it("posts a transcribed voice and seed zero once, decodes fragmented UTF-8 SSE and orders playable WAVs by index", async () => {
    const server = http();
    const source = stream();
    server.run = source.response;
    const ui = await models();
    await ui.click("title");
    expect(server.calls("GET /voices")).toHaveLength(1);
    const voice = ui.panel().querySelectorAll("select")[2];
    expect(Array.from(voice.options, (o) => [o.value, o.disabled])).toEqual([
      ["", false], ["Ольга", false], ["Bob", true], ["Chris", true],
    ]);
    expect(voice.options[2].textContent).toContain(label("noTranscript"));
    await change(ui.text(), "Привет!");
    await change(ui.seed(), "0");
    await change(voice, "Bob");
    await ui.click("start");
    expect(ui.alert()).toBe(label("noTranscript"));
    expect(server.posts()).toEqual([]);
    await change(voice, "Ольга");
    await ui.click("add");
    await change(ui.text(1), "Мир");
    await act(async () => {
      ui.button("start").click();
      ui.button("start").click();
    });
    expect(server.posts()).toEqual([{ route: batch, body: { requests: [
      { text: "Привет!", voice: "Ольга", seed: 0 }, { text: "Мир" },
    ] } }]);
    expect(server.calls(batch)[0].init.signal?.aborted).toBe(false);
    expect(ui.button("start").disabled).toBe(true);
    expect(ui.status()).toBe(label("running"));
    await source.send(": keep-alive\r\n\r\n" + result(1).slice(0, -1), true);
    expect(server.create).not.toHaveBeenCalled();
    await source.send("\n", true);
    expect(ui.audio()[0].getAttribute("aria-label")).toBe(label("play", 2));
    await source.send(result(0), true);
    expect(ui.status()).toBe(label("running"));
    await source.send(done);
    expect(ui.status()).toBe(label("running"));
    await source.send(end);
    expect(ui.status()).toBe(label("done"));
    expect(ui.alert()).toBeUndefined();
    expect(source.body.locked).toBe(false);
    expect(ui.audio().map((audio) => [audio.controls, audio.src])).toEqual([[true, "blob:fish-2"], [true, "blob:fish-1"]]);
    const links = ui.panel().querySelectorAll<HTMLAnchorElement>("a[download]");
    expect(Array.from(links, (link) => [link.textContent, link.href, link.download])).toEqual([
      [label("download", 1), "blob:fish-2", "fish-1.wav"], [label("download", 2), "blob:fish-1", "fish-2.wav"],
    ]);
    for (const [i, [blob]] of server.create.mock.calls.entries()) {
      expect(blob).toBeInstanceOf(Blob);
      if (blob instanceof Blob) {
        expect(blob.type).toBe("audio/wav");
        expect(btoa(String.fromCharCode(...new Uint8Array(await blob.arrayBuffer())))).toBe(wav(1 - i));
      }
    }
    server.run = stream().response;
    await ui.click("start");
    expect(ui.audio()).toHaveLength(0);
    expect(server.pause).toHaveBeenCalledTimes(2);
    expect(server.revoke.mock.calls).toEqual([["blob:fish-1"], ["blob:fish-2"]]);
    await ui.click("cancel");
  });

  it.each([
    ["unknown format", 20, 0],
    ["zero channels", 22, 0],
    ["zero sample rate", 24, 0],
    ["inconsistent byte rate", 28, 8000],
    ["inconsistent block alignment", 32, 1],
    ["zero bit depth", 34, 0],
    ["one PCM16 byte plus padding", 40, 1],
  ] as const)("rejects %s even with both completion events", async (_, offset, value) => {
    const server = http();
    const source = stream();
    server.run = source.response;
    const ui = await models();
    await ui.start();
    await source.send(result(0, brokenWav(offset, value)) + done + end);
    expect(ui.alert()).toBe(label("streamInvalid"));
    expect(ui.status()).toBeUndefined();
    expect(ui.audio()).toHaveLength(0);
    expect(server.create).not.toHaveBeenCalled();
    expect(source.body.locked).toBe(false);
    expect(source.cancel).toHaveBeenCalledTimes(1);
    expect(ui.button("start").disabled).toBe(false);
  });

  it("clears an earlier recording when the next WAV has no whole frame", async () => {
    const server = http();
    const source = stream();
    server.run = source.response;
    const ui = await models();
    await ui.click("title");
    await ui.click("add");
    await change(ui.text(), "Первый");
    await change(ui.text(1), "Второй");
    await ui.click("start");
    await source.send(result(0));
    expect(ui.audio()).toHaveLength(1);
    await source.send(result(1, brokenWav(40, 1)) + done + end);
    expect(ui.alert()).toBe(label("streamInvalid"));
    expect(ui.status()).toBeUndefined();
    expect(ui.audio()).toHaveLength(0);
    expect(server.pause).toHaveBeenCalled();
    expect(server.revoke).toHaveBeenCalledExactlyOnceWith("blob:fish-1");
    expect(source.body.locked).toBe(false);
  });

  it.each([
    ["PCM24", 1, 1, 24, false],
    ["stereo PCM16", 1, 2, 16, false],
    ["float32", 3, 1, 32, false],
    ["extensible stereo PCM24", 1, 2, 24, true],
  ] as const)("accepts a whole %s frame at 44100 Hz with padded RIFF chunks", async (_, format, channels, bits, extensible) => {
    const frameBytes = channels * bits / 8;
    const formatLength = extensible ? 40 : 16;
    const junkOffset = 20 + formatLength;
    const bytes = new Uint8Array(junkOffset + 18 + frameBytes + frameBytes % 2);
    bytes.set(Uint8Array.from(atob(wav(1)).slice(0, 36), (char) => char.charCodeAt(0)));
    const view = new DataView(bytes.buffer);
    view.setUint32(4, bytes.length - 8, true);
    view.setUint32(16, formatLength, true);
    view.setUint16(20, extensible ? 0xfffe : format, true);
    view.setUint16(22, channels, true);
    view.setUint32(24, 44100, true);
    view.setUint32(28, 44100 * frameBytes, true);
    view.setUint16(32, frameBytes, true);
    view.setUint16(34, bits, true);
    if (extensible) {
      view.setUint16(36, 22, true);
      view.setUint16(38, bits, true);
      view.setUint32(44, format, true);
      bytes.set([0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113], 48);
    }
    bytes.set(new TextEncoder().encode("JUNK\x01\0\0\0x\0data"), junkOffset);
    view.setUint32(junkOffset + 14, frameBytes, true);
    const server = http();
    const source = stream();
    server.run = source.response;
    const ui = await models();
    await ui.start();
    await source.send(result(0, btoa(String.fromCharCode(...bytes))) + done + end);
    expect(ui.alert()).toBeUndefined();
    expect(ui.status()).toBe(label("done"));
    expect(ui.audio()).toHaveLength(1);
  });

  it.each([
    ["duplicate", result(0) + result(0) + done + end, "streamInvalid"],
    ["out of range", result(1) + done + end, "streamInvalid"],
    ["negative", result(-1, wav(1)), "streamInvalid"],
    ["fractional", result(0.5), "streamInvalid"],
    ["empty", result(0, ""), "streamInvalid"],
    ["invalid base64", result(0, "!!!"), "streamInvalid"],
    ["not WAV", result(0, btoa("RIFF1234WAVE")), "streamInvalid"],
    ["empty data", result(0, btoa(atob(wav(1)).slice(0, 40).replace("&", "$") + "\0\0\0\0")), "streamInvalid"],
    ["broken JSON", 'data: {"type":\n\n', "streamInvalid"],
    ["late result", result(0) + done + result(0) + end, "streamInvalid"],
    ["missing index", done + end, "incomplete"],
    ["early sentinel", end, "incomplete"],
    ["no done event", result(0) + end, "incomplete"],
  ] as const)("rejects %s without a successful status", async (_, data, error) => {
    const server = http();
    const source = stream();
    server.run = source.response;
    const ui = await models();
    await ui.start();
    await source.send(data);
    expect(ui.alert()).toBe(label(error));
    expect(ui.status()).toBeUndefined();
    expect(ui.button("start").disabled).toBe(false);
    expect(ui.audio()).toHaveLength(0);
    expect(source.body.locked).toBe(false);
    expect(source.cancel).toHaveBeenCalledTimes(1);
  });

  it.each(["", result(0).slice(0, -4), result(0) + done, result(0) + done + end.trim()])("requires a complete final event before EOF: %#", async (data) => {
    const server = http();
    const source = stream();
    server.run = source.response;
    const ui = await models();
    await ui.start();
    if (data) await source.send(data);
    await source.end();
    expect(ui.alert()).toBe(label("incomplete"));
    expect(ui.status()).toBeUndefined();
    expect(source.body.locked).toBe(false);
  });

  it("renders HTTP and SSE errors as text, keeps input, and never leaves an empty alert", async () => {
    const server = http();
    const message = "<b>CUDA занята</b>";
    const error = { message };
    server.run = () => Response.json({ error }, { status: 503 });
    const ui = await models();
    await ui.start();
    const expected = i18n.t("settings.fishBatch.requestFailed", { message });
    expect(ui.alert()).toBe(expected);
    expect(ui.panel().querySelector("b")).toBeNull();
    for (const body of ["", "<html>Bad gateway</html>", '{"error":{"message":" "}}']) {
      server.run = () => new Response(body, { status: 500 });
      await ui.click("start");
      expect(ui.alert()).toBe(label("streamInvalid"));
    }
    server.run = () => { throw new TypeError("offline"); };
    await ui.click("start");
    expect(ui.alert()).toBe(label("networkFailed"));
    const source = stream();
    server.run = source.response;
    await ui.click("start");
    await source.send("data: " + JSON.stringify({ type: "error", error }) + "\n\n", true);
    expect(ui.alert()).toBe(expected);
    expect(ui.status()).toBeUndefined();
    expect(ui.text().value).toBe("Привет");
  });

  it("surfaces a voice listing failure and still permits explicit reference-free speech", async () => {
    const server = http();
    server.voices = () => new Response(null, { status: 500 });
    server.run = stream().response;
    const ui = await models();
    await ui.start();
    expect(ui.alert()).toBe(label("voicesFailed"));
    expect(server.posts()).toEqual([{ route: batch, body: { requests: [{ text: "Привет" }] } }]);
    await ui.click("cancel");
  });

  it.each(["cancel", "title", "unmount"] as const)("aborts and releases partial results on %s, then starts cleanly", async (action) => {
    const server = http(true, "cuda12", action === "unmount" ? 2 : 1);
    const first = stream();
    server.run = first.response;
    let ui = await models();
    await ui.start();
    await first.send(result(0));
    expect(ui.audio()).toHaveLength(1);
    const signal = server.calls(batch)[0].init.signal!;
    if (action === "unmount") await ui.unmount();
    else await ui.click(action);
    expect(signal.aborted).toBe(true);
    expect(first.cancel).toHaveBeenCalledTimes(1);
    expect(first.body.locked).toBe(false);
    expect(server.pause).toHaveBeenCalled();
    expect(server.revoke).toHaveBeenCalledWith("blob:fish-1");
    if (action === "unmount") ui = await models();
    if (action === "cancel") expect(ui.status()).toBe(label("cancelled"));
    else await ui.click("title");
    const second = stream();
    server.run = second.response;
    await change(ui.text(), "Новый");
    await ui.click("start");
    expect(ui.audio()).toHaveLength(0);
    expect(server.calls(batch).at(-1)?.init.signal?.aborted).toBe(false);
    await second.send(result(0) + done + end);
    expect(ui.status()).toBe(label("done"));
    expect(ui.audio().map((player) => player.src)).toEqual(["blob:fish-2"]);
    await ui.unmount();
    expect(server.revoke).toHaveBeenCalledWith("blob:fish-2");
  });

  it("ignores a late HTTP response after cancellation and a new start", async () => {
    const server = http();
    let resolve!: (response: Response) => void;
    server.run = () => new Promise<Response>((accept) => { resolve = accept; });
    const ui = await models();
    await ui.start();
    await ui.click("cancel");
    const current = stream();
    server.run = current.response;
    await ui.click("start");
    const late = stream();
    await act(async () => resolve(late.response()));
    expect(late.body.locked).toBe(false);
    expect(late.cancel).toHaveBeenCalledTimes(1);
    expect(ui.status()).toBe(label("running"));
    expect(ui.alert()).toBeUndefined();
    await current.send(result(0) + done + end);
    expect(ui.status()).toBe(label("done"));
    expect(server.create).toHaveBeenCalledTimes(1);
  });
});

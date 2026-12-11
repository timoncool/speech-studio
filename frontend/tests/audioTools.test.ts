import { afterEach, describe, expect, it, vi } from "vitest";
import { audioEvents, decisionStep } from "../src/lib/audioTools";

function response(parts: string[]) {
  const encoder = new TextEncoder();
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response(new ReadableStream({
    start(controller) {
      for (const part of parts) controller.enqueue(encoder.encode(part));
      controller.close();
    },
  }))));
}

afterEach(() => vi.unstubAllGlobals());

describe("audio tool streams", () => {
  it("keeps the native request index across fragmented SSE frames", async () => {
    response(['data: {"type":"task.batch.result",', '"index":2}\r\n\r', '\ndata: [DONE]\r\n\r\n']);
    const seen = [];
    for await (const event of audioEvents("/test", {}, "incomplete")) seen.push(event.index);
    expect(seen).toEqual([2]);
  });

  it("rejects a broken stream and reports an error from the server", async () => {
    response(['data: {"type":"error","error":{"message":"unavailable"}}\n\n']);
    await expect(audioEvents("/test", {}, "incomplete").next()).rejects.toThrow("unavailable");
    response(['data: {"type":"task.batch.done"}\n\n']);
    const events = audioEvents("/test", {}, "incomplete");
    await events.next();
    await expect(events.next()).rejects.toThrow("incomplete");
  });

  it("decodes utf-8 labels from a Jev decision event", () => {
    const step = { time_seconds: 0.16, response: { answers: { q1: { choice: "中文" } } } };
    const payload = Buffer.from(JSON.stringify(step), "utf8").toString("base64");
    expect(decisionStep(payload)).toEqual(step);
  });
});

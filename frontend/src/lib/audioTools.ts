import { apiFetch, BASE } from "./api";

export type FishRequest = { text: string; voice?: string; seed?: number };

export class FishBatchError extends Error {
  readonly reason: "requestFailed" | "streamInvalid" | "incomplete";

  constructor(reason: FishBatchError["reason"], message?: string) {
    super(message);
    this.reason = reason;
  }
}

function serverError(body: unknown): FishBatchError {
  if (body && typeof body === "object" && "error" in body) {
    const error = body.error;
    if (error && typeof error === "object" && "message" in error &&
        typeof error.message === "string" && error.message.trim()) {
      return new FishBatchError("requestFailed", error.message.trim());
    }
  }
  return new FishBatchError("streamInvalid");
}

function decodeWav(audio: unknown): Blob {
  const invalid = new FishBatchError("streamInvalid");
  if (typeof audio !== "string") throw invalid;
  let binary: string;
  try {
    binary = atob(audio);
  } catch {
    throw invalid;
  }
  if (!binary.startsWith("RIFF") || binary.slice(8, 12) !== "WAVE") throw invalid;
  const bytes = Uint8Array.from(binary, (char) => char.charCodeAt(0));
  const view = new DataView(bytes.buffer);
  if (view.getUint32(4, true) !== bytes.length - 8) throw invalid;
  let frameBytes = 0;
  let hasFrames = false;
  for (let offset = 12; offset < bytes.length;) {
    if (offset + 8 > bytes.length) throw invalid;
    const chunk = binary.slice(offset, offset + 4);
    const length = view.getUint32(offset + 4, true);
    const start = offset + 8;
    offset = start + length + (length % 2);
    if (offset > bytes.length) throw invalid;
    if (chunk === "fmt ") {
      if (frameBytes || length < 16) throw invalid;
      let format = view.getUint16(start, true);
      const channels = view.getUint16(start + 2, true);
      const rate = view.getUint32(start + 4, true);
      const byteRate = view.getUint32(start + 8, true);
      frameBytes = view.getUint16(start + 12, true);
      const bits = view.getUint16(start + 14, true);
      if (format === 0xfffe) {
        // WAVE_FORMAT_EXTENSIBLE stores the actual format in the subtype GUID.
        if (length < 40 || view.getUint16(start + 16, true) !== 22) throw invalid;
        const validBits = view.getUint16(start + 18, true);
        if (!validBits || validBits > bits) throw invalid;
        format = view.getUint32(start + 24, true);
        if (binary.slice(start + 28, start + 40) !== "\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71") throw invalid;
      }
      const pcm = format === 1 && [8, 16, 24, 32].includes(bits);
      const float = format === 3 && (bits === 32 || bits === 64);
      if ((!pcm && !float) || !channels || !rate) throw invalid;
      if (frameBytes !== channels * (bits / 8) || byteRate !== rate * frameBytes) throw invalid;
    } else if (chunk === "data") {
      if (!frameBytes || length < frameBytes || length % frameBytes !== 0) throw invalid;
      hasFrames = true;
    }
  }
  if (!hasFrames) throw invalid;
  return new Blob([bytes], { type: "audio/wav" });
}

async function* eventData(body: ReadableStream<Uint8Array>, signal: AbortSignal) {
  const reader = body.getReader();
  const decoder = new TextDecoder("utf-8", { fatal: true });
  const fragments: string[] = [];
  let data: string[] = [];
  let cancellation: Promise<void> | undefined;
  const cancel = () => { cancellation = reader.cancel(); };
  signal.addEventListener("abort", cancel, { once: true });
  try {
    while (true) {
      signal.throwIfAborted();
      const chunk = await reader.read();
      signal.throwIfAborted();
      let decoded: string;
      try {
        decoded = decoder.decode(chunk.value, { stream: !chunk.done });
      } catch {
        throw new FishBatchError("streamInvalid");
      }
      // A single base64 line can span many chunks. Scan each chunk only once.
      const lines = decoded.split("\n");
      for (let i = 0; i < lines.length - 1; i++) {
        signal.throwIfAborted();
        fragments.push(lines[i]);
        const raw = fragments.join("");
        fragments.length = 0;
        const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
        if (line === "") {
          if (data.length) yield data.join("\n");
          data = [];
        } else if (line === "data" || line.startsWith("data:")) {
          data.push(line.slice(5).replace(/^ /, ""));
        }
      }
      fragments.push(lines[lines.length - 1]);
      if (chunk.done) return;
    }
  } finally {
    signal.removeEventListener("abort", cancel);
    try {
      await (cancellation ?? reader.cancel());
    } finally {
      reader.releaseLock();
    }
  }
}

export async function fishBatch(requests: FishRequest[], signal: AbortSignal, onAudio: (index: number, wav: Blob) => void) {
  const response = await apiFetch(BASE + "/audio-tools/fish/batch", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ requests }), signal,
  });
  if (!response.ok) {
    let body: unknown;
    try {
      body = await response.json();
    } catch {
      throw new FishBatchError("streamInvalid");
    }
    throw serverError(body);
  }
  const invalid = new FishBatchError("streamInvalid");
  if (!response.body || response.headers.get("Content-Type")?.split(";")[0].trim().toLowerCase() !== "text/event-stream") throw invalid;
  const indices = new Set<number>();
  let done = false;
  for await (const data of eventData(response.body, signal)) {
    signal.throwIfAborted();
    if (data === "[DONE]") {
      if (!done) throw new FishBatchError("incomplete");
      return;
    }
    let event: unknown;
    try {
      event = JSON.parse(data);
    } catch {
      throw invalid;
    }
    if (!event || typeof event !== "object" || !("type" in event)) throw invalid;
    if (event.type === "error") throw serverError(event);
    if (done) throw invalid;
    if (event.type === "task.batch.done") {
      if (indices.size !== requests.length) throw new FishBatchError("incomplete");
      done = true;
    } else if (event.type === "task.batch.result") {
      if (!("index" in event) || !("result" in event)) throw invalid;
      const { index, result } = event;
      if (typeof index !== "number" || !Number.isInteger(index) || index < 0 || index >= requests.length || indices.has(index)) throw invalid;
      if (!result || typeof result !== "object" || !("audio" in result)) throw invalid;
      indices.add(index);
      onAudio(index, decodeWav(result.audio));
    } else {
      throw invalid;
    }
  }
  throw new FishBatchError("incomplete");
}

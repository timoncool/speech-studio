import { engineOf, voiceOf } from "../speech";
import type { ActingEditor } from "./editor";
import type { Audition } from "./managedTake";
import { historyChannel } from "./transport";
import type { Effective } from "./types";

export function referenceTarget(editor: ActingEditor | null, driver: Audition) {
  const block = driver.block;
  if (!editor || !block || block.match_previous || block.own_ref) return;
  const scope = editor.scopes.get(block.id);
  if (!scope?.role || scope.audition !== driver || scope.source === "off") return;
  const channel = historyChannel(editor.pid, editor.revision, driver);
  const project = channel?.project;
  if (!channel || !project || !project.chapters.some(chapter => chapter.blocks.includes(block))) return;
  const engine = engineOf(project, block);
  const voice = voiceOf(project, block);
  if (!voice || (engine !== "qwen3-tts" && engine !== "qwen3-tts-ru")) return;
  return { channel, voice, role_id: scope.role, block_id: block.id };
}

export type ReferenceTarget = NonNullable<ReturnType<typeof referenceTarget>>;

export function referenceWav(bytes: unknown) {
  const invalid = () => Error("invalid_reference_wav");
  if (!(bytes instanceof ArrayBuffer) || bytes.byteLength < 44) throw invalid();
  const view = new DataView(bytes);
  if (view.getUint32(0) !== 0x52494646 || view.getUint32(4, true) !== bytes.byteLength - 8
    || view.getUint32(8) !== 0x57415645) throw invalid();
  let rate = 0;
  let stride = 0;
  for (let offset = 12; offset + 8 <= bytes.byteLength;) {
    const tag = view.getUint32(offset);
    const size = view.getUint32(offset + 4, true);
    offset += 8;
    if (offset + size > bytes.byteLength) throw invalid();
    if (tag === 0x666d7420) {
      if (rate || size < 16 || view.getUint16(offset + 2, true) !== 1) throw invalid();
      rate = view.getUint32(offset + 4, true);
      stride = view.getUint16(offset + 12, true);
      if (!rate || stride < 1 || stride > 4 || stride * 8 !== view.getUint16(offset + 14, true)) throw invalid();
    } else if (tag === 0x64617461) {
      if (!stride || !size || size % stride || offset + size !== bytes.byteLength) throw invalid();
      return { frames: size / stride, rate, blob: new Blob([bytes], { type: "audio/wav" }) };
    }
    offset += size + size % 2;
  }
  throw invalid();
}

export type Recording = ReturnType<typeof referenceWav> & { url: string };

export function playedFrames(audio: HTMLAudioElement, recording: Recording) {
  const { frames, rate, url } = recording;
  if (audio.error || audio.seeking || audio.muted || !audio.volume || audio.currentSrc !== url
    || audio.src !== url || Math.round(audio.duration * rate) !== frames) return;
  const ranges = audio.played;
  const played: [number, number][] = [];
  let next = 0;
  for (let i = 0; i < ranges.length; i++) {
    const from = Math.round(ranges.start(i) * rate);
    const to = Math.round(ranges.end(i) * rate);
    if (from !== next || !(to > from)) return;
    played.push([from, to]);
    next = to;
  }
  if (next === frames) return played;
}

export async function reviewReference(driver: Audition, target: ReferenceTarget, mode: Effective,
  transcript: string | undefined, signal: AbortSignal,
  listen: (wav: ReturnType<typeof referenceWav>) => Promise<[number, number][]>) {
  const { channel, block_id, role_id } = target;
  const trial = driver.trial();
  const plan = await channel.reviewedPlan(trial, async (request_id, send) => {
    const body = { request_id, block_id, role_id, mode };
    const wav = await send("audio", { ...body, action: "reference_audio" });
    signal.throwIfAborted();
    const played = await listen(referenceWav(wav));
    signal.throwIfAborted();
    const reply = await send("reference", { ...body, action: "confirm",
      decision: { consent: true, played, ...(mode === "in_context" && { transcript }) },
    }) as { confirmed: boolean; plan_mode: Effective };
    signal.throwIfAborted();
    if (reply?.confirmed !== true || reply.plan_mode !== mode) throw Error("reference_mismatch");
  });
  signal.throwIfAborted();
  return { trial, plan };
}

import { activeTake, managedTakeProjection, sameRecording, speechApi, type Block, type Take } from "../speech";
import { historyChannel } from "./transport";
import type { Candidate } from "./types";

export type AuditionOperation = "plan" | "request" | "status" | "cancel" | "audio" | "recheck" | "accept";
type Send = (operation: AuditionOperation, body: unknown) => Promise<unknown>;
export type Audition = ReturnType<typeof createAudition>;
export type Trial = ReturnType<Audition["trial"]>;
export type Review = {
  ready: true; request_id: string; constraints: string[]; losses: string[]; render_key: string; target_key: string;
};
export type PendingTrial = { revision: number; role: string; block: Block; plan: Review; cancelled: boolean };
export type Published = Extract<Awaited<ReturnType<Trial["status"]>>, { status: "done" }>;

const sampleRate = 24000;
const invalid = () => Error("acting_response");
const strings = (value: unknown): value is string[] =>
  Array.isArray(value) && value.every(item => typeof item === "string" && item.trim());
const key = (value: unknown): value is string => typeof value === "string" && !!value.trim();

function recordingBlob(wav: unknown, frames: number) {
  if (!(wav instanceof ArrayBuffer) || wav.byteLength !== 44 + frames * 2) throw invalid();
  const header = new DataView(wav);
  if (header.getUint32(0) !== 0x52494646 || header.getUint32(4, true) !== wav.byteLength - 8
    || header.getUint32(8) !== 0x57415645 || header.getUint32(12) !== 0x666d7420
    || header.getUint32(16, true) !== 16 || header.getUint16(20, true) !== 1 || header.getUint16(22, true) !== 1
    || header.getUint32(24, true) !== sampleRate || header.getUint32(28, true) !== sampleRate * 2
    || header.getUint16(32, true) !== 2 || header.getUint16(34, true) !== 16
    || header.getUint32(36) !== 0x64617461 || header.getUint32(40, true) !== frames * 2) throw invalid();
  return new Blob([wav], { type: "audio/wav" });
}

function confirmationToken(reply: { confirmation: string }) {
  if (Object.keys(reply).length !== 1 || typeof reply.confirmation !== "string"
    || !/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(reply.confirmation)) throw invalid();
  return reply.confirmation;
}

function checkAccepted(reply: { accepted: boolean }) {
  if (reply?.accepted !== true || Object.keys(reply).length !== 1) throw invalid();
}

export function historicalTake(driver: Audition, revision: number, role: string, take: Take) {
  const channel = historyChannel(driver.pid, revision, driver);
  if (!channel) return;
  const send = channel.send;
  return {
    current: channel.current,
    async listen() {
      const frames = Math.round(take.duration * sampleRate);
      if (!Number.isSafeInteger(frames) || frames <= 0) throw invalid();
      const wav = await send("audio", { block_id: driver.block.id, role_id: role, take: take.n, cut: [0, frames] });
      return recordingBlob(wav, frames);
    },
    async preview() {
      const plan = await driver.trial().plan();
      const { request_id } = plan;
      let confirmation: string | undefined;
      return {
        plan,
        async recheck() {
          const reply = await send("recheck", { request_id, take: take.n, accepted_losses: plan.losses });
          confirmation = confirmationToken(reply as { confirmation: string });
        },
        async accept() {
          if (!confirmation) throw invalid();
          const body = { request_id, confirmation };
          confirmation = undefined;
          checkAccepted(await send("accept", body) as { accepted: boolean });
          driver.refresh(revision + 1);
        },
        async cancel() {
          confirmation = undefined;
          if (!channel.current()) return;
          const reply = await send("cancel", { request_id }) as { status: string; rev: number };
          if (reply?.status !== "cancelled" || reply.rev !== revision) throw invalid();
        },
      };
    },
  };
}

export function createAudition(pid: string, revision: number, block: Block, text: string, language: string, role: string,
  send: Send, current: () => boolean, refresh: (revision?: number) => void,
  remember: (trial: PendingTrial | undefined) => void, pending?: PendingTrial) {
  const original = activeTake(block);
  const protectedTake = block.pinned != null || block.approved_take != null || block.review === "approved";
  return {
    original, pid, current, refresh, protectedTake, language, text, pending, block,
    dismiss() {
      if (!current()) return;
      remember(undefined);
      refresh();
    },
    trial() {
      const request_id = pending ? pending.plan.request_id : crypto.randomUUID();
      const candidate: Candidate = {
        request_id, expected_revision: revision, check: true,
        performance: { plan_id: request_id, route: "tts_style", variant: "style", budget: 1 },
      };
      return {
        async plan() {
          const reply = await send("plan", {
            candidate, block_id: block.id, role_id: role,
            confirmed: { language: true, reading: true, protected: protectedTake },
          }) as Review;
          if (reply?.ready !== true || reply.request_id !== request_id || !strings(reply.constraints)
            || !strings(reply.losses) || !key(reply.render_key) || !key(reply.target_key)) throw invalid();
          return reply;
        },
        async start(plan: Review) {
          if (pending || plan.request_id !== request_id) throw invalid();
          remember({ revision, role, block, plan, cancelled: false });
          const reply = await send("request", { request_id, accepted_losses: plan.losses }) as { submitted: boolean; request_id: string };
          if (reply?.submitted !== true || reply.request_id !== request_id) throw invalid();
        },
        async status(plan: Review, cancel = false) {
          if (cancel) remember({ revision, role, block, plan, cancelled: true });
          const reply = await send(cancel ? "cancel" : "status", { request_id }) as {
            rev: number; take: number | null; status: "queued" | "running" | "cancelling" | "cancelled" | "error" | "done";
          };
          if (reply?.status !== "done") {
            if (reply?.rev !== revision || reply.take !== null ||
              !["queued", "running", "cancelling", "cancelled", "error"].includes(reply.status)) throw invalid();
            if (reply.status === "cancelled" || reply.status === "error") remember(undefined);
            return { status: reply.status } as const;
          }
          if (reply.rev !== revision + 1 || !reply.take || !Number.isSafeInteger(reply.take)
            || reply.take < 1 || block.takes.some(t => t.n === reply.take)) throw invalid();
          // A normal GET would advance the editor's revision and revoke the lease holding this trial.
          const project = await speechApi.peek(pid);
          const blocks = project.chapters.flatMap(c => c.blocks.filter(b => b.id === block.id));
          const next = blocks[0];
          const takes = next.takes.filter(t => t.n === reply.take);
          const take = takes[0];
          const links = project.performance?.takes?.filter(t => t.blockId === block.id && t.take === reply.take);
          const managed = managedTakeProjection(project, block.id, reply.take);
          if (!current() || blocks.length !== 1 || next.active !== block.active || next.text !== block.text
            || (block.active != null && !sameRecording(original, activeTake(next)))
            || takes.length !== 1 || take.key !== plan.render_key || take.source !== "managed" || take.cut != null
            || !managed?.managed || managed.plan_id !== request_id || links?.length !== 1
            || links[0].planId !== request_id || links[0].recipeHash !== managed.recipe_hash
            || links[0].renderKey !== plan.render_key || links[0].targetKey !== plan.target_key) throw invalid();
          const frames = Math.round(take.duration * sampleRate);
          if (!Number.isSafeInteger(frames) || frames <= 0) throw invalid();
          const checked = links[0].qc === "passed" && take.qc?.text_checked === true && take.qc.passed === true;
          return { status: "done" as const, take, checked, frames };
        },
        async audio(frames: number) {
          const wav = await send("audio", { request_id, cut: [0, frames] });
          return recordingBlob(wav, frames);
        },
        async recheck() {
          const reply = await send("recheck", { request_id }) as { confirmation: string };
          return confirmationToken(reply);
        },
        async accept(confirmation: string) {
          const reply = await send("accept", { request_id, confirmation }) as { accepted: boolean };
          checkAccepted(reply);
          remember(undefined);
          refresh(revision + 2);
        },
      };
    },
  };
}

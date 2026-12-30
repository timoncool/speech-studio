import type { Chapter } from "../speech";
import type { Qc } from "./types";

type Header = { request_id: string; expected_revision: number };
type Preview = Header & { chapter: string; selected_ids: string[]; resume?: string };
export type Start = Header & { batch_plan_id: string; accepted: { block: string; losses: string[] }[] };
export type BatchBody = Preview | Start | (Header & { batch_id: string });
export type BatchOperation = "preview" | "start" | "status" | "cancel";
export type BatchDriver = {
  pid: string;
  revision: number;
  current(): boolean;
  request(operation: BatchOperation, body: BatchBody): Promise<unknown>;
  refresh(revision: number): void;
};

export type Portion = { chapter: string; blocks: Chapter["blocks"] };
export function portions(chapters: Chapter[], selected: readonly string[]) {
  const wanted = new Set(selected);
  const result: Portion[] = [];
  for (const chapter of chapters) {
    const blocks = chapter.blocks.filter(block => wanted.has(block.id));
    for (let index = 0; index < blocks.length; index += 32) {
      result.push({ chapter: chapter.id, blocks: blocks.slice(index, index + 32) });
    }
  }
  return result;
}

export function header(driver: BatchDriver): Header {
  return { request_id: crypto.randomUUID(), expected_revision: driver.revision };
}

type Row = { id: string; role: string; binding: string | null } & (
  | { status: "ready"; cost: number; losses: string[] }
  | { status: "current"; take: number; qc: Qc }
  | { status: "blocked"; reason: "hidden" | "approved" | "pinned" | "incompatible" | "unconfirmed" | "missing_contract" | "unavailable" }
);
export type Plan = { batch_plan_id: string; revision: number; rows: Row[] };
export type Progress = {
  running: boolean; cancel_requested: boolean;
  outcome: { reason: string | null; revision: number; next: string | null };
};

function check(condition: boolean) {
  if (!condition) throw Error("acting_response");
}

const identifier = (id: unknown) => typeof id === "string" && !!id.trim();
const count = (n: number) => Number.isSafeInteger(n) && n >= 0;

export function previewRequest(driver: BatchDriver, portion: Portion, resume?: string) {
  const selected_ids = portion.blocks.map(block => block.id);
  check(selected_ids.length > 0 && selected_ids.length <= 32 && new Set(selected_ids).size === selected_ids.length);
  if (resume !== undefined) check(resume === selected_ids[0] && !portion.blocks[0].hidden);
  const body: Preview = { ...header(driver), chapter: portion.chapter, selected_ids, ...(resume !== undefined && { resume }) };
  return async () => {
    const plan = await driver.request("preview", body) as Plan;
    check(identifier(plan?.batch_plan_id) && plan.revision === driver.revision && Array.isArray(plan.rows)
      && plan.rows.length === selected_ids.length);
    for (const [index, row] of plan.rows.entries()) {
      const block = portion.blocks[index];
      check(row?.id === block.id && typeof row.role === "string");
      if (row.status === "blocked") {
        check(row.binding === null && ["hidden", "approved", "pinned", "incompatible", "unconfirmed", "missing_contract", "unavailable"].includes(row.reason));
      } else {
        check(row.binding === block.id && !block.hidden && block.review !== "approved" && block.approved_take == null);
        if (row.status === "ready") {
          check(count(row.cost) && Array.isArray(row.losses) && row.losses.every(identifier));
        } else {
          check(row.status === "current" && count(row.take) && ["pending", "passed", "failed", "unavailable"].includes(row.qc));
        }
      }
    }
    return plan;
  };
}

export function startBody(driver: BatchDriver, plan: Plan, checked: Set<string>): Start {
  const accepted = plan.rows.flatMap(row => row.status === "ready" && checked.has(row.id)
    ? [{ block: row.id, losses: row.losses }] : []);
  check(plan.revision === driver.revision && accepted.length > 0 && accepted.length === checked.size && accepted.length <= 32);
  return { ...header(driver), batch_plan_id: plan.batch_plan_id, accepted };
}

export async function startBatch(driver: BatchDriver, body: Start) {
  const reply = await driver.request("start", body) as { batch_id: string };
  check(identifier(reply?.batch_id));
  return reply.batch_id;
}

export async function progress(driver: BatchDriver, start: Start, id: string, cancel: boolean) {
  const reply = await driver.request(cancel ? "cancel" : "status", { ...header(driver), batch_id: id }) as Progress;
  check(typeof reply?.running === "boolean" && typeof reply.cancel_requested === "boolean");
  const { reason, revision, next } = reply.outcome;
  const published = revision - start.expected_revision;
  check(count(revision) && count(published) && published <= start.accepted.length
    && next === (published === start.accepted.length ? null : start.accepted[published].block)
    && (reply.running ? reason === null : identifier(reason)) && (reason !== "completed" || next === null));
  return reply;
}

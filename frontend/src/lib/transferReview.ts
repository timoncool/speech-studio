import type { Approval, SuggestionInput } from "./voiceTransfer";

type Invoke = (operation: string, body: Record<string, unknown>) => Promise<unknown>;
let transport: Invoke | undefined;
const waiting = new Set<() => void>();

export function transferReviewReady(invoke: Invoke): void {
  if (transport || typeof invoke !== "function") throw Error("invalid_transfer_bridge");
  transport = invoke;
  for (const start of waiting) start();
  waiting.clear();
}

type Request = { id: string; expires_in_s: number } & (
  | { kind: "reference"; name: string; source: "current" | "original"; lang: string;
      span: { start: number; end: number }; rate: number; draft?: string | null }
  | { kind: "suggest"; input: SuggestionInput; recipient: Approval["recipient"] }
  | { kind: "keep"; name: string }
);
export type TransferCard = {
  request: Request;
  busy: boolean;
  audio?: Blob;
  act(operation: "audio" | "approve" | "reject"): void;
};
export type Inbox = { card?: TransferCard; failed?: boolean };

function check(value: unknown): asserts value {
  if (!value) throw Error("invalid_transfer_review");
}
function fields(value: unknown, keys: string) {
  check(value && typeof value === "object" && !Array.isArray(value)
    && Object.keys(value).every(key => keys.split(" ").includes(key)));
}
function label(value: unknown): value is string {
  return typeof value === "string" && !!value.trim() && value === value.trim()
    && !/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(value);
}
function validate(row: Request) {
  const base = "id expires_in_s kind ";
  check(typeof row.id === "string" && /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(row.id)
    && Number.isInteger(row.expires_in_s) && row.expires_in_s >= 1 && row.expires_in_s <= 300);
  if (row.kind === "keep") {
    fields(row, base + "name");
    check(label(row.name));
  } else if (row.kind === "reference") {
    fields(row, base + "name source lang span rate draft");
    fields(row.span, "start end");
    check(label(row.name) && label(row.lang) && (row.source === "current" || row.source === "original")
      && Number.isSafeInteger(row.rate) && row.rate > 0 && Number.isSafeInteger(row.span.start)
      && Number.isSafeInteger(row.span.end) && row.span.start >= 0 && row.span.end > row.span.start
      && (row.draft == null || typeof row.draft === "string" && row.draft.trim()));
  } else {
    check(row.kind === "suggest");
    fields(row, base + "input recipient");
    const { input, recipient } = row;
    fields(input, "provider text operation");
    fields(recipient, "provider model address");
    const { provider, operation, text } = input;
    check(typeof text === "string" && text.trim() && label(recipient.model) && recipient.provider === provider);
    const address = recipient.address;
    if (provider === "server") {
      check(label(address) && /^https?:\/\/[^/?#]+/i.test(address) && !/[\s\\?#@]/u.test(address));
      const url = new URL(address);
      check(!url.username && !url.password && !url.search && !url.hash
        && (url.href === address || url.href === address + "/"));
    } else check((provider === "local" || provider === "openrouter") && address == null);
    if (operation !== "punctuate") {
      fields(operation, "translate");
      fields(operation.translate, "lang duration_s");
      check(label(operation.translate.lang) && Number.isFinite(operation.translate.duration_s)
        && operation.translate.duration_s > 0);
    }
  }
}

// Keep the first deadline and identity across dialog remounts, not just across polls.
const known = new Map<string, { snapshot: string; until: number; retired: boolean }>();

async function pending(invoke: Invoke, current: () => boolean) {
  const started = Date.now();
  const result = await invoke("pending", {}) as { requests: Request[] };
  check(current());
  fields(result, "requests");
  check(Array.isArray(result.requests));
  const seen = new Set<string>();
  for (const row of result.requests) {
    validate(row);
    const { id, expires_in_s, ...params } = row;
    const snapshot = JSON.stringify(params);
    const until = started + expires_in_s * 1000;
    const previous = known.get(id);
    if (previous) {
      if (previous.retired) {
        seen.add(id);
        continue;
      }
      if (previous.snapshot !== snapshot || seen.has(id)) {
        previous.retired = true;
        throw Error("changed_transfer_request");
      }
      previous.until = Math.min(previous.until, until);
    } else {
      const entry = { snapshot, until, retired: false };
      known.set(id, entry);
      window.setTimeout(() => {
        entry.snapshot = "";
        entry.retired = true;
      }, expires_in_s * 1000);
    }
    seen.add(id);
  }
  for (const [id, entry] of known) {
    if (!seen.has(id)) {
      entry.retired = true;
      if (entry.until <= Date.now()) known.delete(id);
    }
  }
  return result.requests.filter(row => {
    const entry = known.get(row.id)!;
    return !entry.retired && entry.until > Date.now();
  });
}

export function watchTransfers(show: (state: Inbox) => void) {
  let stopped = false;
  let epoch = 0;
  let polling = false;
  let card: TransferCard | undefined;
  let expiry: number | undefined;
  const visible = () => !stopped && document.visibilityState === "visible";
  function reset(failed = false) {
    epoch++;
    polling = false;
    window.clearTimeout(expiry);
    card = undefined;
    if (!stopped) show({ failed });
  }
  function live(turn: number, id: string) {
    const entry = known.get(id);
    return turn === epoch && visible() && card?.request.id === id && entry && !entry.retired && entry.until > Date.now();
  }
  async function act(invoke: Invoke, request: Request, operation: Parameters<TransferCard["act"]>[0]) {
    const { id } = request;
    if (!card || card.request !== request || card.busy || !live(epoch, id)) return;
    const turn = ++epoch;
    polling = false;
    card = { ...card, busy: true };
    show({ card });
    try {
      const rows = await pending(invoke, () => turn === epoch && visible());
      if (turn !== epoch) return;
      check(live(turn, id) && rows.some(row => row.id === id));
      if (operation === "audio") {
        const result = await invoke(operation, { id }) as { wav: string };
        if (turn !== epoch) return;
        fields(result, "wav");
        check(live(turn, id) && typeof result.wav === "string");
        const bytes = atob(result.wav);
        check(bytes.length > 44 && bytes.startsWith("RIFF") && bytes.slice(8, 12) === "WAVE");
        await pending(invoke, () => turn === epoch && visible());
        check(live(turn, id));
        card = { ...card, busy: false, audio: new Blob([Uint8Array.from(bytes, c => c.charCodeAt(0))], { type: "audio/wav" }) };
        show({ card });
      } else {
        known.get(id)!.retired = true;
        const result = await invoke(operation, { id }) as { ok: true };
        if (turn !== epoch) return;
        fields(result, "ok");
        check(result.ok === true);
        reset();
        void poll();
      }
    } catch {
      if (turn === epoch) reset(true);
    }
  }
  async function poll() {
    const invoke = transport;
    if (!invoke || !visible() || polling || card?.busy) return;
    polling = true;
    const turn = epoch;
    try {
      const rows = await pending(invoke, () => turn === epoch && visible());
      if (turn !== epoch || !visible()) return;
      if (card && rows.some(row => row.id === card?.request.id)) return;
      if (card) reset();
      const request = rows[0];
      if (!request) return;
      card = { request, busy: false, act: operation => void act(invoke, request, operation) };
      expiry = window.setTimeout(() => reset(), known.get(request.id)!.until - Date.now());
      show({ card });
    } catch {
      if (turn === epoch) reset(true);
    } finally {
      if (turn === epoch) polling = false;
    }
  }
  const visibility = () => { reset(); void poll(); };
  document.addEventListener("visibilitychange", visibility);
  const timer = window.setInterval(poll, 2000);
  if (transport) queueMicrotask(poll);
  else waiting.add(poll);
  return () => {
    stopped = true;
    waiting.delete(poll);
    document.removeEventListener("visibilitychange", visibility);
    window.clearInterval(timer);
    reset();
  };
}

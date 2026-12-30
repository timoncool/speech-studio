import { dictionarySnapshotRev } from "./api";
import { openEditor } from "./editorBridge";
import { ipaClient, ipaSuggestions, type AuthorIpaRequest, type AuthorIpaSuggestionsRequest } from "./ipaAnnotations";
import { bridgeWindow, PROJECT_CHANGED, subscribeWindow } from "./mcpBridge";
import { pronunciationLease } from "./performance/transport";
import { reviewableTake, speechApi, type SpeechProject } from "./speech";
import { stressClient, type AuthorStress, type Occurrence } from "./stressAudition";

type Intent = Occurrence & ({ kind: "ipa" } | { kind: "stress"; take: number; vowel: number }
  | { kind: "mandarin"; take: number; pinyin: string });
type Operation = "pending" | "owner-status" | "reject" | "allow" | "revoke";
export type PronunciationAccess = {
  pronunciation(pid: string, bid: string, rev: number, operation: Operation, body: object): Promise<unknown>;
  ipa?: AuthorIpaRequest;
  suggest?: AuthorIpaSuggestionsRequest;
  stress?: AuthorStress;
  localHints?: boolean;
};
export type PronunciationLease = PronunciationAccess & {
  pid: string; project: SpeechProject; revision: number; current(): boolean;
};

const phases = ["pending", "allowed", "running", "ready", "expired", "stale", "rejected", "revoked", "failed"] as const;
type Phase = typeof phases[number];
type Row = {
  request_id: string; display_code: string; intent: Intent; status: Phase;
  preview?: { engine_text: string; voice: string };
};
type Decision = "inspect" | "allow" | "reject" | "revoke" | "close";
export type Card = {
  code: string; intent: Intent; voice?: string; hints: boolean; variants?: string[];
  status: Phase | "unknown" | "denied"; busy: boolean;
  decide(action: Decision, hints?: boolean): void;
};

function check(value: unknown): asserts value {
  if (!value) throw Error("invalid_pronunciation");
}

function pending(value: unknown, text: string) {
  const row = value as Row;
  check(row?.status === "pending" && typeof row.request_id === "string"
    && /^[a-f0-9]{8}-(?:[a-f0-9]{4}-)4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(row.request_id)
    && typeof row.display_code === "string" && /^[a-f0-9]{8}$/.test(row.display_code));
  const { kind, start, end, literal } = row.intent;
  const chars = Array.from(text);
  check(Number.isSafeInteger(start) && Number.isSafeInteger(end) && start >= 0 && end > start && end <= chars.length
    && chars.slice(start, end).join("") === literal);
  if (kind === "ipa") check(Object.keys(row.intent).length === 4 && !row.preview);
  else {
    check(Object.keys(row.intent).length === 6 && Number.isSafeInteger(row.intent.take)
      && typeof row.preview?.voice === "string" && row.preview.voice && typeof row.preview.engine_text === "string"
      && (kind === "stress" ? Number.isSafeInteger(row.intent.vowel) && row.intent.vowel >= 0
        : kind === "mandarin" && typeof row.intent.pinyin === "string"));
  }
  return row;
}

async function inspect(lease: PronunciationLease, bid: string, row: Row, hints: boolean, valid: () => boolean) {
  const { pid, revision, project, ipa, suggest, stress } = lease;
  const block = project.chapters.flatMap(c => c.blocks).find(b => b.id === bid);
  check(block && !block.hidden && valid());
  const { intent } = row;
  const { start, end, literal } = intent;
  if (intent.kind === "ipa") {
    check(ipa && suggest);
    const view = await ipaClient(ipa).get({ pid, block_id: bid, rev: revision, text: block.text });
    check(valid());
    const { pieces } = await ipaSuggestions(suggest, view, { from: start, to: end, expected: literal }, [], hints);
    return { variants: pieces.flatMap(piece => piece.options.map(option => piece.source + " → " + option.ipa)),
      snapshot: JSON.stringify([pieces, hints]) };
  }
  const take = reviewableTake(block);
  check(stress && take && row.preview && take.n === intent.take && take.voice === row.preview.voice);
  const client = stressClient({ installed: lease, pid, bid, request: stress }, take, block.text, valid);
  const { words, zh } = await client.words();
  const word = words.find(w => w.start === start && w.end === end && w.literal === literal);
  check(word && zh === (intent.kind === "mandarin"));
  // Rust expects the vowel ordinal; words lists absolute scalar offsets.
  if (intent.kind === "stress") check(word.vowels?.[intent.vowel] !== undefined);
  const choice = intent.kind === "stress" ? intent.vowel : intent.pinyin;
  const preview = await client.preview(zh ? word : { ...word, vowels: word.vowels?.map((_, index) => index) }, choice);
  check(preview.engine_text === row.preview.engine_text);
  return { variants: [preview.engine_text], snapshot: JSON.stringify([word, preview.engine_text]) };
}

export function watchPronunciation(show: (card?: Card) => void) {
  const retired = new Set<string>();
  let active: ReturnType<typeof bind> | undefined;
  let stopped = false;

  function bind(lease: PronunciationLease, bid: string, valid: () => boolean) {
    const { pid, revision } = lease;
    const block = lease.project.chapters.flatMap(c => c.blocks).find(b => b.id === bid);
    if (!block || block.hidden) return;
    let live = true;
    let loading = false;
    let refreshing = false;
    let epoch = 0;
    let dictionary: string | undefined;
    let row: Row | undefined;
    let card: Card | undefined;
    let attempted = false;
    let snapshot: string | undefined;
    const send = (op: Operation, body: object) => lease.pronunciation(pid, bid, revision, op, body);
    const current = () => live && valid() && block.text === source;
    const source = block.text;
    function publish(update: Partial<Card>) {
      if (card && current()) {
        card = { ...card, ...update };
        show(card);
      }
    }
    function retire() {
      epoch++;
      if (row) {
        retired.add(row.request_id);
        if (card && (["allowed", "running", "ready", "unknown", "denied"].includes(card.status) || attempted && card.status === "pending")) {
          void send("revoke", { request_id: row.request_id }).catch(() => console.error("pronunciation_revoke_failed"));
        }
      }
      attempted = false;
      snapshot = undefined;
      row = undefined;
      card = undefined;
      show();
    }
    async function status(target: Row, action: Operation, body: object) {
      const turn = epoch;
      const reply = await send(action, body) as Row;
      if (turn !== epoch || target !== row || !current()) return;
      check(reply?.request_id === target.request_id && reply.display_code === target.display_code && phases.includes(reply.status));
      if (reply.status === "pending") {
        pending(reply, source);
        check(JSON.stringify(reply.intent) === JSON.stringify(target.intent)
          && JSON.stringify(reply.preview) === JSON.stringify(target.preview));
      }
      publish({ status: reply.status === "pending" && attempted ? "unknown" : reply.status,
        ...(reply.status !== "pending" && { variants: undefined }) });
    }
    async function decide(target: Row, action: Decision, hints = false) {
      if (!current() || row !== target || !card || card.busy || refreshing) return;
      const turn = ++epoch;
      if (action === "close") return retire();
      const lookup = { request_id: target.request_id };
      publish({ busy: true });
      try {
        if (action === "inspect" || action === "allow") {
          check(!attempted && card.status === "pending" && (!hints || card.hints));
          const preview = await inspect(lease, bid, target, hints, () => turn === epoch && current() && row === target);
          if (turn !== epoch || !current() || row !== target) return;
          await status(target, "owner-status", lookup);
          if (turn !== epoch || !current() || row !== target || card.status !== "pending") return;
          if (action === "inspect") {
            snapshot = preview.snapshot;
            return publish({ variants: preview.variants });
          }
          check(snapshot === preview.snapshot);
          attempted = true;
          await status(target, "allow", { ...lookup, intent: target.intent, include_local_stress_hints: hints });
        } else {
          await status(target, action, lookup);
        }
      } catch {
        if (turn !== epoch || !current() || target !== row) return;
        if (!attempted && (action === "inspect" || action === "allow")) return publish({ status: "stale", variants: undefined });
        publish({ status: "unknown", variants: undefined });
        try { await status(target, "owner-status", lookup); }
        catch { if (target === row) publish({ status: "unknown" }); }
      } finally {
        if (turn === epoch && target === row) publish({ busy: false });
      }
    }
    async function poll() {
      if (loading || refreshing || !current() || card?.busy) return;
      loading = true;
      const turn = epoch;
      try {
        if (row && card) {
          if (["pending", "allowed", "running", "ready", "unknown"].includes(card.status)) {
            await status(row, "owner-status", { request_id: row.request_id });
          }
          return;
        }
        if (!dictionary) {
          const rev = dictionarySnapshotRev(await speechApi.dictionary());
          if (turn !== epoch || !current()) return;
          check(typeof rev === "string");
          dictionary = rev;
        }
        const reply = await send("pending", {}) as { pending: Row[] };
        if (turn !== epoch || !current()) return;
        check(Array.isArray(reply.pending));
        const next = reply.pending.find(item => !retired.has(item.request_id));
        if (!next) return;
        const target = pending(next, source);
        row = target;
        card = { code: target.display_code, intent: target.intent, voice: target.preview?.voice,
          hints: target.intent.kind === "ipa" && lease.localHints === true, status: "pending", busy: false,
          decide: (action, hints) => void decide(target, action, hints) };
        show(card);
      } catch {
        if (turn !== epoch || !current()) return;
        if (card) publish({ status: "denied", variants: undefined });
        else console.error("pronunciation_pending_failed");
      } finally { loading = false; }
    }
    return { current, poll, close() { live = false; retire(); },
      async changed(detail: { changed: string; pid?: string; rev?: unknown }) {
        const global = detail.changed === "dictionary";
        if (!current() || (global ? detail.rev === dictionary : detail.pid !== pid || detail.changed !== "project"
          || typeof detail.rev !== "number" || detail.rev <= revision)) return;
        const turn = ++epoch;
        refreshing = true;
        publish({ busy: true });
        try {
          const snapshot = global ? await speechApi.dictionary() : await speechApi.projectDictionary(pid);
          if (!current() || epoch !== turn) return;
          const rev = dictionarySnapshotRev(snapshot);
          if (global && rev === dictionary) return publish({ busy: false });
          if (global) check(typeof rev === "string" && /^[0-9a-f]{64}$/.test(rev));
          else check(typeof rev === "number" && rev >= Number(detail.rev));
          retire();
          if (global && typeof rev === "string") dictionary = rev;
          else live = false;
        } catch {
          if (epoch === turn && live) { retire(); live = false; console.error("pronunciation_dictionary_failed"); }
        } finally { if (epoch === turn || !row) refreshing = false; }
      },
    };
  }

  function clear() {
    active?.close();
    active = undefined;
  }
  function tick() {
    if (active && !active.current()) clear();
    if (stopped || document.visibilityState !== "visible" || !document.hasFocus()) return;
    if (!active) {
      const lease = pronunciationLease();
      const editor = openEditor();
      const stream = bridgeWindow();
      if (!lease || stream === undefined || editor?.kind !== "speech" || editor.pid !== lease.pid) return;
      const selected = editor.state().selected;
      if (!Array.isArray(selected) || selected.length !== 1 || typeof selected[0] !== "string") return;
      const bid = selected[0];
      active = bind(lease, bid, () => {
        if (lease !== pronunciationLease() || editor !== openEditor() || stream !== bridgeWindow()
          || !document.hasFocus() || document.visibilityState !== "visible") return false;
        const state = editor.state();
        return (state.base_rev === undefined || state.base_rev === lease.revision)
          && Array.isArray(state.selected) && state.selected.length === 1 && state.selected[0] === bid;
      });
    }
    void active?.poll();
  }
  const unsubscribe = subscribeWindow(tick);
  const change = (event: Event) => void active?.changed((event as CustomEvent).detail);
  window.addEventListener(PROJECT_CHANGED, change);
  window.addEventListener("blur", clear);
  window.addEventListener("pagehide", clear);
  const timer = window.setInterval(tick, 2000);
  queueMicrotask(tick);
  return { tick, stop() {
    stopped = true;
    unsubscribe();
    window.clearInterval(timer);
    window.removeEventListener(PROJECT_CHANGED, change);
    window.removeEventListener("blur", clear);
    window.removeEventListener("pagehide", clear);
    clear();
  } };
}

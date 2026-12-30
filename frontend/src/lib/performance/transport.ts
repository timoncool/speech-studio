import type { SpeechProject, UnlinkBody, UnlinkTransport } from "../speech";
import type { AuthorIpaRequest } from "../ipaAnnotations";
import type { PronunciationAccess, PronunciationLease } from "../pronunciationRequests";

let pronunciation: PronunciationLease | undefined;
export function pronunciationLease() {
  return pronunciation?.current() ? pronunciation : undefined;
}
import type { StyleProvider, StyleRequest } from "./roleStyles";
import type { SceneRequest } from "./sceneTransitions";
import type { BatchDriver, BatchOperation, BatchBody } from "./batch";
import type { LineDriver, LineOperation } from "./lineEditor";
import type { Audition, AuditionOperation, PendingTrial, Trial } from "./managedTake";
import { checkReply, readingTargets, type Commit, type Draft, type ReadingSession, type ReadingTarget } from "./readingEditor";
import type { LanguagePlan, PerformanceSample, Purpose, Reading, Storage, TextRevision } from "./types";

type CaptureAction = "start" | "stop" | "cancel" | "confirm";
type Retention = Exclude<Storage, "parameters">;
type Target = { purpose: Purpose; storage: Retention; lang: string };
export type ConfirmedLine = {
  sample_id: string; rev: number; storage: Retention; from: number; to: number; reading: TextRevision;
};

export async function textDigest(text: string) {
  const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2, "0")).join("");
}

export type CaptureDriver = {
  pid: string;
  bid: string;
  revision: number;
  text: string;
  lineAllowed: boolean;
  lineText?: string;
  readonly approvedReading?: TextRevision;
  readonly lineEnabled: boolean;
  readonly line?: LineDriver | null;
  openLine(): Promise<ConfirmedLine>;
  start(target: Target, signal: AbortSignal): Promise<{
    stop(): Promise<number>;
    saveSample(from: number, to: number, consent: boolean): Promise<void>;
    cancel(): Promise<void>;
  }>;
};

export type PerformanceIPC = {
  personal?(pid: string, editor: string, revision: number, body: unknown): Promise<unknown>;
  line?(pid: string, editor: string, revision: number, bid: string, operation: LineOperation, body: unknown): Promise<unknown>;
  batch?(pid: string, editor: string, revision: number, operation: BatchOperation, body: BatchBody): Promise<unknown>;
  audition?(pid: string, editor: string, revision: number, operation: AuditionOperation | "prosody" | "reference", body: unknown): Promise<unknown>;
  stylePlan?(pid: string, editor: string, body: StyleRequest | SceneRequest | ProposalRequest): Promise<unknown>;
  previewReading?(pid: string, editor: string, bid: string, draft: Draft): Promise<unknown>;
  commitReading?(pid: string, editor: string, bid: string, body: Commit): Promise<unknown>;
  capture?(pid: string, editor: string, revision: number, action: CaptureAction, body: Record<string, unknown>): Promise<unknown>;
  open(pid: string, editor: string, revision: number, resume?: boolean): Promise<unknown>;
  close(pid: string, editor: string): Promise<void>;
  unlink(pid: string, editor: string, bid: string, body: UnlinkBody): Promise<unknown>;
};

let connection: { ipc: PerformanceIPC; ready: () => boolean } | undefined;
let active: typeof connection;
const listeners = new Set<() => void>();

export function connectPerformance(ipc: PerformanceIPC, ready: () => boolean) {
  if (connection) throw new Error("acting_window_only");
  connection = { ipc, ready };
  refreshPerformance(ready());
}

export function refreshPerformance(ready: boolean) {
  if (!!active === ready || !connection) return;
  active = ready ? { ...connection } : undefined;
  for (const listener of listeners) listener();
}

export function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export const currentWindow = () => active;

type PairChannel = {
  gap: (block_id: string, request_id: string, command:
    | { action: "prepare"; snapshot: string; fingerprint: string; pause_index: number }
    | { action: "audio"; side: "a" | "b" }
    | { action: "reveal" | "cancel" }) => Promise<unknown>;
  pid: string;
  revision: number;
  current: () => boolean;
  send: (operation: Exclude<AuditionOperation, "accept">, body: unknown) => Promise<unknown>;
};

// The session passes the same validity closure to owner.audition and createAudition.
// A project ID or revision alone cannot identify the editor holding the lease.
type BeforePlan = (id: string, send: (operation: "audio" | "reference", body: unknown) => Promise<unknown>) => Promise<void>;
const historyChannels = new WeakMap<Audition["current"], Omit<PairChannel, "send"> & {
  project?: SpeechProject;
  onInvalidate(listener: () => void): () => void;
  reviewedPlan(trial: Trial, before: BeforePlan): ReturnType<Trial["plan"]>;
  send(operation: AuditionOperation, body: unknown): Promise<unknown>;
}>();

export function pairChannel(pid: string, revision: number, audition: Audition): PairChannel | undefined {
  return historyChannel(pid, revision, audition);
}

export function historyChannel(pid: string, revision: number, audition: Audition) {
  const channel = historyChannels.get(audition.current);
  if (!audition.pending && audition.pid === pid && channel?.pid === pid && channel.revision === revision
    && Number.isSafeInteger(revision) && revision >= 0 && channel.current()) return channel;
}

type ProposalRequest = {
  window: number;
  expected_revision: number;
  proposal: { bind: { style_blocks: string[]; reading_blocks: string[]; prosody_blocks: string[]; batch: boolean } }
    | { deliver: { proposal_id: string } } | { reject: { proposal_id: string } } | { open: { proposal_id: string } };
};

export type PersonalGroups = { notes: boolean; samples: boolean; transcripts: boolean };
export const personalLosses = [
  "notes_unavailable", "own_reference_omitted", "library_voices_not_embedded", "audio_history_unavailable",
  "conversion_requires_transcript", "samples_unavailable", "transcripts_unavailable",
] as const;
type Loss = typeof personalLosses[number];
export type PersonalPlan = {
  losses: readonly Loss[];
  expires: number;
  commitCopy(): Promise<boolean>;
};
export type PersonalDriver = {
  project: SpeechProject;
  current(): boolean;
  preview(audio: boolean, groups: PersonalGroups, active: () => boolean): Promise<PersonalPlan>;
};

const uuid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/;

export function ownerFor(pid: string, window: NonNullable<typeof active>) {
  const editor = crypto.randomUUID();
  let closed = false;
  let opened = false;
  let revisionAtOpen: number | undefined;
  let readingUndo: { bid: string; revision: number; value: NonNullable<ReadingTarget["undo"]> } | undefined;
  let discovery = 0;
  let batchEnabled = false;
  let lineEnabled = false;
  let linePrivateAuditionEnabled = false;
  let access: PronunciationAccess | undefined;
  let published: PronunciationLease | undefined;
  const lineListeners = new Set<() => void>();
  const notifyLines = () => { for (const listener of lineListeners) listener(); };
  let pending: PendingTrial | undefined;
  let expires = 0;
  function watchLease(valid: () => boolean, listener: () => void) {
    const check = () => { if (!valid()) listener(); };
    lineListeners.add(check);
    const unsubscribe = subscribe(check);
    const timer = globalThis.setTimeout(check, Math.max(0, expires - Date.now()));
    return () => {
      globalThis.clearTimeout(timer);
      unsubscribe();
      lineListeners.delete(check);
    };
  }
  let grant: { revision: number; blocks: Map<string, string | null> } | undefined;
  const current = () => !closed && active === window && window.ready();
  const release = async () => {
    if (!opened || active !== window || !window.ready()) return;
    opened = false;
    try {
      await window.ipc.close(pid, editor);
    } catch {
      console.error("acting_close_failed");
    }
  };
  return {
    current,
    personal(project: SpeechProject, revision: number, valid: () => boolean): PersonalDriver | undefined {
      const dispatch = window.ipc.personal?.bind(window.ipc);
      if (!dispatch) return;
      const serial = discovery;
      const live = () => current() && opened && discovery === serial && revisionAtOpen === revision
        && Number.isSafeInteger(revision) && revision >= 0 && Date.now() < expires && valid();
      return {
        project, current: live,
        async preview(audio, { notes, samples, transcripts }, active) {
          const groups = { notes, samples, transcripts };
          if (![audio, notes, samples, transcripts].every(value => typeof value === "boolean")
            || !(notes || samples || transcripts)) throw Error("400");
          const check = () => { if (!live() || !active()) throw Error("409"); };
          const send = async (action: { op: "preview" } | {
            op: "commit"; preview_id: string; confirmed: true; accepted_losses: Loss[];
          }) => {
            check();
            const personal = { ...action, request_id: crypto.randomUUID(), expected_revision: revision, groups };
            const reply = await dispatch(pid, editor, revision, { audio, personal });
            check();
            if (!reply || typeof reply !== "object" || Array.isArray(reply)) throw Error("acting_response");
            return reply as Record<string, unknown>;
          };
          const reply = await send({ op: "preview" });
          const { preview_id, losses, expires_at } = reply;
          const echoed = reply.groups as PersonalGroups;
          if (typeof preview_id !== "string" || !uuid.test(preview_id) || reply.revision !== revision
            || !echoed || Object.keys(echoed).length !== 3 || echoed.notes !== notes || echoed.samples !== samples
            || echoed.transcripts !== transcripts || typeof expires_at !== "number" || !Number.isSafeInteger(expires_at)
            || !Array.isArray(losses)) throw Error("acting_response");
          if (losses.some(code => !personalLosses.includes(code))) throw Error("unknown_loss");
          const deadline = Math.min(expires, expires_at * 1000);
          if (deadline <= Date.now()) throw Error("410");
          let used = false;
          return {
            losses: Object.freeze(losses), expires: deadline,
            async commitCopy() {
              if (used || deadline <= Date.now()) throw Error("410");
              used = true;
              const { saved, file, bytes } = await send({
                op: "commit", preview_id, confirmed: true, accepted_losses: [...losses],
              });
              if (saved === false && file === null && bytes === 0) return false;
              if (saved !== true || typeof file !== "string" || !/^[^/\\:]+\.speechproj$/i.test(file)
                || typeof bytes !== "number" || !Number.isSafeInteger(bytes) || bytes <= 0) throw Error("acting_response");
              return true;
            },
          };
        },
      };
    },
    proposals(stream: number, revision: number, valid: () => boolean) {
      const send = window.ipc.stylePlan?.bind(window.ipc);
      if (!send) return;
      const serial = discovery;
      const live = () => current() && opened && discovery === serial && revisionAtOpen === revision
        && Date.now() < expires && valid();
      return async (proposal: ProposalRequest["proposal"]) => {
        if (!live()) throw Error("stale_source");
        const reply = await send(pid, editor, { window: stream, expected_revision: revision, proposal });
        if (!live()) throw Error("stale_source");
        if (!reply || typeof reply !== "object" || !("rev" in reply) || reply.rev !== revision) throw Error("acting_response");
        return reply;
      };
    },
    pending: () => pending,
    remember(trial: PendingTrial | undefined) { pending = trial; },
    async open(revision: number) {
      if (!current()) throw new Error("acting_window_only");
      const serial = ++discovery;
      access = undefined;
      if (published === pronunciation) pronunciation = undefined;
      published = undefined;
      batchEnabled = false;
      lineEnabled = false;
      linePrivateAuditionEnabled = false;
      revisionAtOpen = undefined;
      grant = undefined;
      notifyLines();
      const resume = pending && (revision === pending.revision || revision === pending.revision + 1) && Date.now() < expires;
      if (!resume) {
        pending = undefined;
        expires = Date.now() + 600_000;
      }
      const response = resume ? await window.ipc.open(pid, editor, revision, true) : await window.ipc.open(pid, editor, revision);
      if (serial !== discovery) throw Error("stale_source");
      opened = true;
      revisionAtOpen = revision;
      if (!current()) {
        await release();
        throw new Error("acting_window_only");
      }
      const data = response as { pid: string; rev: number; capture: boolean; batchEnabled?: boolean; blocks: { id: string; role_id: string | null }[] };
      if (data?.pid === pid && data.rev === revision && "pronunciation" in data && typeof data.pronunciation === "function") {
        access = response as PronunciationAccess;
      }
      batchEnabled = data?.batchEnabled === true && data.pid === pid && data.rev === revision
        && Number.isSafeInteger(revision) && revision >= 0;
      if (data?.capture === true && data.pid === pid && data.rev === revision && Array.isArray(data.blocks)) {
        lineEnabled = "lineEnabled" in data && data.lineEnabled === true && Number.isSafeInteger(revision) && revision >= 0;
        linePrivateAuditionEnabled = lineEnabled && "linePrivateAuditionEnabled" in data && data.linePrivateAuditionEnabled === true;
        grant = { revision, blocks: new Map(data.blocks.map(block => [block.id, block.role_id])) };
      }
      return response;
    },
    batch(revision: number, valid: () => boolean, refresh: (rev: number) => void): BatchDriver | undefined {
      const send = window.ipc.batch?.bind(window.ipc);
      const serial = discovery;
      const live = () => batchEnabled && current() && opened && serial === discovery
        && revisionAtOpen === revision && Date.now() < expires && valid();
      if (!send || !live()) return;
      return {
        pid, revision, current: live, refresh,
        async request(operation, body) {
          if (!live() || body.expected_revision !== revision) throw Error("stale_source");
          const result = await send(pid, editor, revision, operation, body);
          if (!live()) throw Error("stale_source");
          return result;
        },
      };
    },
    audition(revision: number, valid: () => boolean, base: number) {
      const send = window.ipc.audition?.bind(window.ipc);
      const serial = discovery;
      const live = () => current() && opened && serial === discovery && revisionAtOpen === revision && Date.now() < expires && valid();
      if (!send || !live()) return;
      let preflight: BeforePlan | undefined;
      const dispatch = async (operation: AuditionOperation | "prosody" | "reference", body: unknown, expected: number) => {
        if (!live()) throw Error("stale_source");
        const result = await send(pid, editor, expected, operation, body);
        if (!live()) throw Error("stale_source");
        return result;
      };
      // Neither private pairs nor historical rechecks publish an intermediate revision.
      if (base === revision && !historyChannels.has(valid)) historyChannels.set(valid, {
        pid, revision, current: live, send: (operation, body) => dispatch(operation, body, revision),
        onInvalidate: listener => watchLease(live, listener),
        reviewedPlan(trial, before) {
          // trial.plan constructs and submits its private request_id synchronously before its first await.
          preflight = before;
          try { return trial.plan(); }
          finally { preflight = undefined; }
        },
        gap: async (block_id, request_id, command) => {
          const body = { block_id, request_id, ...command };
          // A row can go stale before its cleanup. Only revoke that exact lease's request.
          if (command.action === "cancel" && current() && opened && serial === discovery)
            return send(pid, editor, revision, "prosody", body);
          return dispatch(command.action === "audio" ? "audio" : "prosody", body, revision);
        },
      });
      return async (operation: AuditionOperation, body: unknown) => {
        if (operation === "plan" && preflight) {
          const before = preflight;
          preflight = undefined;
          const { candidate } = body as { candidate: { request_id: string } };
          await before(candidate.request_id, (op, payload) => dispatch(op, payload, revision));
        }
        const published = operation === "audio" || operation === "recheck" || operation === "accept";
        return dispatch(operation, body, base + Number(published));
      };
    },
    style(revision: number, styles: StyleProvider["styles"], valid: () => boolean, refresh: StyleProvider["refresh"]): StyleProvider | undefined {
      const send = window.ipc.stylePlan?.bind(window.ipc);
      const serial = discovery;
      const live = () => current() && opened && discovery === serial && revisionAtOpen === revision && valid();
      if (!send || !live()) return;
      return {
        styles, current: live, refresh,
        request(body: StyleRequest | SceneRequest) {
          if (!live() || body.expected_revision !== revision) throw Error("stale_source");
          return send(pid, editor, body);
        },
      };
    },
    ipa(response: unknown, revision: number): AuthorIpaRequest | null {
      const { ipa } = response as { ipa?: AuthorIpaRequest };
      if (!current() || !opened || revisionAtOpen !== revision || typeof ipa !== "function") return null;
      return async (book, bid, rev, action) => {
        if (!current() || !opened || book !== pid || revisionAtOpen !== rev || rev !== revision) throw Error("acting_window_only");
        const result = await ipa(book, bid, rev, action);
        if (!current() || !opened || revisionAtOpen !== rev) throw Error("stale_source");
        return result;
      };
    },
    reading(project: SpeechProject, revision: number, defaults: ReadonlyMap<string, LanguagePlan>,
      recipe: string, valid: () => boolean, refresh: (revision: number) => void): ReadingSession | undefined {
      const channel = historyChannels.get(valid);
      if (channel?.pid === pid && channel.revision === revision && channel.current()) channel.project = project;
      const serial = discovery;
      const live = () => current() && opened && serial === discovery && revisionAtOpen === revision && valid();
      if (access && live()) {
        const { pronunciation: send, ipa, suggest, stress, localHints } = access;
        published = { pid, revision, project, pronunciation: send, ipa, suggest, stress, localHints,
          current: () => live() && Date.now() < expires };
        pronunciation = published;
      }
      if (!window.ipc.previewReading || !window.ipc.commitReading || !live()) return;
      const plans = new Map(defaults);
      if (readingUndo?.revision === revision && !plans.has(readingUndo.bid)) {
        plans.set(readingUndo.bid, { ...readingUndo.value.plan, segments: [] });
      }
      const targets = readingTargets(project, plans);
      if (readingUndo?.revision === revision) {
        const target = targets.get(readingUndo.bid);
        if (target && !target.reading) target.undo = readingUndo.value;
      }
      return {
        targets, recipe, current: live,
        preview: (bid, draft) => {
          if (!live() || !targets.has(bid)) throw Error("stale_source");
          return this.previewReading(bid, draft);
        },
        commit: async (bid, body) => {
          const target = targets.get(bid);
          if (!live() || !target) throw Error("stale_source");
          const raw = await this.commitReading(bid, body);
          const reply = await checkReply(raw, bid, body.draft, target, body);
          readingUndo = "clear" in body.draft.action && target.reading
            ? { bid, revision: reply.rev, value: { operation: body.request_id, reading: target.reading, text: target.text, plan: target.plan } }
            : undefined;
          refresh(reply.rev);
          return reply;
        },
      };
    },
    async previewReading(bid: string, draft: Draft) {
      if (!current() || !opened || draft.expected_revision !== revisionAtOpen || !window.ipc.previewReading) throw Error("acting_forbidden");
      const reply = await window.ipc.previewReading(pid, editor, bid, draft);
      if (!current() || !opened || draft.expected_revision !== revisionAtOpen) throw Error("stale_source");
      return reply;
    },
    async commitReading(bid: string, body: Commit) {
      if (!current() || !opened || body.draft.expected_revision !== revisionAtOpen || !window.ipc.commitReading) throw Error("acting_forbidden");
      revisionAtOpen = undefined;
      grant = undefined;
      notifyLines();
      return window.ipc.commitReading(pid, editor, bid, body);
    },
    capture(bid: string, role: string | null, revision: number, text: string, reading: Reading | undefined,
      valid: () => boolean, selectedText?: string, refresh?: (revision: number) => void,
      saved?: PerformanceSample): CaptureDriver | undefined {
      const lease = grant;
      const send = window.ipc.capture?.bind(window.ipc);
      if (!send || !lease || lease.revision !== revision || lease.blocks.get(bid) !== role || !current()) return;
      const lineText = reading ? selectedText : text;
      const lineAllowed = !!lineText?.trim() && (!reading || reading.approved);
      let published = false;
      const live = () => current() && opened && grant === lease && !published && Date.now() < expires && valid();
      let line: ConfirmedLine | undefined;
      let sampleLang = saved?.sampleLang;
      let sampleRate = saved?.audio.sampleRate;
      if (saved?.purpose === "line" && saved.consent && saved.storage === "project" && saved.availability === "available"
        && saved.reading && reading && saved.reading.id === reading.selected.id && saved.reading.rev === reading.selected.rev
        && saved.reading.digest === reading.selected.digest && saved.audio.from >= 0 && saved.audio.from < saved.audio.to) {
        line = { sample_id: saved.id, rev: saved.rev, storage: saved.storage, from: saved.audio.from,
          to: saved.audio.to, reading: { ...saved.reading } };
      }
      const sourceForLine = async () => {
        if (!lineAllowed || !lineText) throw Error("acting_forbidden");
        const digest = await textDigest(text);
        if (reading && (reading.original.id !== bid || reading.original.digest !== digest
          || reading.selected.digest !== await textDigest(lineText))) throw Error("acting_forbidden");
        const source = reading ? reading.selected : { id: bid, rev: 1, digest };
        return { id: source.id, rev: source.rev, digest: source.digest };
      };
      const dispatch = window.ipc.line?.bind(window.ipc);
      let channel: LineDriver | undefined;
      const driver: CaptureDriver = {
        pid, bid, revision, text, lineAllowed, lineText,
        approvedReading: lineAllowed && reading?.approved ? { ...reading.selected } : undefined,
        get line() {
          const sample = line;
          if (!lineEnabled || !dispatch || !sample || !driver.lineEnabled || !lineText || !sampleLang || !sampleRate) return null;
          if (!channel) {
            const current = () => lineEnabled && sample === line && driver.lineEnabled;
            channel = {
              key: crypto.randomUUID(), capture: driver, text: lineText, reading, current, sampleLang, sampleRate,
              linePrivateAuditionEnabled,
              onInvalidate: listener => watchLease(current, listener),
              async request(operation, body) {
                if (!current()) throw Error("stale_source");
                const session = sample.storage === "session";
                if (((operation.startsWith("audition/") || operation === "retain") && (!linePrivateAuditionEnabled || !session))
                  || ((operation === "reopen" || operation === "preview") && (!linePrivateAuditionEnabled || session))
                  || (operation === "retain" && !refresh)) throw Error("acting_forbidden");
                const result = await dispatch(pid, editor, revision, bid, operation, body);
                if (!current()) throw Error("stale_source");
                if (operation === "retain") {
                  const receipt = result as { storage: string; sample_id: string; rev: number; revision: number; reopen_required: boolean };
                  if (receipt?.storage !== "project" || receipt.reopen_required !== true
                    || typeof receipt.sample_id !== "string" || !receipt.sample_id.trim() || receipt.sample_id === sample.sample_id
                    || !Number.isSafeInteger(receipt.rev) || receipt.rev < 1 || !Number.isSafeInteger(receipt.revision)
                    || receipt.revision !== revision + 1) throw Error("acting_response");
                  published = true;
                  notifyLines();
                  refresh!(receipt.revision);
                }
                return result;
              },
            };
          }
          return channel;
        },
        get lineEnabled() { return lineAllowed && !!line && live(); },
        async openLine() {
          const confirmed = line;
          if (!confirmed || !live()) throw Error("acting_forbidden");
          const source = await sourceForLine();
          if (!live() || confirmed !== line || confirmed.reading.id !== source.id
            || confirmed.reading.rev !== source.rev || confirmed.reading.digest !== source.digest) throw Error("stale_source");
          return { ...confirmed, reading: source };
        },
        async start({ purpose, storage, lang }, signal) {
          const check = () => {
            if (!live() || signal.aborted) throw new Error("acting_forbidden");
          };
          check();
          if ((purpose !== "line" && purpose !== "style") || (storage !== "session" && storage !== "project")
            || !/^[a-zA-Z0-9-]{1,35}$/.test(lang)) throw Error("bad_request");
          const selected = purpose === "line" ? await sourceForLine() : undefined;
          check();
          const reply = await send(pid, editor, revision, "start", {
            request_id: crypto.randomUUID(), block_id: bid, role_id: role, purpose, storage, sample_lang: lang,
            ...(selected && { reading: selected }),
          }) as { ticket: string };
          const ticket = reply?.ticket;
          if (typeof ticket !== "string" || !/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(ticket)) throw new Error("acting_response");
          const control = () => ({ request_id: crypto.randomUUID(), ticket });
          if (!live() || signal.aborted) {
            const result = await send(pid, editor, revision, "cancel", control()) as { cancelled: boolean };
            if (result?.cancelled !== true) throw Error("acting_response");
            throw Error(signal.aborted ? "AbortError" : "acting_forbidden");
          }
          let phase: "recording" | "pending" | "draft" | "released" = "recording";
          let frames = 0;
          let rate = 0;
          return {
            async cancel() {
              if (phase === "released") return;
              phase = "released";
              const result = await send(pid, editor, revision, "cancel", control()) as { cancelled: boolean };
              if (result?.cancelled !== true) throw new Error("acting_response");
            },
            async stop() {
              check();
              if (phase !== "recording") throw new Error("acting_forbidden");
              phase = "pending";
              const result = await send(pid, editor, revision, "stop", control()) as { frames: number; sample_rate: number };
              check();
              if (!Number.isSafeInteger(result?.frames) || result.frames <= 0 || result.frames > 0xffffffff
                || !Number.isSafeInteger(result.sample_rate) || result.sample_rate <= 0) throw new Error("acting_response");
              frames = result.frames;
              rate = result.sample_rate;
              phase = "draft";
              return frames;
            },
            async saveSample(from, to, consent) {
              check();
              if (phase !== "draft" || consent !== true || !Number.isSafeInteger(from) || !Number.isSafeInteger(to)
                || from < 0 || from >= to || to > frames) throw new Error("bad_request");
              phase = "pending";
              const result = await send(pid, editor, revision, "confirm", {
                ...control(), from, to, consent, purpose, storage,
              }) as { sample_id: string; storage: Storage };
              if (result?.sample_id !== ticket || result.storage !== storage) throw new Error("acting_response");
              phase = "released";
              if (storage === "project") {
                published = true;
                notifyLines();
                refresh?.(revision + 1);
              } else if (selected && live() && !signal.aborted) {
                line = { sample_id: ticket, rev: 1, storage, from, to, reading: selected };
                channel = undefined;
                sampleLang = lang;
                sampleRate = rate;
                notifyLines();
              }
            },
          };
        },
      };
      return driver;
    },
    close() {
      if (published === pronunciation) pronunciation = undefined;
      closed = true;
      notifyLines();
      void release();
    },
    unlink: (async (book, bid, body) => {
      if (!current() || !opened || book !== pid) throw new Error("acting_window_only");
      const { request_id, expected_revision, take, plan_id, recipe_hash, confirmed } = body;
      const result = await window.ipc.unlink(pid, editor, bid, {
        request_id, expected_revision, take, plan_id, recipe_hash, confirmed,
      });
      if (!current() || !result || typeof result !== "object" || Object.keys(result).length !== 3
        || !("unlinked" in result) || result.unlinked !== true || !("block_id" in result) || result.block_id !== bid
        || !("take" in result) || result.take !== take) throw new Error("acting_response");
      return { unlinked: true, block_id: bid, take };
    }) satisfies UnlinkTransport,
  };
}

export type Kind = "bug" | "idea" | "question";
export type Draft = { kind: Kind; what: string; steps: string; expected: string };
export type Preview = {
  token: string;
  public: {
    kind: Kind;
    what: string;
    steps?: string;
    expected?: string;
    log?: string;
    version: string;
    os: string;
    gpu: Record<string, string>;
  };
  technical: {
    schema: number;
    app: string;
    ui_lang: string;
    gpu: Record<string, string>;
    install: boolean;
    machine: boolean;
  };
};

export function previewRequest(draft: Draft, includeLog: boolean) {
  const { kind, what, steps, expected } = draft;
  return {
    action: "preview",
    kind,
    what: what.trim(),
    ...(kind !== "question" && steps.trim() && { steps: steps.trim() }),
    ...(kind !== "question" && expected.trim() && { expected: expected.trim() }),
    includeLog,
  };
}

function card(value: unknown): boolean {
  return !!value && typeof value === "object" && !Array.isArray(value)
    && Object.values(value).every(field => typeof field === "string");
}

export function validPreview(value: Preview, kind: Kind, includeLog: boolean): boolean {
  const data = value?.public;
  const meta = value?.technical;
  return typeof value?.token === "string" && !!value.token && data?.kind === kind
    && typeof data.what === "string" && !!data.what && typeof data.version === "string"
    && typeof data.os === "string" && card(data.gpu)
    && [data.steps, data.expected, data.log].every(field => field === undefined || typeof field === "string")
    && (includeLog || data.log === undefined)
    && typeof meta?.schema === "number" && typeof meta.app === "string" && typeof meta.ui_lang === "string"
    && card(meta.gpu) && typeof meta.install === "boolean" && typeof meta.machine === "boolean";
}

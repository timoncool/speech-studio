import { BASE } from "./api";

export type Decision = {
  noul?: number;
  choice?: string;
  score?: number;
  probabilities?: Record<string, number>;
  legend?: Record<string, string>;
};

type Answer = { answers: Record<string, Decision> };
export type DecisionStep = { time_seconds: number; response: Answer };
type TaskResult = { audio?: string; custom_schema_output?: { data: Answer | { steps: DecisionStep[] } } };
type AudioEvent = {
  type: string;
  index?: number;
  result?: TaskResult;
  event?: { artifacts?: { payload: string; meta?: { schema?: string } }[] };
  error?: { message?: string };
};

export async function* audioEvents(path: string, init: RequestInit, incomplete: string): AsyncGenerator<AudioEvent> {
  const response = await fetch(`${BASE}${path}`, { method: "POST", ...init });
  if (!response.ok || !response.body) {
    const text = await response.text();
    const parsed = response.headers.get("content-type")?.includes("application/json") ? JSON.parse(text) : null;
    throw new Error(parsed?.error?.message || text || `${response.status}`);
  }
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  let pending = "";
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) throw new Error(incomplete);
      pending += value;
      let border: RegExpExecArray | null;
      while ((border = /\r?\n\r?\n/.exec(pending))) {
        const data = pending.slice(0, border.index).split(/\r?\n/).filter(line => line.startsWith("data:")).map(line => line.slice(5).trimStart()).join("\n");
        pending = pending.slice(border.index + border[0].length);
        if (data === "[DONE]") return;
        if (!data) continue;
        const event = JSON.parse(data) as AudioEvent;
        if (event.type === "error") throw new Error(event.error?.message || incomplete);
        yield event;
      }
    }
  } finally {
    await reader.cancel();
  }
}

export function decisionStep(payload: string): DecisionStep {
  return JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(payload), byte => byte.charCodeAt(0)))) as DecisionStep;
}

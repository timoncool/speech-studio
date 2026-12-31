import { afterAll, expect } from "vitest";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// Isolated Vitest workers must never contact a running desktop app. Tests exercising
// a request install their own handler; an unhandled request fails even when caught.
const unexpected: string[] = [];
const originalFetch = globalThis.fetch;
globalThis.fetch = async (input, init) => {
  const request = typeof input === "string" || input instanceof URL ? null : input;
  const url = new URL(request?.url ?? String(input), "http://localhost");
  const method = init?.method ?? request?.method ?? "GET";
  if (url.protocol === "blob:" || url.protocol === "data:") return originalFetch(input, init);
  if (url.pathname === "/settings/ui-lang" && method === "PUT" && ["localhost", "127.0.0.1"].includes(url.hostname)) {
    return new Response(null, { status: 204 });
  }
  unexpected.push(method + " " + url.pathname);
  throw new Error("Unhandled network request: " + method + " " + url.pathname);
};
afterAll(() => {
  globalThis.fetch = originalFetch;
  expect(unexpected).toEqual([]);
});

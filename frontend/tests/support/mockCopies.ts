import { vi } from "vitest";
import { duplicateBlocks } from "../../src/lib/blockEdits";
import type { createFakeStudio } from "./fakeStudio";

// An editor without an IPA session must take the revision-bound server path.
export function mockCopies(current: () => ReturnType<typeof createFakeStudio>) {
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit) => {
    const studio = current();
    const book = await studio.speechApi.get("book");
    const rev = 1 + studio.calls.filter(c => c.method === "put").length;
    if (url.endsWith("/projects/book/duplicate-blocks") && init.method === "POST") {
      const data = JSON.parse(String(init.body));
      if (data.revision !== rev || new Headers(init.headers).get("x-project-rev") !== String(rev))
        throw new Error("Stale duplicate request");
      const ids = duplicateBlocks(book, data.ids, () => crypto.randomUUID());
      const project = await studio.speechApi.put("book", book);
      return Response.json({ ids, project }, { headers: { "x-project-rev": String(rev + 1) } });
    }
    if (!url.endsWith("/projects/book")) throw new Error("Unexpected HTTP");
    if (init.method === "PUT") {
      if (new Headers(init.headers).get("x-project-rev") !== String(rev)) throw new Error("Stale save");
      const saved = await studio.speechApi.put("book", JSON.parse(String(init.body)), rev);
      return Response.json(saved, { headers: { "x-project-rev": String(rev + 1) } });
    }
    if (init.method && init.method !== "GET") throw new Error("Unexpected method");
    return Response.json(book, { headers: { "x-project-rev": String(rev) } });
  }));
}

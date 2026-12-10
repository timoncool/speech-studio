import { describe, expect, it, beforeEach } from "vitest";
import { acceptDictionaryRevision, dictionaryRevision, resetDictionaryRevisions } from "../src/lib/api";

describe("a dictionary list accepted together with its revision", () => {
  beforeEach(() => resetDictionaryRevisions());

  it("installs a newer answer and refuses an older one", () => {
    expect(acceptDictionaryRevision("p1", 3)).toBe(true);
    expect(dictionaryRevision("p1")).toBe(3);
    // a page read before the accepted list: its revision and its list are not the installed ones
    expect(acceptDictionaryRevision("p1", 2)).toBe(false);
    expect(dictionaryRevision("p1")).toBe(3);
    expect(acceptDictionaryRevision("p1", 4)).toBe(true);
    expect(dictionaryRevision("p1")).toBe(4);
  });

  it("forgets the revisions when the studio restarts", () => {
    acceptDictionaryRevision("p1", 7);
    resetDictionaryRevisions();
    expect(dictionaryRevision("p1")).toBeUndefined();
    // the restart begins a new sequence: its first revision is accepted
    expect(acceptDictionaryRevision("p1", 0)).toBe(true);
  });
});


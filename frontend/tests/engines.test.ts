import "./support/initialLanguage";
import { describe, expect, it, vi } from "vitest";
import { refreshEngines, subscribeEngines } from "../src/lib/engines";

describe("the engines list of an open picker", () => {
  it("is read again after a download or a removal", () => {
    const read = vi.fn();
    const stop = subscribeEngines(read);
    refreshEngines();
    expect(read).toHaveBeenCalledTimes(1);
    stop();
    refreshEngines();
    expect(read).toHaveBeenCalledTimes(1);
  });
});

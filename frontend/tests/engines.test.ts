import { describe, expect, it, vi } from "vitest";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { refreshEngines, subscribeEngines, useEngines } from "../src/lib/engines";
import { speechApi, type EngineCaps } from "../src/lib/speech";

vi.mock("../src/lib/speech", () => ({ speechApi: { engines: vi.fn() } }));

/** An answer the test decides when to give, so two of them can arrive out of order. */
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

const caps = (...ids: string[]) => ids.map((id) => ({ id })) as unknown as EngineCaps[];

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

  it("does not let an answer from before a refresh replace the list read after it", async () => {
    const before = deferred<{ engines: EngineCaps[] }>();
    const after = deferred<{ engines: EngineCaps[] }>();
    const engines = speechApi.engines as unknown as ReturnType<typeof vi.fn>;
    engines.mockReset();
    engines.mockReturnValueOnce(before.promise).mockReturnValueOnce(after.promise);
    (globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

    const seen: (EngineCaps[] | null)[] = [];
    function Probe() {
      seen.push(useEngines());
      return null;
    }
    const container = document.createElement("div");
    const root = createRoot(container);
    await act(async () => { root.render(React.createElement(Probe)); });
    expect(engines).toHaveBeenCalledTimes(1);

    // a download settles: the open picker reads the list again, a second request is on its way
    await act(async () => { refreshEngines(); });
    expect(engines).toHaveBeenCalledTimes(2);
    await act(async () => { after.resolve({ engines: caps("installed-now") }); });
    // the stale answer arrives last: it must not put the old availability back
    await act(async () => { before.resolve({ engines: caps("before-the-change") }); });
    expect(seen.at(-1)?.map((e) => e.id)).toEqual(["installed-now"]);
    await act(async () => { root.unmount(); });
  });
});

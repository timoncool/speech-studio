import { describe, expect, it } from "vitest";
import { CONTINUOUS_KEY, readContinuous, writeContinuous } from "../src/lib/continuousPlayback";

describe("the continuous player's setting", () => {
  it("reads an on setting and an off one", () => {
    expect(readContinuous(() => ({ getItem: () => "1" }))).toEqual({ on: true, error: null });
    expect(readContinuous(() => ({ getItem: () => "0" }))).toEqual({ on: false, error: null });
    expect(readContinuous(() => ({ getItem: () => null }))).toEqual({ on: false, error: null });
  });

  it("says why a refused read is read as off", () => {
    const refused = () => ({ getItem: () => { throw new Error("storage is blocked"); } });
    expect(readContinuous(refused)).toEqual({ on: false, error: "storage is blocked" });
  });

  it("reports a storage the window cannot even reach", () => {
    const gone = () => { throw new Error("access is denied"); };
    expect(readContinuous(gone)).toEqual({ on: false, error: "access is denied" });
  });

  it("keeps the setting and reports a refused write", () => {
    const kept: Record<string, string> = {};
    expect(writeContinuous(() => ({ setItem: (k, v) => { kept[k] = v; } }), true)).toBeNull();
    expect(kept[CONTINUOUS_KEY]).toBe("1");
    expect(writeContinuous(() => ({ setItem: (k, v) => { kept[k] = v; } }), false)).toBeNull();
    expect(kept[CONTINUOUS_KEY]).toBe("0");
  });

  it("gives the cause back when the setting cannot be kept", () => {
    const refused = () => ({ setItem: () => { throw new Error("quota is full"); } });
    expect(writeContinuous(refused, true)).toBe("quota is full");
  });
});

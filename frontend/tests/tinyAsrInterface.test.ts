import { expect, it, vi } from "vitest";

it("reports Chinese from Windows on first launch and honours a later manual locale without starting a download", async () => {
  const request = vi.fn(async (_url: string, _options: RequestInit) => Response.json({}));
  vi.stubGlobal("fetch", request);
  const language = vi.spyOn(navigator, "language", "get").mockReturnValue("zh-CN");
  const saved = localStorage.getItem("lang");
  try {
    localStorage.removeItem("lang");
    const { default: i18n, setLang } = await import("../src/lib/i18n");
    expect(i18n.language).toBe("zh");
    setLang("fr");
    expect(i18n.language).toBe("fr");
    expect(request.mock.calls.map(([url, options]) => [url.endsWith("/settings/ui-lang"), JSON.parse(String(options.body)).lang]))
      .toEqual([[true, "zh"], [true, "fr"]]);
  } finally {
    language.mockRestore();
    if (saved === null) localStorage.removeItem("lang"); else localStorage.setItem("lang", saved);
    vi.unstubAllGlobals();
  }
});

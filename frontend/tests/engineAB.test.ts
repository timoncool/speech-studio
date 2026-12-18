import { act, createElement, type ChangeEvent } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import EngineAB from "../src/components/speech/EngineAB";
import { followJob } from "../src/lib/followJob";
import i18n from "../src/lib/i18n";
import { speechApi, type Block, type SpeechSettings } from "../src/lib/speech";
import { block, chapter, speechProject, speechSettings, take } from "./support/factories";

vi.mock("../src/lib/engines", () => ({ useEngines: () => ["drama3", "higgs"].map(id => ({ id, name: id, languages: [], presets: [], clone: "transcript" })) }));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: ({ label, onChange }: { label: string; onChange: (value: string) => void }) =>
  createElement("select", { "aria-label": label, onChange: (event: ChangeEvent<HTMLSelectElement>) => onChange(event.target.value) },
    createElement("option", { value: "" }, ""), createElement("option", { value: "Alternate" }, "Alternate")),
}));

it.each([
  { name: "a winner with a different engine", linked: true, oneVoice: false, continuation: false, alternate: false, applies: true },
  { name: "an explicit alternate reference", linked: false, oneVoice: false, continuation: false, alternate: true, applies: true },
  { name: "a winner requiring the project's single voice to change", linked: true, oneVoice: true, continuation: false, alternate: false, applies: false },
  { name: "a winner requiring project continuation to be disabled", linked: false, oneVoice: false, continuation: true, alternate: true, applies: false },
])("records $name without leaving inconsistent block settings", async ({ linked, oneVoice, continuation, alternate, applies }) => {
  const old = block("line", { text: "Line", direction: "Warm", active: 1, pinned: 1, review: "approved", approved_take: 1,
    match_previous: linked, own_ref: { file: "ref.wav", text: "Reference", whole: false },
    takes: [take(1), ...[2, 3].map(n => take(n, { source: "ab", engine: n === 2 ? "drama3" : "higgs:q8_0", text: "Line", direction: "Warm" }))] });
  const source = block("before", { text: "First", voice: "Alternate", active: 1, takes: [take(1, { voice: "Alternate", spoken: "First" })] });
  const settings: Partial<SpeechSettings> = { engine: "drama3", voice: "Narrator", one_voice: oneVoice, continuation };
  const project = speechProject({ settings: speechSettings(settings), chapters: [chapter("c", [source, old])] });
  const parent = document.createElement("div");
  document.body.append(parent);
  const root = createRoot(parent);
  const onPick = vi.fn<(change: Partial<Block>) => void>();
  const press = async (label: string) => act(async () => [...parent.querySelectorAll("button")].find(b => b.textContent === label)!.click());
  vi.spyOn(Math, "random").mockReturnValue(0);
  vi.spyOn(speechApi, "ab").mockResolvedValue({ job_id: "test" });
  vi.mocked(followJob).mockResolvedValue({ takes: [2, 3] });
  try {
    await act(async () => root.render(createElement(EngineAB, { pid: "book", project, block: old, onPick, onReload: vi.fn(), onClose: vi.fn() })));
    if (alternate) {
      const picker = parent.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("ab.voiceN", { n: 2 })}"]`)!;
      await act(async () => { picker.value = "Alternate"; picker.dispatchEvent(new Event("change", { bubbles: true })); });
    }
    await press(i18n.t("ab.make"));
    await press(i18n.t("ab.better", { n: 2 }));
    const change = onPick.mock.calls[0][0];
    expect(change.ab?.[0]).toMatchObject({ picked: 1, sides: [{ take: 2 }, { take: 3, engine: "higgs", voice: alternate ? "Alternate" : null }] });
    if (applies) {
      expect(change).toMatchObject({ engine: "higgs", active: 3, pinned: null, match_previous: false, own_ref: null, review: "", approved_take: null });
      expect(parent.textContent).toContain(i18n.t("ab.kept", { engine: "higgs" }));
    } else {
      expect(Object.keys(change)).toEqual(["ab"]);
      expect(parent.textContent).toContain(i18n.t("ab.keptSettings"));
    }
  } finally {
    await act(async () => root.unmount());
    parent.remove();
    vi.restoreAllMocks();
  }
});

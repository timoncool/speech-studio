import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { WINDOW_ID } from "../src/lib/api";
import { AGENT_ACTION, PRONUNCIATION, PROJECT_CHANGED, SETTINGS_CHANGED, label, maskSecret, readPage, showChosenOptions, startBridge, takeArgs } from "../src/lib/mcpBridge";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));

/** The stream the studio opens to the page, driven by the test. */
class FakeStream {
  static last: FakeStream | null = null;
  onmessage: ((message: { data: string }) => void | Promise<void>) | null = null;
  onerror: (() => void) | null = null;
  url: string;
  constructor(url: string) {
    this.url = url;
    FakeStream.last = this;
  }
  close() {}
  async send(data: unknown) {
    await this.onmessage?.({ data: JSON.stringify(data) });
  }
}

const posted: Array<{ url: string; body: Record<string, unknown> }> = [];

beforeAll(() => {
  // happy-dom lays nothing out: every element has a size, so the page reads as visible
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue({ x: 0, y: 0, width: 10, height: 10, top: 0, left: 0, right: 10, bottom: 10, toJSON: () => ({}) });
  vi.stubGlobal("EventSource", FakeStream);
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
    posted.push({ url, body: JSON.parse(String(init?.body ?? "null")) });
    return new Response(null, { status: 204 });
  }));
  startBridge();
});

afterAll(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("the page's side of the bridge", () => {
  it("never forwards dictionary payloads or keys into a private author panel", async () => {
    const stream = FakeStream.last!;
    await stream.send({ window: 7 });
    const seen: unknown[] = [];
    const listener = (event: Event) => seen.push((event as CustomEvent).detail);
    window.addEventListener(PROJECT_CHANGED, listener);
    const notice = { changed: "dictionary", rev: "a".repeat(64), by: "window:other" };
    await stream.send({ ...notice, entries: ["private"] });
    window.removeEventListener(PROJECT_CHANGED, listener);
    expect(seen).toEqual([notice]);
    document.body.innerHTML = '<section data-mcp-secret><button>Allow</button></section>';
    const button = document.querySelector("button")!;
    button.focus();
    const key = vi.fn();
    button.addEventListener("keydown", key);
    await stream.send({ window: 7, id: "key", command: "press_key", args: { key: "Enter" } });
    expect(key).not.toHaveBeenCalled();
  });

  it("answers a command for its window by the command's id, and ignores another window's", async () => {
    const stream = FakeStream.last!;
    expect(stream.url.endsWith("/mcp/window")).toBe(true);
    await stream.send({ window: 7 });
    document.body.innerHTML = `<button title="Export"><svg></svg></button>`;
    posted.length = 0;
    await stream.send({ id: "w1", window: 8, command: "read_page", args: {} });
    expect(posted.filter((p) => p.url.endsWith("/mcp/window/result"))).toEqual([]);
    await stream.send({ id: "w2", window: 7, command: "read_page", args: {} });
    const answer = posted.find((p) => p.url.endsWith("/mcp/window/result"))!;
    expect(answer.body.id).toBe("w2");
    expect(String((answer.body.result as { text: string }).text)).toContain('button "Export"');
  });

  it("keeps export actions ahead of repeated long block lists without losing options", () => {
    const options = Array.from({ length: 500 }, (_, i) => `<option value="block-${i}">${i}</option>`).join("");
    document.body.innerHTML = `<select>${options}</select><select>${options}</select><button>Export</button>`;
    const page = readPage();
    expect(page.indexOf("Export")).toBeGreaterThan(0);
    expect(page.indexOf("Export")).toBeLessThan(page.indexOf("block-499"));
    expect(page.match(/block-499/g)).toHaveLength(1);
  });

  it("scrolls the editor and delivers the next shortcut to the clicked row handle", async () => {
    document.body.innerHTML = '<div data-block-scroll><div data-mcp-row="block 2"><button>Move</button></div></div>';
    const scrollBy = vi.fn();
    Object.assign(document.querySelector("[data-block-scroll]")!, { scrollBy });
    const handle = document.querySelector("button")!;
    const key = vi.fn();
    handle.addEventListener("keydown", key);
    const stream = FakeStream.last!;
    await stream.send({ window: 7, id: "scroll", command: "scroll", args: { amount: 800 } });
    expect(scrollBy).toHaveBeenCalledWith({ top: 800 });
    await stream.send({ window: 7, id: "click", command: "click", args: { text: "Move" } });
    await stream.send({ window: 7, id: "menu", command: "press_key", args: { key: "Shift+F10" } });
    expect(key).toHaveBeenCalledWith(expect.objectContaining({ key: "F10", shiftKey: true }));
  });

  it("draws a list of the page's copy at the option chosen, not its first", () => {
    const copy = document.createElement("div");
    copy.innerHTML = `<select value="ru"><option value="en" selected>EN</option><option value="ru">RU</option></select>`;
    showChosenOptions(copy);
    const options = Array.from(copy.querySelectorAll("option"));
    expect(options.map((option) => option.hasAttribute("selected"))).toEqual([false, true]);
  });

  it("reads a button's title and caption as separate words", () => {
    document.body.innerHTML = `<button><span>Models</span><span>Local engines and quants</span></button>`;
    expect(readPage()).toContain('button "Models Local engines and quants"');
  });

  it("clicks by label inside an open dialog, not the control of the same name behind it", async () => {
    const stream = FakeStream.last!;
    const clicked: string[] = [];
    document.body.innerHTML = `<button id="behind" title="Delete"><svg></svg></button>
      <div role="alertdialog" aria-modal="true"><button id="cancel">Cancel</button><button id="confirm">Delete</button></div>`;
    for (const id of ["behind", "confirm"]) document.getElementById(id)!.addEventListener("click", () => clicked.push(id));
    posted.length = 0;
    await stream.send({ id: "w9", window: 7, command: "click", args: { text: "Delete" } });
    expect(clicked).toEqual(["confirm"]);
    expect(posted.at(-1)!.body.error).toBeUndefined();
  });

  it("says which command it cannot do on this screen, and refuses a field a command does not take", async () => {
    const stream = FakeStream.last!;
    posted.length = 0;
    await stream.send({ id: "w3", window: 7, command: "editor_segment_split", args: {} });
    expect(String(posted.at(-1)!.body.error)).toContain("cannot do \"editor_segment_split\"");
    await stream.send({ id: "w4", window: 7, command: "read_page", args: { verbose: true } });
    expect(posted.at(-1)!.body).toEqual({ id: "w4", error: "ui_read_page does not take verbose; it takes nothing." });
  });

  it("clicks a control by its label and reports it", async () => {
    const stream = FakeStream.last!;
    const clicked = vi.fn();
    document.body.innerHTML = `<button aria-label="Delete project">x</button>`;
    document.querySelector("button")!.addEventListener("click", clicked);
    posted.length = 0;
    await stream.send({ id: "w5", window: 7, command: "click", args: { text: "delete project" } });
    expect(clicked).toHaveBeenCalledOnce();
    expect(posted.at(-1)!.body).toEqual({ id: "w5", result: { text: "Clicked Delete project." } });
  });

  it("reports the control it clicked by the name it had, with its row, though the click renames it", async () => {
    const stream = FakeStream.last!;
    document.body.innerHTML = `<ul><li data-mcp-row="block 3 Oleg ready: Hi"><button aria-label="Stop">s</button></li></ul>`;
    const button = document.querySelector("button")!;
    button.addEventListener("click", () => button.setAttribute("aria-label", "Play"));
    posted.length = 0;
    await stream.send({ id: "w6", window: 7, command: "click", args: { text: "stop" } });
    expect(posted.at(-1)!.body).toEqual({ id: "w6", result: { text: "Clicked Stop in block 3 Oleg ready: Hi." } });
  });

  it("passes a change on to the screens, but not the window's own list changes", async () => {
    const stream = FakeStream.last!;
    const projects: unknown[] = [];
    const settings: unknown[] = [];
    window.addEventListener(PROJECT_CHANGED, (e) => projects.push((e as CustomEvent).detail));
    window.addEventListener(SETTINGS_CHANGED, (e) => settings.push((e as CustomEvent).detail));
    await stream.send({ changed: "project", pid: "p1", rev: 3, by: "agent" });
    await stream.send({ changed: "settings", by: `window:${WINDOW_ID}` });
    await stream.send({ changed: "settings", by: "agent" });
    expect(projects).toEqual([{ changed: "project", pid: "p1", rev: 3, by: "agent" }]);
    const own = { changed: "project", pid: "p1", rev: 4, by: `window:${WINDOW_ID}`, job: true, job_id: "asr1" };
    await stream.send({ ...own, extra: "private" });
    expect(projects.at(-1)).toEqual(own);
    expect(settings).toEqual([{ changed: "settings", by: "agent" }]);
  });
});

describe("what the agent reads of the page", () => {
  it("uses the base even for a partial word, linked and nearby labels, and a nested private root", () => {
    const marker = "private-reading-810";
    const ruby = `a<ruby title="${marker}" data-ipa="${marker}">bc<rp>(</rp><rt>${marker}</rt><rp>)</rp><rtc><rt>${marker}</rt></rtc></ruby>d`;
    document.body.innerHTML = `
      <h2>${ruby}</h2>
      <div data-mcp-secret><div id="private"><button title="${marker}">${marker}</button><input value="${marker}"></div></div>
      <span id="linked">${ruby}<span aria-hidden="true">${marker}</span></span>
      <button aria-labelledby="private linked"></button>
      <label>${ruby}<input value="ordinary"></label>
      <section><span>${ruby}</span><textarea></textarea></section>
      <div ${PRONUNCIATION}><input placeholder="${marker}"><span ${PRONUNCIATION}="hint"><button>${marker}</button></span></div>
      <button aria-label="Ordinary"><svg aria-hidden="true"></svg></button>`;
    const source = document.body.innerHTML;
    expect(label(document.querySelector("#private")!)).toBe("");
    const page = readPage();
    expect(page).not.toContain(marker);
    expect(page).toContain("Page: abcd");
    expect(page).toContain('button "abcd"');
    expect(page).toContain('input text "abcd" value="ordinary"');
    expect(page).toContain('textarea "abcd"');
    expect(page).toContain('button "Ordinary"');
    expect(document.body.innerHTML).toBe(source);
  });

  it("only reports public names and options to actions, replies and errors", async () => {
    const marker = "private-option-269";
    document.body.innerHTML = `<button title="${marker}"><ruby>Go<rt>${marker}</rt></ruby></button>
      <select aria-label="Choice"><option value="plain">Plain</option><option data-mcp-secret value="${marker}">${marker}</option></select>`;
    const actions: unknown[] = [];
    const listen = (event: Event) => actions.push((event as CustomEvent).detail);
    window.addEventListener(AGENT_ACTION, listen);
    try {
      const stream = FakeStream.last!;
      await stream.send({ window: 7 });
      posted.length = 0;
      const page = readPage();
      expect(page).toContain('options=["plain"]');
      const ref = page.match(/(e\d+) button "Go"/)![1];
      await stream.send({ id: "read", window: 7, command: "read_page" });
      await stream.send({ id: "go", window: 7, command: "click", args: { ref } });
      await stream.send({ id: "option", window: 7, command: "select", args: { text: "Choice", value: marker } });
      await stream.send({ id: "missing", window: 7, command: "click", args: { text: marker } });
      expect(actions).toContainEqual({ command: "click", args: { text: "Go" } });
      expect(posted[1].body.result).toEqual({ text: "Clicked Go." });
      expect(posted[2].body.error).toContain("plain");
      expect(posted[3].body.error).toBeTruthy();
      expect(JSON.stringify({ posted, actions })).not.toContain(marker);
    } finally {
      window.removeEventListener(AGENT_ACTION, listen);
    }
  });

  it("lists an open dialog first and a list's row as one line with its fields' values", () => {
    document.body.innerHTML = `
      <div data-mcp-context="segment s1 0:01.0→0:02.0 SPK 1: Hi"><button title="Play"><svg></svg></button><textarea>Привет</textarea></div>
      <div role="dialog" aria-modal="true"><button>Cancel</button><button>Delete project</button></div>`;
    const page = readPage();
    const lines = page.split("\n");
    expect(lines[0]).toContain("A dialog is open");
    expect(lines[1]).toMatch(/button "Cancel"$/);
    const row = lines.find((line) => line.startsWith("segment s1"))!;
    expect(row).toMatch(/: e\d+ open, e\d+ Play, e\d+ textarea="Привет"$/);
  });

  it("names a button by its words before its tooltip, and an icon button by its tooltip", () => {
    document.body.innerHTML = `<button title="Take it off the queue">Edit</button><button title="Play"><svg></svg></button>`;
    const page = readPage();
    expect(page).toMatch(/button "Edit"/);
    expect(page).toMatch(/button "Play"/);
  });

  it("keeps a label's title and its hint apart", () => {
    document.body.innerHTML = `<label><input type="checkbox"><span>Even pauses<span class="block">The mix takes the takes</span></span></label>`;
    expect(readPage()).toMatch(/input checkbox "Even pauses The mix takes the takes"/);
  });

  it("names a list by its label's words, not by the options inside the label", () => {
    document.body.innerHTML = `<label>Engine <select><option value="higgs">Higgs Audio</option><option value="drama3">Drama 3</option></select></label>`;
    expect(readPage()).toMatch(/select "Engine" value="higgs"/);
  });

  it("reads a row that is not a control itself as one line without an open entry, under the page's own title", () => {
    document.body.innerHTML = `
      <main data-mcp-page="Speech: Cafe"><h2>Cast</h2>
        <ul><li data-mcp-row="block 1 Anna ready 3.4s: Hi"><button title="Play"><svg></svg></button><textarea>Hi</textarea></li></ul></main>`;
    const lines = readPage().split("\n");
    expect(lines[0]).toBe("Page: Speech: Cafe");
    expect(lines).toContainEqual(expect.stringMatching(/^block 1 Anna ready 3\.4s: Hi: e\d+ Play, e\d+ textarea="Hi"$/));
  });

  it("never reads out a key or a password the user typed, even one its show button reveals", () => {
    document.body.innerHTML = `
      <input type="password" aria-label="OpenRouter key">
      <input type="text" data-mcp-secret aria-label="Proxy password">
      <input type="password" aria-label="Empty key" placeholder="sk-or-...">
      <input type="text" aria-label="Proxy address">
      <div data-mcp-context="row r1"><input type="password" aria-label="Row key"></div>`;
    const [key, shown, , address] = Array.from(document.querySelectorAll("input"));
    key.value = "sk-or-v1-secret-key";
    shown.value = "proxy-pass-123";
    address.value = "http://127.0.0.1:8080";
    document.querySelector<HTMLInputElement>("[data-mcp-context] input")!.value = "sk-or-row-secret";
    const page = readPage();
    for (const typed of ["sk-or-v1-secret-key", "proxy-pass-123", "sk-or-row-secret"]) expect(page).not.toContain(typed);
    expect(page).toMatch(/input password "OpenRouter key" filled/);
    expect(page).toMatch(/input text "Proxy password" filled/);
    expect(page).toMatch(/input password "Empty key" empty placeholder="sk-or-..."/);
    expect(page).toContain('value="http://127.0.0.1:8080"');
    expect(page).toMatch(/row r1: e\d+ open, e\d+ Row key=filled$/m);
  });

  it("masks a revealed secret field in the window's picture", () => {
    document.body.innerHTML = `<input type="text" data-mcp-secret value="proxy-pass-123"><input type="text" value="visible">`;
    const [secretField, plain] = Array.from(document.querySelectorAll("input")).map((input) => input.cloneNode() as HTMLInputElement);
    maskSecret(secretField);
    maskSecret(plain);
    expect([secretField.type, plain.type]).toEqual(["password", "text"]);
  });

  it("refuses unknown arguments by name", () => {
    expect(() => takeArgs("editor_seek", { secs: 3 }, ["seconds", "segment_id"])).toThrow("editor_seek does not take secs; it takes seconds, segment_id.");
    expect(takeArgs("editor_seek", { seconds: 3 }, ["seconds"])).toEqual({ seconds: 3 });
  });
});

describe("copying pronunciation text", () => {
  function copy(range: Range, target: Element) {
    const selection = document.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    const before = [selection.anchorNode, selection.anchorOffset, selection.focusNode, selection.focusOffset, document.activeElement];
    const clipboardData = new DataTransfer();
    const event = new ClipboardEvent("copy", { bubbles: true, cancelable: true, clipboardData });
    target.dispatchEvent(event);
    expect([selection.anchorNode, selection.anchorOffset, selection.focusNode, selection.focusOffset, document.activeElement]).toEqual(before);
    selection.removeAllRanges();
    return { handled: event.defaultPrevented, text: clipboardData.getData("text/plain") };
  }

  it("keeps adjacent text, repeated words, astral characters and CRLF at the actual range offsets", () => {
    document.body.innerHTML = `<p>word <ruby>word<rt>private-reading</rt></ruby><span ${PRONUNCIATION}>漢<span ${PRONUNCIATION}="hint">private-ipa</span>字</span></p>`;
    const root = document.querySelector("p")!;
    const last = root.appendChild(document.createTextNode("\r\n\u{1F600}!"));
    const source = root.outerHTML;
    const range = document.createRange();
    range.setStart(root.firstChild!, 1);
    range.setEnd(last, 4);
    expect(copy(range, root)).toEqual({ handled: true, text: "ord word漢字\r\n\u{1F600}" });
    range.setStart(root.querySelector("ruby")!.firstChild!, 2);
    range.setEnd(root.querySelector("rt")!.firstChild!, 3);
    expect(copy(range, root)).toEqual({ handled: true, text: "rd" });
    expect(root.outerHTML).toBe(source);
  });

  it("checks stylesheet ancestors in the live document for labels and partial copies", () => {
    const style = document.head.appendChild(document.createElement("style"));
    style.textContent = `
      .transcript > p ruby .dup { display: none }
      .transcript > p ruby .annotation { visibility: hidden }
    `;
    try {
      document.body.innerHTML = `<section class="transcript"><p id="caption">ab<ruby>字<span class="dup"><b id="private">HIDDEN_IPA</b></span><span class="annotation"><i>PRIVATE</i></span><rt>reading</rt>語</ruby>cd</p></section>
        <button aria-labelledby="caption private"></button><button>Three steps: start, turn, finish.</button>
        <input aria-label="Records: Jazz Collection" value="Three steps: start, turn, finish.">`;
      const root = document.querySelector("p")!;
      const source = document.body.innerHTML;
      const page = readPage();
      expect(page).toContain('button "ab字語cd"');
      expect(page).toContain('button "Three steps: start, turn, finish."');
      expect(page).toContain('input text "Records: Jazz Collection" value="Three steps: start, turn, finish."');
      expect(page).not.toMatch(/HIDDEN_IPA|PRIVATE|reading/);
      const range = document.createRange();
      range.setStart(root.firstChild!, 1);
      range.setEnd(root.lastChild!, 1);
      expect(copy(range, root)).toEqual({ handled: true, text: "b字語c" });
      const hidden = root.querySelector("b")!.firstChild!;
      range.setStart(hidden, 2);
      expect(copy(range, root)).toEqual({ handled: true, text: "語c" });
      range.setEnd(hidden, 5);
      expect(copy(range, root)).toEqual({ handled: true, text: "" });
      expect(document.body.innerHTML).toBe(source);
    } finally {
      style.remove();
    }
  });

  it("excludes a selection rooted inside a hint or secret and leaves unrelated personal copies alone", () => {
    document.body.innerHTML = `<ruby>base<rt><span>hidden</span></rt><span data-mcp-secret>secret</span></ruby><p>plain</p><input value="mine">`;
    const range = document.createRange();
    for (const part of Array.from(document.querySelectorAll("span"))) {
      range.selectNodeContents(part.firstChild!);
      expect(copy(range, part)).toEqual({ handled: true, text: "" });
    }
    const plain = document.querySelector("p")!;
    range.selectNodeContents(plain);
    expect(copy(range, plain).handled).toBe(false);
    range.selectNodeContents(document.querySelector("ruby")!);
    expect(copy(range, document.querySelector("input")!).handled).toBe(false);
  });
});

# Speech Studio — user guide

Two things people ask about most: how to voice a whole book, and how to connect an agent over MCP.
Both are in this file; the rest of the app follows the same three steps — put text in, give a block
a voice, export the result.

## Custom Higgs voice from a LoRA

In **Settings → Models → Voice · TTS → Merge a Higgs voice LoRA**, choose an adapter file or folder and an installed Higgs Audio v3 base (Q8_0, Q6_K or Q4_K_M). Enter a new name and choose **Start merge**. Allow 6 GB of free disk space. You can cancel before the new folder is published. See [supported adapters and modes](CUSTOM-VOICE-LORA.md) for details.

After the merge and any active render finish, choose **Use this model**. For a model created separately with `voice-merge`, paste its absolute folder path into **A Higgs model of mine (LoRA merged)** and press **Apply**. Listen to a newly voiced sentence. Choose **Back to the download** to restore the installed model.

For agent control, open `studio://guide/higgs-lora` or call `studio_guide` with `{"topic":"higgs-lora"}`. The guide covers the offline command and `higgs_lora_merge` and the MCP calls to select, verify and restore a model.

## An audiobook from a text file

1. **Home → «Новый проект» / New project → «Из текста» / From text.** Paste the text into the field,
   give the project a name and pick how it is split:
   - «По абзацам» (by paragraphs) — a long paragraph is cut at sentences into blocks of about
     400 characters;
   - «Абзац — один блок» (one block per paragraph) — a paragraph between blank lines stays whole,
     which is what a book whose paragraphs are scenes wants;
   - «Каждая строка — клип» (each line is a clip) — one block per non-empty line;
   - «По маркерам глав» (by chapter marks) — a line starting with `#` opens a chapter named by the
     rest of the line, a line of `---` an unnamed one.

   To start from files instead, the **Files** tab takes one or several text files (each file becomes
   a chapter; several files also voice as separate projects), and the **Book** tab opens a book —
   EPUB, FB2, PDF, DOCX, HTML, Markdown or TXT — and shows its chapters before import: choose the
   chapters to voice, correct their titles and give the book one narrator voice.

   A text pasted here becomes one chapter unless «По маркерам глав» opens several; in the **Book**
   tab the chapters come from the book's own headings (a line such as `Глава 1`).
2. **Give the project a voice.** Choose the engine in «Настройки проекта» / Project settings. The
   narrator voice is set in **Cast → Voice of the project** (the Cast panel of the open project; a
   new project can also take a default voice when it is created), and **Project settings → Voices by
   language** sets a voice for one language of a multilingual book; a voice of your own is cloned in
   the voice library. With a cloning engine the reference transcript matters: transcribe it once
   («Распознать текст рефа») — the clone then reads the words of the book, not a guess at them.
3. **Listen to a block before voicing the book.** Open a block, press «Синтез» and check the engine,
   voice, pauses and rate. «Подготовка текста» shows what the engine will actually read, including
   the stress the app places and the pauses written in the text (`[pause 2s]`, `sil<[300]>`).
4. **Voice the whole project** with «Озвучить» / Voice. Every block gets a take; a take that fails
   or is out of date is shown on the block. If one project becomes too heavy to edit, make several
   projects up front, one per part, and voice each on its own.
5. **Export.** «Экспорт» → format (wav/mp3/flac), quality, and «Частями» for a long voicing:
   a part per chapter or per 1–10 hours. The dialog shows every finished file — and «Сохранить все
   файлы в папку» saves them together, with subtitles when they were asked for.

### Listening and adjusting delivery

During synthesis the status bar shows how many blocks have current audio across the whole
project, even when you start midway through a chapter. Takes with quality warnings count.
Reloading the window reconnects to the running job. The activity log shows individual steps
within that job. Closing the application also stops the local server.

Turn on **Continuous** beside Play and start from a voiced row or the player. Active takes
that failed a quality check still play and keep their warnings. The player follows the project
order, respects pauses and skips hidden blocks and blocks without current audio.
It leaves gaps unvoiced. Turn it off to stop at the end of the current block.

Right-click a block's status or row outside its text field and choose **How to speak…**.
Use a direction for tone or timbre when the voice supports it. These are suggestions to the
engine. Select words to change their rate, or start at the beginning for the whole line.
Add pauses and expression tags, then choose **Apply**. Only that block changes. Render it
again to hear new text, tags or directions. A playback effect works on existing audio.
To smooth a transition in Drama 3, open the second block’s settings and enable **Use the previous block’s voice every time**. You can also match a candidate in the director and listen with both neighbors before accepting it. Acceptance enables the link. When generating both blocks together, Speech Studio finishes the quality check of the first block before voicing the second. To accept an independent take, turn off the link first. The previous visible block must be in the same chapter and use the same speaker, language and voice. With **Auto**, the director uses the script of the spoken text as a hint. For mixed scripts or languages that share a script, set the language explicitly on each block. Choose an up-to-date, untrimmed take without errors or its own match, between 0.5 seconds and the configured reference limit (at most 12 seconds).

After changing the narrator, voice the preceding block first. The next render uses the active recording and its transcript. If the source is unavailable, the studio keeps the existing takes and explains what to fix. Turn off the link to use the block’s own uploaded sample again. Choosing a specific comparison voice overrides the link for that audition only.

Approved blocks are locked. For an older Drama 3 take with an extra syllable before the line,
render the affected block again. Updating the app leaves saved audio intact.

### Checking and exporting a multilingual book

With one take per block and recognition checks off, Speech Studio can still request a
transcript when a recording sounds unusual. If the selected recognizer cannot handle
the language, the take gets a note asking you to listen. For example, a German line
no longer interrupts a Russian book checked with GigaAM v4. Voice similarity checks
stay enabled if you selected them. Explicit recognition and automatic selection
between multiple takes still need a model that supports the language.

Listen to flagged takes before approving them. A trimmed take is checked only within
the part you kept. The word times still refer to the original recording.

For a single listening level across the book, export the whole book by chapter.
For a separate ACX check and opening and closing room tone on each file, export
one chapter at a time with chapter numbering enabled. Each file keeps the chapter’s
position in the book. The ACX preset measures the average level across the full
recording, pauses included. Review the export report for any remaining warnings.

### How long a book takes

Voicing runs at the speed of the engine, not of the player: on one GPU a cloning engine is roughly
**2–4 times faster than real time** on a modern card and slower on an old one, and the first phrase
of an engine in a process also pays for loading its weights. Four hours of speech in about an hour
and a half (a fourth of real time) is a normal result for a heavy cloning engine on a laptop GPU;
the README's «Measured speed» section has the numbers measured per engine.

What makes a long voicing slower than that:

- **quality checks** — «Проверка качества» / QC: an ASR pass over each take, a similarity check and
  extra takes cost as much as the voicing itself; for a book leave the QC takes at 1 and the ASR
  check off unless you want them per block;
- **a model that does not fit** — an engine whose weights do not fit the card runs partly on the CPU
  and becomes several times slower; «Настройки → Модели» shows the VRAM an engine asks for;
- **background work** — a separation or recognition job in the queue and an open Live session share
  the same GPU; let the queue finish before voicing a book.

RAM and VRAM: a voicing keeps the project, the takes and the audio buffers in memory, and a 450 MB
WAV is what four hours of 24 kHz mono audio weighs; 48 GB of RAM filling up is not expected for that
alone — if it happens, close other apps, keep one engine at a time, and attach the diagnostics with
the report: Settings → Quality → Diagnostics has the report pack («Отчёт») and opens the log folder
(«Логи»), and the status button in the title bar opens the journal. A drop in VRAM alone does not
mean the engine fell back to the CPU: a quality check unloads the voicing model on purpose when it
needs the memory, and the model is loaded again for the next phrase. The device the engine really
ran on is named by the engine line under the block and in the engine log; a model that does not fit,
a driver reset or a thermal limit show there.

### Where the files are

Projects live under the studio root (`SPEECH_STUDIO_ROOT`), takes beside the project, exports in the
project's `exports/` folder. The server is local: `http://127.0.0.1:8797` with the window open.

## Connecting an agent (MCP)

The studio serves an MCP server at `http://127.0.0.1:8797/mcp`; it lives while the studio runs. Any
MCP client — Claude Code, Claude Desktop, Cursor, Codex, your own script — connects to it and gets
the studio's tools: projects, blocks, voicing, the voice library, models, settings. This is what the
window's «Агент (MCP)» panel shows.

1. Open «Агент (MCP)» (in Settings, or the agent button beside the Assistant) and **copy what fits
   your client**:
   - **Claude Code** — the `claude mcp add …` command; run it in a terminal once.
   - **Cursor and other clients that speak streamable HTTP** — the JSON block; put it in the client's
     MCP settings (the address above as a `streamable-http` server).
   - **Claude Desktop** — its configuration takes stdio servers, not this block: add a command server
     that runs `npx -y mcp-remote` with the address the panel shows (by default
     `http://127.0.0.1:8797/mcp`; Node.js is needed for the bridge), then restart Desktop.
2. **Check the connection**: the panel's first dot turns on and the agent's last call is named after
   the agent has called a tool once. The second dot says whether the studio window is connected to
   the agent (it becomes the agent's target when it opens a window through the tools).
3. **Talk to the agent in its own window** — that is where you write the task, for example «озвучь
   проект «Книга», голос Анна, экспорт в mp3 частями по главам». The agent calls the studio's
   tools; the studio does the work and the window shows it.

The server is local only: it binds `localhost`/`127.0.0.1`, answers only that host name and refuses
a foreign `Origin`, so MCP stays on this machine. `SPEECH_STUDIO_API_TOKEN` is not an MCP setting: it
authorises the OpenAI-compatible API (`/v1/...`) and does not open MCP to another machine.
`docs/mcp-skill.md` is the same skill text the server serves as the `studio://skill` resource — give
it to an agent that does not read resources.

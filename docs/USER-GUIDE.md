# Speech Studio — user guide

Two things people ask about most: how to voice a whole book, and how to connect an agent over MCP.
Both are in this file; the rest of the app follows the same three steps — put text in, give a block
a voice, export the result.

## Availability

| Desktop build | Status | Package |
| --- | --- | --- |
| Windows 10/11 x64 | Standard | Installer or portable ZIP |
| macOS 13+ on Apple silicon | Experimental | DMG |
| Linux x86-64 | Experimental | AppImage or DEB |

This describes the desktop packages, not a test of every model on each OS.
Check **Settings → Models** on the target machine. An installed component
does not mean the selected model can run on the selected device.

| Task | Where to start | What still needs your decision |
| --- | --- | --- |
| Voice a book | Speech or MCP with project tools enabled | Choose the voice and check a take before exporting. |
| Transfer a voice | [Author's guide](VOICE-TRANSFER.md) | Check permission to use the recording, listen to the preview and decide whether to save it. |
| Speak to an agent | Live | Only you can switch on the microphone. |
| Change versioned packages | Local window | Review the package and device before confirming. Selection need not take effect immediately. |

## An audiobook from a text file

1. **Home → «Новый проект» / New project → «Из текста» / From text.** Paste the text into the field,
   give the project a name and pick how it is split:
   - «По абзацам» (by paragraphs) — a long paragraph is cut at sentences into blocks of about
     400 characters;
   - «Каждая строка — клип» (each line is a clip) — one block per non-empty line.

   To start from files instead, the **Files** tab takes one or several text files (each file becomes
   a block; several files also voice as separate projects), and the **Book** tab opens a book —
   EPUB, FB2, PDF, DOCX, HTML, Markdown or TXT — and shows its chapters before import: choose the
   chapters to voice, correct their titles and give the book one narrator voice.

   A text pasted here becomes one chapter. Chapters come from the **Book** tab, which reads the
   book's headings (a line such as `Глава 1`) and shows them before import.
2. **Give the project a voice.** Choose the engine in «Настройки проекта» / Project settings. The
   narrator voice is set in **Cast → Voice of the project** (the Cast panel of the open project; a
   new project can also take a default voice when it is created), and **Project settings → Voices by
   language** sets a voice for one language of a multilingual book. With a cloning engine the
   reference transcript matters: transcribe it once («Распознать текст рефа») — the clone then reads
   the words of the book, not a guess at them.
3. **Listen to a block before voicing the book.** Open a block, press «Синтез» and check the engine,
   voice, pauses and rate. «Подготовка текста» shows what the engine will actually read, including
   the stress the app places and the pauses written in the text (`[pause 2s]`, `sil<[300]>`).
4. **Voice the whole project** with «Озвучить» / Voice. Every block gets a take; a take that fails
   or is out of date is shown on the block. If one project becomes too heavy to edit, make several
   projects up front, one per part, and voice each on its own.
5. **Export.** «Экспорт» → format (wav/mp3/flac), quality, and «Частями» for a long voicing:
   a part per chapter or per N minutes/hours. The dialog lists every finished file with its own save
   action; the whole set is in the project's `exports/` folder. For «каждый блок — клип» the
   dialog also saves all the clips to one folder.

### A four-line audiobook with three roles

In **New project → From text**, name the project, choose **Each line is a clip** and paste
these four lines. The text is Russian throughout. Keep the speaker labels out of the text:
you'll enter them separately so the voices don't read them aloud.

```text
На перроне Лия заметила Такахаси и окликнула его.
— Такахаси, ты нашёл наш вагон?
— Да, Лия, он сразу за мостом.
— Тогда бежим, у нас минута!
```

Choose **one** of the two routes below, then use the same voice and listening checks for both.

#### By hand

1. Check for four blocks. If two lines landed together, open **Block settings** (sliders),
   put the cursor between the lines in the text and click **Split at the cursor**. Leave words
   on both sides. Split before approving or pinning a take; it also won't split a timed block.
   For an extra break, use **Join with the next** on the first half.
2. If a line is missing, click **Add a block after** on the preceding row (in the side panel
   when it's open on a wide screen), then paste the missing line. You can also right-click the
   row outside the text field and choose **Add a block above** or **Add a block after**.
   The new block starts with its neighbour's speaker.
3. In block 1, select the entire value of **Speaker** and type `Рассказчик`. Type `Лия` in
   block 2 and `高橋` in block 3. These names appear in **Cast** on the left (open **Cast**
   from **More** on a narrow screen). **Speaker** is editable, not a fixed menu: if only one
   suggestion appears, clear the field and type or paste the name you want.
4. Reassign block 4 by choosing or typing the same `Лия` as in block 2. To rename a role,
   replace **Speaker** on **every** line it speaks, then check the voice under the new name.
   Changing one row only moves that line. An old name with saved cast settings can remain
   in **Cast** with zero lines.

#### With the LLM director

1. Start with the same four lines in a fresh project. Check **Settings → Privacy → Director
   (podcast, characters)** to see where the chapter will go. Choose **Cast by roles** (the
   theatre masks, or **More → Cast by roles**). This runs chapter by chapter. If asked for
   cloud consent, read the provider and cost notice and click **Allow** only if you agree.
   Local or previously authorised runs may start without a prompt.
2. Check the result against the table below before voicing. The director may infer different
   names or boundaries. Correct them with **Speaker**, **Split at the cursor** or **Join with
   the next**. **Separate direct speech** alone can group the dialogue under one speaker,
   **Lines**; it doesn't identify the two characters.
3. **Put in tags (director)** is a separate, optional step for engines that support tags.
   Review the proposed text, tick **Keep** only for changes you want and explicitly confirm
   with **Apply (n)**. This confirms tags, not casting. Skip it for Qwen3-TTS.

#### Assign voices and check the recording

In **Project settings → Engine**, choose an available local engine with three distinct voices
and set the language to **RU**. For the delivery exercise, use Qwen3-TTS with its own preset
voices if available. In **Cast**, untick **One voice for the whole project**: when ticked,
it keeps your assignments but uses the project voice instead. Choose a voice once per role,
not once per block. Here is one possible cast:

| Block | Speaker | Example Qwen3-TTS voice |
| --- | --- | --- |
| 1 | Рассказчик | Ryan |
| 2 | Лия | Serena |
| 3 | 高橋 | Aiden |
| 4 | Лия | Serena |

**Speaker** is the role in the book, not the name of a voice file. Assigning Serena to Лия
doesn't rename either one. In **Block settings**, leave **Voice of the block** at **as the
speaker's**. Choosing a voice there overrides the cast for that line only. Check for an
**Own reference** too if one line sounds different.

1. Click **Voice the block** and **Listen** on block 2, then on block 4.
2. Give only block 4 a more urgent delivery. With a take and an engine that supports direction,
   open **Block settings → What to change in take #…**, enter `Speak faster, with urgency`
   and click **Redo**. **Direction** itself is read-only. Qwen3-TTS follows direction with
   its own voices, not clones. Listen again: the delivery may change, not the speaker.
3. Use **Voice changed (n)** for the remaining blocks. Wait for **4 of 4 voiced** and for
   saving to finish. Return to the project list and reopen the project by name. Check the four
   **Speaker** fields and the three voice assignments, then use **Listen from here** on block 1.
   You should hear three distinct voices, with the same voice on lines 2 and 4. If not, fix
   the assignment or override, revoice the affected lines and listen again before **Export**.

**No voice?** If the engine requires a clone and has no presets or project voice, follow the
**Voice library** link under **Engine** and select a recording you have permission to use.
If a transcript is required, use **Recognise the reference text** and check it. Replace any
voice marked **no longer in the library** in the cast or block where it was selected.

**Qwen3-TTS not available here?** Read the reason under **Engine**. For missing components,
open **Settings → Models**, select the required items under **Voices · Qwen3-TTS 1.7B**
(not **Voice from a description · Qwen3-TTS VoiceDesign**) and use **Download selected**.
Installation doesn't select the engine or guarantee it can run on your device. Reopen
**Project settings → Engine**, select Qwen3-TTS when available and recheck the cast: switching
engines can clear incompatible presets. If it's still unavailable, check the reported device
or model requirement before trying again.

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
window's «Агент (MCP)» panel shows. The active profile limits the tools and
resources an agent can see. In the full profile, open `studio://guide/index-en`
for the [local action index](tools/INDEX-en.md).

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

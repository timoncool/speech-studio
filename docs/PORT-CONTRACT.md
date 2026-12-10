# Speech export

`POST /projects/{pid}/export` returns a job ID. By default it exports the entire project. Pass `chapter` for a chapter, `ids` for a set of block IDs, or both for their intersection. Blocks follow project order. Hidden and non-speaking blocks are skipped. Additional timeline tracks are included only in whole-project exports.

With `per_block: true`, the job encodes each take as its own file. An optional `folder` names an existing absolute destination directory, typically obtained via `POST /pick-folder`. Each run creates a new subfolder there and publishes finished files individually. The terminal result gives that subfolder and its relative `files` and `recipe`. When `folder` is omitted, the existing project export directory and result paths still apply.

Both filename templates (`export_name` and `clip_name`) accept a width from 1 to 20 after `n`. For the first file, `{n3}` gives `001` and `{n5}` gives `00001`. The width is a minimum. Plain `{n}` uses two digits for joined exports and three for separate clips.

`GET /jobs/{job_id}/events` streams progress and the terminal result. Separate-file progress includes the output `folder` and a `saved` count. `POST /jobs/{job_id}/cancel` requests cancellation. Files that have already been saved remain in the output directory.

# Voice library transfer

`POST /voices/transfer` accepts `{source, lang, text}` and returns `{job_id}` for a `voice_transfer` job using the installed Qwen3-TTS Base model. The source is an existing library voice, and the target language is one of `zh`, `en`, `ja`, `ko`, `de`, `fr`, `es`, `pt`, `it`, or `ru`. Provide up to 240 characters in the target language.

The successful job returns a preview `{id}`. `GET /voices/transfer/sample?id=...` serves the audio with range support. `POST /voices/transfer/keep` accepts `{id, name}` and returns `{voice}` for the new library entry. The generated audio, target language, and text are saved together. Use a fresh name for each saved voice. Preview files older than a day are cleaned up when generating new samples.

# Project dictionary

`GET /projects/{pid}/dictionary` returns `{entries: [...]}`: the project's own pronunciation rules, in the order they apply, before the studio's global dictionary (`GET /dictionary`). A large dictionary is read in pages: `from` is the entry to start at, and the answer's `total`, `next` and `more` say where to continue. `PUT /projects/{pid}/dictionary` replaces them whole with `{entries: [...]}`. A project is read without its dictionary (it lives in `workspace/<pid>/dictionary.json`, not in `project.json`), so changing rules uses these routes, not `PUT /projects/{pid}`. A whole-project PUT that sends an empty `dictionary` keeps the stored rules. `PUT /projects/{pid}/dictionary` answers with the `X-Project-Rev` header the window's next save is based on.

# Project text

`POST /projects/{pid}/text` replaces the whole text of the project: the blocks of the old text go away (an empty `text` clears the project), while the name, settings, cast, characters and book metadata stay; the takes of the removed blocks stay on disk. The body is `{text, split?, narrator?}`; the answer is the project itself with its `X-Project-Rev` header, so the window's next save is based on that revision. `split` is `paragraphs` (the default, a long paragraph cut at sentences), `blank` (one block per paragraph between blank lines, however long) or `lines` (one block per non-empty line, a `Name:` line being that speaker's part). `narrator` names the speaker of the unlabelled prose and defaults to the studio's narrator, never to the first dialogue speaker. A missing `text` or an unknown `split` is a 400 `bad_project`.
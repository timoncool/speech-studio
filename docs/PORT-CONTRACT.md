# Signed component catalogue

`GET /setup/catalogue` returns the state of the signed component channel: `revision`, `updated_at`, `source` (`built-in` or `downloaded`), `can_rollback`, `status`, and `overrides_count`. The catalogue overrides the pinned `url`, `size` and `sha256` of component files used by the setup manifest.

`POST /setup/catalogue/refresh` downloads `docs/components/1/components.json` and its minisign signature from the published channel addresses. The new catalogue is installed only when its signature verifies for Speech Studio, `product` is `speech-studio`, `schema` is `1`, and `revision` is strictly newer than the active one. On success the replaced verified snapshot is retained as `components.previous.snapshot`. A bad signature, another product, or a stale revision is an explicit error and leaves the active catalogue unchanged.

`POST /setup/catalogue/rollback` restores the verified `components.previous.snapshot`. The snapshot being replaced becomes the previous one, so the rollback itself can be rolled back.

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

`POST /projects/{pid}/text` replaces the whole text of the project: the blocks of the old text go away (an empty `text` clears the project), while the name, settings, cast, characters and book metadata stay; the takes of the removed blocks stay on disk. The body is `{text, split?, narrator?}`; the answer is the project itself with its `X-Project-Rev` header, so the window's next save is based on that revision. `split` is `paragraphs` (the default, a long paragraph cut at sentences), `blank` (one block per paragraph between blank lines, however long), `lines` (one block per non-empty line, a `Name:` line being that speaker's part) or `markers` (a line starting with `#` opens a named chapter, a line of `---` an unnamed one). `narrator` names the speaker of the unlabelled prose and defaults to the studio's narrator, never to the first dialogue speaker. A missing `text` or an unknown `split` is a 400 `bad_project`.

# Block takes and fragments

`POST /projects/{pid}/blocks/{bid}/fragment` accepts `{from, to, text, expect_text?, expect_take?}` and returns `{job_id}`. The character range is counted in Unicode scalar values. `text` replaces those characters of the block's text and is voiced in the block's context, then spliced over the corresponding words of the active take by the recognition check's word timings. `expect_text` and `expect_take` name the state the range was measured on; a block changed meanwhile is refused. The job result names the new `take`, whether it became `active`, whether it was `adopted`, and whether it `passed` the check.

`POST /projects/{pid}/blocks/{bid}/ref` is multipart with `file`, optional `text`, `whole` and `keep`. The file is converted into the project's `refs/`. With `keep`, the recording itself is written as a take of the block, its recognised or given text becomes the block's text, and the take is checked before the request answers. If the block changed during the upload or the mandatory check cannot run, nothing is kept.

# Problem reports through the hub

`POST /hub/report-problem` files a problem report through the Studio Hub so a person without a GitHub account can report one: the hub makes an issue in the program's repository and answers `{number, url}`. The route is served only while the studio hub is running; when it is not, the router has no such route and answers 404. The body is `{kind: "bug" | "idea" | "question", what, steps?, expected?, models?, log?}`; `what` needs at least 10 characters, `log` is the tail of the engine log and is scrubbed of paths, addresses and ids before it leaves. The report works with telemetry off; the install id goes along only while telemetry is on. Refusals come back as HTTP errors with a code and reason: `400 report_refused`, `429 report_rate_limited` (with `retry_after_s`), `503 hub_not_configured | hub_busy`, `502 hub_unreachable`.

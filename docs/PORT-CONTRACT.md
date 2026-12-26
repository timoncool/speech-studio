# Port contract
`POST /text/spell-numerals` takes `{locale, blocks: [{text, lang, engine}]}` and returns `{blocks: (string | null)[]}` in request order. Pass each block's effective language or project language as `lang` and the user's locale as `locale` for automatic language and regional conventions. `null` indicates an unsupported language. The operation expands numerals, calendar dates and degrees for the editor; it does not write the project or run synthesis.

The HTTP surface of the studio: the routes the window and the local agents call. The map is not the code: the router
is `build_router` in `crates/speech-server/src/app/router.rs`, re-exported as `speech_server::build_router`; it merges
the routers of `crates/speech-server/src/app/text_api.rs` (imported there as `dict_api`) and
`crates/speech-server/src/app/hub.rs`, and declares the rest itself.

A new route is added in the same change as its row here. The test `crates/speech-server/src/app/tools/tests.rs` reads
the routes of `build_router` from its source to check the tools it exposes, so the router is readable by a test — this
document is kept in step by hand, with that list as the reference when it is unclear.

## Access

The studio listens on `127.0.0.1` only. Every request must carry a local `Host` (`localhost`, `127.0.0.1`, `[::1]`,
`tauri.localhost`); a request with a foreign `Origin` is refused unless it is an `application/json` request. This
origin check does not use `SPEECH_STUDIO_API_TOKEN`. A refusal is the plain text "This studio answers only its own window
and agents on this computer." with status 403.

Errors are JSON in every route: {"error": "<code>", "detail": "<human text>"} with 400, 404, 409 or 500. A stale
save answers 409 with `error` = `project_changed`: a whole-project PUT and the project dictionary PUT carry
`X-Project-Rev`, the revision their state was read at, and the studio refuses them when another window, an agent or a
job saved that project after it, so the window must read it again before saving.

## Server-sent events

| Method | Path | What streams |
| --- | --- | --- |
| GET | /jobs/{job_id}/events | progress of one job until it ends |
| GET | /speech/live | live voicing of a phrase while it is being made |
| GET | /mcp/window | what the window should know about the studio: changes, jobs, hints |

/chat answers with an event stream as well when it is called with streaming enabled.

## Routes

### app

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /app/paths | router.rs |

### books

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /books/{id}/chapters/{index} | router.rs |
| POST | /books/preview | router.rs |
| POST | /books/imports/{id}/cancel | router.rs |

`POST /books/preview` and `POST /projects/from-book` optionally accept the UUID header
`x-book-import-id`. Use a different UUID for each preview, creation or rebuild request.
`POST /books/imports/{id}/cancel` returns `{"cancelled":true}` when cancellation was accepted.
An accepted cancellation prevents publication of the preview or project. If saving has begun,
the route returns `409 book-import-committing` and the original request completes normally.
A request that is no longer active returns `404 book-import-missing`.
`POST /projects/from-book` accepts `summary_only: true` to omit the full project from
the response while keeping its ID and, for a rebuild, its counts and backup path.

### chat

| Method | Path | Declared in |
| --- | --- | --- |
| POST | /chat | router.rs |
| GET | /chat/models | router.rs |

### cloud

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /cloud/catalog | router.rs |
| POST | /cloud/catalog/refresh | router.rs |
| POST | /cloud/estimate | router.rs |
| GET | /cloud/form | router.rs |
| GET | /cloud/keys | router.rs |
| DELETE, PUT | /cloud/keys/{provider} | router.rs |
| GET | /cloud/spend | router.rs |

### diagnostics

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /diagnostics | router.rs |
| POST | /diagnostics/logs/reveal | router.rs |
| POST | /diagnostics/report | router.rs |
| POST | /diagnostics/report/reveal | router.rs |

### dictionary

| Method | Path | Declared in |
| --- | --- | --- |
| GET, PUT | /dictionary | text_api.rs |
| POST | /dictionary/import | text_api.rs |

The dictionary routes carry the same envelope in and out: `{"entries": [...]}`, the rules in the order they apply; a
PUT replaces the whole list. The project's rules are not part of `project.json`: `GET /projects/{pid}` answers
`dictionary: []`, and `GET /projects/{pid}/dictionary` answers the rules of the project folder's `dictionary.json`.
`PUT /projects/{pid}/dictionary` replaces that list whole — an empty list clears the project's rules — and an
ordinary whole-project `PUT /projects/{pid}` carries no dictionary, so an empty `dictionary` array in it leaves the
stored rules as they are.

### engine

For a local LoRA merge, `POST /engine/higgs/merge` (MCP `higgs_lora_merge`) accepts exactly `{"quant":"q4_k_m","adapter":"D:/adapters/voice","name":"Demo","scale":1,"mode":"delta_f32"}`. Use an installed `q8_0`, `q6_k` or `q4_k_m`, a local absolute adapter directory or .safetensors/.gguf file, a new portable name (1–80 ASCII letters, digits, hyphens or underscores, excluding Windows devices), scale −2…2 and `delta_f32`, `rankwise_f32` or `rounded_bf16_delta`. Invalid requests fail with 4xx. The response contains `job_id`. The cancellable `higgs_merge` job reports base, adapter, binding, merge (bytes done/total and pct) and publish stages. Success returns `{path,tensors}` with the absolute directory under `models_dir/higgs-custom/<name>` and number of bound tensors. Existing folders and active settings are left intact. A storage move and a merge cannot run at the same time. During a merge, `POST /setup/storage/move` returns HTTP 409. Studio-managed storage links keep the returned model path valid when the directory is moved back.

For a custom Higgs voice, `POST /engine/select` takes `{"key":"higgs_model","value":"D:/voices/Demo"}` with an absolute directory containing one GGUF, `config.json` and `tokenizer.json`. Use `"none"` to clear it. Invalid folders return HTTP 400. Verify `selection.higgs_model` in `GET /engine/capabilities`. The matching MCP tools are `settings_set` and `settings_get` (field `settings.higgs_model`). The [offline merge guide](CUSTOM-VOICE-LORA.md) is available through `studio://guide/higgs-lora` and `studio_guide` with `{"topic":"higgs-lora"}`.

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /engine/capabilities | router.rs |
| GET | /engine/google/models | router.rs |
| DELETE, GET, PUT | /engine/google/settings | router.rs |
| POST | /engine/higgs/merge | router.rs |
| GET | /engine/openrouter/catalog | router.rs |
| POST | /engine/openrouter/catalog/refresh | router.rs |
| GET | /engine/openrouter/models | router.rs |
| DELETE, GET, PUT | /engine/openrouter/settings | router.rs |
| POST | /engine/openrouter/verify | router.rs |
| GET | /engine/openrouter/voices | router.rs |
| POST | /engine/preset | router.rs |
| GET | /engine/presets | router.rs |
| GET, PUT | /engine/proxy/settings | router.rs |
| POST | /engine/proxy/test | router.rs |
| POST | /engine/select | router.rs |
| DELETE, GET, PUT | /engine/server/key | router.rs |
| GET | /engine/server/models | router.rs |
| GET | /engine/tags | router.rs |

### engines

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /engines | router.rs |

### health

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /health | router.rs |

### history

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /history | router.rs |

### hw

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /hw/snapshot | router.rs |

### Audio tools

| Method | Path | Request and response |
| --- | --- | --- |
| POST | /audio-tools/fish/batch | JSON `{requests:[{text,voice?,seed?}]}`. One to four texts, up to 1200 characters each. `voice` is a library name. Requires CUDA. Streams `task.batch.result` with the original `index` and Base64 WAV in `result.audio`, then `task.batch.done` and `[DONE]`. |
| POST | /audio-tools/jev | Multipart `audio` (a recording up to 60 seconds) and `request` (JSON `{question,decision_type,criteria?,stream?}`). `decision_type` is `noul`, `choice`, or `score`. Choice and score require ordered `criteria`. In streaming mode, the uploaded recording feeds 160 ms windows and events include decision artifacts. Both modes end with `task.stream.done` and `[DONE]`. |

Install the optional `fish-audio` and `qwen-audio-jev` components through `/setup/download`. Select the device and runtime options with `/engine/select` using `fish_audio_backend`, `fish_audio_codec_window`, `fish_audio_cache`, `audio_jev_backend`, or `audio_jev_context`. Inference failures after the event stream opens arrive as an `error` event with `error.message`.

### Director review

| Method | Path | Request and response |
| --- | --- | --- |
| POST | /projects/{pid}/director-review/analyze | Accepts `{chapter?, ids?, tempo_threshold?, joins?:[{left,right}], jev?}` and returns `job_id`. Records local pace change under `joins[].pace` for comparable adjacent blocks. Use `joins` for up to 16 preview windows in one job. `jev:true` also rates the chosen eligible joins with the optional Qwen-Audio-Jev Tiny model. |
| GET | /projects/{pid}/director-review | Returns the latest `schema`, `fingerprint`, `stale`, `blocks`, `joins`, `annotations` and model status. Before analysis it returns `status:not_analyzed` and the saved annotations. |
| GET | /projects/{pid}/director-review/audio/{token} | Seekable WAV from the report or comparison job. The JSON response contains the loopback-relative `audio_url`. |
| PUT | /projects/{pid}/director-review/tempo-marks/{id} | Saves `{id,chapter,start_block,end_block,kind,comment?,min_wpm?,max_wpm?,reference_block?,reference_take?,join_left?,join_right?}`. The supported kinds are `slow_down`, `build`, `pause_before_climax` and `note`. A planned pause on a join needs both `join_left` and `join_right`. |
| DELETE | /projects/{pid}/director-review/tempo-marks/{id} | Removes the saved mark and returns updated annotations. |
| PUT | /projects/{pid}/director-review/issues/{id} | Stores `{status,remark?,expected_fingerprint}` against one signal. A stale report or issue returns HTTP 409. The update leaves the block's review and QC independent. |
| GET | /projects/{pid}/director-review/chapters/{cid}/baseline | Returns the project `revision`, saved control version if present, current metrics, changes, summarized shifts, and unavailable reference audio. |
| PUT | /projects/{pid}/director-review/chapters/{cid}/baseline | Saves `{name,expected_revision,allow_missing?,replace?}`. A revision mismatch or an existing version without explicit replacement returns HTTP 409. The snapshot retains measurements when its reference audio becomes unavailable. |
| POST | /projects/{pid}/blocks/{bid}/director-review/candidate | Accepts `{check?,voice?,rate?,match_previous?:{block,take}}` and returns a job ID. `voice` names an alternate library reference. `rate` sets the opening pace from 0.7 to 1.3. For Drama 3, supply the preceding block ID and its active take number in `match_previous` instead of `voice` and `rate`. This forces recognition QC and saves an independent take with `alignment` metadata. The result includes `candidate_take`, `approved_take`, `reference_take`, `matched_rate` (tempo multiplier or null) and `qc_error`. Director acceptance requires passing QC and an unchanged source recording. The job keeps the active take, pinned take and approval. Accepting a matched take sets the block field `match_previous: true`. Each render uses the preceding visible block’s current take in place of `own_ref`. After changing voices, render the source first. An unavailable or stale source stops the render. Set the field to `false` to unlink. For voiced blocks with automatic language selection, project responses include `status[bid].review_lang`, a script-based director hint. A missing hint or `auto` cannot establish a match. Explicit block or project languages take precedence. |
| POST | /projects/{pid}/blocks/{bid}/director-review/pronunciation | Accepts `{take?}` (defaults to the active take) and returns a job ID. Reads saved QC and requests Jev clarity and perceived-accent hints on the first 24 seconds. Results include the assessed duration and explicit per-question or model errors. |
| POST | /projects/{pid}/blocks/{bid}/director-review/compare | Accepts `{candidate_take,mode?,baseline_chapter?}`; `mode` is `line` or `neighbors`. The job returns two randomly ordered playback URLs, anchors, saved QC, `identical_audio` (byte-identical rendered previews), and an acceptance token when applicable. If `can_accept` is false the comparison is for listening only. |
| POST | /projects/{pid}/blocks/{bid}/director-review/accept | Accepts `{approved_take,candidate_take,mode,fingerprint,comparison}` from the comparison. Supply the `reference_take` number as `approved_take` for a current unapproved reference. On success updates active, approval, review and any pin together. A stale comparison returns HTTP 409. For linked blocks only candidates matched to the current preceding take can be accepted. Unlink explicitly to accept an independent recording. |

Tempo is measured from complete words with ASR timings after trim and voice montage. The report gives words per minute of the effective clip and words per minute of speech after excluding interword gaps of at least 250 ms. Voice-only join previews cover up to two seconds on each side before master processing. The optional Jev response is attached to the measured join with a question version and is a hint for listening. The report, preview files and Jev responses are derived data. Saved approvals, marks, decisions and control versions are part of the project.

### jobs

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /jobs | router.rs |
| GET | /jobs/{job_id} | router.rs |
| POST | /jobs/{job_id}/cancel | router.rs |
| GET | /jobs/{job_id}/events | router.rs |

### journal

| Method | Path | Declared in |
| --- | --- | --- |
| DELETE, GET, POST | /journal | router.rs |
| DELETE | /journal/{id} | router.rs |

### listen

| Method | Path | Declared in |
| --- | --- | --- |
| GET, PUT | /listen/{pid} | router.rs |
| POST | /listen/{pid}/aligned | router.rs |
| GET | /listen/{pid}/audio | router.rs |
| POST | /listen/{pid}/check | router.rs |
| POST | /listen/{pid}/cut | router.rs |
| POST | /listen/{pid}/export | router.rs |
| POST | /listen/{pid}/speakers/match | router.rs |
| POST | /listen/{pid}/speakers/remember | router.rs |
| GET | /listen/{pid}/stats | router.rs |
| POST | /listen/{pid}/to-speech | router.rs |
| POST | /listen/{pid}/transcribe | router.rs |
| POST | /listen/{pid}/voices | router.rs |
| POST | /listen/from-path | router.rs |
| GET | /listen/record/live | router.rs |
| POST | /listen/record/start | router.rs |
| POST | /listen/record/stop | router.rs |
| GET | /listen/subtitle-rules | router.rs |
| POST | /listen/upload | router.rs |
| GET, POST | /listen/watch | router.rs |
| POST | /listen/watch/stop | router.rs |

### mcp

| Method | Path | Declared in |
| --- | --- | --- |
| POST | /mcp | router.rs (JSON-RPC request body up to 64 MiB) |
| POST | /mcp/agent-llm/v1/chat/completions | router.rs |
| GET | /mcp/status | router.rs |
| GET | /mcp/window | router.rs |
| POST | /mcp/window/focus | router.rs |
| POST | /mcp/window/result | router.rs |

### mic

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /mic/state | router.rs |

### music

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /music/studios | router.rs |

### openai

| Method | Path | Declared in |
| --- | --- | --- |
| DELETE, POST | /openai/key | router.rs |
| DELETE, GET | /openai/log | router.rs |
| GET | /openai/settings | router.rs |

### pick-file

| Method | Path | Declared in |
| --- | --- | --- |
| POST | /pick-file | router.rs |

Send `{}` to open a local LoRA file dialog (MCP `file_pick`). The response is `{"file":"D:/adapters/voice.gguf"}` or `{"file":null}` on dismissal.

### pick-folder

| Method | Path | Declared in |
| --- | --- | --- |
| POST | /pick-folder | router.rs |

Send `{}` to choose a local directory, including a LoRA adapter folder. The response is `{"dir":"D:/adapters/voice"}` or `{"dir":null}` on dismissal. If the dialog task fails, the server returns HTTP 500.

### projects

| Method | Path | Declared in |
| --- | --- | --- |
| GET, POST | /projects | router.rs |
| DELETE, GET, PUT | /projects/{pid} | router.rs |
| GET | /projects/{pid}/auto-cast | router.rs |
| POST | /projects/{pid}/blocks/{bid}/ab | Both sides of a blind comparison use the same source snapshot. The completed job returns the two take numbers together. A failed or stale comparison leaves the active take and history intact. |
| POST | /projects/{pid}/blocks/{bid}/fix | router.rs |
| POST | /projects/{pid}/blocks/{bid}/fragment | router.rs |
| POST | /projects/{pid}/blocks/{bid}/ref | router.rs |
| POST | /projects/{pid}/cast | router.rs |
| POST | /projects/{pid}/check | router.rs |
| GET, PUT | /projects/{pid}/dictionary | text_api.rs |
| POST | /projects/{pid}/dictionary/try | router.rs |
| GET | /projects/{pid}/dictionary-counts | text_api.rs |
| POST | /projects/{pid}/enrich | router.rs |
| POST | /projects/{pid}/export | router.rs |
| GET | /projects/{pid}/export-check | router.rs |
| GET | /projects/{pid}/exports | router.rs |
| GET | /projects/{pid}/exports/{file} | router.rs |
| POST | /projects/{pid}/exports/{file}/reveal | router.rs |
| POST | /projects/{pid}/exports/{file}/save-as | router.rs |
| POST | /projects/{pid}/exports-to-folder | router.rs |
| POST | /projects/{pid}/extend | router.rs |
| GET | /projects/{pid}/google | router.rs |
| GET | /projects/{pid}/lint | router.rs |
| GET | /projects/{pid}/media/{file} | router.rs |
| GET | /projects/{pid}/media/{file}/peaks | router.rs |
| POST | /projects/{pid}/package | router.rs |
| GET | /projects/{pid}/quality | router.rs |
| DELETE, GET | /projects/{pid}/queue | router.rs |
| DELETE | /projects/{pid}/queue/{n} | router.rs |
| POST | /projects/{pid}/restore | router.rs |
| POST | /projects/{pid}/save-export | router.rs |
| POST | /projects/{pid}/synth | router.rs |
| GET | /projects/{pid}/takes/{file} | router.rs |
| GET | /projects/{pid}/takes/{file}/peaks | router.rs |
| POST | /projects/{pid}/text | router.rs |
| GET | /projects/{pid}/timeline | router.rs |
| POST | /projects/{pid}/tracks/import | router.rs |
| POST | /projects/{pid}/tracks/music | router.rs |
| POST | /projects/{pid}/tracks/upload | router.rs |
| GET | /projects/{pid}/tries/{file} | router.rs |
| GET | /projects/{pid}/unknown-words | text_api.rs |
| POST | /projects/from_url | router.rs |
| POST | /projects/from-book | router.rs |
| POST | /projects/from-subtitles | router.rs |
| POST | /projects/podcast | router.rs |

`POST /projects/{pid}/text` replaces the whole text of the project: the blocks of the old text go away (an empty
`text` clears the project), while the name, settings, cast, characters and book metadata stay; the takes of the
removed blocks stay on disk. `split` is `paragraphs` (the default), `blank` (one block per paragraph between blank
lines) or `lines` (one block per line, a `Name:` line being that speaker's part). `narrator` names the speaker of
the unlabelled prose and defaults to the studio's narrator, never to the first dialogue speaker.
#### Block fragment

`POST /projects/{pid}/blocks/{bid}/fragment` takes `{"from": <number>, "to": <number>, "text": "<phrase>"}`: `from` and
`to` are Unicode scalar indices into the block's text, widened to whole words when they cut through one; `text` replaces
those characters of the block's text, is voiced again in the block's voice and direction, and the job puts it in place
of those words in the active take. The answer is `{"job_id": "<id>"}`; the finished job answers
`{"mode": "fragment", "take": <n>, "active": <n|null>, "adopted": <bool>, "passed": <bool>, "from": <seconds>,
"to": <seconds>}`, where `adopted` is false when the take in place was kept and the block's text was left as it was. A
text, voice or take the block gained meanwhile is not overwritten: the job answers `speech-fragment-edited` and changes
nothing. A window that measured the range on a block it read earlier also sends `"expect_text": "<block text>"` and
`"expect_take": <n|null>`; a block whose text or active take changed while the job waited in the queue answers
`speech-fragment-edited` instead of replacing the words the offsets no longer name. An agent sends neither: the request
snapshots the block's text and active take as it is when the request arrives, and a block changed while the job waited in
the queue answers `speech-fragment-edited` all the same.

The words are placed by the block's prepared projection: a word a dictionary rule or the number normalizer expands
(`NYC` read as `New York City`) keeps the source characters it stands for, so selecting it replaces the whole sound of
that source word, while a literal word with the same spelling keeps its own sound. The phrase is voiced with the delivery
the prepared block gives the replacement at that place and at the source take's stored `native_speed` (the engine tempo it
was written at, a multiple of the normal one) together with its `fit_stretch`, so the new sound is at the pace of the
audio retained beside it; a whole-take replacement starts its own fit budget. A trim moved while the phrase was voiced
answers `speech-fragment-edited` instead of saving a take fitted for other audio.

#### Block recording

`POST /projects/{pid}/blocks/{bid}/ref` is a multipart form: the `file` field is the clip and `text` its transcript (empty —
recognised). `whole` uses the entire clip as the synthesis context (without it only its beginning, up to the reference
length limit, is used); it does not change the block's script. `keep` puts the clip itself into the block as a take of the
text it brings: the take's key names the block's new text, that transcript becomes the block's text, and a phrase voiced
later goes over the kept recording. The extraction and recognition take a while and the editor stays writable: a block whose text, active take
or key changed meanwhile is refused with `speech-recording-edited` instead of overwritten. The kept take is written and
recognised in the global job worker, which owns the models, so an upload beside a running synthesis cannot unload its
engine; the POST answers when that job is done, and a failed keep answers `bad_ref` with the job's error.

### record

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /record/devices | router.rs |
| GET | /record/level | router.rs |
| POST | /record/start | router.rs |
| POST | /record/stop | router.rs |
| POST | /record/test | router.rs |
| GET | /record/test/audio | router.rs |
| POST | /record/test/stop | router.rs |

### renders

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /renders | router.rs |

### separate

| Method | Path | Declared in |
| --- | --- | --- |
| POST | /separate | router.rs |

### settings

| Method | Path | Declared in |
| --- | --- | --- |
| PUT | /settings/ui-lang | router.rs |

### setup

| Method | Path | Declared in |
| --- | --- | --- |
| POST | /setup/browse | router.rs |
| POST | /setup/cancel | router.rs |
| POST | /setup/download | router.rs |
| POST | /setup/import | router.rs |
| POST | /setup/open-models | router.rs |
| POST | /setup/remove | router.rs |
| GET | /setup/status | router.rs |

`GET /setup/status` includes `downloadDependencies` for Supertonic 3 and Qwen3-TTS. The map lists the components for the configured voicing device and, for the Russian stress adapter, the active Qwen talker quantization. `POST /setup/download` includes missing dependencies in the background job. If the request also names a Qwen talker quantization, that explicit choice takes precedence. Status, completed files, resumable downloads and model selection use `SPEECH_STUDIO_MODELS_ROOT` when set.

### speaker-profiles

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /speaker-profiles | router.rs |
| DELETE | /speaker-profiles/{name} | router.rs |

### speech

| Method | Path | Declared in |
| --- | --- | --- |
| POST | /speech/bench | router.rs |
| DELETE, POST | /speech/listen | router.rs |
| GET | /speech/listen/floor | router.rs |
| GET | /speech/listen/lines | router.rs |
| GET | /speech/listen/metrics | router.rs |
| POST | /speech/listen/mute | router.rs |
| GET | /speech/listen/next | router.rs |
| POST | /speech/listen/text | router.rs |
| GET | /speech/live | router.rs |
| POST | /speech/role | router.rs |
| POST | /speech/role/review | router.rs |
| GET | /speech/roles | router.rs |
| DELETE, POST | /speech/say | router.rs |
| DELETE, GET, POST | /speech/say/{session} | router.rs |
| POST | /speech/say/{session}/continue | router.rs |
| GET, POST | /speech/say/voice | router.rs |

### speechproj

| Method | Path | Declared in |
| --- | --- | --- |
| POST | /speechproj/import | router.rs |

### text

| Method | Path | Declared in |
| --- | --- | --- |
| POST | /text/direct-speech | router.rs |
| POST | /text/prepare | text_api.rs |
| POST | /text/stress | router.rs |

### timings

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /timings | router.rs |

### url

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /url/fetches | router.rs |
| DELETE, GET | /url/fetches/{id} | router.rs |
| POST | /url/fetches/{id}/cancel | router.rs |
| POST | /url/fetches/{id}/resume | router.rs |
| GET, POST | /url/probe | router.rs |
| GET | /url/tool | router.rs |
| POST | /url/tool/update | router.rs |

### v1

| Method | Path | Declared in |
| --- | --- | --- |
| POST | /v1/audio/speech | router.rs |
| POST | /v1/audio/transcriptions | router.rs |
| GET | /v1/models | router.rs |

### voice-gate

| Method | Path | Declared in |
| --- | --- | --- |
| GET, POST | /voice-gate | router.rs |
| POST | /voice-gate/enroll | router.rs |
| DELETE | /voice-gate/owner | router.rs |
| GET | /voice-gate/score | router.rs |
| POST | /voice-gate/test | router.rs |
| GET | /voice-gate/wake-score | router.rs |

### voices

`GET /voices/catalog` returns a `revision` and entries tagged with that same revision. `POST /voices/get` accepts `{name, revision?}`; older clients may omit `revision`. When a supplied revision is no longer current, the response includes `refresh_catalog: true` and leaves installed files unchanged.

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /voices | router.rs |
| POST | /voices/card | router.rs |
| GET | /voices/catalog | router.rs |
| POST | /voices/clean | router.rs |
| POST | /voices/delete | router.rs |
| POST | /voices/denoise | router.rs |
| POST | /voices/design | router.rs |
| POST | /voices/design/keep | router.rs |
| GET | /voices/design/sample | router.rs |
| POST | /voices/download-pack | router.rs |
| POST | /voices/export | router.rs |
| POST | /voices/get | router.rs |
| POST | /voices/import | router.rs |
| POST | /voices/import-zip | router.rs |
| POST | /voices/level | Accepts `{name,measure?:boolean}`. Returns `{name,lufs,quiet,voice}` with the current audio revision after measurement or normalization. |
| GET, POST | /voices/photo | router.rs |
| POST | /voices/ref-apply | Accepts `{name,start,end,source_hash?,source_revision?,audio_revision?}` in seconds. Pass both source fields from the selection to detect changed audio, word timings, text or card. For manual trimming pass the displayed voice’s `audio_revision`. Out-of-range or stale edits fail without replacing the recording. |
| POST | /voices/ref-candidates | router.rs |
| POST | /voices/ref-select | Starts an analyze job from `{name,source?:"auto"|"original"|"current",jev?:boolean}`. The result includes actual `source`, `source_hash` (audio SHA-256), `source_revision` (opaque selection token), candidate ranges, transcripts, an optional CJK timing snapshot (`timed_words`, including fresh recognition with no stored sidecar), `selected` (a zero-based index or null), `method`, and `jev.status` plus per-candidate evidence. `auto` (default) uses the current audio for cleaned voices and otherwise prefers the preserved original. Uses Jev when installed. |
| POST | /voices/ref-keep | Saves a new voice variant from `{job_id,name,index?}`. It uses the recommended index when omitted, verifies that the recording still matches the selection, and returns `{voice}`. |
| POST | /voices/rename | router.rs |
| POST | /voices/restore | router.rs |
| GET | /voices/sample | Exact library name, optional `original=1`. Use `profile=1` for at most 12 seconds of 16 kHz mono PCM WAV. Normal playback supports Range, `Cache-Control: no-store`. `GET /voices` exposes `audio_revision` for refreshing players after equal-size edits. |
| POST | /voices/transcribe | router.rs |
| POST | /voices/transcript | Requires `{name,text}` with a string. An empty string clears the transcript, including voice-pack aliases. |

# Signed component catalogue

`GET /setup/catalogue` returns the state of the signed component channel: `revision`, `updated_at`, `source` (`built-in` or `downloaded`), `can_rollback`, `status`, and `overrides_count`. The catalogue overrides the pinned `url`, `size` and `sha256` of component files used by the setup manifest.

`POST /setup/catalogue/refresh` downloads `docs/components/1/components.json` and its minisign signature from the published channel addresses. The new catalogue is installed only when its signature verifies for Speech Studio, `product` is `speech-studio`, `schema` is `1`, and `revision` is strictly newer than the active one. On success the replaced verified snapshot is retained as `components.previous.snapshot`. A bad signature, another product, or a stale revision is an explicit error and leaves the active catalogue unchanged.

`POST /setup/catalogue/rollback` restores the verified `components.previous.snapshot`. The snapshot being replaced becomes the previous one, so the rollback itself can be rolled back.

# Speech export

`POST /projects/{pid}/export` returns a job ID. By default it exports the entire project. Pass `chapter` for a chapter, `ids` for a set of block IDs, or both for their intersection. Blocks follow project order. Hidden and non-speaking blocks are skipped. Additional timeline tracks are included only in whole-project exports.

For multi-file audio exports, each entry in `parts` includes file-local marks, duration, LUFS before and after levelling, and an ACX report when requested. Marks in the top-level result use the concatenated output timeline. The top-level ACX report is the first failed report, or the first report if all passed. Each ACX file has its own opening and closing room tone.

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

# Studio Hub news

`POST /v1/hub/telemetry` verifies persistence before enabling reports. A failed save returns HTTP 500 and disables reporting for this session. Revoking consent interrupts outstanding report requests.

`GET /v1/hub/state?lang=…` includes `externalNews` (boolean, default false).
`POST /v1/hub/external-news` accepts `{"enabled":true}` or `{"enabled":false}` and returns
`{"externalNews":…}` after saving the choice. Enabling starts a background refresh.
Disabling cancels pending feed requests, hides cached notices and source metadata,
and makes `POST /v1/hub/refresh` and `GET /v1/hub/media/{key}` return 403.
Statistics require separate consent. Both permissions start off on first migration.
Bundled release news and GitHub updates do not use this API.

# Problem reports through the hub

`POST /hub/report-problem` files a problem report through the Studio Hub so a person without a GitHub account can report one: the hub makes an issue in the program's repository and answers `{number, url}`. The route is served only while the studio hub is running; when it is not, the router has no such route and answers 404. The body is `{kind: "bug" | "idea" | "question", what, steps?, expected?, models?, log?}`; `what` needs at least 10 characters, `log` is the tail of the engine log and is scrubbed of paths, addresses and ids before it leaves. The report works with telemetry off; the install id goes along only while telemetry is on. Refusals come back as HTTP errors with a code and reason: `400 report_refused`, `429 report_rate_limited` (with `retry_after_s`), `503 hub_not_configured | hub_busy`, `502 hub_unreachable`.

# Text spelling

`POST /text/spell-numerals` takes `{locale, blocks: [{text, lang, engine}]}` and returns `{blocks: (string | null)[]}` in request order. Pass each block's effective language or project language as `lang` and the user's locale as `locale` for automatic language and regional conventions. `null` indicates an unsupported language. The operation expands numerals, calendar dates and degrees for the editor; it does not write the project or run synthesis.

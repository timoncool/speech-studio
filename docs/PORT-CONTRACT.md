# Port contract

The HTTP surface of the studio: the routes the window and the local agents call. The map is not the code: the router
is `build_router` in `crates/speech-server/src/app/router.rs`, re-exported as `speech_server::build_router`; it merges
the routers of `crates/speech-server/src/app/text_api.rs` (imported there as `dict_api`) and
`crates/speech-server/src/app/hub.rs`, and declares the rest itself.

A new route is added in the same change as its row here. The test `crates/speech-server/src/app/tools/tests.rs` reads
the routes of `build_router` from its source to check the tools it exposes, so the router is readable by a test — this
document is kept in step by hand, with that list as the reference when it is unclear.

## Access

The studio listens on `127.0.0.1` only. Every request must carry a local `Host` (`localhost`, `127.0.0.1`, `[::1]`,
`tauri.localhost`); a request with a foreign `Origin` is refused unless it is an `application/json` request or carries
the token from `SPEECH_STUDIO_API_TOKEN`. A refusal is the plain text "This studio answers only its own window and
agents on this computer." with status 403.

Errors are JSON in every route: {"error": "<code>", "detail": "<human text>"} with 400, 404, 409 or 500. A stale
window save answers 409 with `error` = `project_changed`: the project was changed by another window, an agent or a job,
so the window must read it again before saving.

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

### engine

| Method | Path | Declared in |
| --- | --- | --- |
| GET | /engine/capabilities | router.rs |
| GET | /engine/google/models | router.rs |
| DELETE, GET, PUT | /engine/google/settings | router.rs |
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
| POST | /mcp | router.rs |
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

### pick-folder

| Method | Path | Declared in |
| --- | --- | --- |
| POST | /pick-folder | router.rs |

### projects

| Method | Path | Declared in |
| --- | --- | --- |
| GET, POST | /projects | router.rs |
| DELETE, GET, PUT | /projects/{pid} | router.rs |
| GET | /projects/{pid}/auto-cast | router.rs |
| POST | /projects/{pid}/blocks/{bid}/ab | router.rs |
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
| POST | /voices/level | router.rs |
| GET, POST | /voices/photo | router.rs |
| POST | /voices/ref-apply | router.rs |
| POST | /voices/ref-candidates | router.rs |
| POST | /voices/rename | router.rs |
| POST | /voices/restore | router.rs |
| GET | /voices/sample | router.rs |
| POST | /voices/transcribe | router.rs |
| POST | /voices/transcript | router.rs |

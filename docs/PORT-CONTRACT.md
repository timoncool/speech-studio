# Capability discovery

The desktop package [availability matrix](USER-GUIDE.md#availability) is not a
list of enabled endpoints. Use `GET /setup/status` → `engine_capabilities.routes`
for the actual route IDs, targets and reasons on this machine. An installed
package, a selected generation and a running target are distinct states.

On `/mcp`, use `tools/list` and `resources/list` for the current profile.
The full profile includes `studio://guide/index-en` and
`studio://guide/voice-transfer-en`. Discovery grants neither author-window
access nor consent to retain audio. See the [agent instructions](mcp-skill.md).

# Listening preview copy

POST `/listen/{pid}/process/{preview_id}/copy` with only `{"rev":number}` (MCP `listen_process_copy`):
explicitly publish one processed track as a new untranscribed Listening project, returning
`{project_id,export_file}`. The project owns independent WAV source and export bytes. The origin binds
the source project, revision and interval in seconds. No external save. Invalid track count or region: 400;
foreign preview: 404; stale source: 409; expired: 410.

# Private prosody review

Director review may include a block's `prosody` observation. The private native
`acting_audition` operation `prosody` and `acting_audition_audio` (action
`audio`) forward `block_id` as the path segment of the existing author-only
`POST /projects/{pid}/blocks/{bid}/performance/prosody`. The main speech
window, editor, lease nonce and project revision are checked as for audition.
No public or MCP access. The shell retains the nonce.

All actions use the same fresh `request_id` UUID for one pair. `prepare`
adds `snapshot`, observation `fingerprint` and zero-based `pause_index`;
returns only request ID and sides a/b. `audio` adds `side`, returns no-store
mono 24 kHz PCM16 WAV. `reveal` returns original side, removed samples,
pause index, lead-in and observation. `cancel` releases the pair (204).
No preference, adoption or project write. See [interpretation](acting-prosody.md).

# Speech model comparison

`POST /projects/{pid}/blocks/{bid}/ab` accepts two `sides`, each with engine,
optional voice and optional `model_profile` (same route_id, targetId, session
and request as project params). Omission inherits the effective profile on the
same engine; other engines do not inherit its private fields. Explicit profiles
require Audio8 TTS and per-block mode. Invalid routes or missing reference text
fail the job. Each result side includes effective model_profile (null with
reason_code=no_profile for built-in mode). A winning decision saves the
side's parameters on that block; a tie leaves them unchanged.

# Spelling numerals

`POST /text/spell-numerals` spells numbers, dates and degrees in selected blocks.
Supply the UI `locale` and each block's effective `lang` and `engine` ID:
`{"locale":"en-US","blocks":[{"text":"2","lang":"ru","engine":"supertonic"},{"text":"2","lang":"de","engine":"supertonic"},{"text":"2","lang":"en","engine":"supertonic"}]}`.
The response is `{"blocks":["два",null,"two"]}`. Positions and length are preserved, including an empty list.
Unsupported languages return null; supported text without replacements is unchanged.
Supported languages are ru, en, es, fr, pt and zh. An empty language or auto uses Russian or Chinese script when detected, otherwise the UI locale.
All fields are required; malformed batches return 4xx. Nothing is saved; use a separate project update to keep reviewed changes.

# Fish Audio S2 Pro batch preview

Authenticated `POST /audio-tools/fish/batch` accepts JSON
`{"requests":[{"text":"Hello","voice":"Anna","seed":0},{"text":"World"}]}`.
Supply 1–4 items with nonblank text (at most 1200 Unicode characters, no NUL).
Only optional fields are a uint32 seed and a library voice name with audio and
a nonblank transcript. Paths, extra fields and invalid inputs return 400.
Missing or wrong-size weights, invalid settings or unavailable CUDA runtime
return 503; internal preparation failures return 500. HTTP errors use
`{"error":{"message":"…"}}`. This tool requires CUDA 12 or 13 even in auto
mode. Its selection keys are `fish_audio_backend` (auto/default or gpu),
`fish_audio_codec_window` (0, 32/default, 64) and `fish_audio_cache` (0/default or 1).

200 `text/event-stream`: each data event is
`{"type":"task.batch.result","index":0,"result":{"audio":"<base64 WAV>"}}`
with a unique zero-based request index, in any order. Success requires all
results followed by `{"type":"task.batch.done"}` then literal `[DONE]`.
Sidecar startup, transport and validation errors (including events over
32 MiB) end the stream with `{"type":"error","error":{"message":"…"}}`
instead of completion. EOF without both terminators is not success.
Disconnecting cancels the wait or playback request; no persistent job is created.

# Signed component catalogue

### Versioned packages

`GET /setup/status` adds `packages` (empty when the signed catalogue has no packages).
Each compatible release/variant has `unitId, kind, family, label` (language map),
`digest` (64 lowercase hex characters), `releaseId, version, variant, backend`,
nullable `installedReleaseId, selectedReleaseId, runningReleaseId, previousReleaseId`,
`held, busy, restartRequired, reason` (nullable), `downloadBytes`,
`dependencies` (array of `{unitId,releaseId,variant}`) and `actions`.
Use release IDs, not version string comparisons.

POST `/setup/download` accepts exactly one target: the existing ids, requirement or
queue control, or `{"package":{"unitId":"primary","releaseId":"a","variant":"q8_0","digest":"<digest>","action":"install","offline":false}}`.
Actions: install, update, select, hold, unhold, repair, rollback. Offline forbids
network transfer. Install stages a generation; select chooses it. Update asks to
select after verification; selection can wait for unload or restart.

POST `/setup/import` also accepts `{"path":"<absolute folder>","package":<same package object>}`
with offline true and install, update or repair. Supply the signed files (including
original archives) at their root-relative paths in that folder. The direct import
form `{path,id?}` retains its existing report.

Package success is HTTP 200 with exactly `{"download":<DownloadJob>}` for queued
work (same item schema as status.queue.items; control by id and attempt), or
`{"status":<GET /setup/status response>}` for synchronous actions including import.
Package mutations are local-window only (403 window_required for an agent header
or foreign Origin). Errors use `{code,detail}`: 400 invalid_request, 409 digest_changed,
package_incompatible, busy, held, not_installed, selection_changed, dependency_busy,
rollback_unavailable, offline_missing or offline_import_failed, 507 disk_space.

### Catalogue metadata

`GET /setup/catalogue` reads the signed component channel without starting a check. All five routes return the same state on success (HTTP 200), not the file table:

- Active catalogue: `revision`, `digest` (SHA-256 of the signed JSON), `updated_at`, `source` (`built-in` or `downloaded`), `overrides_count`, `status` (`built-in`, `updated` or `error`), `can_rollback`, `built_in_revision` and `highest_revision` (highest confirmed revision).
- Check: `check_status` (`idle`, `repaired`, `offline`, `current`, `available`, `unavailable`, `rejected`, `conflict` or `stale`), nullable `checked_at` (Unix seconds), `checked_url` (public channel address), `refresh_error` (diagnostic) and `candidate` (null or `{revision, digest, updated_at, overrides_count}`).

All four POST actions are window controls, not agent tools. A request with any `x-speech-agent` header (even `0`) or a foreign Origin is refused with 403 before body parsing, including JSON requests. The normal local Host guard still applies.

`POST /setup/catalogue/check` takes `{"offline": true}` for a strictly local check: no transport, no publication, and no clearing of the prior candidate or network diagnostics. With `{}` or `{"offline": false}`, the window explicitly checks the published channels for `components.json` and its matching minisign signature. A candidate must verify for `speech-studio`, schema 1, and be newer than **highest_revision**, not merely the active revision. A matching active copy is current. A check never activates a candidate. Read `check_status` and `refresh_error`: even `unavailable`, `rejected`, `conflict` and `stale` are check results (200), not successful updates.

`POST /setup/catalogue/accept` takes exactly `{revision, digest}` from the reviewed candidate: a positive unsigned 64-bit integer and 64 lowercase hexadecimal characters. It publishes that verified pair without downloading again, saving the replaced snapshot for rollback. Repeating the exact active pair returns 200 without rewriting it. A missing or changed candidate, or a superseded check, returns 409 `catalogue_changed`; check again.

Both actions require an `application/json` object of at most 1024 bytes, with no other fields (including addresses, paths, pins or commands). Errors use `{code, detail}`: 400 `bad_catalogue_request`, 413 `catalogue_body_too_large`, 415 `catalogue_json_required`, or for other check/accept failures respectively 502 `catalogue_check_failed` and 500 `catalogue_accept_failed`.

`POST /setup/catalogue/refresh` (no body required) performs an online check and accepts an available candidate in one action, without review. A current catalogue needs no change. Failure returns 502 `catalogue_refresh_failed`.

`POST /setup/catalogue/rollback` (no body required) swaps the active metadata with the verified `components.previous.snapshot`, so the swap itself can be reversed. It does not lower `highest_revision`. Missing previous metadata returns 409 `no_rollback`; other failures return 500 `rollback_failed`. These routes only affect catalogue metadata (the setup manifest's download URL, size and SHA-256 pins). They do not install or roll back binaries or models, or change the selected model.

# Private session line auditions

The native author must opt in separately with `AppState::with_line_private_audition`
on discovery and each line request. GET `/projects/{pid}/performance` reports
`linePrivateAuditionEnabled` (default false). Line editor access alone is insufficient.
POST JSON (64 KiB maximum, no query) under
`/projects/{pid}/blocks/{bid}/performance/line/audition/` with the same window,
editor, nonce and X-Project-Rev as the reviewed session recording. Include a fresh
canonical UUID `request_id` and the current `review_id` in each body.

- `plan`: add `confirmed:{language:true,reading:true,protected:boolean}`
  (protected must be true for protected lines). Returns `{plan_id,variant:"line",budget:1,losses}`.
- `start`: add the four fields returned by plan unchanged. Spends the plan once,
  waits for the private local job and returns only `{result_id}`. Replay the exact
  plan or start body to recover a lost reply while that stage is still current.
- `listen`: add `result_id`. Consumes the result and returns no-store audio/wav.
  Never put an ID or confirmation in the URL.

The plan and its audio share a 120-second lifetime capped by the lease.
Replacement, recheck, revocation, close, project changes and restart invalidate
access. No project recording, saved take, library voice, archive or agent tool.

# Retaining a line source

Native line editor only: POST JSON (64 KiB, no query, no-store) under
`/projects/{pid}/blocks/{bid}/performance/line/` with the current author window,
editor, lease and X-Project-Rev. Use fresh canonical non-nil UUID request IDs.

- `retain`: send `{request_id,review_id,sample_id,storage:"project",consent:true,
  reading,transcript,units,pronunciation_confirmed:true}` for the current reviewed
  session capture. Echo context.selected, the exact text and **all** ordered units,
  not a display group or a subset. No path, audition result or audio input.
  Saves only the consented microphone interval (rebased to frame zero), confirmed
  transcript and reading binding. Returns `{sample_id,rev,storage:"project",revision,
  reopen_required:true}` with a new sample ID and project revision. The old
  review and rehearsal can no longer be used. No take or voice is created.
  Replay the identical body and original revision in the same lease to recover
  the reply. Changed WAV bytes (including the container), voice, dictionary
  or missing receipt conflict (409).
- `reopen`: at the new revision (also after restart with a fresh lease), send
  `{request_id,sample_id,rev,reading,language,asr?,pronunciation_confirmed:true}`
  for the bound project sample. Checks the stored PCM and runs fresh recognition
  against the approved reading and transcript. Returns the analyze review shape
  with new review_id and units, canEditTranscript false. No old approval transfers.
  The review is bound to the exact WAV bytes read during this analysis.
- `preview`: only a reopened review can propose a separate candidate. Send
  `{review_id,candidate,confirmed}` with current expected_revision, fresh candidate
  request_id, performance route `tts_line`, variant `line`, budget 1 and the
  language, reading and applicable protection confirmations. An exact retry
  requires the same live plan and verified inputs. Preview does not render:
  `candidate:null,reason_code:"missing_contract"` until the candidate executor
  supports project lines. Session rehearsal uses only the private routes above.

# Private audition history

Use the existing author-only POST methods under `/projects/{pid}/performance/audition/`
with the current revision, window, editor and lease headers. No query parameters,
agent access or cached replies. Single candidates only; blind pairs still use side IDs.

- `audio`: instead of a live request ID, send `{block_id,role_id,take,cut:[from,to]}`
  for a recorded performance. Native frame interval, end exclusive. Returns
  `audio/wav` even if a source is detached. This never opens an intent or confirms a take.
- For a local candidate, first obtain a ready `plan` at the current revision with
  new request and plan IDs, the recorded seed and matching controls. Instead of
  `request`, send `recheck` with `{request_id,take,accepted_losses}` (exact ordered
  losses from the preview). This consumes the preview without rendering. Only
  matching inputs, scene context, recording and verified observations yield
  `{confirmation}`. Use `accept` with `{request_id,confirmation}` at that same revision.
  A failed verification or `cancel` requires a new preview. Imported history
  does not transfer the original project identity, lease or confirmation.

# Private performance batches

Use only when the native author GET `/projects/{pid}/performance` reports
`batchEnabled:true` (absent means false). POST JSON, at most 64 KiB, under
`/projects/{pid}/performance/batch/`, with the same window, editor and lease
headers as audition. No query parameters or agent access. Every body includes
a fresh canonical non-nil UUID `request_id` and `expected_revision` equal to
`X-Project-Rev`. To recover a lost preview or start response, repeat its exact
body and original revision within the same lease. Changing the payload with the
same UUID conflicts. Replies are private and not cached.

- `preview`: add `chapter`, 1–32 unique explicit `selected_ids`, optional visible
  `resume` (inclusive). Returns `{batch_plan_id,revision,rows}` in chapter order.
  Each row has `id,role,binding,status` plus `reason` for blocked, `take,qc` for
  current, or ordered `losses` and candidate `cost` for ready. The planner's
  internal limit of 256 does not enlarge the transport limit.
- `start`: add `batch_plan_id` and nonempty unique `accepted:[{block,losses}]`
  matching ready rows exactly, including loss order. Returns `{batch_id}`.
  One checked style candidate per accepted row, in chapter order. No pair,
  line, activation or automatic retry. The plan is spent even on interruption.
- `status` and `cancel`: add `batch_id`. Supply the initial revision or one
  published by this batch. Returns `{running,cancel_requested,outcome:{reason,revision,next}}`.
  Reason is null while running, then completed, cancelled or a failure code.
  Next is the first unpublished accepted block ID or null. Cancellation requests
  a stop; poll until terminal. A publication that won the commit race remains.
  Only a verified child publication advances the revision, exactly by one.
  External edits conflict (409); expired or replaced leases lose access (403).
  Review again before resuming.

# Private performance measurements

`POST /projects/{pid}/blocks/{bid}/performance/style` is local author only (M1, project access,
current window/editor/nonce and exact project revision as for capture). No tool or query parameters.
JSON: `request_id` (new UUID), optional `role_id`, `source` (either `{sample_id,rev,storage}` for
a consented style capture or `{take}` for an explicitly approved take number), `from`, `to`
(half-open native frames, exact confirmed cut for captures), `include_pitch`, `save_parameters`.
Session and take requests are read-only. Temporary captures are consumed once, including on
analysis failure. Explicit save appends an immutable style revision and, for parameters-only
capture, detached sample metadata without audio. Project recordings remain intact.
The no-store response contains `version`, `tone`, `include_pitch`, `pitch_missing`, `features`
and `unavailable`. Missing measurements have reason codes, not zeroes. No raw pitch or media.

# Speech export

### Verified playback

Use the existing `/projects/{pid}/exports/{file}` URL with the URL-encoded export ID
from `GET /renders` (including for nested files), not a filesystem path. The list
does not fingerprint audio. Ordinary downloads, recipes and the MCP tool are unchanged.

1. For the selected audio only, send `HEAD ?render_probe=1` with caching disabled.
   On 200 read `X-Speech-Render-Revision` (opaque 64 hexadecimal characters, bound
   to project, export ID and all bytes). Compare it with the saved value before
   resuming. This is neither a project revision nor an access token.
2. Set the media URL to the same path with `?render_rev=<URL-encoded revision>`.
   GET supports 200, a single byte range (206), or 416 with `Content-Range: bytes */size`.
   HEAD on this URL rechecks the version without a response body. Both variants
   send `Cache-Control: no-store`; the studio origin can read the revision header.
3. On playback failure recheck with that conditional HEAD. 409 means changed
   (`render_changed` on GET), 404 missing, 423 unfinished import (`import_pending`),
   503 verification unavailable, 403 access denied. Never switch to an unchecked URL.
   Empty, duplicate, combined or malformed parameters, paths, non-audio probes and
   GET with `render_probe` return 400. If an already streaming file changes,
   the stream can terminate early; no unverified block is sent.

`POST /projects/{pid}/export` returns a job ID. By default it exports the entire project. Pass `chapter` for a chapter, `ids` for a set of block IDs, or both for their intersection. Blocks follow project order. Hidden and non-speaking blocks are skipped. Additional timeline tracks are included only in whole-project exports.

With `per_block: true`, the job encodes each take as its own file. An optional `folder` names an existing absolute destination directory, typically obtained via `POST /pick-folder`. Each run creates a new subfolder there and publishes finished files individually. The terminal result gives that subfolder and its relative `files` and `recipe`. When `folder` is omitted, the existing project export directory and result paths still apply.

Both filename templates (`export_name` and `clip_name`) accept a width from 1 to 20 after `n`. For the first file, `{n3}` gives `001` and `{n5}` gives `00001`. The width is a minimum. Plain `{n}` uses two digits for joined exports and three for separate clips.

`GET /jobs/{job_id}/events` streams progress and the terminal result. Separate-file progress includes the output `folder` and a `saved` count. `POST /jobs/{job_id}/cancel` requests cancellation. Files that have already been saved remain in the output directory.

# VoxCPM2 local training

Window only, under `/voices/voxcpm`: POST `/comparisons` accepts
`{request_id,adapter_id,text,seed,dataset_id,revision,ref_clip_id?,device_id,profile_id}`
or only `{request_id,repeat_of}`. An identical request returns the existing comparison;
reusing the key with different inputs returns 409. Repeats require unchanged verified
inputs and consent, and create a new comparison. Requires can_compare, not can_render.
GET `/comparisons` returns `{comparisons:[...]}`; POST and GET `/comparisons/{id}`
return `{comparison_id,job_id,status,adapter_id,seed,dataset_id,revision,ref_clip_id?,
device_id,profile_id,available_sides,measurements,reason?,diagnostic?,base_pcm_equal?}`.
Measurements in side order include frames, duration_ms, pcm_sha256 and wav_sha256.
Sides a, b, a2 are independent base, adapted and base processes; identical adapted
PCM yields adapter_effect_unconfirmed, and base equality is observational only.
GET `/comparisons/{id}/audio/{side}` serves published WAV with Range via window
apiFetch and Blob. Monitor /jobs/{job_id}/events and POST /jobs/{job_id}/cancel.
Interrupted comparisons retain published sides and never resume automatically.

All routes below use the prefix `/voices/voxcpm` and require the local author window
(`apiFetch`, one valid `x-speech-window`, no `x-speech-agent`). POST requires a local
Origin; a same-origin GET may omit it. Responses are private, not MCP tools.
Use a fresh `request_id` per operation and keep it when retrying. A changed payload
with the same ID returns 409. Errors use `{error,detail}`; revision conflicts
include `current_revision`. Unknown IDs return 404.

- GET `/status` → `{profiles,devices,datasets}`. Check the profile's `ready`, `reason`,
  `component_ids`, `device_ids` and `can_train`, and device `available` before starting.
  Dataset summaries contain `dataset_id,revision,train_count,holdout_count`.
  No installation is triggered. Without a trusted runner release and producer,
  new training is unavailable (503); the model alone does not qualify.
- POST `/datasets` accepts multipart up to 128 MiB: one JSON `manifest`
  (`{request_id,consent:true,clips}`, at most 1 MiB), plus one WAV part
  (`audio/wav`, `audio/x-wav` or `audio/wave`) named after each clip, up to 1024.
  Order follows the manifest, not the parts. Clips have `clip_id,text,split,enabled`
  and optional `ref_clip_id`. Use unique ASCII letters, digits, hyphen or underscore
  for IDs; split is explicitly `train` or `holdout`, with at least one enabled train clip.
- GET `/datasets/{id}` accepts optional `?revision=N`. POST there accepts JSON
  `{request_id,expected_revision,consent,clips}` with unchanged IDs and audio.
  Revoking consent prevents further starts including older revisions. Both and
  the upload return the summary plus consent and clips with `sample_rate,frames,patches,warnings`.
- GET `/datasets/{id}/clips/{clip_id}?revision=N` returns the original WAV
  with Range support (206/416). Fetch as a Blob rather than using the URL as a media source.
- POST `/runs` takes JSON `{request_id,dataset_id,revision,profile_id,device_id,epochs,rank,alpha,lr,seed,max_patches,activation_checkpointing,warm_start_adapter_id?}`.
  GET `/runs` returns `{runs:[...]}`. GET `/runs/{id}`, creation and POST
  `/runs/{id}/cancel` (JSON `{request_id,attempt}`, wrong attempt → 409) return
  `{run_id,job_id,attempt,status,dataset_id,revision,profile_id,device_id,recipe,metrics,adapter_ids,can_warm_start,can_resume,reason?}`.
  Metrics include only observed values; rows and epochs start at one, elapsed time
  is in ms and sampled memory peaks in bytes. Follow `GET /jobs/{job_id}/events`
  and reread the run on reconnect. Orphaned attempts become interrupted, never restarted.
- GET `/adapters` returns `{adapters:[...]}` with version IDs, run, epoch,
  kind (epoch/best/last), profile, rank, alpha, capabilities and reason. Without
  a trusted library the list is unavailable (`reason: profile_unavailable`).
  Warm start uses verified weights in a new attempt; resume, comparison,
  scaling and rendering are not offered by these routes.

# Exact voice copies

`POST /voices/exact-copies` takes JSON `{"names":["A","B"],"expected_audio":["…","…"]}`.
Use a nonempty ordered list of unique literal local library names, not display labels or paths.
The window supplies the optional parallel array of full `audio_revision` values from /voices.
Bad input or unequal array lengths return 400; stale revisions or changed snapshots (including
variant parents) return 409 `voice_source_changed`. MCP `voices_exact_copies` forwards only names.

200 example: `{"groups":[{"names":["A","B"],"different":["consent"]}],"checked":2,"skipped":[]}`.
Groups of two or more and their members follow selection order. Comparison covers current
recordings only: native sample format, rate, ordered channels and all decoded frames.
Flags: transcript, source (including revision), consent, license, variant (parent or label).
Checked includes singletons; every other input occurs once in skipped as {name,reason}:
unavailable (including hidden), unsupported, invalid_audio or read_failed.
No audio, transcripts, paths or fingerprints returned. Read only: neither identity evidence
nor permission to merge, delete or transfer rights.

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

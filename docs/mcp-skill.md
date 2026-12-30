---
name: speech-studio
description: Drive Speech Studio on this computer through its MCP server - voice texts, scripts, podcasts and books (Higgs Audio, Drama 3, Supertonic, Qwen3-TTS, OpenRouter, Gemini, fal, Runware) with stress marks, normalisation and a pronunciation dictionary, recognise recordings with speakers and word times (Parakeet, Nemotron 3.5, Whisper, OpenRouter), edit them by text, check voicing against a text, manage the voice library and models, and work the studio's window while the user watches. Use whenever the user asks for anything the studio does.
---

# Speech Studio through MCP

Speech Studio serves MCP at `http://127.0.0.1:8797/mcp` while it is open (Streamable HTTP, stateless JSON-RPC). Every
tool runs through the studio, but not every window action is a tool. Check `tools/list`
and `resources/list` for this profile. Windows x64 is the standard desktop build;
macOS on Apple silicon and Linux x86-64 are experimental. Check the actual routes
with `studio_capabilities` before selecting a model. Never infer consent from tool access.

## Connect

```bash
claude mcp add --transport http speech-studio http://127.0.0.1:8797/mcp
```

Other clients: `{ "mcpServers": { "speech-studio": { "type": "streamable-http", "url": "http://127.0.0.1:8797/mcp" } } }`.
Only agents on this computer and the studio's own window may connect. Settings, **Agent (MCP)** shows whether an agent is
connected and the address to paste.

## Ground rules

- **Start with `studio_status`**: what runs now, what finished last, whether the required models are there.
  `studio_system` (the graphics card, its memory and load, RAM), `studio_capabilities`, `studio_paths` (where the data,
  projects and models are), `studio_health` (the service's version and folder), `agent_status` (this connection as
  the settings show it).
- **Long work is a job**: `studio_wait` with its `job_id` (or `until: download | idle`) instead of polling; it returns
  within a minute with how far the work got - call it again. `jobs_list` (`pid` narrows it), `job_get`, `job_cancel`,
  `job_events` (every stage and percent of a job in order, for some seconds).
- **Several calls at once**: `studio_batch` runs a list of tools in order in one call and answers each one's result.
- **Local help**: check `resources/list` for the current profile. In full, read `studio://guide/index-en`
  or call `studio_guide` with `{"topic":"index-en"}`. Use the same suffix (en, ru, es, fr, pt, zh, tr)
  for the action index and the author’s transfer instructions (e.g. `studio://guide/voice-transfer-en`).
  Only `studio://guide/russian-voiceover-faq` is RU-only (fallback: RU). Other topics: `tags`,
  `higgs`, `stress`, `ipa`, `troubleshooting`, `podcast`, `audiobook`. Prompts `write_podcast`
  and `make_audiobook` include their guides. On a read error check the listed URI and retry explicitly;
  do not fetch a web copy or submit a transfer.
- **Files come back as paths**: a tool that answers sound (`voice_sample`, `project_take_file`, `project_export_file`,
  `listen_audio`, `openai_api_speech`...) writes it into the studio's `agent-files` folder and answers its path, type
  and size; the folder keeps a file for a day, so copy what you keep longer. A picture (`voice_photo_get`) comes as an
  image.
- **Models**: `models_status` lists every component with its size and state, `models_download` fetches by id in the
  background (resumable, every file checked against its pinned SHA-256), `models_cancel_download` pauses,
  `models_import` takes files already on disk. `models_select` accepts a component `id` or a route
  and release. For device selection use the following HTTP contract only when the tool exposes
  these arguments; never substitute a backend setting, card index, hardware UUID or file list.
  1. Read `engine_capabilities.routes` from `studio_capabilities` (GET `/engine/capabilities`
     or `/setup/status`). Inspect `targets[].state` and `targets[].reason`, or `targetReason`
     and `packageReason` if choices are absent. Auto is a policy, not the physical device.
  2. POST `/engine/select` with `{"mode":"plan","route_id":"…","release_id":"…","targetId":"…"}`,
     using one route, its package release and a target from that route. This records the request,
     not a running device. Review `plannedTargetId`, `closure`, `dependencies`, `missingRoles`,
     `localBytes`, `downloadBytes`, `requiredBytes`, `availableBytes` (null means unknown),
     `busy`, `restartRequired`, `selectedGeneration` and `previousGeneration`. Without a
     `planId`, stop and check `reason`; installation and package selection are separate.
  3. After approval POST to the same route without `mode`, with exactly `route_id`, `release_id`,
     `targetId`, `planId` and `revision` from that plan. On 409 check `code` and review afresh.
     After confirmation or a lost reply, read capabilities again. Compare `requestedTargetId`,
     `plannedTargetId`, `confirmedTargetId`, `runningTargetId`, `pendingTargetId`,
     `previousTargetId` and `restartRequired`. Selection alone does not mean running.
  Package installation, pause, cancellation, retry and rollback require the local window. Wait for
  the confirmed queue id and attempt to complete, refresh capabilities, then select explicitly.
  If packages are absent, keep the current selection. `models_remove` frees disk space,
  `engine_presets_get` / `engine_preset_apply` set everything for this computer's card or for the cloud at once.
  `models_folder_open` shows the models folder to the user, `models_import_pick` lets them choose a folder to import.
- **Settings**: `settings_get`, `settings_set` (one key to a value), `studio_language_set` (the language of the
  studio's messages). Proxy: `proxy_settings_get`, `proxy_settings_set`, `proxy_test`.
- **Keys never come back**: `openrouter_status`, `google_status`, `local_server_key_status`, `cloud_keys` and
  `openai_api_status` say only whether a key is set and where it comes from. OpenRouter: `openrouter_set_key`,
  `openrouter_delete_key`, `openrouter_verify`, `openrouter_models` (llm, vision, tts, asr), `openrouter_voices`,
  `openrouter_catalog`, `openrouter_catalog_refresh`. Google Gemini: `google_set_key`, `google_delete_key`,
  `google_models`. A local OpenAI-compatible server: `local_server_models`, `local_server_key_set`,
  `local_server_key_delete`. fal and Runware: `cloud_catalog`, `cloud_catalog_refresh`, `cloud_model_form` (the settings
  a model takes), `cloud_estimate` (its price before a run, nothing paid), `cloud_set_key`, `cloud_delete_key`,
  `cloud_spend` (what was paid, the daily limit).
- **Exact copies**: `voices_exact_copies` takes only `{"names":["A","B"]}` (one or more unique
  exact local names, never paths). It compares all current PCM frames, format, rate and ordered
  channels. Returns selection-ordered groups of at least two {names,different} with flags
  transcript, source, consent, license or variant (parent/label), checked including singletons,
  and skipped {name,reason}: unavailable, unsupported, invalid_audio or read_failed.
  Invalid selection: 400; changed snapshot: 409 voice_source_changed. Only REST accepts
  expected_audio revisions. No audio, text, paths or fingerprints returned; no speaker
  identification, rights transfer, merge or deletion.
- **Voices**: `voices_list` (`brief` for names, kind, language and gender only), `voices_catalog` (the cloud voice
  library), `voice_download`, `voices_download_pack` (the starter pack), `voice_import`, `voices_import_zip`,
  `voices_export`, `voice_rename`, `voice_delete`, `voice_card_set`, `voice_photo_set`. Use `voice_asr_options` for
  installed recognisers compatible with the saved language (no detection; no choices until the language is known).
  `voice_transcribe` saves reference text and timings: pass an installed `asr` id or `auto` (default; local detection
  if needed). Wait for the job_id with `studio_wait`; the result names the actual asr id, label and language.
  `voice_transcript_set`; a voice from the user's microphone is recorded by the person in the voice library (no tool
  turns the microphone on): `voice_record_devices`, `voice_record_level` while it records, `voice_record_stop` keeps
  it. Cleaning a reference: `voice_clean` (voice from music, Roformer),
  `voice_denoise` (noise, DPDFNet, `db` limits how far), `voice_level` (its loudness; a quiet one, under -26 LUFS, is
  brought to -20 so its clones are not quiet), `voice_restore`. `voice_ref_candidates` uses only saved timings
  (current by default). `voice_ref_select` starts a separate analysis job without changing the voice: choose source
  current, original or auto; omit asr to reuse timings when available, or request auto or an installed id.
  Use `studio_wait` with job_id. Only recognition gives an asr receipt. For both searches, `audio_revision`
  identifies the source audio and `target_revision` identifies the current voice, even when the source is the
  original. If the target differs from the voice you reviewed, refresh it and repeat the search before applying.
  MCP and assistant jobs are previews:
  follow the handoff in the submission response. For saved timings, use `voice_ref_candidates` for the actual
  source and review its list. Pass that list's exact start/end, source and revision as expected_revision to
  `voice_ref_apply`, without job_id or index; optional keep_as creates a variant. For a recognised preview,
  give the user the voice name, actual source, model and proposed times. In the voice editor, select that source
  and recogniser, start **Recognize and find clips**, review the new result and apply in that same window.
  Only the originating window can submit its own job_id and original zero-based index; a shared assistant cannot
  apply preview IDs. Do not substitute manual trimming. On a changed source (409), stop and review fresh candidates;
  do not retry. A separately requested manual trim takes only name and start/end in seconds.
  To convert recorded audio instead of reading text, use `voice_transfer` with mode
  "conversion", source and target (distinct authorized local library names), source_revision
  and target_revision (their current revision values), method (verified base vc route_id)
  and generation from that route. Optional span is {start,end} in native source frames,
  end exclusive. Duration and source sample rate are preserved. No text, paths,
  private window references or uploads. With missing_contract or unavailable, stop;
  never substitute a reading. Use the bound preview flow below with the conversion
  result recipe's reference_id and generation.
  For an authorized local library voice, `voice_transfer` takes source (exact name), lang and
  text (up to 240 characters). Keep its private preview_key for this job only. Never share it.
  Use `job_get`, `studio_wait` or `job_cancel` with its
  job_id, not a reference or preview ID. `studio_wait` with `until: "voice_transfer"` waits
  for that kind of work. Completion does not add a voice to the library.
  Pass the successful result's id and the same preview_key to `voice_transfer_sample`.
  Only after the person listens, chooses the exact preview and requests a fresh name,
  call `voice_transfer_keep` once. For an unbound reading only, send id, preview_key and
  name to save directly. For a bound trial, include reference_id and generation and
  `{"action":"prepare","request_author":true}` to request desktop review, not to save.
  Never auto-select, auto-save or retry a cancelled, expired, missing or foreign preview.
  For a changed source, stop and request a fresh review.
  - `voice_transfer_reference`: ask the author to review a cut, for example
    `{"action":"prepare","request_author":true,"name":"Reader","source":"current","span":{"start":0,"end":16000},"lang":"en"}`.
    Source is current or original; span uses native mono frames, end exclusive. Optional
    draft is supplied text, not a request to read the transcript. No reference audio access.
  - `voice_transfer_suggest`: ask for a suggestion, for example
    `{"action":"prepare","request_author":true,"input":{"provider":"local","text":"Hello","operation":"punctuate"}}`.
    Provider is local, server or openrouter. Translation operation example:
    `{"translate":{"lang":"ru","duration_s":2.5}}`. Only the author can confirm the
    recipient and sending in the native editor. Never supply a URL, token or credentials.
  - For all three requests, keep the returned request_id and preview_key private.
    Pending is not approval. Within five minutes call the same tool with exactly
    action (status or cancel), request_id and preview_key. Wait on pending or running;
    use only an explicitly returned result on done. Stop on rejected, cancelled, failed,
    expiry or no desktop reviewer. Never confirm or reject for the author, including
    through UI automation. Neither a profile nor `studio_batch` grants consent.
  - For an approved local trial call `voice_transfer` with mode timbre or ref_text,
    the reference request's preview_key, reference_id, generation, source (library name),
    engine, lang and text. Optional seed is a nonnegative integer and automatic_stress
    a boolean. Follow the job and sample as above, keeping the same private key.
  A voice from a description: `voice_design` (description best in English or Chinese, a sample text,
  1-6 candidates; a job), `voice_design_sample` (a candidate as a file), then `voice_design_keep` (one candidate into the
  library). `voice_sample` gives a voice's reference as a file (`original` - before cleaning), `voice_photo_get` its photo.
  A character's variants (angry, whispering): another library voice whose card has `variant_of` (the main voice) and
  `variant` (its name), set with `voice_card_set`; a block speaks a variant when its `voice` is that variant's name.
  Drama 3 clones only a reference with its text; the others take the text as a help. `engines_list` says it per
  engine (`ref_text_required`, `ref_max_secs`).
- **By link**: `url_probe` (title, length, qualities, the site's subtitles; `url_probe_cookies_text` with a cookies.txt
  given as text), `project_create_from_url` (downloads into a new Listening recording in the background),
  `url_fetches_list`, `url_fetch_get`, `url_fetch_cancel`, `url_fetch_resume`, `url_fetch_delete`, `url_tool_status`,
  `url_tool_update`.
- **Dialogs for the user**: `folder_pick` (a folder they choose), `project_export_save_as` (where to save an export),
  `models_import_pick`; `project_export_reveal`, `diagnostics_report_reveal`, `diagnostics_logs_reveal` and
  `models_folder_open` show a file or folder in Explorer.
- **The window**: `ui_screenshot`, `ui_read_page`, `ui_click`, `ui_type`, `ui_select`, `ui_press_key`, `ui_scroll`,
  `ui_navigate`, `ui_open_settings`, `ui_open_help`, `ui_notify`, `ui_console` work in the studio's window in front of
  the user; a key or password field reads only as filled or empty. `editor_open` opens a project in the window,
  `editor_state` says what is open (its blocks or lines, what is selected and playing), `editor_select` shows the user a
  block or a line. With several windows open: `windows_watch` (the windows and what the studio tells them),
  `window_focus` (which one the ui_* tools work in), `window_command_drop` (give up a command no window answered).
- **Pronunciation** (full or individually enabled tools): keep a private random UUIDv4
  in `x-speech-client` across calls. Use the saved `pid`, `bid` and `revision`
  (project_get's _studio_rev); offsets are zero-based Unicode scalar positions, end exclusive.
  With project read access, `block_stress_words` lists bounded plain-text candidates for
  the active positive `take`. The author opens the request inbox in the editor.
  `block_stress_agent_preview` takes that snapshot and take plus one exact selection:
  {start,end,literal,vowel} (zero-based vowel index) or {start,end,literal,pinyin}
  for one Han character (lowercase pinyin with a tone digit 1–5). Alternatively pass
  only request_id to inspect progress.
  `block_ipa_suggest_request` takes the snapshot and {start,end,source} as selection,
  without take. Keep request_id private. Show only display_code to the author, who
  decides manually in the editor and controls any local sources. Never approve for them.
  Once allowed, use only request_id with `block_stress_agent_render` for one temporary
  trial or `block_ipa_suggest_generate` for suggestions (options use phonetic and vowel).
  After timeout use `block_stress_agent_status` or `block_ipa_suggest_status` with the
  same id; never repeat generation. Without an id ask the author to check the inbox.
  No audio, adoption, notes or dictionary edits. `drama_ipa_preview` takes the saved
  snapshot of a fixed example and its mode (plain, ipa or compat); wire is exact input,
  forecast is predicted effective text, not evidence of delivery or quality.
  For dictionary replacements always send the exact rev from the first page (global:
  64 lowercase hex digits; project: integer). On conflict reread all pages before editing.
- **Performance review** (full profile or individually enabled tools): `project_performance_status`
  checks the focused editor (optional pid) and reports its saved revision. Use pid and expected_revision
  from the same `project_get` snapshot (_studio_rev) for `project_performance_capabilities` (optional bid),
  `project_performance_preview` (target), then `project_performance_request` (same target and a fresh
  lowercase UUID v4 request_id; reuse only for an identical retry). Skip null modes and check the reason.
  Preview validates only. Example target: `{"mode":"style","bid":"b1"}`. Follow the mode-specific schema;
  batch uses chapter and 1–32 distinct selected_ids. Never send recordings, transcripts or author credentials.
  Keep a private random UUID v4 in the X-Speech-Client HTTP header across submission and follow-up calls,
  including `studio_batch` in full. Use pid and returned proposal_id for `project_performance_request_status`
  or `project_performance_request_cancel`. Only your own submitted or delivered proposal can be withdrawn.
  Switching windows or changing revision can expire it. Leave opening or rejection to the person.
  Opening does not record, download, run a model, render or approve anything.
- **Speech edit review**: `editor_propose_edits` only opens a plan for manual review. Read fresh `editor_state`,
  check the open Speech pid and use its `editor_token` and `base_rev`. Read the full `project_get` for that pid;
  require matching `_studio_rev`. Stop if coordinates are missing, revisions differ or text is truncated.
  While Speech has no ready snapshot, `open.editor_token` and `open.base_rev` are null with
  `open.reason` set to `edit_proposal_unavailable`. Wait for the editor to be ready and read again.
  A `stale_edit_proposal` means the available coordinates no longer match; discard that plan.
  Send only a unique opaque `plan_id`, `editor_token`, `base_rev` and nonempty `edits`. Each edit names
  `chapter_id`, `block_id`, zero-based Unicode scalar offsets `start`, `end` (exclusive), exact `before` and
  replacement `after` (empty deletes). Use non-overlapping ranges in the original block.
  `pending` means displayed, not saved. Wait for the person's decision; never click or press keys to approve.
  Verify by reading the project again, not by replaying the plan or repeating a write.
- **The player**, for the user to hear in the window: `player_play` (a block's take, or with `on` everything from that
  block on, voicing what is missing; a Listening line or a moment; `voice` a library voice's sample; with none of
  them it goes on after a pause; `take` plays another take of the block and, while the block plays, switches to it from
  the same moment, an A/B of two takes), `player_pause`, `player_seek`, `player_set` (volume, speed and, in a Listening recording, `loop`: the phrase under the playhead round and round), `player_state`.
  `ui_press_key` Ctrl+K opens the command palette: every action of the window by name.
- **The journal**: every change you make to projects, recordings, voices, models, keys and settings is written into the
  window's activity log with the name of what it changed, and stays there after a restart. `journal_get` reads it,
  `journal_note` writes a line for the user, `journal_delete` removes one, `journal_clear` empties it.
- **Diagnostics**: `diagnostics_get` (version, system, card, components, the engines' DLLs, the latest log lines),
  `diagnostics_report` (a ZIP for a bug report, keys masked).
- **The Assistant panel**: `assistant_models` (the models it can work with), `assistant_chat` (talk to it as the user
  does; it pays from the user's OpenRouter key).
- **Being the assistant**: when the user chose «Agent (MCP)» as the assistant (Settings, Agent), what they write in the
  Assistant panel waits for you: `assistant_requests_wait`, do what the request asks with the tools (the panel shows each
  call), then `assistant_request_answer` with your answer in words, in the language the request names.
- **Being the studio's model**: when the user chose «Agent (MCP)» as the script assistant's model (Settings, Models,
  instead of Gemma, a local server or OpenRouter), the studio's own model work - the podcast script, the characters of a
  book, punctuation, enrichment - comes to you through the same `assistant_requests_wait` as kind `studio_model`, with
  the `instructions` and the `request` its model would get and the `answer_schema` its answer must match. Write it
  yourself as that model would and answer with `assistant_request_answer`: the JSON object of the schema (or plain text
  without one); the job goes on with it. The job waits for you up to 9.5 minutes; keep calling while one runs.


## Speech: voicing

- **One call**: `speak_text` (text, voice, engine, lang, format, direction) gives an audio file; the same arguments
  again answer with the same file at once. Longer work answers `done: false` with its job: `studio_wait`, then call
  again.
- **Speak aloud as you write** (a voice for an agent, heard from the studio): `say_start` (voice, engine - default
  qwen3-tts, first sound in about 0.1 s - lang, direction) opens a session; send your answer with `say_text` while you
  write it, a few words at a time, without waiting for the end: each finished phrase is voiced at once and plays from
  the studio's window, the next one ready before the last stops; `end: true` with the last piece says the rest.
  `say_stop` falls silent at once (the person speaks over you), `say_state` shows each phrase and how soon it was
  heard. It needs the studio's window open; a session is a Speech project, kept with its takes.
  In `say_start` (POST /speech/say), omit `reading` or use `reading: "literal"` for ordinary speech.
  For a Markdown reply use `reading: "markdown"` and pass the original pieces to `say_text`, including spaces
  and newlines. Complete blocks (blank line or end) give headings, paragraphs, list items and link labels;
  link and image destinations, web URLs, tables and code blocks are not read. Pausing does not finish a block.
  After an interruption close that input with `end: true` and start a new session for the next answer.
- **Talk with a person by voice** (the studio as an agent's walkie-talkie): only the person turns the microphone on,
  with Live's button in the window - no tool and no `ui_*` click or key does, and the window shows while it is on
  (`mic_state`, with the recogniser that hears now). With no window of the studio open for a few seconds it turns off by itself. `voice_listen_start` joins
  the conversation the person started (mic_off: ask them to press Live; its `engine` changes the recogniser of the
  running conversation at once). For native Live send only `profile: "amphionlive_9b_fp8"` or `profile: "haru_4b_q8_0"`.
  Never mix it with engine, generation or live_profile. An agent can only join a session started
  by the native player on an existing recording (mic_off without input, player_required without
  a player). Check session_id, epoch, starting (awaiting the first output), live,
  input_rate (16000), output_rate (48000), muted and reason_code. Missing releases require setup.
  Only that player can stream GET /speech/live?profile=<selected-profile>&session_id=...&epoch=...
  (seq, time_ms, reply_id; reply_start, text, pcm, yield, reply_end, error, session_end).
  `voice_listen_playback` maps to POST /speech/listen/playback with string session_id and reply_id,
  integer epoch and cumulative played_frames (rendered mono samples since this reply_id began,
  never queued samples; 48 kHz AmphionLive, 24 kHz Haru). Haru uses mono PCM16 at 24 kHz both ways;
  the 3200-sample model step is not a latency guarantee. On a Haru yield with receipt_required,
  discard unplayed audio immediately and confirm the final count with interrupted:true, even if unchanged.
  Reset the count at each new reply_id. These are output segments, not turns or microphone transcripts.
  Haru uses no reference voice, native yield or tools.
  Equal counts are idempotent; decreasing, excessive and stale counts fail. Agent calls cannot
  acknowledge playback or unmute. Supply session_id and epoch in the mute body or DELETE query
  to mute or stop native Live. Playback confirms the window queue; a backend failure is an SSE error.
  Alternatively send `live_profile` (also POST /speech/listen):
  `input` is `default` or `half_duplex` (additional echo suppression, never disables the owner gate);
  `asr` is a streaming audio.cpp GigaAM route_id instead of engine, not an offline model or a display name;
  `turn` is `default`, `timer` or the audio.cpp Smart Turn route_id. Omitted stages remain unchanged on join.
  Read `live_profile` in the response, recording state and `voice_metrics` for actual handlers, language,
  generation and failure reason. Pass its `generation` at top level for a join-only update. Only answer
  confirmed non-echo lines, never drafts or partials; retain the heard cursor across changes.
  `voice_listen` with `after` set to the last `heard` waits for the next phrase. To also wake at short pauses,
  add `draft_after: 0`, then keep the highest `draft.n` seen independently of `heard`. A draft can be null,
  unchanged or included with a final phrase. Read the final lines even when the draft changes.
  Answer with `say_start` / `say_text` as you write; listen again. A line with `echo: true` is
  the studio's own voice heard back through the microphone: do not answer it. The setting `live_echo_guard` keeps the
  studio from hearing itself: `duplex` (the default) does not hear the microphone while the studio's sound is louder
  than it, `gate` adds the owner's voice gate, `text` only marks echo.
  When the person speaks over the studio (two words or more, not a backchannel or a cough), `voice_floor` tells it as
  an event. By the setting `live_interrupt` (`agent` by default) the studio goes on about 18 dB quieter and you
  decide: `say_stop` gives them the floor, `say_continue` goes on; with no word from you within `live_interrupt_ms`
  (1200 ms) it stops by itself and the event says `auto`. `always` stops it at once, `never` never does.
  How the person speaks, counted by the studio from the recogniser's word timings: `voice_metrics` (from, to: line
  numbers of `voice_listen`) gives words a minute, the pauses of 500 ms and 1000 ms, filler words with where they
  were (a lower bound: recognition drops 'эээ' and 'um'), how soon they answered the studio and their speech and
  silence; `voice_lines` gives their lines with each word's time, to quote them. Quote these numbers, never count
  yourself. To compare two attempts or two engines, `live_bench` measures and keeps each run as a JSON file in the
  studio's `bench` folder (the answer has its path): `latency` — the median and 95th percentile of the waits of the
  last conversation steps; `floor` — phrases marked as an interruption or not against the rule that raises one;
  `asr` — the word error rate on `bench/asr.json` (recordings with their texts); `duplex` — the paired
  native session below. Roles make Live a trainer for
  any conversation: `live_role_list` gives the ready ideas of who you play (interviewer, investor, client, skeptic,
  boss, difficult colleague, audience, language partner, debate opponent, and the person's own — each a file in the
  studio's `roles` folder: name, goal, persona, `opens`, turns, difficulty, checks, notes), `live_role_set` takes one
  (`id`), changes it for this conversation (`role` fields over it) or takes a role of your own with no file (`role`
  alone; `save` keeps it as a file, `remove` bins one) — make new ones up with the person by talking: a hard
  conversation, a diction or language drill, an improvisation, a scene of a play. A role is a suggestion, never a
  frame; the person may pick one in Live's window, and `studio_status` shows it as `live_role`. It works best when you
  open with `opens`, ask one thing per turn in at most two sentences and stop after about `turns` turns. When the
  conversation is over, `live_role_review` (your `quotes`, `fixes`, `goal`) gives the person's numbers under the role
  and how they moved since their last review of it; tell them. You may turn the microphone down, never up: `voice_listen_mute` mutes it,
  `voice_listen_stop` ends the conversation. A phrase the person types in Live (`voice_listen_type` puts one in) comes
  from `voice_listen` like a spoken one. `say_silence` stops everything said aloud, in every session. The person's
  microphone test in Live: `voice_record_level` while it runs, `mic_test_stop`, `mic_test_audio` for what it heard.
  To compare engines with the person, `studio_timings` tells how long each step took: each phrase recognised (the
  recogniser, recognise_ms, after_speech_ms), each phrase said aloud (heard_ms from its text to its first sound,
  first_ms, synth_ms) and each engine loaded; `say_state` with `last` gives a session's latest phrases.
  The voice the person chose in Live (`say_voice`, set with `say_voice_set`) is what `say_start` speaks with when you
  give no engine or voice: leave them out unless the person asks for another.
- **Voice gate** (Live starts a conversation only on the owner's own voice, and, when set, a wake word; off by default): `voice_gate` reads the settings and whether the owner has enrolled a voice; `voice_gate_set` turns it on and sets the threshold, the wake word (or none) and autostart; `voice_gate_enroll` learns the owner's voice from the last microphone test recording (run the mic test first); `voice_gate_forget` drops it; `voice_gate_test` turns the live voice check on or off, `voice_gate_score` reads its live match against the enrolled voice, and `voice_gate_wake_score` reads how strongly the configured wake phrase was recognised in the same check (say the phrase and watch). While the gate is on, only the owner's phrases reach you from `voice_listen`.
- **Projects**: `projects_list`, `project_create` (paragraphs become blocks; "Anna: ..." lines become a dialogue; `split` is paragraphs (a long one cut at sentences), blank (a paragraph between blank lines kept whole), lines (one block per line) or markers (a `#` line opens a named chapter, `---` an unnamed one); `corpus` ru_hard instead of a text makes the engine check - hard Russian phrases with the recognition check on, voiced and read through `project_quality`),
  `project_restore` (take back a project deleted to the recycle bin, as the window's Undo), `project_get` (a project comes without its pronunciation dictionary: `project_dictionary_get` reads its rules), `project_update` (send the whole project back with your edits, its dictionary untouched - those rules are changed with `project_dictionary_set`; changed blocks go stale; a block's `lang` marks a passage in another language, and `settings.lang_voices` gives each such language a voice; `settings.normalize_off` leaves groups of normalisation as written; `settings.one_voice` voices every block with the project's engine, voice and sampling, the cast kept; `characters` gives each character a gender and age; a take's `cut` [start, end] in seconds is the part of it the project plays and exports, the file staying whole; a block's `fx` and a character's `cast_fx` set a voice effect carried over from Game Dub - radio, phone or loudspeaker (`none` on a block takes its character's off) - applied at export and when the window plays the take, the take itself staying raw; a block's `mix` is its clip's montage from the track editor - `gain_db` (-40..24), `fade_in` and `fade_out` in seconds over the part of the take its `cut` keeps - applied after the effect and the even level at export and when the window plays the take; `settings.export_name` and `settings.clip_name` name the export's files and the per-block files by a template - {project}, {chapter}, {n}, {date}, and for blocks also {speaker}, {text}, {block}; empty keeps the studio's names, and several files need {n} or {chapter}; `settings.level_pieces` (on by default) brings every take to one loudness before the mix, as Dub levels its phrases, so quiet and loud pieces and voices sound alike, the export preset then setting the whole file's loudness; `settings.qc.heuristics` lists the checks of each new take's sound carried over from Game Dub - defect, clipping, length, edge, long_pause, little_speech, loudness, pause_noise (on by default), audio_repeat, whistle (costly, off): a defect redoes the take, a suspect is recognised by Parakeet and Whisper and redone on a repeat or mush, the rest are notes on the take's qc), `project_auto_cast` (library voices for the characters without one, by gender, age and language),
  `project_synth` (new and stale blocks, or `ids`, `force`, `from`), `project_export_check` (what keeps the export back:
  missing, stale, failed, a take file changed after voicing, a take longer than its cue), `project_quality` (how the voicing sounds by the check of the active takes: passed, failed, unchecked, a green/amber/red light by the share of checked takes that passed, and the failed takes worst first with expected and heard), `block_fix` (mend a failed take in place: the sentences gone wrong voiced again alone and spliced in, a tail or a long gap cut; a whole-sound defect or a one-sentence block voiced again whole; the new take wins only if it checks better), `project_block_fragment` (voice again only the words of a char range of one block and splice them over those words of its active take), `block_ab` (a blind comparison of two local engines on a block: a take each, the active one kept; the pick is a `project_update` of the block's engine, voice, active take and its `ab` votes), `project_check_takes` (check ready takes by recognition now - the unchecked ones or `ids` - whatever the project's settings), `project_enrich` (the director suggests expression tags by meaning, or with `mode` punctuation the punctuation for reading aloud, words kept; apply the after texts with `project_update`), `block_ref_set` (a block's own reference clip and its text instead of a voice; `whole` continues that clip's speech), `project_export` (one audio file
  with subtitles in SRT, VTT, ASS and LRC and a table of its lines in CSV (result `table`: time, chapter, speaker, text, take, engine, voice) and a `sha256sum` manifest of every file it built (result `manifest`), M4B with chapters, `part_minutes` for long books, `per_chapter` for a file per chapter levelled as one book (the chapters keep their levels against each other), `stems` for a ZIP beside it with a FLAC track per speaker that add up to the file (result `stems`), or `per_block`; `allow_duration` lets only the too-long takes through). With `format: "epub"` and an optional `chapter` id from `project_get` (never a title or ordinal), `project_export` builds one synchronized EPUB 3 book from the actual montage; follow it with `studio_wait`, and only after `status: "done"` fetch `result.file` with `project_export_file` (`{pid, file}`), or `project_export_save` if the user wants it saved elsewhere. The EPUB result is `{file, manifest, duration, sync}` with `sync` one of `word`, `phrase` or `mixed`; EPUB is not an audio codec and refuses `per_block`, `per_chapter`, `stems`, `allow_unvoiced`, `part_minutes`, `sample_rate`, `bits` and `kbps`. `project_export_check` takes the same optional `chapter`, and an unready selected chapter or book is refused before a job is queued. `project_lint` (before voicing: what would go wrong block by block, errors and warnings), `project_exports`, `project_exports_all` (every built audio file of every project, newest first, with its recipe: how it was made), `project_timeline` (blocks on the export's time scale with overlaps; a
  block's `cut_previous` cuts the reply it interrupts, a previous block's `pause_ms` of 0 joins them), `project_delete`.
  A block's `pause_ms` is the pause after it; a negative one makes the next block interrupt. Inside a block, `[pause 500ms]` and `[rate:0.9]` work with every engine, and a pasted SSML subset turns into them (`<break>`, `<prosody rate>`, `<sub alias>`, `<say-as interpret-as="characters">`; `text_prepare` shows how). While a voicing runs:
  `project_queue`, `project_queue_remove`, `project_queue_clear`; `speech_live_watch` hears the blocks as they are
  voiced (each block's sound as a WAV file). `history_list` lists the takes voiced lately.
  To track a chapter across edits (local measurements, no synthesis or external calls):
  1. Call `project_director_baselines` with `{"pid":"book1","chapter":"ch1"}`. Use the top-level
     snapshot and project revision together, not a saved entry's snapshot. Substitute actual returned
     values for the examples below.
  2. To save a new point, call `project_director_baseline_create` with
     `{"pid":"book1","chapter":"ch1","name":"First pass","snapshot":"s1","revision":7}`.
     This writes a new ID even for the same name. Both writes advance the project revision.
  3. After edits, list again. Select by ID, then call `project_director_baseline_compare` with
     `{"pid":"book1","chapter":"ch1","id":"0123456789abcdef0123456789abcdef","snapshot":"s2"}`.
     This only reads. Check added, removed, changed, moved and unchanged blocks, including moved flags
     and move ranges. Report saved before and current after measurements with their coverage and reasons.
     A missing or changed source means the original take is unavailable; never substitute a new take,
     recompute the original or treat missing measurements as zero deltas.
  4. Only if explicitly asked to overwrite that ID after comparison, call `project_director_baseline_replace`
     with `{"pid":"book1","chapter":"ch1","id":"0123456789abcdef0123456789abcdef","name":"Second pass","snapshot":"s2","revision":10,"baseline_revision":8}`.
     This discards the previous point. Supply both the current project revision and the selected entry's
     baseline_revision, even if zero. Never replay a write. On 409 or an uncertain outcome, list again,
     compare against the fresh snapshot and ask for a new decision.
  To check the montage without changing the project or calling an external service:
  1. Run `project_director_review` with `{"pid":"book1"}` for the book. For a long or truncated report,
     request a smaller part rather than guessing: `{"pid":"book1","chapter":"ch1"}` or
     `{"pid":"book1","ids":["b1","b2"],"threshold_pct":15}`. Choose a chapter or unique block IDs, never both.
     The threshold must be positive and finite (server default 20%). Check `coverage` (selected, audible,
     measured, words, sample_rate, threshold_pct). In `blocks`, compare overall `wpm` with `active_wpm`
     excluding long pauses. Missing measurements are not zero; read the reason. For adjacent selected blocks,
     inspect `joins` for `gap_samples` and `cut_previous`. The audio `snapshot` is distinct from the save
     `revision` and from each finding's `fingerprint` in `signals`.
  2. Pass the returned snapshot and 1–16 unique join IDs in order to `project_director_previews`:
     `{"pid":"book1","snapshot":"s1","join_ids":["j1","j2"]}`. Request each further batch separately
     with the same snapshot. Preparing temporary WAVs uses local processing and disk space, not a project export.
     The reply includes the snapshot and a `previews` list pairing each `join_id` with a server-issued local
     `url` or `url:null` and `reason:"no_audio"`.
  3. For a link ending in `/t1`, call `project_director_preview_file` with `{"pid":"book1","token":"t1"}`.
     Use only the last opaque component issued for this project, never a generated token, path or arbitrary URL.
     MCP saves the full WAV in `agent-files` and returns `{file,mime,bytes}`; HTTP supports Range (206/416).
     On 400 `invalid_review`, correct the selection or arguments. On 404 `preview_missing`, request a fresh
     preview for this project. On 409 `snapshot_changed`, review again and reconsider the joins before proceeding.
  To plan a reading or record the listener's decision (replace these synthetic IDs and revisions with returned values):
  1. Read `project_director_annotations` with `{"pid":"book1"}`. Use the exact chapter and block IDs from
     `project_get` and the listed `revision` (zero counts). Save a single-block note with
     `project_director_annotation_save`:
     `{"pid":"book1","revision":0,"chapter":"ch1","start_id":"b2","end_id":"b2","plan":{"kind":"note","text":"Hold."}}`.
     Omit `id` to create. To replace, include the returned annotation's stable `id` and the entire new range and plan.
     Both endpoints must be in chapter order. Choose exactly one plan: a nonblank note as above,
     `{"kind":"tempo","target_wpm":145}` (positive integer), `{"kind":"pause","pause_ms":350}` (0–10000 ms,
     two adjacent blocks for a pause), or `{"kind":"reference","block_id":"b1","take":2}` (this project's
     block and optional take, never a path, URL or external WAV). Plans can precede synthesis. They do not
     set a block's `pause_ms`. Only a numbered reference requires an existing take.
  2. Before replacing, check `invalid_ids` in a fresh list. For a block-only reference, remove `take:null` before resubmitting.
     Keep a valid numeric `take` on a range edit. For an invalid note, tempo, pause or block-only reference,
     repair the range by stable ID and confirm any replacement block with the user. These repairs need no recording.
     Only for an invalid reference with a numeric `take`, a reused number might now name another recording:
     verify the current recording and obtain explicit user confirmation before rebinding, even for a range-only edit.
     To remove just one annotation, use `project_director_annotation_delete` with
     `{"pid":"book1","id":"a1","revision":1}`. Save and delete allow omission of the revision, but then
     there is no check against your earlier read. Supply it on every edit.
  3. Review again after a change: `project_director_review` with `{"pid":"book1","chapter":"ch1"}`.
     Plans can change fingerprints. Absence from a partial report does not mean a signal was fixed.
     Ask the user about one signal. Copy the review's revision and snapshot and that signal's fingerprint
     into `project_director_decision`:
     `{"pid":"book1","revision":2,"snapshot":"s1","fingerprint":"f1","decision":"fix","remark":"Slow down."}`.
     Choose `accept`, `fix` or `dismiss`; the remark is optional. This replaces the decision for this signal only.
     These writes advance the project revision locally without synthesis charges, QC changes, approval or take switches.
     On 400 check the range and reference; on 404 reread the project and annotation IDs. On 409 discard the old
     choice, reread the annotations, review again and ask the user anew. Never retry with just a newer revision.
- **Pronunciation and blind listening** (replace synthetic IDs with returned values):
  1. With a fresh review snapshot, call `project_director_pronunciation` with
     `{"pid":"book1","snapshot":"s1","block_id":"b1","take":1}`. Use the server's audible clip
     `url`, saved QC, `status` and `coverage`. This runs no ASR. For `listen`, offer playback only;
     `partial` is not a verdict. Never invent a score.
  2. Ask for explicit consent before synthesis, including compute, storage and any potential external
     engine charges. The current endpoint requires a local engine; never switch engines or send data
     elsewhere. Call `project_director_candidate` once, for example
     `{"pid":"book1","snapshot":"s1","block_id":"b1","voice":"Reader","rate":1.05,"check":true}`.
     Voice, rate and check are optional. This queues an alternative without activating it.
  3. The reply is only a job ID. Call `studio_wait` with `{"job_id":"j1"}`; if still pending, wait
     on that same ID. Never resubmit on timeout or error. Only after successful completion use the
     actual result's `take` and requested `check`; report failure or cancellation as such.
  4. Review again, then call `project_director_compare` with
     `{"pid":"book1","snapshot":"s2","block_id":"b1","candidate":2,"against":"current"}`.
     Use `current` or `approved` without a baseline ID, or `baseline` with exactly one
     `baseline_id` such as `0123456789abcdef0123456789abcdef`. Never substitute a missing side.
     Present the returned a/b clips to the listener over the same `interval` in samples at
     `sample_rate`. Use `project_director_preview_file` with each URL's final token as above.
     Keep the opaque `comparison_token` separate. Do not investigate or reveal which side is which.
  5. Stop for the listener's explicit choice. Only if they choose b, for example, call
     `project_director_compare_decision` with
     `{"pid":"book1","comparison_token":"c1","choice":"b"}`. Never choose for them.
     Either `a` or `b` may change the active take, not approve it. Explicit `tie` and `close`
     leave it unchanged. Each decision consumes the token. On 409 reread the project and review,
     prepare a new pair and ask the listener again; never replay a write or reuse the old choice.
- **Projects from files**: `project_create_from_subtitles` (SRT, VTT, ASS), `book_preview` + `book_chapter` +
  `project_create_from_book` (an audiobook of the chosen chapters; `dialogue` puts direct speech under its own speaker; `into` rebuilds a project from the edited book keeping the voiced blocks of unchanged paragraphs, `dry_run` counts first), `project_package` / `project_import_package` (one
  `.speechproj` file to move a project), `listen_to_speech` (a recording's transcript).
- **Tracks of a book or play** (music, sounds, ambience beside the voices): `project_track_import` (sound files and
  folders of this computer onto a track, copied into the project's media, one after another), `project_track_upload`
  (one file by upload, as the window does), `project_media_file` and `project_media_peaks` (a clip's sound and its
  waveform), `music_studios` and `project_track_music` (music made in YuE2, MiniMax or ACE-Step Studio on this
  computer by its own song form, a job; the song stays in that studio's library and comes onto a track). The project's `tracks` - each with `id`, `name`, `gain_db`, `muted` and `clips` (`file`, `label`, `start`
  in seconds on the export's scale, `duration`, `cut`, `mix`) - are edited with `project_update`; the export mixes every
  track that is not muted under the voices (not when one chapter is exported alone), and the tracks by speaker give each
  track its own stem. No ducking: the levels are set by the tracks' and clips' gains.
- **Takes and exports as files**: `project_take_file`, `project_take_peaks` (a take's waveform, 25 peaks a second, as the track editor draws it), `project_export_file`, `project_export_save` (copy to a path),
  `project_exports_to_folder`, `project_export_reveal`, `project_export_save_as`.
- **Expression tags differ per engine** (take them from `engine_tags` or `engines_list`, never across engines):
  - `higgs`: `<|category:value|>`, 43 tags (`PROMPTING.md` of the model). Emotion, style and prosody speed, pitch and
    expressiveness go at the start of the sentence: `<|emotion:sadness|>Ну что, начнём.`; pause and sound go at the spot,
    a sound glued to its onomatopoeia with no space: `<|sfx:laughter|>Ха-ха, привет!`. Unknown tags are cut and named.
  - `drama3`: free text in square brackets at the spot (`[laughs]`, `[sighs]`, `[clears throat]`), a span in angle
    brackets (`<whisper>не говори ей</whisper>`, `<slow>`, `<emphasis>`); the block's `direction` becomes the line's
    style prefix. Its tags and directions work poorly in Russian.
  - `supertonic`: `<laugh>`, `<breath>`, `<sigh>` at the spot (the model card names these; it has ten, unpublished).
  - `qwen3-tts`: no tags — they would be read aloud and are cut; write laughter as onomatopoeia in the text (`ха-ха`),
    the delivery as the block's `direction`, which reaches only the model's own nine voices.
  - Pauses `[pause 500ms]` and tempo `[rate:1.2]` work with every engine.
- **Engines**: `engines_list` says what each engine understands (languages, sampling, tags, cloning, `needs_voice`) and
  why one is not available here (Drama 3 needs a 6 GB card, and 32 GB of RAM when the card is under 24 GB or the studio setting `drama_vram_gb` is below the whole model). Local engines: `higgs`, `drama3`, `supertonic` (its own ten
  voices), `qwen3-tts` (nine named voices, cloning, the block's direction as its instruction) and `qwen3-tts-ru` (Russian
  stress marks, a library voice of at most 10 s). A speaker's engine (`cast_engines`) and a block's (`engine`) override
  the project's; cloud engines are set for the whole project only. Cloud engines cost money: `openrouter`, `google` (Gemini; the project's
  `cloud_model` and `cloud_voice`; the studio setting `google_tts_mode`: `standard` - direct requests,
  `or_concurrency` at a time; `batch` - the whole job as one half-price batch that can take hours, safe to restart: a
  batch already sent is found again, not paid twice; `auto` - direct up to 10 phrases, batch from 11;
  `project_google_report` shows the batch waiting, the last job's result with each failed phrase and Google's reason,
  and past batches), `fal`, `runware`. Ask the user before a paid run.
- **Numerals**: `text_spell_numerals` spells numbers, dates and degrees for ru, en, es, fr, pt and zh.
  Pass the UI locale and the effective language and engine ID for each block, for example
  `{"locale":"en-US","blocks":[{"text":"2","lang":"ru","engine":"supertonic"},{"text":"2","lang":"de","engine":"supertonic"},{"text":"2","lang":"en","engine":"supertonic"}]}`.
  The result `{"blocks":["два",null,"two"]}` preserves order and length. Keep the original for null (unsupported language).
  Text without replacements comes back unchanged. Saving reviewed edits requires a separate project update.
- **Text**: `text_prepare` shows how a text will be read (dictionary, Russian normalisation, stress marks, the engine's
  text), `text_stress` gives stress marks and ё with unsure homographs, `text_direct_speech` cuts direct speech (a
  dialogue dash, quotations) apart from the author's words, `dictionary_get` / `dictionary_set` /
  `dictionary_import` (Balabolka .dic, .rex, .bxd), `dictionary_try` + `dictionary_try_file` (hear a rule before saving
  it), `project_dictionary_get` / `project_dictionary_set` (the rules of one project: a project is read without them, so
  change them with these, not with `project_update`; both read whole and save whole, and a large dictionary is read in
  pages - `total`, `next` and `more` say where to continue, and the set takes every page's entries at once), `project_dictionary_counts` (how often each rule fires in a
  project), `project_unknown_words` (the words no dictionary knows), `project_text_replace` (replace a project's whole
  text by the same split modes `project_create` takes, or clear the project with an empty text: its name, settings and
  cast stay).
- **Director model**: `podcast_write` (topic and speakers with their manner -> a new project), inside a project
  `project_extend` (what comes next in its script for the speakers it has; the result is lines to add) and
  `project_enrich` with mode `rewrite` and an `instruction` (the chosen blocks worded anew; the result is before and
  after) - neither changes the project, you apply what you accept with `project_update`;
  `project_cast_characters` (one chapter split into the narrator and characters word for word).

## Live: paired duplex benchmark

Only on request: this **plays both answers aloud** through the default 48 kHz float output. No microphone,
network download or remote tool. Use `live_bench` with `{"kind":"duplex","rounds":2}`, POST the same body
to `/speech/bench`, or run `live-bench <studio folder> duplex [rounds]` (1–10 pairs, default 1).
Use only the owner's approved local set in `bench/duplex` under that Studio. Do not supply paths:

- `manifest.json`: `{"release_id":"REPLACE_WITH_SELECTED_RELEASE","correction_ms":4000,"end_ms":12000}`.
  The release must match the selected installed AmphionLive FP8 generation and local CUDA build
  or the selected Haru Q8_0 generation with an explicit local device. For Haru, both arms apply
  the same scheduled cutoff and resume, comparing confirmed post-resume audio at 24 kHz.
  Only AmphionLive uses the tool and native yield checks below.
  Times are multiples of 10 ms, with end at most 60000 ms.
- `prompt.wav` and `correction.wav`: mono PCM16 16 kHz, whole 10 ms packets. Finish the prompt before
  correction, start the correction with speech, and leave time after it for the resumed reply before end.
  Ask for a sufficiently long Russian answer and, only for AmphionLive, a single local `bench_sum` call with JSON integer
  operands `left` and `right` (signed 32-bit). This benchmark-only tool returns their sum; other tools,
  empty arguments or repeat calls are errors. No Studio actions are executed.

A pads the prompt with silence, B replaces the same interval with the correction. Each starts at
`SessionStarted` with an independent paced uploader. Compare only matching first 100 ms of active
pre-correction PCM. The native request has no seed control: seed is unknown, not a determinism claim.
Cold means first session of this invocation and warm means subsequent sessions, not verified residency.
Startup includes opening through session start. RTF is elapsed through Done divided by scheduled duration.
Capture is the packet schedule, acceptance is successful feed, output is AudioDelta receipt with a
matching input watermark. Playback uses elapsed CPAL device timestamps (end of each ≤10 ms slice)
and acknowledged played frames, not an acoustic measurement. Speech activity is RMS above −40 dBFS,
not a transcript. Overlap intersects fresh confirmed pre-cut audio with voiced correction intervals.
Loss, sustained queue growth, backlog over 500 ms and missing Final before EOF invalidate evidence.
Yield triggers interrupt at the played prefix, then resume after Interrupted. Tool latency needs a
matching call_id acknowledgement. Follow-up audio alone proves neither tool use in speech nor
Russian causality: listen to both answers. Check `status`, `n`, `missing`, units, p50/p95 and
`small_n` (<20); null is unknown, including memory. Paired delta is B minus A.
An inconclusive report is not a pass. Missing/invalid fixtures, unavailable backend, playback or
protocol failures return errors, not zero scores. Reports omit absolute paths, PCM, text and tool data.

## Listening: recognition

- **One call**: `transcribe_file` (path, format text/srt/vtt/ass/json, lang, speakers), `verify_speech` (path and the
  text it should say -> word error rate and each missed, extra or replaced word), `separate_file` (voice and music apart).
- **Recognition settings** (in `listen_update`): `engine` ("" as in Settings, `parakeet` - 25 European languages, and
  `nemotron` - Nemotron 3.5 ASR, 28 languages with punctuation, Chinese and Japanese among them,
  `whisper`, `openrouter`, `fal`), `prompt` (a hint Whisper takes, with the corrections' spellings), `denoise` and
  `denoise_db` (DPDFNet before recognition), `vad` (Silero VAD cuts a long recording for Parakeet and Nemotron at
  pauses: `threshold`, `hysteresis`, `min_speech_ms`, `min_silence_ms`, `pad_ms`).
- **Listening selection preview**: read `listen_get` first. Pass its `_studio_rev` (HTTP `x-project-rev`, integer
  0…9007199254740991) as `rev`. Call `listen_process` with exactly
  `{"pid":"recording1","operation":"isolate_speech","model":"roformer","rev":1,"start":0.5,"end":2}`.
  HTTP: POST `/listen/{pid}/process` with the same JSON minus `pid`. Only the current built-in speech separator
  is supported. Both ends of the half-open source interval in seconds are rounded to the nearest source frame;
  the selection must be nonempty and inside the recording. No project edit, copy, destination or keep operation.
  Follow `{job_id}` with `job_get` (GET `/jobs/{job_id}`); cancel with `job_cancel` (POST `/jobs/{job_id}/cancel`).
  On done, `result` is `{preview_id,project_id,rev,start,end,rate,tracks:[{index,frames}],expires_at_ms}`.
  Use `listen_process_audio` with `pid`, `preview_id` and numeric `index` (0 for speech) for a WAV file,
  or GET `/listen/{pid}/process/{preview_id}/{index}` for WAV bytes. Preview IDs are private to this studio session
  and project, valid for 24 hours from publication (Unix milliseconds). A changed source or revision invalidates
  the preview (409 `project_changed`); on 410 `expired` request a new preview. Never pass a source path.
  Only on explicit request, call `listen_process_copy` with `pid`, `preview_id` and numeric `rev` for a single
  processed track. It returns `project_id` and `export_file` in the new Listening project. Only the preview interval
  is copied; no transcript, recognition, external save, region mix or dialogue lanes.
- **Projects**: `listen_create_from_file` (`listen_upload` uploads a copy),
  `listen_watch_start` / `listen_watch_status` / `listen_watch_stop` (a folder of recordings recognised in the background into files, once or watching it for new ones, going on after a restart), `listen_record_live` (what is heard, phrase by phrase, while the person records from the microphone in the window; the phrases become the recording's first transcript), `listen_record_stop` (ends that recording), `listen_audio` (its sound as a file), `listen_get`, `listen_update` (rename speakers, edit or hide lines, mark
  words `cut`, recognition settings, corrections). Optional `settings.profiles` (also `profiles` in `listen_watch_start`)
  has independent asr, diar, vad and align selections with route_id, targetId, session and request from capabilities.
  Missing profiles preserve engine/lang. Unsupported modes, missing selected packages and stale revisions fail explicitly.
  For a saved ASR profile, mode=range_preview takes pid, rev, recognition_generation, start and end in seconds;
  omit engine and lang to use that profile and its saved language. The settings language is a hint, made.lang is
  the effective language and made.detected_lang is present only for actual detection. Line timing is none,
  segment, word or token; approx marks estimates and missing word times.
  `listen_transcribe` with pid alone starts normal recognition. With operation=vad_preview include rev,
  recognition_generation and route_id. Wait for source_version, frames, rate and segments. For operation=transcribe_ranges
  send those same keys plus the edited nonempty segments of ordered half-open integer {start_sample,end_sample} pairs.
  `listen_speakers_match` with pid alone compares all; for a single pair add speaker, reference_voice (library ID, never
  a path), route_id, rev and recognition_generation. Pair results include score, threshold and calibration.
  Preview and pair operations require registered handlers; an inventory name alone does not enable them.
  `listen_cut` (a new recording without the
  marked words), `listen_stats` (who speaks how much: talk time, share, words, pace, longest stretch), `listen_export` (with `digits` numbers said in words come out as digits - "двадцать пять" as 25, "сорок пятом" as 45-м - in ru, en, es, fr, pt, de, it, nl, da, the transcript itself unchanged; with `rules`, a broadcaster's subtitle rules from `listen_subtitle_rules`, srt, vtt and ass go onto screens by its line length, lines and longest showing; without it the lines are exported as recognised), `listen_check`, `listen_align` (the reference text laid over the recording, each word
  at the time it was heard; put the lines back with `listen_update`), `listen_to_speech` (the transcript as a Speech project),
  `listen_voices` (each speaker's best clean speech into the voice library). Who a speaker is, by voice:
  `listen_speakers_match` (the most alike named speaker or library voice, with its score and whether it is the same
  person), `listen_speaker_remember` (keep a speaker's voice print under its name so later recordings recognise the
  person), `speaker_profiles_list`, `speaker_profile_delete`.

## OpenAI-compatible API

The studio's own tools for it: `openai_api_status`, `openai_api_key_create` (a new key, shown once),
`openai_api_key_delete`, `openai_api_log`, `openai_api_log_clear`, and `openai_api_models`, `openai_api_speech`,
`openai_api_transcribe` to call it as a program would.

For a specific local base model, pass the same `model` string to `speak_text` or
`transcribe_file` as to the corresponding OpenAI endpoint. Use a route_id listed by
`openai_api_models` (GET /v1/models); match it to the task in
`models_status` → engine_capabilities.routes. Use Audio8 TTS for speech and offline
ASR for files. Omit engine when specifying model. This uses the selected installed
package for that route without changing studio settings. If it becomes unavailable,
the call fails rather than switching engines. Repeat pending calls with identical
arguments. Different packages or recording bytes do not share the cached result.

The older speech names tts-1, tts-1-hd and gpt-4o-mini-tts still select Higgs.
The transcription names whisper-1, gpt-4o-transcribe, gpt-4o-mini-transcribe and
parakeet are compatibility aliases, not claims about which recogniser ran. Check
`transcribe_file`'s by field for the recogniser. Text without timestamps is available
as text or JSON; timed subtitle output requires timestamps.

Programs that speak OpenAI's audio API can use the studio directly: `POST http://127.0.0.1:8797/v1/audio/speech`
(`model` tts-1 / higgs / drama3, `voice` a voice name of the library, `instructions`, `speed`, `response_format` mp3,
wav, flac, aac, pcm; beyond OpenAI's fields the project settings of the engine, each over its default: `seed`,
`temperature`, `top_k`, `top_p`, `max_tokens`, `steps` for Supertonic, `loudness` off, video, podcast, acx), `POST /v1/audio/transcriptions` (multipart `file`, `model` whisper-1, `language`,
`response_format` json, text, srt, vtt, verbose_json) and `GET /v1/models`. With a key (`SPEECH_STUDIO_API_TOKEN`, or
one the user made in Settings, API) send `Authorization: Bearer <key>`. Settings, API also shows examples and the latest
requests with their answers (`ui_open_settings` with section api).

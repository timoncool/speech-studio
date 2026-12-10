# Dub Studio guidelines

This is a native Windows desktop app for AI video dubbing: a Tauri 2 shell, a Rust/axum service
(`crates/dub-server`) and native C++/CUDA and ONNX engines, with a React 19 + Vite + Tailwind
single-page UI (`frontend/`).

## Stack

- Do not add Python or Node.js to the runtime path. Node is for building the UI only; nothing of
  the shipped app may need it. The Python code of the first era (`backend/`, `dub-engine/`) is
  legacy and is not a reference for behaviour.
- The model stack is fixed: Parakeet-TDT v3, Parakeet Ultra and Nemotron 3.5 (GGUF Q8_0 through transcribe.cpp)
  and CrisperWhisper 2.0 turbo (audiocpp_server) for recognition, Nemotron 3 Diarization (Streaming Sortformer v3,
  ONNX) for diarization, Higgs Audio v3 (audiocpp_server), Fish Audio Drama 3 (drama-rs), Qwen3-TTS (qwentts.cpp)
  and Supertonic 3 (ONNX) for voice, RUAccent for Russian stress, Gemma-4 12B (GGUF) through llama-server for the
  director, Mel-Band Roformer through BSRoformer.cpp for separation, WeSpeaker for voice similarity. Do not swap a
  model, a quantization or an engine without the maintainer's agreement; a proposal goes into an issue.
- One engine per stage. When a stage fails it degrades (diarization becomes a single speaker) and
  says so; there is no silent second engine behind it.
- Each stage picks its device on its own (`sep_backend`, `diar_backend`, `asr_backend`: GPU, CPU,
  or OpenRouter where a cloud path exists). Keep stages independent; no code may assume one
  global device.
- Audio chain: `normalize_voice`, then `mix_ducked`, then `loudnorm`. Do not simplify it.
- Icons come from `lucide-react`. Do not hand-draw SVG paths.

## Code

- No silent fallbacks: no swallowed errors, no empty `catch`, no "try X, then Y" without saying
  so. When something breaks, return an error with the cause and let the UI show it.
- Comments say only what the code cannot: a non-obvious invariant. No change history, no
  restating the code, no comments in CSS.
- The REST and SSE map is `docs/PORT-CONTRACT.md`; the router is `build_router` in
  `crates/dub-server/src/lib.rs`. Change the document with the route.
- Every external file the app downloads is one entry of `manifest()` in
  `crates/speech-server/src/setup.rs` with its URL, size and markers, or a pin of the Dub crates it
  names. The README download table is checked against them (see below); after a change run
  `cargo run -p speech-server --example readme-downloads -- --write` on Windows to regenerate the
  tables of all six READMEs.

## Interface text

- No string that a user reads may be written in a `.tsx` file. Every text goes through
  `t("key")` and the key exists in all six files of `frontend/src/locales`: `en`, `ru`, `zh`,
  `es`, `fr`, `pt`. The translations are real translations, never a copy of the English text.
- Dates and numbers are formatted with the interface language, not a fixed locale.

## Code Review Rules

### Comprehensive review policy

- Perform a comprehensive review of the entire PR diff and affected execution paths.
- Do not stop after finding the first defect or a sufficient number of defects.
- Do not limit the review to the most obvious or highest-priority findings.
- Report all independently actionable and substantiated defects discovered during review,
  including P0, P1, P2 and actionable P3 issues.
- Complete the investigation before submitting review findings.

### Multi-pass review

Perform distinct review passes before reporting:

1. Functional correctness and logical errors.
2. Edge cases, boundary conditions and invalid input.
3. Concurrency, race conditions and shared state.
4. Error handling, rollback and atomicity.
5. Data integrity, persistence and cache consistency.
6. API contracts and backward compatibility.
7. Security, resource management and performance.
8. Test coverage and untested failure paths.

After completing these passes, perform a final cross-check for interactions between findings and
affected components.

### Finding aggregation

- Collect findings from all passes.
- Deduplicate findings that share a root cause.
- Report all confirmed findings in a single review submission.
- Do not defer lower-priority defects to a later review round merely because higher-priority
  defects have already been found.
- When a defect indicates a systemic problem, inspect analogous code paths and report all affected
  locations.

### Re-review policy

- Read previous review findings and their fixes.
- Distinguish newly introduced regressions from previously existing but unreported defects.
- Check whether fixes address the root cause, rather than only the reported manifestation.
- Do not repeat resolved findings.
- Inspect related execution paths for analogous defects before submitting another review.

### Reporting quality

Each finding must include severity and affected file/line, root cause, a concrete failure scenario,
expected and actual behavior, and a suggested correction. Do not report speculative defects,
cosmetic preferences or insignificant style issues. Never invent findings to satisfy a quota.

### PR stacking and review cost

- Review an independent PR against `main`.
- Review a stacked PR against the immediate parent branch (name the parent PR and its head) where
  possible; review only the commits added after that parent, not the whole inherited stack.
- Before publishing fixes, perform our own multi-pass audit of the complete diff and the affected
  paths. After pushing, ask Codex for an exhaustive review (see the review instruction block used
  in PR comments), not a bare `@codex review`.
- A review request must state the base/parent commit, the multi-pass scope and the requirement to
  report every substantiated finding in one submission.

### Speech processing invariants

- Every asynchronous operation must validate its source snapshot before committing changes.
  Inspect every mutation and rollback path.
- Text, audio, take metadata, synthesis keys, QC status and approval state must remain consistent
  after success, failure, cancellation and concurrent modifications.
- Verify fragment replacement against: partial-word selections; Unicode character offsets; CRLF
  and LF line endings; expanded pronunciation tokens; repeated and missing ASR words; leading and
  trailing pauses; stress and delivery markers; sound effect tags; short audio fragments;
  whole-take replacements; concurrent trim changes; cue duration constraints.
- Check all operations sharing the same resources for equivalent race conditions, not only the
  first affected function.
- A fix to one boundary condition must be checked against its symmetric boundary and analogous
  processing paths.
- Do not treat successful recognition or passing tests as proof of audio correctness. Verify the
  relevant behavioral invariants.

## Build and check

```bash
cargo build --workspace          # the server and engines' bindings
cargo test --workspace           # the test gate, must pass
cd frontend && npm ci
npm run build                    # the frontend gate: tsc -b and vite build; `tsc --noEmit` alone is weaker
npm run lint                     # code you add must be clean
npm test                         # where the script exists
cargo run -p speech-server --example readme-downloads   # README download tables against setup.rs (Windows)
```

- Stop a running `dub-server.exe` before rebuilding it: Windows keeps the `.exe` locked, the
  link fails with `os error 5` and cargo still prints `Finished` with the old binary. Check the
  modification time of the new `dub-server.exe`.
- Run the server for a manual check with `DUB_STUDIO_ROOT=<folder>` and `DUB_STUDIO_PORT=<port>`.
- Both `Cargo.lock` files (the root and `desktop/src-tauri/`) and `frontend/package-lock.json`
  are committed. Change them only together with the dependency change.
- The desktop shell is built on its own (`desktop/src-tauri`, `npx tauri build`); see
  `desktop/src-tauri/STAGING.md`.

## Changelog

- A change that a user can see is written to `CHANGELOG.md` in the same commit, in the
  Unreleased section: `### Added`, `### Changed` or `### Fixed`, each item starting with a bold
  phrase. Internal work (refactors, tests, tooling) is not listed.
- A release bumps the version in `desktop/src-tauri/tauri.conf.json`, dates the changelog section,
  adds a `frontend/src/data/news.json` entry in all six languages, and updates the README files.

## Do not commit

- Model weights, engines and DLLs (`models/`, `*.dll`), projects, caches, test media
  (`test_media/`, `frontend/public/*.mp4`).
- API keys, proxy credentials and signing keys, in any file, including `models/active.json`.
- Local agent notes and handoff files.

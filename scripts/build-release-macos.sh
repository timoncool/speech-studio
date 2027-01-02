#!/bin/bash
# Builds the Speech Studio .dmg for Apple silicon, signed ad hoc. Engines and models are downloaded in the app
# ("First run"); the bundle includes the frontend and the TinyASR EN/RU/UK pack.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
staging="$root/desktop/src-tauri/staging"

cd "$root"
npm --prefix frontend ci --no-audit --no-fund
npm --prefix frontend run build
# The default /var/folders temp root is a symlink on macOS. Tests of
# physical paths and lease identities need the same root before and after resolution.
export TMPDIR="$(cd "${TMPDIR:-/tmp}" && pwd -P)"
CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="bash $root/scripts/linux-test-runner.sh" cargo test --workspace --no-fail-fast

rm -rf "$staging"
mkdir -p "$staging/frontend"
cp -r frontend/dist "$staging/frontend/dist"
node scripts/stage-tinyasr.mjs "$staging"
echo "[OK] bundle staged in $staging"

npm --prefix desktop ci --no-audit --no-fund
cd desktop
npm exec tauri build -- --target aarch64-apple-darwin --config src-tauri/tauri.macos-release.conf.json --bundles dmg

find src-tauri/target/aarch64-apple-darwin/release/bundle/dmg -name '*.dmg'

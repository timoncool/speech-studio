#!/bin/bash
# The Linux x86-64 .deb and AppImage, built on this machine in an Ubuntu 22.04 container (glibc 2.35, so they run there
# and on anything newer; Docker under WSL on Windows) from the committed HEAD.
#   scripts/build-linux-docker.sh <output folder> [cache folder]
# The cache keeps Rust, Node, ffmpeg and the cargo target between runs; CARGO_BUILD_JOBS, when set, caps the compile jobs.
set -euo pipefail

if [ "${1:-}" = "--inside" ]; then
  export DEBIAN_FRONTEND=noninteractive APPIMAGE_EXTRACT_AND_RUN=1 RUSTUP_TOOLCHAIN=stable CARGO_TERM_COLOR=never
  export CARGO_HOME=/cache/cargo RUSTUP_HOME=/cache/rustup npm_config_cache=/cache/npm PATH=/cache/cargo/bin:/cache/node/bin:$PATH
  echo "[..] packages"
  apt-get update -q >/dev/null
  apt-get install -y -q --no-install-recommends build-essential cmake pkg-config curl ca-certificates git unzip xz-utils \
    libssl-dev libasound2-dev libwayland-dev libxkbcommon-dev libgtk-3-dev \
    libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev libxdo-dev patchelf file libfuse2 gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav >/dev/null
  if [ ! -x /cache/node/bin/node ]; then
    echo "[..] node 24"
    v=$(curl -s https://nodejs.org/dist/latest-v24.x/ | grep -o 'node-v24[0-9.]*-linux-x64.tar.xz' | head -1)
    mkdir -p /cache/node && curl -sL "https://nodejs.org/dist/latest-v24.x/$v" | tar -xJ -C /cache/node --strip-components=1
  fi
  if [ ! -x /cache/cargo/bin/cargo ]; then
    echo "[..] rust stable"
    curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable >/dev/null
  fi
  # the tests run ffmpeg; the build the app downloads on Linux, not Ubuntu's 4.4
  ffmpeg_build=ffmpeg-N-131207-gda8c815cd5-linux64-gpl
  archive=/cache/$ffmpeg_build.tar.xz
  if [ ! -f "$archive" ]; then
    echo "[..] ffmpeg $ffmpeg_build"
    curl -sSfL -o "$archive.part" "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-12-30-12-43/$ffmpeg_build.tar.xz"
    archive=$archive.part
  fi
  echo "61cc3cfb7637dd62a5245e765fd52927039bb7bf11252e0e75618bad9f8910f0  $archive" | sha256sum -c -
  if [[ "$archive" == *.part ]]; then
    mv "$archive" "/cache/$ffmpeg_build.tar.xz"
    archive=/cache/$ffmpeg_build.tar.xz
  fi
  tar -xJf "$archive" -C /cache "$ffmpeg_build/bin/ffmpeg" "$ffmpeg_build/bin/ffprobe"
  expected=${ffmpeg_build#ffmpeg-}
  expected=${expected%-linux64-gpl}
  pair_version=
  for program in ffmpeg ffprobe; do
    binary=/cache/$ffmpeg_build/bin/$program
    [ -f "$binary" ] && [ -x "$binary" ] || { echo "[ERROR] not executable: $binary"; exit 1; }
    banner=$("$binary" -version)
    read -r tool label version rest <<< "$banner"
    if [[ "$tool" != "$program" || "$label" != version || ( "$version" != "$expected" && "$version" != "$expected"-* ) ||
          ( -n "$pair_version" && "$version" != "$pair_version" ) ]]; then
      echo "[ERROR] unexpected $program version: $version (expected $expected)"
      exit 1
    fi
    pair_version=$version
  done
  export PATH=/cache/$ffmpeg_build/bin:$PATH
  echo "[..] source $(git -c safe.directory=/src -C /src rev-parse --short HEAD)"
  rm -rf /cache/src && mkdir -p /cache/src
  git -c safe.directory=/src -C /src archive HEAD | tar -x -C /cache/src
  cd /cache/src
  # Keep test files on the WSL filesystem, not Docker's overlay (directory locks and xattrs).
  export TMPDIR=/cache/speech-test-tmp
  mkdir -p "$TMPDIR"
  export CARGO_TARGET_DIR=/cache/target
  mkdir -p desktop/src-tauri
  ln -sfn /cache/target desktop/src-tauri/target
  echo "[..] build (log: build.log)"
  bash scripts/build-release-linux.sh > /out/build.log 2>&1 || { echo "[ERROR] build failed"; tail -40 /out/build.log; exit 1; }
  version="$(node -p "require('./desktop/src-tauri/tauri.conf.json').version")"
  # the cache keeps the packages of earlier versions: take this version's by name
  deb="$(find /cache/target/release/bundle/deb -name "*_${version}_amd64.deb" | head -n 1)"
  appimage="$(find /cache/target/release/bundle/appimage -name "*_${version}_amd64.AppImage" | head -n 1)"
  [ -f "$deb" ] && [ -f "$appimage" ] || { echo "[ERROR] no ${version} package in the bundle folder"; exit 1; }
  cp "$deb" "/out/Speech-Studio-${version}-linux-amd64-experimental.deb"
  cp "$appimage" "/out/Speech-Studio-${version}-linux-x86_64-experimental.AppImage"
  ls -la /out/*.deb /out/*.AppImage
  echo "[OK] Speech Studio ${version} for Linux"
  exit 0
fi

out="${1:?output folder}"
cache="${2:-$HOME/speech-linux2204-cache}"
repo="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$out" "$cache"
cp "$repo/scripts/build-linux-docker.sh" "$out/.build-linux-docker.sh"
docker run --rm ${CARGO_BUILD_JOBS:+-e CARGO_BUILD_JOBS=$CARGO_BUILD_JOBS} -v "$repo:/src:ro" -v "$(cd "$out" && pwd):/out" -v "$cache:/cache" ubuntu:22.04 bash /out/.build-linux-docker.sh --inside

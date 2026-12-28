#!/bin/sh
# Downloads third-party test data into .test-data/, which is never committed.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
DATA="$ROOT/.test-data"
ARM7TDMI_COMMIT=e3097d88d428752736b949d94c094d5da50f0db6
GBA_TESTS_COMMIT=a7113b67e63f83a9b321696ddd7042ccfad6c881
MGBA_SUITE_COMMIT=e6942030d25ffe3ba76c72b73a86da073ec857cc
MGBA_SUITE_SHA256=446757bc15ec7a5379be3bf443580941e54d584bbda47d2453a264d6be2120ed
# devkitARM 20260221 (gcc 15.2): the suite's H-blank timings were taken on hardware from a build
# by this gcc, and count its exact instructions, so a newer gcc's build fails them on any console.
MGBA_SUITE_IMAGE=devkitpro/devkitarm@sha256:4debd5b33cf4361a557b6bf3be5ff823804868125ce1429912f1a4e773e7ac5d
TONC_COMMIT=db70fa29a0baae12c5c7603426d8535ebb5cc6ed
HW_TEST_COMMIT=3932a0e54dbb5d94b84798d2d5e462e080b95599
DEVKITARM_IMAGE=devkitpro/devkitarm@sha256:116afba8df8453961de2936ffab20dd441edf4d682856c1ec8b0e53d7ed0bbf5

mkdir -p "$DATA"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

if [ ! -d "$DATA/arm7tdmi" ]; then
  git -C "$work" init -q arm7tdmi
  git -C "$work/arm7tdmi" fetch -q --depth 1 https://github.com/SingleStepTests/ARM7TDMI.git "$ARM7TDMI_COMMIT"
  git -C "$work/arm7tdmi" checkout -q FETCH_HEAD
  mkdir "$work/arm7tdmi-bin"
  mv "$work"/arm7tdmi/v1/*.json.bin "$work/arm7tdmi-bin/"
  mv "$work/arm7tdmi-bin" "$DATA/arm7tdmi"
fi

if [ ! -d "$DATA/gba-tests" ]; then
  git -C "$work" init -q gba-tests
  git -C "$work/gba-tests" fetch -q --depth 1 https://github.com/jsmolka/gba-tests.git "$GBA_TESTS_COMMIT"
  git -C "$work/gba-tests" checkout -q FETCH_HEAD
  mkdir "$work/gba-tests-roms"
  (cd "$work/gba-tests" && find . -name '*.gba' | while read -r rom; do
    mkdir -p "$work/gba-tests-roms/$(dirname "$rom")"
    cp "$rom" "$work/gba-tests-roms/$rom"
  done)
  mv "$work/gba-tests-roms" "$DATA/gba-tests"
fi

# NanoBoyAdvance's hardware-checked tests, built ROMs in the repository; the archived ones are
# left out, as their author no longer stands by them.
if [ ! -d "$DATA/hw-test" ]; then
  git -C "$work" init -q hw-test
  git -C "$work/hw-test" fetch -q --depth 1 https://github.com/nba-emu/hw-test.git "$HW_TEST_COMMIT"
  git -C "$work/hw-test" checkout -q FETCH_HEAD
  mkdir "$work/hw-test-roms"
  find "$work/hw-test" -path "$work/hw-test/archive" -prune -o -name '*.gba' -exec cp {} "$work/hw-test-roms/" \;
  mv "$work/hw-test-roms" "$DATA/hw-test"
fi

if [ ! -d "$DATA/mgba-suite" ]; then
  if docker info >/dev/null 2>&1; then
    git -C "$work" init -q mgba-suite
    git -C "$work/mgba-suite" fetch -q --depth 1 https://github.com/mgba-emu/suite.git "$MGBA_SUITE_COMMIT"
    git -C "$work/mgba-suite" checkout -q FETCH_HEAD
    docker run --rm --user "$(id -u):$(id -g)" -v "$work/mgba-suite:/suite" -w /suite "$MGBA_SUITE_IMAGE" make >/dev/null
    echo "$MGBA_SUITE_SHA256  $work/mgba-suite/suite.gba" | shasum -a 256 -c -
    mkdir "$work/mgba-suite-rom"
    cp "$work/mgba-suite/suite.gba" "$work/mgba-suite-rom/"
    mv "$work/mgba-suite-rom" "$DATA/mgba-suite"
  else
    echo "skipped the mGBA suite: building it needs Docker running" >&2
  fi
fi

if [ ! -d "$DATA/tonc" ]; then
  if docker info >/dev/null 2>&1; then
    git -C "$work" init -q tonc
    git -C "$work/tonc" fetch -q --depth 1 https://github.com/gbadev-org/libtonc-examples.git "$TONC_COMMIT"
    git -C "$work/tonc" checkout -q FETCH_HEAD
    docker run --rm --user "$(id -u):$(id -g)" -v "$work/tonc:/tonc" -w /tonc "$DEVKITARM_IMAGE" make >/dev/null
    mkdir "$work/tonc-roms"
    find "$work/tonc" -name '*.gba' -exec cp {} "$work/tonc-roms/" \;
    mv "$work/tonc-roms" "$DATA/tonc"
  else
    echo "skipped the tonc demos: building them needs Docker running" >&2
  fi
fi

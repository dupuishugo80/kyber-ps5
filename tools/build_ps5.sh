#!/bin/bash
# Builds the payload and copies it to dist/. Needs once:
# RUSTUP_HOME=<repo>/.toolchain rustup toolchain install nightly-2026-12-29 --profile minimal -c rust-src
set -e
cd "$(dirname "$0")/.."
export RUSTUP_HOME="$(cygpath -m "$PWD/.toolchain")" RUSTUP_TOOLCHAIN=nightly-2026-12-29
export PS5_PAYLOAD_SDK="${PS5_PAYLOAD_SDK:-E:/src/ps5/gtamodding/sdk1440}"
LLVM="/c/Program Files (x86)/Microsoft Visual Studio/2022/BuildTools/VC/Tools/Llvm/x64/bin"
export LLVM_BIN="$(cygpath -m "$LLVM")" PATH="$LLVM:$(cygpath -u "$PS5_PAYLOAD_SDK")/win:$PATH"
(cd ps5 && cargo build --release)
mkdir -p dist
cp ps5/target/x86_64-sie-ps5-std/release/kyber-share-ps5 dist/kyber-share-ps5.elf

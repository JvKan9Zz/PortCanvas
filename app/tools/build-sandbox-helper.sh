#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../sandbox-helper"
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"
cargo build --locked --target x86_64-pc-windows-msvc --release
exe="${CARGO_TARGET_DIR:-target}/x86_64-pc-windows-msvc/release/PortCanvasSandbox.exe"
pe=$(objdump -p "$exe")
if grep -Ei 'DLL Name: .*(ucrtbase|msvcrt|vcruntime|msvcp|api-ms-win-crt)' <<<"$pe"; then exit 1; fi
grep -Eq 'Entry d 0+ 0+ Delay Import' <<<"$pe"
echo STATIC_CRT_VERIFIED=OK

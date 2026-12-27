#!/bin/bash
set -euo pipefail
# Use LLVM-MinGW (macOS) via PATH or LLVM_MINGW_BIN.
if [[ -z "${LLVM_MINGW_BIN:-}" && -d "$PWD/.toolchain/llvm-mingw/bin" ]]; then
  LLVM_MINGW_BIN="$PWD/.toolchain/llvm-mingw/bin"
fi
if [[ -n "${LLVM_MINGW_BIN:-}" ]]; then export PATH="$LLVM_MINGW_BIN:$PATH"; fi
export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER=x86_64-w64-mingw32-clang
export LUMA_WINDRES=x86_64-w64-mingw32-windres
command -v "$LUMA_WINDRES" >/dev/null || { echo 'Set LLVM_MINGW_BIN to the LLVM-MinGW bin directory.' >&2; exit 1; }
cp build/Luma.ico apps/windows/Luma.ico
cargo build -p luma-windows --locked --release --target x86_64-pc-windows-gnullvm
cp target/x86_64-pc-windows-gnullvm/release/Luma.exe build/Luma.exe

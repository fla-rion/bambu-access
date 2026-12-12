#!/usr/bin/env bash
# Sets up the macOS build environment for Bambu Access.
# Requires: Xcode Command Line Tools, Homebrew, Rust (via rustup)
set -euo pipefail

echo "==> Checking Xcode Command Line Tools..."
if ! xcode-select -p &>/dev/null; then
    echo "ERROR: Xcode Command Line Tools not found."
    echo "Install them with: xcode-select --install"
    exit 1
fi

echo "==> Installing build dependencies via Homebrew..."
brew install cmake llvm create-dmg

# wxdragon needs libclang to generate bindings
LLVM_PREFIX="$(brew --prefix llvm)"
export LIBCLANG_PATH="$LLVM_PREFIX/lib"
export PATH="$LLVM_PREFIX/bin:$PATH"

echo "==> Adding Rust targets..."
rustup target add aarch64-apple-darwin
rustup target add x86_64-apple-darwin

echo ""
echo "==> Done. Build with:"
echo "    cargo build --release --target aarch64-apple-darwin   # Apple Silicon"
echo "    cargo build --release --target x86_64-apple-darwin    # Intel"
echo ""
echo "    Set in your shell for the build:"
echo "    export LIBCLANG_PATH=\"\$(brew --prefix llvm)/lib\""

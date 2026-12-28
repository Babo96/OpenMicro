#!/usr/bin/env bash
# Build OpenMicro (release) and package it as OpenMicro.app for macOS.
#   scripts/package_macos.sh            -> dist/OpenMicro.app
#   scripts/package_macos.sh --install  -> also copy to /Applications/OpenMicro.app
set -euo pipefail
cd "$(dirname "$0")/.."

export PATH="${HOME}/.cargo/bin:/opt/homebrew/opt/rustup/bin:${PATH}"

echo "==> cargo build --release -p openmicro"
cargo build --release -p openmicro

APP="dist/OpenMicro.app"
echo "==> assembling ${APP}"
rm -rf "${APP}"
mkdir -p "${APP}/Contents/MacOS" "${APP}/Contents/Resources"
cp target/release/openmicro "${APP}/Contents/MacOS/openmicro"
cp packaging/macos/Info.plist "${APP}/Contents/Info.plist"
cp packaging/macos/AppIcon.icns "${APP}/Contents/Resources/AppIcon.icns"

echo "==> ad-hoc codesign"
codesign --force --deep --sign - "${APP}" >/dev/null
codesign --verify --deep --strict "${APP}"
echo "Built ${APP}"

if [[ "${1:-}" == "--install" ]]; then
  DEST="/Applications/OpenMicro.app"
  echo "==> installing to ${DEST}"
  rm -rf "${DEST}"
  ditto "${APP}" "${DEST}"
  codesign --verify --deep --strict "${DEST}"
  echo "Installed ${DEST}"
fi

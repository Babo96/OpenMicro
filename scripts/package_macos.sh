#!/usr/bin/env bash
# Build OpenMicro (release) and package it as OpenMicro.app for macOS.
#   scripts/package_macos.sh              -> dist/OpenMicro.app (host arch)
#   scripts/package_macos.sh --universal  -> dist/OpenMicro.app (arm64 + x86_64)
#   scripts/package_macos.sh --install    -> also copy to /Applications/OpenMicro.app
set -euo pipefail
cd "$(dirname "$0")/.."

UNIVERSAL=0
INSTALL=0
for arg in "$@"; do
  case "$arg" in
    --universal) UNIVERSAL=1 ;;
    --install) INSTALL=1 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

export PATH="${HOME}/.cargo/bin:/opt/homebrew/opt/rustup/bin:${PATH}"

APP="dist/OpenMicro.app"
rm -rf "${APP}"
mkdir -p "${APP}/Contents/MacOS" "${APP}/Contents/Resources"
cp packaging/macos/Info.plist "${APP}/Contents/Info.plist"
cp packaging/macos/AppIcon.icns "${APP}/Contents/Resources/AppIcon.icns"

if [[ "${UNIVERSAL}" -eq 1 ]]; then
  echo "==> cargo build --release (universal: aarch64 + x86_64)"
  rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null
  cargo build --release --locked -p openmicro --target aarch64-apple-darwin
  cargo build --release --locked -p openmicro --target x86_64-apple-darwin
  lipo -create \
    target/aarch64-apple-darwin/release/openmicro \
    target/x86_64-apple-darwin/release/openmicro \
    -output "${APP}/Contents/MacOS/openmicro"
  lipo -info "${APP}/Contents/MacOS/openmicro"
else
  echo "==> cargo build --release -p openmicro"
  cargo build --release --locked -p openmicro
  cp target/release/openmicro "${APP}/Contents/MacOS/openmicro"
fi

echo "==> ad-hoc codesign"
codesign --force --deep --sign - "${APP}" >/dev/null
codesign --verify --deep --strict "${APP}"
echo "Built ${APP}"

if [[ "${INSTALL}" -eq 1 ]]; then
  DEST="/Applications/OpenMicro.app"
  echo "==> installing to ${DEST}"
  rm -rf "${DEST}"
  ditto "${APP}" "${DEST}"
  codesign --verify --deep --strict "${DEST}"
  echo "Installed ${DEST}"
fi

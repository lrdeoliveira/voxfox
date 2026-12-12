#!/bin/sh
# Builds the Linux and Windows versions of VoxFox inside a container
# (Docker must be running). The finished programs land in dist/.
#   packaging/build-linux-windows.sh            builds everything
#   packaging/build-linux-windows.sh linux-test builds for this machine's chip and tests it
#   packaging/build-linux-windows.sh linux      Linux for Intel/AMD computers
#   packaging/build-linux-windows.sh windows    Windows for Intel/AMD computers
set -e
APP="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$APP/dist"

# Linux is built on an older system so the program also runs on older
# distributions; Windows needs the newer compiler headers.
build() {
  what="$1"; image="$2"
  target="voxfox-target"; [ "$image" = bookworm ] || target="voxfox-target-$image"
  docker run --rm \
    -v "$APP":/src:ro \
    -v "$APP/dist":/dist \
    -v voxfox-cargo:/usr/local/cargo/registry \
    -v "$target":/target \
    -e CARGO_TARGET_DIR=/target \
    -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}" \
    "rust:$image" sh /src/packaging/in-container.sh "$what"
}

case "${1:-all}" in
  linux-test) build linux-test bookworm ;;
  linux)      build linux bookworm ;;
  windows)    build windows trixie ;;
  all)        build linux bookworm && build windows trixie ;;
  *) echo "uso: $0 [all|linux|windows|linux-test]"; exit 2 ;;
esac

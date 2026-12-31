#!/bin/sh
# Runs inside the build container (see build-linux-windows.sh).
set -e
WHAT="$1"
export DEBIAN_FRONTEND=noninteractive
HOST_ARCH="$(dpkg --print-architecture)"
rm -f /etc/apt/apt.conf.d/docker-clean

want() { [ "$WHAT" = all ] || [ "$WHAT" = "$1" ]; }

packages="cmake pkg-config clang libclang-dev libasound2-dev"
if want linux-test; then
  packages="$packages xvfb xdotool xclip x11-utils libxkbcommon-x11-0 libxkbcommon0 libgl1-mesa-dri libegl1 libgles2 mesa-vulkan-drivers libvulkan1 libx11-6 libx11-xcb1 libxcursor1 libxi6 libxrandr2 libxtst6 fonts-dejavu-core"
fi
if want linux && [ "$HOST_ARCH" != amd64 ]; then
  dpkg --add-architecture amd64
  packages="$packages gcc-x86-64-linux-gnu g++-x86-64-linux-gnu libasound2-dev:amd64"
fi
if want windows; then
  packages="$packages g++-mingw-w64-x86-64 libvulkan-dev glslc spirv-headers g++"
fi
apt-get update -qq
# shellcheck disable=SC2086
apt-get install -y -qq --no-install-recommends $packages >/dev/null

# When building for another system the speech engine turns off the processor's
# fast instructions unless told otherwise, and becomes too slow to use.
if want linux || want windows; then
  export GGML_NATIVE=OFF GGML_SSE42=ON GGML_AVX=ON GGML_AVX2=ON GGML_FMA=ON GGML_F16C=ON GGML_BMI2=ON
  # The Windows compiler does not keep the stack aligned for these instructions,
  # so the assembler is told to use the forms that accept any address.
  export CFLAGS_x86_64_pc_windows_gnu="-Wa,-muse-unaligned-vector-move"
  export CXXFLAGS_x86_64_pc_windows_gnu="-Wa,-muse-unaligned-vector-move"
fi

cd /src
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"

if want linux-test; then
  echo "== Linux ($HOST_ARCH), test build"
  # On ARM the speech engine only builds cleanly with clang.
  CC=clang CXX=clang++ cargo build --release --locked
  sh /src/packaging/linux-selftest.sh /target/release/voxfox
fi

if want linux; then
  echo "== Linux x86_64"
  rustup target add x86_64-unknown-linux-gnu >/dev/null
  if [ "$HOST_ARCH" != amd64 ]; then
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc
    export CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc
    export CXX_x86_64_unknown_linux_gnu=x86_64-linux-gnu-g++
    export AR_x86_64_unknown_linux_gnu=x86_64-linux-gnu-ar
    export PKG_CONFIG_ALLOW_CROSS=1
    export PKG_CONFIG_PATH_x86_64_unknown_linux_gnu=/usr/lib/x86_64-linux-gnu/pkgconfig
    export WHISPER_DONT_GENERATE_BINDINGS=1
  fi
  # Cargo does not notice changes in the speech engine's options.
  cargo clean --release --target x86_64-unknown-linux-gnu -p whisper-rs-sys 2>/dev/null || true
  cargo build --release --locked --target x86_64-unknown-linux-gnu
  NAME="voxfox-$VERSION-linux-x86_64"
  # Packed in the container's own disk first, then copied out whole.
  OUT="/tmp/pkg/$NAME"
  mkdir -p "$OUT"
  cp /target/x86_64-unknown-linux-gnu/release/voxfox "$OUT/voxfox"
  x86_64-linux-gnu-strip "$OUT/voxfox" 2>/dev/null || strip "$OUT/voxfox" || true
  cp /src/packaging/linux/* "$OUT/"
  chmod +x "$OUT/voxfox" "$OUT/instalar.sh"
  tar -C /tmp/pkg -czf "/tmp/pkg/$NAME.tar.gz" "$NAME"
  mkdir -p "/dist/$NAME" && cp "$OUT"/* "/dist/$NAME/" && cp "/tmp/pkg/$NAME.tar.gz" /dist/
  echo "needs:"; (x86_64-linux-gnu-objdump -p "$OUT/voxfox" 2>/dev/null || objdump -p "$OUT/voxfox") | grep NEEDED
  ls -la "/dist/$NAME" "/dist/$NAME.tar.gz"
fi

if want windows; then
  echo "== Windows x86_64"
  rustup target add x86_64-pc-windows-gnu >/dev/null
  # The "posix" flavour of the compiler has the threads the speech engine needs.
  update-alternatives --set x86_64-w64-mingw32-gcc /usr/bin/x86_64-w64-mingw32-gcc-posix >/dev/null
  update-alternatives --set x86_64-w64-mingw32-g++ /usr/bin/x86_64-w64-mingw32-g++-posix >/dev/null
  export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
  export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
  export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++
  export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
  # The speech engine's interface is described again for Windows (sizes of
  # some C types differ there), reading the Windows headers.
  unset WHISPER_DONT_GENERATE_BINDINGS
  export BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_gnu="-I/usr/x86_64-w64-mingw32/include"
  # One self-contained .exe: no extra compiler libraries to ship.
  # The engine's build names its libraries "ggml.a"; the linker looks for
  # "libggml.a", so copies with that name go into an extra folder.
  mkdir -p /target/winlibs
  # The C++ runtime goes inside the .exe too: the static library is offered
  # under the name the linker tries first.
  cp "$(x86_64-w64-mingw32-g++ -print-file-name=libstdc++.a)" /target/winlibs/libstdc++.dll.a
  # Graphics card support: the engine's build looks for a "Vulkan SDK" folder.
  # The driver itself is looked up when the app opens (vulkan-loader.c), so the
  # libraries here are empty and the .exe does not require a graphics card.
  export VULKAN_SDK=/target/vulkan-sdk
  rm -rf "$VULKAN_SDK" && mkdir -p "$VULKAN_SDK/include" "$VULKAN_SDK/lib" "$VULKAN_SDK/bin"
  cp -r /usr/include/vulkan /usr/include/vk_video "$VULKAN_SDK/include/"
  ln -s /usr/bin/glslc "$VULKAN_SDK/bin/glslc"
  x86_64-w64-mingw32-ar rcs "$VULKAN_SDK/lib/libvulkan-1.a"
  x86_64-w64-mingw32-ar rcs /target/winlibs/libvulkan.a
  x86_64-w64-mingw32-gcc -O2 -Wall -I"$VULKAN_SDK/include" -c /src/packaging/vulkan-loader.c -o /target/winlibs/vulkan-loader.o
  # The icon Windows shows for the .exe, on the taskbar and in shortcuts.
  echo '1 ICON "/src/packaging/voxfox.ico"' | x86_64-w64-mingw32-windres -O coff -o /target/winlibs/icon.o
  export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-C target-feature=+crt-static -C link-args=-static -C link-arg=/target/winlibs/vulkan-loader.o -C link-arg=/target/winlibs/icon.o -L native=/target/winlibs"
  # Cargo does not notice changes in the speech engine's options.
  cargo clean --release --target x86_64-pc-windows-gnu -p whisper-rs-sys 2>/dev/null || true
  build_windows() { cargo build --release --locked --target x86_64-pc-windows-gnu; }
  # Link the program again every time, so library changes above are picked up.
  cargo clean --release --target x86_64-pc-windows-gnu -p voxfox 2>/dev/null || true
  if ! build_windows; then
    find /target/x86_64-pc-windows-gnu/release/build/whisper-rs-sys -path "*/out/lib/ggml*.a" | while read -r f; do
      cp "$f" "/target/winlibs/lib$(basename "$f")"
    done
    build_windows
  fi
  NAME="voxfox-$VERSION-windows-x86_64"
  OUT="/tmp/pkg/$NAME"
  mkdir -p "$OUT"
  cp /target/x86_64-pc-windows-gnu/release/voxfox.exe "$OUT/VoxFox.exe"
  x86_64-w64-mingw32-strip "$OUT/VoxFox.exe" || true
  cp /src/packaging/windows/* "$OUT/"
  echo "needs:"; x86_64-w64-mingw32-objdump -p "$OUT/VoxFox.exe" | grep "DLL Name" | sort -u -f
  if x86_64-w64-mingw32-objdump -p "$OUT/VoxFox.exe" | grep -qi "DLL Name: lib\(stdc++\|gcc_s\|winpthread\)"; then
    echo "error: the .exe still needs compiler libraries that Windows does not have"; exit 1
  fi
  (cd /tmp/pkg && python3 -c "import shutil,sys; shutil.make_archive(sys.argv[1], 'zip', '/tmp/pkg', sys.argv[1])" "$NAME")
  mkdir -p "/dist/$NAME" && cp "$OUT"/* "/dist/$NAME/" && cp "/tmp/pkg/$NAME.zip" /dist/
  ls -la "/dist/$NAME" "/dist/$NAME.zip"
fi

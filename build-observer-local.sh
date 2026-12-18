#!/usr/bin/env bash
set -euo pipefail

REPO=/root/repos/rustdesk
TARGET=aarch64-unknown-linux-gnu
RUST_VERSION=1.75.0
ARM64_PKGCONFIG=/usr/lib/aarch64-linux-gnu/pkgconfig

if [[ ${EUID} -ne 0 ]]; then
  echo "run as root inside WSL (the repo and arm64 sysroot are root-owned)" >&2
  exit 1
fi

export DEBIAN_FRONTEND=noninteractive

ensure_multiarch() {
  if ! dpkg --print-foreign-architectures | grep -qx arm64; then
    dpkg --add-architecture arm64
  fi

  python3 - <<'PY'
from pathlib import Path

path = Path('/etc/apt/sources.list.d/ubuntu.sources')
if path.exists():
    text = path.read_text(encoding='utf-8')
    blocks = text.split('\n\n')
    changed = False
    out = []
    for block in blocks:
        lines = block.splitlines()
        is_ubuntu_main = any(line.startswith('URIs:') and (
            'archive.ubuntu.com/ubuntu' in line or 'security.ubuntu.com/ubuntu' in line
        ) for line in lines)
        has_arch = any(line.startswith('Architectures:') for line in lines)
        if is_ubuntu_main and not has_arch:
            new_lines = []
            inserted = False
            for line in lines:
                if not inserted and line.startswith('Signed-By:'):
                    new_lines.append('Architectures: amd64')
                    inserted = True
                new_lines.append(line)
            lines = new_lines
            changed = True
        out.append('\n'.join(lines))
    if changed:
        path.write_text('\n\n'.join(out), encoding='utf-8')
PY

  cat > /etc/apt/sources.list.d/ubuntu-ports-arm64.sources <<'EOF'
Types: deb
URIs: http://ports.ubuntu.com/ubuntu-ports
Suites: noble noble-updates noble-backports
Components: main universe restricted multiverse
Architectures: arm64
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg

Types: deb
URIs: http://ports.ubuntu.com/ubuntu-ports
Suites: noble-security
Components: main universe restricted multiverse
Architectures: arm64
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
EOF
}

install_packages() {
  local host_packages=(
    ca-certificates curl wget git python3 build-essential
    clang cmake pkg-config nasm ninja-build libclang-dev llvm-dev libssl-dev
    binutils-aarch64-linux-gnu gcc-aarch64-linux-gnu g++-aarch64-linux-gnu
  )

  local arm64_packages=(
    libayatana-appindicator3-dev:arm64
    libasound2-dev:arm64
    libaom-dev:arm64
    libdbus-1-dev:arm64
    libgl-dev:arm64
    libgstreamer1.0-dev:arm64
    libgstreamer-plugins-base1.0-dev:arm64
    libgtk-3-dev:arm64
    libopus-dev:arm64
    libpam0g-dev:arm64
    libpulse-dev:arm64
    libssl-dev:arm64
    libunwind-dev:arm64
    libvpx-dev:arm64
    libwayland-dev:arm64
    libx11-dev:arm64
    libx11-xcb-dev:arm64
    libxcb-randr0-dev:arm64
    libxcb-shape0-dev:arm64
    libxcb-xfixes0-dev:arm64
    libxcursor-dev:arm64
    libxdo-dev:arm64
    libxext-dev:arm64
    libxfixes-dev:arm64
    libxft-dev:arm64
    libxi-dev:arm64
    libxinerama-dev:arm64
    libxkbcommon-dev:arm64
    libxmu-dev:arm64
    libxrandr-dev:arm64
    libxrender-dev:arm64
    libxss-dev:arm64
    libxt-dev:arm64
    libxtst-dev:arm64
    libxxf86vm-dev:arm64
    libyuv-dev:arm64
  )

  apt-get update
  apt-get install -y --no-install-recommends "${host_packages[@]}"
  # Several GNOME -dev packages are only nominally multiarch-coinstallable:
  # their per-arch .gir XML payloads differ but share one /usr/share/gir-1.0 path.
  # The .gir files are irrelevant to linking, so use dpkg overwrite only for arm64 dev packages.
  apt-get -o Dpkg::Options::=--force-overwrite install -y --no-install-recommends "${arm64_packages[@]}"
}

write_libyuv_pc() {
  mkdir -p "$ARM64_PKGCONFIG"
  cat > "$ARM64_PKGCONFIG/libyuv.pc" <<'EOF'
prefix=/usr
exec_prefix=/usr
libdir=/usr/lib/aarch64-linux-gnu
includedir=/usr/include

Name: libyuv
Description: YUV scaling and conversion library
Version: 0.0~git202401110
Libs: -L/usr/lib/aarch64-linux-gnu -lyuv
Cflags: -I/usr/include
EOF
}

install_rust() {
  export PATH="$HOME/.cargo/bin:$PATH"
  if ! command -v rustup >/dev/null 2>&1; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
    hash -r
  fi
  if ! rustup toolchain list | grep -q "^${RUST_VERSION}-x86_64-unknown-linux-gnu"; then
    rustup toolchain install "$RUST_VERSION" --profile minimal
  fi
  rustup target add "$TARGET" --toolchain "$RUST_VERSION"
  (cd "$REPO" && rustup override set "$RUST_VERSION")
}

configure_build_env() {
  export CARGO_NET_GIT_FETCH_WITH_CLI=true
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-L native=/usr/lib/aarch64-linux-gnu -L native=/usr/aarch64-linux-gnu/lib"

  export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
  export CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++
  export AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar
  export RANLIB_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ranlib

  export PKG_CONFIG_ALLOW_CROSS=1
  export PKG_CONFIG_PATH_aarch64_unknown_linux_gnu="$ARM64_PKGCONFIG:/usr/share/pkgconfig"
  export PKG_CONFIG_LIBDIR_aarch64_unknown_linux_gnu="$ARM64_PKGCONFIG:/usr/share/pkgconfig"
  export PKG_CONFIG_SYSROOT_DIR_aarch64_unknown_linux_gnu=/

  export BINDGEN_EXTRA_CLANG_ARGS="--target=aarch64-linux-gnu -I/usr/aarch64-linux-gnu/include -I/usr/include/aarch64-linux-gnu"
}

pkg_config_cross() {
  PKG_CONFIG_PATH="$ARM64_PKGCONFIG:/usr/share/pkgconfig" \
  PKG_CONFIG_LIBDIR="$ARM64_PKGCONFIG:/usr/share/pkgconfig" \
  PKG_CONFIG_SYSROOT_DIR=/ \
    pkg-config "$@"
}

verify_pkg_config() {
  local required=(
    aom vpx libyuv opus gstreamer-1.0 gstreamer-app-1.0 gstreamer-video-1.0
    gtk+-3.0 ayatana-appindicator3-0.1 dbus-1 alsa libpulse-simple x11 xext gl
    xcursor xxf86vm xft xinerama xi x11-xcb xmu xrandr xtst xrender xscrnsaver xt
    xcb-randr xcb-shape xcb-xfixes xfixes xkbcommon wayland-client
  )
  local missing=()
  for pc in "${required[@]}"; do
    if ! pkg_config_cross --exists "$pc"; then
      missing+=("$pc")
    fi
  done
  if ((${#missing[@]})); then
    printf 'missing pkg-config modules: %s\n' "${missing[*]}" >&2
    return 1
  fi
}

prepare_sources() {
  cd "$REPO"
  git submodule update --init --recursive libs/hbb_common
  sed -i 's/last\.is_none_or(|t| t\.elapsed() >= Duration::from_secs(1))/last.as_ref().map_or(true, |t| t.elapsed() >= Duration::from_secs(1))/' src/vpsdesk_channel_probe.rs
}

main() {
  ensure_multiarch
  install_packages
  write_libyuv_pc
  install_rust
  configure_build_env
  verify_pkg_config
  prepare_sources

  cd "$REPO"
  echo "rustc: $(rustc --version)"
  echo "cargo: $(cargo --version)"
  echo "linker: $CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER"
  echo "pkg-config libyuv: $(pkg_config_cross --modversion libyuv)"

  local started ended
  started=$(date +%s)
  if cargo build --release --no-default-features --features headless,linux-pkg-config --target aarch64-unknown-linux-gnu; then
    ended=$(date +%s)
    echo "build_seconds=$((ended-started))"
    ls -lh target/aarch64-unknown-linux-gnu/release/rustdesk
    stat -c 'binary_size_bytes=%s' target/aarch64-unknown-linux-gnu/release/rustdesk
    file target/aarch64-unknown-linux-gnu/release/rustdesk
  else
    ended=$(date +%s)
    echo "build_failed_after_seconds=$((ended-started))" >&2
    return 1
  fi
}

main "$@"

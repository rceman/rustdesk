# Headless observer build — slices A-C

Status: x86_64 WSL compile gate passes (2026-12-17); aarch64 headless release cross-build passes in fresh Ubuntu 24.04 WSL (2026-12-18, artifact sha256 `6480da67ba0beb3b7193e7c5c2bdad33fb6d482ce215fcbb25b0a2c694e2a39f`). Slice B/C adds the sciter-free observer bootstrap and latest-frame publication transport.

## Toolchain

```bash
cd /root/repos/rustdesk
rustup override set 1.75.0
rustc --version   # rustc 1.75.0 (82e1608df 2023-12-21)
```

## aarch64 cross toolchain (fresh WSL)

Use `./build-observer-local.sh` as root; it is the idempotent bootstrap and release-build entrypoint. The script:

- enables `arm64` multiarch, pins the normal Ubuntu archive/security sources to `amd64`, and adds the `ubuntu-ports` arm64 source;
- installs the host build tools, native `libssl-dev` (needed by host build-dependencies), `aarch64-linux-gnu` binutils/gcc/g++, and the arm64 development package set;
- the arm64 package set includes `libgstreamer-plugins-base1.0-dev:arm64`, which is required for the gstreamer app/video link inputs;
- initializes the `libs/hbb_common` submodule;
- installs rustup when absent, pins Rust 1.75.0, adds `aarch64-unknown-linux-gnu`, and writes the arm64 `libyuv.pc` shim;
- runs the release build with `--no-default-features --features headless,linux-pkg-config`.

The pkg-config environment is deliberately target-scoped:

```bash
export PKG_CONFIG_ALLOW_CROSS=1
export PKG_CONFIG_PATH_aarch64_unknown_linux_gnu=/usr/lib/aarch64-linux-gnu/pkgconfig:/usr/share/pkgconfig
export PKG_CONFIG_LIBDIR_aarch64_unknown_linux_gnu=/usr/lib/aarch64-linux-gnu/pkgconfig:/usr/share/pkgconfig
export PKG_CONFIG_SYSROOT_DIR_aarch64_unknown_linux_gnu=/
```

Do not export unscoped arm64 `PKG_CONFIG_PATH`/`PKG_CONFIG_LIBDIR` for the whole cargo build. `hbb_common` is also compiled as a host build-dependency through the openssl/native-tls chain; unscoped arm64 paths make that host probe pick arm64 openssl artifacts. The target-suffixed variables let x86_64 host dependencies use native pkg-config while aarch64 target dependencies use the arm64 multiarch sysroot.

The linker/compiler variables used by the script are:

```bash
export CARGO_NET_GIT_FETCH_WITH_CLI=true
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-L native=/usr/lib/aarch64-linux-gnu -L native=/usr/aarch64-linux-gnu/lib"
export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
export CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++
export AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar
export RANLIB_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ranlib
export BINDGEN_EXTRA_CLANG_ARGS="--target=aarch64-linux-gnu -I/usr/aarch64-linux-gnu/include -I/usr/include/aarch64-linux-gnu"
```

The canonical aarch64 release build command is:

```bash
cd /root/repos/rustdesk
cargo build --release --no-default-features --features headless,linux-pkg-config --target aarch64-unknown-linux-gnu
```

## x86_64 native compile-check dependencies

Use the system codec/X11 development packages through `linux-pkg-config`. Ubuntu's `libyuv-dev` installs the header and library but no pkg-config file, so create the local pkg-config shim once per host:

```bash
mkdir -p /tmp/rustdesk-headless-pkgconfig
cat > /tmp/rustdesk-headless-pkgconfig/libyuv.pc <<'EOF'
prefix=/usr
exec_prefix=/usr
libdir=/usr/lib/x86_64-linux-gnu
includedir=/usr/include

Name: libyuv
Description: YUV scaling and conversion library
Version: 0.0~git202401110
Libs: -L/usr/lib/x86_64-linux-gnu -lyuv
Cflags: -I/usr/include
EOF
```

Required system packages are the native x86_64 equivalents of the existing observer build dependencies; in particular `libyuv-dev`, `libvpx-dev`, `libaom-dev`, `libopus-dev`, GTK/X11/pulse/dbus development packages must be installed.

## Compile gate

```bash
cd /root/repos/rustdesk
export PKG_CONFIG_PATH=/tmp/rustdesk-headless-pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}
CARGO_NET_GIT_FETCH_WITH_CLI=true cargo check --no-default-features --features headless,linux-pkg-config
```

Verified result on x86_64 WSL:

```text
Finished dev [unoptimized + debuginfo] target(s) in 2.80s
errors=0
```

Warnings remain (mostly pre-existing dead-code warnings), but there are zero compile errors.

## Verifying sciter is absent

The dependency graph must not contain `sciter-rs`:

```bash
cd /root/repos/rustdesk
cargo tree --no-default-features --features headless,linux-pkg-config -e normal | grep -i sciter
```

Expected: no output (grep exits nonzero). The feature wiring also makes `headless` incompatible with both `flutter` and the explicit/default `sciter` feature; always use `--no-default-features` for headless because `sciter` remains in the legacy default feature set.

## Current runtime state

`cargo check` compiles the `rustdesk` binary in headless mode without compiling `src/ui.rs`, `src/ui/*`, or `vendor/rust-sciter`. The headless binary accepts:

```bash
rustdesk --connect <peer-id> [extra connection args...]
```

When `VPSDESK_CHANNEL_SOCKET` is present, the plaintext password is read from the first newline-terminated stdin line (never argv), using the same maximum-length/nonempty rules as the legacy Sciter fork path. The process constructs `Session<HeadlessHandler>`, applies the vpsdesk observer permission restrictions, calls `reconnect(false)` once, supervises the session thread, prints explicit `headless-status` JSON lines, and exits when the session ends. Password/2FA/consent/insecure-transport prompts are fatal statuses and are never auto-confirmed.

Decoded little-endian ARGB/BGRA pixel-buffer frames are copied into bounded latest-frame buffers and published to `${VPSDESK_OBSERVER_FRAME_DIR:-/run/vpsdesk-observer}` as `frame-<display>.bin` plus `frame-<display>.meta`. Files are written through temporary names and atomically renamed, with metadata renamed after the binary payload. Metadata keys are exactly `width`, `height`, `stride`, `frame_no`, `display`, `round`, `geometry_rev`, and `monotonic_ts` (`CLOCK_MONOTONIC` nanoseconds). No PNG/JPEG encoding happens in the rust hot path.

On this x86_64 WSL host the gstreamer arm64/amd64 development packages cannot be co-installed cleanly. If a full x86_64 link (not merely `cargo check`) complains about missing `-lgstvideo-1.0` or `-lgstapp-1.0`, use temporary local `.so` symlinks/pkg-config shims rather than removing the arm64 development package needed by the observer cross-build.

# Headless observer build — slices A-C

Status: x86_64 WSL compile gate passes (2026-12-17). Slice B/C adds the sciter-free observer bootstrap and latest-frame publication transport.

## Toolchain

```bash
cd /root/repos/rustdesk
rustup override set 1.75.0
rustc --version   # rustc 1.75.0 (82e1608df 2023-12-21)
```

## Native Linux dependencies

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

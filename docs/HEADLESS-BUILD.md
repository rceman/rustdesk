# Headless observer build — slice A

Status: x86_64 WSL compile gate passes (2026-12-17). This slice only proves the sciter-free compile. Bootstrap/connect logic is intentionally not implemented yet.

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

Warnings remain (mostly pre-existing dead-code warnings because the slice-A binary has no bootstrap), but there are zero compile errors.

## Verifying sciter is absent

The dependency graph must not contain `sciter-rs`:

```bash
cd /root/repos/rustdesk
cargo tree --no-default-features --features headless,linux-pkg-config -e normal | grep -i sciter
```

Expected: no output (grep exits nonzero). The feature wiring also makes `headless` incompatible with both `flutter` and the explicit/default `sciter` feature; always use `--no-default-features` for headless because `sciter` remains in the legacy default feature set.

## Current runtime state

`cargo check` compiles the `rustdesk` binary in headless mode without compiling `src/ui.rs`, `src/ui/*`, or `vendor/rust-sciter`. Running the binary currently prints:

```text
rustdesk headless observer bootstrap is not implemented yet (slice B)
```

and exits with code 2. This is deliberate: slice A is compile-only; observer `--connect` bootstrap, stdin password handling, session construction, tmpfs frame transport, and broker integration are slice B or later.

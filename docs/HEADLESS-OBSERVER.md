# Headless observer client — design contract (vpsdesk pivot 2026-12-17)

Status: APPROVED by owner. Replaces sciter/flutter UI for observer slots. Pure rust core, no UI libraries at all.

## Why

- sciter arm64 libsciter blob crashes inside proprietary tiscript engine (proven arm64-specific by x64-vs-arm64 probe discrimination, identical payload).
- flutter works on arm64 (legacy u3 uses it) but drags engine+build complexity for zero benefit: observer windows are never seen by a human.
- Headless eliminates entire crutch stack: Xvfb, gtk, sciter/flutter, xdotool, OCR state detection, screenshot pipeline, geometry mapping.

## Architecture (validated by astra consult, see headless-observer-v2-report.md)

- rustdesk core (`src/client.rs`) is UI-decoupled: connection/rendezvous/crypto/video/io_loop parameterized over `Interface` + session-level `InvokeUiSession` trait (50 methods, 47 on linux).
- New third implementation: `HeadlessHandler` next to `SciterHandler`/`FlutterHandler`.
- `Session<HeadlessHandler>` already implements `Interface`/`FileManager` for free.
- Bootstrap: intercept observer `--connect` in main.rs BEFORE `ui::start()`; replicate what remote.tis did: construct Session as in ui/remote.rs:792-831, set permissions explicitly, `lc.initialize(DEFAULT_CONN)`, `session.reconnect(false)` once (round+io_loop spawn). NO tiscript involved anywhere.
- Password: existing fork stdin read (ui.rs:148-172) moved into headless path, never argv.
- Explicitly disable: clipboard subscription, audio stream, OS autologin, resolution change, privacy mode, auto recording, permission dialogs auto-confirm. Wrong password/2FA/consent = explicit status + stop.
- Build: cargo feature `headless` EXCLUDING sciter — must compile+run with no DISPLAY, no Xvfb, no libsciter-gtk.so on system.

## Frame publication contract (client -> broker)

- `vpsdesk_present` (already fork-specific hook) fires per decoded frame when pixelbuffer=true. Headless impl: copy borrowed `ImageRgb` raw into bounded buffer, validate len/stride (`BGRA` byte order on little-endian arm64, stride 4*w at align=1), atomically publish frame+metadata, THEN return true. After successful publish call `p.presented()` then `p.canvas(...)` for same frame — do not wait for second frame.
- Transport MVP: latest-frame file on tmpfs with atomic rename (`/run/vpsdesk-observer/frame-<display>.bin` + `.meta` json: width/height/stride/frame_no/display/round/geometry_rev/monotonic_ts). Optimize to shm ring later if profiling demands.
- Broker (vps_desk python) gets new frame source `headless` replacing X11 locate()/window capture for observer slots. MUST verify frame belongs to current session round and freshness before AND after read; stale frames must never accept input. Legacy X11 path untouched.

## Input contract

- LabInput JSON (already in fork io_loop) stays — window/focus/XTest not needed. Input is NOT stateless: keep checks for peer keyboard permission, secure connection, packet validity, `mouse_ready()` (heartbeat <6s, canvas <750ms).
- Static-screen rule: on staleness block input, rate-limited `refresh_video` request, wait for fresh frame. Never refresh frame timestamps by timer. Preview coords translate to frame pixels honoring scale+display origin; negative coords rejected. Display switch resets readiness.

## Acceptance gates (in order)

1. First verified frame on arm64: one frame, pause, refresh, display switch, reconnect; stale frame rejects input. Est 1-3 days.
2. Working slot without X11: no DISPLAY/Xvfb/libsciter present at runtime; wrong-password and permission-revocation behavior verified. Est 5-10 days total.
3. Full GUI-dependency removal + multi-display + fleet load test. Est 2-3 weeks total.

## Risk ranking (astra)

- HIGH: broker frame-source freshness reconciliation.
- MEDIUM: desktop dependencies hiding in profile/config (handle_peer_info re-reads profile and save_config overrides in-memory policy — keep observer policy separate from saved config); sciter removal from build (Cargo.toml:91, keyboard.rs:6, client/file_trait.rs:38-44, ui_session_interface.rs:695).
- MEDIUM: arm64 CPU/RSS under multiple video threads.
- LOW: trait adapter itself, vanilla login.

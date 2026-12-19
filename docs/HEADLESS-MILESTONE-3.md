# Milestone-3 plan — multi-display, fleet load, full GUI-dependency removal

Status: DRAFT 2026-12-19 (planner). Milestones 1-2 DONE: first frame, working slots without X11, scenario+preview pipelines live (ce0bac6). Bake stable 11h+ at time of writing.

## Scope breakdown

### A. Multi-display support

Current state: frame contract already carries `display`/`geometry_rev`/per-display files (`frame-<display>.bin`); input contract resets readiness on display switch. Validated only single-display so far.

Work items:
1. Multi-monitor lab fixture: devw_lab currently single 1600x1200. Need second display on the lab Windows target (or a second lab target with multi-monitor) — investigate how rustdesk hbbs/lab is provisioned; adding a virtual display on Windows may need a driver-level hack (e.g. spacedesk/usbmmidd) — decide fixture approach first.
2. Verify rust side: frames for display 0/1 published to separate files; display switch resets input readiness (already coded per contract — needs live evidence).
3. Python broker: `HeadlessFrameSource` multi-display awareness — read correct display file, geometry union for coordinate translation, display-origin offsets (scale+origin per contract).
4. Compat adapter: `vm.window.rect` semantics under multi-display — full==union or per-display? Scenario calibration meaning? Decide+document.
5. Acceptance: input lands correctly on BOTH displays incl. nonzero origins; negative coords rejected; display switch during live input doesn't misplace clicks.

### B. Fleet load test

Current state: 2 observer slots (u1, u2) proven individually. Production target: fleet of slots on one VPS.

Work items:
1. Baseline metrics: arm64 CPU/RSS per observer client under video load (u1 is x86? — CHECK: lab is x86 linux containers; arm64 fleet hardware is the future target — measurement must specify arch).
2. Scale test: N parallel headless clients (start N=4, target N=8+) against lab target(s) on one host: CPU/RSS/frame-rate/freshness compliance per client.
3. tmpfs frame publication cost: measure copy overhead at fleet scale; decide whether shm ring optimization needed (contract already notes this).
4. Broker python under fleet load: preview writers + input fencing contention.
5. Acceptance: documented max slots per VPS hardware profile with evidence; degradation behavior honest.

### C. Full GUI-dependency removal

Current state: slim slots have no X11/xdotool/mss; legacy X11 path remains in code for u3 (production, flutter path) — intentional.

Work items:
1. Inventory residual GUI deps in slim image and headless binary (ldd scan; gtk/sciter/flutter absence proof — partially done in slim-image-report).
2. u3 migration decision: OWNER ORDER REQUIRED. When ordered: migrate u3 (Anton work-pc production) to slim+headless, then legacy X11 path becomes dead code.
3. After u3 migration: delete legacy X11 path (frame_ops/window_ops xdotool implementations, xfce references in fat images, OCR bridge if obsoleted) — "vse liwnee virezatj" per owner canon. Keep deletion in a single reversible commit series.
4. Fat images final removal from VPS registry → disk target 20% re-evaluation.

## Sequencing proposal

A and B are parallelizable (different workers). C-blocked-on-owner for u3; C.1 inventory can start anytime. Est per original astra contract: 2-3 weeks total for all of milestone-3.

## Open questions for owner/astra

- Multi-monitor fixture approach on Windows lab (driver hack vs second machine)?
- Fleet target hardware: x86 VPS fleet or arm64 fleet? Affects where load test runs.
- u3 migration timing.

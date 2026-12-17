use std::{
    env,
    os::unix::net::UnixDatagram,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub(crate) fn lab_mouse_requested() -> bool {
    env::var_os("VPSDESK_CHANNEL_SOCKET").is_some()
        && env::var_os("VPSDESK_CHANNEL_NONCE").is_some()
        && matches!(
            env::var("VPSDESK_LAB_MODE").ok().as_deref(),
            Some("mouse-only" | "control-v1")
        )
}

pub(crate) fn lab_keyboard_requested() -> bool {
    env::var_os("VPSDESK_CHANNEL_SOCKET").is_some()
        && env::var_os("VPSDESK_CHANNEL_NONCE").is_some()
        && env::var("VPSDESK_LAB_MODE").ok().as_deref() == Some("control-v1")
}

pub(crate) fn lab_keyboard_packet(event: &hbb_common::message_proto::KeyEvent) -> bool {
    use hbb_common::message_proto::{key_event, ControlKey};
    match &event.union {
        Some(key_event::Union::Chr(code)) => *code != 0,
        Some(key_event::Union::Unicode(code)) => *code != 0,
        Some(key_event::Union::Seq(seq)) => !seq.is_empty() && seq.len() <= 16,
        Some(key_event::Union::ControlKey(ck)) => !matches!(
            ck.enum_value(),
            Ok(ControlKey::Unknown | ControlKey::CtrlAltDel | ControlKey::LockScreen) | Err(_)
        ),
        _ => false,
    }
}

pub(crate) fn lab_mouse_packet(event: &hbb_common::message_proto::MouseEvent) -> bool {
    use crate::common::input::{
        MOUSE_BUTTON_LEFT, MOUSE_BUTTON_RIGHT, MOUSE_TYPE_DOWN, MOUSE_TYPE_MOVE, MOUSE_TYPE_UP,
        MOUSE_TYPE_WHEEL,
    };
    if !event.modifiers.is_empty() {
        return false;
    }
    if event.mask == MOUSE_TYPE_MOVE {
        return (0..=9999).contains(&event.x) && (0..=9999).contains(&event.y);
    }
    if event.mask == MOUSE_TYPE_WHEEL {
        return event.x == 0 && event.y != 0 && (-10..=10).contains(&event.y);
    }
    event.x == 0
        && event.y == 0
        && [MOUSE_BUTTON_LEFT, MOUSE_BUTTON_RIGHT].iter().any(|btn| {
            [MOUSE_TYPE_DOWN, MOUSE_TYPE_UP]
                .iter()
                .any(|kind| event.mask == ((btn << 3) | *kind))
        })
}

/// Whether the owner channel may bind on this connection. The owner-injected
/// handshake (socket+nonce envs) permits binding on any secured default
/// session: `pk` is only a UI fingerprint hint and is absent for
/// password-authenticated peers, so it must not gate the probe. Without the
/// owner handshake the strict secured-session + peer-key rule is preserved.
pub(crate) fn bind_permitted(owner_channel: bool, is_secured: bool, has_peer_key: bool) -> bool {
    is_secured && (has_peer_key || owner_channel)
}

pub(crate) fn monotonic_ns() -> Option<u64> {
    use hbb_common::libc::{clock_gettime, timespec, CLOCK_MONOTONIC};
    let mut ts = timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { clock_gettime(CLOCK_MONOTONIC, &mut ts) } != 0 {
        return None;
    }
    u64::try_from(ts.tv_sec)
        .ok()?
        .checked_mul(1_000_000_000)?
        .checked_add(u64::try_from(ts.tv_nsec).ok()?)
}

#[derive(Clone)]
pub(crate) struct ChannelProbe(Arc<Inner>);
struct Inner {
    socket: UnixDatagram,
    prefix: String,
    round: u32,
    enabled: AtomicBool,
    presented: AtomicBool,
    last_heartbeat: Mutex<Option<Instant>>,
    canvas: Mutex<Option<(u64, [i32; 4], Instant)>>,
}
impl ChannelProbe {
    pub(crate) fn open(peer: &str, round: u32) -> Option<Self> {
        let Some(path) = env::var_os("VPSDESK_CHANNEL_SOCKET") else {
            eprintln!("vpsdesk-channel probe open: VPSDESK_CHANNEL_SOCKET unset");
            return None;
        };
        let Some(nonce) = env::var("VPSDESK_CHANNEL_NONCE").ok() else {
            eprintln!("vpsdesk-channel probe open: VPSDESK_CHANNEL_NONCE unset");
            return None;
        };
        if round == 0
            || !(6..=16).contains(&peer.len())
            || !peer.bytes().all(|b| b.is_ascii_digit())
            || nonce.len() != 32
            || !nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            eprintln!(
                "vpsdesk-channel probe rejected round={} peer_len={} peer_digits={} nonce_len={}",
                round,
                peer.len(),
                peer.bytes().all(|b| b.is_ascii_digit()),
                nonce.len()
            );
            return None;
        }
        let socket = match UnixDatagram::unbound() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("vpsdesk-channel probe unbound failed: {e}");
                return None;
            }
        };
        if let Err(e) = socket.set_nonblocking(true) {
            eprintln!("vpsdesk-channel probe set_nonblocking failed: {e}");
            return None;
        }
        if let Err(e) = socket.connect(path.as_os_str()) {
            eprintln!("vpsdesk-channel probe connect failed path={path:?} error={e}");
            return None;
        }
        eprintln!("vpsdesk-channel probe connect ok path={path:?}");
        Some(Self(Arc::new(Inner {
            socket,
            prefix: format!("1 {nonce} {peer} {round}"),
            round,
            enabled: AtomicBool::new(true),
            presented: AtomicBool::new(false),
            last_heartbeat: Mutex::new(None),
            canvas: Mutex::new(None),
        })))
    }
    pub(crate) fn round(&self) -> u32 {
        self.0.round
    }

    fn emit(&self, state: &str) -> bool {
        let Some(ns) = monotonic_ns() else {
            return false;
        };
        self.0
            .socket
            .send(format!("{} {state} {ns}", self.0.prefix).as_bytes())
            .is_ok()
    }
    pub(crate) fn login(&self) {
        if !self.emit("secure_login") {
            self.0.enabled.store(false, Ordering::Release);
        }
    }
    pub(crate) fn presented(&self) {
        if self.0.enabled.load(Ordering::Acquire)
            && self
                .0
                .presented
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            && !self.emit("first_presented")
        {
            self.0.presented.store(false, Ordering::Release);
        }
    }
    pub(crate) fn heartbeat(&self) {
        if !self.0.enabled.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut last) = self.0.last_heartbeat.try_lock() else {
            return;
        };
        if last.as_ref().map_or(true, |t| t.elapsed() >= Duration::from_secs(1)) && self.emit("peer_heartbeat")
        {
            *last = Some(Instant::now());
        }
    }
    pub(crate) fn canvas(&self, rect: [i32; 4]) {
        if !self.0.enabled.load(Ordering::Acquire)
            || !self.0.presented.load(Ordering::Acquire)
        {
            return;
        }
        let rect = Self::normalized_canvas_rect(rect);
        let Ok(mut previous) = self.0.canvas.try_lock() else {
            return;
        };
        let revision = match *previous {
            None => 1,
            Some((rev, prev, _)) if prev == rect => rev,
            Some((rev, _, _)) => {
                let Some(next) = rev.checked_add(1) else { return; };
                next
            }
        };
        *previous = Some((revision, rect, Instant::now()));
        drop(previous);
        self.emit_canvas(rect, revision);
    }

    fn normalized_canvas_rect(mut rect: [i32; 4]) -> [i32; 4] {
        if rect.iter().any(|v| !(0..=9999).contains(v)) || rect[2] == 0 || rect[3] == 0 {
            rect = [0; 4];
        }
        rect
    }

    fn publish_canvas(&self, rect: [i32; 4], revision: u64) {
        if !self.0.enabled.load(Ordering::Acquire)
            || !self.0.presented.load(Ordering::Acquire)
            || revision == 0
        {
            return;
        }
        let rect = Self::normalized_canvas_rect(rect);
        let Ok(mut previous) = self.0.canvas.try_lock() else {
            return;
        };
        *previous = Some((revision, rect, Instant::now()));
        drop(previous);
        self.emit_canvas(rect, revision);
    }

    fn emit_canvas(&self, rect: [i32; 4], revision: u64) {
        let Some(ns) = monotonic_ns() else { return; };
        let [x, y, w, h] = rect;
        let _ = self.0.socket.send(
            format!("{} canvas {ns} {revision} {x} {y} {w} {h}", self.0.prefix).as_bytes(),
        );
    }

    pub(crate) fn canvas_with_revision(&self, rect: [i32; 4], revision: u64) {
        self.publish_canvas(rect, revision);
    }
    pub(crate) fn mouse_ready(&self) -> bool {
        if !self.0.enabled.load(Ordering::Acquire) || !self.0.presented.load(Ordering::Acquire) {
            return false;
        }
        let Ok(heartbeat) = self.0.last_heartbeat.try_lock() else { return false; };
        if !heartbeat.is_some_and(|t| t.elapsed() < Duration::from_secs(6)) {
            return false;
        }
        let Ok(canvas) = self.0.canvas.try_lock() else { return false; };
        canvas.is_some_and(|(_, rect, sampled)| rect != [0; 4] && sampled.elapsed() < Duration::from_millis(750))
    }
    pub(crate) fn end(&self) {
        if self.0.enabled.swap(false, Ordering::AcqRel) {
            self.emit("ended");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn emits_ordered_events_once() {
        let dir = env::temp_dir().join(format!("vpsdesk-probe-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join("probe.sock");
        let server = UnixDatagram::bind(&path).unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let nonce = "a".repeat(32);
        env::set_var("VPSDESK_CHANNEL_SOCKET", &path);
        env::set_var("VPSDESK_CHANNEL_NONCE", &nonce);

        let probe = ChannelProbe::open("987654321", 3).expect("valid probe");
        probe.login();
        probe.canvas([1, 2, 640, 480]);
        probe.presented();
        probe.presented();
        probe.heartbeat();
        probe.heartbeat();
        assert!(!probe.mouse_ready());
        probe.canvas([1, 2, 640, 480]);
        assert!(probe.mouse_ready());
        probe.canvas([1, 2, 640, 480]);
        probe.canvas([0; 4]);
        assert!(!probe.mouse_ready());
        probe.end();
        probe.end();

        let mut buf = [0u8; 256];
        let mut events = Vec::new();
        let mut last_ns = 0u64;
        for _ in 0..7 {
            let n = server.recv(&mut buf).unwrap();
            let msg = std::str::from_utf8(&buf[..n]).unwrap();
            let f: Vec<&str> = msg.split(' ').collect();
            assert_eq!(f[0], "1");
            assert_eq!(f[1], nonce);
            assert_eq!(f[2], "987654321");
            assert_eq!(f[3], "3");
            let ns: u64 = f[5].parse().unwrap();
            assert!(ns > 0 && ns > last_ns);
            last_ns = ns;
            if f[4] == "canvas" {
                assert_eq!(f.len(), 11);
                let expected = match events.len() {
                    3 | 4 => ["1", "1", "2", "640", "480"],
                    5 => ["2", "0", "0", "0", "0"],
                    _ => panic!("unexpected canvas position"),
                };
                assert_eq!(&f[6..], &expected);
            } else {
                assert_eq!(f.len(), 6);
            }
            events.push(f[4].to_string());
        }
        assert_eq!(
            events,
            [
                "secure_login",
                "first_presented",
                "peer_heartbeat",
                "canvas",
                "canvas",
                "canvas",
                "ended"
            ]
        );
        let n = server.recv(&mut buf);
        assert!(n.is_err(), "no extra event expected");

        env::set_var("VPSDESK_CHANNEL_NONCE", "zz");
        assert!(ChannelProbe::open("987654321", 3).is_none());
        env::set_var("VPSDESK_CHANNEL_NONCE", &nonce);
        assert!(ChannelProbe::open("12ab!", 3).is_none());
        assert!(ChannelProbe::open("987654321", 0).is_none());
        env::remove_var("VPSDESK_CHANNEL_SOCKET");
        env::remove_var("VPSDESK_CHANNEL_NONCE");
        assert!(ChannelProbe::open("987654321", 3).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bind_permitted_needs_secured_session_and_owner_or_peer_key() {
        // Password-authenticated peer: pk absent, owner handshake present.
        assert!(bind_permitted(true, true, false));
        // No owner handshake: strict peer-key rule preserved.
        assert!(bind_permitted(false, true, true));
        assert!(!bind_permitted(false, true, false));
        // Never on an unsecured transport, owner or not.
        assert!(!bind_permitted(true, false, true));
        assert!(!bind_permitted(true, false, false));
        assert!(!bind_permitted(false, false, false));
    }

    #[test]
    fn lab_keyboard_packets_accept_safe_keys_only() {
        use hbb_common::message_proto::{ControlKey, KeyEvent};
        let mut evt = KeyEvent::new();
        assert!(!lab_keyboard_packet(&evt));
        evt.set_chr(38);
        assert!(lab_keyboard_packet(&evt));
        evt.set_unicode(0x00e9);
        assert!(lab_keyboard_packet(&evt));
        evt.set_seq("😀".to_string());
        assert!(lab_keyboard_packet(&evt));
        evt.set_seq("".to_string());
        assert!(!lab_keyboard_packet(&evt));
        evt.set_seq("x".repeat(17));
        assert!(!lab_keyboard_packet(&evt));
        evt.set_control_key(ControlKey::Return);
        assert!(lab_keyboard_packet(&evt));
        evt.set_control_key(ControlKey::Unknown);
        assert!(!lab_keyboard_packet(&evt));
        evt.set_control_key(ControlKey::CtrlAltDel);
        assert!(!lab_keyboard_packet(&evt));
        evt.set_control_key(ControlKey::LockScreen);
        assert!(!lab_keyboard_packet(&evt));
    }

    #[test]
    fn lab_mouse_packets_accept_move_left_right_and_wheel_only() {
        use crate::common::input::*;
        use hbb_common::message_proto::{ControlKey, MouseEvent};
        let mut event = MouseEvent { x: 12, y: 30, ..Default::default() };
        assert!(lab_mouse_packet(&event));
        event.x = -1;
        assert!(!lab_mouse_packet(&event));
        event.x = 12;
        event.modifiers.push(ControlKey::Control.into());
        assert!(!lab_mouse_packet(&event));
        event.modifiers.clear();
        event.mask = MOUSE_TYPE_WHEEL;
        event.x = 0;
        event.y = 0;
        assert!(!lab_mouse_packet(&event));
        event.y = -1;
        assert!(lab_mouse_packet(&event));
        event.y = 1;
        assert!(lab_mouse_packet(&event));
        event.x = 1;
        assert!(!lab_mouse_packet(&event));
        event.x = 0;
        event.y = 11;
        assert!(!lab_mouse_packet(&event));
        event.y = 0;
        for kind in [MOUSE_TYPE_DOWN, MOUSE_TYPE_UP] {
            event.mask = (MOUSE_BUTTON_LEFT << 3) | kind;
            assert!(lab_mouse_packet(&event));
            event.mask = (MOUSE_BUTTON_RIGHT << 3) | kind;
            assert!(lab_mouse_packet(&event));
            event.mask = (MOUSE_BUTTON_WHEEL << 3) | kind;
            assert!(!lab_mouse_packet(&event));
        }
    }
}

#[cfg(all(target_os = "linux", not(feature = "flutter")))]
pub(crate) struct LabInput {
    socket: hbb_common::tokio::net::UnixDatagram,
}

#[cfg(all(target_os = "linux", not(feature = "flutter")))]
impl LabInput {
    pub(crate) fn bind(channel_path: &std::ffi::OsStr) -> Option<Self> {
        use std::os::unix::fs::PermissionsExt;
        let path = std::path::Path::new(channel_path).parent()?.join("lab-input.sock");
        let _ = std::fs::remove_file(&path);
        let socket = std::os::unix::net::UnixDatagram::bind(&path).ok()?;
        socket.set_nonblocking(true).ok()?;
        let socket = hbb_common::tokio::net::UnixDatagram::from_std(socket).ok()?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777));
        eprintln!("vpsdesk-lab-input bound={}", path.display());
        Some(Self { socket })
    }

    pub(crate) async fn recv(&self, buf: &mut [u8]) -> Option<usize> {
        self.socket.recv(buf).await.ok()
    }
}

use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, RwLock,
    },
    thread,
    time::{Duration, Instant},
};

use hbb_common::{log, message_proto::*, rendezvous_proto::ConnType};

use crate::{
    client::QualityStatus,
    ui_session_interface::{InvokeUiSession, Session},
};

const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const MAX_FRAME_DISPLAYS: usize = 4;
const MAX_EVENTS: usize = 256;

#[derive(Clone, Default)]
pub struct HeadlessHandler {
    state: Arc<HeadlessState>,
}

#[derive(Default)]
struct HeadlessState {
    frames: RwLock<HashMap<usize, Arc<HeadlessFrame>>>,
    frame_counter: AtomicU64,
    probe: Mutex<Option<crate::vpsdesk_channel_probe::ChannelProbe>>,
    displays: RwLock<Vec<DisplayInfo>>,
    current_display: RwLock<i32>,
    geometry: RwLock<Option<HeadlessGeometry>>,
    geometry_revision: AtomicU64,
    peer_info: RwLock<Option<PeerInfo>>,
    cursor_data: RwLock<Option<CursorData>>,
    cursor_id: RwLock<Option<String>>,
    cursor_position: RwLock<Option<CursorPosition>>,
    permissions: RwLock<HashMap<String, bool>>,
    quality: RwLock<HeadlessQuality>,
    connection: RwLock<HeadlessConnection>,
    fingerprint: RwLock<Option<String>>,
    platform_additions: RwLock<Option<String>>,
    windows_sessions: RwLock<Vec<WindowsSession>>,
    msgbox: RwLock<Option<HeadlessMsgbox>>,
    block_input: RwLock<bool>,
    portable_service_running: RwLock<bool>,
    record_status: RwLock<bool>,
    events: Mutex<VecDeque<HeadlessEvent>>,
}

pub struct HeadlessFrame {
    pub display: usize,
    pub frame_no: u64,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub format: scrap::ImageFormat,
    pub raw: Vec<u8>,
    pub published_at: Instant,
    pub round: u64,
    pub geometry_rev: u64,
    pub monotonic_ts: u64,
}

#[derive(Clone, Copy)]
struct PublishedFrameInfo {
    width: i32,
    height: i32,
    geometry_rev: u64,
}

#[derive(Clone, Debug)]
pub enum HeadlessEvent {
    Connected { conn_type: String },
    ConnectionType {
        is_secured: bool,
        direct: bool,
        stream_type: String,
    },
    PermissionChanged { name: String, value: bool },
    Msgbox {
        msgtype: String,
        title: String,
        text: String,
        link: String,
        retry: bool,
    },
    MsgboxCancelled { tag: String },
    FramePublished {
        display: usize,
        frame_no: u64,
        width: usize,
        height: usize,
        stride: usize,
    },
    DisplayChanged { display: i32 },
    DisplaysChanged { count: usize },
    GeometryChanged { revision: u64 },
    PeerInfoChanged,
    PrivacyModeChanged,
}

#[derive(Clone, Debug, Default)]
struct HeadlessGeometry {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    cursor_embedded: bool,
    scale: f64,
}

#[derive(Clone, Debug, Default)]
struct HeadlessQuality {
    speed: Option<String>,
    fps: HashMap<usize, i32>,
    delay: Option<i32>,
    target_bitrate: Option<i32>,
    codec_format: Option<String>,
    chroma: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct HeadlessConnection {
    conn_type: Option<String>,
    is_secured: bool,
    direct: bool,
    stream_type: String,
}

#[derive(Clone, Debug)]
struct HeadlessMsgbox {
    msgtype: String,
    title: String,
    text: String,
    link: String,
    retry: bool,
}

impl HeadlessHandler {
    pub fn latest_frame(&self, display: usize) -> Option<Arc<HeadlessFrame>> {
        self.state.frames.read().unwrap().get(&display).cloned()
    }

    pub fn frame_count(&self) -> usize {
        self.state.frames.read().unwrap().len()
    }

    pub fn geometry_revision(&self) -> u64 {
        self.state.geometry_revision.load(Ordering::SeqCst)
    }

    pub fn drain_events(&self) -> Vec<HeadlessEvent> {
        std::mem::take(&mut *self.state.events.lock().unwrap())
            .into_iter()
            .collect()
    }

    fn push_event(&self, event: HeadlessEvent) {
        let mut events = self.state.events.lock().unwrap();
        if events.len() >= MAX_EVENTS {
            events.pop_front();
        }
        events.push_back(event);
    }

    fn bump_geometry_revision(&self) -> u64 {
        self.state.geometry_revision.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn publish_frame(
        &self,
        display: usize,
        rgba: &mut scrap::ImageRgb,
    ) -> Option<PublishedFrameInfo> {
        #[cfg(target_endian = "little")]
        let format_ok = matches!(rgba.fmt, scrap::ImageFormat::ARGB);
        #[cfg(not(target_endian = "little"))]
        let format_ok = false;
        if !format_ok {
            log::error!(
                "headless frame rejected: unsupported pixel format {:?}; need little-endian BGRA/ARGB",
                rgba.fmt
            );
            return None;
        }
        if rgba.w == 0 || rgba.h == 0 || rgba.w > 16384 || rgba.h > 16384 {
            log::error!(
                "headless frame rejected: invalid dimensions {}x{}",
                rgba.w,
                rgba.h
            );
            return None;
        }
        if rgba.align != 1 {
            log::error!(
                "headless frame rejected: invalid stride alignment {}; need align=1",
                rgba.align
            );
            return None;
        }
        let stride = rgba.w.checked_mul(4)?;
        let expected_len = stride.checked_mul(rgba.h)?;
        if expected_len == 0 || expected_len > MAX_FRAME_BYTES {
            log::error!(
                "headless frame rejected: byte length {} exceeds bound {}",
                expected_len,
                MAX_FRAME_BYTES
            );
            return None;
        }
        if rgba.raw.len() != expected_len {
            log::error!(
                "headless frame rejected: raw length {} expected {} ({}x{}, stride {})",
                rgba.raw.len(),
                expected_len,
                rgba.w,
                rgba.h,
                stride
            );
            return None;
        }
        {
            let frames = self.state.frames.read().unwrap();
            if frames.len() >= MAX_FRAME_DISPLAYS && !frames.contains_key(&display) {
                log::error!(
                    "headless frame rejected: display {} exceeds bounded display count {}",
                    display,
                    MAX_FRAME_DISPLAYS
                );
                return None;
            }
        }

        let raw = rgba.raw.clone();
        let frame_no = self.state.frame_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let round = self
            .state
            .probe
            .lock()
            .unwrap()
            .as_ref()
            .map(|probe| probe.round() as u64)
            .unwrap_or(1);
        let dimensions_changed = self
            .state
            .frames
            .read()
            .unwrap()
            .get(&display)
            .map(|frame| {
                frame.width != rgba.w || frame.height != rgba.h || frame.stride != stride
            })
            .unwrap_or(false);
        let mut geometry_rev = self.geometry_revision();
        if geometry_rev == 0 || dimensions_changed {
            geometry_rev = self.bump_geometry_revision();
        }
        let Some(monotonic_ts) = crate::vpsdesk_channel_probe::monotonic_ns() else {
            log::error!("headless frame rejected: CLOCK_MONOTONIC read failed");
            return None;
        };

        let dir = observer_frame_dir();
        if let Err(err) = fs::create_dir_all(&dir) {
            log::error!(
                "headless frame rejected: cannot create frame dir {}: {}",
                dir.display(),
                err
            );
            return None;
        }
        let bin_path = dir.join(format!("frame-{display}.bin"));
        let meta_path = dir.join(format!("frame-{display}.meta"));
        if let Err(err) = atomic_write(&bin_path, &raw, frame_no) {
            log::error!(
                "headless frame rejected: binary publish {} failed: {}",
                bin_path.display(),
                err
            );
            return None;
        }
        let meta = format!(
            "{{\"width\":{},\"height\":{},\"stride\":{},\"frame_no\":{},\"display\":{},\"round\":{},\"geometry_rev\":{},\"monotonic_ts\":{}}}",
            rgba.w,
            rgba.h,
            stride,
            frame_no,
            display,
            round,
            geometry_rev,
            monotonic_ts
        );
        if let Err(err) = atomic_write(&meta_path, meta.as_bytes(), frame_no) {
            let _ = fs::remove_file(&bin_path);
            log::error!(
                "headless frame rejected: metadata publish {} failed: {}",
                meta_path.display(),
                err
            );
            return None;
        }

        let frame = Arc::new(HeadlessFrame {
            display,
            frame_no,
            width: rgba.w,
            height: rgba.h,
            stride,
            format: rgba.fmt,
            raw,
            published_at: Instant::now(),
            round,
            geometry_rev,
            monotonic_ts,
        });
        self.state.frames.write().unwrap().insert(display, frame);
        self.push_event(HeadlessEvent::FramePublished {
            display,
            frame_no,
            width: rgba.w,
            height: rgba.h,
            stride,
        });
        Some(PublishedFrameInfo {
            width: rgba.w as i32,
            height: rgba.h as i32,
            geometry_rev,
        })
    }

}

impl InvokeUiSession for HeadlessHandler {
    fn set_cursor_data(&self, cd: CursorData) {
        *self.state.cursor_data.write().unwrap() = Some(cd);
    }

    fn set_cursor_id(&self, id: String) {
        *self.state.cursor_id.write().unwrap() = Some(id);
    }

    fn set_cursor_position(&self, cp: CursorPosition) {
        *self.state.cursor_position.write().unwrap() = Some(cp);
    }

    fn set_display(&self, x: i32, y: i32, w: i32, h: i32, cursor_embedded: bool, scale: f64) {
        *self.state.geometry.write().unwrap() = Some(HeadlessGeometry {
            x,
            y,
            width: w,
            height: h,
            cursor_embedded,
            scale,
        });
        let revision = self.bump_geometry_revision();
        self.push_event(HeadlessEvent::GeometryChanged { revision });
    }

    fn switch_display(&self, display: &SwitchDisplay) {
        *self.state.current_display.write().unwrap() = display.display;
        if display.display >= 0 {
            self.state
                .frames
                .write()
                .unwrap()
                .remove(&(display.display as usize));
        }
        let revision = self.bump_geometry_revision();
        if let Some(probe) = self.state.probe.lock().unwrap().as_ref() {
            probe.canvas_with_revision([0; 4], revision);
        }
        self.push_event(HeadlessEvent::DisplayChanged {
            display: display.display,
        });
    }

    fn set_peer_info(&self, peer_info: &PeerInfo) {
        *self.state.displays.write().unwrap() = peer_info.displays.clone();
        *self.state.current_display.write().unwrap() = peer_info.current_display;
        *self.state.peer_info.write().unwrap() = Some(peer_info.clone());
        self.bump_geometry_revision();
        self.push_event(HeadlessEvent::PeerInfoChanged);
    }

    fn set_displays(&self, displays: &Vec<DisplayInfo>) {
        let count = displays.len();
        *self.state.displays.write().unwrap() = displays.clone();
        self.bump_geometry_revision();
        self.push_event(HeadlessEvent::DisplaysChanged { count });
    }

    fn set_platform_additions(&self, data: &str) {
        *self.state.platform_additions.write().unwrap() = Some(data.to_owned());
    }

    fn on_connected(&self, conn_type: ConnType) {
        let conn_type = format!("{:?}", conn_type);
        self.state.connection.write().unwrap().conn_type = Some(conn_type.clone());
        self.push_event(HeadlessEvent::Connected { conn_type });
    }

    fn update_privacy_mode(&self) {
        self.push_event(HeadlessEvent::PrivacyModeChanged);
    }

    fn set_permission(&self, name: &str, value: bool) {
        self.state
            .permissions
            .write()
            .unwrap()
            .insert(name.to_owned(), value);
        self.push_event(HeadlessEvent::PermissionChanged {
            name: name.to_owned(),
            value,
        });
    }

    fn close_success(&self) {}

    fn update_quality_status(&self, qs: QualityStatus) {
        *self.state.quality.write().unwrap() = HeadlessQuality {
            speed: qs.speed,
            fps: qs.fps,
            delay: qs.delay,
            target_bitrate: qs.target_bitrate,
            codec_format: qs.codec_format.map(|v| v.to_string()),
            chroma: qs.chroma,
        };
    }

    fn set_connection_type(&self, is_secured: bool, direct: bool, stream_type: &str) {
        let mut connection = self.state.connection.write().unwrap();
        connection.is_secured = is_secured;
        connection.direct = direct;
        connection.stream_type = stream_type.to_owned();
        drop(connection);
        self.push_event(HeadlessEvent::ConnectionType {
            is_secured,
            direct,
            stream_type: stream_type.to_owned(),
        });
    }

    fn set_fingerprint(&self, fingerprint: String) {
        *self.state.fingerprint.write().unwrap() = Some(fingerprint);
    }

    fn job_error(&self, _id: i32, _err: String, _file_num: i32) {}

    fn job_done(&self, _id: i32, _file_num: i32) {}

    fn clear_all_jobs(&self) {}

    fn new_message(&self, _msg: String) {}

    fn update_transfer_list(&self) {}

    fn load_last_job(&self, _cnt: i32, _job_json: &str, _auto_start: bool) {}

    fn update_folder_files(
        &self,
        _id: i32,
        _entries: &Vec<FileEntry>,
        _path: String,
        _is_local: bool,
        _only_count: bool,
    ) {
    }

    fn confirm_delete_files(&self, _id: i32, _i: i32, _name: String) {}

    fn override_file_confirm(
        &self,
        _id: i32,
        _file_num: i32,
        _to: String,
        _is_upload: bool,
        _is_identical: bool,
    ) {
    }

    fn update_block_input_state(&self, on: bool) {
        *self.state.block_input.write().unwrap() = on;
    }

    fn job_progress(&self, _id: i32, _file_num: i32, _speed: f64, _finished_size: f64) {}

    fn adapt_size(&self) {}

    fn on_rgba(&self, display: usize, rgba: &mut scrap::ImageRgb) {
        self.publish_frame(display, rgba);
    }

    fn vpsdesk_present(&self, display: usize, rgba: &mut scrap::ImageRgb) -> bool {
        let Some(published) = self.publish_frame(display, rgba) else {
            return false;
        };
        let probe = self.state.probe.lock().unwrap().clone();
        if let Some(probe) = probe {
            probe.presented();
            probe.canvas_with_revision(
                [0, 0, published.width, published.height],
                published.geometry_rev,
            );
        }
        true
    }

    fn vpsdesk_bind_probe(&self, probe: crate::vpsdesk_channel_probe::ChannelProbe) {
        *self.state.probe.lock().unwrap() = Some(probe);
    }

    fn msgbox(&self, msgtype: &str, title: &str, text: &str, link: &str, retry: bool) {
        *self.state.msgbox.write().unwrap() = Some(HeadlessMsgbox {
            msgtype: msgtype.to_owned(),
            title: title.to_owned(),
            text: text.to_owned(),
            link: link.to_owned(),
            retry,
        });
        self.push_event(HeadlessEvent::Msgbox {
            msgtype: msgtype.to_owned(),
            title: title.to_owned(),
            text: text.to_owned(),
            link: link.to_owned(),
            retry,
        });
    }

    fn cancel_msgbox(&self, tag: &str) {
        let mut msgbox = self.state.msgbox.write().unwrap();
        if msgbox.as_ref().is_some_and(|m| m.msgtype == tag) {
            *msgbox = None;
        }
        drop(msgbox);
        self.push_event(HeadlessEvent::MsgboxCancelled {
            tag: tag.to_owned(),
        });
    }

    fn switch_back(&self, _id: &str) {}

    fn portable_service_running(&self, running: bool) {
        *self.state.portable_service_running.write().unwrap() = running;
    }

    fn on_voice_call_started(&self) {}

    fn on_voice_call_closed(&self, _reason: &str) {}

    fn on_voice_call_waiting(&self) {}

    fn on_voice_call_incoming(&self) {}

    fn get_rgba(&self, _display: usize) -> *const u8 {
        std::ptr::null()
    }

    fn next_rgba(&self, _display: usize) {}

    fn set_multiple_windows_session(&self, sessions: Vec<WindowsSession>) {
        *self.state.windows_sessions.write().unwrap() = sessions;
    }

    fn set_current_display(&self, disp_idx: i32) {
        *self.state.current_display.write().unwrap() = disp_idx;
        let revision = self.bump_geometry_revision();
        if let Some(probe) = self.state.probe.lock().unwrap().as_ref() {
            probe.canvas_with_revision([0; 4], revision);
        }
        self.push_event(HeadlessEvent::DisplayChanged { display: disp_idx });
    }

    fn update_record_status(&self, start: bool) {
        *self.state.record_status.write().unwrap() = start;
    }

    fn update_empty_dirs(&self, _res: ReadEmptyDirsResponse) {}

    fn printer_request(&self, _id: i32, _path: String) {}

    fn handle_screenshot_resp(&self, _sid: String, _msg: String) {}

    fn handle_terminal_response(&self, _response: TerminalResponse) {}
}


fn observer_frame_dir() -> PathBuf {
    std::env::var_os("VPSDESK_OBSERVER_FRAME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/vpsdesk-observer"))
}

fn atomic_write(path: &Path, bytes: &[u8], tag: u64) -> std::io::Result<()> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("frame");
    let tmp = path.with_file_name(format!(
        ".{}.tmp-{}-{}",
        file_name,
        std::process::id(),
        tag
    ));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        drop(file);
        fs::rename(&tmp, path)?;
        Ok::<(), std::io::Error>(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn read_observer_password() -> Result<String, &'static str> {
    let mut line = String::new();
    let mut reader = std::io::BufReader::new(std::io::Read::take(
        std::io::stdin().lock(),
        1025,
    ));
    if std::io::BufRead::read_line(&mut reader, &mut line).is_err()
        || line.len() > 1024
        || !line.ends_with('\n')
    {
        return Err("stdin password must be one newline-terminated line of at most 1024 bytes");
    }
    line.truncate(line.trim_end_matches(['\r', '\n']).len());
    if line.is_empty() {
        return Err("stdin password must be nonempty");
    }
    Ok(line)
}

fn fatal_msgbox_kind(msgtype: &str) -> Option<&'static str> {
    match msgtype {
        "input-password" | "session-login-password" => Some("password_required"),
        "re-input-password" | "session-login-re-password" => Some("wrong_password"),
        "input-2fa" => Some("2fa_required_or_wrong"),
        "wait-remote-accept-nook" => Some("consent_required"),
        "insecure-connection-nocancel-hasclose" => Some("insecure_transport"),
        _ => None,
    }
}

fn print_event(event: &HeadlessEvent) {
    match event {
        HeadlessEvent::Connected { conn_type } => println!(
            "headless-status {}",
            serde_json::json!({"event":"connected","conn_type":conn_type})
        ),
        HeadlessEvent::ConnectionType {
            is_secured,
            direct,
            stream_type,
        } => println!(
            "headless-status {}",
            serde_json::json!({"event":"connection_type","is_secured":is_secured,"direct":direct,"stream_type":stream_type})
        ),
        HeadlessEvent::PermissionChanged { name, value } => println!(
            "headless-status {}",
            serde_json::json!({"event":"permission","name":name,"value":value})
        ),
        HeadlessEvent::Msgbox {
            msgtype,
            title,
            text,
            link,
            retry,
        } => println!(
            "headless-status {}",
            serde_json::json!({"event":"msgbox","msgtype":msgtype,"title":title,"text":text,"link":link,"retry":retry})
        ),
        HeadlessEvent::MsgboxCancelled { tag } => println!(
            "headless-status {}",
            serde_json::json!({"event":"msgbox_cancelled","tag":tag})
        ),
        HeadlessEvent::FramePublished {
            display,
            frame_no,
            width,
            height,
            stride,
        } if *frame_no == 1 => println!(
            "headless-status {}",
            serde_json::json!({"event":"first_frame_published","display":display,"frame_no":frame_no,"width":width,"height":height,"stride":stride})
        ),
        HeadlessEvent::FramePublished { .. } => {}
        HeadlessEvent::DisplayChanged { display } => println!(
            "headless-status {}",
            serde_json::json!({"event":"display_changed","display":display})
        ),
        HeadlessEvent::DisplaysChanged { count } => println!(
            "headless-status {}",
            serde_json::json!({"event":"displays_changed","count":count})
        ),
        HeadlessEvent::GeometryChanged { revision } => println!(
            "headless-status {}",
            serde_json::json!({"event":"geometry_changed","revision":revision})
        ),
        HeadlessEvent::PeerInfoChanged => println!(
            "headless-status {}",
            serde_json::json!({"event":"peer_info"})
        ),
        HeadlessEvent::PrivacyModeChanged => println!(
            "headless-status {}",
            serde_json::json!({"event":"privacy_mode_changed"})
        ),
    }
}

fn process_event(
    session: &Session<HeadlessHandler>,
    event: &HeadlessEvent,
    fatal_kind: &mut Option<&'static str>,
    close_sent: &mut bool,
) {
    if let HeadlessEvent::Msgbox { msgtype, .. } = event {
        if fatal_kind.is_none() {
            if let Some(kind) = fatal_msgbox_kind(msgtype) {
                *fatal_kind = Some(kind);
                println!(
                    "headless-status {}",
                    serde_json::json!({"event":"fatal","kind":kind,"msgtype":msgtype,"action":"close"})
                );
                if !*close_sent {
                    session.close();
                    *close_sent = true;
                }
            }
        }
    }
    print_event(event);
}

pub fn run(args: &[String]) -> i32 {
    if args.len() < 2 || args[0] != "--connect" {
        println!(
            "headless-status {}",
            serde_json::json!({"event":"usage_error","error":"expected --connect <peer-id>","action":"stop"})
        );
        return 2;
    }
    let id = args[1].clone();
    if id.is_empty() {
        println!(
            "headless-status {}",
            serde_json::json!({"event":"usage_error","error":"empty peer id","action":"stop"})
        );
        return 2;
    }
    let password = if std::env::var_os("VPSDESK_CHANNEL_SOCKET").is_some() {
        match read_observer_password() {
            Ok(password) => password,
            Err(err) => {
                println!(
                    "headless-status {}",
                    serde_json::json!({"event":"password_stdin_error","error":err,"action":"stop"})
                );
                return 2;
            }
        }
    } else {
        String::new()
    };
    let session_args: Vec<String> = args.iter().skip(2).cloned().collect();
    let force_relay = session_args.contains(&"--relay".to_string());
    let session: Session<HeadlessHandler> = Session {
        password,
        args: session_args,
        server_keyboard_enabled: Arc::new(RwLock::new(true)),
        server_file_transfer_enabled: Arc::new(RwLock::new(true)),
        server_clipboard_enabled: Arc::new(RwLock::new(true)),
        reconnect_count: Arc::new(AtomicUsize::new(0)),
        ..Default::default()
    };
    let handler = session.ui_handler.clone();
    session.lc.write().unwrap().initialize(
        id.clone(),
        ConnType::DEFAULT_CONN,
        None,
        force_relay,
        None,
        None,
        None,
    );
    if std::env::var_os("VPSDESK_CHANNEL_SOCKET").is_some() {
        session.lc.write().unwrap().vpsdesk_lab_permissions();
    }
    println!(
        "headless-status {}",
        serde_json::json!({"event":"bootstrap","peer_id":id,"force_relay":force_relay})
    );
    session.reconnect(false);

    let mut fatal_kind: Option<&'static str> = None;
    let mut close_sent = false;
    loop {
        for event in handler.drain_events() {
            process_event(&session, &event, &mut fatal_kind, &mut close_sent);
        }
        let finished = session
            .thread
            .lock()
            .unwrap()
            .as_ref()
            .map(|handle| handle.is_finished())
            .unwrap_or(true);
        if finished {
            let handle = session.thread.lock().unwrap().take();
            if let Some(handle) = handle {
                if handle.join().is_err() {
                    println!(
                        "headless-status {}",
                        serde_json::json!({"event":"session_thread_panic","action":"stop"})
                    );
                    return 1;
                }
            }
            for event in handler.drain_events() {
                process_event(&session, &event, &mut fatal_kind, &mut close_sent);
            }
            println!(
                "headless-status {}",
                serde_json::json!({"event":"session_end","fatal_kind":fatal_kind})
            );
            return if fatal_kind.is_some() { 1 } else { 0 };
        }
        thread::sleep(Duration::from_millis(50));
    }
}

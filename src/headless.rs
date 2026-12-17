use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, RwLock,
    },
    time::Instant,
};

use hbb_common::{log, message_proto::*, rendezvous_proto::ConnType};

use crate::{client::QualityStatus, ui_session_interface::InvokeUiSession};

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

    fn publish_frame(&self, display: usize, rgba: &mut scrap::ImageRgb) -> bool {
        let bytes_per_pixel = match rgba.fmt {
            scrap::ImageFormat::Raw => 3,
            scrap::ImageFormat::ARGB | scrap::ImageFormat::ABGR => 4,
        };
        if rgba.w == 0 || rgba.h == 0 || rgba.w > 16384 || rgba.h > 16384 {
            log::error!(
                "headless frame rejected: invalid dimensions {}x{}",
                rgba.w,
                rgba.h
            );
            return false;
        }
        if rgba.align == 0 || !rgba.align.is_power_of_two() {
            log::error!(
                "headless frame rejected: invalid stride alignment {}",
                rgba.align
            );
            return false;
        }
        let Some(row_bytes) = rgba.w.checked_mul(bytes_per_pixel) else {
            return false;
        };
        let stride = (row_bytes + rgba.align - 1) & !(rgba.align - 1);
        let Some(expected_len) = stride.checked_mul(rgba.h) else {
            return false;
        };
        if expected_len == 0 || expected_len > MAX_FRAME_BYTES {
            log::error!(
                "headless frame rejected: byte length {} exceeds bound {}",
                expected_len,
                MAX_FRAME_BYTES
            );
            return false;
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
            return false;
        }

        let mut frames = self.state.frames.write().unwrap();
        if frames.len() >= MAX_FRAME_DISPLAYS && !frames.contains_key(&display) {
            log::error!(
                "headless frame rejected: display {} exceeds bounded display count {}",
                display,
                MAX_FRAME_DISPLAYS
            );
            return false;
        }
        let frame_no = self.state.frame_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let frame = Arc::new(HeadlessFrame {
            display,
            frame_no,
            width: rgba.w,
            height: rgba.h,
            stride,
            format: rgba.fmt,
            raw: rgba.raw.clone(),
            published_at: Instant::now(),
        });
        frames.insert(display, frame);
        drop(frames);
        self.push_event(HeadlessEvent::FramePublished {
            display,
            frame_no,
            width: rgba.w,
            height: rgba.h,
            stride,
        });
        true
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
        if let Some(probe) = self.state.probe.lock().unwrap().as_ref() {
            probe.canvas([0; 4]);
        }
        self.bump_geometry_revision();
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
        if !self.publish_frame(display, rgba) {
            return false;
        }
        if let Some(probe) = self.state.probe.lock().unwrap().as_ref() {
            probe.presented();
            probe.canvas([0, 0, rgba.w as i32, rgba.h as i32]);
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

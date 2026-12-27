use std::{cell::Cell, fmt};

use mochi_user_platform as platform;
use mochi_user_syscall as syscall;
#[path = "decoration_buffer.rs"]
mod buffer;
use buffer::TitleBarBuffer;
use viewkit::decoration::metrics;
use viewkit::draw_command::DisplayList;
use viewkit::prelude::*;
use viewkit::typography::{TextMeasurer, Typography};
use viewkit::view::PaintContext;

use crate::platform::{NativeWindow, ProcessId, RemoteWindowId};
use crate::ui::window_decoration::{TITLE_BAR_HEIGHT as VIEW_TITLE_BAR_HEIGHT, WindowDecoration};
use crate::window::{WindowControl, WindowInteraction};
use mochios_viewkit_gpu_protocol::{accessibility_focus as accessibility, window_management as wm};

const COMPOSITOR_SERVICE_NAME: &str = "compositor.service";
const OP_ATTACH_BUFFER: u32 = 2;
const OP_DAMAGE: u32 = 3;
const OP_COMMIT: u32 = 4;
const OP_DECOR_SUBSCRIBE: u32 = 100;
const OP_DECOR_CREATE_SURFACE: u32 = 101;
const OP_DECOR_ATTACH: u32 = 102;
const OP_DECOR_BEGIN_MOVE: u32 = 105;
const OP_DECOR_MINIMIZE: u32 = 107;
const OP_DECOR_TOGGLE_MAXIMIZE: u32 = 108;
const OP_DECOR_CLOSE_REQUEST: u32 = 109;
const OP_DECOR_QUERY_OVERLAP: u32 = 110;
const OP_DECOR_SAMPLE_BACKGROUND: u32 = 111;
const DECOR_EVENT_WINDOW: u32 = 0x5749_4e44;
const DECOR_EVENT_POINTER_BUTTON: u32 = 0x4e54_4244;
const DECOR_EVENT_POINTER_MOTION: u32 = 0x544f_4d50;
const DECOR_EVENT_POINTER_LEAVE: u32 = 0x5641_454c;
const PIXEL_FORMAT_XRGB8888: u32 = 1;
const TITLE_BAR_HEIGHT: u32 = VIEW_TITLE_BAR_HEIGHT as u32;
const EVENT_FOCUS_GAINED: u32 = 8;
const EVENT_FOCUS_LOST: u32 = 9;
const MAX_WINDOW_DIMENSION: u32 = 4096;
const POINTER_FLAG_PRESS: u32 = 1;
const POINTER_FLAG_RELEASE: u32 = 2;

#[derive(Debug)]
pub(super) struct DecorationError(u64);

impl fmt::Display for DecorationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "errno={}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct DecorationStyle {
    height: u32,
    background: u32,
    integrated: bool,
    separator: bool,
    maximized: bool,
    scale: f32,
}
impl Default for DecorationStyle {
    fn default() -> Self {
        Self {
            height: TITLE_BAR_HEIGHT,
            background: 0,
            integrated: false,
            separator: true,
            maximized: false,
            scale: 1.0,
        }
    }
}

struct Decoration {
    window: u64,
    endpoint: u64,
    width: u32,
    geometry_generation: u32,
    surface: u64,
    buffer: TitleBarBuffer,
    title: String,
    interaction: WindowInteraction,
    active: bool,
    style: DecorationStyle,
}

impl Decoration {
    fn apply_geometry(
        &mut self,
        compositor: u64,
        width: u32,
        style: DecorationStyle,
        generation: u32,
        text: &mut Option<TextMeasurer>,
    ) -> Result<bool, DecorationError> {
        if width == self.width && style == self.style {
            self.geometry_generation = generation;
            return Ok(false);
        }
        let buffer = attach_title_bar_buffer(
            compositor,
            self.surface,
            width,
            self.title.clone(),
            self.interaction,
            self.active,
            style,
            text,
        )?;
        token_request(compositor, OP_DAMAGE, self.surface)?;
        token_request(compositor, OP_COMMIT, self.surface)?;
        self.buffer = buffer;
        self.width = width;
        self.style = style;
        self.geometry_generation = generation;
        Ok(true)
    }
}

pub(super) struct DecorationManager {
    compositor: u64,
    accessibility_version: Cell<accessibility::Version>,
    metadata_endpoint: u64,
    decorations: Vec<Decoration>,
    title_text: Option<TextMeasurer>,
    work_area: Option<(Rect, f64)>,
    deferred_input: Option<wm::DeferredInput>,
    windows: Vec<NativeWindow>,
}

impl DecorationManager {
    pub(super) fn redraw_for_appearance(&mut self) -> Result<(), DecorationError> {
        let pinned = viewkit::appearance::dock_always_visible();
        for decoration in &mut self.decorations {
            if decoration.style.maximized {
                let _ = maximize_request(self.compositor, decoration, pinned, true);
            }
            redraw_title_bar(self.compositor, decoration, &mut self.title_text)?;
        }
        Ok(())
    }

    pub(super) fn set_work_area(
        &mut self,
        area: Option<Rect>,
        scale: f64,
    ) -> Result<(), DecorationError> {
        if !scale.is_finite()
            || scale <= 0.0
            || area.is_some_and(|area| {
                area.is_empty()
                    || ![
                        area.origin.x,
                        area.origin.y,
                        area.size.width,
                        area.size.height,
                    ]
                    .iter()
                    .all(|v| v.is_finite())
            })
        {
            return Err(DecorationError(22));
        }
        if area.is_none() && self.work_area.is_some() {
            for window in &self.windows {
                ipc_call_status(
                    self.compositor,
                    &wm::Present {
                        window: window.window.0,
                        flags: 0,
                        bounds: wm::Bounds {
                            x: 0,
                            y: 0,
                            width: 0,
                            height: 0,
                        },
                    }
                    .encode(),
                )?;
            }
            self.windows.clear();
        }
        if self.work_area.is_none() != area.is_none() {
            subscribe_to_windows(self.compositor, self.metadata_endpoint, area.is_none())?;
        }
        self.work_area = area.map(|area| (area, scale));
        Ok(())
    }

    fn physical_work_area(&self) -> Option<wm::Bounds> {
        let (area, scale) = self.work_area?;
        Some(Self::physical_bounds(area, scale))
    }

    fn physical_bounds(area: Rect, scale: f64) -> wm::Bounds {
        let left = (f64::from(area.origin.x) * scale).round() as i32;
        let top = (f64::from(area.origin.y) * scale).round() as i32;
        let right = (f64::from(area.origin.x + area.size.width) * scale).round() as i32;
        let bottom = (f64::from(area.origin.y + area.size.height) * scale).round() as i32;
        wm::Bounds {
            x: left,
            y: top,
            width: right.saturating_sub(left) as u32,
            height: bottom.saturating_sub(top) as u32,
        }
    }

    pub(super) fn set_deferred_input(
        &mut self,
        region: Option<Rect>,
        slop: f32,
        scale: f64,
    ) -> Result<(), DecorationError> {
        let next = region.map(|area| wm::DeferredInput {
            bounds: Self::physical_bounds(area, scale),
            slop: (f64::from(slop) * scale).round().clamp(1.0, 64.0) as u32,
        });
        if next == self.deferred_input {
            return Ok(());
        }
        let command = next.unwrap_or(wm::DeferredInput {
            bounds: wm::Bounds {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            },
            slop: 0,
        });
        ipc_call_status(self.compositor, &command.encode())?;
        self.deferred_input = next;
        Ok(())
    }

    pub(super) fn preview(&self, window: RemoteWindowId) -> Option<viewkit::image::ImageData> {
        use platform::memory_object::{MemoryObject, ReadOnlyOffer, receive_readonly_offer};

        let mut reply = [0; ReadOnlyOffer::WIRE_LENGTH];
        let mut handles = platform::ipc::IpcObjectHandles::default();
        let message = platform::ipc::call_object_handles(
            u32::try_from(self.compositor).ok()?,
            &wm::preview_request(window.0),
            &mut reply,
            &mut handles,
        );
        let object = if handles.count == 1 && handles.handles[0].handle != 0 {
            // The reply installed this reference in Binder's handle table.
            let handle = std::mem::take(&mut handles.handles[0].handle);
            Some(unsafe { MemoryObject::from_owned_handle(handle) })
        } else {
            None
        };
        for handle in handles.handles {
            if handle.handle != 0 {
                let _ = platform::handle::close(handle.handle);
            }
        }
        if message.ok()? as u32 as usize != reply.len() {
            return None;
        }
        let length = ReadOnlyOffer::decode(&reply).ok()?.length as usize;
        let mapping = receive_readonly_offer(&reply, object?, wm::PREVIEW_MAX_BYTES as u64).ok()?;
        // The read-only offer was checked against the object extent and the
        // maximum preview size, and the mapping remains live for this copy.
        let bytes = unsafe { std::slice::from_raw_parts(mapping.address() as *const u8, length) };
        let (width, height, pixels) = wm::preview_image(bytes)?;
        viewkit::image::ImageData::from_rgba8(width, height, pixels).ok()
    }

    pub(super) fn accessibility_focus(&self) -> Result<Option<crate::platform::FocusFeedback>, DecorationError> {
        let version = self.accessibility_version.get();
        let result = self.query_focus(version);
        if version == accessibility::Version::V2
            && matches!(result, Err(DecorationError(status)) if status == syscall::EINVAL.wrapping_neg())
        {
            self.accessibility_version.set(accessibility::Version::V1);
            return self.query_focus(accessibility::Version::V1);
        }
        result
    }

    fn query_focus(
        &self,
        version: accessibility::Version,
    ) -> Result<Option<crate::platform::FocusFeedback>, DecorationError> {
        let mut reply = [0; accessibility::MAX_MESSAGE];
        let request = accessibility::query(version);
        let message = syscall_result(syscall::call5(
            syscall::SyscallNumber::IpcCall, self.compositor, request.as_ptr() as u64,
            request.len() as u64, reply.as_mut_ptr() as u64, reply.len() as u64,
        ))?;
        let length = (message & 0xffff_ffff) as usize;
        let (status, focus) = accessibility::read_reply(reply.get(..length).ok_or(DecorationError(5))?)
            .ok_or(DecorationError(5))?;
        if status != 0 {
            return Err(DecorationError(status.into()));
        }
        Ok(focus.map(|(_, focus)| crate::platform::FocusFeedback {
            role: focus.role, flags: focus.flags, label: focus.label.to_owned(), range: focus.range,
        }))
    }

    fn snapshot_records<'a>(&self, reply: &'a mut [u8; wm::MAX_REPLY]) -> Result<&'a [u8], DecorationError> {
        let request = wm::SNAPSHOT.to_le_bytes();
        let message = syscall_result(syscall::call5(
            syscall::SyscallNumber::IpcCall,
            self.compositor,
            request.as_ptr() as u64,
            request.len() as u64,
            reply.as_mut_ptr() as u64,
            reply.len() as u64,
        ))?;
        let length = (message & 0xffff_ffff) as usize;
        wm::snapshot_records(reply.get(..length).ok_or(DecorationError(5))?)
            .ok_or(DecorationError(5))
    }

    // The desktop must never acquire tablet presentation leases just to list windows.
    pub(super) fn desktop_frames(&self) -> Result<Vec<(ProcessId, u64, wm::Bounds)>, DecorationError> {
        if self.work_area.is_some() { return Err(DecorationError(11)); }
        let mut reply = [0; wm::MAX_REPLY];
        let mut frames = Vec::new();
        for raw in self.snapshot_records(&mut reply)?.chunks_exact(wm::RECORD_LEN) {
            let info = wm::WindowInfo::decode(raw).ok_or(DecorationError(5))?;
            if info.flags & (wm::PROTECTED | wm::MANAGED | wm::RESIZABLE) == wm::RESIZABLE {
                frames.push((ProcessId(u32::try_from(info.process).map_err(|_| DecorationError(5))?), info.token, info.bounds));
            }
        }
        Ok(frames)
    }

    pub(super) fn place(&self, window: u64, bounds: wm::Bounds) -> Result<(), DecorationError> {
        ipc_call_status(self.compositor, &wm::Present { window, bounds, flags: wm::PLACE }.encode())
    }

    pub(super) fn switch_windows(&self) -> Result<Vec<crate::platform::SwitchWindow>, DecorationError> {
        if self.work_area.is_some() {
            return Ok(Vec::new());
        }
        let mut reply = [0; wm::MAX_REPLY];
        let mut windows = Vec::new();
        for record in self.snapshot_records(&mut reply)?.chunks_exact(wm::RECORD_LEN) {
            let info = wm::WindowInfo::decode(record).ok_or(DecorationError(5))?;
            if info.flags & (wm::PROTECTED | wm::MANAGED) != 0 {
                continue;
            }
            windows.push(crate::platform::SwitchWindow {
                process: ProcessId(u32::try_from(info.process).map_err(|_| DecorationError(5))?),
                token: RemoteWindowId(info.token),
                focused: info.flags & wm::FOCUSED != 0,
                minimized: info.flags & wm::MINIMIZED != 0,
                title: info.title.to_owned(),
            });
        }
        Ok(windows)
    }

    pub(super) fn stalled_window(&self) -> Option<crate::platform::CloseWindowRequest> {
        let reply = ipc_call(self.compositor, &wm::WATCH_FOCUS.to_le_bytes()).ok()?;
        let pid = read_u32(&reply, 4)?;
        let token = read_u64(&reply, 8)?;
        (pid > 1 && token != 0).then_some(crate::platform::CloseWindowRequest {
            process_id: ProcessId(pid), window: RemoteWindowId(token),
        })
    }

    pub(super) fn snapshot(&mut self) -> Result<Option<Vec<NativeWindow>>, DecorationError> {
        let Some((area, scale)) = self.work_area else {
            return Ok(None);
        };
        let mut reply = [0; wm::MAX_REPLY];
        let records = self.snapshot_records(&mut reply)?;
        let bounds = self.physical_work_area().ok_or(DecorationError(22))?;
        let mut windows = Vec::new();
        for record in records.chunks_exact(wm::RECORD_LEN) {
            let info = wm::WindowInfo::decode(record).ok_or(DecorationError(5))?;
            let process = u32::try_from(info.process).map_err(|_| DecorationError(5))?;
            let mut window = NativeWindow {
                process_id: ProcessId(process),
                window: RemoteWindowId(info.token),
                title: info.title.to_owned(),
                frame: Rect::new(
                    info.bounds.x as f32 / scale as f32,
                    info.bounds.y as f32 / scale as f32,
                    info.bounds.width as f32 / scale as f32,
                    info.bounds.height as f32 / scale as f32,
                ),
                focused: info.flags & wm::FOCUSED != 0,
                minimized: info.flags & wm::MINIMIZED != 0,
                resizable: info.flags & wm::RESIZABLE != 0,
            };
            if info.flags & wm::PROTECTED == 0
                && (info.flags & wm::MANAGED == 0 || info.bounds != bounds)
            {
                let flags = wm::LEASE | if window.focused { wm::VISIBLE } else { 0 };
                // Failure leaves the authoritative snapshot intact; in particular,
                // a modal prompt is never pretended to have been hidden.
                let command = wm::Present {
                    window: info.token,
                    flags,
                    bounds,
                };
                match ipc_call_status(self.compositor, &command.encode()) {
                    Ok(()) => {
                        window.frame = area;
                        window.minimized = !window.focused;
                    }
                    Err(error) if error.0 == 11 => {}
                    Err(error) => return Err(error),
                }
            }
            windows.push(window);
        }
        self.windows = windows.clone();
        Ok(Some(windows))
    }

    pub(super) fn owns(&self, process: ProcessId, token: RemoteWindowId) -> bool {
        self.work_area.is_some()
            && self
                .windows
                .iter()
                .any(|window| window.process_id == process && window.window == token)
    }

    pub(super) fn focus(
        &self,
        process: ProcessId,
        token: RemoteWindowId,
        focused: bool,
    ) -> Result<(), DecorationError> {
        if !self.owns(process, token) {
            return Err(DecorationError(13));
        }
        let bounds = self.physical_work_area().ok_or(DecorationError(22))?;
        ipc_call_status(
            self.compositor,
            &wm::Present {
                window: token.0,
                flags: wm::LEASE
                    | if focused {
                        wm::VISIBLE | wm::ACTIVATE
                    } else {
                        0
                    },
                bounds,
            }
            .encode(),
        )
    }

    pub(super) fn close(
        &self,
        process: ProcessId,
        token: RemoteWindowId,
    ) -> Result<(), DecorationError> {
        if !self.owns(process, token) {
            return Err(DecorationError(13));
        }
        token_request(self.compositor, wm::CLOSE, token.0)
    }

    pub(super) fn resize(
        &self,
        process: ProcessId,
        token: RemoteWindowId,
    ) -> Result<(), DecorationError> {
        let window = self
            .windows
            .iter()
            .find(|window| {
                self.work_area.is_some() && window.process_id == process && window.window == token
            })
            .ok_or(DecorationError(13))?;
        let bounds = self.physical_work_area().ok_or(DecorationError(22))?;
        ipc_call_status(
            self.compositor,
            &wm::Present {
                window: token.0,
                flags: wm::LEASE | if window.minimized { 0 } else { wm::VISIBLE },
                bounds,
            }
            .encode(),
        )
    }

    pub(super) fn activate(&self, process: ProcessId) -> Result<bool, DecorationError> {
        if self.work_area.is_none() {
            let request = wm::activate_desktop_process_request(u64::from(process.0));
            return match ipc_call_status(self.compositor, &request) {
                Ok(()) => Ok(true),
                // Reopen applications without a mapped window. Older
                // compositors also report EINVAL for an unknown operation.
                Err(error) if matches!(error.0.wrapping_neg(), syscall::ENOENT | syscall::EINVAL) => Ok(false),
                Err(error) => Err(error),
            };
        }
        let Some(window) = self
            .windows
            .iter()
            .rev()
            .find(|window| window.process_id == process)
        else {
            return Ok(false);
        };
        self.focus(process, window.window, true)?;
        Ok(true)
    }

    pub(super) fn windows_overlap(&self, area: Rect) -> Result<bool, DecorationError> {
        self.query_overlap(area, 4)
    }

    pub(super) fn window_controls_overlap(&self, area: Rect) -> Result<bool, DecorationError> {
        self.query_overlap(area, 8)
    }

    fn query_overlap(&self, area: Rect, offset: usize) -> Result<bool, DecorationError> {
        let left = area.origin.x.floor();
        let top = area.origin.y.floor();
        let right = (area.origin.x + area.size.width).ceil();
        let bottom = (area.origin.y + area.size.height).ceil();
        if ![left, top, right, bottom]
            .iter()
            .all(|value| value.is_finite())
            || right <= left
            || bottom <= top
        {
            return Err(DecorationError(22));
        }
        let mut request = [0u8; 20];
        put_u32(&mut request, 0, OP_DECOR_QUERY_OVERLAP)?;
        put_u32(&mut request, 4, (left as i32) as u32)?;
        put_u32(&mut request, 8, (top as i32) as u32)?;
        put_u32(&mut request, 12, (right - left) as u32)?;
        put_u32(&mut request, 16, (bottom - top) as u32)?;
        let reply = ipc_call(self.compositor, &request)?;
        Ok(read_u32(&reply, offset) == Some(1))
    }

    pub(super) fn background_color(&self, area: Rect) -> Result<Option<Color>, DecorationError> {
        if ![
            area.origin.x,
            area.origin.y,
            area.size.width,
            area.size.height,
        ]
        .iter()
        .all(|value| value.is_finite())
            || area.is_empty()
        {
            return Err(DecorationError(22));
        }
        let mut request = [0u8; 20];
        put_u32(&mut request, 0, OP_DECOR_SAMPLE_BACKGROUND)?;
        put_u32(&mut request, 4, (area.origin.x.floor() as i32) as u32)?;
        put_u32(&mut request, 8, (area.origin.y.floor() as i32) as u32)?;
        put_u32(&mut request, 12, area.size.width.ceil() as u32)?;
        put_u32(&mut request, 16, area.size.height.ceil() as u32)?;
        let reply = ipc_call(self.compositor, &request)?;
        Ok(if read_u32(&reply, 4) == Some(1) {
            read_u32(&reply, 8).map(Color::from_rgba_hex)
        } else {
            None
        })
    }

    pub(super) fn connect() -> Result<Self, DecorationError> {
        let compositor = find_compositor()?;
        let metadata_endpoint = ipc_create()?;
        subscribe_to_windows(compositor, metadata_endpoint, true)?;
        Ok(Self {
            compositor,
            metadata_endpoint,
            accessibility_version: Cell::new(accessibility::Version::V2),
            decorations: Vec::new(),
            title_text: None,
            work_area: None,
            deferred_input: None,
            windows: Vec::new(),
        })
    }

    pub(super) fn accepts_software_keys(&self, process: ProcessId, window: RemoteWindowId) -> bool {
        self.owns(process, window)
            && ipc_call(self.compositor, &wm::text_input_query(window.0))
                .is_ok_and(|reply| read_u32(&reply, 0) == Some(0) && read_u32(&reply, 4) == Some(1))
    }

    pub(super) fn software_key(
        &self,
        process: ProcessId,
        window: RemoteWindowId,
        key: char,
    ) -> bool {
        self.accepts_software_keys(process, window)
            && ipc_call_status(self.compositor, &wm::software_key_request(window.0, key)).is_ok()
    }

    pub(super) fn handle_message(&mut self, event: &[u8]) -> Result<bool, DecorationError> {
        match read_u32(event, 0) {
            Some(DECOR_EVENT_WINDOW) => {
                if self.work_area.is_some() {
                    return Ok(true);
                }
                if let Some((window, width, title, style, generation)) = parse_window_event(event) {
                    if let Some(decoration) = self
                        .decorations
                        .iter_mut()
                        .find(|decoration| decoration.window == window)
                    {
                        if generation < decoration.geometry_generation {
                            return Ok(true);
                        }
                        let title_changed = decoration.title != title;
                        decoration.title = title;
                        let repainted = decoration.apply_geometry(
                            self.compositor,
                            width,
                            style,
                            generation,
                            &mut self.title_text,
                        )?;
                        if !repainted && title_changed {
                            redraw_title_bar(self.compositor, decoration, &mut self.title_text)?;
                        }
                    } else {
                        self.decorations.push(create_decoration(
                            self.compositor,
                            window,
                            width,
                            title,
                            style,
                            generation,
                            &mut self.title_text,
                        )?);
                    }
                }
                Ok(true)
            }
            Some(kind @ (EVENT_FOCUS_GAINED | EVENT_FOCUS_LOST)) => {
                let surface = read_u64(event, 16).ok_or(DecorationError(5))?;
                if let Some(decoration) = self.decorations.iter_mut().find(|d| d.surface == surface)
                {
                    let active = kind == EVENT_FOCUS_GAINED;
                    if decoration.active != active {
                        decoration.active = active;
                        redraw_title_bar(self.compositor, decoration, &mut self.title_text)?;
                    }
                    return Ok(true);
                }
                Ok(false)
            }
            Some(DECOR_EVENT_POINTER_BUTTON) => {
                let window = read_u64(event, 16).ok_or(DecorationError(5))?;
                if let Some(decoration) = self
                    .decorations
                    .iter_mut()
                    .find(|decoration| decoration.window == window)
                {
                    handle_decoration_button(self.compositor, decoration, event, &mut self.title_text)?;
                }
                Ok(true)
            }
            Some(DECOR_EVENT_POINTER_MOTION) => {
                let window = read_u64(event, 16).ok_or(DecorationError(5))?;
                if let Some(decoration) = self
                    .decorations
                    .iter_mut()
                    .find(|decoration| decoration.window == window)
                {
                    handle_decoration_motion(self.compositor, decoration, event, &mut self.title_text)?;
                }
                Ok(true)
            }
            Some(DECOR_EVENT_POINTER_LEAVE) => {
                let window = read_u64(event, 16).ok_or(DecorationError(5))?;
                if let Some(decoration) = self
                    .decorations
                    .iter_mut()
                    .find(|decoration| decoration.window == window)
                    && decoration.interaction != WindowInteraction::default()
                {
                    decoration.interaction = WindowInteraction::default();
                    redraw_title_bar(self.compositor, decoration, &mut self.title_text)?;
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

fn subscribe_to_windows(
    compositor: u64,
    metadata_endpoint: u64,
    synchronize_opening: bool,
) -> Result<(), DecorationError> {
    let mut request = [0u8; 16];
    put_u32(&mut request, 0, OP_DECOR_SUBSCRIBE)?;
    put_u64(&mut request, 4, metadata_endpoint)?;
    put_u32(&mut request, 12, u32::from(synchronize_opening))?;
    ipc_call_status(compositor, &request)
}

fn find_compositor() -> Result<u64, DecorationError> {
    let name = COMPOSITOR_SERVICE_NAME.as_bytes();
    let endpoint = syscall_result(syscall::call2(
        syscall::SyscallNumber::FindProcessByName,
        name.as_ptr() as u64,
        name.len() as u64,
    ))?;
    (endpoint != 0)
        .then_some(endpoint)
        .ok_or(DecorationError(2))
}

fn ipc_create() -> Result<u64, DecorationError> {
    let endpoint = syscall_result(syscall::call2(syscall::SyscallNumber::IpcCreate, 0, 0))?;
    (endpoint != 0)
        .then_some(endpoint)
        .ok_or(DecorationError(5))
}

fn parse_window_event(event: &[u8]) -> Option<(u64, u32, String, DecorationStyle, u32)> {
    if read_u32(event, 0)? != DECOR_EVENT_WINDOW {
        return None;
    }
    let window = read_u64(event, 4)?;
    let integrated = read_u32(event, 112) == Some(1);
    let width = if integrated {
        read_u32(event, 120)?
    } else {
        read_u32(event, 12)?
    };
    // Older metadata did not carry a scale; its protected strip was 112 logical pixels.
    // New metadata carries the scale explicitly, preserving fractional-DPI rounding.
    let scale = match read_u32(event, 132) {
        Some(scale) if (metrics::MIN_SCALE..=metrics::MAX_SCALE).contains(&scale) => {
            scale as f32 / metrics::SCALE_UNIT as f32
        }
        Some(_) => return None,
        None => (read_u32(event, 120).unwrap_or(112) as f32 / 112.0).max(0.25),
    };
    let style = DecorationStyle {
        integrated,
        height: read_u32(event, 116).unwrap_or(TITLE_BAR_HEIGHT),
        background: read_u32(event, 124).unwrap_or(0),
        separator: read_u32(event, 128).unwrap_or(1) != 0,
        maximized: read_u32(event, 24).and_then(viewkit::decoration::WindowState::from_raw)
            == Some(viewkit::decoration::WindowState::Maximized),
        scale,
    };
    let height = read_u32(event, 16)?;
    let title_length = read_u32(event, 44)? as usize;
    let title = std::str::from_utf8(event.get(48..48 + title_length)?)
        .ok()?
        .to_owned();
    (window != 0
        && width != 0
        && height != 0
        && width <= MAX_WINDOW_DIMENSION
        && height <= MAX_WINDOW_DIMENSION)
        .then_some((window, width, title, style, read_u32(event, 136).unwrap_or(0)))
}

fn create_decoration(
    compositor: u64,
    window: u64,
    width: u32,
    title: String,
    style: DecorationStyle,
    geometry_generation: u32,
    text: &mut Option<TextMeasurer>,
) -> Result<Decoration, DecorationError> {
    let endpoint = ipc_create()?;
    let mut create = [0u8; 28];
    put_u32(&mut create, 0, OP_DECOR_CREATE_SURFACE)?;
    put_u64(&mut create, 4, window)?;
    put_u32(&mut create, 12, width)?;
    put_u32(&mut create, 16, style.height)?;
    put_u64(&mut create, 20, endpoint)?;
    let reply = ipc_call(compositor, &create)?;
    let surface = read_u64(&reply, 4).ok_or(DecorationError(5))?;
    let interaction = WindowInteraction::default();
    let buffer = attach_title_bar_buffer(
        compositor,
        surface,
        width,
        title.clone(),
        interaction,
        false,
        style,
        text,
    )?;
    token_request(compositor, OP_DAMAGE, surface)?;

    let mut attach = [0u8; 44];
    let status = crate::ui::desktop_metrics::SYSTEM_HEIGHT + metrics::CONTROL_REVEAL_MARGIN as f32;
    put_u32(&mut attach, 40, (status * style.scale).ceil() as u32)?;
    put_u32(&mut attach, 0, OP_DECOR_ATTACH)?;
    put_u32(&mut attach, 36, dock_inset(style.scale, viewkit::appearance::dock_always_visible()))?;
    put_u64(&mut attach, 4, window)?;
    put_u64(&mut attach, 12, surface)?;
    put_u32(
        &mut attach,
        24,
        if style.integrated { 0 } else { style.height },
    )?;
    ipc_call_status(compositor, &attach)?;
    Ok(Decoration {
        window,
        endpoint,
        width,
        geometry_generation,
        surface,
        buffer,
        title,
        interaction,
        active: false,
        style,
    })
}

fn attach_title_bar_buffer(
    compositor: u64,
    surface: u64,
    width: u32,
    title: String,
    interaction: WindowInteraction,
    active: bool,
    style: DecorationStyle,
    text: &mut Option<TextMeasurer>,
) -> Result<TitleBarBuffer, DecorationError> {
    let pixel_count = (width as usize)
        .checked_mul(style.height as usize)
        .ok_or(DecorationError(22))?;
    let rendered = render_title_bar(title, width, interaction, active, style, text)?;
    if rendered.len() != pixel_count {
        return Err(DecorationError(5));
    }
    let mut buffer = TitleBarBuffer::new(pixel_count)?;
    buffer.write(&rendered)?;

    let mut attach = [0u8; 28];
    put_u32(&mut attach, 0, OP_ATTACH_BUFFER)?;
    put_u64(&mut attach, 4, surface)?;
    put_u32(&mut attach, 12, width)?;
    put_u32(&mut attach, 16, style.height)?;
    put_u32(&mut attach, 20, width)?;
    put_u32(&mut attach, 24, PIXEL_FORMAT_XRGB8888)?;
    ipc_call_status(compositor, &attach)?;
    buffer.offer(compositor)?;
    Ok(buffer)
}

fn render_title_bar(
    title: String,
    width: u32,
    interaction: WindowInteraction,
    active: bool,
    style: DecorationStyle,
    text: &mut Option<TextMeasurer>,
) -> Result<Vec<u32>, DecorationError> {
    // TextMeasurer checks the user's font registry on construction. Keep
    // that filesystem access out of Binder's desktop-startup handshake.
    let text = text.get_or_insert_with(TextMeasurer::new);
    let mut decoration = WindowDecoration::new(title, interaction).active(active);
    if style.integrated {
        decoration = decoration.integrated(Color::from_rgba_hex(style.background), style.separator);
    }
    let mut display_list = DisplayList::new();
    let mut theme = Theme::current();
    if style.integrated {
        let c = Color::from_rgba_hex(style.background);
        let prominent = theme.prominent_window_controls;
        let show_button_boundaries = theme.show_button_boundaries;
        theme = theme.design_system.theme(c.readable_foreground() == Color::WHITE)
            .with_symbols(theme.symbols);
        theme.prominent_window_controls = prominent;
        theme.show_button_boundaries = show_button_boundaries;
    }
    let mut context = PaintContext::new(
        &mut display_list,
        &theme,
        &theme.typography,
        text,
    );
    context.with_presentation(
        viewkit::draw_command::PaintTransform {
            anchor: Point::new(0.0, 0.0),
            scale: style.scale,
            offset: Point::new(0.0, 0.0),
            opacity: 1.0,
        },
        true,
        |context| {
            decoration.paint(
                Rect::new(
                    0.0,
                    0.0,
                    width as f32 / style.scale,
                    style.height as f32 / style.scale,
                ),
                context,
            )
        },
    );
    drop(context);
    viewkit::platform::mochios::render_offscreen_xrgb_with_text(&display_list, width, style.height, text)
        .map_err(|_| DecorationError(5))
}

fn redraw_title_bar(
    compositor: u64,
    decoration: &mut Decoration,
    text: &mut Option<TextMeasurer>,
) -> Result<(), DecorationError> {
    let rendered = render_title_bar(
        decoration.title.clone(),
        decoration.width,
        decoration.interaction,
        decoration.active,
        decoration.style,
        text,
    )?;
    let pixel_count = (decoration.width as usize)
        .checked_mul(decoration.style.height as usize)
        .ok_or(DecorationError(22))?;
    if rendered.len() != pixel_count {
        return Err(DecorationError(5));
    }
    decoration.buffer.write(&rendered)?;
    token_request(compositor, OP_DAMAGE, decoration.surface)?;
    token_request(compositor, OP_COMMIT, decoration.surface)
}

fn control_at(decoration: &Decoration, x: i32, y: i32) -> Option<WindowControl> {
    crate::ui::window_decoration::control_at_titlebar(
        Rect::new(
            0.0,
            0.0,
            decoration.width as f32 / decoration.style.scale,
            decoration.style.height as f32 / decoration.style.scale,
        ),
        Point::new(
            x as f32 / decoration.style.scale,
            y as f32 / decoration.style.scale,
        ),
    )
}

fn handle_decoration_motion(
    compositor: u64,
    decoration: &mut Decoration,
    event: &[u8],
    text: &mut Option<TextMeasurer>,
) -> Result<(), DecorationError> {
    let x = read_i32(event, 4).ok_or(DecorationError(5))?;
    let y = read_i32(event, 8).ok_or(DecorationError(5))?;
    let hovered = control_at(decoration, x, y);
    if decoration.interaction.hovered != hovered {
        decoration.interaction.hovered = hovered;
        redraw_title_bar(compositor, decoration, text)?;
    }
    Ok(())
}

fn handle_decoration_button(
    compositor: u64,
    decoration: &mut Decoration,
    event: &[u8],
    text: &mut Option<TextMeasurer>,
) -> Result<(), DecorationError> {
    if read_u32(event, 0) != Some(DECOR_EVENT_POINTER_BUTTON) {
        return Ok(());
    }
    let detail = read_u32(event, 12).ok_or(DecorationError(5))?;
    if detail & 0xffff != 1 {
        return Ok(());
    }

    let flags = detail >> 16;
    let x = read_i32(event, 4).ok_or(DecorationError(5))?;
    let y = read_i32(event, 8).ok_or(DecorationError(5))?;
    let control = control_at(decoration, x, y);
    if flags & POINTER_FLAG_PRESS != 0 {
        if let Some(control) = control {
            decoration.interaction.hovered = Some(control);
            decoration.interaction.pressed = Some(control);
            return redraw_title_bar(compositor, decoration, text);
        }
        let serial = read_u64(event, 24)
            .filter(|serial| *serial != 0)
            .ok_or(DecorationError(5))?;
        let mut request = [0u8; 28];
        put_u32(&mut request, 0, OP_DECOR_BEGIN_MOVE)?;
        put_u64(&mut request, 4, decoration.window)?;
        put_u64(&mut request, 12, serial)?;
        return ipc_call_status(compositor, &request);
    }
    if flags & POINTER_FLAG_RELEASE == 0 {
        return Ok(());
    }
    let pressed = decoration.interaction.pressed;
    decoration.interaction.hovered = control;
    decoration.interaction.pressed = None;
    if let Some(control) = pressed.filter(|pressed| Some(*pressed) == control) {
        let opcode = match control {
            WindowControl::Close => OP_DECOR_CLOSE_REQUEST,
            WindowControl::Maximize => OP_DECOR_TOGGLE_MAXIMIZE,
            WindowControl::Minimize => OP_DECOR_MINIMIZE,
        };
        // A window command must not depend on repainting the previous state.
        let result = if opcode == OP_DECOR_TOGGLE_MAXIMIZE {
            maximize_request(compositor, decoration, viewkit::appearance::dock_always_visible(), false)
        } else {
            token_reply(compositor, opcode, decoration.window)
        };
        if let Ok(reply) = &result
            && opcode == OP_DECOR_TOGGLE_MAXIMIZE
            && let Some(width) =
                read_u32(reply, 4).filter(|width| (1..=MAX_WINDOW_DIMENSION).contains(width))
            && let Some(state) =
                read_u32(reply, 8).and_then(viewkit::decoration::WindowState::from_raw)
            && let Some(generation) = read_u32(reply, 12)
            && generation >= decoration.geometry_generation
        {
            let style = DecorationStyle {
                maximized: state == viewkit::decoration::WindowState::Maximized,
                ..decoration.style
            };
            if let Err(error) =
                decoration.apply_geometry(compositor, width, style, generation, text)
            {
                let _ = platform::logger::write_status_fmt(format_args!(
                    "Binder.app: window geometry redraw failed: {error}\n"
                ));
            }
        } else {
            let _ = redraw_title_bar(compositor, decoration, text);
        }
        return result.map(|_| ());
    }
    if pressed.is_some() {
        redraw_title_bar(compositor, decoration, text)?;
    }
    Ok(())
}

fn token_request(compositor: u64, opcode: u32, token: u64) -> Result<(), DecorationError> {
    token_reply(compositor, opcode, token).map(|_| ())
}

fn dock_inset(scale: f32, pinned: bool) -> u32 {
    if pinned {
        (crate::ui::desktop_metrics::DOCK_HEIGHT * scale).round() as u32
    } else {
        0
    }
}

fn maximize_request(
    compositor: u64,
    decoration: &Decoration,
    pinned: bool,
    refit_only: bool,
) -> Result<[u8; 16], DecorationError> {
    let mut request = [0u8; 20];
    put_u32(&mut request, 0, OP_DECOR_TOGGLE_MAXIMIZE)?;
    put_u64(&mut request, 4, decoration.window)?;
    put_u32(&mut request, 12, dock_inset(decoration.style.scale, pinned))?;
    put_u32(&mut request, 16, u32::from(refit_only))?;
    ipc_call(compositor, &request)
}

fn token_reply(compositor: u64, opcode: u32, token: u64) -> Result<[u8; 16], DecorationError> {
    let mut request = [0u8; 12];
    put_u32(&mut request, 0, opcode)?;
    put_u64(&mut request, 4, token)?;
    ipc_call(compositor, &request)
}

fn ipc_call_status(compositor: u64, request: &[u8]) -> Result<(), DecorationError> {
    ipc_call(compositor, request).map(|_| ())
}

fn ipc_call(compositor: u64, request: &[u8]) -> Result<[u8; 16], DecorationError> {
    let mut reply = [0u8; 16];
    let message = syscall_result(syscall::call5(
        syscall::SyscallNumber::IpcCall,
        compositor,
        request.as_ptr() as u64,
        request.len() as u64,
        reply.as_mut_ptr() as u64,
        reply.len() as u64,
    ))?;
    if (message & 0xffff_ffff) < 4 {
        return Err(DecorationError(5));
    }
    let status = read_u32(&reply, 0).ok_or(DecorationError(5))?;
    if status != 0 {
        return Err(DecorationError(status as u64));
    }
    Ok(reply)
}

fn syscall_result<T>(result: syscall::SysResult<T>) -> Result<T, DecorationError> {
    result.map_err(|error| DecorationError(error.errno().unwrap_or(5)))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn read_i32(bytes: &[u8], offset: usize) -> Option<i32> {
    Some(i32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(offset..offset + 8)?.try_into().ok()?,
    ))
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) -> Result<(), DecorationError> {
    bytes
        .get_mut(offset..offset + 4)
        .ok_or(DecorationError(22))?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) -> Result<(), DecorationError> {
    bytes
        .get_mut(offset..offset + 8)
        .ok_or(DecorationError(22))?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

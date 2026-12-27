use viewkit::theme::component_metrics::placement as ui_size;
use crate::platform::{
    CloseWindowRequest, ProcessId, RemoteWindowId, SystemAction, WindowFocusChangedNotification,
    WindowResizedNotification,
};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use crate::apps;
use viewkit::decoration::metrics;
use viewkit::prelude::{Point, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowId(pub u64);

#[derive(Clone, Debug, PartialEq)]
pub struct DesktopWindow {
    pub id: WindowId,
    pub title: String,
    pub frame: Rect,
    pub resizable: bool,
    pub minimized: bool,
    pub close_requested: bool,
    pub renderer: String,
    pub process_id: Option<ProcessId>,
    pub remote_window: Option<RemoteWindowId>,
    pub interaction: WindowInteraction,
    pub restore_frame: Option<Rect>,
    pub decoration: Option<viewkit::decoration::DecorationConfig>,
}

impl DesktopWindow {
    pub fn externally_composited(&self) -> bool {
        self.renderer == "kagami"
    }
    pub fn integrated(&self) -> bool {
        self.decoration
            .is_some_and(|c| c.mode == viewkit::decoration::DecorationMode::Integrated)
    }
    pub fn titlebar_bounds(&self) -> Rect {
        let h = self
            .decoration
            .filter(|_| self.integrated())
            .map_or(metrics::TITLE_BAR_HEIGHT as f32, |c| {
                c.height.max(metrics::TITLE_BAR_HEIGHT as f32)
            });
        Rect::new(
            self.frame.origin.x,
            self.frame.origin.y,
            self.frame.size.width,
            h.min(self.frame.size.height),
        )
    }
    pub fn controls_bounds(&self) -> Rect {
        let b = self.titlebar_bounds();
        if self.integrated() {
            Rect::new(
                (b.origin.x + b.size.width - metrics::CONTROLS_WIDTH as f32).max(b.origin.x),
                b.origin.y,
                b.size.width.min(metrics::CONTROLS_WIDTH as f32),
                b.size.height,
            )
        } else {
            b
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowControl {
    Minimize,
    Maximize,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessActivation {
    NoWindow,
    AlreadyFocused(WindowId),
    Focused(WindowId),
    Restored(WindowId),
    Cycled(WindowId),
}

impl ProcessActivation {
    pub fn changed_window_state(self) -> bool {
        matches!(self, Self::Focused(_) | Self::Restored(_) | Self::Cycled(_))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowInteraction {
    pub hovered: Option<WindowControl>,

    pub pressed: Option<WindowControl>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionDecision {
    Review(WindowId),
    Activate(ProcessId, RemoteWindowId),
    Confirm(SystemAction),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionPrompt {
    pub operation: SystemAction,
    pub id: WindowId,
    pub external: Option<crate::platform::SwitchWindow>,
    pub pending: Option<SessionDecision>,
    pub failed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DesktopWindows {
    pub windows: Vec<DesktopWindow>,
    pub focused: Option<WindowId>,
    next_id: u64,
    pub(crate) session_prompt: Option<SessionPrompt>,
    pending_close_requests: Vec<CloseWindowRequest>,
    pub(crate) dispatch_poll: Option<Instant>,
    pub(crate) stall_prompt: Option<(CloseWindowRequest, WindowId)>,
    pub(crate) closing: Vec<(CloseWindowRequest, Instant)>,
    pub(crate) requested_stop: Option<(CloseWindowRequest, String, bool)>,
    pub(crate) restart_after_exit: Vec<(ProcessId, String, Instant)>,
    reported_sizes: HashMap<(ProcessId, RemoteWindowId), (u32, u32)>,
    reported_focus: HashMap<(ProcessId, RemoteWindowId), bool>,
    fitted_windows: HashSet<WindowId>,
    pub(crate) dock_always_visible: bool,
    fitted_work_area: Option<Rect>,
    openings: RefCell<
        HashMap<
            WindowId,
            (
                Instant,
                mochios_viewkit_gpu_protocol::window_motion::Opening,
            ),
        >,
    >,
}

impl Default for DesktopWindows {
    fn default() -> Self {
        Self {
            windows: Vec::new(),
            focused: None,
            next_id: 1,
            session_prompt: None,
            pending_close_requests: Vec::new(),
            dispatch_poll: None,
            stall_prompt: None,
            closing: Vec::new(),
            requested_stop: None,
            restart_after_exit: Vec::new(),
            reported_sizes: HashMap::new(),
            reported_focus: HashMap::new(),
            fitted_windows: HashSet::new(),
            dock_always_visible: true,
            fitted_work_area: None,
            openings: RefCell::new(HashMap::new()),
        }
    }
}

impl DesktopWindows {
    pub(crate) fn opening_opacity(
        &self,
        id: WindowId,
        ready: bool,
        immediate: bool,
        now: Instant,
    ) -> (u8, bool) {
        let mut openings = self.openings.borrow_mut();
        if openings.len() > self.windows.len() {
            openings.retain(|id, _| self.windows.iter().any(|window| window.id == *id));
        }
        let (start, opening) = openings.entry(id).or_insert_with(|| {
            (
                now,
                mochios_viewkit_gpu_protocol::window_motion::Opening::pending(),
            )
        });
        opening.advance(
            now.saturating_duration_since(*start)
                .as_millis()
                .min(u64::MAX as u128) as u64,
            ready,
            immediate,
        );
        (opening.opacity(), ready && opening.pending_frames())
    }

    /// Reconcile compositor-owned windows without inventing remote IDs or
    /// spawning an application again. Internal Binder windows are independent.
    pub fn synchronize_native(&mut self, snapshot: &[crate::platform::NativeWindow]) -> bool {
        let before = self.clone();
        self.windows.retain(|window| {
            !window.externally_composited()
                || snapshot.iter().any(|native| {
                    window.process_id == Some(native.process_id)
                        && window.remote_window == Some(native.window)
                })
        });
        let mut focused_native = None;
        for native in snapshot {
            let index = self.windows.iter().position(|window| {
                window.externally_composited()
                    && window.process_id == Some(native.process_id)
                    && window.remote_window == Some(native.window)
            });
            let index = index.unwrap_or_else(|| {
                let id = self.allocate_id();
                self.windows.push(DesktopWindow {
                    id,
                    title: native.title.clone(),
                    frame: native.frame,
                    resizable: native.resizable,
                    minimized: native.minimized,
                    close_requested: false,
                    renderer: String::from("kagami"),
                    process_id: Some(native.process_id),
                    remote_window: Some(native.window),
                    interaction: WindowInteraction::default(),
                    restore_frame: None,
                    decoration: None,
                });
                self.windows.len() - 1
            });
            let window = &mut self.windows[index];
            window.title.clone_from(&native.title);
            window.frame = native.frame;
            window.minimized = native.minimized;
            window.resizable = native.resizable;
            // Close is a request, not a forceful removal. A surviving window
            // may have cancelled its unsaved-document confirmation.
            window.close_requested = false;
            if native.focused && !native.minimized {
                focused_native = Some(window.id);
            }
        }
        // Pointer focus happens in the compositor. Use the same ordering as
        // Binder activation so Alt+Tab finds the previously focused window.
        if let Some(id) = focused_native
            && !self.session_prompt.as_ref().is_some_and(|prompt| self.focused == Some(prompt.id))
            && (self.focused != Some(id) || self.windows.last().map(|window| window.id) != Some(id))
        {
            self.focus(id);
        }
        if self.focused.is_some_and(|id| {
            !self
                .windows
                .iter()
                .any(|window| window.id == id && !window.minimized)
        }) {
            self.focused = None;
        }
        self.windows != before.windows || self.focused != before.focused
    }
    /// Keep every window reachable when the display is smaller than its
    /// requested size (or when the display resolution changes).
    pub fn fit_to_work_area(&mut self, area: Rect) -> bool {
        self.fit_windows(area, false)
    }

    pub fn needs_work_area_fit(&self, area: Rect) -> bool {
        self.fitted_work_area != Some(area)
            || self
                .windows
                .iter()
                .any(|window| !self.fitted_windows.contains(&window.id))
    }

    /// Fit new windows once; refit existing ones only when the display changes.
    pub fn fit_new_windows(&mut self, area: Rect) -> bool {
        self.fit_windows(area, self.fitted_work_area == Some(area))
    }

    fn fit_windows(&mut self, area: Rect, only_new: bool) -> bool {
        let mut changed = false;
        for window in &mut self.windows {
            let first_fit = self.fitted_windows.insert(window.id);
            if only_new && !first_fit {
                continue;
            }
            if window.restore_frame.is_some() {
                continue;
            }
            let width = window.frame.size.width.min(area.size.width.max(1.0));
            let height = window.frame.size.height.min(area.size.height.max(1.0));
            let x = window
                .frame
                .origin
                .x
                .clamp(area.origin.x, area.origin.x + area.size.width - width);
            let y = window
                .frame
                .origin
                .y
                .clamp(area.origin.y, area.origin.y + area.size.height - height);
            let next = Rect::new(x, y, width, height);
            if next != window.frame {
                window.frame = next;
                changed = true;
            }
        }
        self.fitted_work_area = Some(area);
        self.fitted_windows
            .retain(|id| self.windows.iter().any(|window| window.id == *id));
        changed
    }

    pub fn focused_process_id(&self) -> Option<ProcessId> {
        let focused = self.focused?;

        self.windows
            .iter()
            .find(|window| window.id == focused && !window.minimized)
            .and_then(|window| window.process_id)
    }

    pub fn about_window(&self) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|window| window.renderer == apps::ABOUT_ENTRY)
            .map(|window| window.id)
    }

    pub fn open_control_center_editor(&mut self) -> WindowId {
        if let Some(id) = self
            .windows
            .iter()
            .find(|window| window.renderer == apps::CONTROL_CENTER_EDITOR_ENTRY)
            .map(|window| window.id)
        {
            self.focus(id);
            return id;
        }

        let id = self.allocate_id();
        self.windows.push(DesktopWindow {
            id,
            title: String::from("Customize Control Center"),
            frame: Rect::new(ui_size::PRIMARY_LEFT, ui_size::PRIMARY_TOP, ui_size::PRIMARY_WIDTH, ui_size::PRIMARY_HEIGHT),
            resizable: false,
            minimized: false,
            close_requested: false,
            renderer: String::from(apps::CONTROL_CENTER_EDITOR_ENTRY),
            process_id: None,
            remote_window: None,
            interaction: WindowInteraction::default(),
            restore_frame: None,
            decoration: None,
        });
        self.focused = Some(id);
        id
    }

    pub fn open_launch_failure(&mut self, title: &str) -> WindowId {
        self.open_dialog(apps::LAUNCH_FAILURE_ENTRY, title)
    }

    pub(crate) fn open_session_prompt(&mut self, operation: SystemAction, title: &str) {
        if !operation.ends_session() {
            return;
        }
        let id = self.open_dialog(apps::SESSION_END_ENTRY, title);
        self.session_prompt = Some(SessionPrompt {
            id, operation, external: None, pending: None, failed: false,
        });
    }

    // Close requests can be refused. Even minimized and closing client
    // windows count until their disappearance has been confirmed.
    pub(crate) fn session_decision(&self) -> SessionDecision {
        if let Some(w) = self.session_prompt.as_ref().and_then(|p| p.external.as_ref()) {
            return SessionDecision::Activate(w.process, w.token);
        }
        self.windows.iter().rev().find(|w| w.process_id.is_some())
            .map_or_else(
                || SessionDecision::Confirm(self.session_prompt.as_ref().expect("active session prompt").operation),
                |w| SessionDecision::Review(w.id),
            )
    }

    pub(crate) fn take_session_decision(&mut self) -> Option<SessionDecision> {
        let prompt = self.session_prompt.as_mut()?;
        let action = prompt.pending.take()?;
        if self.focused != Some(prompt.id)
            || !self.windows.iter().any(|w| w.id == prompt.id && !w.minimized)
            || self.session_decision() != action
        {
            return None;
        }
        Some(action)
    }

    fn open_dialog(&mut self, renderer: &str, title: &str) -> WindowId {
        if let Some(window) = self
            .windows
            .iter_mut()
            .find(|window| window.renderer == renderer)
        {
            window.title = title.to_owned();
            let id = window.id;
            self.focus(id);
            return id;
        }

        let id = self.allocate_id();
        self.windows.push(DesktopWindow {
            id,
            title: title.to_owned(),
            frame: Rect::new(ui_size::SECONDARY_LEFT, ui_size::SECONDARY_TOP, ui_size::SECONDARY_WIDTH, ui_size::SECONDARY_HEIGHT),
            resizable: false,
            minimized: false,
            close_requested: false,
            renderer: String::from(renderer),
            process_id: None,
            remote_window: None,
            interaction: WindowInteraction::default(),
            restore_frame: None,
            decoration: None,
        });
        self.focused = Some(id);
        id
    }

    pub fn open_about(
        &mut self,
        process_id: ProcessId,
        title: String,
        width: u32,
        height: u32,
        resizable: bool,
    ) -> (WindowId, RemoteWindowId) {
        if let Some((id, remote_window)) = self
            .windows
            .iter()
            .find(|window| window.renderer == apps::ABOUT_ENTRY)
            .map(|window| {
                (
                    window.id,
                    window.remote_window.unwrap_or(RemoteWindowId(window.id.0)),
                )
            })
        {
            if let Some(window) = self.windows.iter_mut().find(|window| window.id == id) {
                window.minimized = false;
            }

            self.focus(id);

            return (id, remote_window);
        }

        let id = self.allocate_id();

        let remote_window = RemoteWindowId(id.0);

        self.windows.push(DesktopWindow {
            id,
            title,

            frame: Rect::new(ui_size::SECONDARY_LEFT, ui_size::AUX_TOP, width as f32, height as f32),

            resizable,
            minimized: false,
            close_requested: false,

            renderer: String::from(apps::ABOUT_ENTRY),

            process_id: Some(process_id),

            remote_window: Some(remote_window),

            interaction: WindowInteraction::default(),

            restore_frame: None,
            decoration: None,
        });

        self.focused = Some(id);

        (id, remote_window)
    }

    pub fn process_ids(&self) -> Vec<ProcessId> {
        self.windows
            .iter()
            .filter_map(|window| window.process_id)
            .collect()
    }

    pub fn take_pending_close_requests(&mut self) -> Vec<CloseWindowRequest> {
        let requests = std::mem::take(&mut self.pending_close_requests);
        for &request in &requests {
            if !self.closing.iter().any(|(pending, _)| *pending == request) {
                self.closing.push((request, Instant::now()));
            }
        }
        requests
    }

    pub(crate) fn has_target(&self, request: CloseWindowRequest) -> bool {
        self.windows.iter().any(|window| window.process_id == Some(request.process_id)
            && window.remote_window == Some(request.window))
    }

    pub(crate) fn overdue_close(&mut self, now: Instant) -> Option<CloseWindowRequest> {
        let windows = &self.windows;
        self.closing.retain(|(request, _)| windows.iter().any(|w|
            w.process_id == Some(request.process_id) && w.remote_window == Some(request.window)));
        if windows.iter().any(|w| w.renderer == apps::LAUNCH_FAILURE_ENTRY) {
            return None;
        }
        let index = self.closing.iter().position(|(_, since)|
            now.saturating_duration_since(*since).as_secs() >= 8)?;
        let request = self.closing.remove(index).0;
        self.cancel_close_request(request.process_id, request.window);
        Some(request)
    }

    pub fn cancel_close_request(&mut self, process_id: ProcessId, remote_window: RemoteWindowId) {
        self.closing.retain(|(r, _)| r.process_id != process_id || r.window != remote_window);
        if let Some(window) = self.windows.iter_mut().find(|window| {
            window.process_id == Some(process_id) && window.remote_window == Some(remote_window)
        }) {
            window.close_requested = false;
        }
    }

    pub fn close_remote(&mut self, process_id: ProcessId, remote_window: RemoteWindowId) {
        let window_id = self
            .windows
            .iter()
            .find(|window| {
                window.process_id == Some(process_id) && window.remote_window == Some(remote_window)
            })
            .map(|window| window.id);

        if let Some(window_id) = window_id {
            self.remove_window(window_id);
        }
    }

    pub fn close_process(&mut self, process_id: ProcessId) {
        let focused_was_removed = self.focused.is_some_and(|focused| {
            self.windows
                .iter()
                .any(|window| window.id == focused && window.process_id == Some(process_id))
        });

        self.windows
            .retain(|window| window.process_id != Some(process_id));

        self.pending_close_requests
            .retain(|request| request.process_id != process_id);

        if focused_was_removed {
            self.focus_topmost_visible();
        }
    }

    pub fn focus(&mut self, id: WindowId) {
        let Some(index) = self.windows.iter().position(|window| window.id == id) else {
            return;
        };

        let mut window = self.windows.remove(index);

        if window.minimized {
            // Restart the reveal only when the window becomes visible again.
            self.openings.get_mut().remove(&id);
        }
        window.minimized = false;

        self.windows.push(window);

        self.focused = Some(id);
    }

    pub fn close(&mut self, id: WindowId) {
        let mut is_remote = false;

        let mut request = None;

        if let Some(window) = self.windows.iter_mut().find(|window| window.id == id) {
            if let (Some(process_id), Some(remote_window)) =
                (window.process_id, window.remote_window)
            {
                is_remote = true;

                if !window.close_requested {
                    window.close_requested = true;

                    window.interaction = WindowInteraction::default();

                    request = Some(CloseWindowRequest {
                        process_id,
                        window: remote_window,
                    });
                }
            }
        }

        if is_remote {
            if let Some(request) = request {
                self.pending_close_requests.push(request);
            }

            return;
        }

        self.remove_window(id);
    }

    pub fn take_window_state_notifications(
        &mut self,
    ) -> (
        Vec<WindowResizedNotification>,
        Vec<WindowFocusChangedNotification>,
    ) {
        let snapshots: Vec<(ProcessId, RemoteWindowId, u32, u32, bool)> = self
            .windows
            .iter()
            .filter_map(|window| {
                let process_id = window.process_id?;

                let remote_window = window.remote_window?;

                let width = window.frame.size.width.round().clamp(1.0, 16_384.0) as u32;

                let height = window.frame.size.height.round().clamp(1.0, 16_384.0) as u32;

                let focused = self.focused == Some(window.id);

                Some((process_id, remote_window, width, height, focused))
            })
            .collect();

        let active_windows: HashSet<(ProcessId, RemoteWindowId)> = snapshots
            .iter()
            .map(|(process_id, remote_window, _, _, _)| (*process_id, *remote_window))
            .collect();

        let mut resized = Vec::new();

        let mut focus_changed = Vec::new();

        for (process_id, remote_window, width, height, focused) in snapshots {
            let key = (process_id, remote_window);

            let previous_size = self.reported_sizes.insert(key, (width, height));

            if previous_size != Some((width, height)) {
                resized.push(WindowResizedNotification {
                    process_id,
                    window: remote_window,
                    width,
                    height,
                });
            }

            let previous_focus = self.reported_focus.insert(key, focused);

            if previous_focus != Some(focused) {
                focus_changed.push(WindowFocusChangedNotification {
                    process_id,
                    window: remote_window,
                    focused,
                });
            }
        }

        self.reported_sizes
            .retain(|key, _| active_windows.contains(key));

        self.reported_focus
            .retain(|key, _| active_windows.contains(key));

        (resized, focus_changed)
    }

    fn remove_window(&mut self, id: WindowId) {
        if self.session_prompt.as_ref().is_some_and(|prompt| prompt.id == id) {
            self.session_prompt = None;
        }
        let was_focused = self.focused == Some(id);

        self.windows.retain(|window| window.id != id);

        if was_focused {
            self.focus_topmost_visible();
        }
    }

    fn allocate_id(&mut self) -> WindowId {
        let id = WindowId(self.next_id);

        self.next_id = self.next_id.saturating_add(1);

        id
    }

    pub fn set_hovered_control(&mut self, target: Option<(WindowId, WindowControl)>) {
        for window in &mut self.windows {
            window.interaction.hovered = match target {
                Some((id, control)) if id == window.id => Some(control),

                _ => None,
            };
        }
    }

    pub fn clear_pressed_controls(&mut self) {
        for window in &mut self.windows {
            window.interaction.pressed = None;
        }
    }

    pub fn clear_interactions(&mut self) {
        for window in &mut self.windows {
            window.interaction = WindowInteraction::default();
        }
    }

    pub fn press_control(&mut self, id: WindowId, control: WindowControl) {
        self.clear_pressed_controls();

        if let Some(window) = self.windows.iter_mut().find(|window| window.id == id) {
            window.interaction.pressed = Some(control);

            window.interaction.hovered = Some(control);
        }
    }

    pub fn minimize(&mut self, id: WindowId) {
        if let Some(window) = self.windows.iter_mut().find(|window| window.id == id) {
            window.minimized = true;

            window.interaction = WindowInteraction::default();
        }

        if self.focused == Some(id) {
            self.focus_topmost_visible();
        }
    }

    pub fn toggle_maximize(&mut self, id: WindowId, work_area: Rect) {
        let Some(window) = self.windows.iter_mut().find(|window| window.id == id) else {
            return;
        };

        if let Some(restore_frame) = window.restore_frame.take() {
            window.frame = restore_frame;
        } else {
            window.restore_frame = Some(window.frame);

            window.frame = work_area;
        }

        window.interaction = WindowInteraction::default();

        self.focus(id);
    }

    pub fn has_pending_platform_notifications(&self) -> bool {
        if self.session_prompt.as_ref().is_some_and(|p| p.pending.is_some())
            || !self.pending_close_requests.is_empty()
        {
            return true;
        }

        let mut active_windows = HashSet::new();

        for window in &self.windows {
            let (Some(process_id), Some(remote_window)) = (window.process_id, window.remote_window)
            else {
                continue;
            };

            let key = (process_id, remote_window);

            active_windows.insert(key);

            let width = window.frame.size.width.round().clamp(1.0, 16_384.0) as u32;

            let height = window.frame.size.height.round().clamp(1.0, 16_384.0) as u32;

            let size = (width, height);

            if self.reported_sizes.get(&key).copied() != Some(size) {
                return true;
            }

            let focused = self.focused == Some(window.id);

            if self.reported_focus.get(&key).copied() != Some(focused) {
                return true;
            }
        }

        if self
            .reported_sizes
            .keys()
            .any(|key| !active_windows.contains(key))
        {
            return true;
        }

        self.reported_focus
            .keys()
            .any(|key| !active_windows.contains(key))
    }

    fn focus_topmost_visible(&mut self) {
        self.focused = self
            .windows
            .iter()
            .rev()
            .find(|window| !window.minimized)
            .map(|window| window.id);
    }

    pub fn activate_process(&mut self, process_id: ProcessId) -> ProcessActivation {
        let Some(target) = self.activation_target_for_process(process_id) else {
            return ProcessActivation::NoWindow;
        };

        let Some(window) = self.windows.iter().find(|window| window.id == target) else {
            return ProcessActivation::NoWindow;
        };
        let was_minimized = window.minimized;
        let process_was_focused = self.focused.is_some_and(|focused| {
            self.windows.iter().any(|window| {
                window.id == focused && window.process_id == Some(process_id) && !window.minimized
            })
        });
        let visible_count = self
            .windows
            .iter()
            .filter(|window| window.process_id == Some(process_id) && !window.minimized)
            .count();

        if process_was_focused && !was_minimized && visible_count == 1 {
            return ProcessActivation::AlreadyFocused(target);
        }

        self.focus(target);

        if was_minimized {
            ProcessActivation::Restored(target)
        } else if process_was_focused {
            ProcessActivation::Cycled(target)
        } else {
            ProcessActivation::Focused(target)
        }
    }

    pub fn focus_next_visible(&mut self) -> bool {
        let target = self
            .windows
            .iter()
            .rev()
            .find(|window| !window.minimized && Some(window.id) != self.focused)
            .map(|window| window.id);

        let Some(target) = target else {
            return false;
        };

        self.focus(target);
        true
    }

    fn activation_target_for_process(&self, process_id: ProcessId) -> Option<WindowId> {
        let focused_window = self
            .focused
            .and_then(|focused| self.windows.iter().find(|window| window.id == focused));

        let focused_process_visible = focused_window
            .is_some_and(|window| window.process_id == Some(process_id) && !window.minimized);

        if focused_process_visible {
            return self.windows.iter()
                .find(|window| window.process_id == Some(process_id) && !window.minimized)
                .map(|window| window.id);
        }

        self.windows
            .iter()
            .rev()
            .find(|window| window.process_id == Some(process_id) && !window.minimized)
            .or_else(|| {
                self.windows
                    .iter()
                    .rev()
                    .find(|window| window.process_id == Some(process_id))
            })
            .map(|window| window.id)
    }

    pub fn open_test(
        &mut self,
        process_id: ProcessId,
        title: String,
        width: u32,
        height: u32,
        resizable: bool,
    ) -> (WindowId, RemoteWindowId) {
        let id = self.allocate_id();
        let remote_window = RemoteWindowId(id.0);
        let offset = ((id.0.saturating_sub(1) % 6) as f32) * ui_size::CASCADE;

        self.windows.push(DesktopWindow {
            id,
            title,
            frame: Rect::new(ui_size::REMOTE_LEFT + offset, ui_size::REMOTE_TOP + offset, width as f32, height as f32),
            resizable,
            minimized: false,
            close_requested: false,
            renderer: String::from(apps::TEST_ENTRY),
            process_id: Some(process_id),
            remote_window: Some(remote_window),
            interaction: WindowInteraction::default(),
            restore_frame: None,
            decoration: None,
        });

        self.focused = Some(id);
        (id, remote_window)
    }

    pub fn open_window(
        &mut self,
        process_id: ProcessId,
        renderer: String,
        title: String,
        width: u32,
        height: u32,
        resizable: bool,
    ) -> (WindowId, RemoteWindowId) {
        let id = self.allocate_id();
        let remote_window = RemoteWindowId(id.0);
        let offset = ((id.0.saturating_sub(1) % 6) as f32) * ui_size::CASCADE;

        self.windows.push(DesktopWindow {
            id,
            title,
            frame: Rect::new(ui_size::LOCAL_LEFT + offset, ui_size::LOCAL_TOP + offset, width as f32, height as f32),
            resizable,
            minimized: false,
            close_requested: false,
            renderer,
            process_id: Some(process_id),
            remote_window: Some(remote_window),
            interaction: WindowInteraction::default(),
            restore_frame: None,
            decoration: None,
        });

        self.focused = Some(id);

        (id, remote_window)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowDrag {
    pub window: WindowId,
    pub pointer_origin: Point,
    pub window_origin: Point,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_prompt_keeps_hidden_and_closing_clients_until_exit() {
        let mut d = DesktopWindows::default();
        let (id, _) = d.open_test(ProcessId(1), "Editor".into(), 640, 480, true);
        d.windows[0].minimized = true;
        d.windows[0].close_requested = true;
        d.open_session_prompt(SystemAction::LogOut, "Log Out");
        assert_eq!(d.session_decision(), SessionDecision::Review(id));
        d.session_prompt.as_mut().unwrap().pending = Some(SessionDecision::Review(id));
        d.close_process(ProcessId(1));
        assert_eq!(d.session_decision(), SessionDecision::Confirm(SystemAction::LogOut));
        assert_eq!(d.take_session_decision(), None);
    }

    #[test]
    fn changing_the_request_invalidates_old_session_confirmation() {
        let mut d = DesktopWindows::default();
        for operation in [SystemAction::Restart, SystemAction::ShutDown] {
            assert!(!operation.available());
            d.open_session_prompt(SystemAction::LogOut, "Log Out");
            let stale = d.session_decision();
            d.open_session_prompt(operation, "Power");
            assert_eq!(d.windows.len(), 1);
            d.session_prompt.as_mut().unwrap().pending = Some(stale);
            assert_eq!(d.take_session_decision(), None);
            d.session_prompt.as_mut().unwrap().pending = Some(d.session_decision());
            assert_eq!(d.take_session_decision(), Some(SessionDecision::Confirm(operation)));
        }
    }

    #[test]
    fn session_prompt_cannot_confirm_over_a_new_application() {
        let mut d = DesktopWindows::default();
        d.open_session_prompt(SystemAction::LogOut, "Log Out");
        let prompt = d.session_prompt.as_ref().unwrap().id;
        d.session_prompt.as_mut().unwrap().pending = Some(SessionDecision::Confirm(SystemAction::LogOut));
        d.open_test(ProcessId(2), "New".into(), 640, 480, true);
        d.focus(prompt);
        assert_eq!(d.take_session_decision(), None);
        d.close(prompt);
        assert!(d.session_prompt.is_none());
    }

    #[test]
    fn session_prompt_is_single_use_and_requires_a_visible_focused_prompt() {
        let mut d = DesktopWindows::default();
        d.open_session_prompt(SystemAction::LogOut, "Log Out");
        d.open_session_prompt(SystemAction::LogOut, "Log Out");
        assert_eq!(d.windows.len(), 1);
        for (hidden, expected) in [(true, None), (false, Some(SessionDecision::Confirm(SystemAction::LogOut)))] {
            d.windows[0].minimized = hidden;
            d.session_prompt.as_mut().unwrap().pending = Some(SessionDecision::Confirm(SystemAction::LogOut));
            assert!(d.has_pending_platform_notifications());
            assert_eq!(d.take_session_decision(), expected);
            assert_eq!(d.take_session_decision(), None);
        }
    }

    #[test]
    fn compositor_focus_changes_preserve_recent_window_order() {
        let mut desktop = DesktopWindows::default();
        let mut snapshot = [71, 72, 73].map(|process| crate::platform::NativeWindow {
            process_id: ProcessId(process),
            window: RemoteWindowId(u64::from(process) + 1000),
            title: format!("App {process}"),
            frame: Rect::new(32.0, 40.0, 600.0, 480.0),
            focused: process == 73,
            minimized: false,
            resizable: true,
        });
        let recent_processes = |desktop: &DesktopWindows| {
            desktop.windows.iter().rev().map(|window| window.process_id.unwrap().0)
                .collect::<Vec<_>>()
        };

        assert!(desktop.synchronize_native(&snapshot));
        assert_eq!(recent_processes(&desktop), [73, 72, 71]);

        // The compositor records focus independently from its enumeration order.
        snapshot[2].focused = false;
        snapshot[0].focused = true;
        assert!(desktop.synchronize_native(&snapshot));
        assert_eq!(desktop.focused_process_id(), Some(ProcessId(71)));
        assert_eq!(recent_processes(&desktop), [71, 73, 72]);
        assert!(!desktop.synchronize_native(&snapshot));

        snapshot[0].focused = false;
        snapshot[1].focused = true;
        assert!(desktop.synchronize_native(&snapshot));
        assert_eq!(recent_processes(&desktop), [72, 71, 73]);
    }

    #[test]
    fn slow_close_tracks_the_exact_window_and_never_forces_exit() {
        let mut desktop = DesktopWindows::default();
        let (id, token) = desktop.open_test(ProcessId(41), "Test".into(), 500, 300, true);
        desktop.close(id);
        let request = desktop.take_pending_close_requests()[0];
        let now = desktop.closing[0].1;
        assert_eq!(desktop.overdue_close(now), None);
        let later = now + std::time::Duration::from_secs(9);
        assert_eq!(desktop.overdue_close(later), Some(request));
        assert_eq!(desktop.overdue_close(later), None);
        assert!(desktop.requested_stop.is_none());
        desktop.close(id);
        desktop.take_pending_close_requests();
        desktop.cancel_close_request(ProcessId(41), token);
        assert_eq!(desktop.overdue_close(later), None);
        desktop.close(id);
        desktop.take_pending_close_requests();
        desktop.close_remote(ProcessId(41), token);
        assert_eq!(desktop.overdue_close(later), None);
    }

    #[test]
    fn compositor_snapshots_preserve_real_tokens_and_internal_windows() {
        let mut desktop = DesktopWindows::default();
        let internal = desktop.open_control_center_editor();
        let snapshot = crate::platform::NativeWindow {
            process_id: ProcessId(41),
            window: RemoteWindowId(9001),
            title: "Files".into(),
            frame: Rect::new(0.0, 32.0, 1280.0, 768.0),
            focused: true,
            minimized: false,
            resizable: true,
        };
        assert!(desktop.synchronize_native(&[snapshot.clone()]));
        let native = desktop
            .windows
            .iter()
            .find(|window| window.externally_composited())
            .unwrap();
        let id = native.id;
        assert_eq!(native.remote_window, Some(RemoteWindowId(9001)));
        assert_eq!(desktop.focused, Some(id));
        assert!(!desktop.synchronize_native(&[snapshot.clone()]));
        desktop.synchronize_native(&[crate::platform::NativeWindow {
            focused: false,
            minimized: true,
            ..snapshot
        }]);
        assert_eq!(desktop.focused, None);
        assert_eq!(
            desktop
                .windows
                .iter()
                .find(|window| window.externally_composited())
                .unwrap()
                .id,
            id
        );
        assert!(desktop.synchronize_native(&[]));
        assert_eq!(desktop.windows.len(), 1);
        assert_eq!(desktop.windows[0].id, internal);
    }

    #[test]
    fn initial_fit_preserves_user_movement_when_other_windows_open_or_close() {
        let mut desktop = DesktopWindows::default();
        let area = Rect::new(0.0, 0.0, 1280.0, 800.0);
        desktop.open_test(ProcessId(1), "First".into(), 640, 480, true);
        desktop.fit_new_windows(area);
        let outside = Rect::new(-150.0, -100.0, 640.0, 480.0);
        desktop.windows[0].frame = outside;
        assert!(!desktop.needs_work_area_fit(area));
        assert!(!desktop.fit_new_windows(area));
        desktop.open_test(ProcessId(2), "Second".into(), 4000, 3000, true);
        assert!(desktop.needs_work_area_fit(area));
        assert!(desktop.fit_new_windows(area));
        assert_eq!(desktop.windows[0].frame, outside);
        assert_eq!(desktop.windows[1].frame, area);
        desktop.close_process(ProcessId(2));
        assert!(!desktop.fit_new_windows(area));
        assert_eq!(desktop.windows[0].frame, outside);
        assert_eq!(desktop.fitted_windows.len(), 1);
        let smaller = Rect::new(0.0, 0.0, 500.0, 400.0);
        assert!(desktop.needs_work_area_fit(smaller));
        assert!(desktop.fit_new_windows(smaller));
        assert_eq!(desktop.windows[0].frame, smaller);
        assert!(!desktop.needs_work_area_fit(smaller));
    }

    #[test]
    fn new_windows_fit_inside_the_display_work_area() {
        let mut desktop = DesktopWindows::default();
        let (first, _) = desktop.open_window(
            ProcessId(1),
            String::from("settings"),
            String::from("Settings"),
            1040,
            720,
            true,
        );
        let (second, _) = desktop.open_window(
            ProcessId(2),
            String::from("files"),
            String::from("Files"),
            900,
            600,
            true,
        );
        let (third, _) = desktop.open_window(
            ProcessId(3),
            String::from("dialog"),
            String::from("Dialog"),
            800,
            500,
            false,
        );
        let area = Rect::new(20.0, 60.0, 600.0, 380.0);

        assert!(desktop.fit_to_work_area(area));
        for id in [first, second, third] {
            let frame = desktop
                .windows
                .iter()
                .find(|window| window.id == id)
                .unwrap()
                .frame;
            assert!(frame.origin.x >= area.origin.x);
            assert!(frame.origin.y >= area.origin.y);
            assert!(frame.origin.x + frame.size.width <= area.origin.x + area.size.width);
            assert!(frame.origin.y + frame.size.height <= area.origin.y + area.size.height);
        }
        assert!(!desktop.fit_to_work_area(area));

        let maximized_area = Rect::new(0.0, 40.0, 1280.0, 760.0);
        desktop.toggle_maximize(first, maximized_area);
        assert!(!desktop.fit_to_work_area(area));
        assert_eq!(
            desktop
                .windows
                .iter()
                .find(|window| window.id == first)
                .unwrap()
                .frame,
            maximized_area
        );
    }

    #[test]
    fn launch_failure_window_is_reused_and_focused() {
        let mut desktop = DesktopWindows::default();

        let first = desktop.open_launch_failure("Unable to Open Application");
        desktop.minimize(first);
        let second = desktop.open_launch_failure("アプリを開けません");
        assert_eq!(desktop.windows.iter().find(|window| window.id == second).unwrap().title, "アプリを開けません");

        assert_eq!(first, second);
        assert_eq!(desktop.focused, Some(first));
        assert_eq!(desktop.windows.len(), 1);
        assert!(!desktop.windows[0].minimized);
        assert_eq!(desktop.windows[0].process_id, None);
        assert_eq!(desktop.windows[0].remote_window, None);
    }

    #[test]
    fn control_center_editor_is_a_reused_internal_window() {
        let mut desktop = DesktopWindows::default();

        let first = desktop.open_control_center_editor();
        desktop.minimize(first);
        let second = desktop.open_control_center_editor();

        assert_eq!(first, second);
        assert_eq!(desktop.focused, Some(first));
        assert_eq!(desktop.windows.len(), 1);
        assert!(!desktop.windows[0].minimized);
        assert_eq!(
            desktop.windows[0].renderer,
            apps::CONTROL_CENTER_EDITOR_ENTRY
        );
        assert_eq!(desktop.windows[0].process_id, None);
        assert_eq!(desktop.windows[0].remote_window, None);
    }

    #[test]
    fn activating_process_restores_its_topmost_minimized_window() {
        let mut desktop = DesktopWindows::default();
        let process = ProcessId(7);
        let (first, _) = desktop.open_test(process, String::from("First"), 640, 480, true);
        let (second, _) = desktop.open_test(process, String::from("Second"), 640, 480, true);

        desktop.minimize(second);
        desktop.minimize(first);

        assert_eq!(
            desktop.activate_process(process),
            ProcessActivation::Restored(second)
        );
        assert_eq!(desktop.focused, Some(second));
        assert_eq!(
            desktop
                .windows
                .last()
                .map(|window| (window.id, window.minimized)),
            Some((second, false))
        );
    }

    #[test]
    fn activating_unknown_process_does_not_change_windows() {
        let mut desktop = DesktopWindows::default();
        desktop.open_test(ProcessId(7), String::from("Window"), 640, 480, true);
        let before = desktop.clone();

        assert_eq!(
            desktop.activate_process(ProcessId(8)),
            ProcessActivation::NoWindow
        );
        assert_eq!(desktop, before);
    }

    #[test]
    fn activating_focused_process_cycles_multiple_visible_windows() {
        let mut desktop = DesktopWindows::default();
        let process = ProcessId(7);
        let (first, _) = desktop.open_test(process, String::from("First"), 640, 480, true);
        let (second, _) = desktop.open_test(process, String::from("Second"), 640, 480, true);

        assert_eq!(desktop.focused, Some(second));
        assert_eq!(
            desktop.activate_process(process),
            ProcessActivation::Cycled(first)
        );
        assert_eq!(desktop.focused, Some(first));
        assert_eq!(desktop.windows.last().map(|window| window.id), Some(first));
    }

    #[test]
    fn activating_single_focused_window_is_stable() {
        let mut desktop = DesktopWindows::default();
        let process = ProcessId(7);
        let (window, _) = desktop.open_test(process, String::from("Window"), 640, 480, true);
        let before = desktop.clone();

        assert_eq!(
            desktop.activate_process(process),
            ProcessActivation::AlreadyFocused(window)
        );
        assert_eq!(desktop, before);
    }

    #[test]
    fn activating_inactive_process_brings_its_topmost_window_forward() {
        let mut desktop = DesktopWindows::default();
        let first_process = ProcessId(7);
        let second_process = ProcessId(8);
        let (first, _) = desktop.open_test(first_process, String::from("First"), 640, 480, true);
        desktop.open_test(second_process, String::from("Second"), 640, 480, true);

        assert_eq!(desktop.focused_process_id(), Some(second_process));
        assert_eq!(
            desktop.activate_process(first_process),
            ProcessActivation::Focused(first)
        );
        assert_eq!(desktop.focused_process_id(), Some(first_process));
        assert_eq!(desktop.windows.last().map(|window| window.id), Some(first));
    }

    #[test]
    fn focus_next_visible_cycles_z_order_and_skips_minimized_windows() {
        let mut desktop = DesktopWindows::default();
        let (first, _) = desktop.open_test(ProcessId(7), String::from("First"), 640, 480, true);
        let (second, _) = desktop.open_test(ProcessId(8), String::from("Second"), 640, 480, true);
        let (third, _) = desktop.open_test(ProcessId(9), String::from("Third"), 640, 480, true);
        desktop.minimize(second);

        assert_eq!(desktop.focused, Some(third));
        assert!(desktop.focus_next_visible());
        assert_eq!(desktop.focused, Some(first));
        assert!(desktop.focus_next_visible());
        assert_eq!(desktop.focused, Some(third));
    }
}

#[cfg(test)]
mod opening_tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn window_reveal_waits_for_content_and_restarts_only_on_restore() {
        let mut desktop = DesktopWindows::default();
        let (id, _) = desktop.open_test(ProcessId(1), "Test".into(), 640, 480, true);
        let now = Instant::now();
        assert_eq!(desktop.opening_opacity(id, false, false, now), (0, false));
        assert_eq!(
            desktop.opening_opacity(id, true, false, now + Duration::from_secs(1)),
            (0, true)
        );
        let (between, active) =
            desktop.opening_opacity(id, true, false, now + Duration::from_millis(1090));
        assert!(between > 0 && between < 255 && active);
        assert_eq!(
            desktop.opening_opacity(id, true, false, now + Duration::from_secs(2)),
            (255, false)
        );
        desktop.focus(id);
        assert_eq!(
            desktop.opening_opacity(id, true, false, now + Duration::from_secs(3)),
            (255, false)
        );
        desktop.minimize(id);
        desktop.focus(id);
        assert_eq!(
            desktop.opening_opacity(id, true, false, now + Duration::from_secs(4)),
            (0, true)
        );
    }
}

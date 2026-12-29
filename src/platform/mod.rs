mod app_manifest;

#[cfg(target_os = "linux")]
pub(crate) mod linux;

mod mochios;

use appcore::localization::Language;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

pub use crate::ipc::RemoteWindowId;

#[cfg(not(target_os = "linux"))]
pub use mochios::MochiOsPlatform;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProcessId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateWindowRequest {
    pub process_id: ProcessId,
    pub renderer: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub resizable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseWindowRequest {
    pub process_id: ProcessId,
    pub window: RemoteWindowId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowResizedNotification {
    pub process_id: ProcessId,
    pub window: RemoteWindowId,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowFocusChangedNotification {
    pub process_id: ProcessId,
    pub window: RemoteWindowId,
    pub focused: bool,
}

/// Authoritative windows composited outside Binder's own draw list.
#[derive(Clone, Debug, PartialEq)]
pub struct NativeWindow {
    pub process_id: ProcessId,
    pub window: RemoteWindowId,
    pub title: String,
    pub frame: viewkit::prelude::Rect,
    pub focused: bool,
    pub minimized: bool,
    pub resizable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClockState {
    pub date: String,
    pub time: String,
}

impl ClockState {
    pub(crate) fn compact_label(&self, language: Language) -> String {
        if self.date.is_empty() {
            return self.time.clone();
        }
        let date = compact_date(&self.date, language);
        if self.time.is_empty() {
            date
        } else {
            let separator = language.text(", ", " ");
            format!("{date}{separator}{}", self.time)
        }
    }
}

fn compact_date(date: &str, language: Language) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if let Some((month, day)) = date
        .split_whitespace()
        .next()
        .and_then(|value| value.split_once('/'))
        && let (Ok(month), Ok(day)) = (month.parse::<usize>(), day.parse::<u32>())
        && let Some(short_month) = month.checked_sub(1).and_then(|index| MONTHS.get(index))
        && (1..=31).contains(&day)
    {
        return match language {
            Language::English => format!("{day} {short_month}"),
            Language::Japanese => format!("{month}月{day}日"),
        };
    }
    date.to_owned()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotificationState {
    pub unread_count: u32,
    pub focus_enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotificationSettings {
    pub focus_enabled: bool,
    pub disabled_bundle_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserNotification {
    pub id: u64,
    pub created_at: u64,
    pub read: bool,
    pub bundle_id: String,
    pub title: String,
    pub body: String,
}

#[allow(unused)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemAction {
    Sleep,
    Restart,
    ShutDown,
    LockScreen,
    LogOut,
}

impl SystemAction {
    pub(crate) fn ends_session(self) -> bool {
        matches!(self, Self::LogOut | Self::Restart | Self::ShutDown)
    }

    // Power operations require explicit support from the guest session service.
    pub(crate) fn available(self) -> bool {
        matches!(self, Self::LockScreen | Self::LogOut)
    }
}

pub use appcore::control_center::{NetworkState, BatteryState};

/// Icon identity belongs to the application catalogue. Painting a cached
/// launcher row must not send a filesystem request on each frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppIcon {
    pub path: PathBuf,
    stamp: Option<FileStamp>,
}

impl AppIcon {
    pub fn discover(path: PathBuf) -> Self {
        let stamp = FileStamp::read(&path);
        Self { path, stamp }
    }

    pub fn still_current(&self) -> bool {
        self.stamp.is_some() && self.stamp == FileStamp::read(&self.path)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    size: u64,
    modified: Option<std::time::SystemTime>,
    identity: (u64, u64),
}
impl FileStamp {
    fn read(path: &std::path::Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            (metadata.dev(), metadata.ino())
        };
        #[cfg(not(unix))]
        let identity = (0, 0);
        Some(Self {
            size: metadata.len(),
            modified: metadata.modified().ok(),
            identity,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppInfo {
    pub root: PathBuf,
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    pub developer: String,
    pub entry: String,
    pub description: String,
    pub icon: Option<AppIcon>,
    pub resources: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextMenuEntry {
    pub command_id: u32,
    pub label: String,
    pub enabled: bool,
    pub checked: bool,
    pub destructive: bool,
    pub separator: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextMenuModel {
    pub request_id: u64,
    pub position: viewkit::prelude::Point,
    pub entries: Vec<ContextMenuEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlCenterCardRow {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlCenterCard {
    pub bundle_id: String,
    pub item_id: String,
    pub title: String,
    pub rows: Vec<ControlCenterCardRow>,
}

impl AppInfo {
    pub fn entry_path(&self) -> PathBuf {
        let path = PathBuf::from(&self.entry);

        if path.is_absolute() {
            path
        } else {
            self.root.join(path)
        }
    }
}



#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VolumeState {
    pub available: bool,
    pub muted: bool,
    pub level: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusFeedback {
    pub role: mochios_viewkit_gpu_protocol::accessibility_focus::Role,
    pub flags: u8,
    pub label: String,
    pub range: Option<mochios_viewkit_gpu_protocol::accessibility_focus::NumericRange>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemBarState {
    pub clock: ClockState,
    pub interface_language: Option<Language>,
    pub focus_feedback: Option<FocusFeedback>,
    pub japanese_input: bool,
    pub notifications: NotificationState,
    pub network: NetworkState,
    pub volume: VolumeState,
    pub battery: BatteryState,
}

impl SystemBarState {
    pub(crate) fn clock_label(&self) -> String {
        self.clock.compact_label(self.interface_language.unwrap_or(Language::English))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppLaunch {
    Ready(ProcessId),
    Starting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformError {
    ServiceUnavailable,
    InvalidResponse,
    PermissionDenied,
    TransportFailure,
    UnsupportedOperation,
    ProcessLaunchRejected { errno: u64 },
    ProcessLaunchFailed,
    AppLaunchBusy,
    ProcessTerminationFailed,
}

/// Read-only switcher data in compositor stacking order, back to front.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchWindow {
    pub process: ProcessId,
    pub token: RemoteWindowId,
    pub focused: bool,
    pub minimized: bool,
    pub title: String,
}

pub trait DesktopPlatform {
    /// Presentation policy from the shell, independent of application identity.
    /// None leaves normal desktop placement in force.
    fn set_fullscreen_work_area(
        &mut self,
        _area: Option<viewkit::prelude::Rect>,
        _scale_factor: f64,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn switch_windows(&self) -> Result<Vec<SwitchWindow>, PlatformError> {
        Ok(Vec::new())
    }

    fn activate_switch_window(&self, _process: ProcessId, _token: RemoteWindowId) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn stalled_window(&self) -> Option<CloseWindowRequest> { None }

    fn native_window_snapshot(&mut self) -> Result<Option<Vec<NativeWindow>>, PlatformError> {
        Ok(None)
    }
    fn set_deferred_window_input(
        &mut self,
        _region: Option<viewkit::prelude::Rect>,
        _slop: f32,
        _scale: f64,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
    fn native_window_preview(&self, _window: RemoteWindowId) -> Option<viewkit::image::ImageData> {
        None
    }
    fn accepts_software_keys(&self, _process: ProcessId, _window: RemoteWindowId) -> bool {
        false
    }
    fn software_key(&mut self, _process: ProcessId, _window: RemoteWindowId, _key: char) -> bool {
        false
    }
    fn system_bar_state(&self) -> Result<SystemBarState, PlatformError>;

    fn native_background_color(
        &self,
        _area: viewkit::prelude::Rect,
    ) -> Result<Option<viewkit::prelude::Color>, PlatformError> {
        Ok(None)
    }

    fn native_windows_overlap(&self, _area: viewkit::prelude::Rect) -> Result<bool, PlatformError> {
        Ok(false)
    }

    /// Returns whether maximized native window controls occupy this desktop region.
    /// Shell edge reveal must leave these controls available to the application.
    fn native_window_controls_overlap(
        &self,
        _area: viewkit::prelude::Rect,
    ) -> Result<bool, PlatformError> {
        Ok(false)
    }

    fn set_output_volume(&mut self, _level: u8) -> Result<VolumeState, PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn set_output_muted(&mut self, _muted: bool) -> Result<VolumeState, PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn set_network_enabled(&mut self, _enabled: bool) -> Result<NetworkState, PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn system_action_available(&self, action: SystemAction) -> bool {
        action.available()
    }

    fn perform_system_action(&self, action: SystemAction) -> Result<(), PlatformError>;

    fn launch_internal_window(&mut self, _entry: &str) -> Result<ProcessId, PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }
    fn register_window(
        &mut self,
        _process_id: ProcessId,
        _window: RemoteWindowId,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn request_window_close(
        &mut self,
        _process_id: ProcessId,
        _window: RemoteWindowId,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn notify_window_resized(
        &mut self,
        _notification: WindowResizedNotification,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn notify_window_focus_changed(
        &mut self,
        _notification: WindowFocusChangedNotification,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn synchronize_applications(
        &mut self,
        _active_processes: &[ProcessId],
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn application_catalog_state(&self) -> Option<viewkit::prelude::State<Vec<AppInfo>>> {
        None
    }

    fn take_create_window_requests(&mut self) -> Vec<CreateWindowRequest> {
        Vec::new()
    }

    fn take_close_window_requests(&mut self) -> Vec<CloseWindowRequest> {
        Vec::new()
    }

    fn take_exited_processes(&mut self) -> Vec<ProcessId> {
        Vec::new()
    }

    fn refresh_card(&mut self, app: &AppInfo, item: &str) -> Result<(), PlatformError> {
        appcore::ControlCenterItem::register(app.bundle_id.clone(), item.to_owned())
            .refresh().map_err(|_| PlatformError::ServiceUnavailable)
    }

    fn control_center_cards(&self) -> Vec<ControlCenterCard> {
        Vec::new()
    }

    /// 非同期の初回取得中は、空の履歴と区別する。
    fn notifications_loaded(&self) -> bool {
        true
    }

    /// 通知サービスの配信順で、新しい通知を先頭に返します。
    fn notifications(&self) -> Vec<UserNotification> {
        Vec::new()
    }

    fn notification_settings(&self) -> NotificationSettings {
        NotificationSettings::default()
    }

    fn set_notification_focus_enabled(
        &mut self,
        _enabled: bool,
    ) -> Result<NotificationSettings, PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn mark_all_notifications_read(&mut self) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn remove_notification(&mut self, _id: u64) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn clear_notifications(&mut self) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn handle_platform_message(&mut self, _message: &[u8]) -> bool {
        false
    }

    fn reload_appearance(&mut self) -> Result<bool, PlatformError> {
        Ok(false)
    }

    fn first_frame_presented(&mut self) {}

    fn refresh(&mut self) -> Result<bool, PlatformError>;

    fn take_activation_requests(&mut self) -> Vec<ProcessId> {
        Vec::new()
    }

    fn take_cancelled_closes(&mut self) -> Vec<CloseWindowRequest> {
        Vec::new()
    }
    fn take_content_changed(&mut self) -> bool {
        false
    }
    fn notify_decoration_state(
        &mut self,
        _pid: ProcessId,
        _remote: RemoteWindowId,
        _layout: viewkit::decoration::DecorationLayout,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
    fn take_window_decorations(
        &mut self,
    ) -> Vec<(
        ProcessId,
        RemoteWindowId,
        viewkit::decoration::DecorationConfig,
    )> {
        Vec::new()
    }
    fn take_window_gestures(
        &mut self,
    ) -> Vec<(ProcessId, RemoteWindowId, viewkit::geometry::Point, u32)> {
        Vec::new()
    }
    fn take_window_titles(&mut self) -> Vec<(ProcessId, RemoteWindowId, String)> {
        Vec::new()
    }

    fn get_apps(&self) -> Vec<AppInfo> {
        Vec::new()
    }

    fn take_app_launch_failures(&mut self) -> Vec<(AppInfo, PlatformError)> {
        Vec::new()
    }

    fn stop_managed_app(&mut self, _pid: ProcessId, _bundle: &str) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn launch_app(&mut self, _app: &AppInfo) -> Result<AppLaunch, PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }

    fn process_id_for_bundle(&self, _bundle_id: &str) -> Option<ProcessId> {
        None
    }

    fn activate_application(&self, _process_id: ProcessId) -> Result<(), PlatformError> {
        Ok(())
    }

    fn running_app_bundle_ids(&self) -> Vec<String> {
        Vec::new()
    }

    fn complete_context_menu(
        &mut self,
        _request_id: u64,
        _command_id: Option<u32>,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::UnsupportedOperation)
    }
}

pub fn current(
    context_menu: viewkit::prelude::State<Option<ContextMenuModel>>,
) -> Rc<RefCell<dyn DesktopPlatform>> {
    #[cfg(target_os = "linux")]
    {
        let _ = context_menu;
        Rc::new(RefCell::new(linux::LinuxPlatform::new()))
    }

    #[cfg(not(target_os = "linux"))]
    {
        Rc::new(RefCell::new(
            mochios::MochiOsPlatform::with_context_menu_state(context_menu),
        ))
    }
}

pub fn run_internal_process(entry: &str) -> Result<(), PlatformError> {
    #[cfg(target_os = "linux")]
    {
        linux::run_internal_process(entry)
    }

    #[cfg(not(target_os = "linux"))]
    {
        mochios::run_internal_process(entry)
    }
}

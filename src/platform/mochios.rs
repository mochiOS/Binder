use appcore::localization::TimeZone;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(not(target_os = "mochios"))]
use std::process::{Command, Stdio};

use crate::apps;

#[cfg(target_os = "mochios")]
mod background;
#[cfg(any(target_os = "mochios", test))]
mod background_request;
#[cfg(target_os = "mochios")]
mod catalog;
#[cfg(target_os = "mochios")]
mod context_menu;
#[cfg(target_os = "mochios")]
mod decoration;
#[cfg(any(target_os = "mochios", test))]
mod resume;
#[cfg(any(target_os = "mochios", test))]
mod events;
#[cfg(any(target_os = "mochios", test))]
mod launch;
#[cfg(any(target_os = "mochios", test))]
mod status_reader;
#[cfg(any(target_os = "mochios", test))]
mod workspace_status;

use super::{
    AppInfo, AppLaunch, ClockState, CloseWindowRequest, ContextMenuModel, ControlCenterCard,
    CreateWindowRequest, DesktopPlatform, NotificationSettings,
    PlatformError, ProcessId, RemoteWindowId, SystemAction, SystemBarState, UserNotification,
};
use viewkit::prelude::State;

#[derive(Debug)]
struct ManagedApp {
    bundle_id: String,
    child: Option<Child>,
    windows: HashSet<RemoteWindowId>,
    track_kernel_lifecycle: bool,
    linux_instance: Option<u64>,
}

const PROCESS_RECORD_SIZE: usize = 104;
#[cfg(target_os = "mochios")]
const MAX_PROCESS_RECORDS: usize = 256;
const PROCESS_STATE_TERMINATED: u64 = 4;
const APPLICATION_SCAN_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(target_os = "mochios")]
const LINUX_SERVICE_NAME: &str = "linux.service";

#[allow(unused)]
pub struct MochiOsPlatform {
    #[cfg(target_os = "mochios")]
    power: Option<(bool, bool)>,
    input_mode: viewkit::environment::InputMode,
    system_bar: SystemBarState,
    #[cfg(target_os = "mochios")]
    locale: State<Option<(appcore::localization::Language, TimeZone)>>,
    #[cfg(target_os = "mochios")]
    focus_feedback_enabled: bool,
    #[cfg(not(target_os = "mochios"))]
    apps: Vec<AppInfo>,
    #[cfg(target_os = "mochios")]
    apps: State<Vec<AppInfo>>,
    children: HashMap<ProcessId, ManagedApp>,
    // Surviving windows belong to the previous shell. They can be focused,
    // but never acquire child ownership or forced termination rights.
    recovered: HashMap<ProcessId, String>,
    #[cfg(target_os = "mochios")]
    restored: bool,
    #[cfg(target_os = "mochios")]
    desktop_resume: resume::DesktopResume,
    #[cfg(target_os = "mochios")]
    app_launches: launch::ApplicationLaunches,
    #[cfg(target_os = "mochios")]
    app_launch_failures: Vec<(AppInfo, PlatformError)>,
    create_window_requests: Vec<CreateWindowRequest>,
    close_window_requests: Vec<CloseWindowRequest>,
    exited_processes: Vec<ProcessId>,
    next_internal_pid: u32,
    next_app_scan: Option<Instant>,
    #[cfg(target_os = "mochios")]
    decoration_manager: Option<decoration::DecorationManager>,
    #[cfg(target_os = "mochios")]
    decoration_connect_attempted: bool,
    context_menu_state: State<Option<ContextMenuModel>>,
    control_center_cards: Vec<ControlCenterCard>,
    notifications: Vec<UserNotification>,
    notifications_loaded: bool,
    notification_settings: NotificationSettings,
    #[cfg(target_os = "mochios")]
    context_menu_manager: Option<context_menu::ContextMenuManager>,
    #[cfg(target_os = "mochios")]
    context_menu_connect_attempted: bool,
    #[cfg(target_os = "mochios")]
    desktop_background: Option<background::Background>,
    #[cfg(target_os = "mochios")]
    application_catalog: Option<catalog::ApplicationCatalog>,
    #[cfg(target_os = "mochios")]
    workspace_status: Option<status_reader::Reader<workspace_status::Snapshot>>,
    #[cfg(target_os = "mochios")]
    network_status: Option<status_reader::Reader<super::NetworkState>>,
    #[cfg(target_os = "mochios")]
    shell_presented: bool,
    #[cfg(target_os = "mochios")]
    desktop_ready_target: Option<mochi_user_platform::service_ready::Target>,
    #[cfg(target_os = "mochios")]
    boot_progress: Option<BootProgress>,
}

#[cfg(target_os = "mochios")]
struct BootProgress {
    endpoint: u64,
    session: u64,
    next: u64,
    until: Option<u64>,
}

#[cfg(target_os = "mochios")]
impl BootProgress {
    fn start(endpoint: u64) -> Option<Self> {
        use mochi_user_platform::boot;
        let slot = boot::system_slot().ok()?;
        if slot != u64::from(boot::BOOT_SYSTEM_SLOT_A) && slot != u64::from(boot::BOOT_SYSTEM_SLOT_B) {
            return None;
        }
        let session = std::env::var("MOCHI_SESSION_ID").ok()?.parse().ok()?;
        Some(Self { endpoint, session, next: 0, until: None })
    }

    fn report(&mut self) -> bool {
        use mochi_user_platform::{ipc, session_control, time};
        let Ok(now) = time::monotonic_milliseconds() else { return false };
        // Start at the first completed refresh, after session publication.
        if now >= *self.until.get_or_insert_with(|| now.saturating_add(60_000)) {
            return false;
        }
        if now >= self.next {
            self.next = now.saturating_add(1_000);
            // Never block the UI or retry a stale event when the queue is full.
            let _ = ipc::send(self.endpoint, &session_control::desktop_progress(self.session, now));
        }
        true
    }
}

impl MochiOsPlatform {
    #[allow(unused)]
    pub fn new() -> Self {
        Self::with_context_menu_state(State::new(None))
    }

    pub fn with_context_menu_state(context_menu_state: State<Option<ContextMenuModel>>) -> Self {
        Self {
            #[cfg(target_os = "mochios")]
            power: None,
            system_bar: SystemBarState::default(),
            #[cfg(target_os = "mochios")]
            locale: State::new(None),
            #[cfg(target_os = "mochios")]
            focus_feedback_enabled: false,
            input_mode: viewkit::environment::InputMode::Pointer,
            #[cfg(not(target_os = "mochios"))]
            apps: read_apps(),
            #[cfg(target_os = "mochios")]
            apps: State::new(Vec::new()),
            children: HashMap::new(),
            recovered: HashMap::new(),
            #[cfg(target_os = "mochios")]
            restored: false,
            #[cfg(target_os = "mochios")]
            desktop_resume: Default::default(),
            #[cfg(target_os = "mochios")]
            app_launches: launch::ApplicationLaunches::default(),
            #[cfg(target_os = "mochios")]
            app_launch_failures: Vec::new(),
            create_window_requests: Vec::new(),
            close_window_requests: Vec::new(),
            exited_processes: Vec::new(),
            next_internal_pid: 0x4000_0000,
            next_app_scan: None,
            #[cfg(target_os = "mochios")]
            decoration_manager: None,
            #[cfg(target_os = "mochios")]
            decoration_connect_attempted: false,
            context_menu_state,
            control_center_cards: Vec::new(),
            notifications: Vec::new(),
            notifications_loaded: false,
            notification_settings: NotificationSettings::default(),
            #[cfg(target_os = "mochios")]
            context_menu_manager: None,
            #[cfg(target_os = "mochios")]
            context_menu_connect_attempted: false,
            #[cfg(target_os = "mochios")]
            desktop_background: None,
            #[cfg(target_os = "mochios")]
            application_catalog: None,
            #[cfg(target_os = "mochios")]
            workspace_status: None,
            #[cfg(target_os = "mochios")]
            network_status: None,
            #[cfg(target_os = "mochios")]
            shell_presented: false,
            #[cfg(target_os = "mochios")]
            desktop_ready_target: mochi_user_platform::service_ready::take_bootstrap_target(),
            #[cfg(target_os = "mochios")]
            boot_progress: None,
        }
    }

    #[cfg(target_os = "mochios")]
    fn start_application_catalog(&mut self) {
        match catalog::ApplicationCatalog::start(self.apps.clone(), self.locale.clone()) {
            Ok(catalog) => self.application_catalog = Some(catalog),
            Err(error) => mochi_user_platform::logln!(
                "Binder.app: application catalog worker failed: {error}"
            ),
        }
    }

    #[cfg(target_os = "mochios")]
    fn apply_workspace_status(&mut self, snapshot: workspace_status::Snapshot) -> bool {
        let mut changed = false;
        if let Some(cards) = snapshot.cards
            && self.control_center_cards != cards
        {
            self.control_center_cards = cards;
            changed = true;
        }
        if let Some(notifications) = snapshot.notifications
            && (!self.notifications_loaded || self.notifications != notifications)
        {
            self.notifications_loaded = true;
            self.system_bar.notifications.unread_count = notifications.iter()
                .filter(|notification| !notification.read)
                .count() as u32;
            self.notifications = notifications;
            changed = true;
        }
        if let Some(settings) = snapshot.notification_settings
            && self.notification_settings != settings
        {
            self.system_bar.notifications.focus_enabled = settings.focus_enabled;
            self.notification_settings = settings;
            changed = true;
        }
        changed
    }

    #[cfg(target_os = "mochios")]
    fn invalidate_workspace_status(&mut self) {
        if let Some(reader) = self.workspace_status.as_mut() {
            reader.invalidate();
        }
    }

    #[cfg(target_os = "mochios")]
    fn start_background(&mut self) {
        if self.desktop_background.is_some() {
            return;
        }
        match background::Background::start() {
            Ok(background) => {
                self.desktop_background = Some(background);
            }
            Err(error) => {
                mochi_user_platform::logln!("Binder.app: desktop background worker failed: {error}")
            }
        }
    }

    #[cfg(not(target_os = "mochios"))]
    fn replace_apps_if_changed(&mut self, discovered: Vec<AppInfo>) -> bool {
        if self.apps == discovered {
            return false;
        }
        self.apps = discovered;
        true
    }

    fn next_process_id(&mut self) -> ProcessId {
        let process_id = ProcessId(self.next_internal_pid);
        self.next_internal_pid = self.next_internal_pid.saturating_add(1).max(0x4000_0000);
        process_id
    }

    fn launch_internal_renderer(
        &mut self,
        entry: &str,
        bundle_id: String,
    ) -> Result<ProcessId, PlatformError> {
        if let Some(process_id) = self.process_for_bundle(&bundle_id) {
            return Ok(process_id);
        }

        let process_id = self.next_process_id();
        self.children.insert(
            process_id,
            ManagedApp {
                bundle_id,
                child: None,
                windows: HashSet::new(),
                track_kernel_lifecycle: false,
                linux_instance: None,
            },
        );

        for request in create_internal_window_requests(process_id, entry) {
            self.create_window_requests.push(request);
        }

        Ok(process_id)
    }

    #[cfg(not(target_os = "mochios"))]
    fn spawn_entry(&mut self, app: &AppInfo) -> Result<AppLaunch, PlatformError> {
        let (process_id, child) = spawn_application(app, self.input_mode)?;
        self.record_spawned_app(process_id, app.bundle_id.clone(), child);
        Ok(AppLaunch::Ready(process_id))
    }

    #[cfg(target_os = "mochios")]
    fn spawn_entry(&mut self, app: &AppInfo) -> Result<AppLaunch, PlatformError> {
        let input_mode = self.input_mode;
        self.app_launches.start(app, move |app| spawn_application(app, input_mode))?;
        Ok(AppLaunch::Starting)
    }

    fn record_spawned_app(&mut self, process_id: ProcessId, bundle_id: String, child: Option<Child>) {
        self.children.insert(
            process_id,
            ManagedApp {
                bundle_id,
                child,
                windows: HashSet::new(),
                track_kernel_lifecycle: true,
                linux_instance: None,
            },
        );
    }

    #[cfg(target_os = "mochios")]
    fn collect_app_launches(&mut self) {
        for (app, result) in self.app_launches.take_finished() {
            match result {
                Ok(process_id) => self.record_spawned_app(process_id, app.bundle_id, None),
                Err(error) => self.app_launch_failures.push((app, error)),
            }
        }
    }

    fn process_for_bundle(&self, bundle_id: &str) -> Option<ProcessId> {
        self.children
            .iter()
            .find_map(|(process_id, child)| (child.bundle_id == bundle_id).then_some(*process_id))
            .or_else(|| self.recovered.iter().find_map(|(pid, id)| (id == bundle_id).then_some(*pid)))
    }

    #[cfg(target_os = "mochios")]
    fn recover_windows(&mut self) -> bool {
        if self.restored || self.decoration_manager.is_none() || self.apps.get().is_empty() {
            return false;
        }
        let Ok(windows) = self.switch_windows() else { return false };
        let Ok(records) = process_records() else { return false };
        let apps = self.apps.get();
        let live = decode_live_process_ids(&records, MAX_PROCESS_RECORDS);
        for record in records.chunks_exact(PROCESS_RECORD_SIZE) {
            let pid = ProcessId(u64::from_ne_bytes(record[..8].try_into().unwrap()) as u32);
            if self.children.contains_key(&pid) || !live.contains(&pid)
                || !windows.iter().any(|w| w.process == pid) {
                continue;
            }
            let name = record[48..].split(|b| *b == 0).next().unwrap_or_default();
            if let Some(app) = apps.iter().find(|a| a.bundle_id.as_bytes() == name) {
                self.recovered.insert(pid, app.bundle_id.clone());
            }
        }
        self.restored = true;
        !self.recovered.is_empty()
    }

    fn reap_exited_children(&mut self) -> Result<bool, PlatformError> {
        let mut exited = Vec::new();

        for (process_id, managed) in &mut self.children {
            let Some(child) = managed.child.as_mut() else {
                continue;
            };

            match child.try_wait() {
                Ok(Some(_)) => exited.push(*process_id),
                Ok(None) => {}
                Err(_) => return Err(PlatformError::ProcessTerminationFailed),
            }
        }

        let changed = !exited.is_empty();
        for process_id in exited {
            self.children.remove(&process_id);
            self.exited_processes.push(process_id);
        }

        #[cfg(target_os = "mochios")]
        let changed = {
            let linux_instances: Vec<(ProcessId, u64)> = self
                .children
                .iter()
                .filter_map(|(process_id, managed)| {
                    managed
                        .linux_instance
                        .map(|instance| (*process_id, instance))
                })
                .collect();
            let mut retained_linux = HashSet::new();
            for (_, instance) in linux_instances {
                match linux_application_is_running(instance) {
                    Ok(true) => {
                        retained_linux.insert(instance);
                    }
                    Ok(false) => {}
                    Err(error) => {
                        retained_linux.insert(instance);
                        binder_error!(
                            "failed to query Linux application instance {instance}: {error:?}"
                        );
                    }
                }
            }
            let mut changed = self.remove_exited_linux_processes(&retained_linux) || changed;

            if self
                .children
                .values()
                .any(|managed| managed.track_kernel_lifecycle)
                || !self.recovered.is_empty()
            {
                let live_processes = inspect_live_processes()?;
                let previous = self.recovered.len();
                self.recovered.retain(|pid, _| live_processes.contains(pid));
                changed |= self.recovered.len() != previous;
                changed = self.remove_exited_kernel_processes(&live_processes) || changed;
            }
            changed
        };

        Ok(changed)
    }

    fn remove_exited_kernel_processes(&mut self, live_processes: &HashSet<ProcessId>) -> bool {
        let exited: Vec<ProcessId> = self
            .children
            .iter()
            .filter_map(|(process_id, managed)| {
                (managed.track_kernel_lifecycle && !live_processes.contains(process_id))
                    .then_some(*process_id)
            })
            .collect();
        let changed = !exited.is_empty();
        for process_id in exited {
            self.children.remove(&process_id);
            self.exited_processes.push(process_id);
        }
        changed
    }

    fn remove_exited_linux_processes(&mut self, running_instances: &HashSet<u64>) -> bool {
        let exited: Vec<ProcessId> = self
            .children
            .iter()
            .filter_map(|(process_id, managed)| {
                managed
                    .linux_instance
                    .filter(|instance| !running_instances.contains(instance))
                    .map(|_| *process_id)
            })
            .collect();
        let changed = !exited.is_empty();
        for process_id in exited {
            self.children.remove(&process_id);
            self.exited_processes.push(process_id);
        }
        changed
    }

    #[cfg(target_os = "mochios")]
    fn launch_linux_bundle(&mut self, app: &AppInfo) -> Result<ProcessId, PlatformError> {
        if let Some(process_id) = self.process_for_bundle(&app.bundle_id) {
            return Ok(process_id);
        }
        let declared = app
            .entry
            .strip_prefix("linux:")
            .filter(|declared| *declared == app.bundle_id)
            .ok_or(PlatformError::ProcessLaunchFailed)?;
        let user = std::env::var("USER")
            .ok()
            .filter(|user| !user.is_empty())
            .ok_or(PlatformError::ProcessLaunchFailed)?;
        let instance = launch_linux_bundle(declared, &user)?;
        let process_id = self.next_process_id();
        self.children.insert(
            process_id,
            ManagedApp {
                bundle_id: app.bundle_id.clone(),
                child: None,
                windows: HashSet::new(),
                track_kernel_lifecycle: false,
                linux_instance: Some(instance),
            },
        );
        Ok(process_id)
    }
}

fn decode_live_process_ids(buffer: &[u8], record_count: usize) -> HashSet<ProcessId> {
    buffer
        .chunks_exact(PROCESS_RECORD_SIZE)
        .take(record_count)
        .filter_map(|record| {
            let pid = u64::from_ne_bytes(record.get(0..8)?.try_into().ok()?);
            let state = u64::from_ne_bytes(record.get(16..24)?.try_into().ok()?);
            (pid != 0 && pid <= u32::MAX as u64 && state != PROCESS_STATE_TERMINATED)
                .then_some(ProcessId(pid as u32))
        })
        .collect()
}

#[cfg(target_os = "mochios")]
fn inspect_live_processes() -> Result<HashSet<ProcessId>, PlatformError> {
    let records = process_records()?;
    Ok(decode_live_process_ids(&records, MAX_PROCESS_RECORDS))
}

#[cfg(target_os = "mochios")]
fn process_records() -> Result<Vec<u8>, PlatformError> {
    use mochi_user_syscall as syscall;

    let mut records = vec![0u8; PROCESS_RECORD_SIZE * MAX_PROCESS_RECORDS];
    let count = syscall::call2(
        syscall::SyscallNumber::ListProcesses,
        records.as_mut_ptr() as u64,
        records.len() as u64,
    )
    .map_err(|_| PlatformError::ProcessTerminationFailed)?;
    let count = usize::try_from(count)
        .unwrap_or(MAX_PROCESS_RECORDS)
        .min(MAX_PROCESS_RECORDS);
    records.truncate(count * PROCESS_RECORD_SIZE);
    Ok(records)
}

#[cfg(target_os = "mochios")]
fn spawn_application(
    app: &AppInfo,
    input: viewkit::environment::InputMode,
) -> Result<ProcessId, PlatformError> {
    const CAPABILITY_SERVICE_NAME: &str = "capability.service";
    use mochi_user_syscall as syscall;

    let executable = app.entry_path();
    let executable = executable
        .to_str()
        .ok_or(PlatformError::ProcessLaunchFailed)?;
    let mut environment = session_environment_arguments();
    environment.push(format!(
        "{EXEC_MANIFEST_ENV_PREFIX}{}={}",
        viewkit::environment::INPUT_MODE_ENV,
        input.as_str()
    ));
    let request = encode_spawn_app_request_with_environment(
        executable,
        shell_endpoint_from_environment(),
        prompt_is_interactive(),
        &environment,
    )?;
    let endpoint = syscall::call2(
        syscall::SyscallNumber::FindProcessByName,
        CAPABILITY_SERVICE_NAME.as_ptr() as u64,
        CAPABILITY_SERVICE_NAME.len() as u64,
    )
    .map_err(|error| {
        binder_error!("failed to find capability.service: {error:?}");
        PlatformError::ProcessLaunchFailed
    })?;
    if endpoint == 0 {
        binder_error!("failed to find capability.service: invalid endpoint");
        return Err(PlatformError::ProcessLaunchFailed);
    }

    let mut reply = [0u8; 16];
    let posix_endpoint =
        mochi_user_platform::handle::inherited(mochios_posix_protocol::CONTROL_HANDLE_KEY)
            .map_err(|_| PlatformError::ProcessLaunchFailed)?;
    let destination = u32::try_from(endpoint).map_err(|_| PlatformError::ProcessLaunchFailed)?;
    let client = mochios_posix_client::Client::new(
        mochios_posix_client::SyscallEndpointTransport::new(posix_endpoint),
    );
    let scope = client.create_read_scope().map_err(|error| {
        binder_error!("failed to capture application launch scope: {error:?}");
        PlatformError::ProcessLaunchFailed
    })?;
    let mut handles = mochi_user_platform::ipc::IpcObjectHandles::default();
    handles.count = 2;
    handles.handles[0].handle = posix_endpoint;
    handles.handles[0].rights = syscall::HANDLE_RIGHT_SEND
        | syscall::HANDLE_RIGHT_DUPLICATE
        | syscall::HANDLE_RIGHT_TRANSFER;
    handles.handles[1].handle = scope.handle;
    handles.handles[1].rights = mochios_posix_protocol::read_scope::ATTACH_RIGHTS;
    let message = mochi_user_platform::ipc::call_object_handles(
        destination,
        &request,
        &mut reply,
        &mut handles,
    );
    let _ = mochi_user_platform::handle::close(scope.handle);
    let message = message.map_err(|error| {
        binder_error!("capability.service app launch request failed: {error:?}");
        PlatformError::ProcessLaunchFailed
    })?;
    let reply_len = (message & 0xffff_ffff) as usize;
    if handles.count != 0 || reply_len != reply.len() {
        for attachment in handles.handles.iter().take(handles.count as usize) {
            let _ = mochi_user_platform::handle::close(attachment.handle);
        }
        binder_error!("capability.service returned a short app launch reply");
        return Err(PlatformError::ProcessLaunchFailed);
    }

    let status = u64::from_le_bytes(
        reply[..8]
            .try_into()
            .map_err(|_| PlatformError::InvalidResponse)?,
    );
    if status != 0 {
        binder_error!("capability.service rejected app launch: errno={status}");
        return Err(PlatformError::ProcessLaunchRejected { errno: status });
    }
    let pid = u64::from_le_bytes(
        reply[8..]
            .try_into()
            .map_err(|_| PlatformError::InvalidResponse)?,
    );
    if pid == 0 || pid > u32::MAX as u64 {
        binder_error!("capability.service returned an invalid app pid");
        return Err(PlatformError::InvalidResponse);
    }

    Ok(ProcessId(pid as u32))
}

#[cfg(not(target_os = "mochios"))]
fn spawn_application(
    app: &AppInfo,
    input: viewkit::environment::InputMode,
) -> Result<(ProcessId, Option<Child>), PlatformError> {
    let executable = app.entry_path();
    if !executable.is_file() {
        return Err(PlatformError::ProcessLaunchFailed);
    }

    let child = Command::new(&executable)
        .env(viewkit::environment::INPUT_MODE_ENV, input.as_str())
        .env("MOCHI_EXECUTABLE_PATH", executable.as_os_str())
        .env("MOCHI_APP_BUNDLE_PATH", app.root.as_os_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|_| PlatformError::ProcessLaunchFailed)?;
    Ok((ProcessId(child.id()), Some(child)))
}

const SPAWN_APP_OPCODE: u32 = 0x4150_5053;
const SPAWN_APP_HEADER_LEN: usize = 24;
const EXEC_MANIFEST_ENV_PREFIX: &str = "__MNU_EXEC_ENV=";
const SESSION_ENVIRONMENT_NAMES: [&str; 4] = ["HOME", "USER", "LOGNAME", "SHELL"];

fn encode_spawn_app_request(
    executable: &str,
    shell_endpoint: u64,
    interactive: bool,
) -> Result<Vec<u8>, PlatformError> {
    encode_spawn_app_request_with_environment(executable, shell_endpoint, interactive, &[])
}

fn encode_spawn_app_request_with_environment(
    executable: &str,
    shell_endpoint: u64,
    interactive: bool,
    environment: &[String],
) -> Result<Vec<u8>, PlatformError> {
    if executable.is_empty() || !executable.starts_with('/') || executable.as_bytes().contains(&0) {
        return Err(PlatformError::ProcessLaunchFailed);
    }
    if environment.iter().any(|item| item.as_bytes().contains(&0)) {
        return Err(PlatformError::ProcessLaunchFailed);
    }

    let payload_len =
        executable.len() + 1 + environment.iter().map(|item| item.len() + 1).sum::<usize>();
    let mut request = vec![0u8; SPAWN_APP_HEADER_LEN + payload_len];
    request[0..4].copy_from_slice(&SPAWN_APP_OPCODE.to_le_bytes());
    request[8..16].copy_from_slice(&shell_endpoint.to_le_bytes());
    request[16] = u8::from(interactive);
    let mut cursor = SPAWN_APP_HEADER_LEN;
    request[cursor..cursor + executable.len()].copy_from_slice(executable.as_bytes());
    cursor += executable.len() + 1;
    for item in environment {
        request[cursor..cursor + item.len()].copy_from_slice(item.as_bytes());
        cursor += item.len() + 1;
    }
    Ok(request)
}

fn session_environment_arguments() -> Vec<String> {
    SESSION_ENVIRONMENT_NAMES
        .iter()
        .filter_map(|name| {
            std::env::var(name)
                .ok()
                .map(|value| format!("{EXEC_MANIFEST_ENV_PREFIX}{name}={value}"))
        })
        .collect()
}

#[cfg(target_os = "mochios")]
fn shell_endpoint_from_environment() -> u64 {
    std::env::var("MOCHI_SHELL_ENDPOINT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

#[cfg(target_os = "mochios")]
fn prompt_is_interactive() -> bool {
    std::env::var("MOCHI_PROMPT_MODE").as_deref() == Ok("interactive")
}

impl Default for MochiOsPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopPlatform for MochiOsPlatform {
    #[cfg(target_os = "mochios")]
    fn system_action_available(&self, action: SystemAction) -> bool {
        match action {
            SystemAction::ShutDown => self.power.is_some_and(|p| p.0),
            SystemAction::Restart => self.power.is_some_and(|p| p.1),
            _ => action.available(),
        }
    }

    fn set_fullscreen_work_area(
        &mut self,
        area: Option<viewkit::prelude::Rect>,
        scale: f64,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            if self.decoration_manager.is_none() {
                self.decoration_manager = Some(
                    decoration::DecorationManager::connect()
                        .map_err(|_| PlatformError::ServiceUnavailable)?,
                );
                self.decoration_connect_attempted = true;
            }
            self.decoration_manager
                .as_mut()
                .ok_or(PlatformError::ServiceUnavailable)?
                .set_work_area(area, scale)
                .map_err(|_| PlatformError::InvalidResponse)?;
            self.input_mode = if area.is_some() {
                viewkit::environment::InputMode::Touch
            } else {
                viewkit::environment::InputMode::Pointer
            };
            return Ok(());
        }
        #[cfg(not(target_os = "mochios"))]
        {
            let _ = (area, scale);
            Err(PlatformError::UnsupportedOperation)
        }
    }

    #[cfg(target_os = "mochios")]
    fn switch_windows(&self) -> Result<Vec<super::SwitchWindow>, PlatformError> {
        let manager = self.decoration_manager.as_ref().ok_or(PlatformError::ServiceUnavailable)?;
        manager.switch_windows().map_err(|_| PlatformError::TransportFailure)
    }

    #[cfg(target_os = "mochios")]
    fn activate_switch_window(&self, process: ProcessId, token: RemoteWindowId) -> Result<(), PlatformError> {
        if !self.switch_windows()?.iter().any(|w| w.process == process && w.token == token) {
            return Err(PlatformError::InvalidResponse);
        }
        let activated = self.decoration_manager.as_ref()
            .ok_or(PlatformError::ServiceUnavailable)?
            .activate(process)
            .map_err(|_| PlatformError::PermissionDenied)?;
        activated.then_some(()).ok_or(PlatformError::InvalidResponse)
    }

    #[cfg(target_os = "mochios")]
    fn stalled_window(&self) -> Option<CloseWindowRequest> {
        self.decoration_manager.as_ref()?.stalled_window()
    }

    fn native_window_snapshot(
        &mut self,
    ) -> Result<Option<Vec<super::NativeWindow>>, PlatformError> {
        #[cfg(target_os = "mochios")]
        if let Some(manager) = self.decoration_manager.as_mut() {
            return manager
                .snapshot()
                .map_err(|_| PlatformError::TransportFailure);
        }
        Ok(None)
    }

    fn set_deferred_window_input(
        &mut self,
        region: Option<viewkit::prelude::Rect>,
        slop: f32,
        scale: f64,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "mochios")]
        if let Some(manager) = self.decoration_manager.as_mut() {
            return manager
                .set_deferred_input(region, slop, scale)
                .map_err(|_| PlatformError::InvalidResponse);
        }
        let _ = (region, slop, scale);
        Ok(())
    }

    fn native_window_preview(&self, window: RemoteWindowId) -> Option<viewkit::image::ImageData> {
        #[cfg(target_os = "mochios")]
        if let Some(manager) = &self.decoration_manager {
            return manager.preview(window);
        }
        let _ = window;
        None
    }

    fn accepts_software_keys(&self, process: ProcessId, window: RemoteWindowId) -> bool {
        #[cfg(target_os = "mochios")]
        if let Some(manager) = &self.decoration_manager {
            return manager.accepts_software_keys(process, window);
        }
        let _ = (process, window);
        false
    }

    fn software_key(&mut self, process: ProcessId, window: RemoteWindowId, key: char) -> bool {
        #[cfg(target_os = "mochios")]
        if let Some(manager) = &self.decoration_manager {
            return manager.software_key(process, window, key);
        }
        let _ = (process, window, key);
        false
    }

    fn notify_window_resized(
        &mut self,
        notification: super::WindowResizedNotification,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "mochios")]
        if let Some(manager) = self
            .decoration_manager
            .as_ref()
            .filter(|manager| manager.owns(notification.process_id, notification.window))
        {
            return manager
                .resize(notification.process_id, notification.window)
                .map_err(|_| PlatformError::PermissionDenied);
        }
        if self
            .children
            .get(&notification.process_id)
            .is_some_and(|child| child.windows.contains(&notification.window))
        {
            return Ok(()); // Internal renderer already consumes Binder's layout.
        }
        Err(PlatformError::UnsupportedOperation)
    }

    fn notify_window_focus_changed(
        &mut self,
        notification: super::WindowFocusChangedNotification,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "mochios")]
        if let Some(manager) = self
            .decoration_manager
            .as_ref()
            .filter(|manager| manager.owns(notification.process_id, notification.window))
        {
            return manager
                .focus(
                    notification.process_id,
                    notification.window,
                    notification.focused,
                )
                .map_err(|_| PlatformError::PermissionDenied);
        }
        if self
            .children
            .get(&notification.process_id)
            .is_some_and(|child| child.windows.contains(&notification.window))
        {
            return Ok(());
        }
        Err(PlatformError::UnsupportedOperation)
    }
    fn system_bar_state(&self) -> Result<SystemBarState, PlatformError> {
        Ok(self.system_bar.clone())
    }

    fn native_background_color(
        &self,
        area: viewkit::prelude::Rect,
    ) -> Result<Option<viewkit::prelude::Color>, PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            if !self.shell_presented {
                return Ok(None);
            }
            self.decoration_manager
                .as_ref()
                .ok_or(PlatformError::ServiceUnavailable)?
                .background_color(area)
                .map_err(|_| PlatformError::TransportFailure)
        }
        #[cfg(not(target_os = "mochios"))]
        {
            let _ = area;
            Ok(None)
        }
    }

    fn native_windows_overlap(&self, area: viewkit::prelude::Rect) -> Result<bool, PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            if !self.shell_presented {
                return Ok(false);
            }
            self.decoration_manager
                .as_ref()
                .ok_or(PlatformError::ServiceUnavailable)?
                .windows_overlap(area)
                .map_err(|_| PlatformError::TransportFailure)
        }
        #[cfg(not(target_os = "mochios"))]
        {
            let _ = area;
            Ok(false)
        }
    }

    fn native_window_controls_overlap(
        &self,
        area: viewkit::prelude::Rect,
    ) -> Result<bool, PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            if !self.shell_presented {
                return Ok(false);
            }
            self.decoration_manager
                .as_ref()
                .ok_or(PlatformError::ServiceUnavailable)?
                .window_controls_overlap(area)
                .map_err(|_| PlatformError::TransportFailure)
        }
        #[cfg(not(target_os = "mochios"))]
        {
            let _ = area;
            Ok(false)
        }
    }

    fn reload_appearance(&mut self) -> Result<bool, PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            self.focus_feedback_enabled = read_focus_feedback_preference();
            if let Some(manager) = self.decoration_manager.as_mut() {
                manager.redraw_for_appearance().map_err(|_| PlatformError::TransportFailure)?;
            }
            if let Some(background) = &self.desktop_background {
                background
                    .reload()
                    .map_err(|_| PlatformError::TransportFailure)?;
            }
            let cleared = !self.focus_feedback_enabled && self.system_bar.focus_feedback.take().is_some();
            return Ok(cleared);
        }
        #[cfg(not(target_os = "mochios"))]
        {
            Ok(false)
        }
    }

    fn first_frame_presented(&mut self) {
        #[cfg(target_os = "mochios")]
        {
            self.shell_presented = true;
            // A usable shell frame is ready while the wallpaper is still loading.
            if let Some(target) = self.desktop_ready_target.take() {
                match mochi_user_platform::service_ready::notify(target, 0) {
                    Ok(_) => self.boot_progress = BootProgress::start(target.endpoint),
                    Err(error) => {
                        let _ = mochi_user_platform::logger::write_status_fmt(format_args!(
                            "Binder.app: desktop ready notification failed: {error:?}\n"
                        ));
                    }
                }
            }
            self.next_app_scan = Instant::now().checked_add(APPLICATION_SCAN_INTERVAL);
            self.start_application_catalog();
            self.start_background();
            match status_reader::Reader::start("binder-workspace-status", workspace_status::read) {
                Ok(reader) => self.workspace_status = Some(reader),
                Err(error) => binder_error!("Binder workspace reader unavailable: {error}"),
            }
            if self.network_status.is_none() {
                match status_reader::Reader::start("binder-network-status", read_network_state) {
                    Ok(reader) => self.network_status = Some(reader),
                    Err(error) => binder_error!("Binder network reader unavailable: {error}"),
                }
            }
        }
    }

    fn set_network_enabled(&mut self, enabled: bool) -> Result<super::NetworkState, PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            super::NetworkState::request_enabled(enabled)
                .map_err(|_| PlatformError::TransportFailure)?;
            if let Some(reader) = self.network_status.as_mut() {
                reader.invalidate();
            }
            let state = read_network_state();
            self.system_bar.network = state.clone();
            Ok(state)
        }
        #[cfg(not(target_os = "mochios"))]
        {
            let _ = enabled;
            Err(PlatformError::UnsupportedOperation)
        }
    }

    fn perform_system_action(&self, action: SystemAction) -> Result<(), PlatformError> {
        #[cfg(not(target_os = "mochios"))]
        {
            let _ = action;
            return Err(PlatformError::UnsupportedOperation);
        }
        #[cfg(target_os = "mochios")]
        {
            use mochi_user_platform::session_control::Action;
            let request = match action {
                SystemAction::LockScreen => Action::Lock,
                SystemAction::LogOut => Action::LogOut,
                SystemAction::Restart => Action::Restart,
                SystemAction::ShutDown => Action::ShutDown,
                SystemAction::Sleep => return Err(PlatformError::UnsupportedOperation),
            };
            request_session_action(request)?;
            if action.ends_session() {
                viewkit::request_exit();
            }
            Ok(())
        }
    }

    fn launch_internal_window(&mut self, entry: &str) -> Result<ProcessId, PlatformError> {
        self.launch_internal_renderer(entry, String::from(internal_bundle_id(entry)))
    }

    fn register_window(
        &mut self,
        process_id: ProcessId,
        window: RemoteWindowId,
    ) -> Result<(), PlatformError> {
        let child = self
            .children
            .get_mut(&process_id)
            .ok_or(PlatformError::ServiceUnavailable)?;
        child.windows.insert(window);
        Ok(())
    }

    fn request_window_close(
        &mut self,
        process_id: ProcessId,
        window: RemoteWindowId,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "mochios")]
        if let Some(manager) = self
            .decoration_manager
            .as_ref()
            .filter(|manager| manager.owns(process_id, window))
        {
            return manager
                .close(process_id, window)
                .map_err(|_| PlatformError::PermissionDenied);
        }
        let Some(child) = self.children.get_mut(&process_id) else {
            return Ok(());
        };

        if !child.windows.remove(&window) {
            return Ok(());
        }

        self.close_window_requests
            .push(CloseWindowRequest { process_id, window });
        if child.child.is_none() && child.windows.is_empty() {
            self.children.remove(&process_id);
            self.exited_processes.push(process_id);
        }
        Ok(())
    }

    fn synchronize_applications(
        &mut self,
        _active_processes: &[ProcessId],
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "mochios")]
        if !self.shell_presented {
            return Ok(());
        }
        let now = Instant::now();
        if self.next_app_scan.is_some_and(|next| now < next) {
            return Ok(());
        }
        self.next_app_scan = now.checked_add(APPLICATION_SCAN_INTERVAL);
        #[cfg(target_os = "mochios")]
        if let Some(catalog) = &self.application_catalog {
            catalog.scan();
        } else {
            self.start_application_catalog();
        }
        #[cfg(not(target_os = "mochios"))]
        self.replace_apps_if_changed(read_apps());
        Ok(())
    }

    fn application_catalog_state(&self) -> Option<State<Vec<AppInfo>>> {
        #[cfg(target_os = "mochios")]
        {
            Some(self.apps.clone())
        }
        #[cfg(not(target_os = "mochios"))]
        {
            None
        }
    }

    fn take_create_window_requests(&mut self) -> Vec<CreateWindowRequest> {
        std::mem::take(&mut self.create_window_requests)
    }

    fn take_close_window_requests(&mut self) -> Vec<CloseWindowRequest> {
        std::mem::take(&mut self.close_window_requests)
    }

    fn take_exited_processes(&mut self) -> Vec<ProcessId> {
        std::mem::take(&mut self.exited_processes)
    }

    fn handle_platform_message(&mut self, message: &[u8]) -> bool {
        #[cfg(target_os = "mochios")]
        {
            use mochi_user_platform::logger::write_status_fmt;

            if let Some(manager) = self.context_menu_manager.as_mut()
                && events::event_handled(
                    manager.handle_message(message, &self.context_menu_state),
                    |error| {
                        write_status_fmt(format_args!(
                            "Binder.app: context menu event failed: {error}\n"
                        ))
                    },
                )
            {
                return true;
            }
            if let Some(manager) = self.decoration_manager.as_mut() {
                return events::event_handled(manager.handle_message(message), |error| {
                    write_status_fmt(format_args!(
                        "Binder.app: decoration event failed: {error}\n"
                    ))
                });
            }
        }
        #[cfg(not(target_os = "mochios"))]
        let _ = message;
        false
    }

    fn refresh(&mut self) -> Result<bool, PlatformError> {
        // The initial shell uses local state. Connecting to the compositor or
        // polling session services here can block the frame that makes it ready.
        #[cfg(target_os = "mochios")]
        if !self.shell_presented {
            return Ok(false);
        }

        // Do not call the session manager while it waits for shell readiness.
        #[cfg(target_os = "mochios")]
        if self.power.is_none() {
            use mochi_user_platform::session_control::Action;
            self.power = Some((
                request_session_action(Action::CanShutDown).is_ok(),
                request_session_action(Action::CanRestart).is_ok(),
            ));
        }

        // TODO
        // time.service
        // notification.service
        // network.service
        // audio.service
        //
        // から状態を取得またはイベントを受信する。
        #[cfg(target_os = "mochios")]
        if !self.decoration_connect_attempted {
            self.decoration_connect_attempted = true;
            self.focus_feedback_enabled = read_focus_feedback_preference();
            match decoration::DecorationManager::connect() {
                Ok(manager) => self.decoration_manager = Some(manager),
                Err(error) => binder_error!("Binder decoration manager unavailable: {error}"),
            }
        }
        #[cfg(target_os = "mochios")]
        if !self.context_menu_connect_attempted {
            self.context_menu_connect_attempted = true;
            match context_menu::ContextMenuManager::connect() {
                Ok(manager) => self.context_menu_manager = Some(manager),
                Err(error) => binder_error!("Binder context menu manager unavailable: {error}"),
            }
        }

        #[cfg(target_os = "mochios")]
        self.collect_app_launches();
        let children_changed = self.reap_exited_children()?;
        #[cfg(target_os = "mochios")]
        let children_changed = self.recover_windows() || children_changed;
        #[cfg(target_os = "mochios")]
        if self.restored { self.resume_desktop(); }
        #[cfg(target_os = "mochios")]
        let locale = self.locale.get();
        #[cfg(target_os = "mochios")]
        let (language, zone) = (locale.map(|l| l.0), locale.map(|l| l.1).unwrap_or_default());
        #[cfg(not(target_os = "mochios"))]
        let zone = TimeZone::Utc;
        #[cfg(not(target_os = "mochios"))]
        let language = Some(appcore::localization::Language::current());
        let language_changed = self.system_bar.interface_language != language;
        self.system_bar.interface_language = language;
        let clock = read_clock(zone)?;
        let clock_changed = self.system_bar.clock != clock;
        if clock_changed {
            self.system_bar.clock = clock;
        }

        let japanese_input = viewkit::platform::input_method::enabled().unwrap_or(false);
        let input_method_changed = self.system_bar.japanese_input != japanese_input;
        if input_method_changed {
            self.system_bar.japanese_input = japanese_input;
        }

        #[cfg(target_os = "mochios")]
        let network_changed = if let Some(network) = self.network_status.as_mut()
            .and_then(|reader| reader.poll(Instant::now()))
            && self.system_bar.network != network
        {
            self.system_bar.network = network;
            true
        } else {
            false
        };
        #[cfg(not(target_os = "mochios"))]
        let network_changed = false;

        #[cfg(target_os = "mochios")]
        let workspace_changed = self.workspace_status.as_mut()
            .and_then(|reader| reader.poll(Instant::now()))
            .is_some_and(|snapshot| self.apply_workspace_status(snapshot));
        #[cfg(not(target_os = "mochios"))]
        let workspace_changed = false;

        #[cfg(target_os = "mochios")]
        let focus_changed = {
            let focus = if self.focus_feedback_enabled {
                self.decoration_manager.as_ref().and_then(|manager| manager.accessibility_focus().ok().flatten())
            } else {
                None
            };
            let changed = self.system_bar.focus_feedback != focus;
            if changed {
                self.system_bar.focus_feedback = focus;
            }
            changed
        };
        #[cfg(not(target_os = "mochios"))]
        let focus_changed = false;

        // Only the UI loop can report progress, after processing the refresh.
        #[cfg(target_os = "mochios")]
        if self.boot_progress.as_mut().is_some_and(|progress| !progress.report()) {
            self.boot_progress = None;
        }
        Ok(children_changed
            || focus_changed
            || clock_changed
            || language_changed
            || input_method_changed
            || network_changed
            || workspace_changed)
    }

    fn get_apps(&self) -> Vec<AppInfo> {
        #[cfg(target_os = "mochios")]
        return self.apps.get();
        #[cfg(not(target_os = "mochios"))]
        self.apps.clone()
    }

    fn control_center_cards(&self) -> Vec<ControlCenterCard> {
        self.control_center_cards.clone()
    }

    fn notifications_loaded(&self) -> bool {
        self.notifications_loaded
    }

    fn notifications(&self) -> Vec<UserNotification> {
        self.notifications.clone()
    }

    fn notification_settings(&self) -> NotificationSettings {
        self.notification_settings.clone()
    }

    fn set_notification_focus_enabled(
        &mut self,
        enabled: bool,
    ) -> Result<NotificationSettings, PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            mochi_user_platform::workspace::set_notification_focus_enabled(enabled)
                .map_err(|_| PlatformError::TransportFailure)?;
            self.invalidate_workspace_status();
        }
        #[cfg(not(target_os = "mochios"))]
        let _ = enabled;
        self.notification_settings.focus_enabled = enabled;
        self.system_bar.notifications.focus_enabled = enabled;
        Ok(self.notification_settings.clone())
    }

    fn mark_all_notifications_read(&mut self) -> Result<(), PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            mochi_user_platform::workspace::mark_all_notifications_read()
                .map_err(|_| PlatformError::TransportFailure)?;
            self.invalidate_workspace_status();
        }
        for notification in &mut self.notifications {
            notification.read = true;
        }
        self.system_bar.notifications.unread_count = 0;
        Ok(())
    }

    fn remove_notification(&mut self, id: u64) -> Result<(), PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            mochi_user_platform::workspace::remove_notification(id)
                .map_err(|_| PlatformError::TransportFailure)?;
            self.invalidate_workspace_status();
        }
        self.notifications
            .retain(|notification| notification.id != id);
        self.system_bar.notifications.unread_count = self
            .notifications
            .iter()
            .filter(|notification| !notification.read)
            .count() as u32;
        Ok(())
    }

    fn clear_notifications(&mut self) -> Result<(), PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            mochi_user_platform::workspace::clear_notifications()
                .map_err(|_| PlatformError::TransportFailure)?;
            self.invalidate_workspace_status();
        }
        self.notifications.clear();
        self.system_bar.notifications.unread_count = 0;
        Ok(())
    }

    #[cfg(target_os = "mochios")]
    fn take_app_launch_failures(&mut self) -> Vec<(AppInfo, PlatformError)> {
        std::mem::take(&mut self.app_launch_failures)
    }

    #[cfg(target_os = "mochios")]
    fn stop_managed_app(&mut self, pid: ProcessId, bundle: &str) -> Result<(), PlatformError> {
        let child = self.children.get(&pid).ok_or(PlatformError::ServiceUnavailable)?;
        if pid.0 <= 1 || !child.track_kernel_lifecycle || child.linux_instance.is_some()
            || child.bundle_id != bundle || !inspect_live_processes()?.contains(&pid)
        {
            return Err(PlatformError::PermissionDenied);
        }
        let endpoint = mochi_user_platform::handle::inherited(mochios_posix_protocol::CONTROL_HANDLE_KEY)
            .map_err(|_| PlatformError::ServiceUnavailable)?;
        let client = mochios_posix_client::Client::new(
            mochios_posix_client::SyscallEndpointTransport::new(endpoint),
        );
        client.send_signal(i64::from(pid.0), mochios_posix_protocol::SIGNAL_KILL).map_err(|_| PlatformError::ProcessTerminationFailed)
    }

    fn launch_app(&mut self, app: &AppInfo) -> Result<AppLaunch, PlatformError> {
        if let Some(process_id) = self.process_for_bundle(&app.bundle_id) {
            return Ok(AppLaunch::Ready(process_id));
        }
        match app.entry.as_str() {
            #[cfg(target_os = "mochios")]
            entry if entry.starts_with("linux:") => self.launch_linux_bundle(app).map(AppLaunch::Ready),
            apps::ABOUT_ENTRY | apps::TEST_ENTRY => self
                .launch_internal_renderer(&app.entry, app.bundle_id.clone())
                .map(AppLaunch::Ready),
            _ => self.spawn_entry(app),
        }
    }

    fn process_id_for_bundle(&self, bundle_id: &str) -> Option<ProcessId> {
        self.process_for_bundle(bundle_id)
    }

    fn activate_application(&self, process_id: ProcessId) -> Result<(), PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            // Binder renders these windows itself. Their local IDs are not workspace PIDs.
            if self.children.get(&process_id).is_some_and(|app| {
                !app.track_kernel_lifecycle && app.linux_instance.is_none() && app.child.is_none()
            }) {
                return Ok(());
            }
            if let Some(manager) = self.decoration_manager.as_ref() {
                if manager
                    .activate(process_id)
                    .map_err(|_| PlatformError::PermissionDenied)?
                {
                    return Ok(());
                }
            }
            mochi_user_platform::workspace::activate_application(u64::from(process_id.0))
                .map_err(|_| PlatformError::TransportFailure)
        }
        #[cfg(not(target_os = "mochios"))]
        {
            let _ = process_id;
            Ok(())
        }
    }

    fn running_app_bundle_ids(&self) -> Vec<String> {
        self.children
            .values()
            .map(|child| child.bundle_id.clone())
            .chain(self.recovered.values().cloned())
            .collect()
    }

    fn complete_context_menu(
        &mut self,
        request_id: u64,
        command_id: Option<u32>,
    ) -> Result<(), PlatformError> {
        #[cfg(target_os = "mochios")]
        {
            let manager = self
                .context_menu_manager
                .as_mut()
                .ok_or(PlatformError::ServiceUnavailable)?;
            return manager
                .complete(request_id, command_id)
                .map_err(|_| PlatformError::TransportFailure);
        }
        #[cfg(not(target_os = "mochios"))]
        {
            let _ = (request_id, command_id);
            Err(PlatformError::UnsupportedOperation)
        }
    }
}

#[cfg(target_os = "mochios")]
fn request_session_action(
    action: mochi_user_platform::session_control::Action,
) -> Result<(), PlatformError> {
    use mochi_user_platform::session_control::{
        RESPONSE_LEN, Request, decode_response, encode_request,
    };
    use mochi_user_syscall as syscall;

    const SERVICE_MANAGER_NAME: &str = "service-manager.service";
    let session_id = std::env::var("MOCHI_SESSION_ID")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value != 0)
        .ok_or(PlatformError::InvalidResponse)?;
    let endpoint = syscall::call2(
        syscall::SyscallNumber::FindProcessByName,
        SERVICE_MANAGER_NAME.as_ptr() as u64,
        SERVICE_MANAGER_NAME.len() as u64,
    )
    .map_err(|_| PlatformError::ServiceUnavailable)?;
    let request = encode_request(Request { action, session_id });
    let mut response = [0u8; RESPONSE_LEN];
    let received = syscall::call5(
        syscall::SyscallNumber::IpcCall,
        endpoint,
        request.as_ptr() as u64,
        request.len() as u64,
        response.as_mut_ptr() as u64,
        response.len() as u64,
    )
    .map_err(|_| PlatformError::TransportFailure)?;
    if (received & 0xffff_ffff) as usize != RESPONSE_LEN {
        return Err(PlatformError::InvalidResponse);
    }
    let response = decode_response(&response).map_err(|_| PlatformError::InvalidResponse)?;
    if response.action != action || response.session_id != session_id {
        return Err(PlatformError::InvalidResponse);
    }
    if response.status != 0 {
        return Err(PlatformError::PermissionDenied);
    }
    Ok(())
}

fn read_clock(zone: TimeZone) -> Result<ClockState, PlatformError> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| PlatformError::InvalidResponse)?
        .as_secs();

    clock_from_unix_seconds(seconds, zone)
}

#[cfg(target_os = "mochios")]
fn read_network_state() -> super::NetworkState {
    super::NetworkState::read()
}

fn clock_from_unix_seconds(seconds: u64, zone: TimeZone) -> Result<ClockState, PlatformError> {
    let local = zone.at(seconds).ok_or(PlatformError::InvalidResponse)?;
    let weekday = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][local.weekday];
    Ok(ClockState {
        date: format!("{:02}/{:02} {weekday}", local.month, local.day),
        time: format!("{:02}:{:02}", local.hour, local.minute),
    })
}

#[allow(unused)]
pub(super) fn run_internal_process(entry: &str) -> Result<(), PlatformError> {
    match entry {
        apps::ABOUT_ENTRY => {
            viewkit::run::<AboutProcessApp>().map_err(|_| PlatformError::ProcessLaunchFailed)
        }
        apps::TEST_ENTRY => {
            viewkit::run::<TestProcessApp>().map_err(|_| PlatformError::ProcessLaunchFailed)
        }
        _ => Err(PlatformError::UnsupportedOperation),
    }
}

struct AboutProcessApp;

impl viewkit::prelude::App for AboutProcessApp {
    type Body = Box<dyn viewkit::prelude::View + 'static>;

    fn new() -> Self {
        Self
    }

    fn window(&self) -> viewkit::prelude::WindowOptions {
        viewkit::prelude::WindowOptions::new("About mochiOS")
            .size_profile(viewkit::app::WindowProfile::About)
            .resizable(true)
    }

    fn body(&self, _context: &viewkit::prelude::ViewContext) -> Self::Body {
        Box::new(crate::ui::about::view())
    }
}

struct TestProcessApp;

impl viewkit::prelude::App for TestProcessApp {
    type Body = Box<dyn viewkit::prelude::View + 'static>;

    fn new() -> Self {
        Self
    }

    fn window(&self) -> viewkit::prelude::WindowOptions {
        viewkit::prelude::WindowOptions::new("Test Window")
            .size_profile(viewkit::app::WindowProfile::Message)
            .resizable(true)
    }

    fn body(&self, _context: &viewkit::prelude::ViewContext) -> Self::Body {
        Box::new(crate::ui::test::view(Default::default()))
    }
}

fn create_internal_window_requests(process_id: ProcessId, entry: &str) -> Vec<CreateWindowRequest> {
    match entry {
        apps::ABOUT_ENTRY => vec![CreateWindowRequest {
            process_id,
            renderer: String::from(apps::ABOUT_ENTRY),
            title: String::from("About mochiOS"),
            width: 420,
            height: 300,
            resizable: true,
        }],
        apps::TEST_ENTRY => (1..=3)
            .map(|index| CreateWindowRequest {
                process_id,
                renderer: String::from(apps::TEST_ENTRY),
                title: format!("Test Window {index}"),
                width: 360,
                height: 220,
                resizable: true,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn internal_bundle_id(entry: &str) -> &'static str {
    match entry {
        apps::ABOUT_ENTRY => apps::ABOUT_BUNDLE_ID,
        apps::TEST_ENTRY => apps::TEST_BUNDLE_ID,
        _ => "org.mochios.binder.internal",
    }
}

fn applications_root() -> PathBuf {
    PathBuf::from("/applications")
}

fn system_applications_root() -> PathBuf {
    PathBuf::from("/system/applications")
}

fn read_apps() -> Vec<AppInfo> {
    let system_apps = read_apps_from(&system_applications_root());
    let data_apps = read_apps_from(&applications_root());
    let mut apps = merge_app_catalogs(system_apps, data_apps);
    apps.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.bundle_id.cmp(&right.bundle_id))
    });
    apps
}

fn merge_app_catalogs(mut system_apps: Vec<AppInfo>, data_apps: Vec<AppInfo>) -> Vec<AppInfo> {
    let mut bundle_ids = system_apps
        .iter()
        .map(|app| app.bundle_id.clone())
        .collect::<HashSet<_>>();
    system_apps.extend(
        data_apps
            .into_iter()
            .filter(|app| bundle_ids.insert(app.bundle_id.clone())),
    );
    system_apps
}

#[cfg(target_os = "mochios")]
fn launch_linux_bundle(bundle_id: &str, user: &str) -> Result<u64, PlatformError> {
    use mochios_linux_gui_protocol::{
        BundleLaunchRequest, BundleLaunchResponse, LAUNCH_RESPONSE_LEN, MAX_BUNDLE_ID_LEN,
    };

    let service = mochi_user_platform::process::find_by_name(LINUX_SERVICE_NAME)
        .map_err(|_| PlatformError::ServiceUnavailable)?;
    if service == 0 || bundle_id.len() > MAX_BUNDLE_ID_LEN {
        return Err(PlatformError::ServiceUnavailable);
    }
    let request_id = mochi_user_platform::time::ticks().unwrap_or(1).max(1);
    let request = BundleLaunchRequest {
        request_id,
        bundle_id,
        user,
    };
    let mut encoded = [0u8; 256];
    let length = request
        .encode(&mut encoded)
        .map_err(|_| PlatformError::InvalidResponse)?;
    let mut response = [0u8; LAUNCH_RESPONSE_LEN];
    let raw = mochi_user_platform::ipc::call(service, &encoded[..length], &mut response)
        .map_err(|_| PlatformError::TransportFailure)?;
    let length = raw as u32 as usize;
    let response = BundleLaunchResponse::decode(
        response
            .get(..length)
            .ok_or(PlatformError::InvalidResponse)?,
    )
    .map_err(|_| PlatformError::InvalidResponse)?;
    if response.request_id != request_id || response.status != 0 || response.instance == 0 {
        return Err(PlatformError::ProcessLaunchFailed);
    }
    Ok(response.instance)
}

#[cfg(target_os = "mochios")]
fn linux_application_is_running(instance: u64) -> Result<bool, PlatformError> {
    use mochios_linux_gui_protocol::{
        STATUS_REQUEST_LEN, STATUS_RESPONSE_LEN, StatusRequest, StatusResponse,
    };

    let service = mochi_user_platform::process::find_by_name(LINUX_SERVICE_NAME)
        .map_err(|_| PlatformError::ServiceUnavailable)?;
    if service == 0 {
        return Err(PlatformError::ServiceUnavailable);
    }
    let request_id = mochi_user_platform::time::ticks()
        .unwrap_or(1)
        .wrapping_add(instance.rotate_left(17))
        .max(1);
    let request = StatusRequest {
        request_id,
        instance,
    };
    let mut encoded = [0u8; STATUS_REQUEST_LEN];
    request
        .encode(&mut encoded)
        .map_err(|_| PlatformError::InvalidResponse)?;
    let mut response = [0u8; STATUS_RESPONSE_LEN];
    let raw = mochi_user_platform::ipc::call(service, &encoded, &mut response)
        .map_err(|_| PlatformError::TransportFailure)?;
    let length = raw as u32 as usize;
    let response = StatusResponse::decode(
        response
            .get(..length)
            .ok_or(PlatformError::InvalidResponse)?,
    )
    .map_err(|_| PlatformError::InvalidResponse)?;
    if response.request_id != request_id || response.instance != instance {
        return Err(PlatformError::InvalidResponse);
    }
    if response.status != 0 {
        return Err(PlatformError::ProcessLaunchRejected {
            errno: u64::from(response.status.unsigned_abs()),
        });
    }
    Ok(response.running)
}

fn read_apps_from(root: &Path) -> Vec<AppInfo> {
    let Ok(entries) = read_directory_entries(root) else {
        return Vec::new();
    };

    let mut apps = Vec::new();

    for entry in entries {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("app") {
            continue;
        }
        if path.file_name().and_then(|name| name.to_str()) == Some("Binder.app") {
            continue;
        }
        if let Some(app) = read_app_manifest(&path)
            && app.bundle_id != "org.mochios.binder"
        {
            apps.push(app);
        }
    }

    apps.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.bundle_id.cmp(&right.bundle_id))
    });
    apps
}

fn read_directory_entries(root: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut last_error = None;
    for _ in 0..8 {
        match fs::read_dir(root) {
            Ok(entries) => return collect_directory_entries(entries),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                last_error = Some(error);
                transient_pause();
            }
            Err(error) => return Err(error),
        }
    }

    match fs::read_dir(root) {
        Ok(entries) => collect_directory_entries(entries),
        Err(error) => Err(last_error.unwrap_or(error)),
    }
}

fn collect_directory_entries(entries: fs::ReadDir) -> io::Result<Vec<fs::DirEntry>> {
    let mut collected = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => collected.push(entry),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                transient_pause();
            }
            Err(error) => return Err(error),
        }
    }
    Ok(collected)
}

fn transient_pause() {
    for _ in 0..256 {
        core::hint::spin_loop();
    }
}

fn read_app_manifest(app_root: &Path) -> Option<AppInfo> {
    let content = read_to_string(app_root.join("manifest.toml")).ok()?;
    super::app_manifest::parse(app_root, &content)
}

fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    let path = path.as_ref();
    let mut last_error = None;
    for _ in 0..8 {
        match fs::read_to_string(path) {
            Ok(content) => return Ok(content),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                last_error = Some(error);
                transient_pause();
            }
            Err(error) => return Err(error),
        }
    }

    fs::read_to_string(path).or_else(|error| Err(last_error.unwrap_or(error)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn clock_rolls_day_and_weekday_together() {
        let local = clock_from_unix_seconds(1_704_067_140, TimeZone::Tokyo).unwrap();
        assert_eq!(local.date, "01/01 Mon");
        assert_eq!(local.time, "08:59");
    }

    #[test]
    fn pacific_clock_skips_and_repeats_an_hour_at_the_transition() {
        for (utc, expected) in [
            (0, "16:00"),
            (126_698_400, "03:00"), // Emergency daylight time in January 1974
            (162_381_600, "03:00"), // February 1975
            (1_772_963_999, "01:59"),
            (1_772_964_000, "03:00"),
            (1_793_523_599, "01:59"),
            (1_793_523_600, "01:00"),
        ] {
            let clock = clock_from_unix_seconds(utc, TimeZone::LosAngeles).unwrap();
            assert_eq!(clock.time, expected, "UTC {utc}");
        }
    }

    #[test]
    fn formats_system_bar_clock_like_linux_backend() {
        let clock = clock_from_unix_seconds(1_704_067_140, TimeZone::Utc).unwrap_or_default();
        assert_eq!(clock.date, "12/31 Sun");
        assert_eq!(clock.time, "23:59");
    }

    #[test]
    fn encodes_capability_service_app_launch_request() {
        let executable = "/applications/test.app/entry.elf";
        let request = encode_spawn_app_request(executable, u64::MAX, true);
        assert!(request.is_ok());
        let request = request.unwrap_or_default();
        assert_eq!(request.len(), SPAWN_APP_HEADER_LEN + executable.len() + 1);
        assert_eq!(&request[0..4], &SPAWN_APP_OPCODE.to_le_bytes());
        assert_eq!(&request[4..8], &[0; 4]);
        assert_eq!(&request[8..16], &u64::MAX.to_le_bytes());
        assert_eq!(request[16], 1);
        assert_eq!(&request[17..24], &[0; 7]);
        assert_eq!(&request[24..], b"/applications/test.app/entry.elf\0");
    }

    #[test]
    fn app_launch_request_carries_session_environment() {
        let environment = vec![
            String::from("__MNU_EXEC_ENV=HOME=/home/alice"),
            String::from("__MNU_EXEC_ENV=USER=alice"),
        ];
        let request = encode_spawn_app_request_with_environment(
            "/applications/test.app/entry.elf",
            7,
            true,
            &environment,
        )
        .unwrap_or_default();
        assert_eq!(
            &request[SPAWN_APP_HEADER_LEN..],
            b"/applications/test.app/entry.elf\0__MNU_EXEC_ENV=HOME=/home/alice\0__MNU_EXEC_ENV=USER=alice\0"
        );
    }

    fn temporary_app_root() -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "binder-app-discovery-{}-{unique}",
            std::process::id()
        ))
    }

    #[test]
    fn discovers_valid_app_bundles_in_stable_order() {
        let root = temporary_app_root();
        let alpha = root.join("Alpha.app");
        let zeta = root.join("Zeta.app");
        let broken = root.join("Broken.app");
        assert!(fs::create_dir_all(&alpha).is_ok());
        assert!(fs::create_dir_all(&zeta).is_ok());
        assert!(fs::create_dir_all(&broken).is_ok());
        assert!(
            fs::write(
                alpha.join("manifest.toml"),
                "[package]\nname = \"Alpha\"\nid = \"org.test.alpha\"\n[application]\nentry = \"entry.elf\"\nicon = \"icon.png\"\n",
            )
            .is_ok()
        );
        assert!(
            fs::write(
                zeta.join("manifest.toml"),
                "[package]\nname = \"Zeta\"\nid = \"org.test.zeta\"\n[application]\nentry = \"internal:test\"\n",
            )
            .is_ok()
        );
        assert!(
            fs::write(
                broken.join("manifest.toml"),
                "[package]\nname = \"Broken\"\nid = \"org.test.broken\"\n",
            )
            .is_ok()
        );

        let apps = read_apps_from(&root);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "Alpha");
        assert_eq!(apps[0].icon.clone().map(|icon| icon.path), Some(alpha.join("icon.png")));
        assert_eq!(apps[1].name, "Zeta");
        assert_eq!(apps[1].entry, apps::TEST_ENTRY);

        assert!(fs::remove_dir_all(root).is_ok());
    }

    #[test]
    fn missing_applications_root_is_an_empty_catalog() {
        let root = temporary_app_root();
        assert!(read_apps_from(&root).is_empty());
    }

    #[test]
    fn system_and_data_application_catalogs_are_merged_without_overrides() {
        let system_root = temporary_app_root();
        let data_root = temporary_app_root();
        let system_app = system_root.join("Files.app");
        let duplicate = data_root.join("FakeFiles.app");
        let installed = data_root.join("Installed.app");
        assert!(fs::create_dir_all(&system_app).is_ok());
        assert!(fs::create_dir_all(&duplicate).is_ok());
        assert!(fs::create_dir_all(&installed).is_ok());
        assert!(
            fs::write(
                system_app.join("manifest.toml"),
                "[package]\nname = \"Files\"\nid = \"org.mochios.files\"\n[application]\nentry = \"entry.elf\"\n",
            )
            .is_ok()
        );
        assert!(
            fs::write(
                duplicate.join("manifest.toml"),
                "[package]\nname = \"Fake Files\"\nid = \"org.mochios.files\"\n[application]\nentry = \"entry.elf\"\n",
            )
            .is_ok()
        );
        assert!(
            fs::write(
                installed.join("manifest.toml"),
                "[package]\nname = \"Installed\"\nid = \"org.test.installed\"\n[application]\nentry = \"entry.elf\"\n",
            )
            .is_ok()
        );

        let apps = merge_app_catalogs(read_apps_from(&system_root), read_apps_from(&data_root));
        assert_eq!(apps.len(), 2);
        assert!(apps.iter().any(|app| app.name == "Files"));
        assert!(apps.iter().any(|app| app.name == "Installed"));
        assert!(!apps.iter().any(|app| app.name == "Fake Files"));

        assert!(fs::remove_dir_all(system_root).is_ok());
        assert!(fs::remove_dir_all(data_root).is_ok());
    }

    #[test]
    fn replaces_cached_application_catalog_after_installation() {
        let root = temporary_app_root();
        let installed = root.join("Installed.app");
        assert!(fs::create_dir_all(&installed).is_ok());
        assert!(
            fs::write(
                installed.join("manifest.toml"),
                "[package]\nname = \"Installed\"\nid = \"org.test.installed\"\n[application]\nentry = \"entry.elf\"\n",
            )
            .is_ok()
        );

        let mut platform = MochiOsPlatform::new();
        platform.apps.clear();
        let discovered = read_apps_from(&root);
        assert!(platform.replace_apps_if_changed(discovered.clone()));
        assert_eq!(platform.apps, discovered);
        assert!(!platform.replace_apps_if_changed(discovered));

        assert!(fs::remove_dir_all(root).is_ok());
    }

    #[test]
    fn process_snapshot_excludes_terminated_processes() {
        let mut records = vec![0u8; PROCESS_RECORD_SIZE * 3];
        records[0..8].copy_from_slice(&7u64.to_ne_bytes());
        records[16..24].copy_from_slice(&1u64.to_ne_bytes());
        records[PROCESS_RECORD_SIZE..PROCESS_RECORD_SIZE + 8].copy_from_slice(&8u64.to_ne_bytes());
        records[PROCESS_RECORD_SIZE + 16..PROCESS_RECORD_SIZE + 24]
            .copy_from_slice(&PROCESS_STATE_TERMINATED.to_ne_bytes());
        records[PROCESS_RECORD_SIZE * 2..PROCESS_RECORD_SIZE * 2 + 8]
            .copy_from_slice(&9u64.to_ne_bytes());
        records[PROCESS_RECORD_SIZE * 2 + 16..PROCESS_RECORD_SIZE * 2 + 24]
            .copy_from_slice(&3u64.to_ne_bytes());

        let live = decode_live_process_ids(&records, 3);

        assert_eq!(live, HashSet::from([ProcessId(7), ProcessId(9)]));
    }

    #[test]
    fn exited_kernel_process_is_removed_from_running_apps() {
        let mut platform = MochiOsPlatform::new();
        platform.children.clear();
        platform.children.insert(
            ProcessId(7),
            ManagedApp {
                bundle_id: String::from("org.test.terminal"),
                child: None,
                windows: HashSet::new(),
                track_kernel_lifecycle: true,
                linux_instance: None,
            },
        );
        platform.children.insert(
            ProcessId(0x4000_0000),
            ManagedApp {
                bundle_id: String::from("org.test.internal"),
                child: None,
                windows: HashSet::new(),
                track_kernel_lifecycle: false,
                linux_instance: None,
            },
        );

        assert!(platform.remove_exited_kernel_processes(&HashSet::new()));
        assert!(platform.process_for_bundle("org.test.terminal").is_none());
        assert!(platform.process_for_bundle("org.test.internal").is_some());
        assert_eq!(platform.exited_processes, vec![ProcessId(7)]);
    }

    #[test]
    fn exited_linux_instance_is_removed_without_affecting_native_apps() {
        let mut platform = MochiOsPlatform::new();
        platform.children.clear();
        platform.children.insert(
            ProcessId(0x4000_0000),
            ManagedApp {
                bundle_id: String::from("org.mochios.linux.xterm"),
                child: None,
                windows: HashSet::new(),
                track_kernel_lifecycle: false,
                linux_instance: Some(11),
            },
        );
        platform.children.insert(
            ProcessId(0x4000_0001),
            ManagedApp {
                bundle_id: String::from("org.mochios.linux.xclock"),
                child: None,
                windows: HashSet::new(),
                track_kernel_lifecycle: false,
                linux_instance: Some(12),
            },
        );
        platform.children.insert(
            ProcessId(7),
            ManagedApp {
                bundle_id: String::from("org.mochios.files"),
                child: None,
                windows: HashSet::new(),
                track_kernel_lifecycle: true,
                linux_instance: None,
            },
        );

        assert!(platform.remove_exited_linux_processes(&HashSet::from([12])));
        assert!(
            platform
                .process_for_bundle("org.mochios.linux.xterm")
                .is_none()
        );
        assert!(
            platform
                .process_for_bundle("org.mochios.linux.xclock")
                .is_some()
        );
        assert!(platform.process_for_bundle("org.mochios.files").is_some());
        assert_eq!(platform.exited_processes, vec![ProcessId(0x4000_0000)]);
    }
}


#[cfg(target_os = "mochios")]
fn read_focus_feedback_preference() -> bool {
    use std::io::Read;

    const MAX_BYTES: u64 = 16 * 1024;
    let mut config = String::new();
    std::fs::File::open("/var/config/appearance/settings.conf")
        .is_ok_and(|file| file.take(MAX_BYTES + 1).read_to_string(&mut config).is_ok())
        && config.len() as u64 <= MAX_BYTES
        && focus_feedback_preference(&config)
}

#[cfg(any(test, target_os = "mochios"))]
fn focus_feedback_preference(config: &str) -> bool {
    config.lines().rev().filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim() == "show_focus_feedback")
        .is_some_and(|(_, value)| value.trim() == "true")
}

#[cfg(test)]
#[test]
fn focus_feedback_is_disabled_without_explicit_opt_in() {
    assert!(!focus_feedback_preference("font_size=24"));
    assert!(focus_feedback_preference("show_focus_feedback=true\n"));
    assert!(!focus_feedback_preference("show_focus_feedback=true\nshow_focus_feedback=false"));
}

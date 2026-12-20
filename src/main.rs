// A desktop process may have no writable stderr. Logging must never
// turn an application error into a shell-wide abort.
fn report_error(message: std::fmt::Arguments<'_>) {
    #[cfg(target_os = "mochios")]
    let _ = mochi_user_platform::logger::write_status_fmt(format_args!("Binder.app: {message}\n"));
    #[cfg(not(target_os = "mochios"))]
    {
        use std::io::Write;
        let _ = writeln!(std::io::stderr().lock(), "{message}");
    }
}

macro_rules! binder_error {
    ($($arg:tt)*) => { crate::report_error(format_args!($($arg)*)) };
}

mod apps;
mod binder_preferences_file;
mod control_center_preferences;
mod desktop;
mod dock_preferences;
mod ipc;
mod platform;
mod session;
mod shell;
mod startup;
#[cfg(any(test, target_os = "mochios"))]
mod startup_preferences;
mod ui;
mod window;

use desktop::BinderApp;
use std::ffi::OsStr;
use viewkit::prelude::{ViewKitError, run};

const SERVICE_READY_ARGUMENT_PREFIX: &str = "--service-ready=";

#[cfg(target_os = "mochios")]
fn init_logging() -> bool {
    mochi_user_platform::logger::init_from_env().is_some()
}

#[cfg(not(target_os = "mochios"))]
fn init_logging() -> bool {
    false
}

#[cfg(target_os = "mochios")]
fn log_desktop_failure(error: &ViewKitError) {
    let _ = mochi_user_platform::logger::write_status_fmt(format_args!(
        "Binder.app: desktop failed: {error:?}\n"
    ));
}

#[cfg(not(target_os = "mochios"))]
fn log_desktop_failure(_error: &ViewKitError) {}

fn run_desktop() -> Result<(), ViewKitError> {
    if let Some(home) =
        std::env::var_os("MOCHIOS_PREVIEW_ROOT").or_else(|| std::env::var_os("HOME"))
    {
        let _ = std::env::set_current_dir(home);
    }
    run::<BinderApp>()
}

fn run_process_role(role: &OsStr) {
    if role == OsStr::new(apps::ABOUT_ROLE) {
        if let Err(error) = platform::run_internal_process(apps::ABOUT_ENTRY) {
            binder_error!("Binder About process failed: {error:?}",);
        }

        return;
    }

    if role == OsStr::new(apps::TEST_ROLE) {
        if let Err(error) = platform::run_internal_process(apps::TEST_ENTRY) {
            binder_error!("Binder Test process failed: {error:?}",);
        }

        return;
    }

    binder_error!("unknown Binder role: {:?}", role,);
}

fn main() -> Result<(), ViewKitError> {
    let has_logger_endpoint = init_logging();
    let mut logger_argument_pending = has_logger_endpoint;
    let mut role = None;

    for argument in std::env::args_os().skip(1) {
        let text = argument.to_str();
        if logger_argument_pending
            && text.is_some_and(|value| value.bytes().all(|byte| byte.is_ascii_digit()))
        {
            logger_argument_pending = false;
            continue;
        }
        if text.is_some_and(|value| {
            value.starts_with(SERVICE_READY_ARGUMENT_PREFIX)
                || value.starts_with(session::USER_ARGUMENT_PREFIX)
        }) {
            continue;
        }
        if let Some(mode) = text.and_then(|value| value.strip_prefix("--shell-mode=")) {
            if shell::ShellMode::parse(mode).is_none() {
                binder_error!("invalid Binder shell mode: {mode}");
                return Ok(());
            }
            continue;
        }
        if role.is_none()
            && (argument == OsStr::new(apps::ABOUT_ROLE) || argument == OsStr::new(apps::TEST_ROLE))
        {
            role = Some(argument);
            continue;
        }
        binder_error!("unexpected Binder argument: {:?}", argument);
        return Ok(());
    }

    match role {
        Some(role) => {
            run_process_role(&role);
            Ok(())
        }
        None => run_desktop().inspect_err(log_desktop_failure),
    }
}

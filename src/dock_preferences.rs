use std::collections::HashSet;
#[cfg(not(target_os = "mochios"))]
use std::fs;
use std::io;

const DEFAULT_PINNED: [&str; 3] = [
    "org.mochios.files",
    "org.mochios.terminal",
    "org.mochios.settings",
];

const FILE: &str = "dock.conf";
const MAX_BYTES: usize = 256 * 1024;

#[cfg(not(target_os = "mochios"))]
fn config_path() -> std::path::PathBuf {
    #[cfg(target_os = "linux")]
    if let Some(root) = std::env::var_os("MOCHIOS_PREVIEW_CONFIG_ROOT") {
        return std::path::PathBuf::from(root).join("binder").join(FILE);
    }
    std::path::Path::new("/tmp/mochios-binder").join(FILE)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DockPreferences {
    pinned: Vec<String>,
    loading: bool,
}

impl Default for DockPreferences {
    fn default() -> Self {
        Self {
            pinned: DEFAULT_PINNED.iter().map(|id| String::from(*id)).collect(),
            loading: false,
        }
    }
}

impl DockPreferences {
    #[cfg(any(test, target_os = "mochios"))]
    pub(crate) fn loading() -> Self {
        Self {
            loading: true,
            ..Self::default()
        }
    }

    pub(crate) fn load() -> Self {
        use crate::binder_preferences_file as storage;
        #[cfg(target_os = "mochios")]
        let text = storage::read(FILE, MAX_BYTES);
        #[cfg(not(target_os = "mochios"))]
        let text = storage::read_path(&config_path(), MAX_BYTES);
        match text {
            Ok(Some(text)) => Self::parse(&text),
            Ok(None) => Self::default(),
            Err(error) => {
                #[cfg(target_os = "mochios")]
                let _ = mochi_user_platform::logger::write_status_fmt(format_args!(
                    "Binder.app: could not read Dock preferences: {error}\n"
                ));
                #[cfg(not(target_os = "mochios"))]
                eprintln!("Binder.app: could not read Dock preferences: {error}");
                Self {
                    loading: true,
                    ..Self::default()
                }
            }
        }
    }

    pub(crate) fn pinned(&self) -> &[String] {
        &self.pinned
    }

    pub(crate) fn is_pinned(&self, bundle_id: &str) -> bool {
        self.pinned.iter().any(|candidate| candidate == bundle_id)
    }

    pub(crate) fn pin(&mut self, bundle_id: &str) -> bool {
        if self.loading || !valid_bundle_id(bundle_id) || self.is_pinned(bundle_id) {
            return false;
        }
        self.pinned.push(bundle_id.to_string());
        true
    }

    pub(crate) fn unpin(&mut self, bundle_id: &str) -> bool {
        if self.loading {
            return false;
        }
        let Some(index) = self
            .pinned
            .iter()
            .position(|candidate| candidate == bundle_id)
        else {
            return false;
        };
        self.pinned.remove(index);
        true
    }

    pub(crate) fn move_pin(&mut self, from: usize, to: usize) -> bool {
        if self.loading || from >= self.pinned.len() || to >= self.pinned.len() || from == to {
            return false;
        }
        let bundle_id = self.pinned.remove(from);
        self.pinned.insert(to, bundle_id);
        true
    }

    pub(crate) fn move_pin_bundle(&mut self, from: &str, to: &str) -> bool {
        let Some(from_index) = self.pinned.iter().position(|candidate| candidate == from) else {
            return false;
        };
        let Some(to_index) = self.pinned.iter().position(|candidate| candidate == to) else {
            return false;
        };
        self.move_pin(from_index, to_index)
    }

    pub(crate) fn save(&self) -> io::Result<()> {
        if self.loading {
            return Ok(());
        }
        let mut contents = self.pinned.join("\n");
        contents.push('\n');
        #[cfg(target_os = "mochios")]
        {
            crate::binder_preferences_file::write(FILE, MAX_BYTES, &contents)
        }
        #[cfg(not(target_os = "mochios"))]
        {
            let path = config_path();
            fs::create_dir_all(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            fs::write(path, contents)
        }
    }

    fn parse(text: &str) -> Self {
        let mut seen = HashSet::new();
        let pinned = text
            .lines()
            .map(str::trim)
            .filter(|id| valid_bundle_id(id) && seen.insert((*id).to_string()))
            .map(String::from)
            .collect();
        Self {
            pinned,
            loading: false,
        }
    }
}

fn valid_bundle_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_pins_files_terminal_and_settings_in_order() {
        assert_eq!(
            DockPreferences::default().pinned(),
            [
                "org.mochios.files",
                "org.mochios.terminal",
                "org.mochios.settings"
            ]
        );
    }

    #[test]
    fn parse_rejects_invalid_and_duplicate_ids() {
        let preferences = DockPreferences::parse(
            "org.mochios.files\n../escape\norg.mochios.files\norg.mochios.terminal\n",
        );
        assert_eq!(
            preferences.pinned(),
            ["org.mochios.files", "org.mochios.terminal"]
        );
    }

    #[test]
    fn pin_unpin_and_reorder_are_stable() {
        let mut preferences = DockPreferences::default();
        assert!(preferences.pin("org.mochios.viewkit-test"));
        assert!(preferences.move_pin(3, 0));
        assert!(preferences.move_pin_bundle("org.mochios.viewkit-test", "org.mochios.files"));
        assert!(preferences.unpin("org.mochios.terminal"));
        assert_eq!(
            preferences.pinned(),
            [
                "org.mochios.files",
                "org.mochios.viewkit-test",
                "org.mochios.settings"
            ]
        );
    }
}

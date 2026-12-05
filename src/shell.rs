//! Shell selection belongs to startup, never individual controls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ShellMode {
    #[default]
    Desktop,
    Tablet,
}

impl ShellMode {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "desktop" => Some(Self::Desktop),
            "tablet" => Some(Self::Tablet),
            _ => None,
        }
    }

    pub(crate) fn current() -> Self {
        // Explicit launch overrides take precedence over the saved layout.
        std::env::args()
            .find_map(|argument| argument.strip_prefix("--shell-mode=").and_then(Self::parse))
            .or_else(|| {
                std::env::var("BINDER_SHELL_MODE")
                    .ok()
                    .and_then(|value| Self::parse(&value))
            })
            .or_else(Self::configured)
            .unwrap_or_default()
    }

    #[cfg(target_os = "mochios")]
    fn configured() -> Option<Self> {
        let config = std::fs::File::open("/var/config/applications/org.mochios.binder/shell.conf").ok()?;
        Self::read_config(config)
    }

    #[cfg(not(target_os = "mochios"))]
    fn configured() -> Option<Self> {
        None
    }

    #[cfg(any(test, target_os = "mochios"))]
    fn read_config(reader: impl std::io::Read) -> Option<Self> {
        use std::io::Read;

        const MAX_CONFIG_BYTES: usize = 256;
        let mut config = String::new();
        reader.take(MAX_CONFIG_BYTES as u64 + 1).read_to_string(&mut config).ok()?;
        if config.len() > MAX_CONFIG_BYTES {
            return None;
        }
        config.lines().rev()
            .filter_map(|line| line.split_once('='))
            .find(|(key, _)| key.trim() == "mode")
            .and_then(|(_, mode)| Self::parse(mode.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_layout_config_is_bounded_and_uses_the_existing_modes() {
        for (input, expected) in [
            ("", None),
            ("unused=tablet", None),
            ("# layout\nmode = tablet\n", Some(ShellMode::Tablet)),
            ("mode=tablet\nmode=desktop\n", Some(ShellMode::Desktop)),
            ("mode=tablet\nmode=invalid\n", None),
        ] {
            assert_eq!(ShellMode::read_config(input.as_bytes()), expected);
        }
        assert_eq!(ShellMode::read_config(b"mode=\xff".as_slice()), None);
        let oversized = format!("mode=tablet\n{}", " ".repeat(256));
        assert_eq!(ShellMode::read_config(oversized.as_bytes()), None);
    }

    #[test]
    fn explicit_selection_has_no_implicit_desktop_change() {
        assert_eq!(ShellMode::default(), ShellMode::Desktop);
        assert_eq!(ShellMode::parse("tablet"), Some(ShellMode::Tablet));
        assert_eq!(ShellMode::parse("mobile"), None);
    }
}

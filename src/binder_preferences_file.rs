//! File names are scoped to the Binder account by the application-data broker.
use std::io::{self, Read};
use std::path::Path;

pub(crate) fn read_path(path: &Path, maximum: usize) -> io::Result<Option<String>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut text = String::new();
    file.take(maximum as u64 + 1).read_to_string(&mut text)?;
    if text.len() > maximum {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(Some(text))
}

#[cfg(target_os = "mochios")]
pub(crate) fn read(name: &str, maximum: usize) -> io::Result<Option<String>> {
    let old_path = Path::new("/var/config/applications/org.mochios.binder").join(name);
    select_preferences(
        appcore::ApplicationData::open()?.read(name, maximum),
        || read_path(&old_path, maximum),
    )
}

#[cfg(any(test, target_os = "mochios"))]
fn select_preferences(
    private: io::Result<Option<Vec<u8>>>,
    read_legacy: impl FnOnce() -> io::Result<Option<String>>,
) -> io::Result<Option<String>> {
    match private? {
        Some(data) => String::from_utf8(data)
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        None => read_legacy(),
    }
}

#[cfg(target_os = "mochios")]
pub(crate) fn write(name: &str, maximum: usize, text: &str) -> io::Result<()> {
    if text.len() > maximum {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    appcore::ApplicationData::open()?.write(name, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_private_value_uses_legacy_but_corruption_and_denial_do_not() {
        let legacy = || Ok(Some("shared legacy".to_owned()));
        assert_eq!(
            select_preferences(Ok(None), legacy).unwrap().as_deref(),
            Some("shared legacy")
        );
        let never = || panic!("the legacy value must not hide private data");
        assert_eq!(
            select_preferences(Ok(Some(Vec::new())), never).unwrap(),
            Some(String::new())
        );
        assert_eq!(
            select_preferences(Ok(Some(vec![0xFF])), never)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        let denied = io::ErrorKind::PermissionDenied;
        assert_eq!(
            select_preferences(Err(denied.into()), never)
                .unwrap_err()
                .kind(),
            denied
        );
    }
}

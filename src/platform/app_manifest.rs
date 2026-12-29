//! Read application metadata without borrowing fields from package file records.
use super::AppInfo;
use std::path::Path;
use toml::{Table, Value};

pub(super) fn parse(app_root: &Path, content: &str) -> Option<AppInfo> {
    let manifest = content.parse::<Table>().ok()?;
    let package = manifest.get("package")?.as_table()?;
    let application = manifest.get("application")?.as_table()?;
    Some(AppInfo {
        root: app_root.to_path_buf(),
        name: package.get("name")?.as_str()?.to_owned(),
        bundle_id: package.get("id")?.as_str()?.to_owned(),
        version: optional_string(package, "version"),
        developer: optional_string(package, "vendor"),
        entry: application.get("entry")?.as_str()?.to_owned(),
        description: optional_string(application, "description"),
        icon: application
            .get("icon")
            .and_then(Value::as_str)
            .map(|path| super::AppIcon::discover(app_root.join(path))),
        resources: strings(application, "resources")
            .map(|path| app_root.join(path))
            .collect(),
    })
}

fn optional_string(table: &Table, key: &str) -> String {
    table
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

#[cfg(target_os = "linux")]
pub(super) fn handles_document(
    manifest: &str,
    extension: &str,
    content_type: &str,
    roles: u16,
) -> bool {
    let Ok(manifest) = manifest.parse::<Table>() else {
        return false;
    };
    let Some(application) = manifest.get("application").and_then(Value::as_table) else {
        return false;
    };
    let declared = strings(application, "document_roles").fold(0, |bits, role| {
        bits | match role {
            "view" => 1,
            "edit" => 2,
            _ => 0,
        }
    });
    roles != 0
        && roles & !3 == 0
        && declared & roles == roles
        && (strings(application, "document_extensions").any(|value| {
            value
                .trim_start_matches('.')
                .eq_ignore_ascii_case(extension)
        }) || strings(application, "document_content_types")
            .any(|value| value.eq_ignore_ascii_case(content_type)))
}

fn strings<'a>(table: &'a Table, key: &str) -> impl Iterator<Item = &'a str> {
    table
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_id_is_independent_of_the_order_of_manifest_tables() {
        // Built-in package binding writes application and file tables before package metadata.
        let manifest = r#"
format = 1

[application]
entry = "entry.elf"
icon = "appicon.png"
resources = ["appicon.png", "icons/document.svg"]

[[file]]
id = "f0"
path = "/system/applications/Settings.app/appicon.png"

[[file]]
id = "f1"
path = "/system/applications/Settings.app/entry.elf"

[package]
id = "org.mochios.settings"
name = "Settings"
version = "0.1.0"
vendor = "mochiOS"
"#;
        let app_root = Path::new("/system/applications/Settings.app");
        let settings =
            parse(app_root, manifest).expect("the manifest describes a Settings application");
        assert_eq!(settings.bundle_id, "org.mochios.settings");
        assert_eq!(settings.name, "Settings");
        assert_eq!(settings.entry, "entry.elf");
        assert_eq!(settings.icon.map(|icon| icon.path), Some(app_root.join("appicon.png")));
        assert_eq!(
            settings.resources,
            [
                app_root.join("appicon.png"),
                app_root.join("icons/document.svg"),
            ]
        );
    }
}

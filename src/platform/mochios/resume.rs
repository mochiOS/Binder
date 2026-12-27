//! One primary frame per application. Never persist process IDs, window titles,
//! document paths, command lines, or tokens from a previous session.
use mochios_viewkit_gpu_protocol::window_management::Bounds;
use std::collections::BTreeMap;
type Frames = BTreeMap<String, (bool, Bounds)>;

fn decode(text: &str) -> Frames {
    text.lines()
        .take(64)
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let id = fields.next()?;
            let open = match fields.next()? {
                "1" => true,
                "0" => false,
                _ => return None,
            };
            let bounds = Bounds {
                x: fields.next()?.parse().ok()?,
                y: fields.next()?.parse().ok()?,
                width: fields.next()?.parse().ok()?,
                height: fields.next()?.parse().ok()?,
            };
            (fields.next().is_none() && bounds.width > 0 && bounds.height > 0)
                .then(|| (id.to_owned(), (open, bounds)))
        })
        .collect()
}

fn encode(frames: &Frames) -> String {
    let mut text = String::new();
    use std::fmt::Write;
    for (id, (open, b)) in frames {
        if !id.is_empty() && id.len() <= 160 && !id.contains(char::is_whitespace) {
            let _ = writeln!(
                text,
                "{id} {} {} {} {} {}",
                u8::from(*open),
                b.x,
                b.y,
                b.width,
                b.height
            );
        }
    }
    text
}

#[cfg(target_os = "mochios")]
use super::*;
#[cfg(target_os = "mochios")]
#[derive(Default)]
pub(super) struct DesktopResume {
    frames: Frames,
    saved: Option<String>,
    next: Option<Instant>,
    seen: HashMap<String, u64>,
    pending: Vec<String>,
}

#[cfg(target_os = "mochios")]
impl MochiOsPlatform {
    pub(super) fn resume_desktop(&mut self) {
        const KEY: &str = "desktop-session";
        const LIMIT: usize = 16384;
        let now = Instant::now();
        let state = &mut self.desktop_resume;
        if state.next.is_some_and(|deadline| now < deadline) {
            return;
        }
        state.next = now.checked_add(Duration::from_secs(2));
        let Some(manager) = &self.decoration_manager else {
            return;
        };
        let Ok(frames) = manager.desktop_frames() else {
            return;
        };
        let apps = self.apps.get();
        if apps.is_empty() {
            return;
        }
        if state.saved.is_none() {
            let Ok(store) = appcore::ApplicationData::open() else {
                return;
            };
            let Ok(raw) = store.read(KEY, LIMIT) else {
                return;
            };
            let text = String::from_utf8(raw.unwrap_or_default()).unwrap_or_default();
            state.frames = decode(&text);
            if self.recovered.is_empty() && frames.is_empty() {
                state.pending = state
                    .frames
                    .iter()
                    .filter(|(_, (open, _))| *open)
                    .map(|(id, _)| id.clone())
                    .take(8)
                    .collect();
            } else {
                for (pid, token, _) in &frames {
                    if let Some(id) = self.recovered.get(pid) {
                        state.seen.insert(id.clone(), *token);
                    }
                }
            }
            state.saved = Some(text);
        }
        state
            .frames
            .retain(|id, _| apps.iter().any(|app| &app.bundle_id == id));
        for (open, _) in state.frames.values_mut() {
            *open = false;
        }
        let mut active = HashSet::new();
        for (pid, token, mut bounds) in frames {
            let Some(id) = self
                .children
                .get(&pid)
                .map(|child| &child.bundle_id)
                .or_else(|| self.recovered.get(&pid))
            else {
                continue;
            };
            if !active.insert(id.clone()) {
                continue;
            }
            if state.seen.insert(id.clone(), token).is_none()
                && let Some((_, saved)) = state.frames.get(id)
                && manager.place(token, *saved).is_ok()
            {
                bounds = *saved;
            }
            if bounds.x >= 0 && bounds.y >= 0 {
                state.frames.insert(id.clone(), (true, bounds));
            }
        }
        state.seen.retain(|id, _| active.contains(id));
        while state.frames.len() > 64 {
            let Some(id) = state
                .frames
                .iter()
                .find(|(_, (open, _))| !*open)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            state.frames.remove(&id);
        }
        let text = encode(&state.frames);
        if state.saved.as_ref() != Some(&text) {
            if crate::binder_preferences_file::write(KEY, LIMIT, &text).is_err() {
                return;
            }
            state.saved = Some(text);
        }
        // Consume before launch so a failed startup cannot create a restart loop.
        if let Some(id) = state.pending.pop()
            && let Some(app) = apps.iter().find(|app| app.bundle_id == id)
            && self.process_for_bundle(&id).is_none()
            && let Err(error) = self.launch_app(app)
        {
            self.app_launch_failures.push((app.clone(), error));
        }
    }
}

#[test]
fn session_records_only_geometry_and_rejects_malformed_rows() {
    let text = "org.example 1 30 80 640 480\n";
    assert_eq!(encode(&decode(text)), text);
    assert!(decode("bad 1 1 1 0 0\nbad 1 1 1 2 2 extra").is_empty());
}

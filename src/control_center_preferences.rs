use crate::binder_preferences_file as storage;
pub(crate) use appcore::StatusItemPlacement;
use std::collections::{BTreeMap, HashSet};
const MAX_BYTES: usize = 256 * 1024;
#[cfg(target_os = "mochios")]
const FILE: &str = "control-center.conf";
use std::io;

#[cfg(target_os = "mochios")]
const CONFIG_PATH: &str = ".config/mochios/control-center.conf";

#[cfg(not(target_os = "mochios"))]
const CONFIG_PATH: &str = "/tmp/mochios-binder/control-center.conf";

fn config_path() -> std::path::PathBuf {
    #[cfg(target_os = "linux")]
    if let Some(root) = std::env::var_os("MOCHIOS_PREVIEW_CONFIG_ROOT") {
        return std::path::PathBuf::from(root).join("binder/control-center.conf");
    }
    CONFIG_PATH.into()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ControlCenterPreferences {
    pub(crate) grid: Option<Grid>,
    order: Vec<String>,
    placements: BTreeMap<String, StatusItemPlacement>,
    storage_path: Option<std::path::PathBuf>,
    always_show_status: bool,
    loading: bool,
}

impl ControlCenterPreferences {
    #[cfg(any(test, target_os = "mochios"))]
    pub(crate) fn loading() -> Self {
        Self {
            loading: true,
            ..Self::default()
        }
    }

    pub(crate) fn always_show_status(&self) -> bool {
        self.always_show_status
    }
    pub(crate) fn set_always_show_status(&mut self, value: bool) {
        if !self.loading {
            self.always_show_status = value;
        }
    }
    #[cfg(test)]
    pub(crate) fn with_test_storage(path: std::path::PathBuf) -> Self {
        Self {
            storage_path: Some(path),
            ..Self::default()
        }
    }
    pub(crate) fn load() -> Self {
        #[cfg(target_os = "mochios")]
        let text = appcore::ApplicationData::open()
            .and_then(|data| data.read(FILE, MAX_BYTES))
            .and_then(|value| match value {
                Some(bytes) => String::from_utf8(bytes)
                    .map(Some)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
                None => storage::read_path(&config_path(), MAX_BYTES),
            });
        #[cfg(not(target_os = "mochios"))]
        let text = storage::read_path(&config_path(), MAX_BYTES);
        match text {
            Ok(Some(text)) => Self::parse(&text),
            Ok(None) => Self::default(),
            Err(error) => {
                binder_error!("Control Center preferences unavailable: {error}");
                Self {
                    loading: true,
                    ..Self::default()
                }
            }
        }
    }

    pub(crate) fn ordered_ids<'a>(
        &self,
        available: impl IntoIterator<Item = &'a str>,
    ) -> Vec<String> {
        let available = available.into_iter().collect::<Vec<_>>();
        let available_set = available.iter().copied().collect::<HashSet<_>>();
        let mut seen = HashSet::new();
        let mut result = self
            .order
            .iter()
            .filter(|id| available_set.contains(id.as_str()) && seen.insert((*id).clone()))
            .cloned()
            .collect::<Vec<_>>();
        result.extend(
            available
                .into_iter()
                .filter(|id| seen.insert((*id).to_string()))
                .map(String::from),
        );
        result
    }

    pub(crate) fn placement(&self, id: &str, default: StatusItemPlacement) -> StatusItemPlacement {
        self.placements.get(id).copied().unwrap_or(default)
    }
    pub(crate) fn is_hidden(&self, id: &str) -> bool {
        self.placements.get(id) == Some(&StatusItemPlacement::Hidden)
    }
    pub(crate) fn set_placement(&mut self, id: &str, placement: StatusItemPlacement) -> bool {
        if self.loading || !valid_id(id) || self.placements.get(id) == Some(&placement) {
            return false;
        }
        self.placements.insert(id.to_owned(), placement);
        true
    }
    pub(crate) fn set_hidden(&mut self, id: &str, hidden: bool) -> bool {
        self.set_placement(
            id,
            if hidden {
                StatusItemPlacement::Hidden
            } else {
                StatusItemPlacement::Menu
            },
        )
    }

    pub(crate) fn move_before(&mut self, from: &str, to: &str, available: &[String]) -> bool {
        if self.loading || from == to {
            return false;
        }
        let mut order = self.ordered_ids(available.iter().map(String::as_str));
        let (Some(from_index), Some(to_index)) = (
            order.iter().position(|id| id == from),
            order.iter().position(|id| id == to),
        ) else {
            return false;
        };
        let id = order.remove(from_index);
        let adjusted = if from_index < to_index {
            to_index - 1
        } else {
            to_index
        };
        order.insert(adjusted, id);
        self.order = order;
        true
    }

    pub(crate) fn move_by(&mut self, id: &str, offset: isize, available: &[String]) -> bool {
        if self.loading {
            return false;
        }
        let mut order = self.ordered_ids(available.iter().map(String::as_str));
        let Some(index) = order.iter().position(|candidate| candidate == id) else {
            return false;
        };
        let target = index
            .saturating_add_signed(offset)
            .min(order.len().saturating_sub(1));
        if target == index {
            return false;
        }
        order.swap(index, target);
        self.order = order;
        true
    }

    pub(crate) fn reconcile(&mut self, available: &[String]) -> bool {
        let available = available.iter().map(String::as_str).collect::<HashSet<_>>();
        let previous_order_len = self.order.len();
        let previous_hidden_len = self.placements.len();
        self.order.retain(|id| available.contains(id.as_str()));
        self.placements
            .retain(|id, _| available.contains(id.as_str()));
        previous_order_len != self.order.len() || previous_hidden_len != self.placements.len()
    }

    pub(crate) fn save(&self) -> io::Result<()> {
        if self.loading {
            return Ok(());
        }
        let contents = self.to_text();
        #[cfg(target_os = "mochios")]
        {
            storage::write(FILE, MAX_BYTES, &contents)
        }
        #[cfg(not(target_os = "mochios"))]
        {
            let default_path = config_path();
            let path = self.storage_path.as_ref().unwrap_or(&default_path);
            let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
            if contents.len() > MAX_BYTES {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            std::fs::create_dir_all(parent)?;
            let next = path.with_extension("conf.new");
            std::fs::write(&next, contents)?;
            std::fs::rename(next, path)
        }
    }

    pub(crate) fn writable(&self) -> bool {
        !self.loading
    }

    fn to_text(&self) -> String {
        let mut contents = String::new();
        contents.push_str(if self.always_show_status {
            "status-area=always\n"
        } else {
            "status-area=automatic\n"
        });
        if let Some(grid) = &self.grid {
            contents.push_str("grid=1\n");
            for (id, cell) in &grid.0 {
                let Cell { x, y, w, h } = *cell;
                contents.push_str(&format!("cell={id} {x} {y} {w} {h}\n"));
            }
        }
        for id in &self.order {
            contents.push_str(&format!("item={id}\n"));
        }
        for (id, placement) in &self.placements {
            let name = match placement {
                StatusItemPlacement::Hidden => "hidden",
                StatusItemPlacement::Menu => "menu",
                StatusItemPlacement::Pinned => "pinned",
            };
            contents.push_str(&format!("{name}={id}\n"));
        }
        contents
    }

    fn parse(text: &str) -> Self {
        let mut preferences = Self::default();
        preferences.grid = Grid::parse(text);
        // Preserve malformed or newer layouts until explicitly repaired.
        preferences.loading = preferences.grid.is_none()
            && text.lines().any(|line| {
                let line = line.trim();
                line.starts_with("grid=") || line.starts_with("cell=")
            });
        let mut ordered = HashSet::new();
        for line in text.lines().map(str::trim) {
            if let Some(value) = line.strip_prefix("status-area=") {
                match value {
                    "always" => preferences.always_show_status = true,
                    "automatic" => preferences.always_show_status = false,
                    _ => {}
                }
                continue;
            }
            if let Some(id) = line.strip_prefix("item=") {
                if valid_id(id) && ordered.insert(id.to_string()) {
                    preferences.order.push(id.to_string());
                }
            } else if let Some((kind, id)) = line.split_once('=') {
                let placement = match kind {
                    "hidden" => StatusItemPlacement::Hidden,
                    "menu" => StatusItemPlacement::Menu,
                    "pinned" => StatusItemPlacement::Pinned,
                    _ => continue,
                };
                if valid_id(id) {
                    preferences.placements.insert(id.into(), placement);
                }
            }
        }
        preferences
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cell {
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
}

impl Cell {
    pub const SIZES: [(u8, u8); 5] = [(1, 1), (2, 1), (1, 2), (2, 2), (4, 1)];
    fn valid(self) -> bool {
        Self::SIZES.contains(&(self.w, self.h)) && self.x <= 4 - self.w && self.y <= 64 - self.h
    }
    fn overlaps(self, b: Self) -> bool {
        self.x < b.x + b.w && b.x < self.x + self.w && self.y < b.y + b.h && b.y < self.y + self.h
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Grid(pub(crate) BTreeMap<String, Cell>);

impl Grid {
    pub fn place(&mut self, id: &str, cell: Cell) -> bool {
        if !valid_id(id)
            || !cell.valid()
            || self
                .0
                .iter()
                .any(|(other, b)| other != id && cell.overlaps(*b))
        {
            return false;
        }
        self.0.insert(id.to_owned(), cell);
        true
    }

    // Never relocate a neighbour to make room for a drop.
    pub fn resize(&mut self, id: &str, width: f32, height: f32, supported: &[(u8, u8)]) -> bool {
        let Some(&origin) = self.0.get(id) else {
            return false;
        };
        if !width.is_finite() || !height.is_finite() {
            return false;
        }
        let nearest = Cell::SIZES
            .into_iter()
            .filter(|size| supported.contains(size))
            .map(|(w, h)| {
                let distance = (width - f32::from(w)).powi(2) + (height - f32::from(h)).powi(2);
                (distance, Cell { w, h, ..origin })
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        nearest.is_some_and(|(_, cell)| self.place(id, cell))
    }

    pub fn move_to(&mut self, id: &str, x: u8, y: u8) -> bool {
        let Some(&origin) = self.0.get(id) else {
            return false;
        };
        self.place(id, Cell { x, y, ..origin })
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut headers = text
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("grid="));
        if headers.next() != Some("grid=1") || headers.next().is_some() {
            return None;
        }
        let mut grid = Self::default();
        for line in text.lines().filter_map(|s| s.trim().strip_prefix("cell=")) {
            let mut fields = line.split_ascii_whitespace();
            let id = fields.next()?;
            let mut number = || fields.next()?.parse::<u8>().ok();
            let cell = Cell {
                x: number()?,
                y: number()?,
                w: number()?,
                h: number()?,
            };
            if fields.next().is_some() || grid.0.contains_key(id) || !grid.place(id, cell) {
                return None;
            }
        }
        Some(grid)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 384
        && id.bytes().all(|byte| {
            matches!(byte, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' | b':')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resize_snaps_only_to_supported_shapes_and_rejects_collisions() {
        let mut g = Grid::parse("grid=1\ncell=a 0 0 1 1\ncell=b 2 0 1 1").unwrap();
        assert!(g.resize("a", 1.8, 1.9, &Cell::SIZES));
        assert_eq!((g.0["a"].w, g.0["a"].h), (2, 2));
        let before = g.clone();
        assert!(!g.move_to("a", 1, 0));
        assert!(!g.resize("a", 4., 1., &Cell::SIZES));
        assert!(!g.resize("a", 3., 1., &[(3, 1)]));
        assert_eq!(g, before);
        assert!(g.move_to("a", 2, 2));
        assert!(g.resize("a", 2., 2., &[(1, 2)]));
        assert_eq!(g.0["a"].w, 1);
    }

    #[test]
    fn invalid_layout_cannot_be_overwritten_by_an_unrelated_edit() {
        for text in [
            "grid=2",
            "grid=1\ngrid=1",
            "cell=a 0 0 1 1",
            "grid=1\ncell=a 3 0 2 1",
        ] {
            let mut prefs = ControlCenterPreferences::parse(text);
            assert!(!prefs.writable());
            assert!(!prefs.set_hidden("builtin.input", true));
        }
        assert!(ControlCenterPreferences::parse("hidden=builtin.input").writable());
    }

    #[test]
    fn sparse_grid_round_trip() {
        let mut prefs =
            ControlCenterPreferences::parse("grid=1\ncell=a 0 0 2 2\ncell=b 3 1 1 2\npinned=c\n");
        let grid = prefs.grid.as_mut().unwrap();
        assert!(!grid.place(
            "a",
            Cell {
                x: 2,
                y: 0,
                w: 2,
                h: 2
            }
        ));
        assert_eq!(grid.0["a"].x, 0);
        assert!(!grid.place(
            "b",
            Cell {
                x: 255,
                y: 0,
                w: 1,
                h: 2
            }
        ));
        assert!(grid.place(
            "a",
            Cell {
                x: 0,
                y: 7,
                w: 4,
                h: 1
            }
        ));
        assert_eq!(ControlCenterPreferences::parse(&prefs.to_text()), prefs);
        prefs.grid.as_mut().unwrap().0.clear();
        assert_eq!(
            ControlCenterPreferences::parse(&prefs.to_text()).grid,
            Some(Grid::default())
        );
        assert!(Grid::parse("grid=1\ncell=a 0 0 3 1").is_none());
        assert!(Grid::parse("grid=1\ncell=a 0 0 1 1\ncell=b 0 0 1 1").is_none());
    }
    #[test]
    fn status_visibility_round_trips_without_affecting_item_placements() {
        let mut preferences =
            ControlCenterPreferences::parse("hidden=builtin.network\nstatus-area=always\n");
        assert!(preferences.always_show_status());
        assert_eq!(
            ControlCenterPreferences::parse(&preferences.to_text()),
            preferences
        );
        preferences.set_always_show_status(false);
        assert_eq!(
            ControlCenterPreferences::parse(&preferences.to_text()),
            preferences
        );
        assert!(preferences.is_hidden("builtin.network"));
    }

    #[test]
    fn parses_order_and_hidden_items_strictly() {
        let preferences = ControlCenterPreferences::parse(
            "item=builtin.network\nitem=bad/path\nitem=builtin.network\nhidden=app:edit\n",
        );
        assert_eq!(preferences.order, ["builtin.network"]);
        assert!(preferences.is_hidden("app:edit"));
        assert!(!preferences.is_hidden("bad/path"));
    }

    #[test]
    fn appends_new_items_and_reorders_existing_items() {
        let mut preferences = ControlCenterPreferences::parse("item=b\nitem=a\n");
        let available = vec![String::from("a"), String::from("b"), String::from("c")];
        assert_eq!(
            preferences.ordered_ids(available.iter().map(String::as_str)),
            ["b", "a", "c"]
        );
        assert!(preferences.move_before("c", "b", &available));
        assert_eq!(
            preferences.ordered_ids(available.iter().map(String::as_str)),
            ["c", "b", "a"]
        );
        assert!(preferences.move_by("c", 1, &available));
        assert_eq!(
            preferences.ordered_ids(available.iter().map(String::as_str)),
            ["b", "c", "a"]
        );
        assert!(!preferences.move_by("a", 1, &available));
    }

    #[test]
    fn removes_preferences_for_uninstalled_items() {
        let mut preferences = ControlCenterPreferences::parse(
            "item=removed\nitem=kept\nhidden=removed\nhidden=kept\n",
        );
        assert!(preferences.reconcile(&[String::from("kept")]));
        assert_eq!(preferences.order, ["kept"]);
        assert!(!preferences.is_hidden("removed"));
        assert!(preferences.is_hidden("kept"));
    }
    #[test]
    fn placement_defaults_overrides_and_roundtrip_are_stable() {
        let mut p = ControlCenterPreferences::default();
        assert_eq!(
            p.placement("builtin.network", StatusItemPlacement::Pinned),
            StatusItemPlacement::Pinned
        );
        for value in [
            StatusItemPlacement::Hidden,
            StatusItemPlacement::Menu,
            StatusItemPlacement::Pinned,
        ] {
            assert!(p.set_placement("builtin.network", value));
            let restored = ControlCenterPreferences::parse(&p.to_text());
            assert_eq!(
                restored.placement("builtin.network", StatusItemPlacement::Pinned),
                value
            );
        }
        let old = ControlCenterPreferences::parse("hidden=app.org.example:status\n");
        assert!(old.is_hidden("app.org.example:status"));
    }
}

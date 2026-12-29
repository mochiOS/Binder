use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use viewkit::theme::SpacingTokens as UiSpacing;
use viewkit::theme::component_metrics::switcher as ui_size;
use viewkit::theme::desktop_metrics::app_switcher::{
    ICON_SIZE, ITEM_HEIGHT, ITEM_WIDTH, PANEL_PADDING,
};

use crate::platform::{AppInfo, DesktopPlatform, ProcessId, RemoteWindowId, SwitchWindow};
use crate::window::DesktopWindows;
use viewkit::{
    event::{EventContext, EventResult, ViewEvent},
    platform::{Key, PointerButton},
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

const MAX_VISIBLE: usize = 7;

#[derive(Clone)]
pub(super) struct Entry {
    pub(super) process: ProcessId,
    pub(super) app: AppInfo,
    pub(super) minimized: bool,
}

#[derive(Clone)]
struct SwitchItem {
    process: ProcessId,
    token: Option<RemoteWindowId>,
    name: String,
    icon: Option<PathBuf>,
    minimized: bool,
}

fn switch_items(
    entries: Vec<Entry>,
    has_focus: bool,
    native: Vec<SwitchWindow>,
) -> (Vec<SwitchItem>, bool) {
    let mut items = Vec::new();
    let mut positions = HashMap::<ProcessId, usize>::new();
    let mut focused = None;
    for window in native.into_iter().rev() {
        let index = *positions.entry(window.process).or_insert_with(|| {
            // A window opened via Workspace may have no Binder catalogue entry.
            // The title is display text only, never an application identifier.
            items.push(SwitchItem {
                process: window.process,
                name: String::new(),
                icon: None,
                token: None,
                minimized: true,
            });
            items.len() - 1
        });
        // Z-order includes minimized windows. Prefer the focused or top visible
        // sibling, falling back to the frontmost minimized one only if necessary.
        let item = &mut items[index];
        if item.token.is_none() || (!window.minimized && (item.minimized || window.focused)) {
            item.token = Some(window.token);
            item.name = window.title;
            item.minimized = window.minimized;
        }
        if window.focused && !window.minimized {
            focused = Some(index);
        }
    }
    for (ordinal, entry) in entries.into_iter().enumerate() {
        if let Some(&index) = positions.get(&entry.process) {
            items[index].name = entry.app.name;
            items[index].icon = entry.app.icon.map(|icon| icon.path);
        } else {
            if ordinal == 0 && has_focus && focused.is_none() {
                focused = Some(items.len());
            }
            items.push(SwitchItem {
                process: entry.process,
                token: None,
                name: entry.app.name,
                icon: entry.app.icon.map(|icon| icon.path),
                minimized: entry.minimized,
            });
        }
    }
    if let Some(index) = focused {
        items[..=index].rotate_right(1);
    }
    (items, focused.is_some())
}

#[derive(Default)]
pub(crate) struct AppSwitcherState {
    entries: Vec<SwitchItem>,
    selected: usize,
    open: bool,
}

#[derive(Clone)]
enum CachedIcon {
    Image(ImageData),
    Missing,
}

pub(crate) struct AppSwitcherLayer<C> {
    content: C,
    platform: Rc<RefCell<dyn DesktopPlatform>>,
    windows: State<DesktopWindows>,
    apps: State<Vec<AppInfo>>,
    running_apps: State<Vec<String>>,
    state: Rc<RefCell<AppSwitcherState>>,
    hovered: Cell<Option<usize>>,
    icon_cache: RefCell<HashMap<PathBuf, CachedIcon>>,
}

impl<C: View> AppSwitcherLayer<C> {
    pub(crate) fn new(
        content: C,
        platform: Rc<RefCell<dyn DesktopPlatform>>,
        windows: State<DesktopWindows>,
        apps: State<Vec<AppInfo>>,
        running_apps: State<Vec<String>>,
        state: Rc<RefCell<AppSwitcherState>>,
    ) -> Self {
        Self {
            content,
            platform,
            windows,
            apps,
            running_apps,
            state,
            hovered: Cell::new(None),
            icon_cache: RefCell::new(HashMap::new()),
        }
    }

    fn begin_or_advance(&self, backwards: bool) {
        let mut state = self.state.borrow_mut();
        if !state.open {
            let (entries, has_focus) = running_entries(
                &self.platform,
                &self.windows,
                &self.apps,
                &self.running_apps,
            );
            let Ok(native) = self.platform.borrow().switch_windows() else {
                return;
            };
            let (items, has_focus) = switch_items(entries, has_focus, native);
            state.entries = items;
            state.open = !state.entries.is_empty();
            state.selected = if backwards {
                state.entries.len().saturating_sub(1)
            } else {
                usize::from(has_focus && state.entries.len() > 1)
            };
            return;
        }
        let count = state.entries.len();
        if count > 0 {
            state.selected = if backwards {
                (state.selected + count - 1) % count
            } else {
                (state.selected + 1) % count
            };
        }
    }

    fn finish(&self, activate: bool) {
        let entry = {
            let mut state = self.state.borrow_mut();
            let entry = activate
                .then(|| state.entries.get(state.selected).cloned())
                .flatten();
            state.open = false;
            state.entries.clear();
            entry
        };
        self.hovered.set(None);
        if let Some(entry) = entry {
            if let Some(token) = entry.token {
                if let Err(error) = self
                    .platform
                    .borrow()
                    .activate_switch_window(entry.process, token)
                {
                    binder_error!("failed to activate native window: {error:?}");
                }
                return;
            }
            if let Err(error) = self.platform.borrow().activate_application(entry.process) {
                binder_error!("failed to activate app: {error:?}");
                return;
            }
            self.windows.update(|desktop| {
                desktop.activate_process(entry.process);
            });
        }
    }

    fn visible_range(state: &AppSwitcherState, bounds: Rect) -> std::ops::Range<usize> {
        let available = (bounds.size.width - 2.0 * PANEL_PADDING).max(0.0);
        let capacity = (available / ITEM_WIDTH).floor() as usize;
        let count = state.entries.len().min(capacity.clamp(1, MAX_VISIBLE));
        let start = state
            .selected
            .saturating_sub(count / 2)
            .min(state.entries.len().saturating_sub(count));
        start..start + count
    }

    fn panel(bounds: Rect, count: usize) -> Rect {
        let width = ITEM_WIDTH * count as f32 + PANEL_PADDING * 2.0;
        Rect::new(
            bounds.origin.x + (bounds.size.width - width) / 2.0,
            bounds.origin.y + (bounds.size.height - ITEM_HEIGHT - PANEL_PADDING * 2.0) / 2.0,
            width,
            ITEM_HEIGHT + PANEL_PADDING * 2.0,
        )
    }

    fn item(panel: Rect, local: usize) -> Rect {
        Rect::new(
            panel.origin.x + PANEL_PADDING + local as f32 * ITEM_WIDTH,
            panel.origin.y + PANEL_PADDING,
            ITEM_WIDTH,
            ITEM_HEIGHT,
        )
    }

    fn hit(&self, bounds: Rect, position: Point) -> Option<usize> {
        let state = self.state.borrow();
        let range = Self::visible_range(&state, bounds);
        let panel = Self::panel(bounds, range.len());
        range
            .enumerate()
            .find_map(|(local, index)| Self::item(panel, local).contains(position).then_some(index))
    }

    fn load_icon(&self, path: &Path) -> CachedIcon {
        if let Some(icon) = self.icon_cache.borrow().get(path) {
            return icon.clone();
        }
        let icon = if path.extension().and_then(|value| value.to_str()) == Some("svg") {
            SvgData::from_path(path)
                .ok()
                .and_then(|svg| ImageData::from_svg(&svg, 72, 72).ok())
                .map_or(CachedIcon::Missing, CachedIcon::Image)
        } else {
            ImageData::thumbnail_from_path(path, 72, 72)
                .map_or(CachedIcon::Missing, CachedIcon::Image)
        };
        self.icon_cache
            .borrow_mut()
            .insert(path.to_path_buf(), icon.clone());
        icon
    }

    fn paint_icon(&self, app: &SwitchItem, bounds: Rect, context: &mut PaintContext<'_>) {
        if let Some(path) = app.icon.as_deref()
            && let CachedIcon::Image(image) = self.load_icon(path)
        {
            super::app_icon::paint(image, bounds, context);
        } else {
            super::app_icon::paint_fallback_icon(bounds, context);
        }
    }
}

impl<C: View> View for AppSwitcherLayer<C> {
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.content.measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.content.paint(bounds, context);
        let state = self.state.borrow();
        if !state.open {
            return;
        }
        let range = Self::visible_range(&state, bounds);
        let panel = Self::panel(bounds, range.len());
        Surface::floating().paint(panel, context);
        for (local, index) in range.enumerate() {
            let entry = &state.entries[index];
            let item = Self::item(panel, local);
            if index == state.selected {
                Rectangle::new()
                    .color(RectangleColor::Custom(context.theme.shell.selection_soft))
                    .radius(CornerRadius::Large)
                    .paint(item, context);
            } else if self.hovered.get() == Some(index) {
                Rectangle::new()
                    .color(RectangleColor::Custom(context.theme.shell.item_hover))
                    .radius(CornerRadius::Large)
                    .paint(item, context);
            }
            let icon = Rect::new(
                item.origin.x + (item.size.width - ICON_SIZE) / 2.0,
                item.origin.y + ui_size::ICON_TOP,
                ICON_SIZE,
                ICON_SIZE,
            );
            self.paint_icon(entry, icon, context);
            if entry.minimized {
                let marker = context.theme.layout.status_marker_size;
                let offset = (ICON_SIZE - marker * 1.5).max(0.0);
                Rectangle::new()
                    .color(RectangleColor::Custom(context.theme.colors.text_secondary))
                    .radius(CornerRadius::Full)
                    .paint(
                        Rect::new(
                            icon.origin.x + offset,
                            icon.origin.y + offset,
                            marker,
                            marker,
                        ),
                        context,
                    );
            }
            Text::styled(entry.name.clone(), TextRole::Caption)
                .alignment(TextAlignment::Center)
                .paint(
                    Rect::new(
                        item.origin.x + UiSpacing::DEFAULT.extra_small,
                        item.origin.y + ui_size::LABEL_TOP,
                        item.size.width - UiSpacing::DEFAULT.small,
                        ui_size::LABEL_HEIGHT,
                    ),
                    context,
                );
        }
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        match event {
            ViewEvent::KeyPressed {
                key: Key::Tab,
                modifiers,
            } if modifiers.alt() => {
                self.begin_or_advance(modifiers.shift());
                context.request_redraw();
                EventResult::Consumed
            }
            ViewEvent::KeyPressed { key: key @ (Key::ArrowLeft | Key::ArrowRight), .. }
                if self.state.borrow().open => {
                self.begin_or_advance(*key == Key::ArrowLeft);
                self.hovered.set(None);
                context.request_redraw();
                EventResult::Consumed
            }
            ViewEvent::KeyPressed { key: Key::Enter, .. } |
            ViewEvent::KeyReleased { key: Key::Alt, .. } if self.state.borrow().open => {
                self.finish(true);
                context.request_redraw();
                EventResult::Consumed
            }
            ViewEvent::KeyPressed {
                key: Key::Escape, ..
            } if self.state.borrow().open => {
                self.finish(false);
                context.request_redraw();
                EventResult::Consumed
            }
            ViewEvent::PointerMoved { position } if self.state.borrow().open => {
                let hovered = self.hit(bounds, *position);
                if self.hovered.replace(hovered) != hovered {
                    context.request_redraw();
                }
                EventResult::Consumed
            }
            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            } if self.state.borrow().open => {
                if let Some(index) = self.hit(bounds, *position) {
                    self.state.borrow_mut().selected = index;
                    self.finish(true);
                } else {
                    self.finish(false);
                }
                context.request_redraw();
                EventResult::Consumed
            }
            _ if self.state.borrow().open => EventResult::Consumed,
            _ => self.content.handle_event(bounds, event, context),
        }
    }
}

/// Snapshot only the running apps. A minimized window can be above the
/// focused window in the stacking order, so distinguish focus from z-order.
pub(super) fn running_entries(
    platform: &Rc<RefCell<dyn DesktopPlatform>>,
    windows: &State<DesktopWindows>,
    apps: &State<Vec<AppInfo>>,
    running: &State<Vec<String>>,
) -> (Vec<Entry>, bool) {
    let platform = platform.borrow();
    apps.with(|apps| {
        let mut by_process = HashMap::new();
        let mut by_bundle = HashMap::new();
        for app in apps {
            if let Some(pid) = platform.process_id_for_bundle(&app.bundle_id) {
                by_process.insert(pid, app);
                by_bundle.insert(app.bundle_id.as_str(), pid);
            }
        }
        let mut entries: Vec<Entry> = Vec::with_capacity(by_process.len());
        let mut positions = HashMap::<ProcessId, usize>::new();
        let mut focused = None;
        windows.with(|desktop| {
            for window in desktop.windows.iter().rev() {
                let Some(pid) = window.process_id else {
                    continue;
                };
                let Some(&app) = by_process.get(&pid) else {
                    continue;
                };
                let index = *positions.entry(pid).or_insert_with(|| {
                    entries.push(Entry {
                        process: pid,
                        app: app.clone(),
                        minimized: true,
                    });
                    entries.len() - 1
                });
                entries[index].minimized &= window.minimized;
                if Some(window.id) == desktop.focused && !window.minimized {
                    focused = Some(index);
                }
            }
        });
        if let Some(index) = focused {
            entries[..=index].rotate_right(1);
        }
        // Windowless apps follow the platform's running order.
        running.with(|bundles| {
            for bundle in bundles {
                let Some(&process) = by_bundle.get(bundle.as_str()) else {
                    continue;
                };
                positions.entry(process).or_insert_with(|| {
                    entries.push(Entry {
                        process,
                        app: by_process[&process].clone(),
                        minimized: false,
                    });
                    entries.len() - 1
                });
            }
        });
        (entries, focused.is_some())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{PlatformError, SystemAction, SystemBarState};

    #[derive(Default)]
    struct Platform {
        lookups: Cell<usize>,
    }

    impl DesktopPlatform for Platform {
        fn refresh(&mut self) -> Result<bool, PlatformError> {
            Ok(false)
        }
        fn system_bar_state(&self) -> Result<SystemBarState, PlatformError> {
            Ok(Default::default())
        }
        fn perform_system_action(&self, _: SystemAction) -> Result<(), PlatformError> {
            Ok(())
        }
        fn process_id_for_bundle(&self, bundle: &str) -> Option<ProcessId> {
            self.lookups.set(self.lookups.get() + 1);
            bundle.parse().ok().map(ProcessId)
        }
    }

    fn layer(count: u32) -> (AppSwitcherLayer<Rectangle>, Rc<RefCell<Platform>>) {
        let platform = Rc::new(RefCell::new(Platform::default()));
        let mut desktop = DesktopWindows::default();
        let apps = (1..=count)
            .map(|id| {
                desktop.open_test(ProcessId(id), id.to_string(), 320, 200, true);
                AppInfo {
                    bundle_id: id.to_string(),
                    name: id.to_string(),
                    root: PathBuf::new(),
                    version: String::new(),
                    developer: String::new(),
                    entry: String::new(),
                    description: String::new(),
                    icon: None,
                    resources: Vec::new(),
                }
            })
            .collect::<Vec<_>>();
        let running = apps.iter().map(|app| app.bundle_id.clone()).collect();
        (
            AppSwitcherLayer::new(
                Rectangle::new(),
                platform.clone(),
                State::new(desktop),
                State::new(apps),
                State::new(running),
                Rc::new(RefCell::new(AppSwitcherState::default())),
            ),
            platform,
        )
    }

    #[test]
    fn alt_tab_after_minimizing_restores_the_other_app() {
        let (layer, _) = layer(2);
        layer
            .windows
            .update(|desktop| desktop.minimize(desktop.focused.unwrap()));
        layer.begin_or_advance(false);
        {
            let state = layer.state.borrow();
            assert_eq!(state.entries[state.selected].process, ProcessId(2));
            assert!(state.entries[state.selected].minimized);
        }
        layer.finish(true);
        layer.windows.with(|desktop| {
            assert_eq!(desktop.focused, Some(desktop.windows.last().unwrap().id));
            assert_eq!(
                desktop.windows.last().unwrap().process_id,
                Some(ProcessId(2))
            );
            assert!(!desktop.windows.last().unwrap().minimized);
        });
    }

    #[test]
    fn one_process_lookup_per_app_and_one_entry_per_process() {
        let (layer, platform) = layer(10);
        layer.windows.update(|desktop| {
            let (extra, _) = desktop.open_test(ProcessId(3), "extra".into(), 320, 200, true);
            desktop.minimize(extra);
        });
        layer.begin_or_advance(true);
        let state = layer.state.borrow();
        assert_eq!(state.entries.len(), 10);
        assert!(state.entries.iter().all(|entry| !entry.minimized));
        assert_eq!(state.entries[state.selected].process, ProcessId(1));
        assert_eq!(platform.borrow().lookups.get(), 10);
    }
    #[test]
    fn no_focused_window_starts_with_the_most_recent_application() {
        let (layer, _) = layer(2);
        layer.windows.update(|desktop| {
            desktop.minimize(desktop.focused.unwrap());
            desktop.minimize(desktop.focused.unwrap());
        });
        layer.begin_or_advance(false);
        let state = layer.state.borrow();
        assert_eq!(state.entries[state.selected].process, ProcessId(2));
        assert!(state.entries.iter().all(|item| item.minimized));
    }

    #[test]
    fn compact_switcher_keeps_every_keyboard_selection_clickable() {
        let (layer, _) = layer(10);
        let bounds = Rect::new(20., 40., 320., 400.);
        for _ in 0..10 {
            layer.begin_or_advance(false);
            let selected = layer.state.borrow().selected;
            let hits = (0..320)
                .filter_map(|x| layer.hit(bounds, Point::new(20. + x as f32, 240.)))
                .filter(|&index| index == selected)
                .count();
            assert!(
                hits >= ITEM_WIDTH as usize,
                "selection {selected} has {hits} visible pixels"
            );
        }
    }
    #[test]
    fn native_focus_and_workspace_windows_override_launch_order() {
        let (layer, _) = layer(2);
        let (known, _) = running_entries(
            &layer.platform,
            &layer.windows,
            &layer.apps,
            &layer.running_apps,
        );
        let window = |id: u32, focused| SwitchWindow {
            process: ProcessId(id),
            token: RemoteWindowId(u64::from(id)),
            title: "Document".into(),
            focused,
            minimized: false,
        };
        let (items, has_focus) = switch_items(
            known,
            false,
            vec![window(2, false), window(3, false), window(1, true)],
        );
        assert!(has_focus);
        assert_eq!(
            items.iter().map(|item| item.process.0).collect::<Vec<_>>(),
            [1, 3, 2]
        );
        assert_eq!(items[0].name, "1");
        assert_eq!(items[1].name, "Document");
        assert_eq!(items[1].token, Some(RemoteWindowId(3)));
    }

    #[test]
    fn visible_window_takes_priority_over_minimized_sibling() {
        let window = |token, minimized, focused| SwitchWindow {
            process: ProcessId(3),
            token: RemoteWindowId(token),
            title: format!("Document {token}"),
            focused,
            minimized,
        };
        for (windows, expected, focused) in [
            (vec![window(1, false, false), window(2, true, false)], 1, false),
            (vec![window(1, false, true), window(2, false, false)], 1, true),
            (vec![window(1, true, false), window(2, true, false)], 2, false),
        ] {
            let (items, has_focus) = switch_items(vec![], false, windows);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].token, Some(RemoteWindowId(expected)));
            assert_eq!(items[0].name, format!("Document {expected}"));
            assert_eq!(items[0].minimized, expected == 2);
            assert_eq!(has_focus, focused);
        }
    }
}

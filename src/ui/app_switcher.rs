use viewkit::theme::component_metrics::switcher as ui_size;
use viewkit::theme::SpacingTokens as UiSpacing;
use viewkit::theme::desktop_metrics::app_switcher::{ITEM_WIDTH, ITEM_HEIGHT, ICON_SIZE, PANEL_PADDING};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::platform::{AppInfo, DesktopPlatform, ProcessId};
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

#[derive(Default)]
pub(crate) struct AppSwitcherState {
    entries: Vec<Entry>,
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
            state.entries = running_entries(
                &self.platform,
                &self.windows.get(),
                &self.apps.get(),
                &self.running_apps.get(),
            );
            state.open = !state.entries.is_empty();
            state.selected = if state.entries.len() > 1 { 1 } else { 0 };
            if backwards && state.entries.len() > 1 {
                state.selected = state.entries.len() - 1;
            }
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
            if let Err(error) = self.platform.borrow().activate_application(entry.process) {
                binder_error!("failed to activate app {}: {error:?}", entry.app.bundle_id);
            }
            self.windows.update(|desktop| {
                desktop.activate_process(entry.process);
            });
        }
    }

    fn visible_range(state: &AppSwitcherState) -> std::ops::Range<usize> {
        let count = state.entries.len().min(MAX_VISIBLE);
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
        let range = Self::visible_range(&state);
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

    fn paint_icon(&self, app: &AppInfo, bounds: Rect, context: &mut PaintContext<'_>) {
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
        let range = Self::visible_range(&state);
        let panel = Self::panel(bounds, range.len());
        Surface::floating()
            .paint(panel, context);
        for (local, index) in range.enumerate() {
            let entry = &state.entries[index];
            let item = Self::item(panel, local);
            if index == state.selected {
                Rectangle::new()
                    .color(RectangleColor::Custom(
                        context.theme.shell.selection_soft,
                    ))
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
            self.paint_icon(&entry.app, icon, context);
            if entry.minimized {
                let marker = context.theme.layout.status_marker_size;
                let offset = (ICON_SIZE - marker * 1.5).max(0.0);
                Rectangle::new()
                    .color(RectangleColor::Custom(
                        context.theme.colors.text_secondary,
                    ))
                    .radius(CornerRadius::Full)
                    .paint(
                        Rect::new(icon.origin.x + offset, icon.origin.y + offset, marker, marker),
                        context,
                    );
            }
            Text::styled(entry.app.name.clone(), TextRole::Caption)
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

/// The shell switcher presentations share actual process/window enumeration.
pub(super) fn running_entries(
    platform: &Rc<RefCell<dyn DesktopPlatform>>,
    desktop: &DesktopWindows,
    apps: &[AppInfo],
    running: &[String],
) -> Vec<Entry> {
    let platform = platform.borrow();
    let by_process = apps
        .iter()
        .filter_map(|app| {
            platform
                .process_id_for_bundle(&app.bundle_id)
                .map(|pid| (pid, app))
        })
        .collect::<HashMap<_, _>>();
    let mut seen = HashSet::new();
    let mut entries = desktop
        .windows
        .iter()
        .rev()
        .filter_map(|window| {
            let process = window.process_id?;
            let app = by_process.get(&process)?;
            if !seen.insert(process) {
                return None;
            }
            Some(Entry {
                process,
                app: (*app).clone(),
                minimized: desktop
                    .windows
                    .iter()
                    .filter(|candidate| candidate.process_id == Some(process))
                    .all(|candidate| candidate.minimized),
            })
        })
        .collect::<Vec<_>>();
    for bundle in running {
        let Some(app) = apps.iter().find(|app| &app.bundle_id == bundle) else {
            continue;
        };
        let Some(process) = platform.process_id_for_bundle(bundle) else {
            continue;
        };
        if seen.insert(process) {
            entries.push(Entry {
                process,
                app: app.clone(),
                minimized: false,
            });
        }
    }
    entries
}

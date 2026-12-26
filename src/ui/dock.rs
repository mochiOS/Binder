use viewkit::theme::component_metrics::dock as ui_size;
use viewkit::theme::SpacingTokens as UiSpacing;
use viewkit::theme::desktop_metrics::dock::{DOCK_MAGNIFICATION_RADIUS, DOCK_ICON_LIFT, DOCK_PRESS_DROP, DOCK_INTERACTION_TOP_OVERFLOW, DOCK_REDRAW_MARGIN, DOCK_MENU_WIDTH, DOCK_MENU_HEIGHT, DOCK_MENU_GAP, DOCK_TOOLTIP_MARGIN};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::{desktop_metrics as metrics, dock_material::{DockMaterial, enclosing_radius}};
use appcore::localization::Language;
use crate::dock_preferences::DockPreferences;
use crate::platform::{AppInfo, AppLaunch, DesktopPlatform};

use crate::window::{DesktopWindows, ProcessActivation};
use viewkit::{
    animation::VisibilityTransition,
    event::{EventContext, EventResult, ViewEvent},
    platform::{PointerButton, TouchPhase},
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

const DOCK_HEIGHT: f32 = metrics::DOCK_HEIGHT;
const DOCK_BOTTOM_MARGIN: f32 = metrics::DOCK_BOTTOM;
const DOCK_HORIZONTAL_PADDING: f32 = metrics::DOCK_PADDING;
const DOCK_ITEM_SIZE: f32 = metrics::DOCK_ICON;
const DOCK_ITEM_GAP: f32 = metrics::DOCK_GAP;
const DOCK_ICON_SIZE: f32 = metrics::DOCK_ICON;
const DOCK_ICON_MAX_SIZE: f32 = DOCK_ICON_SIZE + UiSpacing::DEFAULT.large;
use viewkit::theme::desktop_metrics::REVEAL_EDGE as DOCK_REVEAL_EDGE;
const NATIVE_OVERLAP_CACHE_INTERVAL: Duration = Duration::from_millis(50);
use viewkit::theme::desktop_metrics::WINDOW_EFFECT_EXTENT;
const APP_LIBRARY_BUNDLE_ID: &str = "internal:app-library";

use viewkit::theme::desktop_metrics::MENU_REDRAW_MARGIN as DOCK_MENU_REDRAW_MARGIN;

const DOCK_SIDE_MARGIN: f32 = metrics::DOCK_SIDE_MARGIN;


struct DockItemVisual {
    icon: Rect,
    influence: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DockMenuAction {
    Open,
    Pin,
    Unpin,
}

#[derive(Default)]
pub(crate) struct DockVisibility {
    transition: Option<VisibilityTransition>,
    edge_hover: bool,
    painted_rect: Option<Rect>,
    lifted_icons: Vec<(usize, Rect)>,
}

impl DockVisibility {
    fn sample(&mut self, visible: bool, theme: &Theme, now: Instant) -> (f32, Option<Instant>) {
        let motion = if self.transition.is_none() {
            theme.motion.reduced().standard
        } else {
            theme.motion.standard
        };
        self.transition
            .get_or_insert_with(VisibilityTransition::default)
            .sample(visible, motion, now)
    }
}

#[derive(Default)]
pub(crate) struct DockPress {
    index: Cell<Option<usize>>,
    touch: RefCell<Option<DockTouch>>,
}

struct DockTouch {
    id: u64,
    bundle_id: Option<String>,
}

pub(crate) struct DockLayer<C> {
    content: C,
    language: Language,
    platform: Rc<RefCell<dyn DesktopPlatform>>,
    windows: State<DesktopWindows>,
    apps: State<Vec<AppInfo>>,
    hovered: Rc<Cell<Option<usize>>>,
    pressed: Rc<DockPress>,
    pointer: Rc<Cell<Option<Point>>>,
    cursor_position: Rc<Cell<Option<Point>>>,
    visibility: Rc<RefCell<DockVisibility>>,
    running_apps: State<Vec<String>>,
    preferences: State<DockPreferences>,
    app_library_open: State<bool>,
    fast_poll_until: Rc<Cell<Option<Instant>>>,
    launch_failure_states: Rc<
        RefCell<HashMap<crate::window::WindowId, super::launch_failure::LaunchFailureWindowState>>,
    >,
    icon_cache: super::app_icon::AppIcons,
    native_overlap_cache: Cell<Option<(Instant, bool)>>,
    pin_menu: Menu,
    unpin_menu: Menu,
    menu_index: Rc<Cell<Option<usize>>>,
    menu_action_requested: Rc<Cell<Option<DockMenuAction>>>,
    dragged_pin: Rc<Cell<Option<usize>>>,
    drag_did_move: Rc<Cell<bool>>,
}

impl<C> DockLayer<C>
where
    C: View,
{
    pub(crate) fn new(
        content: C,
        language: Language,
        platform: Rc<RefCell<dyn DesktopPlatform>>,
        windows: State<DesktopWindows>,
        apps: State<Vec<AppInfo>>,
        hovered: Rc<Cell<Option<usize>>>,
        pressed: Rc<DockPress>,
        pointer: Rc<Cell<Option<Point>>>,
        cursor_position: Rc<Cell<Option<Point>>>,
        visibility: Rc<RefCell<DockVisibility>>,
        running_apps: State<Vec<String>>,
        preferences: State<DockPreferences>,
        app_library_open: State<bool>,
        fast_poll_until: Rc<Cell<Option<Instant>>>,
        launch_failure_states: Rc<
            RefCell<
                HashMap<crate::window::WindowId, super::launch_failure::LaunchFailureWindowState>,
            >,
        >,
    ) -> Self {
        let menu_action_requested = Rc::new(Cell::new(None));
        let open_action = Rc::clone(&menu_action_requested);
        let pin_action = Rc::clone(&menu_action_requested);
        let open_unpin_action = Rc::clone(&menu_action_requested);
        let unpin_action = Rc::clone(&menu_action_requested);

        Self {
            content,
            language,
            platform,
            windows,
            apps,
            hovered,
            pressed,
            pointer,
            cursor_position,
            visibility,
            running_apps,
            preferences,
            app_library_open,
            fast_poll_until,
            launch_failure_states,
            icon_cache: super::app_icon::AppIcons::default(),
            native_overlap_cache: Cell::new(None),
            pin_menu: Menu::new()
                .item(MenuItem::new(language.text("Open", "開く")).on_select(move || {
                    open_action.set(Some(DockMenuAction::Open));
                }))
                .item(MenuItem::new(language.text("Pin to Dock", "Dockに固定")).on_select(move || {
                    pin_action.set(Some(DockMenuAction::Pin));
                })),
            unpin_menu: Menu::new()
                .item(MenuItem::new(language.text("Open", "開く")).on_select(move || {
                    open_unpin_action.set(Some(DockMenuAction::Open));
                }))
                .item(MenuItem::new(language.text("Unpin from Dock", "Dockの固定を解除")).on_select(move || {
                    unpin_action.set(Some(DockMenuAction::Unpin));
                })),
            menu_index: Rc::new(Cell::new(None)),
            menu_action_requested,
            dragged_pin: Rc::new(Cell::new(None)),
            drag_did_move: Rc::new(Cell::new(false)),
        }
    }

    pub(super) fn with_icon_cache(mut self, cache: super::app_icon::AppIcons) -> Self {
        self.icon_cache = cache;
        self
    }

    fn active_menu(&self, index: usize) -> &Menu {
        let pinned = self
            .dock_apps()
            .get(index)
            .is_some_and(|app| self.preferences.get().is_pinned(&app.bundle_id));
        if pinned {
            &self.unpin_menu
        } else {
            &self.pin_menu
        }
    }

    fn update_pin(&self, bundle_id: &str, pin: bool) {
        self.preferences.update(|preferences| {
            let changed = if pin {
                preferences.pin(bundle_id)
            } else {
                preferences.unpin(bundle_id)
            };
            if changed && let Err(error) = preferences.save() {
                binder_error!("failed to save Dock preferences: {error}");
            }
        });
    }

    fn dock_apps(&self) -> Vec<AppInfo> {
        let mut visible = ordered_applications(
            &self.apps,
            &self.preferences,
            &self.running_apps,
        );
        visible.push(app_library_item(self.language));
        visible
    }

    fn pinned_visible_count(&self) -> usize {
        self.apps.with(|apps| self.preferences.with(|preferences| {
            preferences.pinned().iter()
                .filter(|bundle_id| apps.iter().any(|app| &app.bundle_id == *bundle_id))
                .count()
        }))
    }

    fn base_dock_rect(&self, bounds: Rect) -> Option<Rect> {
        if self.windows.with(|windows| windows.dock_always_visible) {
            return (bounds.size.width > 0.).then(|| Rect::new(
                bounds.origin.x,
                bounds.origin.y + bounds.size.height - DOCK_HEIGHT,
                bounds.size.width,
                DOCK_HEIGHT,
            ));
        }
        let width = bounds.size.width - DOCK_SIDE_MARGIN * 2.0;

        if width <= 0.0 {
            return None;
        }

        let x = bounds.origin.x + DOCK_SIDE_MARGIN;

        let y = bounds.origin.y
            + bounds.size.height
            - DOCK_BOTTOM_MARGIN
            - DOCK_HEIGHT;

        Some(Rect::new(x, y, width, DOCK_HEIGHT))
    }

    fn painted_dock_rect(&self) -> Option<Rect> {
        self.visibility.borrow().painted_rect
    }

    fn overlaps_window(&self, dock: Rect) -> bool {
        if self
            .windows
            .with(|windows| Self::windows_overlap_dock(windows, dock))
        {
            return true;
        }
        let now = Instant::now();
        if let Some((sampled_at, overlaps)) = self.native_overlap_cache.get()
            && now.saturating_duration_since(sampled_at) < NATIVE_OVERLAP_CACHE_INTERVAL
        {
            return overlaps;
        }
        let overlaps = self
            .platform
            .borrow()
            .native_windows_overlap(dock)
            .unwrap_or_else(|_| !self.running_apps.get().is_empty());
        self.native_overlap_cache.set(Some((now, overlaps)));
        overlaps
    }

    fn windows_overlap_dock(windows: &DesktopWindows, dock: Rect) -> bool {
        windows.windows.iter().any(|window| {
            !window.minimized
                && (window.restore_frame.is_some() || window.frame.intersection(dock).is_some())
        })
    }

    fn should_show(&self, bounds: Rect) -> bool {
        let Some(dock) = self.base_dock_rect(bounds) else {
            return false;
        };
        self.windows.with(|windows| windows.dock_always_visible)
            || !self.overlaps_window(dock)
            || self.visibility.borrow().edge_hover
            || self.menu_index.get().is_some()
    }

    fn animation_damage(bounds: Rect) -> Rect {
        let height = ui_size::REVEAL_HEIGHT.min(bounds.size.height);
        Rect::new(
            bounds.origin.x,
            bounds.origin.y + bounds.size.height - height,
            bounds.size.width,
            height,
        )
    }

    fn update_edge_hover(&self, bounds: Rect, position: Option<Point>) -> bool {
        let Some(dock) = self.base_dock_rect(bounds) else {
            return false;
        };
        let mut visibility = self.visibility.borrow_mut();
        let was_hovering = visibility.edge_hover;
        let can_retain = was_hovering || visibility.painted_rect.is_some();
        visibility.edge_hover = position.is_some_and(|position| {
            Self::edge_hover_for_position(bounds, dock, position, can_retain)
        });
        was_hovering != visibility.edge_hover
    }

    fn edge_hover_for_position(
        bounds: Rect,
        dock: Rect,
        position: Point,
        was_hovering: bool,
    ) -> bool {
        let bottom = bounds.origin.y + bounds.size.height;
        let at_bottom_edge = position.x >= bounds.origin.x
            && position.x < bounds.origin.x + bounds.size.width
            && position.y >= bottom - DOCK_REVEAL_EDGE
            && position.y <= bottom;
        let over_dock = was_hovering
            && position.x >= dock.origin.x
            && position.x < dock.origin.x + dock.size.width
            && position.y >= dock.origin.y - DOCK_INTERACTION_TOP_OVERFLOW
            && position.y <= bottom;
        at_bottom_edge || over_dock
    }

    fn lifted_icon_at(&self, position: Point) -> Option<usize> {
        self.visibility.borrow().lifted_icons.iter().rev()
            .find_map(|(index, rect)| rect.contains(position).then_some(*index))
    }

    fn request_dock_redraw(
        &self,
        bounds: Rect,
        first: Option<usize>,
        second: Option<usize>,
        context: &mut EventContext<'_>,
    ) {
        let Some(dock) = self.painted_dock_rect() else {
            return;
        };
        let tooltip_shadow = context.theme().tooltip.shadow.resolve(&context.theme().shadows)
            .into_iter().flat_map(|shadow| shadow.layers).flatten()
            .map(|shadow| shadow.blur_radius + shadow.spread + shadow.offset_x.abs().max(shadow.offset_y.abs()))
            .fold(0.0, f32::max);
        let lift = DOCK_ICON_LIFT + (DOCK_ICON_MAX_SIZE - DOCK_ICON_SIZE) * 0.5;
        let horizontal_radius =
            DOCK_MAGNIFICATION_RADIUS + DOCK_ICON_MAX_SIZE / 2.0 + DOCK_REDRAW_MARGIN;
        let apps = self.dock_apps();
        let mut dirty = None;
        for index in [first, second].into_iter().flatten() {
            let item = Self::slot(dock, index, apps.len());
            let center_x = item.origin.x + item.size.width / 2.0;
            let top = lift + DOCK_REDRAW_MARGIN;
            let mut affected = Rect::new(
                center_x - horizontal_radius,
                dock.origin.y - top,
                horizontal_radius * 2.0,
                dock.size.height + top + DOCK_REDRAW_MARGIN,
            );
            if let Some(app) = apps.get(index) {
                let tooltip = Tooltip::new(app.name.as_str());
                let mut measure = context.measure_context();
                let rest = Self::tooltip_bounds(&tooltip, item, bounds, &mut measure);
                let lifted = Rect::new(item.origin.x, item.origin.y - lift, item.size.width, item.size.height);
                let hover = Self::tooltip_bounds(&tooltip, lifted, bounds, &mut measure);
                affected = affected.union(rest.union(hover).expanded(tooltip_shadow + 1.0));
            }
            dirty = Some(dirty.map_or(affected, |current: Rect| current.union(affected)));
        }
        if let Some(dirty) = dirty {
            context.request_redraw_in(dirty);
        }
    }

    fn item_rect(&self, dock: Rect, index: usize) -> Rect {
        Self::slot(dock, index, self.dock_apps().len())
    }

    fn slot(dock: Rect, index: usize, count: usize) -> Rect {
        let app_count = count.saturating_sub(1);

        let y = dock.origin.y
            + (dock.size.height - DOCK_ITEM_SIZE) / 2.0;

        // App Library
        if index == app_count {
            return Rect::new(
                dock.origin.x + DOCK_HORIZONTAL_PADDING,
                y,
                DOCK_ITEM_SIZE,
                DOCK_ITEM_SIZE,
            );
        }

        // Application group
        let group_width = app_count as f32 * DOCK_ITEM_SIZE
            + app_count.saturating_sub(1) as f32 * DOCK_ITEM_GAP;

        let start_x = dock.origin.x
            + (dock.size.width - group_width) / 2.0;

        let x = start_x
            + index as f32 * (DOCK_ITEM_SIZE + DOCK_ITEM_GAP);

        Rect::new(x, y, DOCK_ITEM_SIZE, DOCK_ITEM_SIZE)
    }

    fn hit_index(&self, position: Point) -> Option<usize> {
        let dock = self.painted_dock_rect()?;

        if !dock.contains(position) {
            return self.lifted_icon_at(position);
        }

        let apps = self.dock_apps();

        for index in 0..apps.len() {
            let item = Self::slot(dock, index, apps.len());

            if position.x >= item.origin.x && position.x <= item.origin.x + item.size.width {
                return Some(index);
            }
        }

        None
    }

    fn pointer_for_hit(&self, hit: Option<usize>) -> Option<Point> {
        let dock = self.painted_dock_rect()?;
        let item = self.item_rect(dock, hit?);
        Some(Point::new(
            item.origin.x + item.size.width / 2.0,
            item.origin.y + item.size.height / 2.0,
        ))
    }

    fn is_inside_dock(&self, position: Point) -> bool {
        self.painted_dock_rect()
            .is_some_and(|dock| dock.contains(position) || self.lifted_icon_at(position).is_some())
    }

    fn menu_bounds(&self, bounds: Rect) -> Option<Rect> {
        let index = self.menu_index.get()?;
        let dock = self.painted_dock_rect()?;
        let item = self.item_rect(dock, index);
        let center_x = item.origin.x + item.size.width / 2.0;
        let minimum_x = bounds.origin.x;
        let maximum_x = (bounds.origin.x + bounds.size.width - DOCK_MENU_WIDTH).max(minimum_x);
        let x = (center_x - DOCK_MENU_WIDTH / 2.0).clamp(minimum_x, maximum_x);
        let y = (dock.origin.y - DOCK_MENU_GAP - DOCK_MENU_HEIGHT).max(bounds.origin.y);

        Some(Rect::new(x, y, DOCK_MENU_WIDTH, DOCK_MENU_HEIGHT))
    }

    fn request_menu_redraw(&self, bounds: Rect, context: &mut EventContext<'_>) {
        if let Some(menu) = self.menu_bounds(bounds) {
            context.request_redraw_in(menu.expanded(DOCK_MENU_REDRAW_MARGIN));
        }
    }

    fn close_menu(&self, bounds: Rect, context: &mut EventContext<'_>) {
        let previous_hovered = self.hovered.get();
        self.request_menu_redraw(bounds, context);
        self.menu_index.set(None);
        self.menu_action_requested.set(None);
        self.hovered.set(None);
        self.pointer.set(None);
        self.pressed.index.set(None);
        self.request_dock_redraw(bounds, previous_hovered, None, context);
    }

    fn open_menu(&self, bounds: Rect, index: usize, context: &mut EventContext<'_>) {
        let previous_hovered = self.hovered.get();
        self.request_menu_redraw(bounds, context);
        self.menu_index.set(Some(index));
        self.menu_action_requested.set(None);
        self.hovered.set(Some(index));
        self.pointer.set(self.pointer_for_hit(Some(index)));
        self.pressed.index.set(None);
        self.request_menu_redraw(bounds, context);
        self.request_dock_redraw(bounds, previous_hovered, Some(index), context);
    }

    fn handle_touch(
        &self,
        bounds: Rect,
        id: u64,
        phase: TouchPhase,
        position: Point,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        let inside = self.is_inside_dock(position);
        let mut touch = self.pressed.touch.borrow_mut();
        if touch.is_none() {
            if phase != TouchPhase::Started || !inside {
                return EventResult::Ignored;
            }
            let hit = self.hit_index(position);
            let bundle_id = hit.and_then(|index| {
                self.dock_apps().get(index).map(|app| app.bundle_id.clone())
            });
            *touch = Some(DockTouch { id, bundle_id });
            self.dragged_pin.set(None);
            self.drag_did_move.set(false);
            let previous = self.pressed.index.replace(hit);
            self.request_dock_redraw(bounds, previous, hit, context);
            return EventResult::Consumed;
        }

        let Some(contact) = touch.as_mut().filter(|contact| contact.id == id) else {
            return if inside { EventResult::Consumed } else { EventResult::Ignored };
        };
        let hit = self.hit_index(position).filter(|&index| {
            contact.bundle_id.as_ref().is_some_and(|bundle_id| {
                self.dock_apps().get(index).is_some_and(|app| &app.bundle_id == bundle_id)
            })
        });
        match phase {
            TouchPhase::Started => {}
            TouchPhase::Moved if hit.is_some() => {}
            TouchPhase::Moved => {
                contact.bundle_id = None;
                let previous = self.pressed.index.take();
                self.request_dock_redraw(bounds, previous, None, context);
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                *touch = None;
                drop(touch);
                let previous = self.pressed.index.take();
                if phase == TouchPhase::Ended && let Some(index) = hit {
                    self.activate_with_redraw(index, context);
                }
                self.request_dock_redraw(bounds, previous, hit, context);
            }
        }
        EventResult::Consumed
    }

    fn activate_with_redraw(&self, index: usize, context: &mut EventContext<'_>) {
        let before = self.visible_windows_damage();
        let activation_changed = self
            .activate_or_launch(index)
            .is_some_and(ProcessActivation::changed_window_state);
        let after = self.visible_windows_damage();
        context.request_redraw();
        if activation_changed || before != after {
            let dirty = match (before, self.visible_windows_damage()) {
                (Some(before), Some(after)) => Some(before.union(after)),
                (Some(dirty), None) | (None, Some(dirty)) => Some(dirty),
                (None, None) => None,
            };
            if let Some(dirty) = dirty {
                context.request_redraw_in(dirty);
            }
        }
    }

    fn magnification_influence(item: Rect, pointer: Option<Point>) -> f32 {
        let Some(pointer) = pointer else {
            return 0.0;
        };

        let center_x = item.origin.x + item.size.width / 2.0;

        let distance = (pointer.x - center_x).abs();

        if distance >= DOCK_MAGNIFICATION_RADIUS {
            return 0.0;
        }

        let t = 1.0 - distance / DOCK_MAGNIFICATION_RADIUS;

        t * t * (3.0 - 2.0 * t)
    }

    fn item_visual(
        item: Rect,
        index: usize,
        pointer: Option<Point>,
        pressed: Option<usize>,
        motion_enabled: bool,
    ) -> DockItemVisual {
        if !motion_enabled {
            return DockItemVisual { icon: item, influence: 0.0 };
        }

        let influence = Self::magnification_influence(item, pointer);

        let mut icon_size = DOCK_ICON_SIZE + (DOCK_ICON_MAX_SIZE - DOCK_ICON_SIZE) * influence;

        let mut lift = DOCK_ICON_LIFT * influence;

        if pressed == Some(index) {
            icon_size *= 0.94;
            lift = (lift - DOCK_PRESS_DROP).max(0.0);
        }

        let center_x = item.origin.x + item.size.width / 2.0;

        let center_y = item.origin.y + item.size.height / 2.0;

        let icon = Rect::new(
            center_x - icon_size / 2.0,
            center_y - icon_size / 2.0 - lift,
            icon_size,
            icon_size,
        );

        DockItemVisual { icon, influence }
    }

    fn activate_or_launch(&self, index: usize) -> Option<ProcessActivation> {
        let apps = self.dock_apps();

        let Some(app) = apps.get(index).cloned() else {
            return None;
        };

        if app.bundle_id == APP_LIBRARY_BUNDLE_ID {
            self.hovered.set(None);
            self.pointer.set(None);
            self.app_library_open.update(|open| *open = !*open);
            return Some(ProcessActivation::NoWindow);
        }

        // A launch must not keep the Dock revealed merely because the pointer
        // is still over the icon that was clicked. The bottom edge can reveal it again.
        self.visibility.borrow_mut().edge_hover = false;
        self.hovered.set(None);
        self.pointer.set(None);

        let running_process = self.platform.borrow().process_id_for_bundle(&app.bundle_id);
        let process_id = match running_process {
            Some(process_id) => process_id,
            None => match self.platform.borrow_mut().launch_app(&app) {
                Ok(launch) => {
                    self.fast_poll_until
                        .set(Some(Instant::now() + Duration::from_secs(5)));
                    match launch {
                        AppLaunch::Ready(process_id) => process_id,
                        AppLaunch::Starting => return Some(ProcessActivation::NoWindow),
                    }
                }
                Err(error) => {
                    self.windows.update(|desktop| {
                        super::launch_failure::open(&app, error, desktop, &self.launch_failure_states);
                    });
                    return None;
                }
            },
        };

        if running_process.is_some()
            && let Err(error) = self.platform.borrow().activate_application(process_id)
        {
            binder_error!("failed to activate app {}: {error:?}", app.bundle_id);
        }

        let mut activation = ProcessActivation::NoWindow;
        self.windows.update(|desktop| {
            activation = desktop.activate_process(process_id);
        });
        Some(activation)
    }

    fn visible_windows_damage(&self) -> Option<Rect> {
        self.windows
            .get()
            .windows
            .iter()
            .filter(|window| !window.minimized)
            .map(|window| window.frame.expanded(WINDOW_EFFECT_EXTENT))
            .reduce(Rect::union)
    }

    fn paint_app_icon(&self, app: &AppInfo, bounds: Rect, context: &mut PaintContext<'_>) {
        if app.bundle_id == APP_LIBRARY_BUNDLE_ID {
            self.paint_app_library_icon(bounds, context);
            return;
        }
        if let Some(icon) = &app.icon {
            if let Some(image) = self.icon_cache.load(icon, bounds, context.scale_factor()) {
                super::app_icon::paint(image, bounds, context);

                return;
            }
        }

        super::app_icon::paint_fallback_icon(bounds, context);
    }

    fn paint_app_library_icon(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        let material = DockMaterial::for_theme(context.theme);
        Rectangle::new()
            .color(RectangleColor::Custom(material.app_library_icon_background))
            .radius(super::app_icon::radius(bounds))
            .border(BorderStyle::custom(material.app_library_icon_border, 1.0))
            .paint(bounds, context);

        let cell_size = bounds.size.width * 0.3;
        let gap = bounds.size.width * 0.075;
        let total = cell_size * 2.0 + gap;
        let start_x = bounds.origin.x + (bounds.size.width - total) / 2.0;
        let start_y = bounds.origin.y + (bounds.size.height - total) / 2.0;
        self.apps.with(|apps| {
            for (index, app) in apps.iter().take(4).enumerate() {
                let column = index % 2;
                let row = index / 2;
                let cell = Rect::new(
                    start_x + column as f32 * (cell_size + gap),
                    start_y + row as f32 * (cell_size + gap),
                    cell_size,
                    cell_size,
                );

                let inset = cell_size * 0.08;
                let icon = Rect::new(
                    cell.origin.x + inset,
                    cell.origin.y + inset,
                    cell.size.width - inset * 2.0,
                    cell.size.height - inset * 2.0,
                );
                Rectangle::new()
                    .color(RectangleColor::Custom(material.app_library_icon_tile))
                    .radius(CornerRadius::Custom(enclosing_radius(cell, icon)))
                    .paint(cell, context);
                if let Some(path) = app.icon.as_deref()
                    && let Some(image) = self.icon_cache.load(path, icon, context.scale_factor())
                {
                    super::app_icon::paint(image, icon, context);
                }
            }
        });
    }

    fn tooltip_bounds(tooltip: &Tooltip, icon: Rect, viewport: Rect, context: &mut MeasureContext<'_>) -> Rect {
        let bottom = (icon.origin.y - DOCK_TOOLTIP_MARGIN)
            .clamp(viewport.origin.y, viewport.origin.y + viewport.size.height);
        let size = tooltip.measure(
            Constraints::loose(Size::new(viewport.size.width, bottom - viewport.origin.y)),
            context,
        );
        let left = (icon.origin.x + (icon.size.width - size.width) * 0.5).clamp(
            viewport.origin.x,
            viewport.origin.x + (viewport.size.width - size.width).max(0.0),
        );
        Rect::new(left, bottom - size.height, size.width, size.height)
    }

    fn paint_tooltip(app: &AppInfo, icon: Rect, bounds: Rect, context: &mut PaintContext<'_>) {
        let tooltip = Tooltip::new(app.name.as_str());
        let tooltip_bounds = Self::tooltip_bounds(
            &tooltip,
            icon,
            bounds,
            &mut MeasureContext {
                theme: context.theme,
                typography: context.typography,
                text_measurer: context.text_measurer,
            },
        );
        tooltip.paint(tooltip_bounds, context);
    }

    fn is_running(&self, app: &AppInfo) -> bool {
        self.running_apps.with(|running| running.contains(&app.bundle_id))
    }

    fn paint_running_indicator(
        dock: Rect,
        icon: Rect,
        color: Color,
        context: &mut PaintContext<'_>,
    ) {
        let width = context.theme.spacing.medium;
        let height = context.theme.spacing.micro;
        let bottom_margin = context.theme.spacing.extra_small;

        let x = icon.origin.x
            + (icon.size.width - width) / 2.0;

        let y = dock.origin.y + dock.size.height
            - height
            - bottom_margin;

        Rectangle::new()
            .color(RectangleColor::Custom(color))
            .radius(CornerRadius::Full)
            .paint(
                Rect::new(x, y, width, height),
                context,
            );
    }
}

impl<C> View for DockLayer<C>
where
    C: View,
{
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.content.measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.content.paint(bounds, context);

        let reveal_height = DOCK_REVEAL_EDGE.min(bounds.size.height);
        context.display_list.add_input_region(Rect::new(
            bounds.origin.x,
            bounds.origin.y + bounds.size.height - reveal_height,
            bounds.size.width,
            reveal_height,
        ));

        self.update_edge_hover(bounds, self.cursor_position.get());
        let now = Instant::now();
        let should_show = self.should_show(bounds);
        let (amount, next) = self
            .visibility
            .borrow_mut()
            .sample(should_show, context.theme, now);
        if let Some(next) = next {
            context.request_redraw_in_at(Self::animation_damage(bounds), next);
        }
        let dock = self
            .base_dock_rect(bounds)
            .filter(|_| amount > 0.001)
            .map(|mut dock| {
                dock.origin.y += (1.0 - amount) * (DOCK_HEIGHT + DOCK_BOTTOM_MARGIN + UiSpacing::DEFAULT.small);
                dock
            });
        // Input and the compositor's region must use the same animation sample.
        {
            let mut visibility = self.visibility.borrow_mut();
            visibility.painted_rect = dock;
            visibility.lifted_icons.clear();
        }
        let Some(dock) = dock else {
            return;
        };

        if let Some(region) = dock.intersection(bounds) {
            context.display_list.add_input_region(region);
        }

        let apps = self.dock_apps();
        let material = DockMaterial::for_theme(context.theme);
        Rectangle::new()
            .color(RectangleColor::Custom(
                material.background.with_alpha(viewkit::theme::component_metrics::opacity::DOCK_BACKGROUND),
            ))
            .radius(if self.windows.with(|windows| windows.dock_always_visible) {
                CornerRadius::None
            } else {
                CornerRadius::Custom(enclosing_radius(dock, Self::slot(dock, 0, apps.len())))
            })
            .shadow(ShadowStyle::Custom(material.shadow))
            .border(BorderStyle::custom(
                material.border,
                context.theme.surface.floating_stroke_width,
            ))
            .paint(dock, context);

        let hovered = self.hovered.get();

        let pressed = self.pressed.index.get();

        let pointer = self.pointer.get();
        let motion_enabled = !context.theme.motion.standard.duration.is_zero();

        let mut tooltip: Option<(&AppInfo, Rect)> = None;

        for (index, app) in apps.iter().enumerate() {
            let library = app.bundle_id == APP_LIBRARY_BUNDLE_ID;
            let item = Self::slot(dock, index, apps.len());
            let visual = Self::item_visual(item, index, pointer, pressed, motion_enabled && !library);
            let icon = snap_rect(visual.icon);
            // Hover retention extends above the dock, but an invisible strip
            // must not take clicks from a window touching the work area edge.
            if icon.origin.y < dock.origin.y
                && let Some(mut region) = icon.intersection(bounds)
            {
                region.size.height = region.size.height.min(dock.origin.y - region.origin.y);
                if context.display_list.add_input_region(region) {
                    self.visibility.borrow_mut().lifted_icons.push((index, region));
                }
            }

            let active = hovered == Some(index) || pressed == Some(index);
            if !library && active {
                let hover = material.item_hover;
                let strength = if !motion_enabled && pressed == Some(index) {
                    1.0
                } else {
                    0.7 + 0.3 * visual.influence
                };
                let opacity = hover.alpha as f32 * strength;
                let halo = icon.expanded(ui_size::HALO);

                Rectangle::new()
                    .color(RectangleColor::Custom(hover.with_alpha(opacity as u8)))
                    .radius(CornerRadius::Custom(enclosing_radius(halo, icon)))
                    .paint(halo, context);
            }

            self.paint_app_icon(app, icon, context);
            if library && (active || self.app_library_open.get()) {
                let alpha = if pressed == Some(index) { 40 } else { 22 };
                Rectangle::new()
                    .color(RectangleColor::Custom(Color::BLACK.with_alpha(alpha)))
                    .radius(super::app_icon::radius(icon))
                    .paint(icon, context);
            }

            if self.is_running(app) {
                Self::paint_running_indicator(
                    dock,
                    icon,
                    viewkit::theme::desktop_metrics::DOCK_RUNNING_INDICATOR,
                    context,
                );
            }

            if hovered == Some(index) && !(library && self.app_library_open.get()) {
                tooltip = Some((app, icon));
            }
        }

        if self.menu_index.get().is_none()
            && let Some((app, icon)) = tooltip
        {
            Self::paint_tooltip(app, icon, bounds, context);
        }

        if let Some(menu_bounds) = self.menu_bounds(bounds) {
            if let Some(index) = self.menu_index.get() {
                self.active_menu(index).paint(menu_bounds, context);
            }
        }
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        match event {
            ViewEvent::PointerMoved { position } => {
                if self.update_edge_hover(bounds, Some(*position)) {
                    context.request_redraw_in(Self::animation_damage(bounds));
                }
            }
            ViewEvent::PointerPressed { position, .. }
            | ViewEvent::PointerReleased { position, .. } => {
                if self.update_edge_hover(bounds, Some(*position)) {
                    context.request_redraw_in(Self::animation_damage(bounds));
                }
            }
            ViewEvent::PointerLeft => {
                if self.update_edge_hover(bounds, None) {
                    context.request_redraw_in(Self::animation_damage(bounds));
                }
            }
            _ => {}
        }
        if let ViewEvent::Touch { id, phase, position } = *event {
            if self.menu_bounds(bounds).is_some() {
                return EventResult::Ignored;
            }
            let result = self.handle_touch(bounds, id, phase, position, context);
            return if result.is_consumed() {
                result
            } else {
                self.content.handle_event(bounds, event, context)
            };
        }
        if matches!(event, ViewEvent::FocusChanged { focused: false }) {
            self.pressed.touch.borrow_mut().take();
        }
        if self.pressed.touch.borrow().is_some() && event.position().is_some() {
            return EventResult::Consumed;
        }
        if let Some(menu_bounds) = self.menu_bounds(bounds) {
            match event {
                ViewEvent::KeyPressed {
                    key: Key::Escape, ..
                }
                | ViewEvent::FocusChanged { focused: false } => {
                    if let Some(index) = self.menu_index.get() {
                        self.active_menu(index).handle_event(
                            menu_bounds,
                            &ViewEvent::PointerLeft,
                            context,
                        );
                    }
                    self.close_menu(bounds, context);
                    return EventResult::Consumed;
                }
                ViewEvent::PointerMoved { position } => {
                    if menu_bounds.contains_rounded(Theme::current().menu.compact_radius, *position)
                    {
                        context.set_cursor(CursorIcon::Default);
                        if let Some(index) = self.menu_index.get() {
                            return self
                                .active_menu(index)
                                .handle_event(menu_bounds, event, context)
                                .merge(EventResult::Consumed);
                        }
                        return EventResult::Consumed;
                    }

                    if let Some(index) = self.menu_index.get() {
                        self.active_menu(index).handle_event(
                            menu_bounds,
                            &ViewEvent::PointerLeft,
                            context,
                        );
                    }
                    return EventResult::Consumed;
                }
                ViewEvent::PointerPressed {
                    position,
                    button: PointerButton::Primary,
                } => {
                    if menu_bounds.contains_rounded(Theme::current().menu.compact_radius, *position)
                    {
                        if let Some(index) = self.menu_index.get() {
                            return self
                                .active_menu(index)
                                .handle_event(menu_bounds, event, context)
                                .merge(EventResult::Consumed);
                        }
                        return EventResult::Consumed;
                    }

                    self.close_menu(bounds, context);
                    return EventResult::Consumed;
                }
                ViewEvent::PointerReleased {
                    position,
                    button: PointerButton::Primary,
                } => {
                    if !menu_bounds
                        .contains_rounded(Theme::current().menu.compact_radius, *position)
                    {
                        return EventResult::Consumed;
                    }

                    let index = self.menu_index.get();
                    let result = index.map_or(EventResult::Ignored, |index| {
                        self.active_menu(index)
                            .handle_event(menu_bounds, event, context)
                    });
                    if let Some(action) = self.menu_action_requested.replace(None) {
                        let app = index.and_then(|index| self.dock_apps().get(index).cloned());
                        self.close_menu(bounds, context);
                        if let Some(app) = app {
                            match action {
                                DockMenuAction::Open => {
                                    if let Some(index) = self
                                        .dock_apps()
                                        .iter()
                                        .position(|candidate| candidate.bundle_id == app.bundle_id)
                                    {
                                        self.activate_with_redraw(index, context);
                                    }
                                }
                                DockMenuAction::Pin => self.update_pin(&app.bundle_id, true),
                                DockMenuAction::Unpin => self.update_pin(&app.bundle_id, false),
                            }
                            context.request_redraw_in(bounds);
                        }
                    }
                    return result.merge(EventResult::Consumed);
                }
                ViewEvent::PointerPressed {
                    position,
                    button: PointerButton::Secondary,
                } => {
                    if let Some(index) = self.menu_index.get() {
                        self.active_menu(index).handle_event(
                            menu_bounds,
                            &ViewEvent::PointerLeft,
                            context,
                        );
                    }
                    if let Some(index) = self.hit_index(*position) {
                        self.open_menu(bounds, index, context);
                    } else {
                        self.close_menu(bounds, context);
                    }
                    return EventResult::Consumed;
                }
                ViewEvent::PointerLeft => {
                    if let Some(index) = self.menu_index.get() {
                        return self
                            .active_menu(index)
                            .handle_event(menu_bounds, event, context)
                            .merge(EventResult::Consumed);
                    }
                    return EventResult::Consumed;
                }
                _ => return EventResult::Consumed,
            }
        }

        match event {
            ViewEvent::PointerMoved { position } => {
                let inside = self.is_inside_dock(*position);

                let hit = if inside {
                    self.hit_index(*position)
                } else {
                    None
                };

                let previous_hovered = self.hovered.get();
                let changed = previous_hovered != hit;

                if changed {
                    self.hovered.set(hit);
                    self.pointer.set(self.pointer_for_hit(hit));
                    self.request_dock_redraw(bounds, previous_hovered, hit, context);
                }

                if let (Some(from), Some(to)) = (self.dragged_pin.get(), hit) {
                    let pinned_count = self.pinned_visible_count();
                    if from < pinned_count && to < pinned_count && from != to {
                        let dock_apps = self.dock_apps();
                        let from_bundle = dock_apps.get(from).map(|app| app.bundle_id.clone());
                        let to_bundle = dock_apps.get(to).map(|app| app.bundle_id.clone());
                        let mut moved = false;
                        if let (Some(from_bundle), Some(to_bundle)) = (from_bundle, to_bundle) {
                            self.preferences.update(|preferences| {
                                moved = preferences.move_pin_bundle(&from_bundle, &to_bundle);
                                if moved && let Err(error) = preferences.save() {
                                    binder_error!("failed to save Dock preferences: {error}");
                                }
                            });
                        }
                        if moved {
                            self.drag_did_move.set(true);
                            self.dragged_pin.set(Some(to));
                            self.pressed.index.set(Some(to));
                            context.request_redraw_in(bounds);
                        }
                    }
                }

                if inside {
                    context.set_cursor(CursorIcon::Pointer);

                    return EventResult::Consumed;
                }

                self.content.handle_event(bounds, event, context)
            }

            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            } => {
                if self.is_inside_dock(*position) {
                    let hit = self.hit_index(*position);
                    self.pressed.index.set(hit);
                    self.dragged_pin
                        .set(hit.filter(|index| *index < self.pinned_visible_count()));
                    self.drag_did_move.set(false);

                    self.request_dock_redraw(bounds, hit, None, context);

                    return EventResult::Consumed;
                }

                self.content.handle_event(bounds, event, context)
            }

            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Secondary,
            } => {
                if let Some(index) = self.hit_index(*position) {
                    if self
                        .dock_apps()
                        .get(index)
                        .is_some_and(|app| app.bundle_id != APP_LIBRARY_BUNDLE_ID)
                    {
                        self.open_menu(bounds, index, context);
                        return EventResult::Consumed;
                    }
                }

                self.content.handle_event(bounds, event, context)
            }

            ViewEvent::PointerReleased {
                position,
                button: PointerButton::Primary,
            } => {
                let pressed = self.pressed.index.get();

                let hit = self.hit_index(*position);

                if pressed.is_some() {
                    self.pressed.index.set(None);

                    self.dragged_pin.set(None);
                    let drag_did_move = self.drag_did_move.replace(false);

                    if !drag_did_move && pressed == hit {
                        if let Some(index) = hit {
                            self.activate_with_redraw(index, context);
                        }
                    }

                    self.request_dock_redraw(bounds, pressed, hit, context);

                    return EventResult::Consumed;
                }

                if self.is_inside_dock(*position) {
                    return EventResult::Consumed;
                }

                self.content.handle_event(bounds, event, context)
            }

            ViewEvent::PointerLeft | ViewEvent::FocusChanged { focused: false } => {
                let previous_hovered = self.hovered.get();
                let previous_pressed = self.pressed.index.get();
                let changed = self.hovered.get().is_some()
                    || self.pressed.index.get().is_some()
                    || self.pointer.get().is_some();

                if self.hovered.get().is_some() {
                    self.hovered.set(None);
                }
                if self.pressed.index.get().is_some() {
                    self.pressed.index.set(None);
                }
                self.dragged_pin.set(None);
                self.drag_did_move.set(false);
                if self.pointer.get().is_some() {
                    self.pointer.set(None);
                }

                if changed {
                    self.request_dock_redraw(bounds, previous_hovered, previous_pressed, context);
                }

                self.content.handle_event(bounds, event, context)
            }

            _ => {
                if let Some(position) = event.position() {
                    if self.is_inside_dock(position) {
                        return EventResult::Consumed;
                    }
                }

                self.content.handle_event(bounds, event, context)
            }
        }
    }
}

fn snap_rect(rect: Rect) -> Rect {
    let x = rect.origin.x.round();
    let y = rect.origin.y.round();

    let width = rect.size.width.round().max(1.0);
    let height = rect.size.height.round().max(1.0);

    Rect::new(x, y, width, height)
}

/// Both Dock orientations use the same pins and running application catalogue.
pub(super) fn ordered_applications(
    apps: &State<Vec<AppInfo>>,
    preferences: &State<DockPreferences>,
    running: &State<Vec<String>>,
) -> Vec<AppInfo> {
    apps.with(|apps| preferences.with(|preferences| {
        running.with(|running| visible_applications(apps, preferences, running))
    }))
}

fn visible_applications(
    apps: &[AppInfo],
    preferences: &DockPreferences,
    running: &[String],
) -> Vec<AppInfo> {
    let mut visible = Vec::new();
    for bundle_id in preferences.pinned().iter().chain(running.iter()) {
        if visible
            .iter()
            .any(|app: &AppInfo| &app.bundle_id == bundle_id)
        {
            continue;
        }
        if let Some(app) = apps.iter().find(|app| &app.bundle_id == bundle_id) {
            visible.push(app.clone());
        }
    }
    visible
}

fn app_library_item(language: Language) -> AppInfo {
    AppInfo {
        root: PathBuf::new(),
        name: language.text("App Library", "アプリケーション").into(),
        bundle_id: String::from(APP_LIBRARY_BUNDLE_ID),
        version: String::new(),
        developer: String::new(),
        entry: String::new(),
        description: String::new(),
        icon: None,
        resources: Vec::new(),
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::*;

    struct NativeWindowPlatform;

    impl DesktopPlatform for NativeWindowPlatform {
        fn native_background_color(
            &self,
            _area: Rect,
        ) -> Result<Option<Color>, crate::platform::PlatformError> {
            panic!("the fixed Dock material must not query the compositor for a backdrop")
        }

        fn system_bar_state(
            &self,
        ) -> Result<crate::platform::SystemBarState, crate::platform::PlatformError> {
            Ok(Default::default())
        }

        fn perform_system_action(
            &self,
            _action: crate::platform::SystemAction,
        ) -> Result<(), crate::platform::PlatformError> {
            Ok(())
        }

        fn refresh(&mut self) -> Result<bool, crate::platform::PlatformError> {
            Ok(false)
        }

        fn native_windows_overlap(
            &self,
            _area: Rect,
        ) -> Result<bool, crate::platform::PlatformError> {
            Ok(true)
        }
    }

    fn dock_layer(language: Language) -> DockLayer<Rectangle> {
        let platform: Rc<RefCell<dyn DesktopPlatform>> =
            Rc::new(RefCell::new(NativeWindowPlatform));
        DockLayer::new(
            Rectangle::new(),
            language,
            platform,
            State::new(DesktopWindows::default()),
            State::new(Vec::new()),
            Rc::new(Cell::new(None)),
            Rc::new(DockPress::default()),
            Rc::new(Cell::new(None)),
            Rc::new(Cell::new(None)),
            Rc::new(RefCell::new(DockVisibility::default())),
            State::new(Vec::new()),
            State::new(DockPreferences::default()),
            State::new(false),
            Rc::new(Cell::new(None)),
            Rc::new(RefCell::new(HashMap::new())),
        )
    }

    #[test]
    fn dock_touch_activates_only_the_primary_contact_on_release() {
        use viewkit::{
            event::EventDispatcher,
            platform::{PlatformEvent, TouchPhase},
            typography::TextMeasurer,
        };

        let layer = dock_layer(Language::English);
        let screen = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let dock = layer.base_dock_rect(screen).unwrap();
        layer.visibility.borrow_mut().painted_rect = Some(dock);
        let item = layer.item_rect(dock, 0);
        let x = (item.origin.x + item.size.width * 0.5) as _;
        let y = (item.origin.y + item.size.height * 0.5) as _;
        let theme = Theme::MATERIAL_LIGHT;
        let mut measurer = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        let mut dispatcher = EventDispatcher::new();

        dispatcher.dispatch(
            &layer, screen, &PlatformEvent::Touch { id: 1, phase: TouchPhase::Started, x, y },
            &mut context,
        );
        assert_eq!(layer.pressed.index.get(), Some(0));
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            dispatcher.dispatch(
                &layer, screen, &PlatformEvent::Touch { id: 2, phase, x, y }, &mut context,
            );
        }
        assert!(!layer.app_library_open.get());
        assert_eq!(layer.pressed.index.get(), Some(0));
        dispatcher.dispatch(
            &layer, screen, &PlatformEvent::Touch { id: 1, phase: TouchPhase::Ended, x, y },
            &mut context,
        );
        assert!(layer.app_library_open.get());
        assert!(layer.pressed.index.get().is_none());
    }

    #[test]
    fn native_dock_tap_owns_its_contact_and_never_needs_a_mouse_release() {
        use viewkit::{platform::TouchPhase, typography::TextMeasurer};

        let layer = dock_layer(Language::English);
        let screen = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let dock = layer.base_dock_rect(screen).unwrap();
        layer.visibility.borrow_mut().painted_rect = Some(dock);
        let item = layer.item_rect(dock, 0);
        let icon = Point::new(
            item.origin.x + item.size.width * 0.5,
            item.origin.y + item.size.height * 0.5,
        );
        let outside = Point::new(5.0, 5.0);
        let theme = Theme::MATERIAL_LIGHT;
        let mut measurer = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut measurer);
        let mut send = |id, phase, position| {
            let event = ViewEvent::Touch { id, phase, position };
            assert_eq!(layer.handle_event(screen, &event, &mut context), EventResult::Consumed);
        };

        send(1, TouchPhase::Started, icon);
        send(2, TouchPhase::Started, icon);
        send(2, TouchPhase::Ended, icon);
        assert!(!layer.app_library_open.get());
        send(1, TouchPhase::Moved, outside);
        send(1, TouchPhase::Ended, icon);
        assert!(!layer.app_library_open.get());
        send(3, TouchPhase::Started, icon);
        send(3, TouchPhase::Cancelled, icon);
        assert!(!layer.app_library_open.get());
        send(4, TouchPhase::Started, icon);
        send(4, TouchPhase::Ended, icon);
        assert!(layer.app_library_open.get());
    }

    #[test]
    fn dock_commands_and_library_name_follow_the_interface_language() {
        use viewkit::{draw_command::{DisplayList, DrawCommand}, typography::TextMeasurer};

        for (language, name, commands) in [
            (Language::English, "App Library", ["Open", "Pin to Dock", "Unpin from Dock"]),
            (Language::Japanese, "アプリケーション", ["開く", "Dockに固定", "Dockの固定を解除"]),
        ] {
            let dock = dock_layer(language);
            assert_eq!(dock.dock_apps().last().unwrap().name, name);
            for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
                let mut text = TextMeasurer::new();
                let mut list = DisplayList::new();
                let bounds = Rect::new(0., 0., 190., 80.);
                let mut paint = PaintContext::new(&mut list, &theme, &theme.typography, &mut text);
                dock.pin_menu.paint(bounds, &mut paint);
                dock.unpin_menu.paint(bounds, &mut paint);
                for label in commands {
                    assert!(list.commands().iter().any(|draw| matches!(draw,
                        DrawCommand::DrawText { command } if command.text == label)));
                }
            }
        }
    }

    #[test]
    fn dock_does_not_capture_buttons_in_the_window_above_it() {
        use viewkit::{draw_command::DisplayList, typography::TextMeasurer};

        let layer = dock_layer(Language::English);
        let bounds = Rect::new(0., 0., 1280., 800.);
        let mut display = DisplayList::new();
        let mut text = TextMeasurer::new();
        for pinned in [true, false] {
            layer.windows.update(|windows| windows.dock_always_visible = pinned);
            layer.cursor_position.set(Some(Point::new(640., 799.)));
            display.clear();
            let theme = Theme::LIGHT;
            layer.paint(bounds, &mut PaintContext::new(&mut display, &theme, &theme.typography, &mut text));
            let dock = layer.painted_dock_rect().unwrap();
            let item = layer.item_rect(dock, 0);
            for x in [item.origin.x + item.size.width / 2., 1024.] {
                let button = Point::new(x, dock.origin.y - 16.);
                assert!(display.input_regions().iter().all(|r| !r.contains(button)));
                assert!(!layer.is_inside_dock(button));
                assert_eq!(layer.hit_index(button), None);
            }
        }
    }

    #[test]
    fn only_visible_lifted_icons_extend_the_input_region() {
        use viewkit::{draw_command::DisplayList, typography::TextMeasurer};

        let layer = dock_layer(Language::English);
        let mut app = app_library_item(Language::English);
        app.bundle_id = "org.example.editor".into();
        layer.running_apps.set(vec![app.bundle_id.clone()]);
        layer.apps.set(vec![app]);
        let bounds = Rect::new(0., 0., 1280., 800.);
        let dock = layer.base_dock_rect(bounds).unwrap();
        let above = Point::new(640., dock.origin.y - 1.);
        let mut display = DisplayList::new();
        let mut text = TextMeasurer::new();
        let mut theme = Theme::LIGHT;
        layer.pointer.set(Some(Point::new(640., dock.origin.y + 12.)));
        for lifted in [true, false] {
            display.clear();
            layer.paint(bounds, &mut PaintContext::new(&mut display, &theme, &theme.typography, &mut text));
            assert_eq!(display.input_regions().iter().any(|r| r.contains(above)), lifted);
            assert_eq!(layer.hit_index(above), lifted.then_some(0));
            assert_eq!(layer.is_inside_dock(above), lifted);
            theme.motion = theme.motion.reduced();
        }
    }

    #[test]
    fn dock_slots_follow_pins_then_running_apps_without_duplicates() {
        let layer = dock_layer(Language::English);
        let pinned = "org.example.pinned";
        let running = "org.example.running";
        layer.apps.set([running, pinned].map(|id| AppInfo {
            bundle_id: id.into(),
            ..app_library_item(Language::English)
        }).into());
        layer.preferences.update(|prefs| assert!(prefs.pin(pinned)));
        layer.running_apps.set(vec![running.into(), pinned.into(), "org.example.unknown".into()]);
        let screen = Rect::new(0., 0., 1280., 800.);
        let dock = layer.base_dock_rect(screen).unwrap();
        layer.visibility.borrow_mut().painted_rect = Some(dock);
        for expected in [vec![pinned, running, APP_LIBRARY_BUNDLE_ID], vec![pinned, APP_LIBRARY_BUNDLE_ID]] {
            let apps = layer.dock_apps();
            assert_eq!(apps.iter().map(|app| app.bundle_id.as_str()).collect::<Vec<_>>(), expected);
            assert_eq!(layer.pinned_visible_count(), 1);
            for index in 0..apps.len() {
                let center = layer.pointer_for_hit(Some(index)).unwrap();
                assert_eq!(layer.hit_index(center), Some(index));
            }
            layer.running_apps.set(Vec::new());
        }
    }

    #[test]
    fn persistent_dock_spans_display_and_ignores_overlapping_windows() {
        let layer = dock_layer(Language::English);
        let bounds = Rect::new(10., 20., 1280., 800.);
        assert_eq!(layer.base_dock_rect(bounds), Some(Rect::new(10., 820. - DOCK_HEIGHT, 1280., DOCK_HEIGHT)));
        assert!(layer.should_show(bounds));
        layer.windows.update(|windows| windows.dock_always_visible = false);
        let dock = layer.base_dock_rect(bounds).unwrap();
        assert_eq!(dock.origin.x, 10. + DOCK_SIDE_MARGIN);
        assert_eq!(dock.origin.y, 820. - DOCK_BOTTOM_MARGIN - DOCK_HEIGHT);
        assert!(!layer.should_show(bounds));
    }

    #[test]
    fn native_window_occludes_dock_without_a_binder_window() {
        let layer = dock_layer(Language::English);
        assert!(layer.overlaps_window(Rect::new(490.0, 705.0, 300.0, DOCK_HEIGHT)));
        let screen = Rect::new(0.0, 0.0, 1280.0, 800.0);
        assert!(layer.update_edge_hover(screen, Some(Point::new(640.0, 798.0))));
        assert!(layer.update_edge_hover(screen, None));
        assert!(!layer.update_edge_hover(screen, Some(Point::new(640.0, 785.0))));
        layer.visibility.borrow_mut().painted_rect = layer.base_dock_rect(screen);
        assert!(layer.update_edge_hover(screen, Some(Point::new(640.0, 785.0))));
    }

    #[test]
    fn dock_uses_provider_motion_and_finishes_when_reduced_motion_is_enabled() {
        for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            let now = Instant::now();
            let middle = now + theme.motion.standard.duration / 2;
            let end = now + theme.motion.standard.duration;
            let mut visibility = DockVisibility::default();
            assert_eq!(visibility.sample(true, &theme, now), (1.0, None));
            assert!(visibility.sample(false, &theme, now).1.is_some());
            let (slide, next) = visibility.sample(false, &theme, middle);
            assert!(slide > 0.0 && slide < 1.0 && next.is_some());
            assert_eq!(visibility.sample(false, &theme, end), (0.0, None));
            assert!(visibility.sample(true, &theme, end).1.is_some());

            let mut reduced = theme;
            reduced.motion = theme.motion.reduced();
            assert_eq!(visibility.sample(true, &reduced, end), (1.0, None));
            assert_eq!(visibility.sample(false, &reduced, end), (0.0, None));
            assert_eq!(visibility.sample(true, &reduced, end), (1.0, None));
        }
    }

    #[test]
    fn reduced_motion_keeps_dock_icons_still_during_hover_and_press() {
        let layer = dock_layer(Language::English);
        let dock = layer.base_dock_rect(Rect::new(0.0, 0.0, 1280.0, 800.0)).unwrap();
        let item = layer.item_rect(dock, 0);
        let pointer = Some(Point::new(
            item.origin.x + item.size.width / 2.0,
            item.origin.y + item.size.height / 2.0,
        ));
        assert_ne!(DockLayer::<Rectangle>::item_visual(item, 0, pointer, None, true).icon, item);
        assert_eq!(DockLayer::<Rectangle>::item_visual(item, 0, pointer, None, false).icon, item);
        assert_eq!(DockLayer::<Rectangle>::item_visual(item, 0, pointer, Some(0), false).icon, item);
    }

    #[test]
    fn dock_uses_the_painted_frame_for_hits_when_the_slide_clock_advances() {
        use viewkit::{draw_command::DisplayList, typography::TextMeasurer};

        for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            let layer = dock_layer(Language::English);
            let screen = Rect::new(0.0, 0.0, 1280.0, 800.0);
            let mut display = DisplayList::new();
            let mut text = TextMeasurer::new();
            layer.windows.update(|windows| windows.dock_always_visible = false);
            layer.cursor_position.set(Some(Point::new(640.0, 798.0)));
            let mut paint = PaintContext::new(&mut display, &theme, &theme.typography, &mut text);
            layer.paint(screen, &mut paint);
            let dock = layer.painted_dock_rect().unwrap();
            let item = layer.item_rect(dock, 0);
            let position = Point::new(item.origin.x + item.size.width / 2.0, item.origin.y + 4.0);
            assert!(display.input_regions().iter().any(|rect| rect.contains(position)));
            layer.cursor_position.set(None);
            let transition_start = Instant::now() - theme.motion.standard.duration * 2;
            layer.visibility.borrow_mut().sample(false, &theme, transition_start);
            assert_eq!(layer.hit_index(position), Some(0));
            assert!(layer.is_inside_dock(position));

            display.clear();
            let mut paint = PaintContext::new(&mut display, &theme, &theme.typography, &mut text);
            layer.paint(screen, &mut paint);
            assert!(display.input_regions().iter().all(|rect| !rect.contains(position)));
            assert_eq!(layer.hit_index(position), None);
            assert!(!layer.is_inside_dock(position));
        }
    }

    #[test]
    fn edge_hover_ends_when_pointer_leaves_dock_horizontally() {
        let screen = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let dock = Rect::new(490.0, 705.0, 300.0, DOCK_HEIGHT);
        assert!(DockLayer::<Rectangle>::edge_hover_for_position(
            screen,
            dock,
            Point::new(100.0, 798.0),
            false,
        ));
        assert!(DockLayer::<Rectangle>::edge_hover_for_position(
            screen,
            dock,
            Point::new(640.0, 740.0),
            true,
        ));
        assert!(!DockLayer::<Rectangle>::edge_hover_for_position(
            screen,
            dock,
            Point::new(100.0, 740.0),
            true,
        ));
    }

    #[test]
    fn overlapping_visible_window_requires_dock_to_hide() {
        let dock = Rect::new(490.0, 705.0, 300.0, DOCK_HEIGHT);
        let mut windows = DesktopWindows::default();
        windows.open_about(
            crate::platform::ProcessId(1),
            String::from("Settings"),
            980,
            680,
            true,
        );
        windows.windows[0].frame = Rect::new(400.0, 230.0, 980.0, 550.0);
        assert!(DockLayer::<Rectangle>::windows_overlap_dock(&windows, dock));
        windows.windows[0].minimized = true;
        assert!(!DockLayer::<Rectangle>::windows_overlap_dock(
            &windows, dock
        ));
    }

    #[test]
    fn maximized_window_hides_dock_even_if_its_frame_is_stale() {
        let dock = Rect::new(490.0, 705.0, 300.0, DOCK_HEIGHT);
        let mut windows = DesktopWindows::default();
        let (id, _) = windows.open_about(
            crate::platform::ProcessId(1),
            String::from("Settings"),
            980,
            680,
            true,
        );
        windows.toggle_maximize(id, Rect::new(0.0, 40.0, 1280.0, 760.0));
        assert!(DockLayer::<Rectangle>::windows_overlap_dock(&windows, dock));
        windows.windows[0].frame = Rect::new(10.0, 40.0, 300.0, 300.0);
        assert!(DockLayer::<Rectangle>::windows_overlap_dock(&windows, dock));
        windows.windows[0].minimized = true;
        assert!(!DockLayer::<Rectangle>::windows_overlap_dock(
            &windows, dock
        ));
    }
}

#[cfg(test)]
mod tooltip_tests {
    use super::*;
    use viewkit::{draw_command::{DisplayList, DrawCommand}, typography::TextMeasurer};

    #[test]
    fn dock_tooltip_stays_within_the_viewport_and_uses_shared_material_colors() {
        let viewport = Rect::new(10.0, 20.0, 360.0, 250.0);
        let label = "ユーザーのアプリケーションと作業スペースの管理";
        let tooltip = Tooltip::new(label);
        for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            let mut text = TextMeasurer::new();
            for x in [viewport.origin.x, viewport.origin.x + viewport.size.width - DOCK_ICON_SIZE] {
                let icon = Rect::new(x, 180.0, DOCK_ICON_SIZE, DOCK_ICON_SIZE);
                let bounds = DockLayer::<EmptyView>::tooltip_bounds(
                    &tooltip,
                    icon,
                    viewport,
                    &mut MeasureContext { theme: &theme, typography: &theme.typography, text_measurer: &mut text },
                );
                assert_eq!(bounds.intersection(viewport), Some(bounds));
                assert_eq!(bounds.origin.y + bounds.size.height, icon.origin.y - DOCK_TOOLTIP_MARGIN);
                let mut list = DisplayList::new();
                tooltip.paint(
                    bounds,
                    &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
                );
                assert!(list.commands().iter().any(|paint| matches!(paint,
                    DrawCommand::DrawText { command }
                        if command.text == label && command.color == theme.tooltip.foreground)));
            }
        }
    }
}

use viewkit::theme::component_metrics::launcher as ui_size;
use viewkit::theme::SpacingTokens as UiSpacing;
use viewkit::theme::desktop_metrics::app_library::{OPEN_SLIDE, PANEL_WIDTH, PANEL_HEIGHT, PANEL_PADDING, APP_LIST_WIDTH, APP_ROW_HEIGHT, APP_ROW_ICON_SIZE, PINNED_ITEM_HEIGHT, PINNED_ICON_SIZE, HEADER_HEIGHT, MENU_WIDTH, MENU_HEIGHT, SECTION_HEIGHT};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use appcore::localization::Language;
use crate::dock_preferences::DockPreferences;
use crate::platform::{AppInfo, AppLaunch, DesktopPlatform};
use crate::window::{DesktopWindows, ProcessActivation};
use viewkit::{
    accessibility::{AccessibilityIdentity, AccessibilityNode, AccessibilityRole},
    components::TextFieldInteractionState,
    event::{EventContext, EventResult, ViewEvent},
    platform::{PointerButton, TouchPhase},
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

const OPEN_DURATION: Duration = Duration::from_millis(180);

fn opening_offset(elapsed: Duration, duration: Duration) -> f32 {
    if elapsed >= duration { return 0.0; }
    let remaining = 1.0 - elapsed.as_secs_f32() / duration.as_secs_f32();
    OPEN_SLIDE * remaining.powi(3)
}



const PINNED_COLUMNS: usize = 3;



#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    index: usize,
    pinned: bool,
}

#[derive(Clone, Copy)]
struct Pane {
    rect: Rect,
    columns: usize,
    row: f32,
    first: usize,
}

impl Pane {
    fn new(panel: Rect, pinned: bool, count: usize, scroll: &Cell<usize>) -> Self {
        let inner = (panel.size.width - 2.0 * PANEL_PADDING).max(0.0);
        let left = APP_LIST_WIDTH.min(inner * 0.42);
        let offset = if pinned { left + PANEL_PADDING } else { 0.0 };
        let width = if pinned { (inner - offset).max(0.0) } else { left };
        let columns = if pinned { PINNED_COLUMNS.min((width / ui_size::MIN_COLUMN) as usize).max(1) } else { 1 };
        let row = if pinned { PINNED_ITEM_HEIGHT } else { APP_ROW_HEIGHT };
        let height = (panel.size.height - HEADER_HEIGHT - SECTION_HEIGHT - PANEL_PADDING).max(0.0);
        let rect = Rect::new(panel.origin.x + PANEL_PADDING + offset,
            panel.origin.y + HEADER_HEIGHT + SECTION_HEIGHT, width, height);
        let mut pane = Self { rect, columns, row, first: 0 };
        pane.first = scroll.get().min(count.div_ceil(columns).saturating_sub(pane.rows()));
        scroll.set(pane.first);
        pane
    }

    fn rows(self) -> usize {
        ((self.rect.size.height / self.row) as usize).max(1)
    }

    fn items(self, indices: &[usize]) -> impl Iterator<Item = (usize, Rect)> + '_ {
        let width = self.rect.size.width / self.columns as f32;
        indices.iter().copied().skip(self.first * self.columns)
            .take(self.rows() * self.columns).enumerate().map(move |(i, index)| {
                (index, Rect::new(self.rect.origin.x + (i % self.columns) as f32 * width,
                    self.rect.origin.y + (i / self.columns) as f32 * self.row,
                    (width - UiSpacing::DEFAULT.extra_small).max(0.0), (self.row - UiSpacing::DEFAULT.extra_small).min(self.rect.size.height)))
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuAction {
    Open,
    Pin,
    Unpin,
    ToggleLauncher,
    MoveFirst,
}

#[derive(Debug, PartialEq, Eq)]
enum PrimaryTarget {
    Backdrop,
    Application(Entry, String),
    Blank,
}

#[derive(Default)]
struct LibraryKeyboard {
    targets: Vec<(Rect, Entry)>,
    application_identities: HashMap<(bool, String), AccessibilityIdentity>,
    focused: Option<Entry>,
    show_ring: bool,
}

impl LibraryKeyboard {
    fn record(
        &mut self,
        bounds: Rect,
        target: Entry,
        label: &str,
        bundle_id: &str,
        enabled: bool,
        selected: bool,
        context: &mut PaintContext<'_>,
    ) -> bool {
        let identity = *self.application_identities
            .entry((target.pinned, bundle_id.to_owned())).or_default();
        let focused = enabled && self.focused == Some(target);
        if enabled {
            self.targets.push((bounds, target));
        }
        let mut node = AccessibilityNode::new(AccessibilityRole::Button, bounds);
        node.identity = Some(identity);
        node.label = Some(label.into());
        node.enabled = enabled;
        node.focusable = enabled;
        node.focused = focused;
        node.selected = selected;
        context.record_accessibility(node);
        focused && self.show_ring
    }
}

#[derive(Default)]
pub(crate) struct PendingAppActivation {
    app: Option<AppInfo>,
    closed_frame_drawn: bool,
}

impl PendingAppActivation {
    pub(crate) fn queue_bundle(&mut self, apps: &State<Vec<AppInfo>>, bundle_id: &str) {
        let app = apps.with(|items| items.iter().find(|app| app.bundle_id == bundle_id).cloned());
        if let Some(app) = app {
            self.queue(app);
        } else {
            binder_error!("Application is not installed: {bundle_id}");
        }
    }

    pub(crate) fn queue(&mut self, app: AppInfo) {
        self.app = Some(app);
        self.closed_frame_drawn = false;
    }

    pub(super) fn advance(&mut self) -> PendingActivationStep {
        if self.app.is_none() {
            return PendingActivationStep::Idle;
        }
        if !self.closed_frame_drawn {
            self.closed_frame_drawn = true;
            return PendingActivationStep::PresentClosedFrame;
        }
        PendingActivationStep::Launch(self.app.take().unwrap())
    }
}

pub(super) enum PendingActivationStep {
    Idle,
    PresentClosedFrame,
    Launch(AppInfo),
}

/// Retained for the lifetime of the desktop, including between view rebuilds.
#[derive(Default)]
pub(crate) struct AppLibraryInteraction {
    hovered: Cell<Option<Entry>>,
    pressed: Cell<Option<Entry>>,
    touch: RefCell<Option<(u64, PrimaryTarget)>>,
    selected: Cell<Option<Entry>>,
    search: TextFieldInteractionState,
    keyboard: RefCell<LibraryKeyboard>,
    search_touch: Cell<Option<u64>>,
    scroll: [Cell<usize>; 2],
    swipe: Cell<Option<(Point, bool, usize)>>,
    was_open: Cell<bool>,
    opening_since: Cell<Option<Instant>>,
    painted_offset: Cell<f32>,
    menu_index: Cell<Option<usize>>,
    menu_position: Cell<Option<Point>>,
    menu_action: Rc<Cell<Option<MenuAction>>>,
}

pub(crate) struct AppLibraryLayer<C> {
    content: C,
    language: Language,
    platform: Rc<RefCell<dyn DesktopPlatform>>,
    windows: State<DesktopWindows>,
    apps: State<Vec<AppInfo>>,
    preferences: State<DockPreferences>,
    open: State<bool>,
    pending_activation: Rc<RefCell<PendingAppActivation>>,
    fast_poll_until: Rc<Cell<Option<Instant>>>,
    launch_failure_states: Rc<
        RefCell<HashMap<crate::window::WindowId, super::launch_failure::LaunchFailureWindowState>>,
    >,
    interaction: Rc<AppLibraryInteraction>,
    menus: [Menu; 4],
    icon_cache: super::app_icon::AppIcons,
}

impl<C> AppLibraryLayer<C>
where
    C: View,
{
    pub(crate) fn new(
        content: C,
        language: Language,
        platform: Rc<RefCell<dyn DesktopPlatform>>,
        windows: State<DesktopWindows>,
        apps: State<Vec<AppInfo>>,
        preferences: State<DockPreferences>,
        open: State<bool>,
        interaction: Rc<AppLibraryInteraction>,
        pending_activation: Rc<RefCell<PendingAppActivation>>,
        fast_poll_until: Rc<Cell<Option<Instant>>>,
        launch_failure_states: Rc<
            RefCell<
                HashMap<crate::window::WindowId, super::launch_failure::LaunchFailureWindowState>,
            >,
        >,
    ) -> Self {
        let menus = std::array::from_fn(|flags| {
            let dock = flags & 1 != 0;
            let pinned = flags & 2 != 0;
            let command = |label: &'static str, action: MenuAction| {
                let output = Rc::clone(&interaction.menu_action);
                MenuItem::new(label).on_select(move || output.set(Some(action)))
            };
            let menu = Menu::new()
                .item(command(language.text("Open", "開く"), MenuAction::Open))
                .item(command(if dock { language.text("Unpin from Dock", "Dockの固定を解除") }
                    else { language.text("Pin to Dock", "Dockに固定") },
                    if dock { MenuAction::Unpin } else { MenuAction::Pin }))
                .item(command(if pinned { language.text("Unpin from launcher", "ランチャーの固定を解除") }
                    else { language.text("Pin to launcher", "ランチャーに固定") }, MenuAction::ToggleLauncher));
            if pinned {
                menu.item(command(language.text("Move to front", "先頭に移動"), MenuAction::MoveFirst))
            } else { menu }
        });
        Self {
            content,
            language,
            platform,
            windows,
            apps,
            preferences,
            open,
            pending_activation,
            fast_poll_until,
            launch_failure_states,
            interaction,
            menus,
            icon_cache: super::app_icon::AppIcons::default(),
        }
    }

    pub(super) fn with_icon_cache(mut self, cache: super::app_icon::AppIcons) -> Self {
        self.icon_cache = cache;
        self
    }


    fn panel_rect(bounds: Rect) -> Rect {
        use super::desktop_metrics as metrics;
        let margin = metrics::DOCK_SIDE_MARGIN;
        let bottom = metrics::DOCK_BOTTOM + metrics::DOCK_HEIGHT + UiSpacing::DEFAULT.small;
        let width = PANEL_WIDTH.min((bounds.size.width - margin * 2.0).max(0.0));
        let height = PANEL_HEIGHT.min((bounds.size.height - bottom - metrics::SYSTEM_HEIGHT).max(0.0));
        Rect::new(bounds.origin.x + margin, bounds.origin.y + bounds.size.height - bottom - height,
            width, height)
    }

    fn search_field(&self) -> SearchBar {
        SearchBar::with_interaction(self.interaction.search.clone()).placeholder(
            self.language.text("Search applications", "アプリケーションを検索"),
        )
    }

    fn search_rect(panel: Rect, context: &MeasureContext<'_>) -> Rect {
        let width = (panel.size.width - 2.0 * PANEL_PADDING).max(0.0);
        let height = SearchBar::preferred_height(
            context.theme,
            context.typography.style(TextRole::Body).line_height,
            context.text_measurer.font_scale(),
        ).min(HEADER_HEIGHT - UiSpacing::DEFAULT.small);
        Rect::new(
            panel.origin.x + PANEL_PADDING,
            panel.origin.y + (HEADER_HEIGHT - height) * 0.5,
            width,
            height,
        )
    }


    fn filtered_indices(&self) -> Vec<usize> {
        let apps = self.apps.get();
        let mut ids = matching_app_indices(&apps, &self.interaction.search.value());
        ids.sort_by_cached_key(|&i| apps[i].name.to_lowercase());
        ids
    }

    fn indices(&self, pinned: bool) -> Vec<usize> {
        if !pinned { return self.filtered_indices(); }
        let apps = self.apps.get();
        let matching = matching_app_indices(&apps, &self.interaction.search.value());
        self.preferences.get().launcher().iter().filter_map(|id| {
            matching.iter().copied().find(|&i| &apps[i].bundle_id == id)
        }).collect()
    }

    fn pane(&self, panel: Rect, pinned: bool, count: usize) -> Pane {
        Pane::new(panel, pinned, count, &self.interaction.scroll[pinned as usize])
    }

    fn hit_index(&self, panel: Rect, position: Point) -> Option<Entry> {
        if position.y > panel.origin.y + panel.size.height - self.interaction.painted_offset.get() + UiSpacing::DEFAULT.small {
            return None;
        }
        for pinned in [false, true] {
            let ids = self.indices(pinned);
            let pane = self.pane(panel, pinned, ids.len());
            for (index, rect) in pane.items(&ids) {
                if rect.contains(position) { return Some(Entry { index, pinned }); }
            }
        }
        None
    }

    fn navigate(&self, panel: Rect, dx: isize, dy: isize) {
        let current = self.interaction.selected.get();
        let mut pinned = current.is_some_and(|e| e.pinned) || dx > 0;
        let mut ids = self.indices(pinned);
        let mut pane = self.pane(panel, pinned, ids.len());
        let mut selected = current.filter(|e| e.pinned == pinned).map(|e| e.index);
        if pinned && dx < 0 && selected.and_then(|i| ids.iter().position(|&v| v == i))
            .is_some_and(|pos| pos % pane.columns == 0) {
            pinned = false;
            ids = self.indices(false);
            pane = self.pane(panel, false, ids.len());
            selected = None;
        }
        let step = if dy != 0 { dy * pane.columns as isize } else { dx };
        let Some(index) = adjacent_selection(&ids, selected, step) else { return };
        let row = ids.iter().position(|&i| i == index).unwrap() / pane.columns;
        self.interaction.scroll[pinned as usize].set(pane.first.min(row).max((row + 1).saturating_sub(pane.rows())));
        let entry = Entry { index, pinned };
        self.interaction.selected.set(Some(entry));
        let mut keyboard = self.interaction.keyboard.borrow_mut();
        if keyboard.focused.is_some() { keyboard.focused = Some(entry); }
    }

    fn reset_selection(&self) {
        let filtered = self.filtered_indices();
        for scroll in &self.interaction.scroll { scroll.set(0); }
        self.interaction.swipe.set(None);
        self.interaction.selected.set(filtered.first().map(|&index| Entry { index, pinned: false }));
        self.interaction.hovered.set(None);
        self.interaction.pressed.set(None);
        self.interaction.touch.borrow_mut().take();
        self.close_menu();
    }

    fn ensure_open_session(&self) {
        if self.interaction.was_open.replace(true) {
            return;
        }
        self.interaction.opening_since.set(Some(Instant::now()));
        self.interaction.painted_offset.set(0.0);
        self.interaction.search.set_value("");
        self.interaction.search.set_focused(true);
        self.interaction.keyboard.borrow_mut().focused = None;
        self.interaction.search_touch.set(None);
        self.reset_selection();
        self.interaction.selected.set(None);
    }

    fn menu_bounds(&self, bounds: Rect) -> Option<Rect> {
        let position = self.interaction.menu_position.get()?;
        let x = position.x.clamp(
            bounds.origin.x,
            bounds.origin.x + bounds.size.width - MENU_WIDTH.min(bounds.size.width),
        );
        let y = position.y.clamp(
            bounds.origin.y,
            bounds.origin.y + bounds.size.height - MENU_HEIGHT.min(bounds.size.height),
        );
        Some(Rect::new(x, y, MENU_WIDTH, MENU_HEIGHT))
    }


    fn active_menu(&self) -> &Menu {
        let prefs = self.preferences.get();
        let flags = self.interaction.menu_index.get()
            .and_then(|i| self.apps.get().get(i).cloned())
            .map_or(0, |app| prefs.is_pinned(&app.bundle_id) as usize
                + 2 * prefs.launcher().contains(&app.bundle_id) as usize);
        &self.menus[flags]
    }

    fn close_menu(&self) {
        self.interaction.menu_index.set(None);
        self.interaction.menu_position.set(None);
        self.interaction.menu_action.set(None);
    }

    fn apply_menu_action(&self, context: &mut EventContext<'_>, bounds: Rect) {
        let Some(action) = self.interaction.menu_action.replace(None) else {
            return;
        };
        let app = self.interaction
            .menu_index
            .get()
            .and_then(|index| self.apps.get().get(index).cloned());
        self.close_menu();
        let Some(app) = app else {
            return;
        };
        match action {
            MenuAction::ToggleLauncher | MenuAction::MoveFirst => {
                self.preferences.update(|prefs| {
                    if prefs.change_launcher(&app.bundle_id, action == MenuAction::MoveFirst)
                        && let Err(error) = prefs.save() {
                        binder_error!("failed to save launcher pins: {error}");
                    }
                });
                self.reset_selection();
                self.interaction.keyboard.borrow_mut().focused = None;
            }
            MenuAction::Open => self.activate(&app, context),
            MenuAction::Pin => self.update_pin(&app.bundle_id, true),
            MenuAction::Unpin => self.update_pin(&app.bundle_id, false),
        }
        context.request_redraw_in(bounds);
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

    fn close(&self, context: &mut EventContext<'_>) {
        self.open.set(false);
        self.interaction.was_open.set(false);
        self.interaction.keyboard.borrow_mut().focused = None;
        self.interaction.touch.borrow_mut().take();
        self.interaction.pressed.set(None);
        self.close_menu();
        context.set_keyboard_capture(false);
        context.request_redraw();
    }

    fn primary_target(&self, panel: Rect, position: Point) -> PrimaryTarget {
        if position.y > panel.origin.y + panel.size.height - self.interaction.painted_offset.get() + UiSpacing::DEFAULT.small
            || !panel.contains_rounded(ui_size::PANEL_RADIUS, position) {
            return PrimaryTarget::Backdrop;
        }
        self.hit_index(panel, position)
            .and_then(|index| self.apps.with(|apps| {
                apps.get(index.index).map(|app| PrimaryTarget::Application(index, app.bundle_id.clone()))
            }))
            .unwrap_or(PrimaryTarget::Blank)
    }

    fn select_primary_target(&self, _bounds: Rect, panel: Rect, target: PrimaryTarget,
                             context: &mut EventContext<'_>) {
        match target {
            PrimaryTarget::Backdrop => self.close(context),
            PrimaryTarget::Application(index, bundle_id) => {
                self.interaction.pressed.set(Some(index));
                self.interaction.selected.set(Some(index));
                let app = self.apps.with(|apps| apps.get(index.index)
                    .filter(|app| app.bundle_id == bundle_id).cloned());
                if let Some(app) = app {
                    self.activate(&app, context);
                } else {
                    context.request_redraw_in(panel);
                }
            }
            PrimaryTarget::Blank => {
                self.interaction.pressed.set(None);
                self.interaction.selected.set(None);
                context.request_redraw_in(panel);
            }
        }
    }

    fn handle_touch(&self, bounds: Rect, panel: Rect, event: &ViewEvent,
                    context: &mut EventContext<'_>) {
        let ViewEvent::Touch { id, phase, position } = *event else { return };
        let mut touch = self.interaction.touch.borrow_mut();
        if phase == TouchPhase::Started && touch.is_none() {
            let target = self.primary_target(panel, position);
            self.interaction.pressed.set(match target {
                PrimaryTarget::Application(index, _) => Some(index),
                _ => None,
            });
            self.interaction.swipe.set([false, true].into_iter().find_map(|pinned| {
                let pane = self.pane(panel, pinned, self.indices(pinned).len());
                pane.rect.contains(position).then_some((position, pinned, pane.first))
            }));
            *touch = Some((id, target));
            context.request_redraw_in(panel);
            return;
        }
        let Some((owner, target)) = touch.as_ref() else { return };
        if *owner != id {
            return;
        }
        if phase == TouchPhase::Moved
            && let Some((start, pinned, first)) = self.interaction.swipe.get() {
            let dy = start.y - position.y;
            if dy.abs() >= UiSpacing::DEFAULT.small || matches!(target, PrimaryTarget::Blank) {
                let row = if pinned { PINNED_ITEM_HEIGHT } else { APP_ROW_HEIGHT };
                self.interaction.scroll[pinned as usize].set(first.saturating_add_signed((dy / row).round() as isize));
                *touch = Some((id, PrimaryTarget::Blank));
                self.interaction.pressed.set(None);
                context.request_redraw_in(panel);
                return;
            }
        }
        let same_target = phase != TouchPhase::Cancelled
            && *target == self.primary_target(panel, position);
        if phase == TouchPhase::Moved && same_target {
            return;
        }
        let (_, target) = touch.take().unwrap();
        drop(touch);
        self.interaction.pressed.set(None);
        context.request_redraw_in(panel);
        if phase == TouchPhase::Ended && same_target {
            self.select_primary_target(bounds, panel, target, context);
        }
    }

    fn activate(&self, app: &AppInfo, context: &mut EventContext<'_>) {
        self.pending_activation.borrow_mut().queue(app.clone());
        self.close(context);
    }

    fn perform_activation(&self, app: &AppInfo) {
        perform_activation(
            app,
            &self.platform,
            &self.windows,
            &self.fast_poll_until,
            &self.launch_failure_states,
        );
    }

    fn advance_pending_activation(&self, context: &mut PaintContext<'_>) {
        let step = self.pending_activation.borrow_mut().advance();
        match step {
            PendingActivationStep::Idle => {}
            PendingActivationStep::PresentClosedFrame => {
                context.request_redraw_at(Instant::now());
            }
            PendingActivationStep::Launch(app) => {
                self.perform_activation(&app);
                context.request_redraw_at(Instant::now());
            }
        }
    }

    fn paint_icon(icons: &mut super::app_icon::IconBatch<'_>, app: &AppInfo, bounds: Rect, context: &mut PaintContext<'_>) {
        if let Some(path) = app.icon.as_ref()
            && let Some(image) = icons.load_at_size(path, 72)
        {
            super::app_icon::paint(image, bounds, context);
            return;
        }
        super::app_icon::paint_fallback_icon(bounds, context);
    }
}

impl<C> View for AppLibraryLayer<C>
where
    C: View,
{
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.content.measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.content.paint(bounds, context);
        if !self.open.get() {
            self.interaction.was_open.set(false);
            self.advance_pending_activation(context);
            return;
        }
        // A modal shell panel must own its backdrop on native compositors too.
        context.display_list.add_input_region(bounds);
        self.ensure_open_session();
        let apps = self.apps.get();
        let mut panel = Self::panel_rect(bounds);
        let now = Instant::now();
        let duration = context.theme.motion.standard.duration.min(OPEN_DURATION);
        let offset = self.interaction.opening_since.get().map_or(0.0, |start| {
            opening_offset(now.saturating_duration_since(start), duration)
        });
        self.interaction.painted_offset.set(offset);
        if offset > 0.0 {
            let bottom = panel.origin.y + panel.size.height;
            let clip = Rect::new(bounds.origin.x, bounds.origin.y, bounds.size.width,
                (bottom + UiSpacing::DEFAULT.small - bounds.origin.y).max(0.0));
            context.display_list.push(viewkit::draw_command::DrawCommand::PushClip { rect: clip });
            context.request_redraw_in_at(panel.expanded(ui_size::REDRAW_MARGIN), now + Duration::from_millis(8));
            panel.origin.y += offset;
        } else {
            self.interaction.opening_since.set(None);
        }
        Surface::floating().paint(panel, context);
        let search = Self::search_rect(panel, &MeasureContext {
            theme: context.theme,
            typography: context.typography,
            text_measurer: context.text_measurer,
        });
        let mut scope = AccessibilityNode::new(AccessibilityRole::Dialog, bounds);
        scope.label = Some(self.language.text("Applications", "アプリケーション").into());
        scope.focus_scope = true;
        context.record_accessibility(scope);
        self.search_field().paint(search, context);
        let mut keyboard = self.interaction.keyboard.borrow_mut();
        keyboard.targets.clear();
        let mut icons = self.icon_cache.batch();

        for pinned in [false, true] {
            let ids = self.indices(pinned);
            let pane = self.pane(panel, pinned, ids.len());
            let area = pane.rect;
            let label = if pinned { self.language.text("Pinned", "ピン留め") }
                else { self.language.text("Applications", "アプリケーション") };
            Text::styled(label, TextRole::TitleSmall).single_line(true).center_visible_ink(true)
                .paint(Rect::new(area.origin.x + ui_size::LABEL_INSET, area.origin.y - SECTION_HEIGHT,
                    (area.size.width - UiSpacing::DEFAULT.medium).max(0.0), SECTION_HEIGHT), context);
            context.display_list.push(viewkit::draw_command::DrawCommand::PushClip { rect: area });
            if ids.is_empty() {
                let empty = if !pinned {
                    self.language.text("No applications found", "アプリケーションが見つかりません")
                } else if self.interaction.search.value().trim().is_empty() {
                    self.language.text("Right-click an app to pin it", "アプリを右クリックして固定")
                } else {
                    self.language.text("No matching pinned apps", "ピン留めしたアプリに一致するものはありません")
                };
                Text::styled(empty, TextRole::Caption).color(context.theme.shell.tertiary_text)
                    .paint(Rect::new(area.origin.x + ui_size::LABEL_INSET, area.origin.y + UiSpacing::DEFAULT.small,
                        (area.size.width - UiSpacing::DEFAULT.medium).max(0.0), UiSpacing::DEFAULT.huge), context);
            }
            for (index, item) in pane.items(&ids) {
                let app = &apps[index];
                let entry = Entry { index, pinned };
                let selected = self.interaction.selected.get() == Some(entry);
                let focus_ring = keyboard.record(
                    item, entry, &app.name,
                    &app.bundle_id, true, selected, context,
                );
                if selected || focus_ring {
                    let selected_hovered =
                        self.interaction.hovered.get() == Some(entry) || self.interaction.pressed.get() == Some(entry);
                    Rectangle::new()
                        .color(RectangleColor::Custom(context.theme.shell.item_enabled))
                        .radius(CornerRadius::Custom(if pinned { ui_size::PINNED_RADIUS } else { UiSpacing::DEFAULT.small }))
                        .border(if focus_ring {
                            let tokens = context.theme.button;
                            BorderStyle::custom(tokens.focus_ring, tokens.focus_ring_width)
                        } else if selected_hovered {
                            BorderStyle::custom(context.theme.shell.field_border, 1.0)
                        } else {
                            BorderStyle::None
                        })
                        .paint(item, context);
                } else if self.interaction.hovered.get() == Some(entry) || self.interaction.pressed.get() == Some(entry)
                {
                    Rectangle::new()
                        .color(RectangleColor::Custom(context.theme.shell.item_hover))
                        .radius(CornerRadius::Custom(if pinned { ui_size::PINNED_RADIUS } else { UiSpacing::DEFAULT.small }))
                        .paint(item, context);
                }
                let size = if pinned { PINNED_ICON_SIZE } else { APP_ROW_ICON_SIZE };
                let x = item.origin.x;
                let y = item.origin.y;
                let w = item.size.width;
                let h = item.size.height;
                let (icon, label) = if pinned {
                    (Rect::new(x + (w - size) * 0.5, y + ui_size::ICON_TOP, size, size),
                     Rect::new(x + UiSpacing::DEFAULT.extra_small, y + ui_size::LABEL_TOP, (w - UiSpacing::DEFAULT.small).max(0.0), ui_size::LABEL_HEIGHT))
                } else {
                    (Rect::new(x + ui_size::LABEL_INSET, y + (h - size) * 0.5, size, size),
                     Rect::new(x + ui_size::LABEL_LEFT, y, (w - ui_size::LABEL_RESERVED).max(0.0), h))
                };
                Self::paint_icon(&mut icons, app, icon, context);
                let text = Text::styled(app.name.clone(), if pinned { TextRole::Caption } else { TextRole::Body })
                    .single_line(true).center_visible_ink(true).accessibility_hidden(true);
                let text = if pinned { text.alignment(TextAlignment::Center) } else { text };
                text.paint(label, context);
            }
            let total = ids.len().div_ceil(pane.columns);
            if total > pane.rows() {
                let unit = area.size.height / total as f32;
                Rectangle::new().color(RectangleColor::Custom(context.theme.shell.field_border))
                    .radius(CornerRadius::Full)
                    .paint(Rect::new(area.origin.x + area.size.width - ui_size::SCROLLBAR,
                        area.origin.y + unit * pane.first as f32, ui_size::SCROLLBAR, unit * pane.rows() as f32), context);
            }
            context.display_list.push(viewkit::draw_command::DrawCommand::PopClip);
        }
        icons.submit();
        if offset > 0.0 {
            context.display_list.push(viewkit::draw_command::DrawCommand::PopClip);
        }
        if let Some(menu_bounds) = self.menu_bounds(bounds) {
            self.active_menu().paint(menu_bounds, context);
        }
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        if !self.open.get() {
            self.interaction.was_open.set(false);
            let result = self.content.handle_event(bounds, event, context);
            if self.open.get() {
                context.set_keyboard_capture(true);
            }
            return result;
        }
        if matches!(
            event,
            ViewEvent::KeyboardCaptureDenied | ViewEvent::FocusChanged { focused: false }
        ) {
            self.close(context);
            return EventResult::Consumed;
        }
        self.ensure_open_session();
        if let Some(menu_bounds) = self.menu_bounds(bounds) {
            if matches!(event, ViewEvent::Touch { .. }) {
                return EventResult::Ignored;
            }
            match event {
                ViewEvent::PointerMoved { position }
                | ViewEvent::PointerPressed {
                    position,
                    button: PointerButton::Primary,
                }
                | ViewEvent::PointerReleased {
                    position,
                    button: PointerButton::Primary,
                } if menu_bounds
                    .contains_rounded(Theme::current().menu.compact_radius, *position) =>
                {
                    let result = self.active_menu().handle_event(menu_bounds, event, context);
                    self.apply_menu_action(context, bounds);
                    return result.merge(EventResult::Consumed);
                }
                ViewEvent::KeyPressed {
                    key: Key::Escape, ..
                } => {
                    self.close_menu();
                    context.request_redraw_in(bounds);
                    return EventResult::Consumed;
                }
                ViewEvent::PointerPressed { .. } => {
                    self.close_menu();
                    context.request_redraw_in(bounds);
                    return EventResult::Consumed;
                }
                _ => return EventResult::Consumed,
            }
        }
        let mut panel = Self::panel_rect(bounds);
        let offset = self.interaction.painted_offset.get();
        panel.origin.y += offset;
        let search_bounds = Self::search_rect(panel, &context.measure_context());
        match event {
            ViewEvent::KeyboardFocusRequested { bounds: target } => {
                self.search_field().handle_event(search_bounds, event, context);
                let mut keyboard = self.interaction.keyboard.borrow_mut();
                keyboard.focused = target.and_then(|bounds| keyboard.targets.iter()
                    .find_map(|&(rect, target)| (rect == bounds).then_some(target)));
                if let Some(index) = keyboard.focused {
                    self.interaction.selected.set(Some(index));
                }
                context.request_redraw_in(panel);
                return EventResult::Consumed;
            }
            ViewEvent::FocusVisibilityChanged { visible } => {
                self.interaction.keyboard.borrow_mut().show_ring = *visible;
                self.search_field().handle_event(search_bounds, event, context);
                context.request_redraw_in(panel);
                return EventResult::Consumed;
            }
            _ => {}
        }
        if matches!(event, ViewEvent::KeyPressed { key: Key::Tab, .. }) {
            return EventResult::Ignored;
        }
        let keyboard_target = self.interaction.keyboard.borrow().focused;
        if let ViewEvent::KeyPressed { key: Key::Enter | Key::Space, .. } = event {
            if let Some(entry) = keyboard_target {
                if let Some(app) = self.apps.with(|apps| apps.get(entry.index).cloned()) {
                    self.activate(&app, context);
                }
                return EventResult::Consumed;
            }
        }
        if matches!(event, ViewEvent::TextInput { text } if !text.contains(['\r', '\n']))
            && !self.interaction.search.is_focused()
        {
            self.interaction.keyboard.borrow_mut().focused = None;
            self.interaction.search.set_focused(true);
            context.request_keyboard_focus(search_bounds);
        }
        if let ViewEvent::Touch { id, phase, position } = *event {
            if let Some(owner) = self.interaction.search_touch.get() {
                if owner != id {
                    return EventResult::Consumed;
                }
                if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                    self.interaction.search_touch.set(None);
                }
                return EventResult::Ignored;
            }
            if phase == TouchPhase::Started && search_bounds.contains(position)
                && self.interaction.touch.borrow().is_none()
            {
                // The dispatcher supplies a pointer to the text field for
                // the entire primary contact, including a drag outside it.
                self.interaction.search_touch.set(Some(id));
                return EventResult::Ignored;
            }
        }
        let previous_query = self.interaction.search.value();
        let editing = match event {
            ViewEvent::PointerPressed { position, .. } => search_bounds.contains(*position),
            ViewEvent::PointerMoved { .. }
            | ViewEvent::PointerReleased { .. }
            | ViewEvent::PointerLeft
            | ViewEvent::Backspace
            | ViewEvent::Delete
            | ViewEvent::Home
            | ViewEvent::End
            | ViewEvent::SelectLeft
            | ViewEvent::SelectRight
            | ViewEvent::SelectHome
            | ViewEvent::SelectEnd
            | ViewEvent::SelectAll => true,
            ViewEvent::TextInput { text } => !text.contains(['\r', '\n']),
            ViewEvent::KeyPressed { key, .. } => !matches!(key, Key::Escape | Key::Enter | Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown),
            _ => false,
        };
        if editing
            && self.search_field().handle_event(search_bounds, event, context).is_consumed()
        {
            if self.interaction.search.value() != previous_query {
                self.reset_selection();
                context.request_redraw_in(bounds);
            }
            return EventResult::Consumed;
        }

        match event {
            ViewEvent::KeyPressed {
                key: Key::Escape, ..
            } => {
                self.close(context);
            }
            ViewEvent::ArrowLeft => {
                self.navigate(panel, -1, 0);
                context.request_redraw_in(panel);
            }
            ViewEvent::ArrowRight => {
                self.navigate(panel, 1, 0);
                context.request_redraw_in(panel);
            }
            ViewEvent::KeyPressed { key: key @ (Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown), .. } => {
                let pinned = self.interaction.selected.get().is_some_and(|e| e.pinned);
                let rows = self.pane(panel, pinned, self.indices(pinned).len()).rows() as isize;
                let step = match key {
                    Key::PageUp => -rows,
                    Key::PageDown => rows,
                    Key::ArrowUp => -1,
                    _ => 1,
                };
                self.navigate(panel, 0, step);
                context.request_redraw_in(panel);
            }
            ViewEvent::KeyPressed {
                key: Key::Enter, ..
            } => {
                let app = self.interaction
                    .selected
                    .get()
                    .and_then(|index| self.apps.get().get(index.index).cloned());
                if let Some(app) = app {
                    self.activate(&app, context);
                }
            }
            ViewEvent::TextInput { text } if text.contains(['\r', '\n']) && keyboard_target.is_none() => {
                let app = self.interaction
                    .selected
                    .get()
                    .and_then(|index| self.apps.get().get(index.index).cloned());
                if let Some(app) = app {
                    self.activate(&app, context);
                }
            }
            ViewEvent::PointerMoved { position } => {
                self.interaction.hovered.set(self.hit_index(panel, *position));
                context.set_cursor(if self.interaction.hovered.get().is_some() {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                });
                context.request_redraw_in(panel);
            }
            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            } => {
                self.interaction.touch.borrow_mut().take();
                let target = self.primary_target(panel, *position);
                self.select_primary_target(bounds, panel, target, context);
            }
            ViewEvent::Touch { .. } => {
                self.handle_touch(bounds, panel, event, context);
            }
            ViewEvent::PointerReleased {
                position: _,
                button: PointerButton::Primary,
            } => {
                self.interaction.pressed.set(None);
                context.request_redraw_in(bounds);
            }
            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Secondary,
            } => {
                if let Some(index) = self.hit_index(panel, *position) {
                    self.interaction.selected.set(Some(index));
                    self.interaction.menu_index.set(Some(index.index));
                    self.interaction.menu_position.set(Some(*position));
                    self.interaction.menu_action.set(None);
                    context.request_redraw_in(bounds);
                }
            }
            ViewEvent::Scroll {
                position, delta_y, ..
            } if panel.contains_rounded(ui_size::PANEL_RADIUS, *position) && *delta_y != 0.0 => {
                for pinned in [false, true] {
                    let pane = self.pane(panel, pinned, self.indices(pinned).len());
                    if pane.rect.contains(*position) {
                        self.interaction.scroll[pinned as usize].set(
                            pane.first.saturating_add_signed(if *delta_y > 0.0 { -1 } else { 1 }));
                        self.interaction.hovered.set(None);
                        context.request_redraw_in(panel);
                        break;
                    }
                }
            }
            _ => {}
        }
        EventResult::Consumed
    }
}

pub(super) fn matching_app_indices(apps: &[AppInfo], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    apps.iter()
        .enumerate()
        .filter_map(|(index, app)| {
            let matches = query.is_empty()
                || app.name.to_lowercase().contains(&query)
                || app.bundle_id.to_lowercase().contains(&query)
                || app.developer.to_lowercase().contains(&query);
            matches.then_some(index)
        })
        .collect()
}

fn adjacent_selection(filtered: &[usize], selected: Option<usize>, offset: isize) -> Option<usize> {
    let Some(current) =
        selected.and_then(|selected| filtered.iter().position(|index| *index == selected))
    else {
        return filtered.first().copied();
    };
    let target = current
        .saturating_add_signed(offset)
        .min(filtered.len().saturating_sub(1));
    filtered.get(target).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct InputPlatform;
    impl DesktopPlatform for InputPlatform {
        fn system_bar_state(
            &self,
        ) -> Result<crate::platform::SystemBarState, crate::platform::PlatformError> {
            Ok(crate::platform::SystemBarState::default())
        }
        fn refresh(&mut self) -> Result<bool, crate::platform::PlatformError> {
            Ok(false)
        }
        fn perform_system_action(
            &self,
            _: crate::platform::SystemAction,
        ) -> Result<(), crate::platform::PlatformError> {
            panic!("input tests cannot perform system actions")
        }
    }
    #[test]
    fn failed_activation_shows_one_dialog_without_restoring_or_relaunching_the_target() {
        use crate::platform::{PlatformError, ProcessId, SystemAction, SystemBarState};

        struct Running;
        impl DesktopPlatform for Running {
            fn system_bar_state(&self) -> Result<SystemBarState, PlatformError> {
                Ok(SystemBarState::default())
            }
            fn refresh(&mut self) -> Result<bool, PlatformError> { Ok(false) }
            fn perform_system_action(&self, _: SystemAction) -> Result<(), PlatformError> {
                panic!("unexpected system action")
            }
            fn process_id_for_bundle(&self, _: &str) -> Option<ProcessId> { Some(ProcessId(7)) }
            fn activate_application(&self, _: ProcessId) -> Result<(), PlatformError> {
                Err(PlatformError::TransportFailure)
            }
            fn launch_app(&mut self, _: &AppInfo) -> Result<AppLaunch, PlatformError> {
                panic!("must not start a second instance")
            }
        }

        let mut layer = input_layer(false, Language::English);
        layer.platform = Rc::new(RefCell::new(Running));
        layer.windows.update(|desktop| {
            let (id, _) = desktop.open_about(ProcessId(7), "Editor".into(), 640, 480, true);
            desktop.minimize(id);
        });
        for _ in 0..2 {
            layer.perform_activation(&app("Editor", "example.editor", "Example"));
        }
        assert_eq!(layer.launch_failure_states.borrow().len(), 1);
        layer.windows.with(|desktop| {
            assert_eq!(desktop.windows.len(), 2);
            assert!(desktop.windows.iter().any(|w| w.process_id == Some(ProcessId(7)) && w.minimized));
        });
    }

    #[test]
    fn activation_error_preserves_pending_force_quit_decision() {
        use crate::platform::{CloseWindowRequest, PlatformError, ProcessId, RemoteWindowId};
        let mut desktop = DesktopWindows::default();
        let states = RefCell::new(HashMap::new());
        let request = CloseWindowRequest { process_id: ProcessId(9), window: RemoteWindowId(12) };
        let sender = app("Editor", "example.editor", "Example");
        super::super::launch_failure::waiting(&sender, request, true, &mut desktop, &states);
        let title = desktop.windows[0].title.clone();
        let other = app("Viewer", "example.viewer", "Example");
        super::super::launch_failure::activation(&other, PlatformError::TransportFailure, &mut desktop, &states);
        assert_eq!(desktop.windows[0].title, title);
        assert!(states.borrow()[&desktop.windows[0].id].waits_for(request));
    }

    fn input_layer(open: bool, language: Language) -> AppLibraryLayer<Rectangle> {
        AppLibraryLayer::new(
            Rectangle::new(),
            language,
            Rc::new(RefCell::new(InputPlatform)),
            State::new(DesktopWindows::default()),
            State::new(Vec::new()),
            State::new(DockPreferences::default()),
            State::new(open),
            Rc::new(AppLibraryInteraction::default()),
            Rc::new(RefCell::new(PendingAppActivation::default())),
            Rc::new(Cell::new(None)),
            Rc::new(RefCell::new(HashMap::new())),
        )
    }
    #[test]
    fn app_library_paints_localized_search_and_application_commands() {
        use viewkit::{draw_command::{DisplayList, DrawCommand}, typography::TextMeasurer};

        for (language, body, menus) in [
            (Language::English, ["Applications", "Search applications", "No applications found"],
             ["Open", "Pin to Dock", "Unpin from Dock"]),
            (Language::Japanese, ["アプリケーション", "アプリケーションを検索", "アプリケーションが見つかりません"],
             ["開く", "Dockに固定", "Dockの固定を解除"]),
        ] {
            let layer = input_layer(true, language);
            for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
                let mut text = TextMeasurer::new();
                let mut list = DisplayList::new();
                let bounds = Rect::new(0., 0., 1280., 800.);
                let mut paint = PaintContext::new(&mut list, &theme, &theme.typography, &mut text);
                layer.paint(bounds, &mut paint);
                let menu = Rect::new(0., 0., MENU_WIDTH, MENU_HEIGHT);
                layer.menus[0].paint(menu, &mut paint);
                layer.menus[1].paint(menu, &mut paint);
                let labels: Vec<_> = list.commands().iter().filter_map(|draw| match draw {
                    DrawCommand::DrawText { command } => Some(command.text.as_str()),
                    _ => None,
                }).collect();
                for expected in body.into_iter().chain(menus) {
                    assert!(labels.contains(&expected), "missing {expected} in {labels:?}");
                }
            }
        }
    }

    #[test]
    fn unpinned_search_result_does_not_report_an_empty_catalog() {
        use viewkit::{draw_command::{DisplayList, DrawCommand}, typography::TextMeasurer};
        for (language, missing, pinned) in [
            (Language::English, "No applications found", "No matching pinned apps"),
            (Language::Japanese, "アプリケーションが見つかりません", "ピン留めしたアプリに一致するものはありません"),
        ] {
            let layer = input_layer(true, language);
            layer.apps.set(vec![app("Edit", "org.mochios.edit", "mochiOS")]);
            let bounds = Rect::new(0., 0., 1280., 800.);
            let mut text = TextMeasurer::new();
            let theme = Theme::LIGHT;
            layer.handle_event(bounds, &ViewEvent::TextInput { text: "edit".into() },
                &mut EventContext::new(&theme, &theme.typography, &mut text));
            let mut list = DisplayList::new();
            layer.paint(bounds, &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text));
            let labels: Vec<_> = list.commands().iter().filter_map(|draw| match draw {
                DrawCommand::DrawText { command } => Some(command.text.as_str()),
                _ => None,
            }).collect();
            assert!(labels.contains(&"Edit"));
            assert!(labels.contains(&pinned));
            assert!(!labels.contains(&missing));
        }
    }

    #[test]
    fn rebuilding_the_desktop_preserves_library_search_and_keyboard_identity() {
        use viewkit::{draw_command::DisplayList, typography::TextMeasurer};
        let first = input_layer(true, Language::English);
        first.apps.set(vec![
            app("Files", "org.mochios.files", "mochiOS"),
            app("Terminal", "org.mochios.terminal", "mochiOS"),
        ]);
        let bounds = Rect::new(0., 0., 1280., 800.);
        let theme = Theme::MATERIAL_LIGHT;
        let mut text = TextMeasurer::new();
        first.handle_event(bounds, &ViewEvent::TextInput { text: "files".into() },
            &mut EventContext::new(&theme, &theme.typography, &mut text));
        assert_eq!(first.filtered_indices(), vec![0]);

        let paint = |layer: &AppLibraryLayer<Rectangle>, text: &mut TextMeasurer| {
            let mut list = DisplayList::new();
            let mut nodes = Vec::new();
            layer.paint(bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, text)
                    .with_accessibility_nodes(&mut nodes));
            nodes
        };
        let original = paint(&first, &mut text);
        let mut second = input_layer(true, Language::English);
        second.apps = first.apps.clone();
        second.interaction = Rc::clone(&first.interaction);
        let rebuilt = paint(&second, &mut text);
        assert_eq!(second.filtered_indices(), vec![0], "desktop rebuild reset the query");
        let identity = |nodes: &[AccessibilityNode]| {
            nodes.iter().find(|node| node.label.as_deref() == Some("Search applications"))
                .and_then(|node| node.identity).unwrap()
        };
        assert_eq!(identity(&original), identity(&rebuilt));
    }

    #[test]
    fn library_focus_stays_in_the_dialog_and_announces_the_selected_application() {
        use viewkit::{
            accessibility::AccessibilityRole, draw_command::DisplayList,
            event::EventDispatcher, platform::PlatformEvent, typography::TextMeasurer,
        };

        for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            let layer = input_layer(true, Language::English);
            layer.apps.set(vec![
                app("Files", "org.mochios.files", "mochiOS"),
                app("Terminal", "org.mochios.terminal", "mochiOS"),
            ]);
            let bounds = Rect::new(0., 0., 1280., 800.);
            let mut text = TextMeasurer::new();
            let mut dispatcher = EventDispatcher::new();
            dispatcher.dispatch(&layer, bounds, &PlatformEvent::Focused(true),
                &mut EventContext::new(&theme, &theme.typography, &mut text));
            let mut list = DisplayList::new();
            let mut nodes = Vec::new();
            layer.paint(bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text)
                    .with_accessibility_nodes(&mut nodes));
            assert!(nodes.iter().any(|node| node.role == AccessibilityRole::Dialog
                && node.focus_scope && node.label.as_deref() == Some("Applications")),
                "the application library must provide a modal focus scope");
            dispatcher.set_accessibility_nodes(&nodes);
            let press = |key| PlatformEvent::KeyPressed { key, modifiers: KeyModifiers::default() };
            dispatcher.dispatch(&layer, bounds, &press(Key::Tab),
                &mut EventContext::new(&theme, &theme.typography, &mut text));
            dispatcher.dispatch(&layer, bounds, &press(Key::Tab),
                &mut EventContext::new(&theme, &theme.typography, &mut text));

            nodes.clear();
            list.clear();
            layer.paint(bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text)
                    .with_accessibility_nodes(&mut nodes));
            assert!(nodes.iter().any(|node| node.role == AccessibilityRole::Button
                && node.focused && node.label.as_deref() == Some("Terminal")));
            assert!(!nodes.iter().any(|node| node.role == AccessibilityRole::TextField
                && node.focused));
            dispatcher.dispatch(&layer, bounds, &press(Key::Space),
                &mut EventContext::new(&theme, &theme.typography, &mut text));
            assert!(!layer.open.get());
            assert_eq!(layer.pending_activation.borrow().app.as_ref().unwrap().bundle_id,
                "org.mochios.terminal");
        }
    }

    #[test]
    fn app_library_search_follows_the_design_provider_and_accepts_keyboard_input() {
        use viewkit::{
            accessibility::AccessibilityRole, draw_command::DisplayList,
            typography::TextMeasurer,
        };

        for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            let layer = input_layer(true, Language::English);
            layer.apps.set(vec![
                app("Files", "org.mochios.files", "mochiOS"),
                app("Terminal", "org.mochios.terminal", "mochiOS"),
            ]);
            let bounds = Rect::new(0., 0., 1280., 800.);
            let mut text = TextMeasurer::new();
            let mut list = DisplayList::new();
            let mut nodes = Vec::new();
            layer.paint(
                bounds,
                &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text)
                    .with_accessibility_nodes(&mut nodes),
            );
            let search = nodes.iter()
                .find(|node| node.role == AccessibilityRole::TextField
                    && node.label.as_deref() == Some("Search applications"))
                .expect("the library search must be an accessible text field");
            assert_eq!(search.bounds.size.height, 56.0);
            assert!(search.focusable);

            let mut context = EventContext::new(&theme, &theme.typography, &mut text);
            layer.handle_event(bounds, &ViewEvent::TextInput { text: "terminal".into() }, &mut context);
            assert_eq!(layer.filtered_indices(), vec![1]);
            layer.handle_event(bounds, &ViewEvent::SelectAll, &mut context);
            layer.handle_event(bounds, &ViewEvent::TextInput { text: "files".into() }, &mut context);
            assert_eq!(layer.filtered_indices(), vec![0]);
        }
    }

    #[test]
    fn modal_library_claims_the_backdrop_only_while_open() {
        use viewkit::{draw_command::DisplayList, typography::TextMeasurer};
        let layer = input_layer(true, Language::English);
        let bounds = Rect::new(0., 0., 1280., 800.);
        let theme = Theme::LIGHT;
        let mut text = TextMeasurer::new();
        let mut list = DisplayList::new();
        layer.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
        );
        assert!(list.input_regions().contains(&bounds));
        layer.open.set(false);
        list.clear();
        layer.paint(
            bounds,
            &mut PaintContext::new(&mut list, &theme, &theme.typography, &mut text),
        );
        assert!(!list.input_regions().contains(&bounds));
    }
    #[test]
    fn library_closes_on_escape_outside_click_and_capture_preemption() {
        use viewkit::typography::TextMeasurer;
        let theme = Theme::LIGHT;
        let mut text = TextMeasurer::new();
        let bounds = Rect::new(0., 0., 1280., 800.);
        for event in [
            ViewEvent::KeyPressed {
                key: Key::Escape,
                modifiers: KeyModifiers::default(),
            },
            ViewEvent::PointerPressed {
                position: Point::new(1., 400.),
                button: PointerButton::Primary,
            },
            ViewEvent::KeyboardCaptureDenied,
            ViewEvent::FocusChanged { focused: false },
        ] {
            let layer = input_layer(true, Language::English);
            let mut context = EventContext::new(&theme, &theme.typography, &mut text);
            layer.handle_event(bounds, &event, &mut context);
            assert!(!layer.open.get(), "panel remained open after {event:?}");
        }
    }

    #[test]
    fn touch_launches_the_pressed_application_only_on_matching_release() {
        use viewkit::{
            event::EventDispatcher,
            platform::{PlatformEvent, TouchPhase},
            typography::TextMeasurer,
        };

        let layer = input_layer(true, Language::English);
        layer.apps.set(vec![
            app("Files", "org.mochios.files", "mochiOS"),
            app("Terminal", "org.mochios.terminal", "mochiOS"),
        ]);
        let bounds = Rect::new(0., 0., 1280., 800.);
        let panel = AppLibraryLayer::<Rectangle>::panel_rect(bounds);
        let pane = layer.pane(panel, false, 2);
        let mut items = pane.items(&[0, 1]);
        let files = items.next().unwrap().1;
        let terminal = items.next().unwrap().1;
        let theme = Theme::MATERIAL_LIGHT;
        let mut text = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut text);
        let mut dispatcher = EventDispatcher::new();
        let mut send = |id, phase, item: Rect| {
            dispatcher.dispatch(
                &layer,
                bounds,
                &PlatformEvent::Touch {
                    id,
                    phase,
                    x: (item.origin.x + item.size.width / 2.) as _,
                    y: (item.origin.y + item.size.height / 2.) as _,
                },
                &mut context,
            );
        };

        send(1, TouchPhase::Started, files);
        assert_eq!(layer.interaction.pressed.get(), Some(Entry { index: 0, pinned: false }));
        send(2, TouchPhase::Started, terminal);
        send(2, TouchPhase::Ended, terminal);
        assert!(layer.pending_activation.borrow().app.is_none());
        send(1, TouchPhase::Moved, terminal);
        send(1, TouchPhase::Ended, files);
        assert!(layer.open.get());
        assert!(layer.pending_activation.borrow().app.is_none());

        send(3, TouchPhase::Started, files);
        send(3, TouchPhase::Cancelled, files);
        assert!(layer.interaction.pressed.get().is_none());
        assert!(layer.pending_activation.borrow().app.is_none());

        send(4, TouchPhase::Started, files);
        assert!(layer.pending_activation.borrow().app.is_none());
        send(4, TouchPhase::Ended, files);
        assert!(!layer.open.get());
        let pending = layer.pending_activation.borrow();
        assert_eq!(pending.app.as_ref().unwrap().bundle_id, "org.mochios.files");
    }

    fn app(name: &str, bundle_id: &str, developer: &str) -> AppInfo {
        AppInfo {
            root: PathBuf::new(),
            name: name.to_owned(),
            bundle_id: bundle_id.to_owned(),
            version: String::from("1.0.0"),
            developer: developer.to_owned(),
            entry: String::from("entry.elf"),
            description: String::new(),
            icon: None,
            resources: Vec::new(),
        }
    }

    #[test]
    fn search_matches_name_bundle_and_developer_case_insensitively() {
        let apps = vec![
            app("Files", "org.mochios.files", "mochiOS"),
            app("Terminal", "org.mochios.terminal", "System Team"),
        ];
        assert_eq!(matching_app_indices(&apps, "FILE"), vec![0]);
        assert_eq!(matching_app_indices(&apps, "terminal"), vec![1]);
        assert_eq!(matching_app_indices(&apps, "system team"), vec![1]);
        assert_eq!(matching_app_indices(&apps, "missing"), Vec::<usize>::new());
    }

    #[test]
    fn embedded_fallback_application_icon_is_valid_svg() {
        assert!(super::super::app_icon::fallback_app_icon().is_some());
    }

    #[test]
    fn development_test_app_is_listed_and_searchable() {
        let apps = vec![
            app("ViewKit Test", "org.mochios.viewkit-test", "mochiOS"),
            app("Files", "org.mochios.files", "mochiOS"),
        ];
        assert_eq!(matching_app_indices(&apps, ""), vec![0, 1]);
        assert_eq!(matching_app_indices(&apps, "viewkit"), vec![0]);
    }

    #[test]
    fn launcher_slides_up_and_respects_reduced_motion() {
        assert_eq!(opening_offset(Duration::ZERO, OPEN_DURATION), OPEN_SLIDE);
        assert_eq!(opening_offset(OPEN_DURATION / 2, OPEN_DURATION), OPEN_SLIDE / 8.0);
        assert_eq!(opening_offset(OPEN_DURATION, OPEN_DURATION), 0.0);
        assert_eq!(opening_offset(Duration::ZERO, Duration::ZERO), 0.0);
    }

    #[test]
    fn panel_is_anchored_above_dock() {
        let panel = AppLibraryLayer::<Rectangle>::panel_rect(Rect::new(0., 0., 1280., 800.));
        assert_eq!(panel.origin.x, super::super::desktop_metrics::DOCK_SIDE_MARGIN);
        assert_eq!(panel.size.width, PANEL_WIDTH);
        assert_eq!(panel.origin.y + panel.size.height, 728.0);
    }

    #[test]
    fn launcher_panes_scroll_independently_and_hit_the_painted_entry() {
        let layer = input_layer(true, Language::English);
        layer.apps.set(vec![app("Terminal", "org.mochios.terminal", "mochiOS"),
            app("Files", "org.mochios.files", "mochiOS")]);
        assert_eq!(layer.filtered_indices(), vec![1, 0]);
        let panel = AppLibraryLayer::<Rectangle>::panel_rect(Rect::new(0., 0., 1280., 800.));
        for pinned in [false, true] {
            let pane = layer.pane(panel, pinned, 2);
            let point = Point::new(pane.rect.origin.x + 10., pane.rect.origin.y + 10.);
            assert_eq!(layer.hit_index(panel, point), Some(Entry { index: 1, pinned }));
        }
        layer.interaction.scroll[0].set(100);
        assert_eq!(layer.pane(panel, false, 15).first, 5);
        assert_eq!(layer.pane(panel, true, 15).first, 0);
    }

    #[test]
    fn selection_navigation_uses_filtered_app_indices() {
        let filtered = vec![2, 5, 9];
        assert_eq!(adjacent_selection(&filtered, None, 1), Some(2));
        assert_eq!(adjacent_selection(&filtered, Some(5), 1), Some(9));
        assert_eq!(adjacent_selection(&filtered, Some(5), -1), Some(2));
        assert_eq!(adjacent_selection(&filtered, Some(9), 1), Some(9));
        assert_eq!(adjacent_selection(&[], None, 1), None);
    }

    #[test]
    fn pending_activation_waits_for_a_closed_frame_before_launching() {
        let expected = app("Terminal", "org.mochios.terminal", "mochiOS");
        let mut pending = PendingAppActivation::default();
        assert!(matches!(pending.advance(), PendingActivationStep::Idle));
        pending.queue(expected.clone());
        assert!(matches!(
            pending.advance(),
            PendingActivationStep::PresentClosedFrame
        ));
        let PendingActivationStep::Launch(actual) = pending.advance() else {
            panic!("activation did not advance after the closed frame");
        };
        assert_eq!(actual, expected);
        assert!(matches!(pending.advance(), PendingActivationStep::Idle));
    }
}

/// Shared launch/activation path for both shell presentations.
pub(super) fn perform_activation(
    app: &AppInfo,
    platform: &Rc<RefCell<dyn DesktopPlatform>>,
    windows: &State<DesktopWindows>,
    fast_poll_until: &Rc<Cell<Option<Instant>>>,
    launch_failure_states: &Rc<
        RefCell<HashMap<crate::window::WindowId, super::launch_failure::LaunchFailureWindowState>>,
    >,
) -> Option<ProcessActivation> {
    let running = platform.borrow().process_id_for_bundle(&app.bundle_id);
    let process_id = if let Some(pid) = running {
        let result = platform.borrow().activate_application(pid);
        if let Err(error) = result {
            windows.update(|desktop| {
                super::launch_failure::activation(app, error, desktop, launch_failure_states);
            });
            return None;
        }
        pid
    } else {
        let result = platform.borrow_mut().launch_app(app);
        match result {
            Ok(launch) => {
                fast_poll_until.set(Some(Instant::now() + Duration::from_secs(5)));
                match launch {
                    AppLaunch::Ready(pid) => pid,
                    AppLaunch::Starting => return Some(ProcessActivation::NoWindow),
                }
            }
            Err(error) => {
                windows.update(|desktop| {
                    super::launch_failure::open(app, error, desktop, launch_failure_states);
                });
                return None;
            }
        }
    };
    let mut activation = ProcessActivation::NoWindow;
    windows.update(|desktop| activation = desktop.activate_process(process_id));
    Some(activation)
}

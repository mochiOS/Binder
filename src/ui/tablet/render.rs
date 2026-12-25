//! Logical-coordinate layout shared by painting and gesture hit testing.
use viewkit::theme::component_metrics::opacity;
use viewkit::theme::component_metrics::tablet as ui_size;
use viewkit::theme::SpacingTokens as UiSpacing;
use super::*;
use viewkit::draw_command::{DrawCommand, PaintTransform};

pub(super) struct Geometry {
    library_bottom: f32,
    pub bounds: Rect,
    pub canvas: Rect,
    pub application: Rect,
    pub dock: Rect,
    pub edge: Rect,
    pub finish_edit: Rect,
    pub keyboard: Option<keyboard::KeyboardGeometry>,
    pub search: Rect,
    pub gap: f32,
    pub pitch: f32,
    pub row_pitch: f32,
    pub icon: f32,
    pub dock_pitch: f32,
}

fn paint_icon_press_layer(bounds: Rect, context: &mut PaintContext<'_>) {
    Rectangle::new()
        .color(RectangleColor::Custom(context.theme.button.ghost.pressed.background))
        .radius(crate::ui::app_icon::radius(bounds))
        .paint(bounds, context);
}

struct NotificationSheetLayout {
    time: Rect,
    date: Rect,
    list: Rect,
    controls: Rect,
}

impl NotificationSheetLayout {
    fn new(geometry: &Geometry, theme: &Theme) -> Self {
        let bounds = geometry.bounds;
        let margin = theme.spacing.extra_large;
        let top = (bounds.size.height * 0.08)
            .max(theme.layout.status_bar_height + margin)
            .min(theme.layout.settings_row_height * 2.0);
        let time = Rect::new(
            bounds.origin.x,
            bounds.origin.y + top,
            bounds.size.width,
            theme.typography.display_large.line_height,
        );
        let date = Rect::new(
            bounds.origin.x,
            time.origin.y + time.size.height + theme.spacing.extra_small,
            bounds.size.width,
            theme.typography.label.line_height,
        );
        let list_top = date.origin.y + date.size.height + theme.layout.section_gap * 2.0;
        let width = (bounds.size.width - margin * 2.0)
            .max(0.0)
            .min(theme.layout.content_max_width);
        let list = Rect::new(
            bounds.origin.x + (bounds.size.width - width) * 0.5,
            list_top,
            width,
            (geometry.edge.origin.y - margin - list_top).max(0.0),
        );
        let side = theme.controls.touch_height;
        let controls = Rect::new(
            bounds.origin.x + bounds.size.width - margin - side,
            bounds.origin.y + theme.layout.status_bar_height + theme.spacing.small,
            side,
            side,
        );
        Self {
            time,
            date,
            list,
            controls,
        }
    }
}

impl Geometry {
    pub(super) fn dock_icon(&self, index: usize, scroll: f32) -> Rect {
        let size = (self.dock.size.width - self.gap).max(UiSpacing::DEFAULT.extra_large);
        Rect::new(
            self.dock.origin.x + self.gap * 0.5,
            self.dock.origin.y + self.gap * 0.5 + index as f32 * self.dock_pitch - scroll,
            size,
            size,
        )
    }

    pub fn for_environment(
        bounds: Rect,
        theme: &Theme,
        dock_count: usize,
        environment: WindowEnvironment,
    ) -> Self {
        let mut geometry = Self::new(environment.safe_bounds(bounds), theme, dock_count);
        let content = environment.content_bounds(bounds);
        geometry.library_bottom = content.origin.y + content.size.height;
        geometry.library_bottom = geometry.library_bottom.min(geometry.edge.origin.y);
        geometry
    }
    pub fn with_keyboard(mut self, keyboard: Option<keyboard::KeyboardGeometry>) -> Self {
        self.keyboard = keyboard;
        if let Some(keyboard) = keyboard.filter(|keyboard| keyboard.docked()) {
            self.application.size.height = (keyboard.keys.origin.y - self.application.origin.y)
                .clamp(1.0, self.application.size.height);
            self.library_bottom = self.library_bottom.min(keyboard.keys.origin.y);
        }
        self
    }
    pub fn new(bounds: Rect, theme: &Theme, dock_count: usize) -> Self {
        let gap = theme.spacing.large.max(UiSpacing::DEFAULT.medium);
        let status = theme.typography.label.line_height + gap;
        let footer = theme.layout.control_height.max(ui_size::TARGET);
        let available = (bounds.size.height - status - footer - gap * 2.0).max(ui_size::TARGET);
        // Adapt the icon footprint to both axes. Theme controls give the lower
        // touch target; cell proportions provide the visual size on tablets.
        let row_pitch = available / model::ROWS as f32;
        let desired_columns =
            ((bounds.size.width / (theme.layout.control_height * 3.0)).floor() as u32 / 2 * 2)
                .clamp(2, 6) as f32;
        let icon = (row_pitch.min(bounds.size.width / (desired_columns + 1.0)) * ui_size::ICON_RATIO).clamp(
            theme.layout.control_height,
            theme.layout.control_height * 3.0,
        );
        let dock_pitch = icon + theme.spacing.small;
        let dock_width = icon + gap;
        let dock_height =
            (dock_count.max(1) as f32 * dock_pitch + gap - theme.spacing.small).min(available);
        let dock = Rect::new(
            bounds.origin.x + bounds.size.width - dock_width - gap,
            bounds.origin.y + status + (available - dock_height) * 0.5 + gap,
            dock_width,
            dock_height,
        );
        let canvas = Rect::new(
            bounds.origin.x + gap,
            bounds.origin.y + status + gap,
            (bounds.size.width - dock_width - gap * 3.0).max(ui_size::TARGET),
            available,
        );
        let columns = desired_columns;
        let pitch = canvas.size.width / columns;
        let icon = icon.min(pitch * ui_size::ICON_WIDTH_LIMIT).min(row_pitch * ui_size::ICON_HEIGHT_LIMIT).max(UiSpacing::DEFAULT.extra_large);
        let edge = Rect::new(
            bounds.origin.x,
            bounds.origin.y + bounds.size.height - footer,
            bounds.size.width,
            footer,
        );
        let edit_height = theme.controls.touch_height.min((edge.origin.y - canvas.origin.y).max(0.0));
        let finish_edit = Rect::new(
            canvas.origin.x,
            edge.origin.y - edit_height,
            (edit_height * 2.0).min(canvas.size.width),
            edit_height,
        );
        let search_width = (bounds.size.width - gap * 4.0).clamp(ui_size::TARGET, ui_size::PANEL_WIDTH);
        let search = Rect::new(
            bounds.origin.x + (bounds.size.width - search_width) * 0.5,
            bounds.origin.y + status + gap + theme.typography.title_medium.line_height + gap,
            search_width,
            theme.controls.touch_height,
        );
        Self {
            library_bottom: edge.origin.y,
            bounds,
            canvas,
            application: Rect::new(
                bounds.origin.x,
                bounds.origin.y + status,
                bounds.size.width,
                (bounds.size.height - status).max(1.0),
            ),
            dock,
            edge,
            finish_edit,
            keyboard: None,
            search,
            gap,
            pitch,
            row_pitch,
            icon,
            dock_pitch,
        }
    }
    pub fn application_icon_scale(&self) -> f32 {
        (self.icon / self.application.size.width.max(1.0)).clamp(0.01, 1.0)
    }
    pub fn home_cell(&self, slot: Slot, scroll: f32) -> Rect {
        Rect::new(
            self.canvas.origin.x + slot.column as f32 * self.pitch - scroll,
            self.canvas.origin.y + slot.row as f32 * self.row_pitch,
            self.pitch,
            self.row_pitch,
        )
    }
    pub fn slot(&self, point: Point, scroll: f32) -> Slot {
        Slot {
            column: ((point.x - self.canvas.origin.x + scroll) / self.pitch)
                .floor()
                .clamp(0.0, 255.0) as u32,
            row: ((point.y - self.canvas.origin.y) / self.row_pitch)
                .floor()
                .clamp(0.0, (model::ROWS - 1) as f32) as u32,
        }
    }
    pub fn icon_rect(&self, cell: Rect) -> Rect {
        Rect::new(
            cell.origin.x + (cell.size.width - self.icon) * 0.5,
            cell.origin.y + (cell.size.height - self.icon - ui_size::CAPTION_RESERVED).max(0.0) * 0.5,
            self.icon,
            self.icon,
        )
    }
    pub fn card_pitch(&self) -> f32 {
        (self.bounds.size.width * ui_size::CARD_WIDTH_RATIO).max(ui_size::CARD_MIN_WIDTH) + self.gap
    }
    pub fn card(&self, index: usize, scroll: f32) -> Rect {
        let width = self.card_pitch() - self.gap;
        let height = (width * self.application.size.height / self.application.size.width.max(1.0)
            + UiSpacing::DEFAULT.huge)
            .min(self.bounds.size.height * ui_size::CARD_HEIGHT_LIMIT)
            .max(ui_size::PANEL_MIN_HEIGHT);
        Rect::new(
            self.bounds.origin.x
                + (self.bounds.size.width - width) * 0.5
                + index as f32 * self.card_pitch()
                - scroll,
            self.bounds.origin.y + (self.bounds.size.height - height) * 0.5,
            width,
            height,
        )
    }
    pub fn drawer_cell(&self, index: usize, scroll: f32) -> Rect {
        let width = (self.bounds.size.width - self.gap * 4.0).max(ui_size::TARGET);
        let columns = (width / (self.icon + self.gap * 4.0)).floor().max(2.0) as usize;
        let pitch = width / columns as f32;
        let row_height = self.icon + self.gap * 3.0 + ui_size::CAPTION_HEIGHT;
        Rect::new(
            self.bounds.origin.x
                + (self.bounds.size.width - width) * 0.5
                + (index % columns) as f32 * pitch,
            self.search.origin.y
                + self.search.size.height
                + self.gap
                + (index / columns) as f32 * row_height
                - scroll,
            pitch,
            row_height,
        )
    }
    pub fn folder(&self) -> Rect {
        let width = (self.bounds.size.width - self.gap * 4.0)
            .min(ui_size::PANEL_WIDTH)
            .max(ui_size::TARGET);
        let height = (self.bounds.size.height - self.gap * 8.0)
            .min(ui_size::PANEL_HEIGHT)
            .max(ui_size::PANEL_MIN_HEIGHT);
        Rect::new(
            self.bounds.origin.x + (self.bounds.size.width - width) * 0.5,
            self.bounds.origin.y + (self.bounds.size.height - height) * 0.5,
            width,
            height,
        )
    }
    pub fn library_body(&self) -> Rect {
        Rect::new(
            self.bounds.origin.x + self.gap,
            self.search.origin.y + self.search.size.height + self.gap,
            self.bounds.size.width - self.gap * 2.0,
            (self.library_bottom - self.search.origin.y - self.search.size.height - self.gap)
                .max(1.0),
        )
    }
    pub fn folder_body(&self) -> Rect {
        let panel = self.folder();
        Rect::new(
            panel.origin.x + self.gap,
            panel.origin.y + ui_size::HEADER_HEIGHT,
            panel.size.width - self.gap * 2.0,
            (panel.size.height - ui_size::HEADER_HEIGHT - self.gap).max(1.0),
        )
    }
    pub fn folder_cell(&self, index: usize, scroll: f32) -> Rect {
        let panel = self.folder();
        let columns = ((panel.size.width - self.gap * 2.0) / ui_size::COLUMN_WIDTH)
            .floor()
            .max(2.0) as usize;
        let pitch = (panel.size.width - self.gap * 2.0) / columns as f32;
        Rect::new(
            panel.origin.x + self.gap + (index % columns) as f32 * pitch,
            panel.origin.y + ui_size::HEADER_HEIGHT + (index / columns) as f32 * ui_size::CELL_HEIGHT - scroll,
            pitch,
            ui_size::CELL_HEIGHT,
        )
    }
}

pub(super) enum Hit {
    Application(String),
    Folder(u64),
    Library,
    Notifications,
    Controls,
    Search,
    Done,
    Close(ProcessId),
}

impl TabletShell {
    pub(super) fn app_transform(&self, geometry: &Geometry) -> PaintTransform {
        let state = self.state.borrow();
        let progress = state.app_motion.value.clamp(0.0, 1.0);
        let center = Point::new(
            geometry.application.origin.x + geometry.application.size.width * 0.5,
            geometry.application.origin.y + geometry.application.size.height * 0.5,
        );
        PaintTransform {
            anchor: center,
            scale: geometry.application_icon_scale()
                + (1.0 - geometry.application_icon_scale()) * progress,
            offset: Point::new(state.app_x.value - center.x, state.app_y.value - center.y),
            opacity: (progress * 2.0).min(1.0),
        }
    }

    pub(super) fn launch_anchor(&self, bundle: &str, point: Point, geometry: &Geometry) -> Point {
        let state = self.state.borrow();
        let icon = match state.surface {
            Surface::Home if geometry.dock.contains(point) => {
                let index = ((point.y - geometry.dock.origin.y - geometry.gap * 0.5
                    + state.dock_scroll)
                    / geometry.dock_pitch)
                    .floor();
                let size = geometry.dock.size.width - geometry.gap;
                Rect::new(
                    geometry.dock.origin.x + geometry.gap * 0.5,
                    geometry.dock.origin.y + geometry.gap * 0.5 + index * geometry.dock_pitch
                        - state.dock_scroll,
                    size,
                    size,
                )
            }
            Surface::Home => geometry.icon_rect(
                geometry.home_cell(geometry.slot(point, state.scroll.value), state.scroll.value),
            ),
            Surface::Library => {
                let apps = self.resources.apps.get();
                let filtered =
                    super::super::app_library::matching_app_indices(&apps, &state.search.value());
                let Some(index) = filtered
                    .iter()
                    .position(|index| apps[*index].bundle_id == bundle)
                else {
                    return point;
                };
                let cell = geometry.drawer_cell(index, state.app_scroll);
                Rect::new(
                    cell.origin.x + (cell.size.width - geometry.icon) * 0.5,
                    cell.origin.y + UiSpacing::DEFAULT.small,
                    geometry.icon,
                    geometry.icon,
                )
            }
            Surface::Folder(id) => {
                let scroll = state.folder_scroll;
                drop(state);
                let Some(index) = self
                    .folder_applications(id)
                    .iter()
                    .position(|id| id == bundle)
                else {
                    return point;
                };
                let cell = geometry.folder_cell(index, scroll);
                Rect::new(
                    cell.origin.x + (cell.size.width - geometry.icon) * 0.5,
                    cell.origin.y + UiSpacing::DEFAULT.small,
                    geometry.icon,
                    geometry.icon,
                )
            }
            _ => return point,
        };
        Point::new(
            icon.origin.x + icon.size.width * 0.5,
            icon.origin.y + icon.size.height * 0.5,
        )
    }

    pub(super) fn home_destination(&self, geometry: &Geometry) -> Point {
        let fallback = Point::new(
            geometry.edge.origin.x + geometry.edge.size.width * 0.5,
            geometry.edge.origin.y + geometry.edge.size.height * 0.5,
        );
        let Some(process) = self.foreground().and_then(|window| window.process_id) else {
            return fallback;
        };
        let bundle = {
            let platform = self.resources.platform.borrow();
            self.resources
                .apps
                .get()
                .iter()
                .find(|app| platform.process_id_for_bundle(&app.bundle_id) == Some(process))
                .map(|app| app.bundle_id.clone())
        };
        let Some(bundle) = bundle else {
            return fallback;
        };
        let state = self.state.borrow();
        if let Some(item) = state.layout.items.iter().find(|item| match &item.kind {
            ItemKind::Application(id) => id == &bundle,
            ItemKind::Folder { applications, .. } => applications.contains(&bundle),
            _ => false,
        }) {
            let icon = geometry.icon_rect(geometry.home_cell(item.slot, state.scroll.value));
            if icon.intersection(geometry.canvas) == Some(icon) {
                return Point::new(
                    icon.origin.x + icon.size.width * 0.5,
                    icon.origin.y + icon.size.height * 0.5,
                );
            }
        }
        if let Some(index) = self
            .dock_apps()
            .iter()
            .position(|app| app.bundle_id == bundle)
        {
            return Point::new(
                geometry.dock.origin.x + geometry.dock.size.width * 0.5,
                geometry.dock.origin.y + geometry.gap * 0.5 + index as f32 * geometry.dock_pitch
                    - state.dock_scroll
                    + geometry.icon * 0.5,
            );
        }
        fallback
    }
    fn paint_icon(&self, app: &AppInfo, bounds: Rect, context: &mut PaintContext<'_>) {
        let state = self.state.borrow();
        if let Some((pressed, feedback)) = &state.press
            && *pressed == bounds
        {
            match feedback.sample(bounds, bounds.size.width * viewkit::theme::desktop_metrics::app_icon::RADIUS_RATIO, Instant::now()) {
                ShapePressAppearance::StateLayer => {
                    self.icons.paint(app, bounds, context);
                    paint_icon_press_layer(bounds, context);
                }
                ShapePressAppearance::Scale { factor, .. } => {
                    context.with_presentation(
                        PaintTransform {
                            anchor: Point::new(
                                bounds.origin.x + bounds.size.width * 0.5,
                                bounds.origin.y + bounds.size.height * 0.5,
                            ),
                            scale: factor,
                            offset: Point::default(),
                            opacity: 1.0,
                        },
                        true,
                        |context| self.icons.paint(app, bounds, context),
                    );
                }
            }
        } else {
            self.icons.paint(app, bounds, context);
        }
    }
    pub(super) fn notification_bounds(&self, geometry: &Geometry) -> Rect {
        NotificationSheetLayout::new(geometry, &Theme::current()).list
    }

    pub(super) fn notification_settings_bounds(&self, geometry: &Geometry) -> Rect {
        NotificationSheetLayout::new(geometry, &Theme::current()).controls
    }

    pub(super) fn finish_edit_button(&self) -> Button {
        Button::with_interaction_and_label(
            self.state.borrow().finish_edit.clone(),
            self.language().text("Done", "完了"),
        )
        .style(ButtonStyle::Accent)
        .size(ButtonSize::Touch)
    }

    pub(super) fn notification_settings_button(&self) -> Button {
        Button::with_interaction_and_label(self.state.borrow().notification_settings.clone(), "")
            .style(ButtonStyle::Standard)
            .size(ButtonSize::Touch)
            .radius(CornerRadius::Full)
            .accessibility_label(self.language().text("Quick settings", "クイック設定"))
            .content(
                Icon::new(SymbolName::ChevronDown).size(Theme::current().layout.control_icon_size),
            )
    }

    pub(super) fn home_item_at(&self, point: Point, geometry: &Geometry) -> Option<u64> {
        if !geometry.canvas.contains(point) {
            return None;
        }
        let state = self.state.borrow();
        state
            .layout
            .items
            .iter()
            .find(|item| {
                geometry
                    .home_cell(item.slot, state.scroll.value)
                    .contains(point)
            })
            .map(|item| item.id)
    }

    fn folder_applications(&self, id: u64) -> Vec<String> {
        self.state
            .borrow()
            .layout
            .items
            .iter()
            .find_map(|item| match &item.kind {
                ItemKind::Folder { applications, .. } if item.id == id => {
                    Some(applications.clone())
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    pub(super) fn library_maximum(&self, geometry: &Geometry) -> f32 {
        let apps = self.resources.apps.get();
        let query = self.state.borrow().search.value();
        let count = super::super::app_library::matching_app_indices(&apps, &query).len();
        if count == 0 {
            return 0.0;
        }
        let last = geometry.drawer_cell(count - 1, 0.0);
        let body = geometry.library_body();
        (last.origin.y + last.size.height - body.origin.y - body.size.height).max(0.0)
    }

    pub(super) fn folder_maximum(&self, geometry: &Geometry) -> f32 {
        let Surface::Folder(id) = self.state.borrow().surface else {
            return 0.0;
        };
        let count = self.folder_applications(id).len();
        if count == 0 {
            return 0.0;
        }
        let last = geometry.folder_cell(count - 1, 0.0);
        let body = geometry.folder_body();
        (last.origin.y + last.size.height - body.origin.y - body.size.height).max(0.0)
    }

    pub(super) fn hit(&self, point: Point, geometry: &Geometry) -> Option<Hit> {
        let state = self.state.borrow();
        let surface = state.surface;
        if point.y < geometry.canvas.origin.y - geometry.gap {
            return Some(
                if point.x > geometry.bounds.origin.x + geometry.bounds.size.width * ui_size::CORNER_ZONE {
                    Hit::Controls
                } else {
                    Hit::Notifications
                },
            );
        }
        match surface {
            Surface::Home => {
                if state.editing && geometry.finish_edit.contains(point) {
                    return Some(Hit::Done);
                }
                if geometry.dock.contains(point) {
                    let index = ((point.y - geometry.dock.origin.y - geometry.gap * 0.5
                        + state.dock_scroll)
                        / geometry.dock_pitch)
                        .floor();
                    return if index >= 0.0 {
                        self.dock_apps()
                            .get(index as usize)
                            .map(|app| Hit::Application(app.bundle_id.clone()))
                    } else {
                        None
                    };
                }
                if geometry.canvas.contains(point) {
                    for item in &state.layout.items {
                        if geometry
                            .home_cell(item.slot, state.scroll.value)
                            .contains(point)
                        {
                            return match &item.kind {
                                ItemKind::Application(id) => Some(Hit::Application(id.clone())),
                                ItemKind::Folder { .. } => Some(Hit::Folder(item.id)),
                                _ => None,
                            };
                        }
                    }
                }
            }
            Surface::Library => {
                if geometry.search.contains(point) {
                    return Some(Hit::Search);
                }
                if !geometry.library_body().contains(point) {
                    return None;
                }
                let apps = self.resources.apps.get();
                let filtered =
                    super::super::app_library::matching_app_indices(&apps, &state.search.value());
                for (index, app) in filtered.iter().enumerate() {
                    if geometry
                        .drawer_cell(index, state.app_scroll)
                        .contains(point)
                    {
                        return Some(Hit::Application(apps[*app].bundle_id.clone()));
                    }
                }
            }
            Surface::Switcher => {
                for (index, entry) in self.entries().iter().enumerate() {
                    let card = geometry.card(index, state.switch_scroll.value);
                    if Rect::new(
                        card.origin.x + card.size.width - ui_size::TARGET,
                        card.origin.y,
                        ui_size::TARGET,
                        ui_size::TARGET,
                    )
                    .contains(point)
                    {
                        return Some(Hit::Close(entry.process));
                    }
                    if card.contains(point) {
                        return Some(Hit::Application(entry.app.bundle_id.clone()));
                    }
                }
            }
            Surface::Folder(id) => {
                let scroll = state.folder_scroll;
                drop(state);
                if !geometry.folder_body().contains(point) {
                    return None;
                }
                for (index, application) in self.folder_applications(id).iter().enumerate() {
                    if geometry.folder_cell(index, scroll).contains(point) {
                        return Some(Hit::Application(application.clone()));
                    }
                }
                return None;
            }
            Surface::Notifications => {
                if self.notification_settings_bounds(geometry).contains(point)
                {
                    return Some(Hit::Controls);
                }
            }
            _ => {}
        }
        None
    }

    fn paint_app(
        &self,
        app: &AppInfo,
        cell: Rect,
        icon_size: f32,
        foreground: Color,
        context: &mut PaintContext<'_>,
    ) {
        let icon = Rect::new(
            cell.origin.x + (cell.size.width - icon_size) * 0.5,
            cell.origin.y + UiSpacing::DEFAULT.small,
            icon_size,
            icon_size,
        );
        self.paint_icon(app, icon, context);
        Text::styled(&app.name, TextRole::Caption)
            .alignment(TextAlignment::Center)
            .color(foreground)
            .paint(
                Rect::new(
                    cell.origin.x + UiSpacing::DEFAULT.extra_small,
                    icon.origin.y + icon_size + UiSpacing::DEFAULT.small,
                    (cell.size.width - UiSpacing::DEFAULT.small).max(1.0),
                    ui_size::CAPTION_HEIGHT,
                ),
                context,
            );
    }

    fn paint_home(&self, geometry: &Geometry, context: &mut PaintContext<'_>) {
        let apps = self.resources.apps.get();
        let state = self.state.borrow();
        context.display_list.push(DrawCommand::PushClip {
            rect: geometry.canvas,
        });
        for item in &state.layout.items {
            let cell = geometry.home_cell(item.slot, state.scroll.value);
            if cell.intersection(geometry.canvas).is_none()
                || state.dragged.is_some_and(|(id, _)| id == item.id)
            {
                continue;
            }
            let icon = geometry.icon_rect(cell);
            match &item.kind {
                ItemKind::Application(id) => {
                    if let Some(app) = apps.iter().find(|app| &app.bundle_id == id) {
                        self.paint_icon(app, icon, context);
                        Text::styled(&app.name, TextRole::Caption)
                            .alignment(TextAlignment::Center)
                            .color(Color::WHITE)
                            .paint(
                                Rect::new(
                                    cell.origin.x,
                                    icon.origin.y + icon.size.height + UiSpacing::DEFAULT.small,
                                    cell.size.width,
                                    ui_size::CAPTION_HEIGHT,
                                ),
                                context,
                            );
                    }
                }
                ItemKind::Folder { name, applications } => {
                    Rectangle::new()
                        .color(RectangleColor::Custom(Color::WHITE.with_alpha(opacity::FOLDER)))
                        .radius(CornerRadius::Custom(icon.size.width * ui_size::FOLDER_RADIUS_RATIO))
                        .paint(icon, context);
                    for (index, id) in applications.iter().take(4).enumerate() {
                        if let Some(app) = apps.iter().find(|app| &app.bundle_id == id) {
                            let size = icon.size.width * ui_size::FOLDER_ICON_RATIO;
                            let inset = icon.size.width * ui_size::FOLDER_INSET_RATIO;
                            self.paint_icon(
                                app,
                                Rect::new(
                                    icon.origin.x
                                        + inset
                                        + (index % 2) as f32 * icon.size.width * ui_size::FOLDER_PITCH_RATIO,
                                    icon.origin.y
                                        + inset
                                        + (index / 2) as f32 * icon.size.height * ui_size::FOLDER_PITCH_RATIO,
                                    size,
                                    size,
                                ),
                                context,
                            );
                        }
                    }
                    Text::styled(name, TextRole::Caption)
                        .alignment(TextAlignment::Center)
                        .color(Color::WHITE)
                        .paint(
                            Rect::new(
                                cell.origin.x,
                                icon.origin.y + icon.size.height + UiSpacing::DEFAULT.small,
                                cell.size.width,
                                ui_size::CAPTION_HEIGHT,
                            ),
                            context,
                        );
                }
                ItemKind::Widget { .. } => {}
            }
            if state.editing {
                Rectangle::new()
                    .color(RectangleColor::Custom(Color::WHITE.with_alpha(opacity::PLACEHOLDER)))
                    .radius(CornerRadius::Full)
                    .paint(
                        Rect::new(icon.origin.x - UiSpacing::DEFAULT.extra_small, icon.origin.y - UiSpacing::DEFAULT.extra_small, UiSpacing::DEFAULT.medium, UiSpacing::DEFAULT.medium),
                        context,
                    );
            }
        }
        context.display_list.push(DrawCommand::PopClip);
        if let Some((id, position)) = state.dragged {
            if let Some(item) = state.layout.items.iter().find(|item| item.id == id) {
                let icon = Rect::new(
                    position.x - geometry.icon * 0.5,
                    position.y - geometry.icon * 0.5,
                    geometry.icon,
                    geometry.icon,
                );
                match &item.kind {
                    ItemKind::Application(bundle) => {
                        if let Some(app) = apps.iter().find(|app| &app.bundle_id == bundle) {
                            self.paint_icon(app, icon, context);
                        }
                    }
                    ItemKind::Folder { applications, .. } => {
                        Rectangle::new()
                            .color(RectangleColor::Custom(Color::WHITE.with_alpha(opacity::FOLDER)))
                            .radius(CornerRadius::Large)
                            .paint(icon, context);
                        for (index, bundle) in applications.iter().take(4).enumerate() {
                            if let Some(app) = apps.iter().find(|app| &app.bundle_id == bundle) {
                                self.paint_icon(
                                    app,
                                    Rect::new(
                                        icon.origin.x
                                            + geometry.icon * ui_size::FOLDER_INSET_RATIO
                                            + (index % 2) as f32 * geometry.icon * ui_size::FOLDER_PITCH_RATIO,
                                        icon.origin.y
                                            + geometry.icon * ui_size::FOLDER_INSET_RATIO
                                            + (index / 2) as f32 * geometry.icon * ui_size::FOLDER_PITCH_RATIO,
                                        geometry.icon * ui_size::FOLDER_ICON_RATIO,
                                        geometry.icon * ui_size::FOLDER_ICON_RATIO,
                                    ),
                                    context,
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        drop(state);
        self.paint_dock(geometry, context);
        let maximum = self.maximum_scroll(geometry);
        let state = self.state.borrow();
        let step = (geometry.canvas.size.width * 0.5).max(1.0);
        let count = (maximum / step).round() as usize + 1;
        let shown = count.min(9);
        let selected = state.scroll.value / step;
        let first = (selected.floor() as usize)
            .saturating_sub(shown / 2)
            .min(count.saturating_sub(shown));
        let dot = ui_size::DOT_SIZE;
        let gap = context.theme.spacing.small;
        let width = shown as f32 * (dot + gap) - gap;
        for local in 0..shown {
            let index = first + local;
            let proximity = (1.0 - (index as f32 - selected).abs()).clamp(0.0, 1.0);
            Rectangle::new()
                .radius(CornerRadius::Full)
                .color(RectangleColor::Custom(
                    Color::WHITE.with_alpha((opacity::EDGE_IDLE + (255.0 - opacity::EDGE_IDLE) * proximity) as u8),
                ))
                .paint(
                    Rect::new(
                        geometry.bounds.origin.x
                            + (geometry.bounds.size.width - width) * 0.5
                            + local as f32 * (dot + gap),
                        geometry.edge.origin.y - ui_size::EDGE_GAP,
                        dot,
                        dot,
                    ),
                    context,
                );
        }
        if state.editing {
            self.finish_edit_button().paint(geometry.finish_edit, context);
        }
    }

    fn paint_dock(&self, geometry: &Geometry, context: &mut PaintContext<'_>) {
        let background = context
            .display_list
            .sample_background(geometry.dock, context.theme.shell.window_background);
        let material = super::super::dock_material::DockMaterial::for_backdrop(background, context.theme);
        let first_icon = geometry.dock_icon(0, 0.0);
        let size = first_icon.size.width;
        let radius = super::super::dock_material::enclosing_radius(geometry.dock, first_icon);
        Rectangle::new()
            .color(RectangleColor::Custom(material.background))
            .radius(CornerRadius::Custom(radius))
            .paint(geometry.dock, context);
        let apps = self.dock_apps();
        let running = self.resources.running.get();
        let scroll = self.state.borrow().dock_scroll;
        context.display_list.push(DrawCommand::PushRoundedClip {
            rect: geometry.dock,
            radius,
        });
        for (index, app) in apps.iter().enumerate() {
            let icon = geometry.dock_icon(index, scroll);
            if icon.intersection(geometry.dock).is_none() {
                continue;
            }
            self.paint_icon(app, icon, context);
            if running.contains(&app.bundle_id) {
                Rectangle::new()
                    .color(RectangleColor::Custom(material.running_indicator))
                    .radius(CornerRadius::Full)
                    .paint(
                        Rect::new(
                            icon.origin.x - ui_size::BADGE_INSET,
                            icon.origin.y + size * 0.5 - 2.0,
                            UiSpacing::DEFAULT.extra_small,
                            UiSpacing::DEFAULT.extra_small,
                        ),
                        context,
                    );
            }
        }
        context.display_list.push(DrawCommand::PopClip);
    }

    fn paint_library(&self, geometry: &Geometry, context: &mut PaintContext<'_>) {
        viewkit::prelude::Surface::floating()
            .radius(CornerRadius::Custom(
                context.theme.shell.desktop_corner_radius,
            ))
            .paint(
                Rect::new(
                    geometry.bounds.origin.x + geometry.gap,
                    geometry.application.origin.y,
                    geometry.bounds.size.width - geometry.gap * 2.0,
                    geometry.edge.origin.y - geometry.application.origin.y,
                ),
                context,
            );
        Text::styled(self.language().text("Applications", "アプリケーション"), TextRole::TitleMedium)
            .alignment(TextAlignment::Center)
            .paint(
                Rect::new(
                    geometry.bounds.origin.x,
                    geometry.application.origin.y + geometry.gap,
                    geometry.bounds.size.width,
                    ui_size::ICON_PITCH,
                ),
                context,
            );
        self.search().paint(geometry.search, context);
        let apps = self.resources.apps.get();
        let state = self.state.borrow();
        let filtered =
            super::super::app_library::matching_app_indices(&apps, &state.search.value());
        let body = geometry.library_body();
        context
            .display_list
            .push(DrawCommand::PushClip { rect: body });
        for (index, app) in filtered.iter().enumerate() {
            let cell = geometry.drawer_cell(index, state.app_scroll);
            if cell.intersection(body).is_some() {
                self.paint_app(
                    &apps[*app],
                    cell,
                    geometry.icon.min(cell.size.width * ui_size::CELL_ICON_LIMIT),
                    context.theme.shell.primary_text,
                    context,
                );
            }
        }
        if filtered.is_empty() {
            Text::styled(self.language().text("No applications found", "アプリケーションが見つかりません"), TextRole::Body)
                .alignment(TextAlignment::Center)
                .paint(body, context);
        }
        context.display_list.push(DrawCommand::PopClip);
    }

    fn paint_switcher(&self, geometry: &Geometry, context: &mut PaintContext<'_>) {
        let entries = self.entries();
        let scroll = self.state.borrow().switch_scroll.value;
        let mut requested_preview = false;
        if entries.is_empty() {
            Text::styled(self.language().text("No running applications", "実行中のアプリケーションはありません"), TextRole::TitleMedium)
                .alignment(TextAlignment::Center)
                .color(Color::WHITE)
                .paint(geometry.application, context);
        }
        for (index, entry) in entries.iter().enumerate() {
            let mut card = geometry.card(index, scroll);
            let amount = self.state.borrow().sheet.value.clamp(0.0, 1.0);
            if let Some((process, origin)) = self
                .state
                .borrow()
                .switch_origin
                .filter(|(process, _)| *process == entry.process)
            {
                let _ = process;
                card = Rect::new(
                    origin.origin.x + (card.origin.x - origin.origin.x) * amount,
                    origin.origin.y + (card.origin.y - origin.origin.y) * amount,
                    origin.size.width + (card.size.width - origin.size.width) * amount,
                    origin.size.height + (card.size.height - origin.size.height) * amount,
                );
            }
            if card.intersection(geometry.bounds).is_none() {
                continue;
            }
            viewkit::prelude::Surface::floating()
                .radius(CornerRadius::Custom(
                    context.theme.shell.desktop_corner_radius,
                ))
                .paint(card, context);
            let icon = Rect::new(
                card.origin.x + geometry.gap,
                card.origin.y + UiSpacing::DEFAULT.small,
                ui_size::CARD_ACTION_SIZE,
                ui_size::CARD_ACTION_SIZE,
            );
            self.paint_icon(&entry.app, icon, context);
            Text::styled(&entry.app.name, TextRole::Label).paint(
                Rect::new(
                    icon.origin.x + ui_size::ICON_PITCH,
                    icon.origin.y + UiSpacing::DEFAULT.extra_small,
                    (card.size.width - ui_size::CARD_TITLE_RESERVED).max(1.0),
                    ui_size::CARD_ACTION_SIZE,
                ),
                context,
            );
            Icon::new(SymbolName::X).size(context.theme.layout.compact_icon_size).paint(
                Rect::new(
                    card.origin.x + card.size.width - ui_size::ICON_PITCH,
                    card.origin.y + UiSpacing::DEFAULT.small,
                    ui_size::CARD_ACTION_SIZE,
                    ui_size::CARD_ACTION_SIZE,
                ),
                context,
            );
            let preview = Rect::new(
                card.origin.x + UiSpacing::DEFAULT.small * amount,
                card.origin.y + UiSpacing::DEFAULT.huge * amount,
                (card.size.width - UiSpacing::DEFAULT.large * amount).max(1.0),
                (card.size.height - ui_size::PREVIEW_RESERVED * amount).max(1.0),
            );
            if let Some(window) = self.resources.windows.with(|desktop| {
                desktop
                    .windows
                    .iter()
                    .rev()
                    .find(|window| window.process_id == Some(entry.process))
                    .cloned()
            }) {
                if window.externally_composited() {
                    let image = window.remote_window.and_then(|id| {
                        if let Some(cached) = self.state.borrow().switch_previews.get(&id) {
                            return cached.clone();
                        }
                        if requested_preview {
                            context.request_redraw_at(Instant::now());
                            return None;
                        }
                        requested_preview = true;
                        let image = self.resources.platform.borrow().native_window_preview(id);
                        self.state.borrow_mut().switch_previews.insert(id, image.clone());
                        image
                    });
                    if let Some(image) = image {
                        Image::new(image).radius(CornerRadius::Large).paint(preview, context);
                    }
                    continue;
                }
                context.display_list.push(DrawCommand::PushRoundedClip {
                    rect: preview,
                    radius: ui_size::CARD_RADIUS,
                });
                let content = self.content(&window);
                let scale = (preview.size.width / geometry.application.size.width.max(1.0))
                    .min(preview.size.height / geometry.application.size.height.max(1.0));
                context.with_presentation(
                    PaintTransform {
                        anchor: geometry.application.origin,
                        scale,
                        offset: Point::new(
                            preview.origin.x - geometry.application.origin.x,
                            preview.origin.y - geometry.application.origin.y,
                        ),
                        opacity: 1.0,
                    },
                    false,
                    |context| content.paint(geometry.application, context),
                );
                context.display_list.push(DrawCommand::PopClip);
            } else {
                Text::styled(self.language().text("Application is running", "アプリケーションを実行中"), TextRole::Caption)
                    .alignment(TextAlignment::Center)
                    .paint(preview, context);
            }
        }
    }

    fn paint_folder(&self, id: u64, geometry: &Geometry, context: &mut PaintContext<'_>) {
        let panel = geometry.folder();
        viewkit::prelude::Surface::floating()
            .radius(CornerRadius::Custom(
                context.theme.shell.desktop_corner_radius,
            ))
            .paint(panel, context);
        let name = self
            .state
            .borrow()
            .layout
            .items
            .iter()
            .find_map(|item| {
                if item.id == id {
                    if let ItemKind::Folder { name, .. } = &item.kind {
                        Some(name.clone())
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .unwrap_or_default();
        Text::styled(name, TextRole::TitleMedium)
            .alignment(TextAlignment::Center)
            .paint(
                Rect::new(
                    panel.origin.x,
                    panel.origin.y + UiSpacing::DEFAULT.medium,
                    panel.size.width,
                    UiSpacing::DEFAULT.double_extra_large,
                ),
                context,
            );
        let apps = self.resources.apps.get();
        let scroll = self.state.borrow().folder_scroll;
        context.display_list.push(DrawCommand::PushClip {
            rect: geometry.folder_body(),
        });
        for (index, id) in self.folder_applications(id).iter().enumerate() {
            if let Some(app) = apps.iter().find(|app| &app.bundle_id == id) {
                self.paint_app(
                    app,
                    geometry.folder_cell(index, scroll),
                    geometry
                        .icon
                        .min(geometry.folder_cell(index, scroll).size.width * ui_size::CELL_ICON_LIMIT),
                    context.theme.shell.primary_text,
                    context,
                );
            }
        }
        context.display_list.push(DrawCommand::PopClip);
    }

    pub(super) fn paint_scene(&self, geometry: Geometry, context: &mut PaintContext<'_>) {
        self.resources.wallpaper.paint(geometry.bounds, context);
        let (surface, previous, amount) = {
            let state = self.state.borrow();
            (
                state.surface,
                state.previous,
                state.sheet.value.clamp(0.0, 1.0),
            )
        };
        let progress = self.state.borrow().app_motion.value.clamp(0.0, 1.0);
        let native_foreground = self
            .foreground()
            .is_some_and(|window| window.externally_composited());
        if matches!(surface, Surface::Home)
            || (!native_foreground && (previous == Surface::Home || progress < 1.0))
        {
            if surface == Surface::Notifications {
                context.with_presentation(
                    PaintTransform {
                        anchor: geometry.bounds.origin,
                        scale: 1.0,
                        offset: Point::new(0.0, 0.0),
                        opacity: 1.0 - amount,
                    },
                    false,
                    |context| self.paint_home(&geometry, context),
                );
            } else {
                self.paint_home(&geometry, context);
            }
        }
        // Panel pixels outside these sensors remain transparent to both
        // composition and input. App events go directly through Kagami.
        if surface == Surface::Application {
            context.display_list.add_input_region(geometry.edge);
            context.display_list.add_input_region(Rect::new(
                geometry.bounds.origin.x,
                geometry.bounds.origin.y,
                geometry.bounds.size.width,
                geometry.application.origin.y - geometry.bounds.origin.y,
            ));
        } else {
            context.display_list.add_input_region(geometry.bounds);
        }
        if let Some(keyboard) = geometry.keyboard {
            context.display_list.add_input_region(keyboard.bounds);
        }
        if surface != Surface::Switcher
            && (surface == Surface::Application
                || previous == Surface::Application
                || progress > 0.0)
        {
            let presented = self.state.borrow().presented;
            let window = self.foreground().or_else(|| {
                self.resources.windows.with(|desktop| {
                    desktop
                        .windows
                        .iter()
                        .find(|window| Some(window.id) == presented)
                        .cloned()
                })
            });
            if let Some(window) = window.filter(|window| !window.externally_composited()) {
                let mut transform = self.app_transform(&geometry);
                if surface == Surface::Notifications {
                    transform.opacity *= 1.0 - amount;
                }
                context.with_presentation(
                    transform,
                    surface == Surface::Application && progress > 0.99,
                    |context| {
                        context.display_list.push(DrawCommand::PushRoundedClip {
                            rect: geometry.application,
                            radius: context.theme.shell.desktop_corner_radius
                                * (1.0 - progress)
                                * 2.0
                                / self.app_transform(&geometry).scale,
                        });
                        Rectangle::new()
                            .color(RectangleColor::Custom(
                                context.theme.shell.window_background,
                            ))
                            .paint(geometry.application, context);
                        self.content(&window).paint(geometry.application, context);
                        context.display_list.push(DrawCommand::PopClip);
                    },
                );
            }
        }
        if !matches!(surface, Surface::Home | Surface::Application) && amount > 0.0 {
            Rectangle::new()
                .color(RectangleColor::Custom(
                    Color::BLACK.with_alpha((opacity::BACKDROP * amount) as u8),
                ))
                .paint(geometry.bounds, context);
            let travel = (1.0 - amount) * surface.sheet_travel(geometry.bounds.size.height);
            let offset = match surface {
                Surface::Library => travel,
                Surface::Notifications | Surface::Controls => -travel,
                _ => 0.0,
            };
            context.with_presentation(
                PaintTransform {
                    anchor: geometry.bounds.origin,
                    scale: 1.0,
                    offset: Point::new(0.0, offset),
                    opacity: if surface == Surface::Switcher {
                        1.0
                    } else {
                        amount
                    },
                },
                amount > 0.99,
                |context| match surface {
                    Surface::Library => self.paint_library(&geometry, context),
                    Surface::Notifications => {
                        let clock = self.resources.system_bar.get().clock;
                        let layout = NotificationSheetLayout::new(&geometry, context.theme);
                        Text::styled(clock.time, TextRole::DisplayLarge)
                            .weight(500)
                            .alignment(TextAlignment::Center)
                            .color(Color::WHITE)
                            .paint(layout.time, context);
                        Text::styled(clock.date, TextRole::Label)
                            .alignment(TextAlignment::Center)
                            .color(Color::WHITE.with_alpha(opacity::STATUS_TEXT))
                            .paint(layout.date, context);
                        self.notifications.paint(layout.list, context);
                        self.notification_settings_button()
                            .paint(layout.controls, context);
                    }
                    Surface::Switcher => self.paint_switcher(&geometry, context),
                    Surface::Folder(id) => self.paint_folder(id, &geometry, context),
                    Surface::Controls => self.controls.paint(geometry.bounds, context),
                    _ => {}
                },
            );
        } else {
            self.notifications.paint(geometry.bounds, context);
        }
        let system = self.resources.system_bar.get();
        let foreground = if surface == Surface::Application {
            context.theme.shell.primary_text
        } else {
            Color::WHITE
        };
        if surface != Surface::Notifications {
            Text::styled(
                system.clock_label(),
                TextRole::Caption,
            )
            .color(foreground)
            .paint(
                Rect::new(
                    geometry.bounds.origin.x + geometry.gap,
                    geometry.bounds.origin.y + UiSpacing::DEFAULT.medium,
                    ui_size::CLOCK_WIDTH,
                    UiSpacing::DEFAULT.extra_large,
                ),
                context,
            );
        }
        let right = geometry.bounds.origin.x + geometry.bounds.size.width - geometry.gap;
        if system.battery.available {
            Icon::new(SymbolName::BatteryFull)
                .size(context.theme.layout.stepper_icon_size)
                .color(foreground)
                .paint(
                    Rect::new(right - UiSpacing::DEFAULT.giant, geometry.bounds.origin.y + ui_size::STATUS_TOP, ui_size::CARD_ACTION_SIZE, UiSpacing::DEFAULT.extra_large),
                    context,
                );
        }
        if system.network.available() {
            Icon::new(SymbolName::Wifi)
                .size(context.theme.layout.control_icon_size)
                .color(foreground)
                .paint(
                    Rect::new(right - UiSpacing::DEFAULT.extra_large, geometry.bounds.origin.y + ui_size::STATUS_TOP, UiSpacing::DEFAULT.extra_large, UiSpacing::DEFAULT.extra_large),
                    context,
                );
        }
        if let Some(keyboard) = geometry.keyboard {
            let state = self.state.borrow();
            state.keyboard.paint(
                keyboard,
                geometry.edge.size.height,
                system.japanese_input,
                self.language(),
                context,
            );
        }
        let width = (geometry.bounds.size.width * ui_size::HANDLE_FRACTION).clamp(ui_size::HANDLE_MIN_WIDTH, ui_size::HANDLE_MAX_WIDTH);
        let navigation_amount = self.state.borrow().navigation_bar.amount(amount);
        if navigation_amount > 0.001 {
            let navigation_color = viewkit::animation::interpolate(
                Color::WHITE,
                context.theme.shell.primary_text,
                progress * (1.0 - amount),
            );
            let height = ui_size::HANDLE_HEIGHT;
            let bottom = geometry.edge.origin.y + geometry.edge.size.height;
            Rectangle::new()
                .color(RectangleColor::Custom(
                    navigation_color.with_alpha((opacity::NAVIGATION * navigation_amount) as u8),
                ))
                .radius(CornerRadius::Full)
                .paint(
                    Rect::new(
                        geometry.bounds.origin.x + (geometry.bounds.size.width - width) * 0.5,
                        bottom - (geometry.edge.size.height * navigation_amount + height) * 0.5,
                        width,
                        height,
                    ),
                    context,
                );
        }
        if let Some(error) = &self.state.borrow().error {
            Text::styled(error, TextRole::Caption)
                .color(Color::WHITE)
                .alignment(TextAlignment::Center)
                .paint(
                    Rect::new(
                        geometry.bounds.origin.x,
                        geometry.edge.origin.y - ui_size::HINT_BOTTOM,
                        geometry.bounds.size.width,
                        UiSpacing::DEFAULT.double_extra_large,
                    ),
                    context,
                );
        }
        let mut state = self.state.borrow_mut();
        if let Some((bounds, feedback)) = &state.press
            && let ShapePressAppearance::Scale { animating, .. } =
                feedback.sample(*bounds, ui_size::CARD_RADIUS, Instant::now())
        {
            if animating {
                context.request_redraw_at(Instant::now() + std::time::Duration::from_millis(16));
            } else {
                state.press = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use viewkit::draw_command::DisplayList;
    use viewkit::typography::TextMeasurer;

    #[test]
    fn material_tablet_press_draws_the_shared_layer_at_the_icon_radius() {
        let icon = Rect::new(30.0, 60.0, 64.0, 64.0);
        for theme in [Theme::MATERIAL_LIGHT, Theme::MATERIAL_DARK] {
            let mut list = DisplayList::new();
            let mut text = TextMeasurer::new();
            let mut context = PaintContext::new(&mut list, &theme, &theme.typography, &mut text);
            paint_icon_press_layer(icon, &mut context);
            assert!(list.commands().iter().any(|command| matches!(
                command,
                DrawCommand::FillRoundedRect { rect, radius, color }
                    if *rect == icon
                        && *radius == crate::ui::app_icon::corner_radius(icon)
                        && *color == theme.button.ghost.pressed.background
                        && color.alpha > 0
            )));
        }
    }

    #[test]
    fn tablet_highlight_clears_on_release_or_drag_and_reduced_motion_still_has_feedback() {
        let start = Point::new(20.0, 20.0);
        let now = Instant::now();
        let mut reduced = Theme::LIGHT;
        reduced.motion = reduced.motion.reduced();
        for theme in [Theme::MATERIAL_DARK, reduced] {
            let press = ShapePress::begin(&theme, start, gesture::SLOP, now);
            assert!(matches!(
                press.sample(Rect::new(0.0, 0.0, 64.0, 64.0), 12.0, now),
                ShapePressAppearance::StateLayer
            ));
            assert!(press.update(Point::new(24.0, 20.0), false, now));
            assert!(!press.update(start, true, now));
            assert!(!press.update(Point::new(35.0, 20.0), false, now));
        }
    }

    #[test]
    fn tablet_elastic_feedback_animates_after_release_and_returns_to_rest() {
        let now = Instant::now();
        let bounds = Rect::new(10.0, 10.0, 64.0, 64.0);
        let origin = Point::new(30.0, 30.0);
        let press = ShapePress::begin(&Theme::LIGHT, origin, gesture::SLOP, now);
        assert!(matches!(
            press.sample(bounds, 12.0, now),
            ShapePressAppearance::Scale { animating: true, .. }
        ));

        let release = now + Duration::from_millis(50);
        assert!(press.update(origin, true, release));
        assert!(matches!(
            press.sample(bounds, 12.0, release),
            ShapePressAppearance::Scale { animating: true, .. }
        ));
        assert!(matches!(
            press.sample(bounds, 12.0, release + Duration::from_secs(10)),
            ShapePressAppearance::Scale { factor, animating: false }
                if (factor - 1.0).abs() < f32::EPSILON
        ));
    }

    #[test]
    fn home_editing_control_meets_the_touch_target_without_covering_navigation() {
        for (width, height) in [(800., 1100.), (1280., 800.), (600., 480.)] {
            for theme in [Theme::LIGHT, Theme::DARK] {
                let layout = Geometry::new(Rect::new(0., 0., width, height), &theme, 3);
                let button = layout.finish_edit;
                assert!(button.size.width >= theme.controls.touch_height);
                assert_eq!(button.size.height, theme.controls.touch_height);
                assert_eq!(button.origin.y + button.size.height, layout.edge.origin.y);
                assert!(layout.canvas.origin.x <= button.origin.x);
                assert!(layout.dock.origin.x > button.origin.x + button.size.width);
            }
        }
    }

    #[test]
    fn notification_column_keeps_header_and_touch_controls_clear_in_both_orientations() {
        for (width, height) in [(800., 1100.), (1280., 800.), (600., 480.)] {
            let geometry = Geometry::for_environment(
                Rect::new(0., 0., width, height),
                &Theme::LIGHT,
                3,
                WindowEnvironment {
                    safe_area: viewkit::edge_insets::EdgeInsets::new(20., 0., 16., 0.),
                    ..Default::default()
                },
            );
            let layout = NotificationSheetLayout::new(&geometry, &Theme::LIGHT);
            assert!(layout.list.origin.y > layout.date.origin.y + layout.date.size.height);
            assert!(layout.list.origin.x >= geometry.bounds.origin.x);
            assert!(layout.list.origin.y + layout.list.size.height <= geometry.edge.origin.y);
            assert!(layout.list.size.width <= Theme::LIGHT.layout.content_max_width);
            assert_eq!(layout.controls.size, Size::new(44., 44.));
            assert!(
                (layout.list.origin.x + layout.list.size.width * 0.5 - width * 0.5).abs() < 0.01
            );
        }
    }
    #[test]
    fn keyboard_reduces_library_without_resizing_active_application() {
        let bounds = Rect::new(0., 0., 800., 1100.);
        let environment = WindowEnvironment {
            input_mode: InputMode::Touch,
            safe_area: viewkit::edge_insets::EdgeInsets::new(24., 0., 20., 0.),
            ..Default::default()
        };
        let home = Geometry::for_environment(bounds, &Theme::LIGHT, 3, environment);
        let keyboard = Geometry::for_environment(
            bounds,
            &Theme::LIGHT,
            3,
            WindowEnvironment {
                keyboard_occlusion: Some(Rect::new(0., 700., 800., 400.)),
                ..environment
            },
        );
        assert_eq!(home.application, keyboard.application);
        assert_eq!(home.bounds, environment.safe_bounds(bounds));
        let library = keyboard.library_body();
        assert_eq!(library.origin.y + library.size.height, 700.);
        assert!(home.library_body().size.height > library.size.height);
    }

    #[test]
    fn docked_keys_reserve_app_space_but_floating_keys_preserve_it() {
        let theme = &Theme::LIGHT;
        let mut keyboard = keyboard::Keyboard::default();
        keyboard.layouts = viewkit::software_keyboard::parse_layouts(
            "[US]\na b c\n[かな]\n+あいうえお +かきくけこ",
        )
        .unwrap();
        keyboard.update_target(Some(keyboard::Target::Search));
        for (width, height) in [(1920., 1080.), (720., 1080.), (600., 480.)] {
            let screen = Rect::new(0., 0., width, height);
            let full = Geometry::new(screen, theme, 5).application;
            for selected in [0, 1] {
                keyboard.panel.selected = selected;
                let home = Geometry::new(screen, theme, 5);
                let panel = keyboard.geometry(home.edge, home.application, theme).unwrap();
                let edge = home.edge;
                let app = home.with_keyboard(Some(panel)).application;
                assert_eq!(app.origin, full.origin);
                assert!(panel.bounds.origin.y + panel.bounds.size.height <= edge.origin.y);
                if selected == 0 {
                    assert_eq!(panel.keys.size.width, width);
                    assert_eq!(app.origin.y + app.size.height, panel.keys.origin.y);
                } else {
                    assert!(panel.keys.size.width <= theme.controls.touch_height * 8.5);
                    assert!(panel.keys.origin.x > width * 0.25);
                    assert_eq!(app, full);
                }
            }
        }
    }

    #[test]
    fn application_starts_at_the_home_icon_width_in_each_orientation() {
        for (width, height) in [(1280., 800.), (800., 1280.), (640., 480.)] {
            let geometry = Geometry::new(Rect::new(0., 0., width, height), &Theme::LIGHT, 7);
            let width = geometry.application.size.width * geometry.application_icon_scale();
            assert!((width - geometry.icon).abs() < 0.001);
        }
    }

    #[test]
    fn icon_footprint_grows_with_the_logical_viewport() {
        let small = Geometry::new(Rect::new(0.0, 0.0, 800.0, 600.0), &Theme::LIGHT, 7);
        let medium = Geometry::new(Rect::new(0.0, 0.0, 1280.0, 800.0), &Theme::LIGHT, 7);
        let large = Geometry::new(Rect::new(0.0, 0.0, 1920.0, 1200.0), &Theme::LIGHT, 7);
        assert!(small.icon < medium.icon && medium.icon < large.icon);
        assert!(small.dock.size.width < large.dock.size.width);
    }
    #[test]
    fn rotation_keeps_icons_inside_the_canvas_and_clear_of_fixed_dock() {
        for size in [(1280., 800.), (800., 1280.), (640., 480.)] {
            let geometry = Geometry::new(Rect::new(0., 0., size.0, size.1), &Theme::LIGHT, 7);
            assert!(
                geometry.canvas.origin.x + geometry.canvas.size.width <= geometry.dock.origin.x
            );
            assert!(
                geometry.application.origin.y + geometry.application.size.height
                    <= geometry.bounds.origin.y + geometry.bounds.size.height
            );
            for row in 0..model::ROWS {
                let cell = geometry.home_cell(Slot { column: 0, row }, 0.0);
                let icon = geometry.icon_rect(cell);
                assert!(icon.origin.y + icon.size.height <= geometry.edge.origin.y);
            }
        }
    }
}

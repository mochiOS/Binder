use std::cell::{Cell, RefCell};
use std::{fs, io, sync::mpsc, thread};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use appcore::localization::Language;

use crate::platform::{AppInfo, DesktopPlatform, SystemAction};
use viewkit::{
    dispatch::UiSubscription,
    event::{EventContext, EventResult, ViewEvent},
    platform::{CursorIcon, Key, PointerButton},
    prelude::*,
    view::{Constraints, MeasureContext, PaintContext},
};

const MAX_RESULTS: usize = 7;
const MAX_INDEXED_FILES: usize = 2048;
const MAX_SCANNED_ENTRIES: usize = 8192;
const MAX_FILE_DEPTH: usize = 4;

pub(crate) struct SpotlightState {
    open: bool,
    search: TextFieldInteractionState,
    selected: usize,
    pressed_result: Option<SearchResult>,
    first_visible: usize,
    ignore_next_space: bool,
    file_index: FileIndex,
}

#[derive(Default)]
enum FileIndex {
    #[default]
    Idle,
    Scanning { _notification: UiSubscription, stale: bool },
    Ready(Vec<PathBuf>),
}

fn searches_files(query: &str) -> bool {
    query.trim().chars().nth(1).is_some()
}

impl FileIndex {
    fn invalidate(&mut self) {
        // Keep the subscription until the worker finishes. Repeated opens
        // must not start concurrent walks of the same home directory.
        match self {
            Self::Scanning { stale, .. } => *stale = true,
            _ => *self = Self::Idle,
        }
    }

    fn files(&self) -> &[PathBuf] {
        match self {
            Self::Ready(files) => files,
            _ => &[],
        }
    }
}

impl Default for SpotlightState {
    fn default() -> Self {
        Self {
            open: false,
            search: TextFieldInteractionState::new(),
            selected: 0,
            pressed_result: None,
            first_visible: 0,
            ignore_next_space: false,
            file_index: FileIndex::default(),
        }
    }
}

impl SpotlightState {
    fn refresh_files(state: &Rc<RefCell<Self>>) {
        let current = state.borrow();
        if !current.open || !searches_files(&current.search.value()) {
            return;
        }
        drop(current);
        if let Err(error) = Self::request_file_index(state, index_home_files) {
            binder_error!("Spotlight file search could not start: {error}");
        }
    }

    fn finish_scan(&mut self, files: Vec<PathBuf>) -> bool {
        if matches!(self.file_index, FileIndex::Scanning { stale: true, .. }) {
            self.file_index = FileIndex::Idle;
            return true;
        }
        self.file_index = FileIndex::Ready(files);
        false
    }

    fn request_file_index(
        state: &Rc<RefCell<Self>>,
        scan: impl FnOnce() -> Vec<PathBuf> + Send + 'static,
    ) -> io::Result<()> {
        if !matches!(state.borrow().file_index, FileIndex::Idle) {
            return Ok(());
        }
        let (send, receive) = mpsc::sync_channel(1);
        let weak = Rc::downgrade(state);
        let subscription = UiSubscription::new(move || {
            if let (Some(state), Ok(files)) = (weak.upgrade(), receive.try_recv()) {
                let refresh = state.borrow_mut().finish_scan(files);
                if refresh {
                    Self::refresh_files(&state);
                }
            }
        }).map_err(io::Error::other)?;
        let notify = subscription.notifier();
        thread::Builder::new().name("binder-spotlight-files".into()).spawn(move || {
            if send.send(scan()).is_ok() {
                notify.notify();
            }
        })?;
        state.borrow_mut().file_index = FileIndex::Scanning { _notification: subscription, stale: false };
        Ok(())
    }
}

#[derive(Clone, PartialEq)]
enum SearchAction {
    Application(AppInfo),
    Settings,
    Notifications,
    File(PathBuf),
    System(SystemAction),
    Calculation(String),
}

#[derive(Clone, PartialEq)]
struct SearchResult {
    title: String,
    subtitle: String,
    symbol: SymbolName,
    action: SearchAction,
}

struct SpotlightRow {
    index: usize,
    bounds: Rect,
    label: Rect,
    caption: Rect,
}

struct SpotlightLayout {
    panel: Rect,
    search: Rect,
    docked_results: Option<(Rect, CornerRadius)>,
    viewport: Rect,
    rows: Vec<SpotlightRow>,
}

impl SpotlightLayout {
    fn contains_search(&self, position: Point, theme: &Theme) -> bool {
        if self.docked_results.is_some() {
            self.search.contains_rounded(
                CornerRadius::Full.resolve(&theme.radius, self.search.size.width, self.search.size.height),
                position,
            )
        } else {
            self.search.contains(position)
        }
    }

    fn contains_results(&self, position: Point, theme: &Theme) -> bool {
        let (bounds, radius) = self.docked_results.unwrap_or((self.panel, theme.surface.floating_radius));
        bounds.contains_rounded(radius.resolve(&theme.radius, bounds.size.width, bounds.size.height), position)
    }

    fn hit(&self, position: Point) -> Option<usize> {
        self.rows.iter().find(|row| row.bounds.contains(position)).map(|row| row.index)
    }
}

pub(crate) struct SpotlightLayer<C> {
    content: C,
    state: Rc<RefCell<SpotlightState>>,
    platform: Rc<RefCell<dyn DesktopPlatform>>,
    windows: State<crate::window::DesktopWindows>,
    apps: State<Vec<AppInfo>>,
    pending_activation: Rc<RefCell<super::app_library::PendingAppActivation>>,
    menu_open: State<bool>,
    control_center_open: State<bool>,
    notification_center_open: State<bool>,
    app_library_open: State<bool>,
    hovered: Cell<Option<usize>>,
    icon_cache: super::app_icon::AppIcons,
    language: Language,
}

impl<C: View> SpotlightLayer<C> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        content: C,
        state: Rc<RefCell<SpotlightState>>,
        platform: Rc<RefCell<dyn DesktopPlatform>>,
        windows: State<crate::window::DesktopWindows>,
        apps: State<Vec<AppInfo>>,
        pending_activation: Rc<RefCell<super::app_library::PendingAppActivation>>,
        menu_open: State<bool>,
        control_center_open: State<bool>,
        notification_center_open: State<bool>,
        app_library_open: State<bool>,
    ) -> Self {
        Self {
            content,
            state,
            platform,
            windows,
            apps,
            pending_activation,
            menu_open,
            control_center_open,
            notification_center_open,
            app_library_open,
            hovered: Cell::new(None),
            icon_cache: super::app_icon::AppIcons::default(),
            language: Language::English,
        }
    }

    pub(super) fn with_icon_cache(mut self, cache: super::app_icon::AppIcons) -> Self {
        self.icon_cache = cache;
        self
    }

    pub(super) fn with_language(mut self, language: Language) -> Self {
        self.language = language;
        self
    }

    fn open(&self, context: &mut EventContext<'_>) {
        context.set_keyboard_capture(true);
        self.menu_open.set(false);
        self.control_center_open.set(false);
        self.notification_center_open.set(false);
        self.app_library_open.set(false);
        {
            let mut state = self.state.borrow_mut();
            state.open = true;
            state.search.set_value("");
            state.search.set_focused(true);
            state.selected = 0;
            state.first_visible = 0;
            state.ignore_next_space = true;
            state.pressed_result = None;
        }
        self.hovered.set(None);
    }

    fn close(&self, context: &mut EventContext<'_>) {
        let mut state = self.state.borrow_mut();
        if !state.open {
            return;
        }
        context.set_keyboard_capture(false);
        state.open = false;
        state.file_index.invalidate();
        state.search.set_value("");
        state.search.set_focused(false);
        state.selected = 0;
        state.first_visible = 0;
        state.ignore_next_space = false;
        state.pressed_result = None;
        self.hovered.set(None);
    }

    fn results(&self) -> Vec<SearchResult> {
        let state = self.state.borrow();
        self.apps.with(|apps| {
            build_results(&state.search.value(), apps, state.file_index.files(), self.language,
                |action| self.platform.borrow().system_action_available(action))
        })
    }

    fn search_field(&self) -> SearchBar {
        SearchBar::with_interaction(self.state.borrow().search.clone())
            .placeholder(self.language.text(
                "Search apps, files, settings, and actions", "アプリ、ファイル、設定、操作を検索",
            ))
    }

    fn search_geometry(bounds: Rect, context: &MeasureContext<'_>) -> (Rect, Rect) {
        let theme = context.theme;
        let outside_margin = theme.spacing.extra_large;
        let width = theme.layout.content_max_width
            .min((bounds.size.width - outside_margin * 2.0).max(0.0));
        let panel_x = bounds.origin.x + (bounds.size.width - width) / 2.0;
        let top_margin = theme.layout.top_bar_height + theme.spacing.double_extra_large;
        let panel_y = bounds.origin.y + top_margin;
        let available_height = (bounds.size.height - top_margin - outside_margin).max(0.0);
        let inset = if SearchBar::docked_results_style(theme).is_some() {
            0.0
        } else {
            theme.card.compact_padding
        };
        let search_width = (width - inset * 2.0).max(0.0);
        let search_height = SearchBar::preferred_height(
            theme,
            context.typography.style(TextRole::Body).line_height,
            context.text_measurer.font_scale(),
        ).min((available_height - inset * 2.0).max(0.0));
        let search = Rect::new(panel_x + inset, panel_y + inset, search_width, search_height);
        (Rect::new(panel_x, panel_y, width, available_height), search)
    }

    fn result_layout(
        &self,
        bounds: Rect,
        results: &[SearchResult],
        context: &mut MeasureContext<'_>,
    ) -> SpotlightLayout {
        let (panel, search) = Self::search_geometry(bounds, context);
        let theme = context.theme;
        let inset = theme.card.compact_padding;
        let panel_x = panel.origin.x;
        let panel_y = panel.origin.y;
        let width = panel.size.width;
        let available_height = panel.size.height;
        let row_x = panel_x + inset;
        let row_width = (width - inset * 2.0).max(0.0);
        let style = SearchBar::docked_results_style(theme);
        let results_top = search.origin.y + search.size.height + style.map_or(theme.spacing.small, |style| style.gap);
        let rows_top = results_top + if style.is_some() { inset } else { 0.0 };
        let rows_available = (panel_y + available_height - inset - rows_top).max(0.0);
        let text_x = row_x + theme.list.row_padding + theme.layout.list_leading_size + theme.spacing.medium;
        let text_width = (row_x + row_width - theme.list.row_padding - text_x).max(0.0);
        let text_constraints = Constraints::loose(Size::new(text_width, f32::INFINITY));
        let label_gap = theme.spacing.extra_small;
        let sizes: Vec<_> = results.iter().map(|result| {
            let label = Text::styled(result.title.as_str(), TextRole::Label)
                .measure(text_constraints, context).height;
            let caption = Text::styled(result.subtitle.as_str(), TextRole::Caption)
                .measure(text_constraints, context).height;
            let height = theme.layout.list_row_height
                .max(label + label_gap + caption + theme.spacing.small * 2.0);
            (height, label, caption)
        }).collect();
        let row_height: f32 = sizes.iter().map(|row| row.0).sum();
        let viewport_height = row_height.max(theme.layout.list_row_height).min(rows_available);
        let viewport = Rect::new(row_x, rows_top, row_width, viewport_height);
        let rows_bottom = rows_top + viewport_height;
        let mut state = self.state.borrow_mut();
        let last = results.len().saturating_sub(1);
        state.selected = state.selected.min(last);
        let selected = state.selected;
        let mut first = state.first_visible.min(selected);
        while first < selected && sizes[first..=selected].iter().map(|row| row.0).sum::<f32>() > viewport_height {
            first += 1;
        }
        // Backfill unused space after growing the window or reaching the last result.
        while first > 0 && sizes[first - 1..].iter().map(|row| row.0).sum::<f32>() <= viewport_height {
            first -= 1;
        }
        state.first_visible = first;
        let mut rows = Vec::new();
        let mut y = rows_top;
        for (index, &(height, label_height, caption_height)) in sizes.iter().enumerate().skip(first) {
            let remaining = (rows_bottom - y).max(0.0);
            if remaining <= 0.0 || (!rows.is_empty() && height > remaining) {
                break;
            }
            let height = height.min(remaining);
            let bounds = Rect::new(row_x, y, row_width, height);
            let labels_y = y + ((height - label_height - label_gap - caption_height) * 0.5).max(0.0);
            let label = Rect::new(text_x, labels_y, text_width, label_height.min(rows_bottom - labels_y));
            let caption_y = labels_y + label.size.height + label_gap;
            let caption = Rect::new(text_x, caption_y, text_width, caption_height.min((rows_bottom - caption_y).max(0.0)));
            rows.push(SpotlightRow { index, bounds, label, caption });
            y += height;
        }
        let panel_height = (rows_bottom + inset - panel_y).min(available_height);
        let panel = Rect::new(panel_x, panel_y, width, panel_height);
        let docked_results = style.map(|style| {
            let height = (panel_y + panel_height - results_top).max(0.0);
            (Rect::new(panel_x, results_top, width, height), style.corner_radius)
        });
        SpotlightLayout { panel, search, docked_results, viewport, rows }
    }

    fn update_search(&self, search: Rect, event: &ViewEvent, context: &mut EventContext<'_>) {
        let interaction = self.state.borrow().search.clone();
        let previous = interaction.value();
        let _ = self.search_field().handle_event(search, event, context);
        if interaction.value() != previous {
            SpotlightState::refresh_files(&self.state);
            let mut state = self.state.borrow_mut();
            state.selected = 0;
            state.first_visible = 0;
            self.hovered.set(None);
            state.pressed_result = None;
            context.request_redraw();
        }
    }

    fn move_selection(&self, direction: isize, context: &mut EventContext<'_>) {
        let last = self.results().len().saturating_sub(1);
        let mut state = self.state.borrow_mut();
        state.selected = state.selected.min(last).saturating_add_signed(direction).min(last);
        context.request_redraw();
    }

    fn activate_selected(&self, context: &mut EventContext<'_>) {
        let results = self.results();
        let selected = self.state.borrow().selected.min(results.len().saturating_sub(1));
        if let Some(result) = results.into_iter().nth(selected) {
            self.activate(result, context);
        }
    }

    fn handle_pointer(&self, bounds: Rect, event: &ViewEvent, context: &mut EventContext<'_>) {
        let results = self.results();
        let layout = self.result_layout(bounds, &results, &mut context.measure_context());
        let search = layout.search;
        let mut forward_to_search = false;
        match event {
            ViewEvent::Scroll { position, delta_y, .. }
                if layout.viewport.contains(*position) && delta_y.abs() >= 1.0 =>
            {
                let mut state = self.state.borrow_mut();
                state.selected = if *delta_y < 0.0 {
                    state.selected.saturating_sub(1)
                } else {
                    (state.selected + 1).min(results.len().saturating_sub(1))
                };
                self.hovered.set(None);
                state.pressed_result = None;
            }
            ViewEvent::PointerMoved { position } => {
                self.hovered
                    .set(layout.hit(*position));
                context.set_cursor(if self.hovered.get().is_some() {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                });
                forward_to_search = layout.contains_search(*position, context.theme());
            }
            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            } => {
                self.state.borrow_mut().pressed_result = None;
                if layout.contains_search(*position, context.theme()) {
                    forward_to_search = true;
                } else if !layout.contains_results(*position, context.theme()) {
                    self.close(context);
                } else if let Some(index) = layout.hit(*position) {
                    let mut state = self.state.borrow_mut();
                    state.selected = index;
                    state.pressed_result = Some(results[index].clone());
                }
            }
            ViewEvent::PointerReleased {
                position,
                button: PointerButton::Primary,
            } => {
                if layout.contains_search(*position, context.theme()) {
                    forward_to_search = true;
                }
                let pressed = self.state.borrow_mut().pressed_result.take();
                let released = layout.hit(*position).and_then(|index| results.get(index));
                if let Some(result) = pressed
                    && released == Some(&result)
                {
                    self.activate(result, context);
                    return;
                }
            }
            _ => {}
        }
        if forward_to_search {
            self.update_search(search, event, context);
        }
        context.request_redraw();
    }

    fn paint_result_icon(
        icons: &mut super::app_icon::IconBatch<'_>,
        result: &SearchResult,
        bounds: Rect,
        context: &mut PaintContext<'_>,
    ) {
        if let SearchAction::Application(app) = &result.action {
            if let Some(path) = app.icon.as_ref()
                && let Some(icon) = icons.load(path, bounds, context.scale_factor())
            {
                super::app_icon::paint(icon, bounds, context);
                return;
            }
            super::app_icon::paint_fallback_icon(bounds, context);
            return;
        }
        Icon::new(result.symbol)
            .size(context.theme.layout.compact_icon_size)
            .color(context.theme.list.leading_foreground)
            .paint(bounds, context);
    }

    fn activate(&self, result: SearchResult, context: &mut EventContext<'_>) {
        match result.action {
            SearchAction::Application(app) => {
                self.pending_activation.borrow_mut().queue(app);
                self.close(context);
            }
            SearchAction::Notifications => {
                self.close(context);
                self.notification_center_open.set(true);
                context.set_keyboard_capture(true);
            }
            SearchAction::Settings => {
                self.pending_activation
                    .borrow_mut()
                    .queue_bundle(&self.apps, crate::apps::SETTINGS_BUNDLE_ID);
                self.close(context);
            }
            SearchAction::File(path) => {
                open_file(&path);
                self.close(context);
            }
            SearchAction::System(action) => {
                self.close(context);
                super::menu::request_action(&self.platform, &self.windows, action, self.language);
                if action.ends_session() && self.windows.with(|d| d.session_prompt.is_some()) {
                    context.set_keyboard_capture(true);
                }
            }
            SearchAction::Calculation(value) => {
                let mut state = self.state.borrow_mut();
                state.search.set_value(value);
                state.selected = 0;
            }
        }
        context.request_redraw();
    }
}

impl<C: View> View for SpotlightLayer<C> {
    fn measure(&self, constraints: Constraints, context: &mut MeasureContext<'_>) -> Size {
        self.content.measure(constraints, context)
    }

    fn paint(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        self.content.paint(bounds, context);
        if !self.state.borrow().open {
            return;
        }
        context.display_list.add_input_region(bounds);
        let theme = context.theme;
        let results = self.results();
        let layout = self.result_layout(bounds, &results, &mut MeasureContext {
            theme,
            typography: context.typography,
            text_measurer: context.text_measurer,
        });
        Rectangle::new()
            .color(RectangleColor::Custom(theme.dialog.backdrop))
            .paint(bounds, context);
        let (surface, radius) = layout.docked_results
            .unwrap_or((layout.panel, theme.surface.floating_radius));
        Surface::floating().radius(radius).paint(surface, context);

        let mut dialog = AccessibilityNode::new(AccessibilityRole::Dialog, layout.panel);
        dialog.label = Some(self.language.text("Search", "検索").into());
        dialog.focus_scope = true;
        context.record_accessibility(dialog);
        self.search_field().paint(layout.search, context);

        if results.is_empty() {
            let searching = matches!(self.state.borrow().file_index, FileIndex::Scanning { .. });
            let message = if searching {
                self.language.text("Searching files…", "ファイルを検索中…")
            } else {
                self.language.text("No results", "結果がありません")
            };
            Text::styled(message, TextRole::Label)
                .alignment(TextAlignment::Center)
                .color(theme.list.secondary_foreground)
                .paint(layout.viewport, context);
            return;
        }
        let selected = self.state.borrow().selected;
        let mut list = AccessibilityNode::new(AccessibilityRole::List, layout.viewport);
        list.label = Some(self.language.text("Search results", "検索結果").into());
        context.record_accessibility(list);
        let mut icons = self.icon_cache.batch();
        for row in &layout.rows {
            let result = &results[row.index];
            let is_selected = row.index == selected;
            let mut item = AccessibilityNode::new(AccessibilityRole::ListItem, row.bounds);
            item.label = Some(result.title.clone());
            item.value = Some(result.subtitle.clone());
            item.selected = is_selected;
            context.record_accessibility(item);

            if is_selected || self.hovered.get() == Some(row.index) {
                let highlight = if is_selected {
                    Rectangle::new()
                        .color(RectangleColor::Custom(theme.list.selected_background))
                        .border(BorderStyle::custom(theme.list.selected_foreground, 1.0))
                } else {
                    Rectangle::new().color(RectangleColor::Custom(theme.list.hovered_background))
                };
                highlight.radius(theme.button.radius).paint(row.bounds, context);
            }
            let icon_side = theme.layout.list_leading_size.min(row.bounds.size.height);
            let icon = Rect::new(
                row.bounds.origin.x + theme.list.row_padding,
                row.bounds.origin.y + (row.bounds.size.height - icon_side) / 2.0,
                icon_side,
                icon_side,
            );
            Self::paint_result_icon(&mut icons, result, icon, context);
            Text::styled(result.title.as_str(), TextRole::Label)
                .accessibility_hidden(true)
                .color(if is_selected { theme.list.selected_foreground } else { theme.list.foreground })
                .paint(row.label, context);
            Text::styled(result.subtitle.as_str(), TextRole::Caption)
                .accessibility_hidden(true)
                .color(theme.list.secondary_foreground)
                .paint(row.caption, context);
        }
        icons.submit();
    }

    fn handle_event(
        &self,
        bounds: Rect,
        event: &ViewEvent,
        context: &mut EventContext<'_>,
    ) -> EventResult {
        if matches!(
            event,
            ViewEvent::FocusChanged { focused: false } | ViewEvent::KeyboardCaptureDenied
        ) && self.state.borrow().open
        {
            self.close(context);
            context.request_redraw();
            return self.content.handle_event(bounds, event, context);
        }
        if let ViewEvent::KeyPressed {
            key: Key::Space,
            modifiers,
        } = event
            && modifiers.alt()
        {
            if self.state.borrow().open {
                self.close(context);
            } else {
                self.open(context);
            }
            context.request_redraw();
            return EventResult::Consumed;
        }
        if !self.state.borrow().open {
            return self.content.handle_event(bounds, event, context);
        }

        match event {
            ViewEvent::KeyPressed { key: Key::Escape, .. } => {
                self.close(context);
                context.request_redraw();
            }
            ViewEvent::KeyPressed { key: Key::ArrowUp, .. } => self.move_selection(-1, context),
            ViewEvent::KeyPressed { key: Key::ArrowDown, .. } => self.move_selection(1, context),
            ViewEvent::KeyPressed { key: Key::Enter, .. } => self.activate_selected(context),
            ViewEvent::TextInput { text } if text.contains(['\r', '\n']) => self.activate_selected(context),
            ViewEvent::TextInput { text } => {
                let ignore_space = self.state.borrow_mut().ignore_next_space;
                self.state.borrow_mut().ignore_next_space = false;
                if !ignore_space || text != " " {
                    let (_, search) = Self::search_geometry(bounds, &context.measure_context());
                    self.update_search(search, event, context);
                }
            }
            ViewEvent::Backspace
            | ViewEvent::Delete
            | ViewEvent::ArrowLeft
            | ViewEvent::ArrowRight
            | ViewEvent::Home
            | ViewEvent::End
            | ViewEvent::SelectLeft
            | ViewEvent::SelectRight
            | ViewEvent::SelectHome
            | ViewEvent::SelectEnd
            | ViewEvent::SelectAll => {
                let (_, search) = Self::search_geometry(bounds, &context.measure_context());
                self.update_search(search, event, context);
            }
            ViewEvent::Scroll { .. }
            | ViewEvent::PointerMoved { .. }
            | ViewEvent::PointerPressed { button: PointerButton::Primary, .. }
            | ViewEvent::PointerReleased { button: PointerButton::Primary, .. } => {
                self.handle_pointer(bounds, event, context);
            }
            _ => {}
        }
        EventResult::Consumed
    }
}

fn build_results(
    query: &str,
    apps: &[AppInfo],
    files: &[PathBuf],
    language: Language,
    available: impl Fn(SystemAction) -> bool,
) -> Vec<SearchResult> {
    let normalized = query.trim().to_lowercase();
    let mut results = Vec::new();
    let mut matching_apps = apps
        .iter()
        .filter_map(|app| {
            let name = app.name.to_lowercase();
            (name.contains(&normalized) || app.bundle_id.to_lowercase().contains(&normalized))
                .then_some((!name.starts_with(&normalized), app))
        })
        .collect::<Vec<_>>();
    matching_apps.sort_by_key(|(not_prefix, app)| (*not_prefix, app.name.as_str()));
    results.extend(matching_apps.into_iter().take(MAX_RESULTS).map(|(_, app)| SearchResult {
        title: app.name.clone(),
        subtitle: language.text("Application", "アプリケーション").into(),
        symbol: SymbolName::Grid,
        action: SearchAction::Application(app.clone()),
    }));

    if !normalized.is_empty() {
        let center = ("Notification Center", "通知センター");
        if matches_names(&normalized, center, &["notifications", "通知一覧"]) {
            results.push(SearchResult {
                title: language.text(center.0, center.1).into(),
                subtitle: language.text("Show notifications", "通知を表示").into(),
                symbol: SymbolName::Bell,
                action: SearchAction::Notifications,
            });
        }
        for &(names, keywords) in SETTINGS_ITEMS {
            if matches_names(&normalized, names, keywords) {
                results.push(SearchResult {
                    title: language.text(names.0, names.1).into(),
                    subtitle: language.text("Open Settings", "設定を開く").into(),
                    symbol: SymbolName::Settings,
                    action: SearchAction::Settings,
                });
            }
        }
        for &(keywords, symbol, action) in SYSTEM_ACTIONS {
            let names = (
                super::menu::system_action_label(action, Language::English),
                super::menu::system_action_label(action, Language::Japanese),
            );
            if matches_names(&normalized, names, keywords) && available(action) {
                results.push(SearchResult {
                    title: language.text(names.0, names.1).into(),
                    subtitle: language.text("System Action", "システム操作").into(),
                    symbol,
                    action: SearchAction::System(action),
                });
            }
        }
        if results.len() < MAX_RESULTS && searches_files(query) {
            let file_slots = (MAX_RESULTS - results.len()).min(4);
            results.extend(
                files
                    .iter()
                    .filter(|path| {
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.to_lowercase().contains(&normalized))
                    })
                    .take(file_slots)
                    .map(|path| SearchResult {
                        title: path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("File")
                            .to_string(),
                        subtitle: path.to_string_lossy().into_owned(),
                        symbol: SymbolName::File,
                        action: SearchAction::File(path.clone()),
                    }),
            );
        }
        if let Some(value) = calculate(&normalized) {
            results.insert(
                0,
                SearchResult {
                    title: format_number(value),
                    subtitle: format!("{} · {query}", language.text("Calculation", "計算")),
                    symbol: SymbolName::Info,
                    action: SearchAction::Calculation(format_number(value)),
                },
            );
        }
    }
    results.truncate(MAX_RESULTS);
    results
}

fn matches_names(query: &str, names: (&str, &str), keywords: &[&str]) -> bool {
    names.0.to_lowercase().contains(query)
        || names.1.contains(query)
        || keywords.iter().any(|keyword| keyword.contains(query))
}

const SETTINGS_ITEMS: &[((&str, &str), &[&str])] = &[
    (
        ("General Settings", "一般"),
        &["device", "language", "region", "time", "デバイス", "言語", "地域", "時刻"],
    ),
    (
        ("Appearance Settings", "外観"),
        &["theme", "wallpaper", "accent", "display", "テーマ", "壁紙", "ライト", "ダーク", "配色"],
    ),
    (
        ("Accessibility Settings", "アクセシビリティ"),
        &[
            "contrast", "text size", "display scale", "window buttons", "button boundaries", "reduce motion",
            "文字サイズ", "文字の大きさ", "表示倍率", "ボタンの輪郭", "ボタンの境界", "コントラスト", "アニメーション",
        ],
    ),
    (
        ("Input Settings", "入力"),
        &["keyboard", "mouse", "touchpad", "ime", "キーボード", "マウス", "タッチパッド", "日本語入力"],
    ),
    (
        ("Notification Settings", "通知"),
        &["notification", "focus", "banner", "集中モード", "バナー"],
    ),
    (
        ("Security Settings", "セキュリティ"),
        &["security", "certificate", "trust", "証明書", "信頼"],
    ),
    (
        ("Default Apps", "既定のアプリ"),
        &["default", "association", "file type", "デフォルト", "関連付け", "ファイルの種類"],
    ),
    (
        ("Applications", "アプリケーション"),
        &["application", "permission", "capability", "アプリ", "権限"],
    ),
];

const SYSTEM_ACTIONS: &[(&[&str], SymbolName, SystemAction)] = &[
    (&["lock", "画面ロック"], SymbolName::Lock, SystemAction::LockScreen),
    (&["sleep", "suspend", "休止"], SymbolName::Minus, SystemAction::Sleep),
    (&["restart", "reboot"], SymbolName::Refresh, SystemAction::Restart),
    (&["shutdown", "power off", "シャットダウン", "電源"], SymbolName::XCircle, SystemAction::ShutDown),
];

fn index_home_files() -> Vec<PathBuf> {
    let root = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/home"));
    index_files(root)
}

fn index_files(root: PathBuf) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![(root, 0usize)];
    let mut scanned = 0;
    'directories: while let Some((directory, depth)) = pending.pop() {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries {
            if scanned == MAX_SCANNED_ENTRIES || files.len() == MAX_INDEXED_FILES {
                break 'directories;
            }
            scanned += 1;
            let Ok(entry) = entry else { continue };
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() && depth < MAX_FILE_DEPTH {
                pending.push((entry.path(), depth + 1));
            } else if kind.is_file() {
                files.push(entry.path());
            }
        }
    }
    files.sort_by(|left, right| left.file_name().cmp(&right.file_name()));
    files
}

#[cfg(target_os = "mochios")]
fn open_file(path: &Path) {
    let content_type = match path.extension().and_then(|extension| extension.to_str()) {
        Some("json") => "application/json",
        Some("toml") => "application/toml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("md") => "text/markdown",
        _ => "text/plain",
    };
    if let Some(path) = path.to_str()
        && let Err(error) = appcore::document::open(
            path,
            content_type,
            appcore::document::AssociationRoles::VIEW,
        )
    {
        binder_error!("Spotlight could not open {path}: {error:?}");
    }
}

#[cfg(not(target_os = "mochios"))]
fn open_file(_path: &Path) {}

fn calculate(input: &str) -> Option<f64> {
    let mut parser = Calculator::new(input);
    let value = parser.expression()?;
    parser.skip_spaces();
    (parser.offset == parser.bytes.len() && value.is_finite()).then_some(value)
}

fn format_number(value: f64) -> String {
    if value.fract().abs() < f64::EPSILON {
        format!("{value:.0}")
    } else {
        let value = format!("{value:.8}");
        value
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

struct Calculator<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Calculator<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            offset: 0,
        }
    }

    fn expression(&mut self) -> Option<f64> {
        let mut value = self.term()?;
        loop {
            self.skip_spaces();
            match self.peek() {
                Some(b'+') => {
                    self.offset += 1;
                    value += self.term()?;
                }
                Some(b'-') => {
                    self.offset += 1;
                    value -= self.term()?;
                }
                _ => return Some(value),
            }
        }
    }

    fn term(&mut self) -> Option<f64> {
        let mut value = self.factor()?;
        loop {
            self.skip_spaces();
            match self.peek() {
                Some(b'*') => {
                    self.offset += 1;
                    value *= self.factor()?;
                }
                Some(b'/') => {
                    self.offset += 1;
                    let divisor = self.factor()?;
                    if divisor == 0.0 {
                        return None;
                    }
                    value /= divisor;
                }
                _ => return Some(value),
            }
        }
    }

    fn factor(&mut self) -> Option<f64> {
        self.skip_spaces();
        if self.peek() == Some(b'-') {
            self.offset += 1;
            return self.factor().map(|value| -value);
        }
        if self.peek() == Some(b'(') {
            self.offset += 1;
            let value = self.expression()?;
            self.skip_spaces();
            if self.peek() != Some(b')') {
                return None;
            }
            self.offset += 1;
            return Some(value);
        }
        let start = self.offset;
        while self
            .peek()
            .is_some_and(|byte| byte.is_ascii_digit() || byte == b'.')
        {
            self.offset += 1;
        }
        if start == self.offset {
            return None;
        }
        core::str::from_utf8(&self.bytes[start..self.offset])
            .ok()?
            .parse()
            .ok()
    }

    fn skip_spaces(&mut self) {
        while self.peek().is_some_and(|byte| byte.is_ascii_whitespace()) {
            self.offset += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.offset).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{PlatformError, SystemBarState};
    use viewkit::platform::KeyModifiers;
    use viewkit::typography::TextMeasurer;

    struct Platform;
    impl DesktopPlatform for Platform {
        fn system_bar_state(&self) -> Result<SystemBarState, PlatformError> {
            Ok(SystemBarState::default())
        }
        fn refresh(&mut self) -> Result<bool, PlatformError> {
            Ok(false)
        }
        fn perform_system_action(&self, _: SystemAction) -> Result<(), PlatformError> {
            Ok(())
        }
    }

    #[test]
    fn launcher_search_closes_and_clears_on_escape_focus_loss_and_capture_denial() {
        let state = Rc::new(RefCell::new(SpotlightState::default()));
        let layer = SpotlightLayer::new(
            Rectangle::new(),
            state.clone(),
            Rc::new(RefCell::new(Platform)), State::new(Default::default()),
            State::new(Vec::new()),
            Rc::new(RefCell::new(
                super::super::app_library::PendingAppActivation::default(),
            )),
            State::new(false),
            State::new(false),
            State::new(false),
            State::new(false),
        );
        let theme = Theme::LIGHT;
        let mut text = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut text);
        let bounds = Rect::new(0.0, 0.0, 1280.0, 800.0);
        for close in [
            ViewEvent::KeyPressed {
                key: Key::Escape,
                modifiers: KeyModifiers::default(),
            },
            ViewEvent::FocusChanged { focused: false },
            ViewEvent::KeyboardCaptureDenied,
        ] {
            layer.handle_event(
                bounds,
                &ViewEvent::KeyPressed {
                    key: Key::Space,
                    modifiers: KeyModifiers::from_bits(KeyModifiers::ALT),
                },
                &mut context,
            );
            assert!(state.borrow().open);
            assert!(matches!(state.borrow().file_index, FileIndex::Idle));
            state.borrow_mut().file_index = FileIndex::Ready(vec!["edit.txt".into()]);
            layer.handle_event(
                bounds,
                &ViewEvent::TextInput {
                    text: "Edit".into(),
                },
                &mut context,
            );
            assert_eq!(state.borrow().search.value(), "Edit");
            layer.handle_event(bounds, &close, &mut context);
            assert!(!state.borrow().open);
            assert!(matches!(state.borrow().file_index, FileIndex::Idle));
            assert!(state.borrow().search.value().is_empty());
        }
    }

    #[test]
    fn editing_the_search_does_not_read_the_application_catalog() {
        let state = Rc::new(RefCell::new(SpotlightState {
            file_index: FileIndex::Ready(Vec::new()),
            ..SpotlightState::default()
        }));
        let catalog = State::new(Vec::new());
        let layer = SpotlightLayer::new(
            Rectangle::new(), state.clone(), Rc::new(RefCell::new(Platform)), State::new(Default::default()), catalog.clone(),
            Rc::new(RefCell::new(super::super::app_library::PendingAppActivation::default())),
            State::new(false), State::new(false), State::new(false), State::new(false),
        );
        let theme = Theme::DARK;
        let mut text = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut text);
        let bounds = Rect::new(0.0, 0.0, 1280.0, 800.0);
        layer.open(&mut context);

        // A catalog update holds an exclusive borrow. Editing the search must
        // neither read the catalog nor lay out its candidates during input.
        catalog.update(|_| {
            for ch in "org.mochios.mailz".chars() {
                let key = Key::Character(ch);
                let modifiers = KeyModifiers::default();
                for event in [
                    ViewEvent::KeyPressed { key, modifiers },
                    ViewEvent::TextInput { text: ch.to_string() },
                    ViewEvent::KeyReleased { key, modifiers },
                ] {
                    layer.handle_event(bounds, &event, &mut context);
                }
            }
            layer.handle_event(bounds, &ViewEvent::Backspace, &mut context);
            assert_eq!(state.borrow().search.value(), "org.mochios.mail");
            layer.handle_event(bounds, &ViewEvent::SelectAll, &mut context);
            layer.handle_event(bounds, &ViewEvent::TextInput { text: "かな".into() }, &mut context);
            assert_eq!(state.borrow().search.value(), "かな");
        });
    }

    #[test]
    fn file_index_is_scoped_to_one_launcher_session() {
        let state = Rc::new(RefCell::new(SpotlightState::default()));
        state.borrow_mut().open = true;
        for query in ["", " a ", " ふ "] {
            state.borrow().search.set_value(query);
            SpotlightState::refresh_files(&state);
            assert!(matches!(state.borrow().file_index, FileIndex::Idle));
        }
        assert!(searches_files(" 写真 "));
        let mut current = state.borrow_mut();
        current.file_index = FileIndex::Ready(vec!["before.txt".into()]);
        current.file_index.invalidate();
        assert!(current.file_index.files().is_empty());
        current.file_index = FileIndex::Scanning {
            _notification: UiSubscription::new(|| {}).unwrap(),
            stale: false,
        };
        current.file_index.invalidate();
        current.file_index.invalidate();
        assert!(current.finish_scan(vec!["late.txt".into()]));
        assert!(matches!(current.file_index, FileIndex::Idle));
        assert!(current.file_index.files().is_empty());
    }

    #[test]
    fn application_search_responds_while_the_file_scan_is_blocked() {
        let state = Rc::new(RefCell::new(SpotlightState::default()));
        let (entered, started) = mpsc::channel();
        let (finish, waiting) = mpsc::channel();
        SpotlightState::request_file_index(&state, move || {
            entered.send(()).unwrap();
            let _ = waiting.recv();
            Vec::new()
        }).unwrap();
        started.recv_timeout(std::time::Duration::from_secs(2)).unwrap();

        let edit = AppInfo {
            name: "Edit".into(), bundle_id: "org.mochios.edit".into(), root: PathBuf::new(),
            version: String::new(), developer: String::new(), entry: String::new(),
            description: String::new(), icon: None, resources: Vec::new(),
        };
        let activation = Rc::new(RefCell::new(super::super::app_library::PendingAppActivation::default()));
        let layer = SpotlightLayer::new(
            Rectangle::new(), state.clone(), Rc::new(RefCell::new(Platform)), State::new(Default::default()),
            State::new(vec![edit]), activation.clone(),
            State::new(false), State::new(false), State::new(false), State::new(false),
        );
        let theme = Theme::LIGHT;
        let mut text = TextMeasurer::new();
        let mut context = EventContext::new(&theme, &theme.typography, &mut text);
        let bounds = Rect::new(0.0, 0.0, 1280.0, 800.0);
        layer.open(&mut context);
        assert!(state.borrow().open);
        assert!(matches!(state.borrow().file_index, FileIndex::Scanning { .. }));
        layer.handle_event(bounds, &ViewEvent::TextInput { text: "edit".into() }, &mut context);
        let result = layer.results().into_iter().next().expect("application results remain available");
        assert!(matches!(result.action, SearchAction::Application(app) if app.bundle_id == "org.mochios.edit"));
        layer.handle_event(bounds, &ViewEvent::KeyPressed {
            key: Key::Enter, modifiers: KeyModifiers::default(),
        }, &mut context);
        assert!(!state.borrow().open);
        use super::super::app_library::PendingActivationStep;
        assert!(matches!(activation.borrow_mut().advance(), PendingActivationStep::PresentClosedFrame));
        assert!(matches!(activation.borrow_mut().advance(), PendingActivationStep::Launch(app)
            if app.bundle_id == "org.mochios.edit"));
        finish.send(()).unwrap();
    }

    #[test]
    fn material_docked_results_keep_the_gap_and_rounded_hits_outside_both_surfaces() {
        let state = Rc::new(RefCell::new(SpotlightState::default()));
        let layer = SpotlightLayer::new(
            Rectangle::new(), state, Rc::new(RefCell::new(Platform)), State::new(Default::default()),
            State::new(Vec::new()),
            Rc::new(RefCell::new(super::super::app_library::PendingAppActivation::default())),
            State::new(false), State::new(false), State::new(false), State::new(false),
        );
        let theme = Theme::MATERIAL_LIGHT;
        let mut text = TextMeasurer::new();
        let mut context = MeasureContext {
            theme: &theme,
            typography: &theme.typography,
            text_measurer: &mut text,
        };
        let layout = layer.result_layout(Rect::new(0.0, 0.0, 1280.0, 800.0), &[], &mut context);
        let (results, _) = layout.docked_results.unwrap();
        let input_bottom = layout.search.origin.y + layout.search.size.height;
        assert_eq!(results.origin.y - input_bottom, 2.0);
        assert_eq!(results.size.width, layout.search.size.width);
        let center_x = results.origin.x + results.size.width / 2.0;
        let gap = Point::new(center_x, input_bottom + 1.0);
        assert!(!layout.contains_search(gap, &theme));
        assert!(!layout.contains_results(gap, &theme));
        assert!(!layout.contains_search(layout.search.origin, &theme));
        assert!(layout.contains_search(Point::new(center_x, input_bottom - 1.0), &theme));
        assert!(layout.contains_results(Point::new(center_x, results.origin.y + 1.0), &theme));
    }

    #[test]
    fn spotlight_pointer_release_requires_the_same_result_across_updates() {
        use super::super::app_library::{PendingActivationStep, PendingAppActivation};

        let app = |name: &str, id: &str| AppInfo {
            name: name.into(), bundle_id: id.into(), root: PathBuf::new(),
            version: String::new(), developer: String::new(), entry: String::new(),
            description: String::new(), icon: None, resources: Vec::new(),
        };
        let edit = app("Edit", "org.mochios.edit");
        let calculator = app("Calculator", "org.mochios.calculator");
        let state = Rc::new(RefCell::new(SpotlightState {
            open: true,
            ..SpotlightState::default()
        }));
        let apps = State::new(vec![edit.clone()]);
        let activation = Rc::new(RefCell::new(PendingAppActivation::default()));
        let layer = || SpotlightLayer::new(
            Rectangle::new(), state.clone(), Rc::new(RefCell::new(Platform)), State::new(Default::default()),
            apps.clone(), activation.clone(),
            State::new(false), State::new(false), State::new(false), State::new(false),
        );
        let theme = Theme::MATERIAL_LIGHT;
        let mut text = TextMeasurer::new();
        let mut events = EventContext::new(&theme, &theme.typography, &mut text);
        let bounds = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let before = layer();
        let results = before.results();
        let layout = before.result_layout(bounds, &results, &mut events.measure_context());
        let first = layout.rows[0].bounds;
        let position = Point::new(first.origin.x + first.size.width / 2.0,
                                  first.origin.y + first.size.height / 2.0);
        let press = ViewEvent::PointerPressed { position, button: PointerButton::Primary };
        let release = ViewEvent::PointerReleased { position, button: PointerButton::Primary };

        before.handle_event(bounds, &press, &mut events);
        apps.set(vec![calculator, edit.clone()]);
        layer().handle_event(bounds, &release, &mut events);
        assert!(state.borrow().open);
        assert!(matches!(activation.borrow_mut().advance(), PendingActivationStep::Idle));

        apps.set(vec![edit.clone()]);
        layer().handle_event(bounds, &press, &mut events);
        layer().handle_event(bounds, &release, &mut events);
        assert!(!state.borrow().open);
        assert!(matches!(activation.borrow_mut().advance(), PendingActivationStep::PresentClosedFrame));
        assert!(matches!(activation.borrow_mut().advance(), PendingActivationStep::Launch(app) if app == edit));
    }

    #[test]
    fn compact_launcher_reflows_labels_and_keeps_the_keyboard_selection_visible() {
        use viewkit::draw_command::DisplayList;

        let state = Rc::new(RefCell::new(SpotlightState {
            open: true,
            ..SpotlightState::default()
        }));
        let apps = (1..=MAX_RESULTS).map(|index| AppInfo {
            name: format!("{index} 日本語の長いアプリケーション名が最後まで読めること"),
            bundle_id: format!("org.mochios.fixture.{index}"),
            root: PathBuf::new(), version: String::new(), developer: String::new(),
            entry: String::new(), description: String::new(), icon: None, resources: Vec::new(),
        }).collect::<Vec<_>>();
        let activation = Rc::new(RefCell::new(super::super::app_library::PendingAppActivation::default()));
        let layer = SpotlightLayer::new(
            Rectangle::new(), state.clone(), Rc::new(RefCell::new(Platform)), State::new(Default::default()),
            State::new(apps), activation.clone(),
            State::new(false), State::new(false), State::new(false), State::new(false),
        ).with_language(Language::Japanese);
        let theme = Theme::LIGHT;
        let mut typography = theme.typography;
        typography.label.size *= 1.8;
        typography.label.line_height *= 1.8;
        typography.caption.size *= 1.8;
        typography.caption.line_height *= 1.8;
        let mut text = TextMeasurer::new();
        let bounds = Rect::new(0.0, 0.0, 480.0, 370.0);

        let down = ViewEvent::KeyPressed { key: Key::ArrowDown, modifiers: KeyModifiers::default() };
        let results = layer.results();
        {
            let mut event = EventContext::new(&theme, &typography, &mut text);
            let original = layer.result_layout(bounds, &results, &mut event.measure_context());
            assert!(original.rows.len() < MAX_RESULTS);
            assert!(original.rows[0].label.size.height > typography.label.line_height);
            assert!(original.rows[0].caption.size.height >= typography.caption.line_height);

            for _ in 1..MAX_RESULTS {
                assert!(matches!(layer.handle_event(bounds, &down, &mut event), EventResult::Consumed));
            }
            let end = layer.result_layout(bounds, &results, &mut event.measure_context());
            let last = end.rows.last().unwrap();
            assert_eq!(last.index, MAX_RESULTS - 1);
            assert!(last.bounds.origin.y + last.bounds.size.height <= end.viewport.origin.y + end.viewport.size.height);
            assert_eq!(end.hit(Point::new(last.bounds.origin.x + 2.0, last.bounds.origin.y + 2.0)), Some(last.index));
        }
        let mut drawing = DisplayList::new();
        let mut nodes = Vec::new();
        layer.paint(bounds, &mut PaintContext::new(&mut drawing, &theme, &typography, &mut text)
            .with_accessibility_nodes(&mut nodes));
        assert!(nodes.iter().any(|node| node.role == AccessibilityRole::Dialog && node.focus_scope
            && node.label.as_deref() == Some("検索")));
        let mut selected = nodes.iter().filter(|node| node.role == AccessibilityRole::ListItem && node.selected);
        assert_eq!(selected.next().unwrap().label.as_deref(), Some(results[MAX_RESULTS - 1].title.as_str()));
        assert!(selected.next().is_none());
        assert!(!nodes.iter().any(|node| node.role == AccessibilityRole::StaticText
            && node.label.as_deref() == Some(results[MAX_RESULTS - 1].title.as_str())));

        let mut event = EventContext::new(&theme, &typography, &mut text);
        let enter = ViewEvent::KeyPressed { key: Key::Enter, modifiers: KeyModifiers::default() };
        layer.handle_event(bounds, &enter, &mut event);
        use super::super::app_library::PendingActivationStep;
        assert!(matches!(activation.borrow_mut().advance(), PendingActivationStep::PresentClosedFrame));
        assert!(matches!(activation.borrow_mut().advance(), PendingActivationStep::Launch(app)
            if app.bundle_id == format!("org.mochios.fixture.{MAX_RESULTS}")));
    }

    #[test]
    fn calculator_respects_precedence_and_parentheses() {
        assert_eq!(calculate("2 + 3 * 4"), Some(14.0));
        assert_eq!(calculate("(2 + 3) * 4"), Some(20.0));
        assert_eq!(calculate("-8 / 2"), Some(-4.0));
        assert_eq!(calculate("1 / 0"), None);
        assert_eq!(calculate("hello"), None);
    }

    #[test]
    fn notification_center_is_distinct_from_notification_settings() {
        for query in ["notifications", "通知センター", "通知一覧"] {
            let results = build_results(query, &[], &[], Language::Japanese, SystemAction::available);
            assert!(matches!(results[0].action, SearchAction::Notifications));
        }
        let results = build_results("通知", &[], &[], Language::Japanese, SystemAction::available);
        assert!(results.iter().any(|r| matches!(r.action, SearchAction::Settings)));
    }

    #[test]
    fn searches_both_languages_and_displays_the_current_locale() {
        for query in ["文字サイズ", "ボタンの輪郭", "  TEXT SIZE  "] {
            let results = build_results(query, &[], &[], Language::Japanese, SystemAction::available);
            assert!(results.iter().any(|result|
                result.title == "アクセシビリティ"
                    && result.subtitle == "設定を開く"
                    && matches!(result.action, SearchAction::Settings)));
        }
        let english = build_results("マウス", &[], &[], Language::English, SystemAction::available);
        assert_eq!(english[0].title, "Input Settings");
        let japanese = build_results(" LOCK ", &[], &[], Language::Japanese, SystemAction::available);
        assert_eq!(japanese[0].title, "画面をロック");
        assert_eq!(japanese[0].subtitle, "システム操作");
        assert!(matches!(japanese[0].action, SearchAction::System(SystemAction::LockScreen)));
        for query in ["shutdown", "reboot", "suspend"] {
            let results = build_results(query, &[], &[], Language::English, SystemAction::available);
            assert!(!results.iter().any(|r| matches!(r.action, SearchAction::System(_))));
        }
        let restart = build_results("reboot", &[], &[], Language::English,
            |action| action == SystemAction::Restart);
        assert!(matches!(restart[0].action, SearchAction::System(SystemAction::Restart)));
        let calculation = build_results("8 + 2", &[], &[], Language::Japanese, SystemAction::available);
        assert_eq!(calculation[0].subtitle, "計算 · 8 + 2");
    }

    #[test]
    fn search_limits_results() {
        let apps = (0..12)
            .map(|index| AppInfo {
                bundle_id: format!("org.mochios.app{index}"),
                name: format!("App {index}"),
                root: PathBuf::new(),
                version: String::new(),
                developer: String::new(),
                entry: String::new(),
                description: String::new(),
                icon: None,
                resources: Vec::new(),
            })
            .collect::<Vec<_>>();
        assert_eq!(build_results("app", &apps, &[], Language::English, SystemAction::available).len(), MAX_RESULTS);
    }
}

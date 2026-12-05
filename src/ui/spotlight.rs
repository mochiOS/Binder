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
const SETTINGS_BUNDLE_ID: &str = "org.mochios.settings";

pub(crate) struct SpotlightState {
    open: bool,
    search: TextFieldInteractionState,
    selected: usize,
    ignore_next_space: bool,
    file_index: FileIndex,
}

#[derive(Default)]
enum FileIndex {
    #[default]
    Idle,
    Scanning { _notification: UiSubscription },
    Ready(Vec<PathBuf>),
}

impl FileIndex {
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
            ignore_next_space: false,
            file_index: FileIndex::default(),
        }
    }
}

impl SpotlightState {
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
                state.borrow_mut().file_index = FileIndex::Ready(files);
            }
        }).map_err(io::Error::other)?;
        let notify = subscription.notifier();
        thread::Builder::new().name("binder-spotlight-files".into()).spawn(move || {
            if send.send(scan()).is_ok() {
                notify.notify();
            }
        })?;
        state.borrow_mut().file_index = FileIndex::Scanning { _notification: subscription };
        Ok(())
    }
}

#[derive(Clone)]
enum SearchAction {
    Application(AppInfo),
    Settings,
    File(PathBuf),
    System(SystemAction),
    Calculation(String),
}

#[derive(Clone)]
struct SearchResult {
    title: String,
    subtitle: String,
    symbol: SymbolName,
    action: SearchAction,
}

pub(crate) struct SpotlightLayer<C> {
    content: C,
    state: Rc<RefCell<SpotlightState>>,
    platform: Rc<RefCell<dyn DesktopPlatform>>,
    apps: State<Vec<AppInfo>>,
    pending_activation: Rc<RefCell<super::app_library::PendingAppActivation>>,
    menu_open: State<bool>,
    control_center_open: State<bool>,
    notification_center_open: State<bool>,
    app_library_open: State<bool>,
    hovered: Cell<Option<usize>>,
    pressed: Cell<Option<usize>>,
    icon_cache: super::app_icon::AppIcons,
    language: Language,
}

impl<C: View> SpotlightLayer<C> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        content: C,
        state: Rc<RefCell<SpotlightState>>,
        platform: Rc<RefCell<dyn DesktopPlatform>>,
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
            apps,
            pending_activation,
            menu_open,
            control_center_open,
            notification_center_open,
            app_library_open,
            hovered: Cell::new(None),
            pressed: Cell::new(None),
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
            state.ignore_next_space = true;
        }
        if let Err(error) = SpotlightState::request_file_index(&self.state, index_home_files) {
            eprintln!("Spotlight file search could not start: {error}");
        }
        self.hovered.set(None);
        self.pressed.set(None);
    }

    fn close(&self, context: &mut EventContext<'_>) {
        let mut state = self.state.borrow_mut();
        if !state.open {
            return;
        }
        context.set_keyboard_capture(false);
        state.open = false;
        state.search.set_value("");
        state.search.set_focused(false);
        state.selected = 0;
        state.ignore_next_space = false;
        self.hovered.set(None);
        self.pressed.set(None);
    }

    fn results(&self) -> Vec<SearchResult> {
        let state = self.state.borrow();
        build_results(&state.search.value(), &self.apps.get(), state.file_index.files())
    }

    fn search_field(&self) -> TextField {
        TextField::with_interaction(self.state.borrow().search.clone())
            .placeholder(self.language.text(
                "Search apps, files, settings, and actions", "アプリ、ファイル、設定、操作を検索",
            ))
            .size(TextFieldSize::Large)
            .leading_symbol(SymbolName::Search)
    }

    fn panel(bounds: Rect, result_count: usize, theme: &Theme) -> Rect {
        let outside_margin = theme.spacing.extra_large;
        let width = theme
            .layout
            .content_max_width
            .min((bounds.size.width - outside_margin * 2.0).max(0.0));
        let height = theme.card.compact_padding * 2.0
            + theme.layout.large_control_height
            + theme.spacing.small
            + result_count.max(1) as f32 * theme.layout.list_row_height;
        Rect::new(
            bounds.origin.x + (bounds.size.width - width) / 2.0,
            bounds.origin.y + theme.layout.top_bar_height + theme.spacing.double_extra_large,
            width,
            height.min(
                (bounds.size.height
                    - theme.layout.top_bar_height
                    - theme.spacing.double_extra_large
                    - outside_margin)
                    .max(0.0),
            ),
        )
    }

    fn search_rect(panel: Rect, theme: &Theme) -> Rect {
        let inset = theme.card.compact_padding;
        Rect::new(
            panel.origin.x + inset,
            panel.origin.y + inset,
            (panel.size.width - inset * 2.0).max(0.0),
            theme.layout.large_control_height,
        )
    }

    fn row_rect(panel: Rect, index: usize, theme: &Theme) -> Rect {
        let inset = theme.card.compact_padding;
        Rect::new(
            panel.origin.x + inset,
            panel.origin.y
                + inset
                + theme.layout.large_control_height
                + theme.spacing.small
                + index as f32 * theme.layout.list_row_height,
            (panel.size.width - inset * 2.0).max(0.0),
            theme.layout.list_row_height,
        )
    }

    fn hit(
        &self,
        panel: Rect,
        result_count: usize,
        position: Point,
        theme: &Theme,
    ) -> Option<usize> {
        (0..result_count).find(|index| Self::row_rect(panel, *index, theme).contains(position))
    }

    fn paint_result_icon(
        &self,
        result: &SearchResult,
        bounds: Rect,
        context: &mut PaintContext<'_>,
    ) {
        if let SearchAction::Application(app) = &result.action {
            if let Some(path) = app.icon.as_deref()
                && let Some(icon) = self.icon_cache.load(path, bounds, context.scale_factor())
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
            SearchAction::Settings => {
                if let Some(app) = self
                    .apps
                    .get()
                    .into_iter()
                    .find(|app| app.bundle_id == SETTINGS_BUNDLE_ID)
                {
                    self.pending_activation.borrow_mut().queue(app);
                }
                self.close(context);
            }
            SearchAction::File(path) => {
                open_file(&path);
                self.close(context);
            }
            SearchAction::System(action) => {
                if let Err(error) = self.platform.borrow().perform_system_action(action) {
                    eprintln!("Spotlight system action failed: {error:?}");
                }
                self.close(context);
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
        let panel = Self::panel(bounds, results.len(), theme);
        Rectangle::new()
            .color(RectangleColor::Custom(theme.dialog.backdrop))
            .paint(bounds, context);
        Surface::floating().paint(panel, context);

        let search = Self::search_rect(panel, theme);
        self.search_field().paint(search, context);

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
                .paint(Self::row_rect(panel, 0, theme), context);
            return;
        }
        let selected = self
            .state
            .borrow()
            .selected
            .min(results.len().saturating_sub(1));
        for (index, result) in results.iter().enumerate() {
            let row = Self::row_rect(panel, index, theme);
            if index == selected || self.hovered.get() == Some(index) {
                Rectangle::new()
                    .color(RectangleColor::Custom(if index == selected {
                        theme.list.selected_background
                    } else {
                        theme.list.hovered_background
                    }))
                    .radius(theme.button.radius)
                    .paint(row, context);
            }
            let icon_side = theme.layout.list_leading_size;
            let icon = Rect::new(
                row.origin.x + theme.list.row_padding,
                row.origin.y + (row.size.height - icon_side) / 2.0,
                icon_side,
                icon_side,
            );
            self.paint_result_icon(result, icon, context);
            let text_x = icon.origin.x + icon.size.width + theme.spacing.medium;
            let text_width =
                (row.origin.x + row.size.width - theme.list.row_padding - text_x).max(0.0);
            let label_height = theme.typography.style(TextRole::Label).line_height;
            let caption_height = theme.typography.style(TextRole::Caption).line_height;
            let label_gap = theme.spacing.extra_small;
            let labels_height = label_height + label_gap + caption_height;
            let labels_y = row.origin.y + (row.size.height - labels_height) / 2.0;
            Text::styled(result.title.clone(), TextRole::Label)
                .color(if index == selected {
                    theme.list.selected_foreground
                } else {
                    theme.list.foreground
                })
                .paint(
                    Rect::new(text_x, labels_y, text_width, label_height),
                    context,
                );
            Text::styled(result.subtitle.clone(), TextRole::Caption)
                .color(theme.list.secondary_foreground)
                .paint(
                    Rect::new(
                        text_x,
                        labels_y + label_height + label_gap,
                        text_width,
                        caption_height,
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

        let results = self.results();
        let theme = context.theme();
        let panel = Self::panel(bounds, results.len(), theme);
        let search = Self::search_rect(panel, theme);
        let mut forward_to_search = false;
        match event {
            ViewEvent::KeyPressed {
                key: Key::Escape, ..
            } => self.close(context),
            ViewEvent::KeyPressed {
                key: Key::ArrowUp, ..
            } => {
                let mut state = self.state.borrow_mut();
                state.selected = state.selected.saturating_sub(1);
            }
            ViewEvent::KeyPressed {
                key: Key::ArrowDown,
                ..
            } => {
                let mut state = self.state.borrow_mut();
                state.selected = (state.selected + 1).min(results.len().saturating_sub(1));
            }
            ViewEvent::KeyPressed {
                key: Key::Enter, ..
            } => {
                let selected = self
                    .state
                    .borrow()
                    .selected
                    .min(results.len().saturating_sub(1));
                if let Some(result) = results.get(selected).cloned() {
                    self.activate(result, context);
                    return EventResult::Consumed;
                }
            }
            ViewEvent::TextInput { text } if text.contains(['\r', '\n']) => {
                let selected = self
                    .state
                    .borrow()
                    .selected
                    .min(results.len().saturating_sub(1));
                if let Some(result) = results.get(selected).cloned() {
                    self.activate(result, context);
                    return EventResult::Consumed;
                }
            }
            ViewEvent::TextInput { text } => {
                let mut state = self.state.borrow_mut();
                if state.ignore_next_space && text == " " {
                    state.ignore_next_space = false;
                    return EventResult::Consumed;
                }
                state.ignore_next_space = false;
                forward_to_search = true;
            }
            ViewEvent::PointerMoved { position } => {
                self.hovered
                    .set(self.hit(panel, results.len(), *position, theme));
                context.set_cursor(if self.hovered.get().is_some() {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                });
                forward_to_search = search.contains(*position);
            }
            ViewEvent::PointerPressed {
                position,
                button: PointerButton::Primary,
            } => {
                if !panel.contains_rounded(
                    Theme::current().card.radius.resolve(
                        &Theme::current().radius,
                        panel.size.width,
                        panel.size.height,
                    ),
                    *position,
                ) {
                    self.close(context);
                } else if search.contains(*position) {
                    forward_to_search = true;
                } else {
                    self.pressed
                        .set(self.hit(panel, results.len(), *position, theme));
                    if let Some(index) = self.pressed.get() {
                        self.state.borrow_mut().selected = index;
                    }
                }
            }
            ViewEvent::PointerReleased {
                position,
                button: PointerButton::Primary,
            } => {
                if search.contains(*position) {
                    forward_to_search = true;
                }
                let released = self.hit(panel, results.len(), *position, theme);
                let pressed = self.pressed.replace(None);
                if pressed.is_some()
                    && pressed == released
                    && let Some(result) = released.and_then(|index| results.get(index)).cloned()
                {
                    self.activate(result, context);
                    return EventResult::Consumed;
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
            | ViewEvent::SelectAll => forward_to_search = true,
            _ => {}
        }
        if forward_to_search {
            let interaction = self.state.borrow().search.clone();
            let previous = interaction.value();
            let _ = self.search_field().handle_event(search, event, context);
            if interaction.value() != previous {
                self.state.borrow_mut().selected = 0;
            }
        }
        context.request_redraw();
        EventResult::Consumed
    }
}

fn build_results(query: &str, apps: &[AppInfo], files: &[PathBuf]) -> Vec<SearchResult> {
    let normalized = query.trim().to_ascii_lowercase();
    let mut results = Vec::new();
    let mut matching_apps = apps
        .iter()
        .filter(|app| {
            normalized.is_empty()
                || app.name.to_ascii_lowercase().contains(&normalized)
                || app.bundle_id.to_ascii_lowercase().contains(&normalized)
        })
        .cloned()
        .collect::<Vec<_>>();
    matching_apps.sort_by_key(|app| {
        (
            !app.name.to_ascii_lowercase().starts_with(&normalized),
            app.name.clone(),
        )
    });
    results.extend(matching_apps.into_iter().map(|app| SearchResult {
        title: app.name.clone(),
        subtitle: String::from("Application"),
        symbol: SymbolName::Grid,
        action: SearchAction::Application(app),
    }));

    if !normalized.is_empty() {
        for (title, keywords) in SETTINGS_ITEMS {
            if title.to_ascii_lowercase().contains(&normalized)
                || keywords.iter().any(|keyword| keyword.contains(&normalized))
            {
                results.push(SearchResult {
                    title: (*title).to_string(),
                    subtitle: String::from("Settings"),
                    symbol: SymbolName::Settings,
                    action: SearchAction::Settings,
                });
            }
        }
        for (title, keywords, symbol, action) in SYSTEM_ACTIONS {
            if title.to_ascii_lowercase().contains(&normalized)
                || keywords.iter().any(|keyword| keyword.contains(&normalized))
            {
                results.push(SearchResult {
                    title: (*title).to_string(),
                    subtitle: String::from("System Action"),
                    symbol: *symbol,
                    action: SearchAction::System(*action),
                });
            }
        }
        if normalized.chars().count() >= 2 {
            results.extend(
                files
                    .iter()
                    .filter(|path| {
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.to_ascii_lowercase().contains(&normalized))
                    })
                    .take(4)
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
                    subtitle: format!("Calculation · {query}"),
                    symbol: SymbolName::Info,
                    action: SearchAction::Calculation(format_number(value)),
                },
            );
        }
    }
    results.truncate(MAX_RESULTS);
    results
}

const SETTINGS_ITEMS: &[(&str, &[&str])] = &[
    (
        "General Settings",
        &["device", "language", "region", "time"],
    ),
    (
        "Appearance Settings",
        &["theme", "wallpaper", "accent", "display"],
    ),
    ("Input Settings", &["keyboard", "mouse", "touchpad", "ime"]),
    (
        "Notification Settings",
        &["notification", "focus", "banner"],
    ),
    ("Security Settings", &["security", "certificate", "trust"]),
    ("Default Apps", &["default", "association", "file type"]),
    ("Applications", &["application", "permission", "capability"]),
];

const SYSTEM_ACTIONS: &[(&str, &[&str], SymbolName, SystemAction)] = &[
    (
        "Lock Screen",
        &["lock"],
        SymbolName::Lock,
        SystemAction::LockScreen,
    ),
    (
        "Sleep",
        &["sleep", "suspend"],
        SymbolName::Minus,
        SystemAction::Sleep,
    ),
    (
        "Restart",
        &["restart", "reboot"],
        SymbolName::Refresh,
        SystemAction::Restart,
    ),
    (
        "Shut Down",
        &["shutdown", "power off"],
        SymbolName::XCircle,
        SystemAction::ShutDown,
    ),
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
        eprintln!("Spotlight could not open {path}: {error:?}");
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
        fn open_system_settings(&self) -> Result<(), PlatformError> {
            Ok(())
        }
        fn perform_system_action(&self, _: SystemAction) -> Result<(), PlatformError> {
            Ok(())
        }
    }

    #[test]
    fn launcher_search_closes_and_clears_on_escape_focus_loss_and_capture_denial() {
        let state = Rc::new(RefCell::new(SpotlightState {
            file_index: FileIndex::Ready(Vec::new()),
            ..SpotlightState::default()
        }));
        let layer = SpotlightLayer::new(
            Rectangle::new(),
            state.clone(),
            Rc::new(RefCell::new(Platform)),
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
            assert!(state.borrow().search.value().is_empty());
        }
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
            Rectangle::new(), state.clone(), Rc::new(RefCell::new(Platform)),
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
    fn calculator_respects_precedence_and_parentheses() {
        assert_eq!(calculate("2 + 3 * 4"), Some(14.0));
        assert_eq!(calculate("(2 + 3) * 4"), Some(20.0));
        assert_eq!(calculate("-8 / 2"), Some(-4.0));
        assert_eq!(calculate("1 / 0"), None);
        assert_eq!(calculate("hello"), None);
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
        assert_eq!(build_results("app", &apps, &[]).len(), MAX_RESULTS);
    }
}

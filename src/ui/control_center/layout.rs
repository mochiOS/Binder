use viewkit::theme::component_metrics::tiles as ui_size;
use viewkit::theme::SpacingTokens as UiSpacing;
use super::*;
use viewkit::draw_command::DrawCommand;
pub(super) use viewkit::theme::desktop_metrics::control_center::HEADER;
const WIDTH: f32 = ui_size::COLUMNS * metrics::CONTROL_PITCH - metrics::CONTROL_GAP;
use viewkit::theme::desktop_metrics::control_center::{TRAY, TRAY_FOCUS_INSET, TRAY_ROW_HEIGHT};
use super::status_items::VOLUME;

#[derive(Default)]
pub(super) struct LayoutState {
    pub(super) editing: bool,
    pub(super) scroll: f32,
    tray_scroll: f32,
    selected: Option<String>,
    pointer: Option<Point>,
    pub(super) drag: Option<(String, bool, Point)>,
}
fn defaults() -> &'static Grid {
    static DEFAULT: std::sync::OnceLock<Grid> = std::sync::OnceLock::new();
    DEFAULT.get_or_init(|| {
        #[cfg(target_os = "mochios")]
        let text = std::fs::read_to_string("/system/control-center.conf").unwrap_or_default();
        #[cfg(not(target_os = "mochios"))]
        let text = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/system/control-center.conf"
        ));
        Grid::parse(&text).unwrap_or_default()
    })
}
pub(super) fn panel_bounds(bounds: Rect, rows: usize, editing: bool) -> Rect {
    let pad = metrics::PANEL_PADDING;
    let width = (WIDTH + if editing { TRAY } else { 0. })
        .min((bounds.size.width - PANEL_MARGIN - 3. * pad).max(0.));
    let height = (HEADER + rows as f32 * metrics::CONTROL_PITCH)
        .min((bounds.size.height - PANEL_TOP - 3. * pad).max(0.));
    Rect::new(
        bounds.origin.x + bounds.size.width - PANEL_MARGIN - pad - width,
        bounds.origin.y + PANEL_TOP + pad,
        width,
        height,
    )
}
pub(super) fn body(p: Rect) -> Rect {
    let width = p.size.width.min(WIDTH);
    Rect::new(
        p.origin.x + p.size.width - width,
        p.origin.y + HEADER,
        width,
        (p.size.height - HEADER).max(0.),
    )
}
fn rows(grid: &Grid) -> usize {
    grid.0
        .values()
        .map(|s| usize::from(s.y + s.h))
        .max()
        .unwrap_or(0)
}
fn tray(p: Rect) -> Rect {
    Rect::new(
        p.origin.x,
        p.origin.y + HEADER,
        (p.size.width - WIDTH).max(0.),
        body(p).size.height,
    )
}
fn reset(p: Rect) -> Rect {
    Rect::new(p.origin.x, p.origin.y, ui_size::TRAY_TITLE_WIDTH, ui_size::HEADER_HEIGHT)
}
impl<C: View> ControlCenterLayer<C> {
    pub(super) fn grid(&self) -> Grid {
        self.preferences
            .borrow()
            .grid
            .clone()
            .unwrap_or_else(|| defaults().clone())
    }
    pub(super) fn grid_panel(&self, bounds: Rect) -> Rect {
        let editing = self.interaction.borrow().layout.editing;
        let n = rows(&self.grid());
        panel_bounds(
            bounds,
            if editing {
                (n + 2).clamp(5, 64)
            } else {
                n.max(1)
            },
            editing,
        )
    }
    pub(super) fn slot_rect(&self, panel: Rect, s: Slot) -> Rect {
        let b = body(panel);
        let pitch = (b.size.width + metrics::CONTROL_GAP) / ui_size::COLUMNS;
        Rect::new(
            b.origin.x + f32::from(s.x) * pitch,
            b.origin.y + f32::from(s.y) * metrics::CONTROL_PITCH
                - self.interaction.borrow().layout.scroll,
            (f32::from(s.w) * pitch - metrics::CONTROL_GAP).max(0.),
            f32::from(s.h) * metrics::CONTROL_PITCH - metrics::CONTROL_GAP,
        )
    }
    pub(super) fn volume_rect(&self, p: Rect) -> Option<Rect> {
        if !status_items::volume_registered() {
            return None;
        }
        self.grid()
            .0
            .get(VOLUME)
            .map(|s| self.shown_slot(p, VOLUME, *s))
    }
    fn choices(&self, g: &Grid) -> Vec<(String, String)> {
        let mut items = self
            .items()
            .into_iter()
            .map(|i| (i.id.clone(), i.title(self.language()).to_owned()))
            .collect::<Vec<_>>();
        items.push((VOLUME.into(), self.language().text("Volume", "音量").into()));
        items.retain(|(id, _)| {
            !g.0.contains_key(id) && (id != VOLUME || status_items::volume_registered())
        });
        items
    }
    fn commit_grid(&self, g: Option<Grid>) {
        let mut prefs = self.preferences.borrow_mut();
        if !prefs.writable() {
            return;
        }
        let previous = prefs.clone();
        if let Some(ref grid) = g {
            for id in grid.0.keys() {
                if prefs.is_hidden(id)
                    && !previous
                        .grid
                        .as_ref()
                        .is_some_and(|old| old.0.contains_key(id))
                {
                    prefs.set_hidden(id, false);
                }
            }
        }
        prefs.grid = g;
        if let Err(error) = prefs.save() {
            *prefs = previous;
            binder_error!("control center: {error}");
        } else {
            let mut state = self.interaction.borrow_mut();
            state.layout.tray_scroll = 0.;
            let count = prefs.grid.as_ref().map_or_else(|| rows(defaults()), rows);
            state.layout.scroll = state
                .layout
                .scroll
                .min(count.saturating_sub(1) as f32 * metrics::CONTROL_PITCH);
        }
    }
    pub(super) fn paint_layout(&self, p: Rect, items: &[Item], c: &mut PaintContext<'_>) {
        let grid = self.grid();
        let editing = self.interaction.borrow().layout.editing;
        let b = body(p);
        if editing {
            Text::caption(self.language().text("Restore defaults", "標準に戻す"))
                .center_visible_ink(true)
                .color(c.theme.colors.accent)
                .paint(reset(p), c);
            let t = tray(p);
            c.display_list.push(DrawCommand::PushClip { rect: t });
            let offset = self.interaction.borrow().layout.tray_scroll;
            let choices = self.choices(&grid);
            if choices.is_empty() {
                Text::caption(
                    self.language()
                        .text("All controls added", "すべて追加済みです"),
                )
                .center_visible_ink(true)
                .paint(
                    Rect::new(
                        t.origin.x + ui_size::LABEL_INSET,
                        t.origin.y,
                        (t.size.width - UiSpacing::DEFAULT.medium).max(0.),
                        TRAY_ROW_HEIGHT,
                    ),
                    c,
                );
            }
            for (i, (id, label)) in choices.into_iter().enumerate() {
                if self.interaction.borrow().layout.selected.as_ref() == Some(&id) {
                    Self::paint_focus_ring(
                        Rect::new(
                            t.origin.x + UiSpacing::DEFAULT.extra_small,
                            t.origin.y + i as f32 * TRAY_ROW_HEIGHT - offset + TRAY_FOCUS_INSET,
                            (t.size.width - UiSpacing::DEFAULT.small).max(0.),
                            TRAY_ROW_HEIGHT - 2. * TRAY_FOCUS_INSET,
                        ),
                        CornerRadius::Full,
                        c,
                    );
                }
                Text::caption(label).center_visible_ink(true).paint(
                    Rect::new(
                        t.origin.x + ui_size::LABEL_INSET,
                        t.origin.y + i as f32 * TRAY_ROW_HEIGHT - offset,
                        (t.size.width - UiSpacing::DEFAULT.medium).max(0.),
                        TRAY_ROW_HEIGHT,
                    ),
                    c,
                );
            }
            c.display_list.push(DrawCommand::PopClip);
        } else {
            Text::caption(
                self.language()
                    .text("Control Center", "コントロールセンター"),
            )
            .center_visible_ink(true)
            .paint(
                Rect::new(p.origin.x + ui_size::LABEL_INSET, p.origin.y, p.size.width - ui_size::TITLE_RESERVED, ui_size::HEADER_HEIGHT),
                c,
            );
        }
        c.display_list.push(DrawCommand::PushClip { rect: b });
        if editing {
            for y in 0..(rows(&grid) + 2).clamp(5, 64) as u8 {
                for x in 0..4 {
                    let r = self.slot_rect(p, Slot { x, y, w: 1, h: 1 });
                    if r.origin.y + r.size.height <= b.origin.y
                        || r.origin.y >= b.origin.y + b.size.height
                    {
                        continue;
                    }
                    Rectangle::new()
                        .color(RectangleColor::Custom(c.theme.shell.control_hover))
                        .radius(CornerRadius::Full)
                        .paint(r, c);
                }
            }
        }
        if let Some(r) = self.volume_rect(p) {
            self.paint_volume(r, c);
        }
        for item in items {
            let r = self.shown_slot(p, &item.id, grid.0[&item.id]);
            if r.origin.y + r.size.height > b.origin.y && r.origin.y < b.origin.y + b.size.height {
                self.paint_tile(item, r, c);
            }
        }
        if editing {
            let state = self.interaction.borrow();
            if let (Some((id, resize, start)), Some(q)) = (&state.layout.drag, state.layout.pointer)
            {
                let mut preview = grid.clone();
                if b.contains(q) && self.drop_at(&mut preview, b, id, *resize, *start, q) {
                    Self::paint_focus_ring(
                        self.slot_rect(p, preview.0[id]),
                        CornerRadius::Full,
                        c,
                    );
                }
            }
            for (id, slot) in &grid.0 {
                let r = self.shown_slot(p, id, *slot);
                if r.origin.y + r.size.height <= b.origin.y
                    || r.origin.y >= b.origin.y + b.size.height
                {
                    continue;
                }
                if state.layout.selected.as_ref() == Some(id) {
                    Self::paint_focus_ring(r, CornerRadius::Full, c);
                }
                Text::caption("−")
                    .center_visible_ink(true)
                    .paint(Rect::new(r.origin.x + ui_size::REMOVE_INSET, r.origin.y, ui_size::EDIT_ICON, ui_size::EDIT_ICON), c);
                Text::caption("◢").center_visible_ink(true).paint(
                    Rect::new(
                        r.origin.x + r.size.width - ui_size::GRIP_WIDTH,
                        r.origin.y + r.size.height - ui_size::EDIT_ICON,
                        ui_size::GRIP_WIDTH,
                        ui_size::EDIT_ICON,
                    ),
                    c,
                );
            }
        }
        c.display_list.push(DrawCommand::PopClip);
    }
    fn drop_at(
        &self,
        g: &mut Grid,
        b: Rect,
        id: &str,
        resize: bool,
        start: Point,
        q: Point,
    ) -> bool {
        let pitch = (b.size.width + metrics::CONTROL_GAP) / ui_size::COLUMNS;
        let x = (q.x - b.origin.x) / pitch;
        let y =
            (q.y - b.origin.y + self.interaction.borrow().layout.scroll) / metrics::CONTROL_PITCH;
        if let Some(&s) = g.0.get(id) {
            if resize {
                let sizes: &[(u8, u8)] = if id == VOLUME {
                    &[(1, 2), (2, 1), (4, 1)]
                } else {
                    &Slot::SIZES
                };
                g.resize(id, x - f32::from(s.x), y - f32::from(s.y), sizes)
            } else {
                let col = f32::from(s.x) + ((q.x - start.x) / pitch).round();
                let row = f32::from(s.y) + ((q.y - start.y) / metrics::CONTROL_PITCH).round();
                col >= 0. && row >= 0. && g.move_to(id, col as u8, row as u8)
            }
        } else {
            g.place(
                id,
                Slot {
                    x: x as u8,
                    y: y as u8,
                    w: 1,
                    h: if id == VOLUME { 2 } else { 1 },
                },
            )
        }
    }
    fn edit_key(&self, key: Key, shift: bool, g: &mut Grid, p: Rect) {
        let choices = self.choices(g);
        let ids =
            g.0.keys()
                .chain(choices.iter().map(|(id, _)| id))
                .cloned()
                .collect::<Vec<_>>();
        if ids.is_empty() {
            return;
        }
        let current = self.interaction.borrow().layout.selected.clone();
        let index = ids.iter().position(|id| Some(id) == current.as_ref());
        if key == Key::Tab || index.is_none() {
            let next = index.map_or(0, |i| {
                if shift {
                    (i + ids.len() - 1) % ids.len()
                } else {
                    (i + 1) % ids.len()
                }
            });
            let mut state = self.interaction.borrow_mut();
            state.layout.selected = Some(ids[next].clone());
            if let Some(s) = g.0.get(&ids[next]) {
                let top = f32::from(s.y) * metrics::CONTROL_PITCH;
                let bottom = f32::from(s.y + s.h) * metrics::CONTROL_PITCH;
                state.layout.scroll = state
                    .layout
                    .scroll
                    .min(top)
                    .max(bottom - body(p).size.height);
            } else {
                let top = (next - g.0.len()) as f32 * TRAY_ROW_HEIGHT;
                state.layout.tray_scroll = state
                    .layout
                    .tray_scroll
                    .min(top)
                    .max(top + TRAY_ROW_HEIGHT - tray(p).size.height);
            }
            return;
        }
        let id = &ids[index.unwrap()];
        let changed = if let Some(&s) = g.0.get(id) {
            match key {
                Key::Delete | Key::Backspace => g.0.remove(id).is_some(),
                Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown => {
                    let (dx, dy) = match key {
                        Key::ArrowLeft => (-1, 0),
                        Key::ArrowRight => (1, 0),
                        Key::ArrowUp => (0, -1),
                        _ => (0, 1),
                    };
                    if shift {
                        let sizes: &[(u8, u8)] = if id == VOLUME {
                            &[(1, 2), (2, 1), (4, 1)]
                        } else {
                            &Slot::SIZES
                        };
                        // A single arrow can cross a missing span, e.g. 2x1 -> 4x1.
                        let next = sizes
                            .iter()
                            .copied()
                            .filter(|&(w, h)| {
                                (i16::from(w) - i16::from(s.w)) * i16::from(dx) > 0
                                    || (i16::from(h) - i16::from(s.h)) * i16::from(dy) > 0
                            })
                            .min_by_key(|&(w, h)| w.abs_diff(s.w) + h.abs_diff(s.h));
                        next.is_some_and(|(w, h)| g.place(id, Slot { w, h, ..s }))
                    } else {
                        g.move_to(
                            id,
                            s.x.saturating_add_signed(dx),
                            s.y.saturating_add_signed(dy),
                        )
                    }
                }
                _ => false,
            }
        } else if matches!(key, Key::Enter | Key::Space) {
            (0..64).any(|y| {
                (0..4).any(|x| {
                    g.place(
                        id,
                        Slot {
                            x,
                            y,
                            w: 1,
                            h: if id == VOLUME { 2 } else { 1 },
                        },
                    )
                })
            })
        } else {
            false
        };
        if changed {
            self.commit_grid(Some(g.clone()));
        }
    }
    pub(super) fn layout_event(
        &self,
        p: Rect,
        event: &ViewEvent,
        c: &mut EventContext<'_>,
    ) -> bool {
        let b = body(p);
        let t = tray(p);
        let editing = self.interaction.borrow().layout.editing;
        let mut g = self.grid();
        if let ViewEvent::Scroll {
            position, delta_y, ..
        } = event
        {
            let choices = self.choices(&g);
            let mut state = self.interaction.borrow_mut();
            let l = &mut state.layout;
            if editing && t.contains(*position) {
                l.tray_scroll = (l.tray_scroll - delta_y)
                    .clamp(0., (choices.len() as f32 * TRAY_ROW_HEIGHT - t.size.height).max(0.));
            } else {
                let n = if editing {
                    (rows(&g) + 2).clamp(5, 64)
                } else {
                    rows(&g)
                };
                l.scroll = (l.scroll - delta_y).clamp(
                    0.,
                    (n as f32 * metrics::CONTROL_PITCH - b.size.height).max(0.),
                );
            }
            c.request_redraw();
            return true;
        }
        if !editing {
            return false;
        }
        match event {
            ViewEvent::PointerMoved { position } => {
                self.interaction.borrow_mut().layout.pointer = Some(*position)
            }
            ViewEvent::PointerPressed {
                position: q,
                button: PointerButton::Primary,
            } => {
                if !self.contains_panel(p, *q) {
                    self.open.set(false);
                } else if reset(p).contains(*q) {
                    self.commit_grid(None);
                    self.interaction.borrow_mut().layout.scroll = 0.;
                } else if t.contains(*q) {
                    let i = ((q.y - t.origin.y + self.interaction.borrow().layout.tray_scroll)
                        / TRAY_ROW_HEIGHT) as usize;
                    if let Some((id, _)) = self.choices(&g).get(i) {
                        self.interaction.borrow_mut().layout.drag = Some((id.clone(), false, *q));
                    }
                } else if b.contains(*q) {
                    let target =
                        g.0.iter()
                            .find(|(id, s)| self.shown_slot(p, id, **s).contains(*q))
                            .map(|(id, s)| (id.clone(), *s));
                    if let Some((id, s)) = target {
                        let r = self.shown_slot(p, &id, s);
                        if q.x < r.origin.x + ui_size::HANDLE_TARGET && q.y < r.origin.y + ui_size::HANDLE_TARGET {
                            g.0.remove(&id);
                            self.commit_grid(Some(g));
                        } else {
                            let resize = q.x > r.origin.x + r.size.width - ui_size::HANDLE_TARGET
                                && q.y > r.origin.y + r.size.height - ui_size::HANDLE_TARGET;
                            self.interaction.borrow_mut().layout.drag = Some((id, resize, *q));
                        }
                    }
                }
            }
            ViewEvent::PointerReleased {
                position: q,
                button: PointerButton::Primary,
            } => {
                let drag = self.interaction.borrow_mut().layout.drag.take();
                if let Some((id, resize, start)) = drag.filter(|_| b.contains(*q)) {
                    let changed = self.drop_at(&mut g, b, &id, resize, start, *q);
                    if changed {
                        self.commit_grid(Some(g));
                    }
                }
            }
            ViewEvent::KeyPressed {
                key: Key::Escape, ..
            } => self.open.set(false),
            ViewEvent::KeyPressed { key, modifiers } => {
                self.edit_key(*key, modifiers.shift(), &mut g, p)
            }
            _ => {}
        }
        c.request_redraw();
        true
    }
}

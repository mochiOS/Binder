//! Retarget from the last presented frame, including when the user edits twice
//! within one animation. Scrolling is immediate and is not a layout change.
use viewkit::theme::component_metrics::damage as ui_size;
use super::*;
use viewkit::{animation::Animation, theme::Motion};

struct Frame {
    from: Rect,
    target: Rect,
    shown: Rect,
    start: Instant,
}

impl Frame {
    fn new(rect: Rect, now: Instant) -> Self {
        Self {
            from: rect,
            target: rect,
            shown: rect,
            start: now,
        }
    }

    fn sample(&mut self, target: Rect, motion: Motion, now: Instant) -> Option<Instant> {
        if self.target != target {
            self.from = self.shown;
            self.target = target;
            self.start = now;
        }
        if self.from == target || motion.duration.is_zero() {
            self.shown = target;
            self.from = target;
            return None;
        }
        let sample = Animation::new(self.start, motion.duration)
            .easing(motion.easing)
            .sample(now);
        let mix = |a: f32, b: f32| a + (b - a) * sample.progress;
        self.shown = Rect::new(
            mix(self.from.origin.x, target.origin.x),
            mix(self.from.origin.y, target.origin.y),
            mix(self.from.size.width, target.size.width).max(0.),
            mix(self.from.size.height, target.size.height).max(0.),
        );
        if sample.finished {
            self.shown = target;
            self.from = target;
        }
        sample.next_redraw_at
    }
}

#[derive(Default)]
pub(super) struct Frames {
    panel: Option<Frame>,
    slots: BTreeMap<String, Frame>,
    scroll: f32,
    bounds: Option<Rect>,
}

impl Frames {
    pub(super) fn panel(&self, target: Rect) -> Rect {
        self.panel
            .as_ref()
            .filter(|f| f.target == target)
            .map_or(target, |f| f.shown)
    }
    pub(super) fn slot(&self, id: &str, target: Rect) -> Rect {
        self.slots
            .get(id)
            .filter(|f| f.target == target)
            .map_or(target, |f| f.shown)
    }
}

impl<C: View> ControlCenterLayer<C> {
    pub(super) fn sample_layout(&self, bounds: Rect, context: &mut PaintContext<'_>) {
        let target = self.grid_panel(bounds);
        let grid = self.grid();
        let now = Instant::now();
        let motion = context.theme.motion.standard;
        let scroll = self.interaction.borrow().layout.scroll;
        let mut frames = std::mem::take(&mut self.interaction.borrow_mut().frames);
        if frames.bounds != Some(bounds) {
            frames = Frames {
                bounds: Some(bounds),
                ..Default::default()
            };
        }
        if frames.scroll != scroll {
            frames.scroll = scroll;
            frames.slots.clear();
        }
        let panel = frames.panel.get_or_insert_with(|| Frame::new(target, now));
        let old = panel.shown;
        if let Some(deadline) = panel.sample(target, motion, now) {
            context.request_redraw_in_at(old.union(target).expanded(ui_size::PANEL_MARGIN), deadline);
        }
        let shown = panel.shown;
        frames.slots.retain(|id, _| grid.0.contains_key(id));
        for (id, cell) in grid.0 {
            let r = self.slot_rect(shown, cell);
            let frame = frames.slots.entry(id).or_insert_with(|| Frame::new(r, now));
            if let Some(deadline) = frame.sample(r, motion, now) {
                context.request_redraw_in_at(shown, deadline);
            }
        }
        self.interaction.borrow_mut().frames = frames;
    }
    pub(super) fn shown_slot(&self, p: Rect, id: &str, cell: Slot) -> Rect {
        self.interaction
            .borrow()
            .frames
            .slot(id, self.slot_rect(p, cell))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retarget_starts_at_visible_position_and_reduced_motion_snaps() {
        let start = Instant::now();
        let a = Rect::new(5., 8., 60., 60.);
        let b = Rect::new(75., 8., 130., 60.);
        let mut f = Frame::new(a, start);
        let motion = Theme::LIGHT.motion.standard;
        assert!(f.sample(b, motion, start).is_some());
        let halfway = start + motion.duration / 2;
        f.sample(b, motion, halfway);
        let shown = f.shown;
        f.sample(a, motion, halfway);
        assert_eq!(f.shown, shown);
        assert!(
            f.sample(a, Theme::LIGHT.motion.reduced().standard, halfway)
                .is_none()
        );
        assert_eq!(f.shown, a);
    }
}

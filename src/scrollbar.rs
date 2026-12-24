//! Scrollbar geometry shared by the renderer (drawing) and the event loop
//! (dragging), so the thumb always lands where the pointer put it.

/// Width of the strip along a pane's right edge that grabs the pointer.
pub const HOT_ZONE_PX: f32 = 14.0;
pub const MIN_THUMB_PX: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scrollbar {
    /// Track height in pixels.
    pub height: f32,
    pub visible_rows: usize,
    pub history_rows: usize,
    /// Viewport offset into history; 0 shows the live screen.
    pub offset: usize,
}

impl Scrollbar {
    pub fn new(height: f32, visible_rows: usize, history_rows: usize, offset: usize) -> Self {
        Self {
            height: height.max(1.0),
            visible_rows: visible_rows.max(1),
            history_rows,
            offset: offset.min(history_rows),
        }
    }

    pub fn total_rows(&self) -> usize {
        self.history_rows + self.visible_rows
    }

    pub fn thumb_height(&self) -> f32 {
        let fraction = self.visible_rows as f32 / self.total_rows() as f32;
        (self.height * fraction).max(MIN_THUMB_PX).min(self.height)
    }

    fn travel(&self) -> f32 {
        (self.height - self.thumb_height()).max(0.0)
    }

    /// Distance from the track top to the thumb top.
    pub fn thumb_top(&self) -> f32 {
        if self.history_rows == 0 {
            return 0.0;
        }
        let rows_above = self.history_rows - self.offset;
        self.travel() * rows_above as f32 / self.history_rows as f32
    }

    /// The viewport offset that puts the thumb's top at `top`.
    pub fn offset_for_thumb_top(&self, top: f32) -> usize {
        let travel = self.travel();
        if self.history_rows == 0 || travel <= 0.0 || !top.is_finite() {
            return self.offset;
        }
        let fraction = (top / travel).clamp(0.0, 1.0);
        let rows_above = (fraction * self.history_rows as f32).round() as usize;
        self.history_rows - rows_above.min(self.history_rows)
    }

    pub fn thumb_contains(&self, y: f32) -> bool {
        let top = self.thumb_top();
        y >= top && y <= top + self.thumb_height()
    }

    /// Track position of a history row (`grid_row` < 0 is scrollback).
    pub fn tick_y(&self, grid_row: i64) -> f32 {
        let index = (self.history_rows as i64 + grid_row).clamp(0, self.total_rows() as i64 - 1);
        self.height * index as f32 / self.total_rows() as f32
    }
}

/// Whether a pointer at (`x`, `y`) inside a pane of the given frame is over
/// its scrollbar strip.
pub fn in_hot_zone(x: f64, pane_x: f32, pane_w: f32) -> bool {
    x >= f64::from(pane_x + pane_w - HOT_ZONE_PX) && x < f64::from(pane_x + pane_w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumb_spans_the_track_at_both_ends_of_history() {
        let live = Scrollbar::new(300.0, 30, 270, 0);
        assert_eq!(live.thumb_height(), 30.0);
        assert!((live.thumb_top() + live.thumb_height() - 300.0).abs() < 0.01);
        let top = Scrollbar::new(300.0, 30, 270, 270);
        assert_eq!(top.thumb_top(), 0.0);
    }

    #[test]
    fn no_history_means_a_full_height_thumb() {
        let bar = Scrollbar::new(200.0, 20, 0, 0);
        assert_eq!(bar.thumb_height(), 200.0);
        assert_eq!(bar.thumb_top(), 0.0);
        assert_eq!(bar.offset_for_thumb_top(50.0), 0);
    }

    #[test]
    fn thumbs_never_shrink_below_the_minimum() {
        let bar = Scrollbar::new(100.0, 10, 100_000, 0);
        assert_eq!(bar.thumb_height(), MIN_THUMB_PX);
    }

    #[test]
    fn dragging_round_trips_offsets() {
        for offset in [0usize, 1, 17, 100, 269, 270] {
            let bar = Scrollbar::new(300.0, 30, 270, offset);
            assert_eq!(
                bar.offset_for_thumb_top(bar.thumb_top()),
                offset,
                "offset {offset}"
            );
        }
    }

    #[test]
    fn dragging_clamps_to_the_ends_and_ignores_nonsense() {
        let bar = Scrollbar::new(300.0, 30, 270, 100);
        assert_eq!(bar.offset_for_thumb_top(-50.0), 270);
        assert_eq!(bar.offset_for_thumb_top(10_000.0), 0);
        assert_eq!(bar.offset_for_thumb_top(f32::NAN), 100);
    }

    #[test]
    fn thumb_hit_testing_uses_the_current_thumb() {
        let bar = Scrollbar::new(300.0, 30, 270, 0);
        assert!(bar.thumb_contains(285.0));
        assert!(!bar.thumb_contains(10.0));
    }

    #[test]
    fn ticks_map_history_rows_onto_the_track() {
        let bar = Scrollbar::new(300.0, 30, 270, 0);
        assert_eq!(bar.tick_y(-270), 0.0);
        assert!((bar.tick_y(0) - 270.0).abs() < 0.01);
        assert_eq!(bar.tick_y(-10_000), 0.0);
    }

    #[test]
    fn hot_zone_is_the_right_edge_strip() {
        assert!(in_hot_zone(595.0, 0.0, 600.0));
        assert!(!in_hot_zone(500.0, 0.0, 600.0));
        assert!(!in_hot_zone(600.0, 0.0, 600.0));
    }
}

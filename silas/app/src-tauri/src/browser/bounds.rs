/// Below this many logical pixels in either side the pane is treated as closed.
const MIN_SIDE: f64 = 48.0;

/// The Browser pane's rectangle in the main webview's CSS pixels, as the front end reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaneBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// The main webview's `innerHeight`.
    pub page_height: f64,
    pub visible: bool,
}

/// Where the bot's native webview goes, in logical pixels of the window's content area.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Placement {
    #[default]
    Hidden,
    Shown { x: f64, y: f64, width: f64, height: f64 },
}

impl PaneBounds {
    /// macOS counts the title bar as part of the content area but lays the page out below it, so page
    /// coordinates start this far down.
    #[cfg(any(target_os = "macos", test))]
    pub fn below_title_bar(self, room: Option<(f64, f64)>) -> Self {
        let inset = room.map_or(0.0, |(_, height)| height - self.page_height);
        if self.page_height > 0.0 && inset > 0.0 { Self { y: self.y + inset, ..self } } else { self }
    }

    /// Clips the pane to the window (`room` is the content area's logical size, when known) and
    /// rounds it to whole pixels; a pane that is closed, degenerate or off screen is hidden.
    pub fn placement(&self, room: Option<(f64, f64)>) -> Placement {
        let Self { x, y, width, height, visible, .. } = *self;
        if !visible || ![x, y, width, height].iter().all(|v| v.is_finite()) {
            return Placement::Hidden;
        }
        let (room_width, room_height) = room.unwrap_or((f64::INFINITY, f64::INFINITY));
        let left = x.max(0.0).round();
        let top = y.max(0.0).round();
        let right = (x + width).min(room_width).round();
        let bottom = (y + height).min(room_height).round();
        if right - left < MIN_SIDE || bottom - top < MIN_SIDE {
            return Placement::Hidden;
        }
        Placement::Shown { x: left, y: top, width: right - left, height: bottom - top }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(x: f64, y: f64, width: f64, height: f64) -> PaneBounds {
        PaneBounds { x, y, width, height, page_height: 0.0, visible: true }
    }

    #[test]
    fn a_visible_pane_is_rounded_to_whole_pixels() {
        assert_eq!(pane(612.4, 64.6, 540.2, 700.0).placement(None), Placement::Shown { x: 612.0, y: 65.0, width: 541.0, height: 700.0 });
    }

    #[test]
    fn hidden_tiny_or_broken_panes_hide_the_webview() {
        assert_eq!(PaneBounds { visible: false, ..pane(0.0, 0.0, 500.0, 500.0) }.placement(None), Placement::Hidden);
        assert_eq!(pane(10.0, 10.0, 20.0, 500.0).placement(None), Placement::Hidden);
        assert_eq!(pane(f64::NAN, 10.0, 500.0, 500.0).placement(None), Placement::Hidden);
        assert_eq!(pane(10.0, 10.0, f64::INFINITY, 500.0).placement(None), Placement::Hidden);
    }

    #[test]
    fn a_title_bar_inside_the_content_area_moves_the_pane_down() {
        let room = Some((1210.0, 790.0));
        let reported = PaneBounds { page_height: 762.0, ..pane(711.0, 64.0, 499.0, 698.0) };
        assert_eq!(reported.below_title_bar(room).placement(room), Placement::Shown { x: 711.0, y: 92.0, width: 499.0, height: 698.0 });
        let full_screen = PaneBounds { page_height: 790.0, ..reported };
        assert_eq!(full_screen.below_title_bar(room), full_screen);
        assert_eq!(pane(0.0, 64.0, 500.0, 500.0).below_title_bar(room), pane(0.0, 64.0, 500.0, 500.0));
        assert_eq!(reported.below_title_bar(None), reported);
    }

    #[test]
    fn panes_are_clipped_to_the_window() {
        assert_eq!(pane(-20.0, -5.0, 520.0, 405.0).placement(None), Placement::Shown { x: 0.0, y: 0.0, width: 500.0, height: 400.0 });
        assert_eq!(
            pane(700.0, 64.0, 600.0, 800.0).placement(Some((1210.0, 790.0))),
            Placement::Shown { x: 700.0, y: 64.0, width: 510.0, height: 726.0 }
        );
        assert_eq!(pane(1200.0, 64.0, 600.0, 800.0).placement(Some((1210.0, 790.0))), Placement::Hidden);
    }
}

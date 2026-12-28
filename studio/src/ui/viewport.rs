//! The visible part of time. Positions are instruction counts; `x` runs from
//! 0 to `width` across the plot.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub start: f64,
    pub span: f64,
}

/// Closest zoom, in instructions across the plot.
const MIN_SPAN: f64 = 8.;

/// Time shown at full zoom-out: the longest run plus room for its end label.
pub fn extent(longest: u64) -> f64 {
    (longest as f64 * 1.06).max(MIN_SPAN)
}

impl Viewport {
    pub fn all(longest: u64) -> Self {
        Self {
            start: 0.,
            span: extent(longest),
        }
    }

    /// Shows the time between two positions, in either order.
    pub fn between(a: f64, b: f64, longest: u64) -> Self {
        Self {
            start: a.min(b),
            span: (a - b).abs(),
        }
        .clamped(longest)
    }

    pub fn end(&self) -> f64 {
        self.start + self.span
    }

    pub fn x(&self, position: f64, width: f32) -> f32 {
        ((position - self.start) / self.span * f64::from(width)) as f32
    }

    pub fn at(&self, x: f32, width: f32) -> f64 {
        self.start + f64::from(x) / f64::from(width.max(1.)) * self.span
    }

    pub fn step_width(&self, width: f32) -> f32 {
        (f64::from(width) / self.span) as f32
    }

    pub fn clamped(self, longest: u64) -> Self {
        let extent = extent(longest);
        let span = self.span.clamp(MIN_SPAN, extent);
        Self {
            start: self.start.clamp(0., extent - span),
            span,
        }
    }

    /// Scales time by `factor`, keeping the position under `x` in place.
    pub fn zoomed(self, factor: f64, x: f32, width: f32, longest: u64) -> Self {
        let anchor = self.at(x, width);
        let span = (self.span * factor).clamp(MIN_SPAN, extent(longest));
        Self {
            start: anchor - (anchor - self.start) * span / self.span,
            span,
        }
        .clamped(longest)
    }

    /// Where to zoom around for a pointer at `x`: an edge of time in sight
    /// within `reach` pixels of it, such as the beginning, which is hard to point at
    /// exactly, or else the pointer itself.
    pub fn anchor(&self, x: f32, width: f32, edges: &[u64], reach: f32) -> f32 {
        let near = edges
            .iter()
            .map(|&edge| self.x(edge as f64, width))
            .filter(|edge| (0. ..=width).contains(edge) && (edge - x).abs() <= reach)
            .min_by(|a, b| (a - x).abs().total_cmp(&(b - x).abs()));
        near.unwrap_or(x)
    }

    pub fn panned(self, dx: f32, width: f32, longest: u64) -> Self {
        Self {
            start: self.start + f64::from(dx) / f64::from(width.max(1.)) * self.span,
            span: self.span,
        }
        .clamped(longest)
    }

    /// Moves no further than needed for `position` to sit clear of the edges.
    pub fn revealing(self, position: u64, longest: u64) -> Self {
        let (p, margin) = (position as f64, self.span * 0.06);
        let start = if p < self.start || p > self.end() {
            p - self.span / 2.
        } else if p < self.start + margin {
            p - margin
        } else if p > self.end() - margin {
            p + margin - self.span
        } else {
            self.start
        };
        Self { start, ..self }.clamped(longest)
    }
}

/// Distance between ruler labels: 1, 2 or 5 times a power of ten.
pub fn tick(span: f64, width: f32) -> u64 {
    let wanted = span / f64::from(width.max(1.)) * 96.;
    let mut tick = 1;
    loop {
        for scale in [1, 2, 5] {
            if (tick * scale) as f64 >= wanted {
                return tick * scale;
            }
        }
        tick *= 10;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_the_anchor_and_stays_inside_the_recording() {
        let view = Viewport::all(10_000);
        let zoomed = view.zoomed(0.1, 250., 1000., 10_000);
        assert!((view.at(250., 1000.) - zoomed.at(250., 1000.)).abs() < 1e-6);
        let mut view = zoomed;
        for _ in 0..200 {
            view = view.zoomed(0.5, 10., 1000., 10_000);
        }
        assert_eq!(view.span, MIN_SPAN);
        for _ in 0..200 {
            view = view.zoomed(2., 990., 1000., 10_000);
        }
        assert_eq!(view, Viewport::all(10_000));
    }

    #[test]
    fn zooming_near_the_beginning_keeps_it_in_place() {
        let longest = 65_000_000;
        let mut view = Viewport::all(longest);
        let edges = [0, longest];
        // A pointer a little right of where time begins.
        for _ in 0..20 {
            let x = view.anchor(20., 1000., &edges, 32.);
            view = view.zoomed(0.5, x, 1000., longest);
            assert_eq!(view.start, 0.);
        }
        assert!(view.span < 100.);
        // Elsewhere, around the pointer.
        let view = Viewport::all(longest);
        assert_eq!(view.anchor(500., 1000., &edges, 32.), 500.);
        // The nearer of two edges in reach.
        let view = Viewport {
            start: 0.,
            span: 10.,
        };
        assert_eq!(view.anchor(60., 1000., &[0, 1], 200.), 100.);
        // An edge out of sight does not draw the pointer to it.
        let view = Viewport {
            start: 2_000.,
            span: 100_000.,
        };
        assert_eq!(view.anchor(5., 1000., &[0], 32.), 5.);
    }

    #[test]
    fn a_stretch_of_time_fills_the_view() {
        let view = Viewport::between(3_000., 1_000., 10_000);
        assert_eq!((view.start, view.span), (1_000., 2_000.));
        assert_eq!(view.at(0., 800.), 1_000.);
        assert_eq!(view.at(800., 800.), 3_000.);
        // No closer than the closest zoom, and inside the recording.
        assert_eq!(Viewport::between(9_999., 9_999., 10_000).span, MIN_SPAN);
        let late = Viewport::between(10_500., 20_000., 10_000);
        assert!(late.end() <= extent(10_000));
    }

    #[test]
    fn reveal_scrolls_only_when_needed() {
        let view = Viewport {
            start: 100.,
            span: 100.,
        };
        assert_eq!(view.revealing(150, 1000), view);
        assert_eq!(view.revealing(199, 1000).start, 105.);
        assert_eq!(view.revealing(700, 1000).start, 650.);
        assert_eq!(view.revealing(0, 1000).start, 0.);
    }

    #[test]
    fn every_position_survives_the_pixel_round_trip_when_zoomed_in() {
        let view = Viewport {
            start: 1_999_897.,
            span: 56.,
        };
        for p in 1_999_900..1_999_950 {
            let x = view.x(p as f64, 900.);
            assert_eq!(view.at(x, 900.).round() as u64, p);
        }
    }

    #[test]
    fn empty_and_tiny_recordings_have_a_valid_view() {
        for longest in [0, 1, 7] {
            let view = Viewport::all(longest).zoomed(0.1, 5., 100., longest);
            assert_eq!((view.start, view.span), (0., MIN_SPAN));
        }
        assert_eq!(tick(8., 1000.), 1);
        assert_eq!(tick(10_000., 1000.), 1000);
    }
}

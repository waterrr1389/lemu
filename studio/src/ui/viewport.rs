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
pub fn extent(longest: usize) -> f64 {
    (longest as f64 * 1.06).max(MIN_SPAN)
}

impl Viewport {
    pub fn all(longest: usize) -> Self {
        Self {
            start: 0.,
            span: extent(longest),
        }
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

    pub fn clamped(self, longest: usize) -> Self {
        let extent = extent(longest);
        let span = self.span.clamp(MIN_SPAN, extent);
        Self {
            start: self.start.clamp(0., extent - span),
            span,
        }
    }

    /// Scales time by `factor`, keeping the position under `x` in place.
    pub fn zoomed(self, factor: f64, x: f32, width: f32, longest: usize) -> Self {
        let anchor = self.at(x, width);
        let span = (self.span * factor).clamp(MIN_SPAN, extent(longest));
        Self {
            start: anchor - (anchor - self.start) * span / self.span,
            span,
        }
        .clamped(longest)
    }

    pub fn panned(self, dx: f32, width: f32, longest: usize) -> Self {
        Self {
            start: self.start + f64::from(dx) / f64::from(width.max(1.)) * self.span,
            span: self.span,
        }
        .clamped(longest)
    }

    /// Moves no further than needed for `position` to sit clear of the edges.
    pub fn revealing(self, position: usize, longest: usize) -> Self {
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

    pub fn around(from: usize, to: usize, longest: usize) -> Self {
        let length = (to - from) as f64;
        Self {
            start: from as f64 - length * 0.06,
            span: length * 1.12,
        }
        .clamped(longest)
    }

    pub fn between(self, target: Self, t: f64) -> Self {
        // Interpolating the span geometrically makes zooming look uniform.
        let span = self.span * (target.span / self.span).powf(t);
        let progress = if (target.span - self.span).abs() < 1e-6 {
            t
        } else {
            (span - self.span) / (target.span - self.span)
        };
        Self {
            start: self.start + (target.start - self.start) * progress,
            span,
        }
    }
}

/// Distance between ruler labels: 1, 2 or 5 times a power of ten.
pub fn tick(span: f64, width: f32) -> usize {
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
        let longest = 2_000_000;
        let view = Viewport::around(1_999_900, 1_999_950, longest);
        for p in 1_999_900..1_999_950 {
            let x = view.x(p as f64, 900.);
            assert_eq!(view.at(x, 900.).round() as usize, p);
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

    #[test]
    fn animation_ends_on_its_target() {
        let (a, b) = (Viewport::all(5000), Viewport::around(100, 120, 5000));
        let end = a.between(b, 1.);
        assert!((end.start - b.start).abs() < 1e-6 && (end.span - b.span).abs() < 1e-6);
        let same_span = Viewport { start: 500., ..a };
        assert_eq!(a.between(same_span, 0.5).start, 250.);
    }
}

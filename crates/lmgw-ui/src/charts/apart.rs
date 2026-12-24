//! Two text labels a chart draws near each other (a line's end value and
//! its projection, two lines' end values) set apart, so neither is drawn
//! over the other: where their boxes would meet, they move up and down from
//! their middle until they are a line apart (a label's box is about 14 px
//! high at the charts' 11 px), inside the plot.

/// A label's extent: x from `left` to `right`, its baseline `y`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub left: f64,
    pub right: f64,
    pub y: f64,
}

impl Span {
    /// `text` drawn at `x` (from its start, or up to its end with `end`),
    /// baseline `y`, in a `font_px` face. The width is a generous guess
    /// (0.62 em a character: digits, which the labels are mostly, are
    /// narrower), since an SVG text cannot be measured before it is drawn.
    pub fn of(text: &str, x: f64, y: f64, end: bool, font_px: f64) -> Self {
        let w = text.chars().count() as f64 * font_px * 0.62;
        if end {
            Self {
                left: x - w,
                right: x,
                y,
            }
        } else {
            Self {
                left: x,
                right: x + w,
                y,
            }
        }
    }
}

/// The baselines for `a` and `b`: as given where the two do not meet, else
/// `line` apart around their middle (the higher one stays the higher),
/// moved together to stay between the baselines `top` and `bottom`.
pub fn apart(a: Span, b: Span, line: f64, top: f64, bottom: f64) -> (f64, f64) {
    let meet_x = a.left < b.right && b.left < a.right;
    if !meet_x || (a.y - b.y).abs() >= line {
        return (a.y, b.y);
    }
    let mid = (a.y + b.y) / 2.0;
    let (mut hi, mut lo) = (mid - line / 2.0, mid + line / 2.0);
    if hi < top {
        lo += top - hi;
        hi = top;
    }
    if lo > bottom {
        hi -= lo - bottom;
        lo = bottom;
    }
    if a.y <= b.y {
        (hi, lo)
    } else {
        (lo, hi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_that_do_not_meet_stay() {
        let a = Span::of("$3.59", 100.0, 20.0, true, 11.0);
        let b = Span::of("proj. $3.94", 300.0, 20.0, true, 10.5);
        assert_eq!(apart(a, b, 13.0, 10.0, 200.0), (20.0, 20.0));
        let c = Span::of("$3.59", 300.0, 60.0, true, 11.0);
        assert_eq!(apart(b, c, 13.0, 10.0, 200.0), (20.0, 60.0));
    }

    #[test]
    fn labels_that_meet_are_a_line_apart_inside_the_plot() {
        // Both at the top edge: the higher keeps the top, the other goes a
        // line under it.
        let last = Span::of("$3.59", 290.0, 12.0, true, 11.0);
        let proj = Span::of("proj. $3.94", 300.0, 10.0, true, 10.5);
        let (yl, yp) = apart(last, proj, 13.0, 10.0, 200.0);
        assert_eq!((yl, yp), (23.0, 10.0));
        // Two end values a few px apart mid-plot: split around the middle.
        let p95 = Span::of("3.0 s", 400.0, 100.0, false, 11.0);
        let p50 = Span::of("2.4 s", 400.0, 104.0, false, 11.0);
        assert_eq!(apart(p95, p50, 13.0, 10.0, 200.0), (95.5, 108.5));
        // At the bottom: moved up together.
        let low = |y| Span { y, ..p50 };
        assert_eq!(
            apart(low(195.0), low(199.0), 13.0, 10.0, 200.0),
            (187.0, 200.0)
        );
    }
}

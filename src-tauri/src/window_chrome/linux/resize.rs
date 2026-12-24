//! Which resize a press starts: the resize band's corners reach
//! [`HANDLE`] px along each edge, and a floating window's rounded corners
//! resize from the pixels outside their curve, as a Breeze-decorated KWin
//! window's do.
//!
//! GTK 3 would place the band's corners that way itself
//! (`decoration-resize-handle`, 20 px), but tao's own press handlers on the
//! window come first on Wayland: one starts a resize with a 5 px corner of
//! its own, the next stops the press, so GTK's never ran and a corner was the
//! band's 10 x 10 px square. The shell takes the band's presses before those
//! handlers (the window's `event` signal) and starts the resize itself.
//!
//! Measured 2026-11-25 in a nested KWin 6.8.3 (GTK 3.24.52, Breeze, scale 1),
//! a press in the band or on a corner pixel dragged 25 px outwards: Dolphin's
//! corners reach 20 px along each edge (the 20th pixel from the corner
//! resizes the corner, the 21st the edge) and out to the 10 px band, and
//! its rounded title-bar corner resizes from the pixels outside the curve
//! (the diagonal's first 4); lmgw's reached 1 px along each edge (its band's
//! square), and its corner pixels went to the page. A plain GTK 3 window with
//! the shell's frame rules and no tao reached 20 px.

use gtk::gdk::WindowEdge;

/// How far a corner reaches along each edge, in window pixels: GTK's
/// `decoration-resize-handle` default, which a Breeze-decorated window's
/// corners match.
pub(super) const HANDLE: f64 = 20.0;

/// The resize a press at `x`, `y` starts, in window pixels from the content's
/// top left, the content being `w` x `h`: outside the content (the resize
/// band; the input region ends there), the edge or corner it is in, a corner
/// reaching [`HANDLE`] px along each edge (at most half the side, as GTK's);
/// inside, only a pixel of a rounded corner (`radius`) outside its curve,
/// which resizes that corner. `resizes` says which edges resize (top, right,
/// bottom, left): a tiled edge does not, nor does a corner on one, which
/// leaves the other edge's own resize. `None` is no resize: the press is
/// the page's.
pub(super) fn edge(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    resizes: [bool; 4],
    radius: f64,
) -> Option<WindowEdge> {
    let [top, right, bottom, left] = resizes;
    let inside = x >= 0.0 && x < w && y >= 0.0 && y < h;
    let (north, south, west, east) = if inside {
        // A pixel's centre outside the corner's circle.
        let r = radius.min(w / 2.0).min(h / 2.0);
        if r <= 0.0 {
            return None;
        }
        let (px, py) = (x.floor() + 0.5, y.floor() + 0.5);
        let dx = if px < r {
            r - px
        } else if px > w - r {
            px - (w - r)
        } else {
            0.0
        };
        let dy = if py < r {
            r - py
        } else if py > h - r {
            py - (h - r)
        } else {
            0.0
        };
        if dx == 0.0 || dy == 0.0 || dx * dx + dy * dy <= r * r {
            return None;
        }
        (py < r, py > h - r, px < r, px > w - r)
    } else {
        let hx = HANDLE.min(w / 2.0);
        let hy = HANDLE.min(h / 2.0);
        let (out_n, out_s, out_w, out_e) = (y < 0.0, y >= h, x < 0.0, x >= w);
        // The side the press is outside of, and the corner's other side
        // when the press is within its reach of that one.
        (
            out_n || (!out_s && (out_w || out_e) && y < hy),
            out_s || (!out_n && (out_w || out_e) && y >= h - hy),
            out_w || (!out_e && (out_n || out_s) && x < hx),
            out_e || (!out_w && (out_n || out_s) && x >= w - hx),
        )
    };
    let (n, s, wst, e) = (north && top, south && bottom, west && left, east && right);
    // A corner whose one edge does not resize is the other edge, where the
    // press is outside that one; inside, a corner resizes only whole.
    match (n, s, wst, e) {
        (true, _, true, _) => Some(WindowEdge::NorthWest),
        (true, _, _, true) => Some(WindowEdge::NorthEast),
        (_, true, true, _) => Some(WindowEdge::SouthWest),
        (_, true, _, true) => Some(WindowEdge::SouthEast),
        _ if inside => None,
        (true, ..) if y < 0.0 => Some(WindowEdge::North),
        (_, true, ..) if y >= h => Some(WindowEdge::South),
        (_, _, true, _) if x < 0.0 => Some(WindowEdge::West),
        (.., true) if x >= w => Some(WindowEdge::East),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [bool; 4] = [true; 4];
    const R: f64 = 17.5;

    /// The press's resize on a 1400 x 900 window.
    fn at(x: f64, y: f64) -> Option<WindowEdge> {
        edge(x, y, 1400.0, 900.0, ALL, R)
    }

    #[test]
    fn the_bands_corners_reach_twenty_pixels_along_each_edge() {
        use WindowEdge as E;
        // The bottom band, 3 px out: the first 20 px from each corner.
        assert_eq!(at(1399.0, 902.0), Some(E::SouthEast));
        assert_eq!(at(1380.0, 902.0), Some(E::SouthEast));
        assert_eq!(at(1379.0, 902.0), Some(E::South));
        assert_eq!(at(19.0, 902.0), Some(E::SouthWest));
        assert_eq!(at(20.0, 902.0), Some(E::South));
        // The right band near the top.
        assert_eq!(at(1402.0, 19.0), Some(E::NorthEast));
        assert_eq!(at(1402.0, 20.0), Some(E::East));
        assert_eq!(at(-3.0, 880.0), Some(E::SouthWest));
        assert_eq!(at(-3.0, 879.0), Some(E::West));
        // The band's own corner square, out to its 10 px.
        assert_eq!(at(-10.0, -10.0), Some(E::NorthWest));
        assert_eq!(at(1409.0, 909.0), Some(E::SouthEast));
        // The middle of an edge.
        assert_eq!(at(700.0, -1.0), Some(E::North));
    }

    #[test]
    fn a_rounded_corner_resizes_from_the_pixels_outside_its_curve() {
        use WindowEdge as E;
        // Along the diagonal: the first 5 pixels (17.5 px radius).
        for d in 0..=4 {
            let d = f64::from(d);
            assert_eq!(at(d, d), Some(E::NorthWest), "{d}");
            assert_eq!(at(1399.0 - d, 899.0 - d), Some(E::SouthEast), "{d}");
        }
        assert_eq!(at(5.0, 5.0), None);
        // On the edges' straight parts and in the middle the page has it.
        assert_eq!(at(0.0, 20.0), None);
        assert_eq!(at(700.0, 0.0), None);
        assert_eq!(at(700.0, 450.0), None);
        // Square corners (tiled, maximized) have no such pixels.
        assert_eq!(edge(0.0, 0.0, 1400.0, 900.0, ALL, 0.0), None);
    }

    #[test]
    fn an_edge_that_does_not_resize_leaves_the_other_edges_own() {
        use WindowEdge as E;
        // A left half: only the right edge resizes.
        let half = [false, true, false, false];
        assert_eq!(edge(1402.0, 5.0, 1400.0, 900.0, half, 0.0), Some(E::East));
        assert_eq!(edge(1402.0, 895.0, 1400.0, 900.0, half, 0.0), Some(E::East));
        assert_eq!(edge(700.0, -1.0, 1400.0, 900.0, half, 0.0), None);
        // A bottom-right quarter: top and left resize.
        let quarter = [true, false, false, true];
        assert_eq!(
            edge(-3.0, -3.0, 700.0, 450.0, quarter, 0.0),
            Some(E::NorthWest)
        );
        assert_eq!(edge(-3.0, 445.0, 700.0, 450.0, quarter, 0.0), Some(E::West));
        assert_eq!(
            edge(695.0, -3.0, 700.0, 450.0, quarter, 0.0),
            Some(E::North)
        );
        // Maximized: nothing.
        assert_eq!(edge(-3.0, -3.0, 1400.0, 900.0, [false; 4], R), None);
    }

    #[test]
    fn a_small_window_s_corners_take_at_most_half_a_side() {
        use WindowEdge as E;
        assert_eq!(edge(14.0, -2.0, 30.0, 300.0, ALL, R), Some(E::NorthWest));
        assert_eq!(edge(15.0, -2.0, 30.0, 300.0, ALL, R), Some(E::NorthEast));
        assert_eq!(edge(-2.0, 25.0, 30.0, 300.0, ALL, R), Some(E::West));
    }
}

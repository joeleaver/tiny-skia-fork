// Paths and rects whose sides lie far outside the canvas, up to the quarter of `f32::MAX` past
// which nothing is filled (`is_too_big_for_math`), must cover exactly the pixels they would if
// those sides were only just past the canvas. Sides past `±2^31` used to saturate in the scan
// converter's integer bounds: a non-anti-aliased fill drew nothing, and an anti-aliased one
// shifted its first row past its last (a debug assertion in `scan/path.rs`'s `walk_edges`).

use tiny_skia::*;

/// Distances of a far side, from just past `i32::MAX` to just under the quarter of `f32::MAX`.
const FAR: [f32; 5] = [3e9, 1e10, 1e20, 1e30, 8e37];

/// The canvases: one painted whole, one wide enough to be drawn in tiles.
const SIZES: [(u32, u32); 2] = [(20, 20), (9000, 3)];

/// Shapes with some sides at `f` (and `-f`): the whole plane, a half plane ending mid-pixel, a
/// band, one wholly left of the canvas, and a triangle with a diagonal side.
fn shapes(f: f32) -> Vec<(&'static str, Path)> {
    let rect = |l, t, r, b| PathBuilder::from_rect(Rect::from_ltrb(l, t, r, b).unwrap());
    let mut tri = PathBuilder::new();
    tri.move_to(-f, -f);
    tri.line_to(f, f);
    tri.line_to(-f, f);
    tri.close();
    vec![
        ("plane", rect(-f, -f, f, f)),
        ("left half", rect(-f, -f, 10.5, f)),
        ("right half", rect(6.25, -f, f, f)),
        ("band", rect(-f, 1.25, f, 2.5)),
        ("outside", rect(-f, -f, -5.0, f)),
        ("triangle", tri.finish().unwrap()),
    ]
}

/// The same shapes with every far side just past the canvases.
fn near_shapes() -> Vec<(&'static str, Path)> {
    shapes(20_000.0)
}

fn transforms() -> [Transform; 2] {
    [Transform::identity(), Transform::from_translate(0.5, 0.25)]
}

fn mask_of(path: &Path, (w, h): (u32, u32), aa: bool, ts: Transform) -> Vec<u8> {
    let mut m = Mask::new(w, h).unwrap();
    m.fill_path(path, FillRule::Winding, aa, ts);
    m.data().to_vec()
}

fn paint(aa: bool) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(50, 127, 150, 200);
    paint.anti_alias = aa;
    paint
}

fn pixmap_of(path: &Path, (w, h): (u32, u32), aa: bool, ts: Transform) -> Vec<u8> {
    let mut p = Pixmap::new(w, h).unwrap();
    p.fill_path(path, &paint(aa), FillRule::Winding, ts, None);
    p.data().to_vec()
}

fn rect_of(rect: Rect, (w, h): (u32, u32), aa: bool, ts: Transform) -> Vec<u8> {
    let mut p = Pixmap::new(w, h).unwrap();
    p.fill_rect(rect, &paint(aa), ts, None);
    p.data().to_vec()
}

#[test]
fn far_sides_cover_what_near_ones_do() {
    for f in FAR {
        for ((name, far), (_, near)) in shapes(f).iter().zip(near_shapes()) {
            for size in SIZES {
                for aa in [false, true] {
                    for ts in transforms() {
                        // Moving a far point by less than its `f32` step leaves it where it was,
                        // so a translated far diagonal is another line than the near one.
                        // And the clipper cuts a diagonal in `f64`, which is exact to well under
                        // a pixel only while its points are within about `1e13` of the canvas.
                        if *name == "triangle" && (!ts.is_identity() || f > 1e13) {
                            continue;
                        }
                        let at = format!("{name} at {f:e}, {size:?}, aa {aa}, {ts:?}");
                        assert!(
                            mask_of(far, size, aa, ts) == mask_of(&near, size, aa, ts),
                            "mask: {at}"
                        );
                        assert!(
                            pixmap_of(far, size, aa, ts) == pixmap_of(&near, size, aa, ts),
                            "pixmap: {at}"
                        );
                        if *name != "triangle" {
                            assert!(
                                rect_of(far.bounds(), size, aa, ts)
                                    == rect_of(near.bounds(), size, aa, ts),
                                "fill_rect: {at}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_far_plane_covers_every_pixel() {
    // Without this, "covers what the near shape does" would pass with both drawing nothing.
    for f in FAR {
        let (_, plane) = &shapes(f)[0];
        for size in SIZES {
            for aa in [false, true] {
                let mask = mask_of(plane, size, aa, Transform::identity());
                assert!(mask.iter().all(|&a| a == 255), "{f:e} {size:?} aa {aa}");
            }
        }
    }
}

#[test]
fn past_a_quarter_of_f32_max_nothing_is_filled() {
    // The limit itself is unchanged: such paths are still refused whole.
    let (_, plane) = &shapes(f32::MAX * 0.3)[0];
    for aa in [false, true] {
        let mask = mask_of(plane, (20, 20), aa, Transform::identity());
        assert!(mask.iter().all(|&a| a == 0), "aa {aa}");
    }
}


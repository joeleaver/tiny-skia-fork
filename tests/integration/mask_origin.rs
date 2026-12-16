// A mask of any size and origin must draw exactly what a mask of the pixmap's size does
// when it holds the same coverage at the same place and 0 elsewhere.

use tiny_skia::*;

/// xorshift32: deterministic, no dependency.
pub(crate) struct Rng(pub(crate) u32);

impl Rng {
    pub(crate) fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    pub(crate) fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + (self.next() % (hi - lo) as u32) as i32
    }
}

/// A clip shape with curves and fractional edges.
pub(crate) fn clip_path(w: f32, h: f32) -> Path {
    let mut pb = PathBuilder::new();
    pb.move_to(w * 0.13 + 0.3, h * 0.21);
    pb.cubic_to(w * 0.6, -h * 0.2, w * 1.2, h * 0.4, w * 0.83, h * 0.77);
    pb.quad_to(w * 0.5, h * 1.25, w * 0.2, h * 0.86);
    pb.line_to(-w * 0.05, h * 0.5 + 0.37);
    pb.close();
    pb.push_circle(w * 0.5 + 0.25, h * 0.5 - 0.4, w.min(h) * 0.17);
    pb.finish().unwrap()
}

pub(crate) fn noise(w: u32, h: u32, seed: u32) -> Pixmap {
    let mut rng = Rng(seed);
    let mut p = Pixmap::new(w, h).unwrap();
    for px in p.pixels_mut() {
        let a = (rng.next() & 0xFF) as u8;
        let c = |v: u32| ((v & 0xFF) * u32::from(a) / 255) as u8;
        *px = PremultipliedColorU8::from_rgba(c(rng.next()), c(rng.next()), c(rng.next()), a)
            .unwrap();
    }
    p
}

/// The crop (x, y, w, h) of a full-size mask, as a full-size mask (0 outside the crop).
fn zero_outside(full: &Mask, crop: (i32, i32, u32, u32)) -> Mask {
    let (cx, cy, cw, ch) = crop;
    let mut m = full.clone();
    let w = m.width() as i32;
    for (i, v) in m.data_mut().iter_mut().enumerate() {
        let (x, y) = (i as i32 % w, i as i32 / w);
        if x < cx || y < cy || x >= cx + cw as i32 || y >= cy + ch as i32 {
            *v = 0;
        }
    }
    m
}

/// Builds the cropped mask by rasterizing the clip at its pixmap coordinates, and checks
/// that it holds exactly the full mask's coverage in its rectangle (0 outside the pixmap).
fn cropped(full: &Mask, clip: &Path, crop: (i32, i32, u32, u32), aa: bool) -> Mask {
    let (cx, cy, cw, ch) = crop;
    let mut m = Mask::new_at(cx, cy, cw, ch).unwrap();
    m.set_pixmap_size(IntSize::from_wh(full.width(), full.height()));
    m.fill_path(clip, FillRule::EvenOdd, aa, Transform::identity());
    assert_eq!(m.origin(), (cx, cy));
    for my in 0..ch as i32 {
        for mx in 0..cw as i32 {
            let (px, py) = (cx + mx, cy + my);
            let inside = px >= 0 && py >= 0 && px < full.width() as i32 && py < full.height() as i32;
            let want = if inside {
                full.data()[(py as u32 * full.width() + px as u32) as usize]
            } else {
                0
            };
            let got = m.data()[(my as u32 * cw + mx as u32) as usize];
            assert_eq!(got, want, "mask fill_path differs at {:?} for crop {:?}", (px, py), crop);
        }
    }
    m
}

pub(crate) type Draw = fn(&mut Pixmap, Option<&Mask>);

fn paint_with(blend_mode: BlendMode, anti_alias: bool) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(40, 160, 220, 190);
    paint.blend_mode = blend_mode;
    paint.anti_alias = anti_alias;
    paint
}

fn curvy(w: f32, h: f32) -> Path {
    let mut pb = PathBuilder::new();
    pb.move_to(w * 0.05, h * 0.9);
    pb.cubic_to(w * 0.2, -h * 0.3, w * 0.7, h * 1.4, w * 0.97, h * 0.07);
    pb.quad_to(w * 0.4, h * 0.45, w * 0.33, h * 0.98);
    pb.close();
    pb.finish().unwrap()
}

pub(crate) fn draws() -> Vec<(&'static str, Draw)> {
    vec![
        ("fill aa source-over", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let paint = paint_with(BlendMode::SourceOver, true);
            p.fill_path(&curvy(w, h), &paint, FillRule::Winding, Transform::identity(), m);
        }),
        ("fill aa multiply, transformed", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let paint = paint_with(BlendMode::Multiply, true);
            let ts = Transform::from_row(0.9, 0.2, -0.15, 0.85, w * 0.07, h * 0.03);
            p.fill_path(&curvy(w, h), &paint, FillRule::EvenOdd, ts, m);
        }),
        ("fill no-aa source", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let paint = paint_with(BlendMode::Source, false);
            p.fill_path(&curvy(w, h), &paint, FillRule::Winding, Transform::identity(), m);
        }),
        ("fill aa clear", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let paint = paint_with(BlendMode::Clear, true);
            p.fill_path(&curvy(w, h), &paint, FillRule::Winding, Transform::identity(), m);
        }),
        ("fill aa destination-out", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let paint = paint_with(BlendMode::DestinationOut, true);
            p.fill_path(&curvy(w, h), &paint, FillRule::Winding, Transform::identity(), m);
        }),
        ("hairline aa", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let paint = paint_with(BlendMode::SourceOver, true);
            let stroke = Stroke { width: 0.0, ..Stroke::default() };
            p.stroke_path(&curvy(w, h), &paint, &stroke, Transform::identity(), m);
        }),
        ("hairline aa thin, square caps", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let paint = paint_with(BlendMode::SourceOver, true);
            let mut pb = PathBuilder::new();
            for i in 0..12 {
                let t = i as f32 / 12.0;
                pb.move_to(w * t + 0.3, h * 0.02);
                pb.line_to(w * (1.0 - t) - 0.6, h * 0.97 + 0.2);
                pb.move_to(w * 0.01, h * t + 0.45);
                pb.line_to(w * 0.99, h * t + 0.45);
            }
            let path = pb.finish().unwrap();
            let stroke = Stroke { width: 0.6, line_cap: LineCap::Square, ..Stroke::default() };
            p.stroke_path(&path, &paint, &stroke, Transform::identity(), m);
        }),
        ("hairline no-aa", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let paint = paint_with(BlendMode::SourceOver, false);
            let stroke = Stroke { width: 0.0, ..Stroke::default() };
            p.stroke_path(&curvy(w, h), &paint, &stroke, Transform::identity(), m);
        }),
        ("thick stroke", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let paint = paint_with(BlendMode::SourceOver, true);
            let stroke = Stroke {
                width: 7.3,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            p.stroke_path(&curvy(w, h), &paint, &stroke, Transform::identity(), m);
        }),
        ("fill_rect fractional aa", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let paint = paint_with(BlendMode::SourceOver, true);
            for (x, y, rw, rh) in [
                (0.3, 0.6, w * 0.5 + 0.4, h * 0.4 + 0.3),
                (w * 0.4 + 0.5, h * 0.3 + 0.2, 0.7, h * 0.5),
                (w * 0.1 + 0.25, h * 0.7 + 0.5, w * 0.8, 0.6),
                (w * 0.6 + 0.9, h * 0.1 + 0.1, 1.4, 1.3),
                (-3.3, -2.6, w + 6.4, 4.7),
            ] {
                let r = Rect::from_xywh(x, y, rw, rh).unwrap();
                p.fill_rect(r, &paint, Transform::identity(), m);
            }
        }),
        ("fill_rect no-aa", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let paint = paint_with(BlendMode::Source, false);
            let r = Rect::from_xywh(w * 0.2 + 0.4, h * 0.15 + 0.6, w * 0.55, h * 0.6).unwrap();
            p.fill_rect(r, &paint, Transform::identity(), m);
        }),
        ("draw_pixmap transformed", |p, m| {
            let src = noise(23, 17, 7);
            let ts = Transform::from_row(2.3, 0.7, -0.9, 1.9, p.width() as f32 * 0.3, 1.5);
            let paint = PixmapPaint {
                quality: FilterQuality::Bicubic,
                ..PixmapPaint::default()
            };
            p.draw_pixmap(3, -2, src.as_ref(), &paint, ts, m);
        }),
        ("draw_pixmap plain", |p, m| {
            let src = noise(31, 29, 11);
            p.draw_pixmap(5, 4, src.as_ref(), &PixmapPaint::default(), Transform::identity(), m);
        }),
        ("linear gradient (lowp)", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let mut paint = paint_with(BlendMode::SourceOver, true);
            paint.shader = LinearGradient::new(
                Point::from_xy(0.0, 0.0),
                Point::from_xy(w, h * 0.6),
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(255, 0, 0, 255)),
                    GradientStop::new(0.4, Color::from_rgba8(0, 200, 30, 120)),
                    GradientStop::new(1.0, Color::from_rgba8(10, 20, 255, 230)),
                ],
                SpreadMode::Reflect,
                Transform::identity(),
            )
            .unwrap();
            p.fill_path(&curvy(w, h), &paint, FillRule::Winding, Transform::identity(), m);
        }),
        ("radial gradient (highp)", |p, m| {
            let (w, h) = (p.width() as f32, p.height() as f32);
            let mut paint = paint_with(BlendMode::Screen, true);
            paint.shader = RadialGradient::new(
                Point::from_xy(w * 0.4, h * 0.45),
                2.5,
                Point::from_xy(w * 0.5, h * 0.5),
                w.max(h) * 0.6,
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(255, 200, 0, 255)),
                    GradientStop::new(1.0, Color::from_rgba8(0, 20, 255, 90)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            )
            .unwrap();
            let r = Rect::from_xywh(0.5, 0.25, w - 1.0, h - 0.75).unwrap();
            p.fill_rect(r, &paint, Transform::identity(), m);
        }),
        ("fill whole pixmap", |p, m| {
            let paint = paint_with(BlendMode::SourceOver, false);
            p.fill_rect(
                Rect::from_xywh(0.0, 0.0, p.width() as f32, p.height() as f32).unwrap(),
                &paint,
                Transform::identity(),
                m,
            );
        }),
        ("apply_mask", |p, m| {
            if let Some(m) = m {
                p.apply_mask(m);
            }
        }),
    ]
}

pub(crate) fn crops(w: i32, h: i32, rng: &mut Rng) -> Vec<(i32, i32, u32, u32)> {
    let mut v = vec![
        (0, 0, w as u32, h as u32),
        (0, 0, 13, h as u32),
        (w - 13, 0, 13, h as u32),
        (0, h - 9, w as u32, 9),
        (-7, -5, 30, 25),
        (w - 11, h - 6, 40, 30),
        (-20, -20, w as u32 + 40, h as u32 + 40),
        (w / 2, h / 3, 1, 1),
        (w / 3, 0, 1, h as u32),
        (0, h / 2, w as u32, 1),
        // Entirely outside the pixmap.
        (w + 3, 0, 10, 10),
        (-30, -30, 10, 10),
        (0, h, w as u32, 5),
    ];
    for _ in 0..24 {
        let x = rng.range(-10, w);
        let y = rng.range(-10, h);
        let cw = rng.range(1, w / 2 + 12) as u32;
        let ch = rng.range(1, h / 2 + 12) as u32;
        v.push((x, y, cw, ch));
    }
    v
}

fn check(w: u32, h: u32, crops: &[(i32, i32, u32, u32)], seed: u32) {
    let clip = clip_path(w as f32, h as f32);
    for &aa in &[true, false] {
        let mut full = Mask::new(w, h).unwrap();
        full.fill_path(&clip, FillRule::EvenOdd, aa, Transform::identity());

        for &crop in crops {
            let small = cropped(&full, &clip, crop, aa);
            let reference_mask = zero_outside(&full, crop);

            for (name, draw) in draws() {
                let mut expected = noise(w, h, seed);
                draw(&mut expected, Some(&reference_mask));
                let mut actual = noise(w, h, seed);
                draw(&mut actual, Some(&small));
                assert!(
                    expected.data() == actual.data(),
                    "{} differs: {}x{}, crop {:?}, mask aa {}",
                    name,
                    w,
                    h,
                    crop,
                    aa
                );
            }
        }
    }
}

#[test]
fn cropped_mask_draws_like_full_mask() {
    let mut rng = Rng(0x9E37_79B9);
    for &(w, h) in &[(97u32, 83u32), (64, 40), (5, 3)] {
        let crops = crops(w as i32, h as i32, &mut rng);
        check(w, h, &crops, rng.next() | 1);
    }
}

// Pixmaps wider than 8191 pixels are drawn (and masks filled) in tiles.
#[test]
fn cropped_mask_draws_like_full_mask_tiled() {
    let (w, h) = (8300u32, 24u32);
    let crops = [
        (8180, 0, 30, 24),
        (8191, 3, 1, 10),
        (8000, -4, 400, 40),
        (100, 5, 50, 10),
        (8290, 20, 50, 50),
    ];
    check(w, h, &crops, 3);
}

#[test]
fn intersect_path_with_origin() {
    let (w, h) = (90u32, 70u32);
    let a = clip_path(w as f32, h as f32);
    let b = PathBuilder::from_circle(w as f32 * 0.55 + 0.3, h as f32 * 0.4, 31.7).unwrap();
    let mut full = Mask::new(w, h).unwrap();
    full.fill_path(&a, FillRule::EvenOdd, true, Transform::identity());
    full.intersect_path(&b, FillRule::Winding, true, Transform::from_scale(1.1, 0.9));

    let mut rng = Rng(77);
    for crop in crops(w as i32, h as i32, &mut rng) {
        let (cx, cy, cw, ch) = crop;
        let mut m = Mask::new_at(cx, cy, cw, ch).unwrap();
        m.set_pixmap_size(IntSize::from_wh(w, h));
        m.fill_path(&a, FillRule::EvenOdd, true, Transform::identity());
        m.intersect_path(&b, FillRule::Winding, true, Transform::from_scale(1.1, 0.9));
        for my in 0..ch as i32 {
            for mx in 0..cw as i32 {
                let (px, py) = (cx + mx, cy + my);
                let inside = px >= 0 && py >= 0 && px < w as i32 && py < h as i32;
                let want = if inside {
                    full.data()[(py as u32 * w + px as u32) as usize]
                } else {
                    0
                };
                assert_eq!(m.data()[(my as u32 * cw + mx as u32) as usize], want, "{:?}", crop);
            }
        }
    }
}

#[test]
fn origin_api() {
    let mut m = Mask::new(4, 3).unwrap();
    assert_eq!(m.origin(), (0, 0));
    assert_eq!(m.pixmap_size(), None);
    m.set_origin(-2, 5);
    assert_eq!(m.origin(), (-2, 5));
    let m = Mask::new_at(7, -1, 2, 2).unwrap();
    assert_eq!((m.origin(), m.width(), m.height()), ((7, -1), 2, 2));
}

// A mask at origin (0, 0) without a pixmap size rasterizes against its own size, as before.
#[test]
fn origin_zero_is_unchanged() {
    let clip = clip_path(50.0, 40.0);
    let mut a = Mask::new(50, 40).unwrap();
    a.fill_path(&clip, FillRule::Winding, true, Transform::identity());
    let mut b = Mask::new_at(0, 0, 50, 40).unwrap();
    b.set_pixmap_size(IntSize::from_wh(50, 40));
    b.fill_path(&clip, FillRule::Winding, true, Transform::identity());
    assert_eq!(a.data(), b.data());
}

// Pixmaps more than two tiles wide: each tile gets the path moved into it through every
// tile before it, so a mask that skips those tiles must still replay their rounding.
#[test]
fn cropped_mask_like_full_mask_past_two_tiles() {
    let (w, h) = (3 * 8191 + 700, 12u32);
    let clip = clip_path(w as f32, h as f32);
    for &aa in &[true, false] {
        let mut full = Mask::new(w, h).unwrap();
        full.fill_path(&clip, FillRule::EvenOdd, aa, Transform::identity());
        for &crop in &[
            (2 * 8191 - 3, 0, 40, 12),
            (3 * 8191 + 1, 2, 699, 9),
            (8191 * 3 / 2, -2, 8191 * 2, 20),
            (w as i32 - 5, 0, 30, 12),
        ] {
            cropped(&full, &clip, crop, aa);
        }
    }
}

/// A rectangle around `(x, y)`, `r` from it on each side, in exact `f32`s.
fn square_around(x: f32, y: f32, r: f32) -> Path {
    PathBuilder::from_rect(Rect::from_ltrb(x - r, y - r, x + r, y + r).unwrap())
}

// With no pixmap size, a far mask is filled from the tiles it lies in, not from every
// tile between the pixmap's origin and the mask's corner: (2^30 / 8191)^2 tiles here.
#[test]
fn far_origin_without_pixmap_size() {
    let at = 1 << 30;
    let mut m = Mask::new_at(at, at, 5, 4).unwrap();
    m.fill_path(&square_around(at as f32, at as f32, 1048576.0), FillRule::Winding, false, Transform::identity());
    assert!(m.data().iter().all(|&v| v == 255));
}

// A mask whose corner lies past `i32::MAX`, with no pixmap size, used to panic making a
// tile past `i32::MAX`. Its pixels past `i32::MAX` cover no pixmap pixel, so stay 0.
#[test]
fn origin_past_i32_max_without_pixmap_size() {
    let x = i32::MAX - 2;
    let mut m = Mask::new_at(x, 0, 5, 3).unwrap();
    m.fill_path(&square_around(2147483648.0, 0.0, 1048576.0), FillRule::Winding, false, Transform::identity());
    for row in m.data().chunks(5) {
        assert_eq!(row, [255, 255, 0, 0, 0]);
    }
}

// ---- Random coverage drawn through both pipelines and the pattern path ----

/// The crop of a full-size mask, as a mask of the crop's size and origin.
fn small_from(full: &Mask, crop: (i32, i32, u32, u32)) -> Mask {
    let (cx, cy, cw, ch) = crop;
    let mut m = Mask::new_at(cx, cy, cw, ch).unwrap();
    let fw = full.width() as i32;
    let fh = full.height() as i32;
    for my in 0..ch as i32 {
        for mx in 0..cw as i32 {
            let (px, py) = (cx + mx, cy + my);
            if px >= 0 && py >= 0 && px < fw && py < fh {
                m.data_mut()[(my * cw as i32 + mx) as usize] = full.data()[(py * fw + px) as usize];
            }
        }
    }
    m
}

pub(crate) type BoxedDraw = Box<dyn Fn(&mut Pixmap, Option<&Mask>)>;

/// Draws whose blend modes write where the source is transparent (`Source`, `Clear`,
/// `SourceIn`, `DestinationIn`), so a lane read as covered when it is not shows, through
/// the lowp and the highp pipeline (`force_hq_pipeline`) and the pattern path.
pub(crate) fn random_mask_draws() -> Vec<(&'static str, BoxedDraw)> {
    let mut v: Vec<(&'static str, BoxedDraw)> = Vec::new();
    let modes = [
        BlendMode::Source,
        BlendMode::Clear,
        BlendMode::SourceIn,
        BlendMode::DestinationIn,
        BlendMode::SourceOver,
        BlendMode::Xor,
    ];
    for &hq in &[false, true] {
        for &bm in &modes {
            for &aa in &[false, true] {
                let paint = move || {
                    let mut paint = paint_with(bm, aa);
                    paint.force_hq_pipeline = hq;
                    paint
                };
                v.push(("fill", Box::new(move |p: &mut Pixmap, m| {
                    let (w, h) = (p.width() as f32, p.height() as f32);
                    p.fill_path(&curvy(w, h), &paint(), FillRule::Winding, Transform::identity(), m);
                })));
                v.push(("rect", Box::new(move |p: &mut Pixmap, m| {
                    let (w, h) = (p.width() as f32, p.height() as f32);
                    let r = Rect::from_xywh(1.3, 0.7, w - 2.1, h - 1.6).unwrap();
                    p.fill_rect(r, &paint(), Transform::identity(), m);
                })));
                v.push(("hairline", Box::new(move |p: &mut Pixmap, m| {
                    let (w, h) = (p.width() as f32, p.height() as f32);
                    let s = Stroke { width: 0.5, ..Stroke::default() };
                    p.stroke_path(&curvy(w, h), &paint(), &s, Transform::identity(), m);
                })));
            }
            v.push(("pixmap", Box::new(move |p: &mut Pixmap, m| {
                let src = noise(37, 21, 5);
                let paint = PixmapPaint {
                    blend_mode: bm,
                    quality: FilterQuality::Bilinear,
                    ..PixmapPaint::default()
                };
                p.draw_pixmap(-3, 2, src.as_ref(), &paint, Transform::from_scale(1.7, 1.3), m);
            })));
        }
    }
    v
}

/// Random coverage (a quarter of it 0) cropped at `n` random places.
fn check_random_masks(w: u32, h: u32, seed: u32, n: usize) {
    let mut rng = Rng(seed);
    let mut full = Mask::new(w, h).unwrap();
    for v in full.data_mut() {
        let r = rng.next();
        *v = if r & 3 == 0 { 0 } else { (r >> 8) as u8 };
    }
    let draws = random_mask_draws();
    for _ in 0..n {
        let x = rng.range(-20, w as i32 + 5);
        let y = rng.range(-5, h as i32 + 2);
        let cw = rng.range(1, w as i32 + 30) as u32;
        let ch = rng.range(1, h as i32 + 8) as u32;
        let crop = (x, y, cw, ch);
        let small = small_from(&full, crop);
        let reference = zero_outside(&full, crop);
        for (i, (name, draw)) in draws.iter().enumerate() {
            let mut expected = noise(w, h, seed ^ 77);
            draw(&mut expected, Some(&reference));
            let mut actual = noise(w, h, seed ^ 77);
            draw(&mut actual, Some(&small));
            assert!(expected.data() == actual.data(), "{} #{} crop {:?} {}x{}", name, i, crop, w, h);
        }
    }
}

// The pipelines keep a full-size mask's chunk alignment (16 lanes lowp, 8 highp): widths
// that are not multiples of either, and crops starting at any column, catch a skip or a
// lane read on the wrong grid.
#[test]
fn random_masks_draw_like_full_mask() {
    check_random_masks(70, 9, 0x1234_5679, 150);
    check_random_masks(33, 5, 0x0bad_f00d, 150);
}

#[test]
fn random_masks_draw_like_full_mask_tiled() {
    check_random_masks(8215, 3, 0x7777_1111, 12);
}

// Masks at the ends of `i32`, with and without a pixmap size: nothing may panic.
#[test]
fn extreme_origins() {
    let mut p = Pixmap::new(40, 30).unwrap();
    let paint = paint_with(BlendMode::Source, true);
    let clip = curvy(40.0, 30.0);
    let masks = [
        (i32::MIN, i32::MIN, 5u32, 5u32),
        (i32::MAX, i32::MAX, 5, 5),
        (i32::MAX - 2, 0, 5, 5),
        (i32::MAX - 10, i32::MAX - 10, 5, 5),
        (i32::MIN, 0, u32::MAX / 2, 1),
        (-3, -3, 1, 1),
    ];
    for &(x, y, w, h) in &masks {
        for &size in &[None, IntSize::from_wh(40, 30)] {
            let mut m = Mask::new_at(x, y, w, h).unwrap();
            m.set_pixmap_size(size);
            m.fill_path(&clip, FillRule::Winding, true, Transform::identity());
            m.intersect_path(&clip, FillRule::Winding, true, Transform::identity());
            p.fill_path(&clip, &paint, FillRule::Winding, Transform::identity(), Some(&m));
            p.stroke_path(&clip, &paint, &Stroke::default(), Transform::identity(), Some(&m));
            let src = noise(5, 5, 3);
            p.draw_pixmap(0, 0, src.as_ref(), &PixmapPaint::default(), Transform::identity(), Some(&m));
            p.clone().apply_mask(&m);
        }
    }
}

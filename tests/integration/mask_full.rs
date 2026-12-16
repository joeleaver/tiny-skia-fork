// A full mask (`Mask::new_full_at`) holds no bytes and must draw exactly what a mask of the
// same rectangle filled with 255 does, and every write must give it those bytes first.

use tiny_skia::*;

use crate::mask_origin::{Rng, clip_path, crops, draws, noise, random_mask_draws};

/// The mask of `crop` holding 255 in every byte.
fn bytes_255(crop: (i32, i32, u32, u32)) -> Mask {
    let (x, y, w, h) = crop;
    let mut m = Mask::new_at(x, y, w, h).unwrap();
    m.data_mut().fill(255);
    assert!(!m.is_full());
    m
}

fn full(crop: (i32, i32, u32, u32)) -> Mask {
    let (x, y, w, h) = crop;
    let m = Mask::new_full_at(x, y, w, h).unwrap();
    assert!(m.is_full());
    assert!(m.data().is_empty(), "a full mask holds no bytes");
    m
}

fn check(w: u32, h: u32, crops: &[(i32, i32, u32, u32)], seed: u32) {
    for &crop in crops {
        let (reference, full) = (bytes_255(crop), full(crop));
        for (name, draw) in draws() {
            let mut expected = noise(w, h, seed);
            draw(&mut expected, Some(&reference));
            let mut actual = noise(w, h, seed);
            draw(&mut actual, Some(&full));
            assert!(expected.data() == actual.data(), "{name} differs: {w}x{h}, crop {crop:?}");
        }
        for (i, (name, draw)) in random_mask_draws().iter().enumerate() {
            let mut expected = noise(w, h, seed ^ 77);
            draw(&mut expected, Some(&reference));
            let mut actual = noise(w, h, seed ^ 77);
            draw(&mut actual, Some(&full));
            assert!(expected.data() == actual.data(), "{name} #{i} crop {crop:?} {w}x{h}");
        }
        assert!(full.is_full(), "drawing through a full mask leaves it full");
    }
}

#[test]
fn full_mask_draws_like_mask_of_255() {
    let mut rng = Rng(0x5151_2027);
    for &(w, h) in &[(97u32, 83u32), (70, 9), (33, 5), (5, 3)] {
        let crops = crops(w as i32, h as i32, &mut rng);
        check(w, h, &crops, rng.next() | 1);
    }
}

// Pixmaps wider than 8191 pixels are drawn in tiles.
#[test]
fn full_mask_draws_like_mask_of_255_tiled() {
    let crops = [(8180, 0, 30, 24), (8191, 3, 1, 10), (8000, -4, 400, 40), (100, 5, 50, 10)];
    check(8300, 24, &crops, 3);
}

#[test]
fn writes_give_a_full_mask_its_bytes() {
    let crop = (3, -2, 17, 11);
    let size = IntSize::from_wh(40, 30);
    let clip = clip_path(40.0, 30.0);

    let mut m = full(crop);
    assert_eq!(m.data_mut().len(), 17 * 11);
    assert!(!m.is_full() && m.data().iter().all(|&c| c == 255));

    assert_eq!(full(crop).take(), vec![255; 17 * 11]);

    let mut m = full(crop);
    m.clear();
    assert!(!m.is_full() && m.data() == &[0; 17 * 11][..]);

    let mut m = full(crop);
    m.invert();
    assert!(!m.is_full() && m.data() == &[0; 17 * 11][..]);

    // fill_path draws on top of 255: still 255 everywhere.
    let mut m = full(crop);
    m.set_pixmap_size(size);
    m.fill_path(&clip, FillRule::EvenOdd, true, Transform::identity());
    assert_eq!(m, bytes_255(crop).tap_size(size));

    // intersect_path of 255 with the path is the path.
    for aa in [true, false] {
        let mut m = full(crop);
        m.set_pixmap_size(size);
        m.intersect_path(&clip, FillRule::EvenOdd, aa, Transform::identity());
        let mut want = bytes_255(crop);
        want.set_pixmap_size(size);
        want.intersect_path(&clip, FillRule::EvenOdd, aa, Transform::identity());
        assert!(!m.is_full());
        assert_eq!(m.data(), want.data());
    }
}

#[test]
fn equality_is_by_coverage() {
    let crop = (1, 2, 6, 4);
    assert_eq!(full(crop), full(crop));
    assert_eq!(full(crop), bytes_255(crop));
    assert_eq!(bytes_255(crop), full(crop));
    let mut not = bytes_255(crop);
    not.data_mut()[5] = 254;
    assert_ne!(full(crop), not);
    assert_ne!(full(crop), full((1, 2, 6, 5)));
    assert_ne!(full(crop), full((0, 2, 6, 4)));
}

#[test]
fn full_mask_png_holds_255() {
    let png = full((0, 0, 4, 3)).encode_png().unwrap();
    let back = Mask::decode_png(&png).unwrap();
    assert_eq!(back.data(), &[255; 12][..]);
}

trait TapSize {
    fn tap_size(self, size: Option<IntSize>) -> Self;
}

impl TapSize for Mask {
    fn tap_size(mut self, size: Option<IntSize>) -> Self {
        self.set_pixmap_size(size);
        self
    }
}

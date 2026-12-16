// Copyright 2011 The Android Open Source Project
// Copyright 2020 Yevhenii Reizner
//
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

pub mod hairline;
pub mod hairline_aa;
pub mod path;
pub mod path_aa;

use crate::{IntRect, Rect};

use crate::blitter::Blitter;
use crate::geom::{IntRectExt, ScreenIntRect};

/// `bounds` cut to `clip` grown by a pixel on each side, or `None` when they lie wholly outside it.
///
/// The scan converters round a path's bounds to `i32`, take their width and height, and shift
/// their rows up when supersampling. Bounds past about `±2^31` (`2^29` when supersampling)
/// saturate or overflow in that integer math, which used to fill nothing at all or wrap the first
/// row past the last one (a debug assertion in `walk_edges`). Nothing is ever drawn outside the
/// clip, and the pixel outside it on each side keeps every rounding at the clip's edge as it was,
/// so the cut bounds cover exactly the pixels the whole ones would: a path is still "inside the
/// clip" only if it was, and a path that crosses an edge still reaches one pixel past it, where
/// the rows and spans are clamped to the clip as before.
pub(crate) fn bounds_near_clip(bounds: &Rect, clip: &ScreenIntRect) -> Option<Rect> {
    // A pixel past each side, rounded outward: exact for every clip the tiler makes (at most
    // 8191 on a side), and never inside the clip for any other.
    let left = f32_at_most(f64::from(clip.x()) - 1.0);
    let top = f32_at_most(f64::from(clip.y()) - 1.0);
    let right = f32_at_least(f64::from(clip.right()) + 1.0);
    let bottom = f32_at_least(f64::from(clip.bottom()) + 1.0);

    Rect::from_ltrb(
        bounds.left().max(left),
        bounds.top().max(top),
        bounds.right().min(right),
        bounds.bottom().min(bottom),
    )
}

/// The nearest `f32` at most `v`, for `v` in `-1.0..=2^32`.
fn f32_at_most(v: f64) -> f32 {
    let f = v as f32;
    if f64::from(f) > v {
        // Only a `v` past `2^24` rounds, so `f` is positive and its next value down is one
        // step of its bits down.
        f32::from_bits(f.to_bits() - 1)
    } else {
        f
    }
}

/// The nearest `f32` at least `v`, for `v` in `1.0..=2^32`.
fn f32_at_least(v: f64) -> f32 {
    let f = v as f32;
    if f64::from(f) < v {
        f32::from_bits(f.to_bits() + 1)
    } else {
        f
    }
}

pub fn fill_rect(rect: &Rect, clip: &ScreenIntRect, blitter: &mut dyn Blitter) {
    let rect = match bounds_near_clip(rect, clip) {
        Some(v) => v,
        None => return, // everything was clipped out
    };

    if let Some(rect) = rect.round() {
        fill_int_rect(&rect, clip, blitter);
    }
}

fn fill_int_rect(rect: &IntRect, clip: &ScreenIntRect, blitter: &mut dyn Blitter) {
    let rect = match rect.intersect(&clip.to_int_rect()) {
        Some(v) => v,
        None => return, // everything was clipped out
    };

    let rect = match rect.to_screen_int_rect() {
        Some(v) => v,
        None => return,
    };

    blitter.blit_rect(&rect);
}

pub fn fill_rect_aa(rect: &Rect, clip: &ScreenIntRect, blitter: &mut dyn Blitter) {
    hairline_aa::fill_rect(rect, clip, blitter);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_near_clip_stay_outside_any_clip() {
        // A clip past `2^24` has sides `f32` cannot hold, and a pixel past one must still be
        // outside it, or a path cut to it would count as inside the clip.
        for &(x, w) in &[
            (0, 20),
            (0, 8191),
            (16_777_215, 3),
            (16_777_217, 1),
            (2_000_000_001, 7),
            (2_000_000_101, 7),
        ] {
            let clip = ScreenIntRect::from_xywh(x, x, w, w).unwrap();
            let far = Rect::from_ltrb(-1e30, -1e30, 1e30, 1e30).unwrap();
            let cut = bounds_near_clip(&far, &clip).unwrap();
            assert!(
                f64::from(cut.left()) <= f64::from(clip.x()) - 1.0,
                "{x} {w}"
            );
            assert!(f64::from(cut.top()) <= f64::from(clip.y()) - 1.0, "{x} {w}");
            assert!(
                f64::from(cut.right()) >= f64::from(clip.right()) + 1.0,
                "{x} {w}"
            );
            assert!(
                f64::from(cut.bottom()) >= f64::from(clip.bottom()) + 1.0,
                "{x} {w}"
            );
        }
    }
}

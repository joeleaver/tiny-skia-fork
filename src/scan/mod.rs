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
    // Each side of a clip is an integer at most `i32::MAX`, so a side and a pixel past it are
    // exact enough in `f32` for any clip a pixmap or mask can have.
    let left = clip.x() as f32 - 1.0;
    let top = clip.y() as f32 - 1.0;
    let right = clip.right() as f32 + 1.0;
    let bottom = clip.bottom() as f32 + 1.0;

    Rect::from_ltrb(
        bounds.left().max(left),
        bounds.top().max(top),
        bounds.right().min(right),
        bounds.bottom().min(bottom),
    )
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

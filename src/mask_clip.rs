// Copyright 2026 the tiny-skia fork authors
//
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! Masks smaller than the pixmap they clip.
//!
//! A [`Mask`](crate::Mask) has an origin and may be any size; its coverage outside its own
//! rectangle is 0. Scan conversion always runs against the whole pixmap (or the same tiles
//! of it), because chopping a path at a different clip rectangle changes anti-aliasing.
//!
//! - **Drawing through a mask** (`PixmapMut::fill_path` and the rest) does not trim spans.
//!   The raster pipeline processes a span in chunks of 8 or 16 pixels counted from the
//!   span's start, and for some blend modes (`Source`, `Clear`, ...) a pixel of mask
//!   coverage 0 is left alone only when its whole chunk has coverage 0. To give the same
//!   bytes as a full-size mask, the pipeline itself skips the rows and chunks that lie
//!   wholly outside the mask and reads coverage 0 for the lanes of a kept chunk that do
//!   (`pipeline::MaskCtx::bounds`). [`resolve_mask`] skips a target the mask misses.
//! - **Rasterizing into a mask** (`Mask::fill_path`) goes through [`MaskClipBlitter`],
//!   which drops whatever lies outside the mask's rectangle and shifts the rest into the
//!   mask's own coordinates. The mask blitter's pipelines compute each pixel on its own
//!   lane with no chunk-wide shortcut, so a trimmed span writes the same bytes there.

use alloc::vec::Vec;
use core::convert::TryFrom;
use core::num::NonZeroU16;

use crate::alpha_runs::AlphaRun;
use crate::blitter::{Blitter, Mask};
use crate::color::AlphaU8;
use crate::geom::ScreenIntRect;
use crate::mask::SubMaskRef;
use crate::LengthU32;

pub struct MaskClipBlitter<'a> {
    inner: &'a mut dyn Blitter,
    // The kept rectangle, in the incoming coordinates: `[left, right) x [top, bottom)`.
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
    // Subtracted from every coordinate passed to `inner`. Never more than `left`/`top`.
    dx: u32,
    dy: u32,
    // Scratch for `blit_anti_h` when a span is cut: one run, `runs[0]` and `runs[len]`.
    runs: Vec<AlphaRun>,
}

impl<'a> MaskClipBlitter<'a> {
    /// Keeps `rect` and passes it on shifted by `-(dx, dy)`.
    ///
    /// `dx <= rect.left()` and `dy <= rect.top()`.
    pub fn new(inner: &'a mut dyn Blitter, rect: ScreenIntRect, dx: u32, dy: u32) -> Self {
        debug_assert!(dx <= rect.left() && dy <= rect.top());
        MaskClipBlitter {
            inner,
            left: rect.left(),
            top: rect.top(),
            right: rect.right(),
            bottom: rect.bottom(),
            dx,
            dy,
            runs: Vec::new(),
        }
    }

    #[inline]
    fn row_in(&self, y: u32) -> bool {
        y >= self.top && y < self.bottom
    }

    /// `[x, x + width)` cut to the kept columns, as `(start, width)`.
    #[inline]
    fn cut_h(&self, x: u32, width: u32) -> Option<(u32, LengthU32)> {
        let start = x.max(self.left);
        let end = x.saturating_add(width).min(self.right);
        LengthU32::new(end.checked_sub(start)?).map(|w| (start, w))
    }

    /// `[y, y + height)` cut to the kept rows, as `(start, height)`.
    #[inline]
    fn cut_v(&self, y: u32, height: u32) -> Option<(u32, LengthU32)> {
        let start = y.max(self.top);
        let end = y.saturating_add(height).min(self.bottom);
        LengthU32::new(end.checked_sub(start)?).map(|h| (start, h))
    }

    /// A rectangle cut to the kept rectangle (not yet shifted).
    fn cut_rect(&self, r: &ScreenIntRect) -> Option<ScreenIntRect> {
        let (x, w) = self.cut_h(r.x(), r.width())?;
        let (y, h) = self.cut_v(r.y(), r.height())?;
        ScreenIntRect::from_xywh(x, y, w.get(), h.get())
    }

    #[inline]
    fn shift_rect(&self, r: &ScreenIntRect) -> ScreenIntRect {
        // Cannot fail: the rectangle only moves towards the origin.
        ScreenIntRect::from_xywh(r.x() - self.dx, r.y() - self.dy, r.width(), r.height()).unwrap()
    }

    /// Passes on a one-pixel-wide `rect` (already cut) of coverage `value`.
    fn blit_column(&mut self, rect: ScreenIntRect, value: AlphaU8) {
        let bounds = self.shift_rect(&rect);
        let one = Mask {
            image: [value, value],
            bounds,
            row_bytes: 0,
        };
        self.inner.blit_mask(&one, &bounds);
    }

    /// Passes on one run of `width` pixels of `alpha` as `inner.blit_anti_h` would see
    /// it inside a longer span: the real blitter treats every run on its own.
    fn blit_one_run(&mut self, x: u32, y: u32, width: LengthU32, alpha: AlphaU8) {
        // A run never exceeds the span it came from, which was at most `u16::MAX` wide.
        let len = width.get() as usize;
        let n = match u16::try_from(width.get()).ok().and_then(NonZeroU16::new) {
            Some(n) => n,
            None => return,
        };
        if self.runs.len() < len + 1 {
            self.runs.resize(len + 1, None);
        }
        self.runs[0] = Some(n);
        self.runs[len] = None;
        let mut aa = [alpha, 0];
        self.inner
            .blit_anti_h(x - self.dx, y - self.dy, &mut aa, &mut self.runs[..len + 1]);
    }
}

impl Blitter for MaskClipBlitter<'_> {
    fn blit_h(&mut self, x: u32, y: u32, width: LengthU32) {
        if !self.row_in(y) {
            return;
        }
        if let Some((x, w)) = self.cut_h(x, width.get()) {
            self.inner.blit_h(x - self.dx, y - self.dy, w);
        }
    }

    fn blit_anti_h(&mut self, x: u32, y: u32, aa: &mut [AlphaU8], runs: &mut [AlphaRun]) {
        if !self.row_in(y) {
            return;
        }

        // The span's total width, to see whether it needs cutting at all.
        let mut total = 0usize;
        while let Some(run) = runs[total] {
            total += usize::from(run.get());
        }
        let span_end = x as usize + total;
        if x >= self.left && span_end <= self.right as usize {
            self.inner.blit_anti_h(x - self.dx, y - self.dy, aa, runs);
            return;
        }

        let mut offset = 0usize;
        while let Some(run) = runs[offset] {
            let n = u32::from(run.get());
            let alpha = aa[offset];
            let run_x = x + offset as u32;
            if alpha != 0 {
                if let Some((cx, cw)) = self.cut_h(run_x, n) {
                    self.blit_one_run(cx, y, cw, alpha);
                }
            }
            offset += n as usize;
        }
    }

    fn blit_v(&mut self, x: u32, y: u32, height: LengthU32, alpha: AlphaU8) {
        if x < self.left || x >= self.right {
            return;
        }
        if let Some((y, h)) = self.cut_v(y, height.get()) {
            self.inner.blit_v(x - self.dx, y - self.dy, h, alpha);
        }
    }

    fn blit_anti_h2(&mut self, x: u32, y: u32, alpha0: AlphaU8, alpha1: AlphaU8) {
        let bounds = ScreenIntRect::from_xywh(x, y, 2, 1).unwrap();
        let mask = Mask {
            image: [alpha0, alpha1],
            bounds,
            row_bytes: 2,
        };
        self.blit_mask(&mask, &bounds);
    }

    fn blit_anti_v2(&mut self, x: u32, y: u32, alpha0: AlphaU8, alpha1: AlphaU8) {
        let bounds = ScreenIntRect::from_xywh(x, y, 1, 2).unwrap();
        let mask = Mask {
            image: [alpha0, alpha1],
            bounds,
            row_bytes: 1,
        };
        self.blit_mask(&mask, &bounds);
    }

    fn blit_rect(&mut self, rect: &ScreenIntRect) {
        if let Some(r) = self.cut_rect(rect) {
            let r = self.shift_rect(&r);
            self.inner.blit_rect(&r);
        }
    }

    fn blit_mask(&mut self, mask: &Mask, clip: &ScreenIntRect) {
        let cut = match self.cut_rect(clip) {
            Some(v) => v,
            None => return,
        };

        if cut == *clip && self.cut_rect(&mask.bounds) == Some(mask.bounds) {
            // Wholly inside: only shift.
            let shifted = Mask {
                image: mask.image,
                bounds: self.shift_rect(&mask.bounds),
                row_bytes: mask.row_bytes,
            };
            self.inner.blit_mask(&shifted, &self.shift_rect(clip));
            return;
        }

        // Cut. The masks blitters make are at most two pixels (`image: [u8; 2]`).
        // `row_bytes == 0` repeats one column down every row (`blit_v`): pass on the rows
        // that remain. Otherwise pass on each remaining pixel as a one-pixel mask; the
        // pipeline computes every pixel on its own lane, so the bytes are the same.
        if mask.row_bytes == 0 {
            let value = mask.image[(cut.x() - mask.bounds.x()) as usize];
            self.blit_column(cut, value);
            return;
        }
        for y in cut.top()..cut.bottom() {
            for x in cut.left()..cut.right() {
                let row = (y - mask.bounds.y()) as usize;
                let col = (x - mask.bounds.x()) as usize;
                let value = mask.image[row * mask.row_bytes as usize + col];
                let pixel = ScreenIntRect::from_xywh(x, y, 1, 1).unwrap();
                self.blit_column(pixel, value);
            }
        }
    }
}

/// Resolves an optional mask against a drawing target (a rectangle of the pixmap, in
/// pixmap coordinates): `None` when there is a mask but it covers none of the target,
/// so nothing may be drawn; otherwise the mask as seen from the target, if any.
#[inline]
pub fn resolve_mask(
    mask: Option<&crate::Mask>,
    target: tiny_skia_path::IntRect,
) -> Option<Option<SubMaskRef<'_>>> {
    match mask {
        Some(mask) => mask.submask_for(target).map(Some),
        None => Some(None),
    }
}

// Copyright 2026 the tiny-skia fork authors
//
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! The mask a pipeline reads its coverage from, and the part of a run it limits.
//!
//! A mask may be smaller than the target and lie anywhere on it (`crate::mask_clip`
//! explains why the pipeline, not the scan converter, clips to it).

use crate::geom::ScreenIntRect;

#[derive(Copy, Clone, Debug, Default)]
pub struct MaskCtx<'a> {
    /// Empty when `full`.
    pub data: &'a [u8],
    /// Coverage 255 everywhere in the mask (a full `Mask`): nothing is read from `data`.
    pub full: bool,
    pub real_width: u32,
    /// `oy * real_width + ox`, wrapping, where `(ox, oy)` is where the mask's pixel (0, 0)
    /// lies in the coordinates the pipeline runs in. It may be "negative" (wrapped): only
    /// pixels inside the mask are ever read, so the final offset is always in range.
    pub shift: usize,
    /// `None` when the mask covers the whole target. Otherwise the part it covers, in the
    /// pipeline's coordinates, as `[left, right) x [top, bottom)`: coverage outside is 0.
    pub bounds: Option<MaskBounds>,
}

#[derive(Copy, Clone, Debug)]
pub struct MaskBounds {
    pub left: usize,
    pub top: usize,
    pub right: usize,
    pub bottom: usize,
}

impl MaskCtx<'_> {
    #[inline(always)]
    fn offset(&self, dx: usize, dy: usize) -> usize {
        (self.real_width as usize * dy + dx).wrapping_sub(self.shift)
    }

    /// The mask coverage of the chunk at `(dx, dy)`, 0 for lanes outside the mask.
    ///
    /// The row is always inside the mask: `mask_cull` skips the others. A chunk wholly
    /// inside it (every chunk of a full-size mask but the row's tail, and every interior
    /// chunk of a smaller one) is one fixed-size copy, as cheap as a load with no bounds.
    #[inline(always)]
    pub(super) fn load<const N: usize>(&self, dx: usize, dy: usize, tail: usize) -> [u8; N] {
        let offset = self.offset(dx, dy);
        let mut c = [0u8; N];
        // The lanes `[lo, hi)` of the chunk that lie inside the mask.
        let (lo, hi) = match self.bounds {
            None => (0, tail),
            Some(b) => {
                let lo = b.left.saturating_sub(dx).min(tail);
                let hi = b.right.saturating_sub(dx).min(tail);
                (lo, hi.max(lo))
            }
        };
        if self.full {
            // A full mask: 255 on every lane inside it, as a mask of 255 bytes reads.
            c[lo..hi].fill(255);
        } else if hi - lo == N {
            // `lo` is 0 and `tail` is `N`: the whole chunk.
            c.copy_from_slice(&self.data[offset..offset + N]);
        } else if lo < hi {
            // A chunk the mask's left or right edge cuts. (With no lane inside, `offset`
            // may lie outside the mask's data.)
            let start = offset.wrapping_add(lo);
            c[lo..hi].copy_from_slice(&self.data[start..start + (hi - lo)]);
        }
        c
    }
}

/// Where a pipeline run over `rect` visits pixels when a mask limits it.
///
/// Rows outside the mask are skipped, and so are the chunks of `width` lanes (counted from
/// the row's start, as the pipeline counts them) that lie wholly outside it: their mask
/// coverage is all 0, which the mask stage turns into "leave the destination unchanged".
/// Chunks that are kept are the very chunks a run without the bounds processes, so a
/// pixel's bytes do not depend on whether its mask is full-size.
#[inline(always)]
pub(crate) fn mask_cull(
    bounds: Option<MaskBounds>,
    rect: &ScreenIntRect,
    width: usize,
) -> (core::ops::Range<usize>, usize, usize) {
    let (left, right) = (rect.x() as usize, rect.right() as usize);
    match bounds {
        None => (rect.y() as usize..rect.bottom() as usize, left, right),
        Some(b) => {
            let top = b.top.max(rect.y() as usize);
            let bottom = b.bottom.min(rect.bottom() as usize).max(top);
            // The first chunk that reaches the mask, and the first that starts past it.
            let start = if b.left > left {
                left + (b.left - left) / width * width
            } else {
                left
            };
            (top..bottom, start, b.right.min(right).max(start))
        }
    }
}

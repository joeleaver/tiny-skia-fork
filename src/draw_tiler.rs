// Copyright 2006 The Android Open Source Project
// Copyright 2020 Yevhenii Reizner
//
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

use tiny_skia_path::{Path, Transform};

use crate::geom::ScreenIntRect;

/// Splits the target pixmap into a list of tiles.
///
/// Skia/tiny-skia uses a lot of fixed-point math during path rendering.
/// Probably more for precision than performance.
/// And our fixed-point types are limited by 8192 and 32768.
/// Which means that we cannot render a path larger than 8192 onto a pixmap.
/// When pixmap is smaller than 8192, the path will be automatically clipped anyway,
/// but for large pixmaps we have to render in tiles.
pub(crate) struct DrawTiler {
    image_width: u32,
    image_height: u32,
    x_offset: u32,
    y_offset: u32,
    finished: bool,
}

impl DrawTiler {
    // 8K is 1 too big, since 8K << supersample == 32768 which is too big for Fixed.
    const MAX_DIMENSIONS: u32 = 8192 - 1;

    pub(crate) fn required(image_width: u32, image_height: u32) -> bool {
        image_width > Self::MAX_DIMENSIONS || image_height > Self::MAX_DIMENSIONS
    }

    pub(crate) fn new(image_width: u32, image_height: u32) -> Option<Self> {
        if Self::required(image_width, image_height) {
            Some(DrawTiler {
                image_width,
                image_height,
                x_offset: 0,
                y_offset: 0,
                finished: false,
            })
        } else {
            None
        }
    }
}

impl Iterator for DrawTiler {
    type Item = ScreenIntRect;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }

        // TODO: iterate only over tiles that actually affected by the shape

        if self.x_offset < self.image_width && self.y_offset < self.image_height {
            let h = if self.y_offset < self.image_height {
                (self.image_height - self.y_offset).min(Self::MAX_DIMENSIONS)
            } else {
                self.image_height
            };

            let r = ScreenIntRect::from_xywh(
                self.x_offset,
                self.y_offset,
                (self.image_width - self.x_offset).min(Self::MAX_DIMENSIONS),
                h,
            );

            self.x_offset += Self::MAX_DIMENSIONS;
            if self.x_offset >= self.image_width {
                self.x_offset = 0;
                self.y_offset += Self::MAX_DIMENSIONS;
            }

            return r;
        }

        None
    }
}

/// Rasterizes `path` over a canvas in `DrawTiler`'s tiles, calling `f` with the path in a
/// tile's coordinates and that tile, but only for the tiles that intersect `area` (in canvas
/// coordinates, inside the canvas). The canvas must need tiling (`DrawTiler::required`).
///
/// Each tile gets exactly the path a walk over every tile hands it. That walk moves the
/// path into a tile's coordinates and back, in `f32`, so the path a tile gets carries the
/// rounding of every tile before it. Skipping tiles would change it, so the skipped tiles'
/// round trips are still applied, as long as they change anything:
///
/// - x and y are rounded independently, x by the tile's left edge and y by its top edge.
/// - Within a row every y round trip is the same function, so once one changes nothing,
///   none of the others in that row does.
/// - Every row applies the same x round trips in the same order, so once a whole row
///   changes no x, no later one does.
///
/// Once both hold, nothing changes until the next tile `f` needs, and the walk jumps to it.
/// A far `area` then costs about two rows of tiles plus one round trip per row above it,
/// rather than every tile of the canvas.
pub(crate) fn for_each_tile_in(
    path: &Path,
    canvas_width: u32,
    canvas_height: u32,
    area: ScreenIntRect,
    mut f: impl FnMut(&Path, ScreenIntRect),
) {
    const T: u32 = DrawTiler::MAX_DIMENSIONS;
    debug_assert!(DrawTiler::required(canvas_width, canvas_height));
    debug_assert!(area.right() <= canvas_width && area.bottom() <= canvas_height);

    let cols = canvas_width.div_ceil(T);
    let (c0, c1) = (area.left() / T, (area.right() - 1) / T + 1);
    let (r0, r1) = (area.top() / T, (area.bottom() - 1) / T + 1);

    let mut path = path.clone();
    // No later x round trip changes anything.
    let mut x_frozen = false;
    for row in 0..r1 {
        let y = row * T;
        let visit_row = row >= r0;
        // The walk can stop after the last tile `f` needs.
        let end = if row + 1 < r1 { cols } else { c1 };
        // No later y round trip in this row changes anything.
        let mut y_frozen = false;
        let mut row_moved_x = false;
        let mut col = 0;
        while col < end {
            let x = col * T;
            let visit = visit_row && col >= c0 && col < c1;
            if !visit && x_frozen && y_frozen {
                // Nothing changes until the next tile to visit, or the end of the row.
                col = if visit_row && col < c0 { c0 } else { end };
                continue;
            }

            // `-0.0` moves nothing and keeps the other axis exact.
            let tx = if x_frozen && !visit { 0.0 } else { x as f32 };
            let ty = if y_frozen && !visit { 0.0 } else { y as f32 };
            let moved = match path.clone().transform(Transform::from_translate(-tx, -ty)) {
                Some(v) => v,
                None => {
                    log::warn!("path transformation failed");
                    return;
                }
            };
            if visit {
                let tile = ScreenIntRect::from_xywh(
                    x,
                    y,
                    (canvas_width - x).min(T),
                    (canvas_height - y).min(T),
                );
                match tile {
                    Some(tile) => f(&moved, tile),
                    None => return, // unreachable: the canvas fits in `i32`
                }
            }
            let back = match moved.transform(Transform::from_translate(tx, ty)) {
                Some(v) => v,
                None => return, // technically unreachable
            };

            let (moved_x, moved_y) = changed_axes(&path, &back);
            row_moved_x |= moved_x;
            if !moved_y {
                y_frozen = true;
            }
            path = back;
            col += 1;
        }
        if end == cols && !row_moved_x {
            x_frozen = true;
        }
    }
}

/// Whether any x, and any y, of `a`'s points differs (bit for bit) from `b`'s.
fn changed_axes(a: &Path, b: &Path) -> (bool, bool) {
    let (mut x, mut y) = (false, false);
    for (p, q) in a.points().iter().zip(b.points()) {
        x |= p.x.to_bits() != q.x.to_bits();
        y |= p.y.to_bits() != q.y.to_bits();
    }
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    const MAX_DIM: u32 = DrawTiler::MAX_DIMENSIONS;

    #[test]
    fn skip() {
        assert!(DrawTiler::new(100, 500).is_none());
    }

    #[test]
    fn horizontal() {
        let mut iter = DrawTiler::new(10000, 500).unwrap();
        assert_eq!(iter.next(), ScreenIntRect::from_xywh(0, 0, MAX_DIM, 500));
        assert_eq!(
            iter.next(),
            ScreenIntRect::from_xywh(MAX_DIM, 0, 10000 - MAX_DIM, 500)
        );
        assert_eq!(iter.next(), None);
    }

    #[test]
    fn vertical() {
        let mut iter = DrawTiler::new(500, 10000).unwrap();
        assert_eq!(iter.next(), ScreenIntRect::from_xywh(0, 0, 500, MAX_DIM));
        assert_eq!(
            iter.next(),
            ScreenIntRect::from_xywh(0, MAX_DIM, 500, 10000 - MAX_DIM)
        );
        assert_eq!(iter.next(), None);
    }

    #[test]
    fn rect() {
        let mut iter = DrawTiler::new(10000, 10000).unwrap();
        // Row 1
        assert_eq!(
            iter.next(),
            ScreenIntRect::from_xywh(0, 0, MAX_DIM, MAX_DIM)
        );
        assert_eq!(
            iter.next(),
            ScreenIntRect::from_xywh(MAX_DIM, 0, 10000 - MAX_DIM, MAX_DIM)
        );
        // Row 2
        assert_eq!(
            iter.next(),
            ScreenIntRect::from_xywh(0, MAX_DIM, MAX_DIM, 10000 - MAX_DIM)
        );
        assert_eq!(
            iter.next(),
            ScreenIntRect::from_xywh(MAX_DIM, MAX_DIM, 10000 - MAX_DIM, 10000 - MAX_DIM)
        );
        assert_eq!(iter.next(), None);
    }

    /// Every tile in `DrawTiler`'s order, each with the path the full walk hands it.
    fn full_walk(path: &Path, w: u32, h: u32) -> Vec<(ScreenIntRect, Vec<(u32, u32)>)> {
        let mut out = Vec::new();
        let mut path = path.clone();
        for tile in DrawTiler::new(w, h).unwrap() {
            let ts = Transform::from_translate(-(tile.x() as f32), -(tile.y() as f32));
            path = path.transform(ts).unwrap();
            out.push((tile, bits(&path)));
            let ts = Transform::from_translate(tile.x() as f32, tile.y() as f32);
            path = path.transform(ts).unwrap();
        }
        out
    }

    fn bits(path: &Path) -> Vec<(u32, u32)> {
        path.points()
            .iter()
            .map(|p| (p.x.to_bits(), p.y.to_bits()))
            .collect()
    }

    /// A path whose points' low bits are lost moving into far tiles and back.
    fn rough_path(w: u32, h: u32) -> Path {
        let mut seed = 0x2545_F491u32;
        let mut next = |max: f32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed % 1_000_000) as f32 / 1_000_000.0 * max
        };
        let mut pb = tiny_skia_path::PathBuilder::new();
        pb.move_to(next(w as f32), next(h as f32));
        for _ in 0..40 {
            pb.line_to(next(w as f32), next(h as f32));
        }
        pb.close();
        pb.finish().unwrap()
    }

    // Skipping tiles must not change the path any visited tile gets.
    #[test]
    fn tiles_in_area_get_the_full_walks_path() {
        let (w, h) = (5 * MAX_DIM - 100, 4 * MAX_DIM + 7);
        let path = rough_path(w, h);
        let full = full_walk(&path, w, h);
        // The round trips do move points: skipping them unreplayed would show.
        assert!(full.windows(2).any(|p| {
            let moved = |q: &(ScreenIntRect, Vec<(u32, u32)>)| -> Vec<(f32, f32)> {
                q.1.iter()
                    .map(|&(x, y)| {
                        let (x, y) = (f32::from_bits(x), f32::from_bits(y));
                        (x + q.0.x() as f32, y + q.0.y() as f32)
                    })
                    .collect()
            };
            moved(&p[0]) != moved(&p[1])
        }));

        let areas = [
            (0, 0, w, h),
            (3 * MAX_DIM + 5, 2 * MAX_DIM + 1, 10, 10),
            (MAX_DIM - 1, MAX_DIM - 1, 2, 2),
            (4 * MAX_DIM, 4 * MAX_DIM, w - 4 * MAX_DIM, 7),
            (0, 3 * MAX_DIM, 1, MAX_DIM),
            (2 * MAX_DIM, 0, MAX_DIM + 1, h),
        ];
        for &(x, y, aw, ah) in &areas {
            let area = ScreenIntRect::from_xywh(x, y, aw, ah).unwrap();
            let mut got = Vec::new();
            for_each_tile_in(&path, w, h, area, |p, tile| got.push((tile, bits(p))));
            let want: Vec<_> = full
                .iter()
                .filter(|(t, _)| t.to_int_rect().intersect(&area.to_int_rect()).is_some())
                .cloned()
                .collect();
            assert!(!want.is_empty());
            assert!(got == want, "area {:?}", (x, y, aw, ah));
        }
    }

    // A far area of a huge canvas costs about two rows of tiles, not (2^30 / 8191)^2 tiles.
    #[test]
    fn far_area_of_huge_canvas() {
        let (w, h) = (i32::MAX as u32, i32::MAX as u32);
        let path = rough_path(1 << 31, 1 << 31);
        let area = ScreenIntRect::from_xywh(1 << 30, 1 << 30, 5, 5).unwrap();
        let mut tiles = Vec::new();
        for_each_tile_in(&path, w, h, area, |_, tile| tiles.push(tile));
        let (x, y) = ((1 << 30) / MAX_DIM * MAX_DIM, (1 << 30) / MAX_DIM * MAX_DIM);
        assert_eq!(
            tiles,
            [ScreenIntRect::from_xywh(x, y, MAX_DIM, MAX_DIM).unwrap()]
        );
    }
}

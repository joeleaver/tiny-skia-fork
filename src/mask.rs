// Copyright 2020 Yevhenii Reizner
//
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

#[cfg(all(not(feature = "std"), feature = "no-std-float"))]
use tiny_skia_path::NoStdFloat;

use alloc::vec;
use alloc::vec::Vec;

use tiny_skia_path::{IntRect, IntSize, Path, Scalar, Transform};

use core::convert::TryFrom;

use crate::blitter::Blitter;
use crate::draw_tiler::DrawTiler;
use crate::geom::{IntSizeExt, ScreenIntRect};
use crate::mask_clip::MaskClipBlitter;
use crate::pipeline::RasterPipelineBlitter;
use crate::pixmap::SubPixmapMut;
use crate::scan;
use crate::{FillRule, PixmapRef};

/// A mask type.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum MaskType {
    /// Transfers only the Alpha channel from `Pixmap` to `Mask`.
    Alpha,
    /// Transfers RGB channels as luminance from `Pixmap` to `Mask`.
    ///
    /// Formula: `Y = 0.2126 * R + 0.7152 * G + 0.0722 * B`
    Luminance,
}

/// A mask.
///
/// During drawing over `Pixmap`, mask's black (0) "pixels" would block rendering
/// and white (255) will allow it.
/// Anything in between is used for gradual masking and anti-aliasing.
///
/// Unlike Skia, we're using just a simple 8bit alpha mask.
/// It's way slower, but easier to implement.
///
/// # Size and origin
///
/// A mask does not have to be the size of the pixmap it clips. It has an
/// [origin](Mask::origin): the pixmap coordinate of its pixel (0, 0). Its coverage outside
/// its own rectangle counts as 0, so nothing is drawn there. Drawing through a mask of any
/// size and origin gives exactly the same bytes as drawing through a mask of the pixmap's
/// size holding the same coverage at the same place and 0 elsewhere, while the mask's
/// memory and the per-pixel mask work cover only its own rectangle.
///
/// [`Mask::new`], [`Mask::from_pixmap`] and [`Mask::from_vec`] make masks at origin (0, 0).
///
/// # Full masks
///
/// [`Mask::new_full_at`] makes a mask whose coverage is 255 everywhere in its rectangle and
/// which holds no bytes: a whole-pixel rectangular clip costs no memory and no per-pixel
/// mask work to make. Drawing through it gives exactly the bytes drawing through a mask of
/// the same rectangle filled with 255 does. It stays full until something writes to it:
/// [`Mask::data_mut`], [`Mask::take`], [`Mask::fill_path`], [`Mask::intersect_path`],
/// [`Mask::invert`] and [`Mask::clear`] give it its bytes first. Until then
/// [`Mask::data`] is empty; [`Mask::is_full`] says which a mask is.
///
/// # Equality
///
/// Two masks are equal when their coverage, size, [origin](Mask::origin) and
/// [pixmap size](Mask::pixmap_size) all are. A full mask equals a mask of the same
/// rectangle whose bytes are all 255. Masks holding the same coverage at different
/// origins differ, and so do otherwise identical masks of which only one has a pixmap size,
/// though they draw alike.
#[derive(Clone)]
pub struct Mask {
    /// Empty while `full`.
    data: Vec<u8>,
    size: IntSize,
    origin_x: i32,
    origin_y: i32,
    pixmap_size: Option<IntSize>,
    /// Coverage 255 everywhere in the rectangle, with no bytes held.
    full: bool,
}

impl PartialEq for Mask {
    fn eq(&self, other: &Self) -> bool {
        let coverage = match (self.full, other.full) {
            (true, true) => true,
            (true, false) => other.data.iter().all(|&c| c == 255),
            (false, true) => self.data.iter().all(|&c| c == 255),
            (false, false) => self.data == other.data,
        };
        coverage
            && self.size == other.size
            && self.origin() == other.origin()
            && self.pixmap_size == other.pixmap_size
    }
}

impl Mask {
    /// Creates a new mask, allocating a buffer of the given size.
    ///
    /// Its origin is (0, 0).
    pub fn new(width: u32, height: u32) -> Option<Self> {
        Self::new_at(0, 0, width, height)
    }

    /// Creates a new mask of the given size whose pixel (0, 0) covers pixmap pixel (x, y).
    ///
    /// The mask may lie partly or wholly outside the pixmap.
    /// To rasterize paths into it exactly as into a mask of the whole pixmap,
    /// also call [`Mask::set_pixmap_size`].
    pub fn new_at(x: i32, y: i32, width: u32, height: u32) -> Option<Self> {
        let size = IntSize::from_wh(width, height)?;
        Some(Mask {
            data: vec![0; width as usize * height as usize],
            size,
            origin_x: x,
            origin_y: y,
            pixmap_size: None,
            full: false,
        })
    }

    /// Creates a [full](Mask#full-masks) mask of the given size whose pixel (0, 0) covers
    /// pixmap pixel (x, y): coverage 255 everywhere in its rectangle (0 outside it, as for
    /// any mask), holding no bytes.
    pub fn new_full_at(x: i32, y: i32, width: u32, height: u32) -> Option<Self> {
        let size = IntSize::from_wh(width, height)?;
        Some(Mask {
            data: Vec::new(),
            size,
            origin_x: x,
            origin_y: y,
            pixmap_size: None,
            full: true,
        })
    }

    /// Whether this is a [full](Mask#full-masks) mask that holds no bytes yet.
    #[inline]
    pub fn is_full(&self) -> bool {
        self.full
    }

    /// Gives a full mask its bytes, all 255. Nothing for any other mask.
    fn materialize(&mut self) {
        if self.full {
            self.data = vec![255; self.size.width() as usize * self.size.height() as usize];
            self.full = false;
        }
    }

    /// Returns the pixmap coordinate of the mask's pixel (0, 0).
    #[inline]
    pub fn origin(&self) -> (i32, i32) {
        (self.origin_x, self.origin_y)
    }

    /// Moves the mask: its pixel (0, 0) will cover pixmap pixel (x, y).
    ///
    /// The mask's content is unchanged.
    #[inline]
    pub fn set_origin(&mut self, x: i32, y: i32) {
        self.origin_x = x;
        self.origin_y = y;
    }

    /// Sets the size of the pixmap the mask will clip, or `None` to forget it.
    ///
    /// [`Mask::fill_path`] and [`Mask::intersect_path`] rasterize against this size, the
    /// way drawing onto that pixmap does. That makes their result in the mask's rectangle
    /// bit-identical to the same region of a mask of the whole pixmap: where a path crosses
    /// the pixmap's edge, the rasterizer chops it there, and chopping changes
    /// anti-aliasing, so the size must be the real one.
    ///
    /// Without it, the size used is the mask's own bottom-right corner,
    /// `(origin.x + width, origin.y + height)`, which is the mask's own size at origin (0, 0).
    /// Either size is cut at `i32::MAX` on each axis, past which no pixmap pixel lies. Only
    /// the tiles of it that the mask lies in are rasterized, so a far mask costs no more
    /// than a near one.
    pub fn set_pixmap_size(&mut self, size: Option<IntSize>) {
        self.pixmap_size = size;
    }

    /// Returns the size set by [`Mask::set_pixmap_size`].
    pub fn pixmap_size(&self) -> Option<IntSize> {
        self.pixmap_size
    }

    /// The mask's rectangle in pixmap coordinates, as `(left, top, right, bottom)`.
    fn bounds_i64(&self) -> (i64, i64, i64, i64) {
        let l = i64::from(self.origin_x);
        let t = i64::from(self.origin_y);
        (
            l,
            t,
            l + i64::from(self.size.width()),
            t + i64::from(self.size.height()),
        )
    }

    /// The part of `target` (pixmap coordinates) the mask covers, in `target`'s own
    /// coordinates, or `None` when it covers none of it.
    fn visible_in(&self, target: IntRect) -> Option<ScreenIntRect> {
        let (ml, mt, mr, mb) = self.bounds_i64();
        let tx = i64::from(target.x());
        let ty = i64::from(target.y());
        let l = ml.max(tx);
        let t = mt.max(ty);
        let r = mr.min(tx + i64::from(target.width()));
        let b = mb.min(ty + i64::from(target.height()));
        if l >= r || t >= b {
            return None;
        }
        ScreenIntRect::from_xywh(
            u32::try_from(l - tx).ok()?,
            u32::try_from(t - ty).ok()?,
            u32::try_from(r - l).ok()?,
            u32::try_from(b - t).ok()?,
        )
    }

    /// Creates a new mask from a `PixmapRef`.
    pub fn from_pixmap(pixmap: PixmapRef, mask_type: MaskType) -> Self {
        let data_len = pixmap.width() as usize * pixmap.height() as usize;
        let mut mask = Mask {
            data: vec![0; data_len],
            size: pixmap.size(),
            origin_x: 0,
            origin_y: 0,
            pixmap_size: None,
            full: false,
        };

        // TODO: optimize
        match mask_type {
            MaskType::Alpha => {
                for (p, a) in pixmap.pixels().iter().zip(mask.data.as_mut_slice()) {
                    *a = p.alpha();
                }
            }
            MaskType::Luminance => {
                for (p, ma) in pixmap.pixels().iter().zip(mask.data.as_mut_slice()) {
                    // Normalize.
                    let mut r = f32::from(p.red()) / 255.0;
                    let mut g = f32::from(p.green()) / 255.0;
                    let mut b = f32::from(p.blue()) / 255.0;
                    let a = f32::from(p.alpha()) / 255.0;

                    // Demultiply.
                    if p.alpha() != 0 {
                        r /= a;
                        g /= a;
                        b /= a;
                    }

                    let luma = r * 0.2126 + g * 0.7152 + b * 0.0722;
                    *ma = ((luma * a) * 255.0).clamp(0.0, 255.0).ceil() as u8;
                }
            }
        }

        mask
    }

    /// Creates a new mask by taking ownership over a mask buffer.
    ///
    /// The size needs to match the data provided. The origin is (0, 0).
    pub fn from_vec(data: Vec<u8>, size: IntSize) -> Option<Self> {
        let data_len = size.width() as usize * size.height() as usize;
        if data.len() != data_len {
            return None;
        }

        Some(Mask {
            data,
            size,
            origin_x: 0,
            origin_y: 0,
            pixmap_size: None,
            full: false,
        })
    }

    /// Returns mask's width.
    #[inline]
    pub fn width(&self) -> u32 {
        self.size.width()
    }

    /// Returns mask's height.
    #[inline]
    pub fn height(&self) -> u32 {
        self.size.height()
    }

    /// Returns mask's size.
    #[allow(dead_code)]
    pub(crate) fn size(&self) -> IntSize {
        self.size
    }

    /// Returns the internal data.
    ///
    /// Empty for a [full](Mask#full-masks) mask, which holds no bytes.
    pub fn data(&self) -> &[u8] {
        self.data.as_slice()
    }

    /// Returns the mutable internal data.
    ///
    /// A [full](Mask#full-masks) mask is given its bytes (all 255) first.
    pub fn data_mut(&mut self) -> &mut [u8] {
        self.materialize();
        self.data.as_mut_slice()
    }

    /// Consumes the mask and returns its owned internal data.
    ///
    /// A [full](Mask#full-masks) mask is given its bytes (all 255) first.
    pub fn take(mut self) -> Vec<u8> {
        self.materialize();
        self.data
    }

    /// The mask as seen from `target`, a rectangle of the pixmap in pixmap coordinates
    /// (the whole pixmap, or one tile of it): `None` when the mask covers none of it,
    /// so nothing may be drawn there.
    pub(crate) fn submask_for(&self, target: IntRect) -> Option<SubMaskRef<'_>> {
        let visible = self.visible_in(target)?;
        let ox = i64::from(self.origin_x) - i64::from(target.x());
        let oy = i64::from(self.origin_y) - i64::from(target.y());
        let covers_target = visible.x() == 0
            && visible.y() == 0
            && visible.width() == target.width()
            && visible.height() == target.height();
        Some(SubMaskRef {
            data: &self.data,
            full: self.full,
            real_width: self.size.width(),
            // Wrapping: only offsets inside the mask are ever formed from it.
            shift: (oy * i64::from(self.size.width()) + ox) as usize,
            visible,
            covers_target,
        })
    }

    pub(crate) fn subpixmap(&mut self, rect: IntRect) -> Option<SubPixmapMut<'_>> {
        self.materialize();
        let rect = self.size.to_int_rect(0, 0).intersect(&rect)?;
        let row_bytes = self.width() as usize;
        let offset = rect.top() as usize * row_bytes + rect.left() as usize;

        Some(SubPixmapMut {
            size: rect.size(),
            real_width: self.size.width() as usize,
            data: &mut self.data[offset..],
        })
    }

    /// Loads a PNG file into a `Mask`.
    ///
    /// Only grayscale images are supported.
    #[cfg(feature = "png-format")]
    pub fn decode_png(data: &[u8]) -> Result<Self, png::DecodingError> {
        fn make_custom_png_error(msg: &str) -> png::DecodingError {
            std::io::Error::new(std::io::ErrorKind::Other, msg).into()
        }

        let mut decoder = png::Decoder::new(std::io::BufReader::new(std::io::Cursor::new(data)));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info()?;
        let output_buffer_size = reader
            .output_buffer_size()
            .ok_or(png::DecodingError::LimitsExceeded)?;
        let mut img_data = vec![0; output_buffer_size];
        let info = reader.next_frame(&mut img_data)?;

        if info.bit_depth != png::BitDepth::Eight {
            return Err(make_custom_png_error("unsupported bit depth"));
        }

        if info.color_type != png::ColorType::Grayscale {
            return Err(make_custom_png_error("only grayscale masks are supported"));
        }

        let size = IntSize::from_wh(info.width, info.height)
            .ok_or_else(|| make_custom_png_error("invalid image size"))?;

        Mask::from_vec(img_data, size)
            .ok_or_else(|| make_custom_png_error("failed to create a mask"))
    }

    /// Loads a PNG file into a `Mask`.
    ///
    /// Only grayscale images are supported.
    #[cfg(feature = "png-format")]
    pub fn load_png<P: AsRef<std::path::Path>>(path: P) -> Result<Self, png::DecodingError> {
        // `png::Decoder` is generic over input, which means that it will instance
        // two copies: one for `&[]` and one for `File`. Which will simply bloat the code.
        // Therefore we're using only one type for input.
        let data = std::fs::read(path)?;
        Self::decode_png(&data)
    }

    /// Encodes mask into a PNG data.
    #[cfg(feature = "png-format")]
    pub fn encode_png(&self) -> Result<Vec<u8>, png::EncodingError> {
        let mut data = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut data, self.width(), self.height());
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header()?;
            if self.full {
                let n = self.size.width() as usize * self.size.height() as usize;
                writer.write_image_data(&vec![255; n])?;
            } else {
                writer.write_image_data(&self.data)?;
            }
        }

        Ok(data)
    }

    /// Saves mask as a PNG file.
    #[cfg(feature = "png-format")]
    pub fn save_png<P: AsRef<std::path::Path>>(&self, path: P) -> Result<(), png::EncodingError> {
        let data = self.encode_png()?;
        std::fs::write(path, data)?;
        Ok(())
    }

    // Almost a direct copy of PixmapMut::fill_path
    /// Draws a filled path onto the mask.
    ///
    /// In terms of RGB (no alpha) image, draws a white path on top of black mask.
    ///
    /// Doesn't reset the existing mask content and draws the path on top of existing data.
    ///
    /// If the above behavior is undesired, [`Mask::clear()`] should be called first.
    ///
    /// This method is intended to be used for simple cases. For more complex masks
    /// prefer [`Mask::from_pixmap()`].
    pub fn fill_path(
        &mut self,
        path: &Path,
        fill_rule: FillRule,
        anti_alias: bool,
        transform: Transform,
    ) {
        self.materialize();
        if transform.is_identity() {
            // This is sort of similar to SkDraw::drawPath

            // Skip empty paths and horizontal/vertical lines.
            let path_bounds = path.bounds();
            if path_bounds.width().is_nearly_zero() || path_bounds.height().is_nearly_zero() {
                log::warn!("empty paths and horizontal/vertical lines cannot be filled");
                return;
            }

            if crate::painter::is_too_big_for_math(path) {
                log::warn!("path coordinates are too big");
                return;
            }

            // TODO: ignore paths outside the pixmap

            // Rasterize against the pixmap (tiled the way drawing onto it is), so paths are
            // chopped where they would be for a mask of the whole pixmap.
            let canvas = match self.raster_size() {
                Some(v) => v,
                None => return, // the mask lies wholly above or left of the pixmap
            };

            if DrawTiler::required(canvas.width(), canvas.height()) {
                // Only the tiles the mask has pixels in write anything.
                let area = match self.visible_in(canvas.to_int_rect(0, 0)) {
                    Some(v) => v,
                    None => return, // the mask lies wholly outside the canvas
                };
                crate::draw_tiler::for_each_tile_in(
                    path,
                    canvas.width(),
                    canvas.height(),
                    area,
                    |path, tile| self.fill_target(path, fill_rule, anti_alias, tile.to_int_rect()),
                );
            } else {
                self.fill_target(path, fill_rule, anti_alias, canvas.to_int_rect(0, 0));
            }
        } else {
            let path = match path.clone().transform(transform) {
                Some(v) => v,
                None => {
                    log::warn!("path transformation failed");
                    return;
                }
            };

            self.fill_path(&path, fill_rule, anti_alias, Transform::identity());
        }
    }

    /// The size `fill_path` rasterizes against: see [`Mask::set_pixmap_size`].
    ///
    /// Clamped to `i32::MAX` on each axis, the furthest any pixmap pixel can lie: mask pixels
    /// past it cover no pixmap pixel, and tiles must have `i32` coordinates.
    fn raster_size(&self) -> Option<IntSize> {
        const MAX: i64 = i32::MAX as i64;
        let (r, b) = match self.pixmap_size {
            Some(size) => (i64::from(size.width()), i64::from(size.height())),
            None => {
                let (_, _, r, b) = self.bounds_i64();
                (r, b)
            }
        };
        IntSize::from_wh(
            u32::try_from(r.min(MAX)).ok()?,
            u32::try_from(b.min(MAX)).ok()?,
        )
    }

    /// Rasterizes `path`, in the coordinates of `target` (a rectangle of the pixmap),
    /// clipped to all of `target`, and writes the part inside the mask.
    fn fill_target(&mut self, path: &Path, fill_rule: FillRule, anti_alias: bool, target: IntRect) {
        let clip_rect = target.size().to_screen_int_rect(0, 0);
        let visible = match self.visible_in(target) {
            Some(v) => v,
            None => return, // the mask has no pixel here
        };
        // `visible` in the mask's own coordinates.
        let in_mask = match IntRect::from_xywh(
            (i64::from(target.x()) + i64::from(visible.x()) - i64::from(self.origin_x)) as i32,
            (i64::from(target.y()) + i64::from(visible.y()) - i64::from(self.origin_y)) as i32,
            visible.width(),
            visible.height(),
        ) {
            Some(v) => v,
            None => return, // unreachable
        };
        let mut subpix = match self.subpixmap(in_mask) {
            Some(v) => v,
            None => return, // unreachable
        };
        let mut blitter = match RasterPipelineBlitter::new_mask(&mut subpix) {
            Some(v) => v,
            None => return, // nothing to do, all good
        };

        // `subpix` starts at `visible`'s top-left: trim to it and shift by it.
        let mut clipped;
        let blitter: &mut dyn Blitter = if visible == clip_rect {
            &mut blitter
        } else {
            clipped = MaskClipBlitter::new(&mut blitter, visible, visible.x(), visible.y());
            &mut clipped
        };

        if anti_alias {
            scan::path_aa::fill_path(path, fill_rule, &clip_rect, blitter);
        } else {
            scan::path::fill_path(path, fill_rule, &clip_rect, blitter);
        }
    }

    /// Intersects the provided path with the current clipping path.
    ///
    /// A temporary mask with the same size, origin and pixmap size as the current one
    /// will be created.
    pub fn intersect_path(
        &mut self,
        path: &Path,
        fill_rule: FillRule,
        anti_alias: bool,
        transform: Transform,
    ) {
        let mut submask =
            Mask::new_at(self.origin_x, self.origin_y, self.width(), self.height()).unwrap();
        submask.pixmap_size = self.pixmap_size;
        submask.fill_path(path, fill_rule, anti_alias, transform);

        if self.full {
            // 255 times the path's coverage is the path's coverage.
            self.data = submask.data;
            self.full = false;
            return;
        }
        for (a, b) in self.data.iter_mut().zip(submask.data.iter()) {
            *a = crate::color::premultiply_u8(*a, *b);
        }
    }

    /// Inverts the mask.
    pub fn invert(&mut self) {
        if self.full {
            self.data = vec![0; self.size.width() as usize * self.size.height() as usize];
            self.full = false;
            return;
        }
        self.data.iter_mut().for_each(|a| *a = 255 - *a);
    }

    /// Clears the mask.
    ///
    /// Zero-fills the internal data buffer (a [full](Mask#full-masks) mask is given one).
    pub fn clear(&mut self) {
        if self.full {
            self.data = vec![0; self.size.width() as usize * self.size.height() as usize];
            self.full = false;
            return;
        }
        self.data.fill(0);
    }
}

impl core::fmt::Debug for Mask {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Mask")
            .field("data", &"...")
            .field("width", &self.size.width())
            .field("height", &self.size.height())
            .field("origin", &(self.origin_x, self.origin_y))
            .field("full", &self.full)
            .finish()
    }
}

/// A mask as seen from one drawing target (a pixmap or one tile of it).
#[derive(Clone, Copy)]
pub struct SubMaskRef<'a> {
    /// Empty when `full`.
    pub data: &'a [u8],
    /// Coverage 255 everywhere in the mask's rectangle, with no bytes (a full mask).
    pub full: bool,
    pub real_width: u32,
    /// See `MaskCtx::shift`.
    pub shift: usize,
    /// The part of the target the mask covers, in the target's coordinates.
    pub visible: ScreenIntRect,
    /// Whether `visible` is the whole target, so no span needs trimming.
    pub covers_target: bool,
}

impl<'a> SubMaskRef<'a> {
    pub(crate) fn mask_ctx(&self) -> crate::pipeline::MaskCtx<'a> {
        crate::pipeline::MaskCtx {
            data: self.data,
            full: self.full,
            real_width: self.real_width,
            shift: self.shift,
            bounds: if self.covers_target {
                None
            } else {
                Some(crate::pipeline::MaskBounds {
                    left: self.visible.left() as usize,
                    top: self.visible.top() as usize,
                    right: self.visible.right() as usize,
                    bottom: self.visible.bottom() as usize,
                })
            },
        }
    }
}

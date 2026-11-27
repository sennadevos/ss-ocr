//! Rectangles, output transforms and cropping. Pure arithmetic, no Wayland.
//!
//! Two coordinate spaces meet here. *Logical* coordinates are what the compositor uses for
//! surfaces and input: they shrink with the output's scale. *Pixels* are the captured frame,
//! turned upright. The frame itself may arrive in the panel's orientation, so reading a pixel
//! goes upright → buffer through the output's transform.

use crate::engine::Rgb;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// The part of this rectangle inside `0,0 .. width,height`, or `None` if nothing is.
    pub fn clip(self, width: i32, height: i32) -> Option<Rect> {
        let (x0, y0) = (self.x.max(0), self.y.max(0));
        let (x1, y1) = ((self.x + self.w).min(width), (self.y + self.h).min(height));
        (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }
}

/// `wl_output.transform`: what the compositor did to the picture to suit the panel.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Transform {
    #[default]
    Normal,
    R90,
    R180,
    R270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl Transform {
    /// Whether width and height trade places between the buffer and the upright picture.
    pub fn swaps_axes(self) -> bool {
        matches!(self, Self::R90 | Self::R270 | Self::Flipped90 | Self::Flipped270)
    }

    /// Where the upright pixel `(ux, uy)` sits in a buffer of `bw` by `bh` pixels.
    ///
    /// A buffer with transform 90 holds the upright picture turned a quarter counter-clockwise,
    /// and so on; the flipped ones mirror left to right first. Checked against sway for all
    /// eight values by `tests/overlay.rs`.
    fn to_buffer(self, ux: u32, uy: u32, bw: u32, bh: u32) -> (u32, u32) {
        match self {
            Self::Normal => (ux, uy),
            Self::R90 => (uy, bh - 1 - ux),
            Self::R180 => (bw - 1 - ux, bh - 1 - uy),
            Self::R270 => (bw - 1 - uy, ux),
            Self::Flipped => (bw - 1 - ux, uy),
            Self::Flipped90 => (uy, ux),
            Self::Flipped180 => (ux, bh - 1 - uy),
            Self::Flipped270 => (bw - 1 - uy, bh - 1 - ux),
        }
    }
}

/// Which byte of a 4-byte pixel is red. The fourth byte (alpha or padding) is ignored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ByteOrder {
    /// `wl_shm` XRGB8888 and ARGB8888: blue, green, red, x in memory.
    Bgrx,
    /// `wl_shm` XBGR8888 and ABGR8888: red, green, blue, x in memory.
    Rgbx,
}

/// A captured frame exactly as the compositor delivered it.
pub struct Raw<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub order: ByteOrder,
    /// Rows are stored bottom to top.
    pub y_invert: bool,
    pub transform: Transform,
}

impl Raw<'_> {
    /// Size of the picture once turned upright.
    pub fn upright_size(&self) -> (u32, u32) {
        if self.transform.swaps_axes() {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    /// Cut `rect` (upright pixels) out as packed RGB. `None` if it misses the picture.
    pub fn crop(&self, rect: Rect) -> Option<Rgb> {
        let (uw, uh) = self.upright_size();
        let rect = rect.clip(uw as i32, uh as i32)?;
        if (self.data.len() as u64) < self.stride as u64 * self.height as u64 || self.stride < self.width * 4 {
            return None;
        }
        let mut data = Vec::with_capacity(rect.w as usize * rect.h as usize * 3);
        for uy in rect.y..rect.y + rect.h {
            for ux in rect.x..rect.x + rect.w {
                let (bx, mut by) = self.transform.to_buffer(ux as u32, uy as u32, self.width, self.height);
                if self.y_invert {
                    by = self.height - 1 - by;
                }
                let at = by as usize * self.stride as usize + bx as usize * 4;
                let p = &self.data[at..at + 3];
                data.extend(match self.order {
                    ByteOrder::Bgrx => [p[2], p[1], p[0]],
                    ByteOrder::Rgbx => [p[0], p[1], p[2]],
                });
            }
        }
        Some(Rgb {
            width: rect.w as u32,
            height: rect.h as u32,
            data,
        })
    }
}

/// Turn a logical rectangle on an output of `logical` size into upright pixels of a frame of
/// `upright` size: scaled, rounded outward so nothing selected is lost, and clamped.
pub fn logical_to_pixels(rect: Rect, logical: (i32, i32), upright: (u32, u32)) -> Option<Rect> {
    if logical.0 <= 0 || logical.1 <= 0 {
        return None;
    }
    let (sx, sy) = (upright.0 as f64 / logical.0 as f64, upright.1 as f64 / logical.1 as f64);
    let (x0, y0) = ((rect.x as f64 * sx).floor() as i32, (rect.y as f64 * sy).floor() as i32);
    let (x1, y1) = (
        ((rect.x + rect.w) as f64 * sx).ceil() as i32,
        ((rect.y + rect.h) as f64 * sy).ceil() as i32,
    );
    Rect::new(x0, y0, x1 - x0, y1 - y0).clip(upright.0 as i32, upright.1 as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Transform; 8] = [
        Transform::Normal,
        Transform::R90,
        Transform::R180,
        Transform::R270,
        Transform::Flipped,
        Transform::Flipped90,
        Transform::Flipped180,
        Transform::Flipped270,
    ];

    /// An upright picture `w` by `h` where every pixel's red and green say where it is.
    fn upright(w: u32, h: u32) -> Vec<[u8; 3]> {
        (0..h)
            .flat_map(|y| (0..w).map(move |x| [x as u8, y as u8, 7]))
            .collect()
    }

    /// Store an upright picture the way a compositor would for `transform`.
    fn store(
        pixels: &[[u8; 3]],
        uw: u32,
        uh: u32,
        transform: Transform,
        order: ByteOrder,
        pad: u32,
    ) -> (Vec<u8>, u32, u32, u32) {
        let (bw, bh) = if transform.swaps_axes() { (uh, uw) } else { (uw, uh) };
        let stride = bw * 4 + pad;
        let mut data = vec![0xEE; (stride * bh) as usize];
        for uy in 0..uh {
            for ux in 0..uw {
                let (bx, by) = transform.to_buffer(ux, uy, bw, bh);
                let [r, g, b] = pixels[(uy * uw + ux) as usize];
                let at = (by * stride + bx * 4) as usize;
                data[at..at + 4].copy_from_slice(&match order {
                    ByteOrder::Bgrx => [b, g, r, 0xFF],
                    ByteOrder::Rgbx => [r, g, b, 0xFF],
                });
            }
        }
        (data, bw, bh, stride)
    }

    #[test]
    fn every_transform_maps_onto_the_whole_buffer_exactly_once() {
        for t in ALL {
            let (uw, uh) = (5u32, 3u32);
            let (bw, bh) = if t.swaps_axes() { (uh, uw) } else { (uw, uh) };
            let mut seen = vec![false; (bw * bh) as usize];
            for uy in 0..uh {
                for ux in 0..uw {
                    let (bx, by) = t.to_buffer(ux, uy, bw, bh);
                    assert!(bx < bw && by < bh, "{t:?} leaves the buffer");
                    assert!(
                        !std::mem::replace(&mut seen[(by * bw + bx) as usize], true),
                        "{t:?} maps two pixels to one"
                    );
                }
            }
        }
    }

    #[test]
    fn quarter_turns_put_the_corners_where_the_protocol_says() {
        // 90: the picture is turned counter-clockwise, so its top right ends up top left.
        assert_eq!(Transform::R90.to_buffer(4, 0, 3, 5), (0, 0));
        // 270: turned clockwise, so its top left ends up top right.
        assert_eq!(Transform::R270.to_buffer(0, 0, 3, 5), (2, 0));
        assert_eq!(Transform::R180.to_buffer(0, 0, 5, 3), (4, 2));
        assert_eq!(Transform::Flipped.to_buffer(0, 0, 5, 3), (4, 0));
    }

    #[test]
    fn crop_reads_back_the_upright_picture_for_every_transform_and_byte_order() {
        let (uw, uh) = (6, 4);
        let picture = upright(uw, uh);
        for t in ALL {
            for order in [ByteOrder::Bgrx, ByteOrder::Rgbx] {
                let (data, width, height, stride) = store(&picture, uw, uh, t, order, 8);
                let raw = Raw {
                    data: &data,
                    width,
                    height,
                    stride,
                    order,
                    y_invert: false,
                    transform: t,
                };
                assert_eq!(raw.upright_size(), (uw, uh));
                let got = raw.crop(Rect::new(1, 1, 3, 2)).unwrap();
                assert_eq!((got.width, got.height), (3, 2));
                assert_eq!(
                    got.data,
                    [[1, 1, 7], [2, 1, 7], [3, 1, 7], [1, 2, 7], [2, 2, 7], [3, 2, 7]].concat(),
                    "{t:?} {order:?}"
                );
            }
        }
    }

    #[test]
    fn crop_honours_bottom_up_rows() {
        let picture = upright(2, 3);
        let (mut data, width, height, stride) = store(&picture, 2, 3, Transform::Normal, ByteOrder::Rgbx, 0);
        let rows: Vec<Vec<u8>> = data.chunks(stride as usize).rev().map(<[u8]>::to_vec).collect();
        data = rows.concat();
        let raw = Raw {
            data: &data,
            width,
            height,
            stride,
            order: ByteOrder::Rgbx,
            y_invert: true,
            transform: Transform::Normal,
        };
        assert_eq!(
            raw.crop(Rect::new(0, 0, 1, 3)).unwrap().data,
            [0, 0, 7, 0, 1, 7, 0, 2, 7]
        );
    }

    #[test]
    fn crop_clamps_and_rejects() {
        let picture = upright(4, 4);
        let (data, width, height, stride) = store(&picture, 4, 4, Transform::Normal, ByteOrder::Rgbx, 0);
        let raw = Raw {
            data: &data,
            width,
            height,
            stride,
            order: ByteOrder::Rgbx,
            y_invert: false,
            transform: Transform::Normal,
        };
        let got = raw.crop(Rect::new(-5, 2, 7, 10)).unwrap();
        assert_eq!((got.width, got.height), (2, 2));
        assert!(raw.crop(Rect::new(4, 0, 3, 3)).is_none());
        assert!(raw.crop(Rect::new(0, 0, 0, 3)).is_none());
        let short = Raw {
            data: &data[..10],
            ..raw
        };
        assert!(short.crop(Rect::new(0, 0, 1, 1)).is_none());
    }

    #[test]
    fn logical_rectangles_scale_outward() {
        // Scale 1: unchanged.
        assert_eq!(
            logical_to_pixels(Rect::new(10, 20, 30, 40), (1920, 1080), (1920, 1080)),
            Some(Rect::new(10, 20, 30, 40))
        );
        // Scale 2.
        assert_eq!(
            logical_to_pixels(Rect::new(10, 20, 30, 40), (960, 540), (1920, 1080)),
            Some(Rect::new(20, 40, 60, 80))
        );
        // Scale 1.45 (1920 over 1324): edges land between pixels and move outward.
        let r = logical_to_pixels(Rect::new(1, 1, 1, 1), (1324, 744), (1920, 1080)).unwrap();
        assert_eq!(r, Rect::new(1, 1, 2, 2));
        // Clamped to the frame, and nothing left is nothing.
        assert_eq!(
            logical_to_pixels(Rect::new(900, 500, 100, 100), (960, 540), (1920, 1080)),
            Some(Rect::new(1800, 1000, 120, 80))
        );
        assert_eq!(
            logical_to_pixels(Rect::new(960, 0, 10, 10), (960, 540), (1920, 1080)),
            None
        );
        assert_eq!(logical_to_pixels(Rect::new(0, 0, 10, 10), (0, 0), (1920, 1080)), None);
    }

    #[test]
    fn clip_keeps_the_inside() {
        assert_eq!(Rect::new(-2, -2, 5, 5).clip(10, 10), Some(Rect::new(0, 0, 3, 3)));
        assert_eq!(Rect::new(8, 8, 5, 5).clip(10, 10), Some(Rect::new(8, 8, 2, 2)));
        assert_eq!(Rect::new(3, 3, 0, 4).clip(10, 10), None);
        assert_eq!(Rect::new(10, 0, 4, 4).clip(10, 10), None);
    }
}

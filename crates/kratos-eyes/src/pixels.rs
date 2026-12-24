//! Blank, shrink and JPEG-encode a frame. Area averaging keeps small screen
//! text readable after the downscale.

use crate::Bgra;
use image::codecs::jpeg::JpegEncoder;

/// A rectangle in frame pixels; it may reach outside the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Paint `rects` black (a window that must not be seen).
pub fn blank(data: &mut [u8], width: u32, height: u32, rects: &[Rect]) {
    let (fw, fh) = (i64::from(width), i64::from(height));
    for r in rects {
        let x0 = i64::from(r.x).clamp(0, fw) as usize;
        let x1 = (i64::from(r.x) + i64::from(r.w)).clamp(0, fw) as usize;
        let y0 = i64::from(r.y).clamp(0, fh) as usize;
        let y1 = (i64::from(r.y) + i64::from(r.h)).clamp(0, fh) as usize;
        for y in y0..y1 {
            let row = y * width as usize * 4;
            if let Some(line) = data.get_mut(row + x0 * 4..row + x1.max(x0) * 4) {
                for px in line.chunks_exact_mut(4) {
                    px.copy_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
    }
}

/// The size a `width` x `height` frame is sent at: the longer edge at most
/// `long_edge`, never enlarged.
pub fn target_size(width: u32, height: u32, long_edge: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest == 0 || longest <= long_edge {
        return (width, height);
    }
    let scale = |v: u32| ((u64::from(v) * u64::from(long_edge) + u64::from(longest) / 2) / u64::from(longest)).max(1) as u32;
    (scale(width), scale(height))
}

/// For each target pixel: the first source pixel and the weights (summing to
/// 256) of the source pixels it covers.
fn taps(src: usize, dst: usize) -> Vec<(usize, Vec<u16>)> {
    (0..dst)
        .map(|i| {
            // positions in units of 1/dst source pixels
            let (a, b) = (i * src, (i + 1) * src);
            let first = a / dst;
            let last = (b - 1) / dst;
            let mut weights: Vec<u16> = (first..=last)
                .map(|s| {
                    let cover = b.min((s + 1) * dst) - a.max(s * dst);
                    (cover * 256 / src) as u16
                })
                .collect();
            let short = 256 - weights.iter().sum::<u16>();
            if let Some(w) = weights.iter_mut().max() {
                *w += short;
            }
            (first, weights)
        })
        .collect()
}

/// Area-average `frame` down to `dw` x `dh` RGB.
fn shrink_to_rgb(frame: Bgra<'_>, dw: u32, dh: u32) -> Vec<u8> {
    let (sw, sh, dw, dh) = (frame.width as usize, frame.height as usize, dw as usize, dh as usize);
    if (sw, sh) == (dw, dh) {
        let mut out = Vec::with_capacity(dw * dh * 3);
        for px in frame.data[..sw * sh * 4].chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        return out;
    }
    let (xs, ys) = (taps(sw, dw), taps(sh, dh));
    let mut out = vec![0u8; dw * dh * 3];
    let mut line = vec![0u32; dw * 3];
    let mut acc = vec![0u32; dw * 3];
    for (dy, (y0, wy)) in ys.iter().enumerate() {
        acc.fill(0);
        for (k, &weight_y) in wy.iter().enumerate() {
            let row = &frame.data[(y0 + k) * sw * 4..(y0 + k + 1) * sw * 4];
            for ((x0, wx), rgb) in xs.iter().zip(line.chunks_exact_mut(3)) {
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                for (px, &weight_x) in row[x0 * 4..].chunks_exact(4).zip(wx) {
                    let w = u32::from(weight_x);
                    b += u32::from(px[0]) * w;
                    g += u32::from(px[1]) * w;
                    r += u32::from(px[2]) * w;
                }
                rgb.copy_from_slice(&[r, g, b]);
            }
            for (a, v) in acc.iter_mut().zip(&line) {
                *a += v * u32::from(weight_y);
            }
        }
        for (o, a) in out[dy * dw * 3..(dy + 1) * dw * 3].iter_mut().zip(&acc) {
            *o = ((a + 0x8000) >> 16) as u8;
        }
    }
    out
}

/// A JPEG ready to send, with its pixel size.
pub struct Encoded {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Shrink to `long_edge` and encode at `quality` (1..=100).
pub fn encode(frame: Bgra<'_>, long_edge: u32, quality: u8) -> Result<Encoded, String> {
    if !frame.is_valid() {
        return Err("the captured picture is incomplete".into());
    }
    let (width, height) = target_size(frame.width, frame.height, long_edge.max(64));
    let rgb = shrink_to_rgb(frame, width, height);
    let mut jpeg = Vec::with_capacity(rgb.len() / 12);
    JpegEncoder::new_with_quality(&mut jpeg, quality.clamp(1, 100))
        .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|e| format!("JPEG encoding failed: {e}"))?;
    Ok(Encoded { jpeg, width, height })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::tests::{flat, paint};

    #[test]
    fn sizes_keep_the_aspect_and_never_grow() {
        assert_eq!(target_size(1920, 1080, 1280), (1280, 720));
        assert_eq!(target_size(1080, 1920, 1280), (720, 1280));
        assert_eq!(target_size(800, 600, 1280), (800, 600));
        assert_eq!(target_size(3840, 2160, 768), (768, 432));
    }

    #[test]
    fn weights_cover_every_target_pixel_fully() {
        for (s, d) in [(1920, 1280), (1080, 720), (2560, 768), (7, 3)] {
            for (first, w) in taps(s, d) {
                assert_eq!(w.iter().sum::<u16>(), 256, "{s}->{d}");
                assert!(first + w.len() <= s);
            }
        }
    }

    #[test]
    fn averaging_keeps_flat_colour_and_mixes_edges() {
        let mut buf = flat(4, 2, 100);
        assert!(shrink_to_rgb(Bgra { data: &buf, width: 4, height: 2 }, 2, 1).iter().all(|v| *v == 100));
        // a white column next to a black one averages to grey
        for y in 0..2 {
            let row = y * 4 * 4;
            buf[row..row + 4].fill(255);
            buf[row + 4..row + 8].fill(0);
        }
        let out = shrink_to_rgb(Bgra { data: &buf, width: 4, height: 2 }, 2, 1);
        assert!((126..=129).contains(&out[0]), "{}", out[0]);
    }

    #[test]
    fn blanked_areas_are_black_and_clipped() {
        let mut buf = flat(8, 8, 255);
        blank(&mut buf, 8, 8, &[Rect { x: -4, y: 6, w: 8, h: 100 }, Rect { x: 20, y: 0, w: 4, h: 4 }]);
        assert_eq!(&buf[6 * 8 * 4..6 * 8 * 4 + 4], &[0, 0, 0, 255]);
        assert_eq!(&buf[(6 * 8 + 4) * 4..(6 * 8 + 4) * 4 + 4], &[255, 255, 255, 255]);
        assert_eq!(&buf[..4], &[255, 255, 255, 255]);
    }

    #[test]
    fn encodes_a_real_jpeg_at_the_target_size() {
        let mut buf = flat(640, 360, 240);
        paint(&mut buf, 640, 100, 100, 50, 10);
        let out = encode(Bgra { data: &buf, width: 640, height: 360 }, 320, 70).unwrap();
        assert_eq!((out.width, out.height), (320, 180));
        assert_eq!(&out.jpeg[..2], &[0xff, 0xd8]);
        assert!(encode(Bgra { data: &buf, width: 6400, height: 360 }, 320, 70).is_err());
    }
}

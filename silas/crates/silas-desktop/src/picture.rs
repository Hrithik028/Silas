//! Pictures of a window, small enough for a model.
use anyhow::{ensure, Context, Result};

/// The longest side models read without shrinking the picture themselves.
pub const MAX_SIDE: usize = 1568;
/// Under the 5 MB that providers take, once written as base64.
const MAX_BYTES: usize = 3_500_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub png: Vec<u8>,
    pub width: usize,
    pub height: usize,
}

/// Averages `rgb` down to `width` by `height`.
fn shrink(rgb: &[u8], from: (usize, usize), to: (usize, usize)) -> Vec<u8> {
    let mut out = Vec::with_capacity(to.0 * to.1 * 3);
    let span = |i: usize, from: usize, to: usize| (i * from / to)..((i + 1) * from).div_ceil(to).min(from);
    for y in 0..to.1 {
        for x in 0..to.0 {
            let (mut sum, mut count) = ([0u32; 3], 0);
            for row in span(y, from.1, to.1) {
                for column in span(x, from.0, to.0) {
                    let at = (row * from.0 + column) * 3;
                    for (total, value) in sum.iter_mut().zip(&rgb[at..at + 3]) {
                        *total += u32::from(*value);
                    }
                    count += 1;
                }
            }
            out.extend(sum.map(|total| (total / count) as u8));
        }
    }
    out
}

fn encode(rgb: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, u32::try_from(width)?, u32::try_from(height)?);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgb)?;
    writer.finish()?;
    Ok(png)
}

/// Makes a picture from Windows' pixels: blue, green, red and an unused byte, top row first.
pub fn from_bgra(pixels: &[u8], width: usize, height: usize) -> Result<Picture> {
    ensure!(width > 0 && height > 0 && pixels.len() == width * height * 4, "The picture came back empty.");
    let rgb: Vec<u8> = pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
    let mut side = MAX_SIDE;
    loop {
        let longest = width.max(height);
        let fit = |length: usize| if longest <= side { length } else { (length * side / longest).max(1) };
        let (w, h) = (fit(width), fit(height));
        let png = if (w, h) == (width, height) { encode(&rgb, w, h) } else { encode(&shrink(&rgb, (width, height), (w, h)), w, h) };
        let png = png.context("Make the picture")?;
        if png.len() <= MAX_BYTES || side < 400 {
            return Ok(Picture { png, width: w, height: h });
        }
        side = side * 3 / 4;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(picture: &Picture) -> Vec<u8> {
        let mut reader = png::Decoder::new(std::io::Cursor::new(&picture.png)).read_info().unwrap();
        let mut out = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut out).unwrap();
        out
    }

    #[test]
    fn small_pictures_keep_every_pixel_in_the_right_colour() {
        let picture = from_bgra(&[255, 0, 0, 0, 0, 0, 255, 9], 2, 1).unwrap();
        assert_eq!((picture.width, picture.height), (2, 1));
        assert_eq!(decode(&picture), [0, 0, 255, 255, 0, 0]);
    }

    #[test]
    fn large_pictures_fit_the_limit_and_keep_their_shape() {
        let picture = from_bgra(&vec![200; 3840 * 2160 * 4], 3840, 2160).unwrap();
        assert_eq!((picture.width, picture.height), (1568, 882));
        assert!(decode(&picture).iter().all(|value| *value == 200));
        let mut seed = 1_u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        };
        let noisy: Vec<u8> = (0..1568 * 1568 * 4).map(|_| noise()).collect();
        assert!(from_bgra(&noisy, 1568, 1568).unwrap().png.len() <= MAX_BYTES);
        assert!(from_bgra(&[], 0, 0).is_err());
    }
}

//! Conversion entre le PNG du protocole et les images de Windows.

use std::io::{self, Cursor};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Graphics::Gdi::{
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, GetDIBits,
    GetObjectW,
};

/// Une image minuscule une fois comprimée peut remplir la mémoire : au-delà, soit
/// plus que deux écrans 8K, elle est refusée.
const MAX_PIXELS: u64 = 64 << 20;
const MAX_SIDE: u32 = 1 << 15;

const WHITE: u32 = 255;

#[derive(PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    /// Rouge, vert, bleu et opacité, de haut en bas.
    pixels: Vec<[u8; 4]>,
}

fn is_reasonable(width: u32, height: u32) -> bool {
    (1..=MAX_SIDE).contains(&width)
        && (1..=MAX_SIDE).contains(&height)
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl Image {
    pub fn from_png(bytes: &[u8]) -> io::Result<Self> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(
            png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
        );
        let mut reader = decoder.read_info()?;
        let (width, height) = reader.info().size();
        if !is_reasonable(width, height) {
            return Err(invalid("image trop grande"));
        }
        let size = reader.output_buffer_size();
        let mut data = vec![0; size.ok_or_else(|| invalid("image trop grande"))?];
        let frame = reader.next_frame(&mut data)?;
        data.truncate(frame.buffer_size());
        let pixels: Vec<[u8; 4]> = match frame.color_type {
            png::ColorType::Rgba => data.as_chunks().0.to_vec(),
            png::ColorType::Rgb => {
                let pixels = data.as_chunks().0.iter();
                pixels.map(|&[r, g, b]| [r, g, b, 255]).collect()
            }
            png::ColorType::GrayscaleAlpha => {
                let pixels = data.as_chunks().0.iter();
                pixels.map(|&[gray, a]| [gray, gray, gray, a]).collect()
            }
            png::ColorType::Grayscale => data.iter().map(|&g| [g, g, g, 255]).collect(),
            png::ColorType::Indexed => return Err(invalid("palette non convertie")),
        };
        if pixels.len() as u64 != u64::from(width) * u64::from(height) {
            return Err(invalid("image incomplète"));
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn to_png(&self) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, self.width, self.height);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        // Une capture d'écran n'a pas de transparence.
        let is_opaque = self.pixels.iter().all(|pixel| pixel[3] == 255);
        encoder.set_color(match is_opaque {
            true => png::ColorType::Rgb,
            false => png::ColorType::Rgba,
        });
        let mut writer = encoder.write_header().ok()?;
        if is_opaque {
            let pixels = self.pixels.iter().flat_map(|&[r, g, b, _]| [r, g, b]);
            writer.write_image_data(&pixels.collect::<Vec<u8>>())
        } else {
            writer.write_image_data(self.pixels.as_flattened())
        }
        .ok()?;
        writer.finish().ok()?;
        Some(bytes)
    }

    /// En-tête puis pixels, de bas en haut, sur fond blanc : la transparence
    /// n'existe pas dans ce format.
    pub fn to_dib(&self) -> Vec<u8> {
        let header = header(self.width, self.height.cast_signed());
        let mut dib = Vec::with_capacity(size_of_val(&header) + self.pixels.len() * 4);
        dib.extend(header.biSize.to_le_bytes());
        dib.extend(header.biWidth.to_le_bytes());
        dib.extend(header.biHeight.to_le_bytes());
        dib.extend(header.biPlanes.to_le_bytes());
        dib.extend(header.biBitCount.to_le_bytes());
        // Sans compression ; le reste n'a pas besoin d'être précisé.
        dib.resize(header.biSize as usize, 0);
        for row in self.pixels.chunks(self.width as usize).rev() {
            dib.extend(row.iter().flat_map(|&[r, g, b, a]| {
                let on_white = |value: u8| {
                    let a = u32::from(a);
                    ((u32::from(value) * a + WHITE * (WHITE - a) + WHITE / 2) / WHITE) as u8
                };
                [on_white(b), on_white(g), on_white(r), 0]
            }));
        }
        dib
    }
}

/// Image de 32 bits par pixel, de haut en bas si `height` est négatif.
fn header(width: u32, height: i32) -> BITMAPINFOHEADER {
    BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width.cast_signed(),
        biHeight: height,
        biPlanes: 1,
        biBitCount: 32,
        ..Default::default()
    }
}

/// Lit une image de Windows, quel que soit son format interne.
///
/// # Safety
///
/// `bitmap` est nul, ou une image (`HBITMAP`) qui existe pendant l'appel.
pub unsafe fn from_bitmap(bitmap: HANDLE) -> Option<Image> {
    let mut details = BITMAP::default();
    // SAFETY: `details` a la taille annoncée ; l'appel échoue pour une image nulle.
    let len = unsafe {
        let size = size_of_val(&details) as i32;
        GetObjectW(bitmap, size, (&raw mut details).cast())
    };
    let (width, height) = (
        details.bmWidth.cast_unsigned(),
        details.bmHeight.cast_unsigned(),
    );
    if len == 0 || !is_reasonable(width, height) {
        return None;
    }
    let mut info = BITMAPINFO {
        bmiHeader: header(width, -details.bmHeight),
        ..Default::default()
    };
    let mut pixels = vec![[0_u8; 4]; width as usize * height as usize];
    // SAFETY: `pixels` a la place de `height` lignes de `width` pixels de 32 bits,
    // comme `info` le demande.
    let rows = unsafe {
        let context = CreateCompatibleDC(null_mut());
        let target = pixels.as_mut_ptr().cast();
        let rows = GetDIBits(
            context,
            bitmap,
            0,
            height,
            target,
            &mut info,
            DIB_RGB_COLORS,
        );
        DeleteDC(context);
        rows
    };
    if rows.cast_unsigned() != height {
        return None;
    }
    for pixel in &mut pixels {
        let [b, g, r, _] = *pixel;
        *pixel = [r, g, b, 255];
    }
    Some(Image {
        width,
        height,
        pixels,
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const GRAY: [u8; 4] = [1, 2, 3, 255];

    /// Chaque bord est différent : une image retournée se verrait.
    pub fn sample() -> Image {
        Image {
            width: 3,
            height: 2,
            pixels: vec![RED, BLUE, GRAY, [0, 0, 0, 0], [0, 0, 0, 51], RED],
        }
    }

    /// La même, posée sur du blanc.
    pub fn flat_sample() -> Image {
        Image {
            pixels: vec![RED, BLUE, GRAY, [255; 4], [204, 204, 204, 255], RED],
            ..sample()
        }
    }

    #[test]
    fn every_kind_of_png_is_read() {
        use png::{BitDepth, ColorType};
        let kinds = [
            (ColorType::Grayscale, BitDepth::One, &[0b0100_0000][..]),
            (
                ColorType::GrayscaleAlpha,
                BitDepth::Eight,
                &[0, 255, 255, 255],
            ),
            (
                ColorType::Rgb,
                BitDepth::Sixteen,
                &[0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255],
            ),
            (ColorType::Indexed, BitDepth::Eight, &[1, 0]),
        ];
        for (color, depth, data) in kinds {
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(color);
            encoder.set_depth(depth);
            if color == ColorType::Indexed {
                encoder.set_palette(vec![255, 255, 255, 0, 0, 0]);
            }
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(data).unwrap();
            writer.finish().unwrap();
            let image = Image::from_png(&bytes).unwrap();
            assert!(image.pixels == [[0, 0, 0, 255], [255; 4]], "{color:?}");
        }
    }

    #[test]
    fn a_huge_image_is_refused_before_it_fills_the_memory() {
        let mut bytes = Vec::new();
        let encoder = png::Encoder::new(&mut bytes, 1 << 14, 1 << 14);
        drop(encoder.write_header().unwrap());
        assert!(Image::from_png(&bytes).is_err());
        assert!(!is_reasonable(0, 1) && !is_reasonable(MAX_SIDE + 1, 1));
        assert!(is_reasonable(7680, 4320));
    }
}

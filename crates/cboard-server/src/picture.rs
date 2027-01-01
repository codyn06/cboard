//! Checks and cleans pictures uploaded into a project (#342).

/// Largest accepted upload.
pub const MAX_UPLOAD: usize = 20 * 1024 * 1024;
/// Largest width or height in pixels, and largest number of pixels: a small file must not decode
/// to a gigantic picture.
pub const MAX_SIDE: u32 = 8192;
pub const MAX_PIXELS: u64 = 40_000_000;

use image::{
    codecs::{jpeg::JpegEncoder, png::PngEncoder, webp::WebPEncoder},
    DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader,
};
use std::io::Cursor;

/// Why a file was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Not a still PNG, JPEG or WebP.
    Type,
    Damaged,
    TooLarge(u32, u32),
}

/// What the bytes are. The size is the one the picture is seen at, its orientation applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub mime: &'static str,
    pub w: u32,
    pub h: u32,
}

fn format_of(data: &[u8]) -> Result<(ImageFormat, &'static str), Refused> {
    Ok(match data {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => (ImageFormat::Png, "image/png"),
        [0xff, 0xd8, 0xff, ..] => (ImageFormat::Jpeg, "image/jpeg"),
        // An animation decodes to every frame at once, so its size has no bound here.
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', b'V', b'P', b'8', b'X', _, _, _, _, flags, ..]
            if flags & 0x02 != 0 =>
        {
            return Err(Refused::Type)
        }
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => {
            (ImageFormat::WebP, "image/webp")
        }
        _ => return Err(Refused::Type),
    })
}

fn open(data: &[u8]) -> Result<(impl ImageDecoder + '_, ImageFormat, Info), Refused> {
    let (format, mime) = format_of(data)?;
    let mut decoder = ImageReader::with_format(Cursor::new(data), format)
        .into_decoder()
        .map_err(|_| Refused::Damaged)?;
    let (mut w, mut h) = decoder.dimensions();
    if w == 0 || h == 0 {
        return Err(Refused::Damaged);
    }
    if w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(Refused::TooLarge(w, h));
    }
    // The orientations from 5 up turn the picture on its side.
    if decoder
        .orientation()
        .map_err(|_| Refused::Damaged)?
        .to_exif()
        >= 5
    {
        std::mem::swap(&mut w, &mut h);
    }
    Ok((decoder, format, Info { mime, w, h }))
}

/// Type and size from the header, without decoding the pixels.
pub fn inspect(data: &[u8]) -> Result<Info, Refused> {
    open(data).map(|(_, _, info)| info)
}

/// The bytes to store for an uploaded file: its metadata (where a photo was taken) dropped, and
/// otherwise as it came. A turned photo is the one exception: it is re-encoded upright, since not
/// every reader of the file knows the tag that says so.
pub fn prepare(data: &[u8]) -> Result<(Vec<u8>, Info), Refused> {
    let (mut decoder, format, info) = open(data)?;
    let orientation = decoder.orientation().map_err(|_| Refused::Damaged)?;
    let profile = decoder.icc_profile().map_err(|_| Refused::Damaged)?;
    // Decoded whether or not it is kept: a damaged file is refused now, not at every look.
    let mut pixels = DynamicImage::from_decoder(decoder).map_err(|_| Refused::Damaged)?;
    let clean = if orientation.to_exif() == 1 {
        match format {
            ImageFormat::Png => strip_png(data),
            ImageFormat::Jpeg => strip_jpeg(data),
            _ => strip_webp(data),
        }
        .ok_or(Refused::Damaged)?
    } else {
        pixels.apply_orientation(orientation);
        encode(&pixels, format, profile).ok_or(Refused::Damaged)?
    };
    Ok((clean, info))
}

fn encode(pixels: &DynamicImage, format: ImageFormat, profile: Option<Vec<u8>>) -> Option<Vec<u8>> {
    fn write(
        mut encoder: impl ImageEncoder,
        pixels: &DynamicImage,
        profile: Option<Vec<u8>>,
    ) -> Option<()> {
        if let Some(profile) = profile {
            // An encoder that takes no colour profile writes the picture without it.
            let _ = encoder.set_icc_profile(profile);
        }
        pixels.write_with_encoder(encoder).ok()
    }
    let mut out = Vec::new();
    match format {
        ImageFormat::Png => write(PngEncoder::new(&mut out), pixels, profile),
        ImageFormat::Jpeg => write(JpegEncoder::new_with_quality(&mut out, 95), pixels, profile),
        _ => write(WebPEncoder::new_lossless(&mut out), pixels, profile),
    }?;
    Some(out)
}

/// The PNG without its text, time and EXIF chunks, and nothing after its end.
fn strip_png(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = data.get(..8)?.to_vec();
    let mut at = 8;
    loop {
        let len = u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize;
        let chunk = data.get(at..at.checked_add(len)?.checked_add(12)?)?;
        let kind = &chunk[4..8];
        if !matches!(kind, b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt" | b"tIME") {
            out.extend_from_slice(chunk);
        }
        if kind == b"IEND" {
            return Some(out);
        }
        at += chunk.len();
    }
}

/// The JPEG with only the segments that say how to show it, and nothing after its end: phones
/// append further pictures and films there, each with metadata of its own.
fn strip_jpeg(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = data.get(..2)?.to_vec();
    let mut at = 2;
    loop {
        if *data.get(at)? != 0xff {
            return None;
        }
        let marker = *data.get(at + 1)?;
        match marker {
            0xff => at += 1,
            0xd9 => {
                out.extend_from_slice(&[0xff, 0xd9]);
                return Some(out);
            }
            0x01 | 0xd0..=0xd7 => {
                out.extend_from_slice(&data[at..at + 2]);
                at += 2;
            }
            _ => {
                let len = u16::from_be_bytes([*data.get(at + 2)?, *data.get(at + 3)?]) as usize;
                let segment = data.get(at..at + 2 + len.max(2))?;
                let body = &segment[4..];
                let kept = match marker {
                    // JFIF, the colour profile and Adobe's colour transform.
                    0xe0 | 0xee => true,
                    0xe2 => body.starts_with(b"ICC_PROFILE\0"),
                    0xe1..=0xef | 0xfe => false,
                    _ => true,
                };
                if kept {
                    out.extend_from_slice(segment);
                }
                at += segment.len();
                if marker == 0xda {
                    // The scan's data runs to the next marker that is not part of it.
                    let end = at
                        + data[at..].windows(2).position(|w| {
                            w[0] == 0xff && !matches!(w[1], 0x00 | 0xd0..=0xd7 | 0xff)
                        })?;
                    out.extend_from_slice(&data[at..end]);
                    at = end;
                }
            }
        }
    }
}

/// The WebP without its EXIF, XMP and unknown chunks.
fn strip_webp(data: &[u8]) -> Option<Vec<u8>> {
    let end = 8 + u32::from_le_bytes(data.get(4..8)?.try_into().ok()?) as usize;
    let data = data.get(..end.min(data.len()))?;
    let mut out = data.get(..12)?.to_vec();
    let mut at = 12;
    while at + 8 <= data.len() {
        let len = u32::from_le_bytes(data[at + 4..at + 8].try_into().ok()?) as usize;
        let body_end = (at + 8).checked_add(len)?;
        data.get(..body_end)?;
        let next = (body_end + (len & 1)).min(data.len());
        let kind = &data[at..at + 4];
        if matches!(
            kind,
            b"VP8 " | b"VP8L" | b"VP8X" | b"ALPH" | b"ICCP" | b"ANIM" | b"ANMF"
        ) {
            let start = out.len();
            out.extend_from_slice(&data[at..next]);
            if kind == b"VP8X" {
                // No EXIF and no XMP any more.
                *out.get_mut(start + 8)? &= !0x0c;
            }
        }
        at = next;
    }
    let size = u32::try_from(out.len() - 8).ok()?;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

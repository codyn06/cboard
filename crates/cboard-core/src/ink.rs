//! Immutable quantized ink-stroke blob codec (no deps beyond std).
//!
//! Layout (all little-endian), 45-byte header then points:
//!
//! | off | size | field |
//! |-----|------|-------|
//! | 0   | 3    | magic "CBI" |
//! | 3   | 1    | version (1) |
//! | 4   | 1    | tool (0 pen, 1 highlighter, 2 eraser-marker) |
//! | 5   | 4    | color RGBA u32 |
//! | 9   | 4    | width f32 |
//! | 13  | 16   | bbox min_x, min_y, max_x, max_y (f32) |
//! | 29  | 8    | origin x0, y0 (f32; the bbox min) |
//! | 37  | 4    | scale f32 (world units per quantum) |
//! | 41  | 4    | point count u32 |
//!
//! Each point: `dx:i16 dy:i16` (quantized delta from the previous quantized point; the
//! first point's previous is (0,0), i.e. the origin), then `pressure:u8 tilt_x:u8 tilt_y:u8`.
//! A delta of exactly +-32767 is direct. When either delta would not fit (|d| > 32767), the point
//! is written as the RESET escape instead: `i16::MIN, x:i32, y:i32` (absolute quantized
//! coordinates relative to the origin; no `dy` field). `dy == i16::MIN` is invalid.
//!
//! Empty stroke (0 points) is valid: bbox, origin are all zeros.

pub const MAGIC: [u8; 3] = *b"CBI";
pub const VERSION: u8 = 1;
pub const HEADER_LEN: usize = 45;
const ESCAPE: i16 = i16::MIN;
const MIN_POINT_BYTES: usize = 7;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InkError {
    #[error("not an ink blob (bad magic)")]
    BadMagic,
    #[error("unsupported ink version {0}")]
    UnsupportedVersion(u8),
    #[error("unknown ink tool {0}")]
    UnknownTool(u8),
    #[error("truncated ink blob")]
    Truncated,
    #[error("trailing bytes after ink points")]
    TrailingBytes,
    #[error("invalid delta escape")]
    InvalidEscape,
    #[error("scale must be finite and > 0")]
    InvalidScale,
    #[error("non-finite coordinate")]
    NonFinite,
    #[error("coordinate out of quantized range")]
    OutOfRange,
    #[error("too many points")]
    TooManyPoints,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InkTool {
    Pen = 0,
    Highlighter = 1,
    EraserMarker = 2,
}

impl InkTool {
    fn from_u8(b: u8) -> Result<Self, InkError> {
        match b {
            0 => Ok(Self::Pen),
            1 => Ok(Self::Highlighter),
            2 => Ok(Self::EraserMarker),
            other => Err(InkError::UnknownTool(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InkPoint {
    pub x: f32,
    pub y: f32,
    /// 0.0..=1.0 (clamped on encode)
    pub pressure: f32,
    /// degrees, -90..=90 (clamped on encode)
    pub tilt_x: f32,
    pub tilt_y: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InkStroke {
    pub tool: InkTool,
    pub color: u32,
    pub width: f32,
    pub points: Vec<InkPoint>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecodedStroke {
    pub tool: InkTool,
    pub color: u32,
    pub width: f32,
    /// min_x, min_y, max_x, max_y
    pub bbox: [f32; 4],
    pub origin: (f32, f32),
    pub scale: f32,
    pub points: Vec<InkPoint>,
}

pub fn quantize_pressure(p: f32) -> u8 {
    // NaN saturates to 0 via `as`.
    (p.clamp(0.0, 1.0) * 255.0).round() as u8
}

pub fn quantize_tilt(t: f32) -> u8 {
    ((t.clamp(-90.0, 90.0) + 90.0) / 180.0 * 255.0).round() as u8
}

fn dequantize_pressure(b: u8) -> f32 {
    f32::from(b) / 255.0
}

fn dequantize_tilt(b: u8) -> f32 {
    f32::from(b) / 255.0 * 180.0 - 90.0
}

fn quant(v: f32, origin: f32, scale: f32) -> Result<i32, InkError> {
    let q = ((f64::from(v) - f64::from(origin)) / f64::from(scale)).round();
    if q.abs() > f64::from(i32::MAX) {
        return Err(InkError::OutOfRange);
    }
    Ok(q as i32)
}

pub fn encode(stroke: &InkStroke, scale: f32) -> Result<Vec<u8>, InkError> {
    if !(scale.is_finite() && scale > 0.0) {
        return Err(InkError::InvalidScale);
    }
    if u32::try_from(stroke.points.len()).is_err() {
        return Err(InkError::TooManyPoints);
    }
    if stroke
        .points
        .iter()
        .any(|p| !p.x.is_finite() || !p.y.is_finite())
    {
        return Err(InkError::NonFinite);
    }
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    if let Some(first) = stroke.points.first() {
        (min_x, min_y, max_x, max_y) = (first.x, first.y, first.x, first.y);
        for p in &stroke.points {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
    }
    let mut out = Vec::with_capacity(HEADER_LEN + stroke.points.len() * MIN_POINT_BYTES);
    out.extend_from_slice(&MAGIC);
    out.push(VERSION);
    out.push(stroke.tool as u8);
    out.extend_from_slice(&stroke.color.to_le_bytes());
    out.extend_from_slice(&stroke.width.to_le_bytes());
    for v in [min_x, min_y, max_x, max_y, min_x, min_y, scale] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&(stroke.points.len() as u32).to_le_bytes());

    let (mut px, mut py) = (0i64, 0i64);
    for p in &stroke.points {
        let qx = quant(p.x, min_x, scale)?;
        let qy = quant(p.y, min_y, scale)?;
        let dx = i64::from(qx) - px;
        let dy = i64::from(qy) - py;
        if dx.abs() <= 32767 && dy.abs() <= 32767 {
            out.extend_from_slice(&(dx as i16).to_le_bytes());
            out.extend_from_slice(&(dy as i16).to_le_bytes());
        } else {
            out.extend_from_slice(&ESCAPE.to_le_bytes());
            out.extend_from_slice(&qx.to_le_bytes());
            out.extend_from_slice(&qy.to_le_bytes());
        }
        out.push(quantize_pressure(p.pressure));
        out.push(quantize_tilt(p.tilt_x));
        out.push(quantize_tilt(p.tilt_y));
        px = i64::from(qx);
        py = i64::from(qy);
    }
    Ok(out)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], InkError> {
        if self.0.len() < n {
            return Err(InkError::Truncated);
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8, InkError> {
        Ok(self.take(1)?[0])
    }
    fn arr4(&mut self) -> Result<[u8; 4], InkError> {
        let mut a = [0u8; 4];
        a.copy_from_slice(self.take(4)?);
        Ok(a)
    }
    fn u32(&mut self) -> Result<u32, InkError> {
        Ok(u32::from_le_bytes(self.arr4()?))
    }
    fn i32(&mut self) -> Result<i32, InkError> {
        Ok(i32::from_le_bytes(self.arr4()?))
    }
    fn f32(&mut self) -> Result<f32, InkError> {
        Ok(f32::from_le_bytes(self.arr4()?))
    }
    fn i16(&mut self) -> Result<i16, InkError> {
        let b = self.take(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }
}

pub fn decode(bytes: &[u8]) -> Result<DecodedStroke, InkError> {
    let mut r = Reader(bytes);
    if r.take(3)? != MAGIC {
        return Err(InkError::BadMagic);
    }
    let version = r.u8()?;
    if version != VERSION {
        return Err(InkError::UnsupportedVersion(version));
    }
    let tool = InkTool::from_u8(r.u8()?)?;
    let color = r.u32()?;
    let width = r.f32()?;
    let bbox = [r.f32()?, r.f32()?, r.f32()?, r.f32()?];
    let origin = (r.f32()?, r.f32()?);
    let scale = r.f32()?;
    if !(scale.is_finite() && scale > 0.0) {
        return Err(InkError::InvalidScale);
    }
    let count = r.u32()? as usize;
    // Bound the allocation by the bytes actually present.
    if count > r.0.len() / MIN_POINT_BYTES {
        return Err(InkError::Truncated);
    }
    let mut points = Vec::with_capacity(count);
    let (mut px, mut py) = (0i64, 0i64);
    for _ in 0..count {
        let dx = r.i16()?;
        if dx == ESCAPE {
            px = i64::from(r.i32()?);
            py = i64::from(r.i32()?);
        } else {
            let dy = r.i16()?;
            if dy == ESCAPE {
                return Err(InkError::InvalidEscape);
            }
            px += i64::from(dx);
            py += i64::from(dy);
        }
        let pressure = dequantize_pressure(r.u8()?);
        let tilt_x = dequantize_tilt(r.u8()?);
        let tilt_y = dequantize_tilt(r.u8()?);
        points.push(InkPoint {
            x: (f64::from(origin.0) + px as f64 * f64::from(scale)) as f32,
            y: (f64::from(origin.1) + py as f64 * f64::from(scale)) as f32,
            pressure,
            tilt_x,
            tilt_y,
        });
    }
    if !r.0.is_empty() {
        return Err(InkError::TrailingBytes);
    }
    Ok(DecodedStroke {
        tool,
        color,
        width,
        bbox,
        origin,
        scale,
        points,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: f32, y: f32) -> InkPoint {
        InkPoint {
            x,
            y,
            pressure: 0.5,
            tilt_x: 0.0,
            tilt_y: 0.0,
        }
    }

    fn stroke(points: Vec<InkPoint>) -> InkStroke {
        InkStroke {
            tool: InkTool::Pen,
            color: 0x11223344,
            width: 2.5,
            points,
        }
    }

    #[test]
    fn round_trip_within_half_quantum() {
        let scale = 0.25;
        let pts: Vec<_> = (0..200)
            .map(|i| {
                let t = i as f32;
                pt(100.0 + t * 1.37 + (t * 0.3).sin(), -50.0 + t * 0.81)
            })
            .collect();
        let bytes = encode(&stroke(pts.clone()), scale).unwrap();
        let d = decode(&bytes).unwrap();
        assert_eq!(d.tool, InkTool::Pen);
        assert_eq!(d.color, 0x11223344);
        assert_eq!(d.width, 2.5);
        assert_eq!(d.scale, scale);
        assert_eq!(d.points.len(), pts.len());
        let tol = 0.5 * scale * 1.001;
        for (a, b) in pts.iter().zip(&d.points) {
            assert!((a.x - b.x).abs() <= tol, "{} vs {}", a.x, b.x);
            assert!((a.y - b.y).abs() <= tol, "{} vs {}", a.y, b.y);
        }
        let min_x = pts.iter().map(|p| p.x).fold(f32::MAX, f32::min);
        assert_eq!(d.bbox[0], min_x);
        assert_eq!(d.origin.0, min_x);
    }

    #[test]
    fn empty_and_single_point() {
        let bytes = encode(&stroke(vec![]), 1.0).unwrap();
        assert_eq!(bytes.len(), HEADER_LEN);
        let d = decode(&bytes).unwrap();
        assert!(d.points.is_empty());
        assert_eq!(d.bbox, [0.0; 4]);
        assert_eq!(d.origin, (0.0, 0.0));

        let d = decode(&encode(&stroke(vec![pt(7.0, -3.0)]), 0.5).unwrap()).unwrap();
        assert_eq!(d.points.len(), 1);
        assert_eq!(d.bbox, [7.0, -3.0, 7.0, -3.0]);
        assert_eq!((d.points[0].x, d.points[0].y), (7.0, -3.0));
    }

    fn two_point_delta(delta: f32) -> (Vec<u8>, DecodedStroke) {
        // scale 1.0 so quantized == world; origin = min = 0.
        let bytes = encode(&stroke(vec![pt(0.0, 0.0), pt(delta, -delta)]), 1.0).unwrap();
        let d = decode(&bytes).unwrap();
        (bytes, d)
    }

    #[test]
    fn deltas_at_i16_boundary() {
        // Direct: header + 2 points * 7 bytes.
        for delta in [32767.0, -32767.0] {
            let (bytes, d) = two_point_delta(delta);
            // y is negated, so one axis goes negative: origin shifts, but both deltas are +-32767.
            assert_eq!(bytes.len(), HEADER_LEN + 14, "direct for {delta}");
            assert!((d.points[1].x - d.points[0].x - delta).abs() < 1e-3);
        }
        // Escape: each point costs i16 + i32 + i32 + 3 = 13 bytes (both points escape here,
        // the first because its offset from the origin is also out of i16 range).
        for delta in [32768.0, -32768.0, 100_000.0] {
            let (bytes, d) = two_point_delta(delta);
            assert_eq!(bytes.len(), HEADER_LEN + 26, "escape for {delta}");
            assert!((d.points[1].x - d.points[0].x - delta).abs() < 1e-2);
            assert!((d.points[1].y - d.points[0].y + delta).abs() < 1e-2);
        }
    }

    #[test]
    fn first_point_far_from_origin_uses_escape() {
        // Point 0 is the bbox min only when it is the min; make point 0 the max instead.
        let bytes = encode(&stroke(vec![pt(50_000.0, 50_000.0), pt(0.0, 0.0)]), 1.0).unwrap();
        let d = decode(&bytes).unwrap();
        assert_eq!(d.points[0].x, 50_000.0);
        assert_eq!(d.points[1].x, 0.0);
    }

    #[test]
    fn pressure_and_tilt_clamp() {
        let p = InkPoint {
            x: 0.0,
            y: 0.0,
            pressure: 9.0,
            tilt_x: -500.0,
            tilt_y: 500.0,
        };
        let d = decode(&encode(&stroke(vec![p]), 1.0).unwrap()).unwrap();
        assert_eq!(d.points[0].pressure, 1.0);
        assert_eq!(d.points[0].tilt_x, -90.0);
        assert_eq!(d.points[0].tilt_y, 90.0);
        let p = InkPoint {
            pressure: -1.0,
            tilt_x: 0.0,
            ..p
        };
        let d = decode(&encode(&stroke(vec![p]), 1.0).unwrap()).unwrap();
        assert_eq!(d.points[0].pressure, 0.0);
        assert!((d.points[0].tilt_x).abs() <= 180.0 / 255.0 / 2.0 + 1e-4);
    }

    #[test]
    fn rejects_bad_input() {
        let good = encode(&stroke(vec![pt(1.0, 2.0), pt(3.0, 4.0)]), 1.0).unwrap();
        let mut v = good.clone();
        v[3] = 2;
        assert_eq!(decode(&v), Err(InkError::UnsupportedVersion(2)));
        let mut v = good.clone();
        v[0] = b'X';
        assert_eq!(decode(&v), Err(InkError::BadMagic));
        let mut v = good.clone();
        v[4] = 9;
        assert_eq!(decode(&v), Err(InkError::UnknownTool(9)));
        let mut v = good.clone();
        v.push(0);
        assert_eq!(decode(&v), Err(InkError::TrailingBytes));
        let mut v = good.clone();
        v[41..45].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode(&v), Err(InkError::Truncated));
        assert_eq!(
            encode(&stroke(vec![pt(f32::NAN, 0.0)]), 1.0),
            Err(InkError::NonFinite)
        );
        assert_eq!(encode(&stroke(vec![]), 0.0), Err(InkError::InvalidScale));
        assert_eq!(
            encode(&stroke(vec![pt(0.0, 0.0), pt(1e12, 0.0)]), 1.0),
            Err(InkError::OutOfRange)
        );
    }

    #[test]
    fn decode_never_panics_on_truncation_or_noise() {
        let pts: Vec<_> = (0..20).map(|i| pt(i as f32 * 40_000.0, i as f32)).collect();
        let good = encode(&stroke(pts), 1.0).unwrap();
        for n in 0..good.len() {
            assert!(decode(&good[..n]).is_err(), "prefix {n} must fail");
        }
        assert!(decode(&good).is_ok());
        let mut s: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 33) as u32
        };
        for _ in 0..2000 {
            let len = (next() % 120) as usize;
            let mut buf: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            // Sometimes make the header plausible so the point parser runs.
            if len > HEADER_LEN && next() % 2 == 0 {
                buf[..4].copy_from_slice(&[b'C', b'B', b'I', 1]);
                buf[4] = (next() % 3) as u8;
                buf[37..41].copy_from_slice(&1.0f32.to_le_bytes());
                buf[41..45].copy_from_slice(&(next() % 8).to_le_bytes());
            }
            let _ = decode(&buf);
        }
    }
}

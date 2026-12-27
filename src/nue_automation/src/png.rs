//! A small PNG writer.
//!
//! The screen grab arrives from GDI as 24 bit BGR rows. It is turned into a
//! normal 8 bit truecolour PNG here, so the result can be handed to the
//! window as a data URL exactly like the C# capture did.

use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::io::Write;

/// One PNG chunk: length, type, payload, CRC of type+payload.
fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let mut crc_input = Vec::with_capacity(4 + payload.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(payload);
    out.extend_from_slice(&crc32fast::hash(&crc_input).to_be_bytes());
}

/// Encode a 24 bit BGR image as an 8 bit truecolour PNG.
///
/// `bgr` holds `width * height * 3` bytes, row after row, top row first.
pub fn encode_bgr(bgr: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(bgr.len() / 2 + 1024);
    out.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);

    // IHDR
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(2); // colour type: truecolour
    ihdr.push(0); // compression: deflate
    ihdr.push(0); // filter: adaptive
    ihdr.push(0); // interlace: none
    chunk(&mut out, b"IHDR", &ihdr);

    // The filtered raw image. Row 0 uses Sub, the rows after it use Up:
    // screenshots are strongly correlated both sideways and downwards.
    let stride = width as usize * 3;
    let mut raw: Vec<u8> = Vec::with_capacity((stride + 1) * height as usize);
    let mut previous = vec![0u8; stride];
    for y in 0..height as usize {
        let row = &bgr[y * stride..(y + 1) * stride];
        if y == 0 {
            raw.push(1); // Sub
            for x in 0..stride {
                let left = if x >= 3 { row[x - 3] } else { 0 };
                raw.push(row[x].wrapping_sub(left));
            }
        } else {
            raw.push(2); // Up
            for x in 0..stride {
                raw.push(row[x].wrapping_sub(previous[x]));
            }
        }
        previous.copy_from_slice(row);
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    let _ = encoder.write_all(&raw);
    let compressed = encoder.finish().unwrap_or_default();
    chunk(&mut out, b"IDAT", &compressed);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Standard base64 with padding, no line breaks.
pub fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    let mut chunks = data.chunks_exact(3);
    for c in &mut chunks {
        let n = ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(TABLE[(n >> 6) as usize & 63] as char);
        out.push(TABLE[n as usize & 63] as char);
    }
    let rem = chunks.remainder();
    match rem.len() {
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(TABLE[(n >> 18) as usize & 63] as char);
            out.push(TABLE[(n >> 12) as usize & 63] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(TABLE[(n >> 18) as usize & 63] as char);
            out.push(TABLE[(n >> 12) as usize & 63] as char);
            out.push(TABLE[(n >> 6) as usize & 63] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

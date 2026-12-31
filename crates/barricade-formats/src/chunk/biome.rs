//! Red channel of the 256×256 biome rasters shipped with Build 42.23.

use crate::zlib::{adler32, crc32_ieee};

const SIDE: usize = 256;
const RAW_BYTES: usize = (SIDE + 1) * SIDE;

pub(super) fn decode(png: &[u8]) -> Option<Vec<u8>> {
    let mut input = png.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let mut chunk = |kind: &[u8; 4]| {
        let len = u32::from_be_bytes(input.first_chunk()?.to_owned()) as usize;
        let (record, rest) = input.get(4..)?.split_at_checked(len.checked_add(4)?)?;
        let (crc, rest) = rest.split_first_chunk::<4>()?;
        if crc32_ieee(record) != u32::from_be_bytes(*crc) {
            return None;
        }
        input = rest;
        record.strip_prefix(kind)
    };
    let [0, 0, 1, 0, 0, 0, 1, 0, 8, color @ (0 | 3), 0, 0, 0] = chunk(b"IHDR")? else {
        return None;
    };
    let palette = if *color == 3 {
        let palette = chunk(b"PLTE")?;
        if palette.len() > 768 || !palette.len().is_multiple_of(3) {
            return None;
        }
        Some(palette)
    } else {
        None
    };
    let raw = inflate(chunk(b"IDAT")?)?;
    if !chunk(b"IEND")?.is_empty() || !input.is_empty() {
        return None;
    }
    let mut pixels = Vec::with_capacity(SIDE * SIDE);
    let mut above = [0; SIDE];
    for row in raw.as_chunks::<{ SIDE + 1 }>().0 {
        let (&filter, samples) = row.split_first()?;
        let mut left = 0;
        let mut diagonal = 0;
        for (sample, up) in samples.iter().zip(&mut above) {
            let prediction = match filter {
                0 => 0,
                1 => left,
                2 => *up,
                3 => (left & *up) + ((left ^ *up) >> 1),
                4 => {
                    let p = i16::from(left) + i16::from(*up) - i16::from(diagonal);
                    [left, *up, diagonal]
                        .into_iter()
                        .min_by_key(|&v| p.abs_diff(i16::from(v)))?
                }
                _ => return None,
            };
            left = sample.wrapping_add(prediction);
            diagonal = *up;
            *up = left;
            pixels.push(match palette {
                Some(colors) => *colors.get(usize::from(left) * 3)?,
                None => left,
            });
        }
    }
    Some(pixels)
}

struct Bits<'a> {
    data: &'a [u8],
    offset: usize,
}

impl Bits<'_> {
    fn read(&mut self, n: usize) -> Option<usize> {
        let mut value = 0;
        for bit in 0..n {
            let byte = *self.data.get(self.offset / 8)?;
            value |= usize::from((byte >> (self.offset % 8)) & 1) << bit;
            self.offset += 1;
        }
        Some(value)
    }
}

// Canonical DEFLATE codes, ordered by bit length then symbol number.
struct Codes {
    counts: [usize; 16],
    symbols: Vec<usize>,
}

impl Codes {
    fn new(lengths: &[usize]) -> Option<Self> {
        let mut counts = [0; 16];
        let mut symbols = Vec::with_capacity(lengths.len());
        let mut available = 1;
        for (n, count) in counts.iter_mut().enumerate().skip(1) {
            available *= 2;
            for (symbol, &len) in lengths.iter().enumerate() {
                if len == n {
                    if available == 0 {
                        return None;
                    }
                    available -= 1;
                    *count += 1;
                    symbols.push(symbol);
                }
            }
        }
        Some(Self { counts, symbols })
    }

    fn symbol(&self, bits: &mut Bits<'_>) -> Option<usize> {
        let (mut code, mut start) = (0, 0);
        for &count in &self.counts[1..] {
            code = 2 * code + bits.read(1)?;
            if code < count {
                return self.symbols.get(start + code).copied();
            }
            start += count;
            code -= count;
        }
        None
    }
}

fn dynamic_codes(bits: &mut Bits<'_>) -> Option<(Codes, Codes)> {
    let literals = 257 + bits.read(5)?;
    let total = literals + 1 + bits.read(5)?;
    let order = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut alphabet = [0; 19];
    for &i in order.iter().take(4 + bits.read(4)?) {
        *alphabet.get_mut(i)? = bits.read(3)?;
    }
    let codes = Codes::new(&alphabet)?;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let (len, count) = match codes.symbol(bits)? {
            16 => (*lengths.last()?, 3 + bits.read(2)?),
            17 => (0, 3 + bits.read(3)?),
            18 => (0, 11 + bits.read(7)?),
            n => (n, 1),
        };
        if count > total - lengths.len() {
            return None;
        }
        lengths.resize(lengths.len() + count, len);
    }
    if literals > 286 || *lengths.get(256)? == 0 {
        return None;
    }
    let (literal_lengths, distances) = lengths.split_at_checked(literals)?;
    Some((Codes::new(literal_lengths)?, Codes::new(distances)?))
}

// All stock biome files use dynamic Huffman blocks; cap expansion at one raster.
fn inflate(stream: &[u8]) -> Option<Vec<u8>> {
    let (data, checksum) = stream
        .strip_prefix(&[0x78, 0xda])?
        .split_last_chunk::<4>()?;
    let mut bits = Bits { data, offset: 0 };
    let mut out = Vec::with_capacity(RAW_BYTES);
    loop {
        let last = bits.read(1)?;
        if bits.read(2)? != 2 {
            return None;
        }
        let (lit, dist) = dynamic_codes(&mut bits)?;
        loop {
            let symbol = lit.symbol(&mut bits)?;
            if symbol == 256 {
                break;
            }
            if out.len() == RAW_BYTES {
                return None;
            }
            if symbol < 256 {
                out.push(symbol as u8);
                continue;
            }
            let length = match symbol {
                257..=264 => symbol - 254,
                265..=284 => {
                    let n = (symbol - 261) / 4;
                    3 + ((4 + (symbol - 265) % 4) << n) + bits.read(n)?
                }
                285 => 258,
                _ => return None,
            };
            let distance = match dist.symbol(&mut bits)? {
                d @ 0..=3 => d + 1,
                d @ 4..=29 => {
                    let n = d / 2 - 1;
                    1 + ((2 + d % 2) << n) + bits.read(n)?
                }
                _ => return None,
            };
            if distance > out.len() || length > RAW_BYTES - out.len() {
                return None;
            }
            for _ in 0..length {
                out.push(*out.get(out.len().checked_sub(distance)?)?);
            }
        }
        if last == 1 {
            break;
        }
    }
    (bits.offset.div_ceil(8) == data.len()
        && out.len() == RAW_BYTES
        && adler32(&out) == u32::from_be_bytes(*checksum))
    .then_some(out)
}

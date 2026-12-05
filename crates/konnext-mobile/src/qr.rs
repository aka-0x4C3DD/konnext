// Pure-Rust QR Version 3-L (29x29 modules, ECC Level L, 55 data + 15 ECC bytes) encoder.
// Renders crisp #111111 ink modules on #FFFFFF paper for Slint Image display.

use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

const QR_SIZE: usize = 29;
const DATA_CAP_CODEWORDS: usize = 55;
const ECC_CODEWORDS: usize = 15;
const MAX_BYTE_PAYLOAD: usize = 53;
const FORMAT_L_MASK0: u16 = 0b111_0111_1100_0100; // ECC L (01), Mask 0 (000) + BCH XOR 0x5412

#[derive(Clone)]
pub struct QrMatrix {
    pub size: usize,
    modules: Vec<bool>,
}

impl QrMatrix {
    #[must_use]
    pub fn get(&self, row: usize, col: usize) -> bool {
        self.modules[row * self.size + col]
    }
}

#[must_use]
pub fn encode_qr_v3_l(payload: &str) -> QrMatrix {
    let raw = payload.as_bytes();
    let len = raw.len().min(MAX_BYTE_PAYLOAD);
    let data = &raw[..len];

    // Bitstream: Byte mode indicator (0100), 8-bit char count, payload bytes, terminator, pad.
    let mut bits: Vec<bool> = Vec::with_capacity(DATA_CAP_CODEWORDS * 8);
    push_bits(&mut bits, 0b0100, 4);
    push_bits(&mut bits, u32::try_from(len).unwrap_or(0), 8);
    for &b in data {
        push_bits(&mut bits, u32::from(b), 8);
    }
    let terminator_bits = (DATA_CAP_CODEWORDS * 8 - bits.len()).min(4);
    push_bits(&mut bits, 0, terminator_bits);
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }

    let mut codewords = Vec::with_capacity(DATA_CAP_CODEWORDS + ECC_CODEWORDS);
    for chunk in bits.as_chunks::<8>().0 {
        let mut byte = 0u8;
        for (idx, &bit) in chunk.iter().enumerate() {
            if bit {
                byte |= 1 << (7 - idx);
            }
        }
        codewords.push(byte);
    }
    let mut pad_idx = 0usize;
    while codewords.len() < DATA_CAP_CODEWORDS {
        codewords.push(if pad_idx.is_multiple_of(2) {
            0xEC
        } else {
            0x11
        });
        pad_idx += 1;
    }

    let ecc = rs_ecc_15(&codewords);
    codewords.extend_from_slice(&ecc);

    let mut modules = vec![false; QR_SIZE * QR_SIZE];
    let mut is_function = vec![false; QR_SIZE * QR_SIZE];

    place_finder(&mut modules, &mut is_function, 0, 0);
    place_finder(&mut modules, &mut is_function, 0, QR_SIZE - 7);
    place_finder(&mut modules, &mut is_function, QR_SIZE - 7, 0);
    place_separators(&mut is_function);
    place_alignment(&mut modules, &mut is_function, 22, 22);
    place_timing(&mut modules, &mut is_function);
    // Dark module at (4 * 3 + 9, 8) = (21, 8)
    set_func(&mut modules, &mut is_function, 21, 8, true);
    reserve_format_areas(&mut is_function);

    // Place data + ECC bits in standard zig-zag column pairs (mask 0: (r + c) % 2 == 0).
    let mut bit_idx = 0usize;
    let total_bits = codewords.len() * 8;
    let mut col: isize = isize::try_from(QR_SIZE).unwrap_or(29) - 1;
    let mut upward = true;
    while col > 0 {
        if col == 6 {
            col -= 1;
        }
        for step in 0..QR_SIZE {
            let row = if upward { QR_SIZE - 1 - step } else { step };
            for dx in [0isize, -1] {
                let c = usize::try_from(col + dx).unwrap_or(0);
                let idx = row * QR_SIZE + c;
                if !is_function[idx] {
                    let bit = if bit_idx < total_bits {
                        let cw = codewords[bit_idx / 8];
                        ((cw >> (7 - (bit_idx % 8))) & 1) == 1
                    } else {
                        false
                    };
                    let mask = (row + c).is_multiple_of(2);
                    modules[idx] = bit ^ mask;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        col -= 2;
    }

    write_format_info(&mut modules, FORMAT_L_MASK0);

    QrMatrix {
        size: QR_SIZE,
        modules,
    }
}

#[must_use]
pub fn render_qr_slint_image(payload: &str, scale: usize) -> Image {
    let qr = encode_qr_v3_l(payload);
    let scale = scale.max(1);
    let px_size = u32::try_from(qr.size * scale).unwrap_or(u32::MAX);
    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(px_size, px_size);
    let slice = buffer.make_mut_slice();
    for r in 0..qr.size {
        for c in 0..qr.size {
            let pixel = if qr.get(r, c) {
                Rgb8Pixel {
                    r: 0x11,
                    g: 0x11,
                    b: 0x11,
                }
            } else {
                Rgb8Pixel {
                    r: 0xFF,
                    g: 0xFF,
                    b: 0xFF,
                }
            };
            for dy in 0..scale {
                for dx in 0..scale {
                    let y = r * scale + dy;
                    let x = c * scale + dx;
                    slice[y * (px_size as usize) + x] = pixel;
                }
            }
        }
    }
    Image::from_rgb8(buffer)
}

fn push_bits(out: &mut Vec<bool>, val: u32, count: usize) {
    for shift in (0..count).rev() {
        out.push(((val >> shift) & 1) == 1);
    }
}

fn set_func(modules: &mut [bool], is_func: &mut [bool], row: usize, col: usize, val: bool) {
    let idx = row * QR_SIZE + col;
    modules[idx] = val;
    is_func[idx] = true;
}

fn place_finder(modules: &mut [bool], is_func: &mut [bool], top: usize, left: usize) {
    for dr in 0..7 {
        for dc in 0..7 {
            let border = dr == 0 || dr == 6 || dc == 0 || dc == 6;
            let inner = (2..=4).contains(&dr) && (2..=4).contains(&dc);
            set_func(modules, is_func, top + dr, left + dc, border || inner);
        }
    }
}

fn place_separators(is_func: &mut [bool]) {
    for i in 0..8 {
        is_func[7 * QR_SIZE + i] = true;
        is_func[i * QR_SIZE + 7] = true;
        is_func[7 * QR_SIZE + (QR_SIZE - 8 + i)] = true;
        is_func[i * QR_SIZE + (QR_SIZE - 8)] = true;
        is_func[(QR_SIZE - 8) * QR_SIZE + i] = true;
        is_func[(QR_SIZE - 8 + i) * QR_SIZE + 7] = true;
    }
}

fn place_alignment(modules: &mut [bool], is_func: &mut [bool], center_r: usize, center_c: usize) {
    let base_r = isize::try_from(center_r).unwrap_or(0);
    let base_c = isize::try_from(center_c).unwrap_or(0);
    for dr in -2isize..=2 {
        for dc in -2isize..=2 {
            let r = usize::try_from(base_r + dr).unwrap_or(0);
            let c = usize::try_from(base_c + dc).unwrap_or(0);
            let val = dr.abs() == 2 || dc.abs() == 2 || (dr == 0 && dc == 0);
            set_func(modules, is_func, r, c, val);
        }
    }
}

fn place_timing(modules: &mut [bool], is_func: &mut [bool]) {
    for i in 8..(QR_SIZE - 8) {
        let dark = i.is_multiple_of(2);
        if !is_func[6 * QR_SIZE + i] {
            set_func(modules, is_func, 6, i, dark);
        }
        if !is_func[i * QR_SIZE + 6] {
            set_func(modules, is_func, i, 6, dark);
        }
    }
}

fn reserve_format_areas(is_func: &mut [bool]) {
    for i in 0..9 {
        if i != 6 {
            is_func[8 * QR_SIZE + i] = true;
            is_func[i * QR_SIZE + 8] = true;
        }
    }
    for i in 0..8 {
        is_func[8 * QR_SIZE + (QR_SIZE - 1 - i)] = true;
        if i < 7 {
            is_func[(QR_SIZE - 1 - i) * QR_SIZE + 8] = true;
        }
    }
}

fn write_format_info(modules: &mut [bool], fmt_bits: u16) {
    for i in 0..15 {
        let dark = ((fmt_bits >> i) & 1) == 1;
        // Horizontal copy
        if i < 6 {
            modules[8 * QR_SIZE + i] = dark;
        } else if i < 8 {
            modules[8 * QR_SIZE + i + 1] = dark;
        } else {
            modules[8 * QR_SIZE + (QR_SIZE - 15 + i)] = dark;
        }
        // Vertical copy
        if i < 8 {
            modules[(QR_SIZE - 1 - i) * QR_SIZE + 8] = dark;
        } else if i < 9 {
            modules[7 * QR_SIZE + 8] = dark;
        } else {
            modules[(14 - i) * QR_SIZE + 8] = dark;
        }
    }
}

fn rs_ecc_15(data: &[u8]) -> [u8; ECC_CODEWORDS] {
    // Generator polynomial for 15 ECC codewords in GF(256) (poly 0x11D):
    const GEN: [u8; ECC_CODEWORDS] = [
        8, 183, 61, 91, 202, 37, 51, 58, 58, 237, 140, 124, 5, 99, 105,
    ];
    let mut rem = [0u8; ECC_CODEWORDS];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.copy_within(1..ECC_CODEWORDS, 0);
        rem[ECC_CODEWORDS - 1] = 0;
        for (slot, &coeff) in rem.iter_mut().zip(GEN.iter()) {
            *slot ^= gf_mul(coeff, factor);
        }
    }
    rem
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut res = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            res ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_v3_preserves_finder_patterns_and_changes_with_payload() {
        let a = encode_qr_v3_l("konnext://pair/482915?fp=7ac4e1");
        let b = encode_qr_v3_l("konnext://pair/991122?fp=deadbeef");
        assert_eq!(a.size, 29);
        assert!(a.get(0, 0));
        assert!(a.get(3, 3));
        assert!(!a.get(1, 1));
        assert!(a.get(21, 8));
        assert_ne!(a.modules, b.modules);
    }
}

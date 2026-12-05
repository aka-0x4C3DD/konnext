// Pure-Rust ISO-18004 QR Version 1..=12 (ECC Level L, Mask 0) encoder.
// Supports up to 367-byte UTF-8 payloads (covering full PairQrPayload::to_uri() URIs)
// with GF(256) Reed-Solomon ECC and compliant 4-module #FFFFFF quiet zone.

use std::fmt;

use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

const QUIET_MODULES: usize = 4;
const FORMAT_L_MASK0: u16 = 0b111_0111_1100_0100; // ECC L (01), Mask 0 (000) + BCH XOR 0x5412

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrEncodeError {
    PayloadTooLarge { bytes: usize, max: usize },
}

impl fmt::Display for QrEncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PayloadTooLarge { bytes, max } => {
                write!(
                    f,
                    "QR payload {bytes} bytes exceeds V12-L max ({max} bytes)"
                )
            }
        }
    }
}

impl std::error::Error for QrEncodeError {}

#[derive(Clone, Copy)]
struct QrSpec {
    version: usize,
    total_data: usize,
    ecc_len: usize,
    g1_blocks: usize,
    g1_data: usize,
    g2_blocks: usize,
    g2_data: usize,
    align_centers: &'static [usize],
}

const SPECS_L: [QrSpec; 12] = [
    QrSpec {
        version: 1,
        total_data: 19,
        ecc_len: 7,
        g1_blocks: 1,
        g1_data: 19,
        g2_blocks: 0,
        g2_data: 0,
        align_centers: &[],
    },
    QrSpec {
        version: 2,
        total_data: 34,
        ecc_len: 10,
        g1_blocks: 1,
        g1_data: 34,
        g2_blocks: 0,
        g2_data: 0,
        align_centers: &[6, 18],
    },
    QrSpec {
        version: 3,
        total_data: 55,
        ecc_len: 15,
        g1_blocks: 1,
        g1_data: 55,
        g2_blocks: 0,
        g2_data: 0,
        align_centers: &[6, 22],
    },
    QrSpec {
        version: 4,
        total_data: 80,
        ecc_len: 20,
        g1_blocks: 1,
        g1_data: 80,
        g2_blocks: 0,
        g2_data: 0,
        align_centers: &[6, 26],
    },
    QrSpec {
        version: 5,
        total_data: 108,
        ecc_len: 26,
        g1_blocks: 1,
        g1_data: 108,
        g2_blocks: 0,
        g2_data: 0,
        align_centers: &[6, 30],
    },
    QrSpec {
        version: 6,
        total_data: 136,
        ecc_len: 18,
        g1_blocks: 2,
        g1_data: 68,
        g2_blocks: 0,
        g2_data: 0,
        align_centers: &[6, 34],
    },
    QrSpec {
        version: 7,
        total_data: 156,
        ecc_len: 20,
        g1_blocks: 2,
        g1_data: 78,
        g2_blocks: 0,
        g2_data: 0,
        align_centers: &[6, 22, 38],
    },
    QrSpec {
        version: 8,
        total_data: 194,
        ecc_len: 24,
        g1_blocks: 2,
        g1_data: 97,
        g2_blocks: 0,
        g2_data: 0,
        align_centers: &[6, 24, 42],
    },
    QrSpec {
        version: 9,
        total_data: 232,
        ecc_len: 30,
        g1_blocks: 2,
        g1_data: 116,
        g2_blocks: 0,
        g2_data: 0,
        align_centers: &[6, 26, 46],
    },
    QrSpec {
        version: 10,
        total_data: 274,
        ecc_len: 18,
        g1_blocks: 2,
        g1_data: 68,
        g2_blocks: 2,
        g2_data: 69,
        align_centers: &[6, 28, 50],
    },
    QrSpec {
        version: 11,
        total_data: 324,
        ecc_len: 20,
        g1_blocks: 4,
        g1_data: 81,
        g2_blocks: 0,
        g2_data: 0,
        align_centers: &[6, 30, 54],
    },
    QrSpec {
        version: 12,
        total_data: 370,
        ecc_len: 24,
        g1_blocks: 2,
        g1_data: 92,
        g2_blocks: 2,
        g2_data: 93,
        align_centers: &[6, 32, 58],
    },
];

#[derive(Clone)]
pub struct QrMatrix {
    pub version: usize,
    pub size: usize,
    modules: Vec<bool>,
}

impl QrMatrix {
    #[must_use]
    pub fn get(&self, row: usize, col: usize) -> bool {
        self.modules[row * self.size + col]
    }
}

pub fn encode_qr(payload: &str) -> Result<QrMatrix, QrEncodeError> {
    let raw = payload.as_bytes();
    let spec = select_spec_for_bytes(raw.len())?;
    let size = 4 * spec.version + 17;
    let interleaved = build_interleaved_codewords(raw, spec);

    let mut modules = vec![false; size * size];
    let mut is_function = vec![false; size * size];
    place_function_patterns(&mut modules, &mut is_function, spec, size);
    place_data_bits(&mut modules, &is_function, &interleaved, size);
    write_format_info(&mut modules, size, FORMAT_L_MASK0);

    Ok(QrMatrix {
        version: spec.version,
        size,
        modules,
    })
}

#[must_use]
pub fn render_qr_slint_image(payload: &str, scale: usize) -> Image {
    let scale = scale.max(1);
    let Ok(qr) = encode_qr(payload) else {
        let mut fallback = SharedPixelBuffer::<Rgb8Pixel>::new(32, 32);
        for px in fallback.make_mut_slice() {
            *px = Rgb8Pixel {
                r: 0xFF,
                g: 0xFF,
                b: 0xFF,
            };
        }
        return Image::from_rgb8(fallback);
    };
    let padded = qr.size + 2 * QUIET_MODULES;
    let px_size = u32::try_from(padded * scale).unwrap_or(u32::MAX);
    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(px_size, px_size);
    let slice = buffer.make_mut_slice();
    for px in slice.iter_mut() {
        *px = Rgb8Pixel {
            r: 0xFF,
            g: 0xFF,
            b: 0xFF,
        };
    }
    let ink = Rgb8Pixel {
        r: 0x11,
        g: 0x11,
        b: 0x11,
    };
    for r in 0..qr.size {
        for c in 0..qr.size {
            if !qr.get(r, c) {
                continue;
            }
            for dy in 0..scale {
                for dx in 0..scale {
                    let y = (r + QUIET_MODULES) * scale + dy;
                    let x = (c + QUIET_MODULES) * scale + dx;
                    slice[y * (px_size as usize) + x] = ink;
                }
            }
        }
    }
    Image::from_rgb8(buffer)
}

fn select_spec_for_bytes(byte_len: usize) -> Result<&'static QrSpec, QrEncodeError> {
    for spec in &SPECS_L {
        let count_bits = if spec.version <= 9 { 8 } else { 16 };
        if 4 + count_bits + byte_len * 8 <= spec.total_data * 8 {
            return Ok(spec);
        }
    }
    let max_bytes = SPECS_L[SPECS_L.len() - 1].total_data - 3;
    Err(QrEncodeError::PayloadTooLarge {
        bytes: byte_len,
        max: max_bytes,
    })
}

fn build_interleaved_codewords(raw: &[u8], spec: &QrSpec) -> Vec<u8> {
    let count_bits = if spec.version <= 9 { 8 } else { 16 };
    let mut bits: Vec<bool> = Vec::with_capacity(spec.total_data * 8);
    push_bits(&mut bits, 0b0100, 4);
    push_bits(&mut bits, u32::try_from(raw.len()).unwrap_or(0), count_bits);
    for &b in raw {
        push_bits(&mut bits, u32::from(b), 8);
    }
    let terminator_bits = (spec.total_data * 8 - bits.len()).min(4);
    push_bits(&mut bits, 0, terminator_bits);
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }

    let mut data_cws = Vec::with_capacity(spec.total_data);
    for chunk in bits.as_chunks::<8>().0 {
        let mut byte = 0u8;
        for (idx, &bit) in chunk.iter().enumerate() {
            if bit {
                byte |= 1 << (7 - idx);
            }
        }
        data_cws.push(byte);
    }
    let mut pad_idx = 0usize;
    while data_cws.len() < spec.total_data {
        data_cws.push(if pad_idx.is_multiple_of(2) {
            0xEC
        } else {
            0x11
        });
        pad_idx += 1;
    }

    let mut data_blocks: Vec<&[u8]> = Vec::new();
    let mut ecc_blocks: Vec<Vec<u8>> = Vec::new();
    let mut pos = 0usize;
    for (count, dlen) in [
        (spec.g1_blocks, spec.g1_data),
        (spec.g2_blocks, spec.g2_data),
    ] {
        for _ in 0..count {
            let blk = &data_cws[pos..pos + dlen];
            pos += dlen;
            ecc_blocks.push(rs_ecc(blk, spec.ecc_len));
            data_blocks.push(blk);
        }
    }

    let max_dlen = spec.g1_data.max(spec.g2_data);
    let mut interleaved =
        Vec::with_capacity(spec.total_data + spec.ecc_len * (spec.g1_blocks + spec.g2_blocks));
    for i in 0..max_dlen {
        for blk in &data_blocks {
            if i < blk.len() {
                interleaved.push(blk[i]);
            }
        }
    }
    for i in 0..spec.ecc_len {
        for ecc in &ecc_blocks {
            interleaved.push(ecc[i]);
        }
    }
    interleaved
}

fn place_function_patterns(modules: &mut [bool], is_func: &mut [bool], spec: &QrSpec, size: usize) {
    place_finder(modules, is_func, size, 0, 0);
    place_finder(modules, is_func, size, 0, size - 7);
    place_finder(modules, is_func, size, size - 7, 0);
    place_separators(modules, is_func, size);
    place_alignment_grid(modules, is_func, size, spec.align_centers);
    place_timing(modules, is_func, size);
    set_func(modules, is_func, size, 4 * spec.version + 9, 8, true);
    reserve_format_areas(is_func, size);
    if spec.version >= 7 {
        place_version_info(modules, is_func, size, spec.version);
    }
}

fn place_data_bits(modules: &mut [bool], is_func: &[bool], codewords: &[u8], size: usize) {
    let mut bit_idx = 0usize;
    let total_bits = codewords.len() * 8;
    let mut col: isize = isize::try_from(size).unwrap_or(21) - 1;
    let mut upward = true;
    while col > 0 {
        if col == 6 {
            col -= 1;
        }
        for step in 0..size {
            let row = if upward { size - 1 - step } else { step };
            for dx in [0isize, -1] {
                let c = usize::try_from(col + dx).unwrap_or(0);
                let idx = row * size + c;
                if !is_func[idx] {
                    let bit = if bit_idx < total_bits {
                        let cw = codewords[bit_idx / 8];
                        ((cw >> (7 - (bit_idx % 8))) & 1) == 1
                    } else {
                        false
                    };
                    modules[idx] = bit ^ (row + c).is_multiple_of(2);
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        col -= 2;
    }
}

fn push_bits(out: &mut Vec<bool>, val: u32, count: usize) {
    for shift in (0..count).rev() {
        out.push(((val >> shift) & 1) == 1);
    }
}

fn set_func(modules: &mut [bool], is_func: &mut [bool], size: usize, r: usize, c: usize, v: bool) {
    let idx = r * size + c;
    modules[idx] = v;
    is_func[idx] = true;
}

fn place_finder(modules: &mut [bool], is_func: &mut [bool], size: usize, top: usize, left: usize) {
    for dr in 0..7 {
        for dc in 0..7 {
            let border = dr == 0 || dr == 6 || dc == 0 || dc == 6;
            let inner = (2..=4).contains(&dr) && (2..=4).contains(&dc);
            set_func(modules, is_func, size, top + dr, left + dc, border || inner);
        }
    }
}

fn place_separators(modules: &mut [bool], is_func: &mut [bool], size: usize) {
    for i in 0..8 {
        set_func(modules, is_func, size, 7, i, false);
        set_func(modules, is_func, size, i, 7, false);
        set_func(modules, is_func, size, 7, size - 8 + i, false);
        set_func(modules, is_func, size, i, size - 8, false);
        set_func(modules, is_func, size, size - 8, i, false);
        set_func(modules, is_func, size, size - 8 + i, 7, false);
    }
}

fn place_alignment_grid(
    modules: &mut [bool],
    is_func: &mut [bool],
    size: usize,
    centers: &[usize],
) {
    for &cr in centers {
        for &cc in centers {
            let overlaps_finder =
                (cr <= 8 && (cc <= 8 || cc >= size - 8)) || (cr >= size - 8 && cc <= 8);
            if overlaps_finder {
                continue;
            }
            let base_r = isize::try_from(cr).unwrap_or(0);
            let base_c = isize::try_from(cc).unwrap_or(0);
            for dr in -2isize..=2 {
                for dc in -2isize..=2 {
                    let r = usize::try_from(base_r + dr).unwrap_or(0);
                    let c = usize::try_from(base_c + dc).unwrap_or(0);
                    let val = dr.abs() == 2 || dc.abs() == 2 || (dr == 0 && dc == 0);
                    set_func(modules, is_func, size, r, c, val);
                }
            }
        }
    }
}

fn place_timing(modules: &mut [bool], is_func: &mut [bool], size: usize) {
    for i in 8..(size - 8) {
        let dark = i.is_multiple_of(2);
        if !is_func[6 * size + i] {
            set_func(modules, is_func, size, 6, i, dark);
        }
        if !is_func[i * size + 6] {
            set_func(modules, is_func, size, i, 6, dark);
        }
    }
}

fn reserve_format_areas(is_func: &mut [bool], size: usize) {
    for i in 0..9 {
        if i != 6 {
            is_func[8 * size + i] = true;
            is_func[i * size + 8] = true;
        }
    }
    for i in 0..8 {
        is_func[8 * size + (size - 1 - i)] = true;
        if i < 7 {
            is_func[(size - 1 - i) * size + 8] = true;
        }
    }
}

fn place_version_info(modules: &mut [bool], is_func: &mut [bool], size: usize, version: usize) {
    let v_u32 = u32::try_from(version).unwrap_or(7);
    let mut rem = v_u32 << 12;
    for shift in (12..=17).rev() {
        if (rem & (1 << shift)) != 0 {
            rem ^= 0x1F25 << (shift - 12);
        }
    }
    let word = (v_u32 << 12) | rem;
    for i in 0..18 {
        let bit = ((word >> i) & 1) == 1;
        let a = i / 3;
        let b = size - 11 + (i % 3);
        set_func(modules, is_func, size, a, b, bit);
        set_func(modules, is_func, size, b, a, bit);
    }
}

fn write_format_info(modules: &mut [bool], size: usize, fmt_bits: u16) {
    let copy1: [(usize, usize); 15] = [
        (8, 0),
        (8, 1),
        (8, 2),
        (8, 3),
        (8, 4),
        (8, 5),
        (8, 7),
        (8, 8),
        (7, 8),
        (5, 8),
        (4, 8),
        (3, 8),
        (2, 8),
        (1, 8),
        (0, 8),
    ];
    for (b, &(primary_r, primary_c)) in copy1.iter().enumerate() {
        let dark = ((fmt_bits >> (14 - b)) & 1) == 1;
        let (mirror_r, mirror_c) = if b < 7 {
            (size - 1 - b, 8)
        } else {
            (8, size - 15 + b)
        };
        modules[primary_r * size + primary_c] = dark;
        modules[mirror_r * size + mirror_c] = dark;
    }
}

#[must_use]
pub fn rs_generator_poly(ecc_len: usize) -> Vec<u8> {
    let mut poly = vec![1u8];
    let mut alpha = 1u8;
    for _ in 0..ecc_len {
        let mut next = vec![0u8; poly.len() + 1];
        for (j, &coeff) in poly.iter().enumerate() {
            next[j] ^= coeff;
            next[j + 1] ^= gf_mul(coeff, alpha);
        }
        poly = next;
        alpha = gf_mul(alpha, 2);
    }
    poly.split_off(1)
}

#[must_use]
pub fn rs_ecc(data: &[u8], ecc_len: usize) -> Vec<u8> {
    let gen_poly = rs_generator_poly(ecc_len);
    let mut rem = vec![0u8; ecc_len];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.copy_within(1..ecc_len, 0);
        rem[ecc_len - 1] = 0;
        for (slot, &coeff) in rem.iter_mut().zip(gen_poly.iter()) {
            *slot ^= gf_mul(coeff, factor);
        }
    }
    rem
}

#[must_use]
pub fn rs_syndrome(codeword_with_ecc: &[u8], ecc_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(ecc_len);
    let mut root = 1u8;
    for _ in 0..ecc_len {
        let mut val = 0u8;
        for &byte in codeword_with_ecc {
            val = gf_mul(val, root) ^ byte;
        }
        out.push(val);
        root = gf_mul(root, 2);
    }
    out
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
fn extract_qr_byte_payload_and_verify_rs(qr: &QrMatrix) -> Vec<u8> {
    let spec = &SPECS_L[qr.version - 1];
    let size = qr.size;
    let mut dummy_mods = vec![false; size * size];
    let mut is_func = vec![false; size * size];
    place_function_patterns(&mut dummy_mods, &mut is_func, spec, size);

    let total_cws = spec.total_data + spec.ecc_len * (spec.g1_blocks + spec.g2_blocks);
    let mut raw_bits = Vec::with_capacity(total_cws * 8);
    let mut col: isize = isize::try_from(size).unwrap_or(21) - 1;
    let mut upward = true;
    while col > 0 {
        if col == 6 {
            col -= 1;
        }
        for step in 0..size {
            let row = if upward { size - 1 - step } else { step };
            for dx in [0isize, -1] {
                let c = usize::try_from(col + dx).unwrap_or(0);
                if !is_func[row * size + c] && raw_bits.len() < total_cws * 8 {
                    raw_bits.push(qr.get(row, c) ^ (row + c).is_multiple_of(2));
                }
            }
        }
        upward = !upward;
        col -= 2;
    }

    let cws: Vec<u8> = raw_bits
        .as_chunks::<8>()
        .0
        .iter()
        .map(|bits| {
            bits.iter()
                .enumerate()
                .fold(0u8, |acc, (i, &b)| acc | (u8::from(b) << (7 - i)))
        })
        .collect();

    let total_blocks = spec.g1_blocks + spec.g2_blocks;
    let mut data_blocks: Vec<Vec<u8>> = (0..total_blocks).map(|_| Vec::new()).collect();
    let mut pos = 0usize;
    let max_dlen = spec.g1_data.max(spec.g2_data);
    for i in 0..max_dlen {
        for (b_idx, blk) in data_blocks.iter_mut().enumerate() {
            let cap = if b_idx < spec.g1_blocks {
                spec.g1_data
            } else {
                spec.g2_data
            };
            if i < cap {
                blk.push(cws[pos]);
                pos += 1;
            }
        }
    }
    let mut ecc_blocks: Vec<Vec<u8>> = (0..total_blocks).map(|_| Vec::new()).collect();
    for _ in 0..spec.ecc_len {
        for ecc in &mut ecc_blocks {
            ecc.push(cws[pos]);
            pos += 1;
        }
    }
    let mut joined_data = Vec::with_capacity(spec.total_data);
    for (blk, ecc) in data_blocks.iter().zip(ecc_blocks.iter()) {
        let mut full = blk.clone();
        full.extend_from_slice(ecc);
        assert!(
            rs_syndrome(&full, spec.ecc_len).into_iter().all(|s| s == 0),
            "non-zero RS syndrome in QR v{} block",
            spec.version
        );
        joined_data.extend_from_slice(blk);
    }

    let mut bitstream = Vec::with_capacity(joined_data.len() * 8);
    for byte in joined_data {
        for shift in (0..8).rev() {
            bitstream.push(((byte >> shift) & 1) == 1);
        }
    }
    let count_bits = if spec.version <= 9 { 8 } else { 16 };
    let mut len = 0usize;
    for &b in &bitstream[4..4 + count_bits] {
        len = (len << 1) | usize::from(b);
    }
    let start = 4 + count_bits;
    bitstream[start..start + len * 8]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|bits| {
            bits.iter()
                .enumerate()
                .fold(0u8, |acc, (i, &b)| acc | (u8::from(b) << (7 - i)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rs_ecc_and_syndrome_pass_for_single_and_multi_block_versions() {
        assert_eq!(
            rs_generator_poly(15),
            vec![
                29, 196, 111, 163, 112, 74, 10, 105, 105, 139, 132, 151, 32, 134, 26
            ]
        );
        let data = b"konnext-qr-ecc-verification-payload";
        for ecc_len in [10, 15, 24, 30] {
            let mut full = data.to_vec();
            full.extend_from_slice(&rs_ecc(data, ecc_len));
            assert!(rs_syndrome(&full, ecc_len).into_iter().all(|s| s == 0));
        }
    }

    #[test]
    fn qr_v3_preserves_finder_patterns_and_changes_with_payload() {
        let a = encode_qr("konnext://pair/482915?fp=7ac4e1").expect("encode short QR");
        let b = encode_qr("konnext://pair/991122?fp=deadbeef").expect("encode alt QR");
        assert!(a.get(0, 0));
        assert!(a.get(3, 3));
        assert!(!a.get(1, 1));
        assert!(a.get(4 * a.version + 9, 8));
        assert_ne!(a.modules, b.modules);
    }

    #[test]
    fn encode_qr_preserves_full_pair_uri_with_zero_rs_syndrome() {
        let uri_v8 = "konnext://pair?v=1&id=123e4567-e89b-12d3-a456-426614174000&fp=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef&addr=192.168.1.42:47900&sas=482915&exp=1796512000";
        let qr = encode_qr(uri_v8).expect("encode full pairing URI");
        assert!(qr.version >= 8);
        assert_eq!(
            extract_qr_byte_payload_and_verify_rs(&qr),
            uri_v8.as_bytes()
        );

        let uri_ipv6 = "konnext://pair?v=1&id=workstation-kde-livingroom-android-tv-node-123e4567-e89b-12d3-a456-426614174000&fp=abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789&addr=[2001:0db8:85a3:0000:0000:8a2e:0370:7334]:47900&sas=619304&exp=1796599999999";
        let qr_v10 = encode_qr(uri_ipv6).expect("encode IPv6 pairing URI");
        assert!(qr_v10.version >= 10);
        assert_eq!(
            extract_qr_byte_payload_and_verify_rs(&qr_v10),
            uri_ipv6.as_bytes()
        );
    }

    #[test]
    fn encode_qr_rejects_oversized_payload_explicitly() {
        let huge = "a".repeat(400);
        let err = encode_qr(&huge)
            .err()
            .expect("oversized QR payload must error");
        assert!(matches!(
            err,
            QrEncodeError::PayloadTooLarge { bytes: 400, .. }
        ));
    }
}

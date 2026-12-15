use std::sync::OnceLock;

/// Standard ITU-T.81 Annex K.1 luminance quantization table (natural 8x8 order).
const STD_LUM_QT: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61,
    12, 12, 14, 19, 26, 58, 60, 55,
    14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62,
    18, 22, 37, 56, 68, 109, 103, 77,
    24, 35, 55, 64, 81, 104, 113, 92,
    49, 64, 78, 87, 103, 121, 120, 101,
    72, 92, 95, 98, 112, 100, 103, 99,
];

/// Standard ITU-T.81 Annex K.1 chrominance quantization table (natural 8x8 order).
const STD_CHR_QT: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99,
    18, 21, 26, 66, 99, 99, 99, 99,
    24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
];

/// Zigzag scan order mapping zigzag index -> natural 8x8 index.
const ZIGZAG: [usize; 64] = [
    0,  1,  8, 16,  9,  2,  3, 10,
    17, 24, 32, 25, 18, 11,  4,  5,
    12, 19, 26, 33, 40, 48, 41, 34,
    27, 20, 13,  6,  7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36,
    29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46,
    53, 60, 61, 54, 47, 55, 62, 63,
];

// ITU-T.81 Annex K.3 standard Huffman tables
const DC_LUM_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_LUM_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const DC_CHR_BITS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const DC_CHR_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const AC_LUM_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125];
const AC_LUM_VALS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

const AC_CHR_BITS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 119];
const AC_CHR_VALS: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

#[derive(Clone, Copy, Default)]
struct HuffCode {
    code: u16,
    len: u8,
}

struct HuffTables {
    dc_lum: [HuffCode; 256],
    dc_chr: [HuffCode; 256],
    ac_lum: [HuffCode; 256],
    ac_chr: [HuffCode; 256],
    dct_cos: [[f32; 8]; 8], // dct_cos[u][x] = 0.5 * C(u) * cos((2x+1)*u*pi/16)
}

fn build_huff_table(bits: &[u8; 16], vals: &[u8]) -> [HuffCode; 256] {
    let mut table = [HuffCode::default(); 256];
    let mut code: u32 = 0;
    let mut val_idx = 0usize;
    for (len_idx, &count) in bits.iter().enumerate() {
        let bit_len = (len_idx + 1) as u8;
        for _ in 0..count {
            let sym = vals[val_idx] as usize;
            table[sym] = HuffCode {
                code: code as u16,
                len: bit_len,
            };
            code += 1;
            val_idx += 1;
        }
        code <<= 1;
    }
    table
}

fn tables() -> &'static HuffTables {
    static TABLES: OnceLock<HuffTables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut dct_cos = [[0.0f32; 8]; 8];
        let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
        for (u, row) in dct_cos.iter_mut().enumerate() {
            let cu = if u == 0 { inv_sqrt2 } else { 1.0 };
            for (x, cell) in row.iter_mut().enumerate() {
                let angle = ((2 * x + 1) as f32) * (u as f32) * std::f32::consts::PI / 16.0;
                *cell = 0.5 * cu * angle.cos();
            }
        }
        HuffTables {
            dc_lum: build_huff_table(&DC_LUM_BITS, &DC_LUM_VALS),
            dc_chr: build_huff_table(&DC_CHR_BITS, &DC_CHR_VALS),
            ac_lum: build_huff_table(&AC_LUM_BITS, &AC_LUM_VALS),
            ac_chr: build_huff_table(&AC_CHR_BITS, &AC_CHR_VALS),
            dct_cos,
        }
    })
}

fn scale_qtable(base: &[u8; 64], quality: u8) -> [u8; 64] {
    let q = (quality.clamp(1, 100)) as u32;
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    let mut out = [0u8; 64];
    for i in 0..64 {
        let v = ((base[i] as u32) * scale + 50) / 100;
        out[i] = v.clamp(1, 255) as u8;
    }
    out
}

fn write_dqt(out: &mut Vec<u8>, id: u8, qt_natural: &[u8; 64]) {
    out.extend_from_slice(&[0xFF, 0xDB, 0x00, 67, id]);
    for &nat_idx in &ZIGZAG {
        out.push(qt_natural[nat_idx]);
    }
}

fn write_dht(out: &mut Vec<u8>, class_and_id: u8, bits: &[u8; 16], vals: &[u8]) {
    let len = (19 + vals.len()) as u16;
    out.extend_from_slice(&[0xFF, 0xC4, (len >> 8) as u8, (len & 0xFF) as u8, class_and_id]);
    out.extend_from_slice(bits);
    out.extend_from_slice(vals);
}

struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    acc: u32,
    bits: u8,
}

impl<'a> BitWriter<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        Self {
            out,
            acc: 0,
            bits: 0,
        }
    }

    #[inline]
    fn write_bits(&mut self, val: u16, len: u8) {
        self.acc = (self.acc << len) | (val as u32 & ((1u32 << len) - 1));
        self.bits += len;
        while self.bits >= 8 {
            self.bits -= 8;
            let b = ((self.acc >> self.bits) & 0xFF) as u8;
            self.out.push(b);
            if b == 0xFF {
                self.out.push(0x00);
            }
        }
    }

    fn flush(mut self) {
        if self.bits > 0 {
            let pad = 8 - self.bits;
            self.write_bits((1u16 << pad) - 1, pad);
        }
    }
}

#[inline]
fn encode_category(val: i16) -> (u8, u16) {
    if val == 0 {
        return (0, 0);
    }
    let abs = val.unsigned_abs();
    let cat = (16 - abs.leading_zeros()) as u8;
    let mag = if val < 0 {
        ((val as i32 - 1) & ((1i32 << cat) - 1)) as u16
    } else {
        val as u16
    };
    (cat, mag)
}

fn fdct_quantize_zigzag(
    block: &[f32; 64],
    qt_natural: &[u8; 64],
    dct_cos: &[[f32; 8]; 8],
) -> [i16; 64] {
    // Pass 1: 1D DCT along rows -> tmp[y][u]
    let mut tmp = [0.0f32; 64];
    for y in 0..8 {
        let row = &block[y * 8..y * 8 + 8];
        for u in 0..8 {
            let c = &dct_cos[u];
            tmp[y * 8 + u] = row[0] * c[0]
                + row[1] * c[1]
                + row[2] * c[2]
                + row[3] * c[3]
                + row[4] * c[4]
                + row[5] * c[5]
                + row[6] * c[6]
                + row[7] * c[7];
        }
    }
    // Pass 2: 1D DCT along columns -> natural[v * 8 + u], then quantize into zigzag order
    let mut natural = [0i16; 64];
    for (v, c) in dct_cos.iter().enumerate() {
        for u in 0..8 {
            let sum = tmp[u] * c[0]
                + tmp[8 + u] * c[1]
                + tmp[16 + u] * c[2]
                + tmp[24 + u] * c[3]
                + tmp[32 + u] * c[4]
                + tmp[40 + u] * c[5]
                + tmp[48 + u] * c[6]
                + tmp[56 + u] * c[7];
            let idx = v * 8 + u;
            natural[idx] = (sum / (qt_natural[idx] as f32)).round() as i16;
        }
    }
    let mut zz = [0i16; 64];
    for i in 0..64 {
        zz[i] = natural[ZIGZAG[i]];
    }
    zz
}

fn encode_block(
    bw: &mut BitWriter<'_>,
    zz: &[i16; 64],
    prev_dc: &mut i16,
    dc_tbl: &[HuffCode; 256],
    ac_tbl: &[HuffCode; 256],
) {
    let diff = zz[0] - *prev_dc;
    *prev_dc = zz[0];
    let (cat, mag) = encode_category(diff);
    let h = dc_tbl[cat as usize];
    bw.write_bits(h.code, h.len);
    if cat > 0 {
        bw.write_bits(mag, cat);
    }

    let mut last_nz = 0usize;
    for i in (1..64).rev() {
        if zz[i] != 0 {
            last_nz = i;
            break;
        }
    }
    let mut zero_run = 0u8;
    for &coef in &zz[1..=last_nz] {
        if coef == 0 {
            zero_run += 1;
            if zero_run == 16 {
                let zrl = ac_tbl[0xF0];
                bw.write_bits(zrl.code, zrl.len);
                zero_run = 0;
            }
        } else {
            let (c, m) = encode_category(coef);
            let sym = (zero_run << 4) | c;
            let hc = ac_tbl[sym as usize];
            bw.write_bits(hc.code, hc.len);
            bw.write_bits(m, c);
            zero_run = 0;
        }
    }
    if last_nz < 63 {
        let eob = ac_tbl[0x00];
        bw.write_bits(eob.code, eob.len);
    }
}

/// Encodes an RGBA8 pixel slice directly to a baseline JFIF JPEG buffer (4:4:4 YCbCr)
/// with zero intermediate RGB allocations.
pub fn encode_rgba_to_jpeg(rgba: &[u8], width: u32, height: u32, quality: u8) -> Vec<u8> {
    assert!(width > 0 && height > 0 && width <= 65535 && height <= 65535);
    assert!(rgba.len() >= (width as usize) * (height as usize) * 4);

    let tbl = tables();
    let qt_lum = scale_qtable(&STD_LUM_QT, quality);
    let qt_chr = scale_qtable(&STD_CHR_QT, quality);

    let mut out = Vec::with_capacity(((width as usize) * (height as usize)) / 4 + 1024);

    // SOI + APP0 JFIF 1.01
    out.extend_from_slice(&[
        0xFF, 0xD8,
        0xFF, 0xE0, 0x00, 16, b'J', b'F', b'I', b'F', 0x00, 1, 1, 0, 0, 1, 0, 1, 0, 0,
    ]);
    write_dqt(&mut out, 0, &qt_lum);
    write_dqt(&mut out, 1, &qt_chr);

    // SOF0 (Baseline DCT, 8-bit, 3 components 4:4:4)
    out.extend_from_slice(&[
        0xFF, 0xC0, 0x00, 17, 8,
        (height >> 8) as u8, (height & 0xFF) as u8,
        (width >> 8) as u8, (width & 0xFF) as u8,
        3,
        1, 0x11, 0,
        2, 0x11, 1,
        3, 0x11, 1,
    ]);

    write_dht(&mut out, 0x00, &DC_LUM_BITS, &DC_LUM_VALS);
    write_dht(&mut out, 0x10, &AC_LUM_BITS, &AC_LUM_VALS);
    write_dht(&mut out, 0x01, &DC_CHR_BITS, &DC_CHR_VALS);
    write_dht(&mut out, 0x11, &AC_CHR_BITS, &AC_CHR_VALS);

    // SOS
    out.extend_from_slice(&[
        0xFF, 0xDA, 0x00, 12, 3,
        1, 0x00,
        2, 0x11,
        3, 0x11,
        0x00, 0x3F, 0x00,
    ]);

    let mut bw = BitWriter::new(&mut out);
    let mut prev_y = 0i16;
    let mut prev_cb = 0i16;
    let mut prev_cr = 0i16;

    let mut y_blk = [0.0f32; 64];
    let mut cb_blk = [0.0f32; 64];
    let mut cr_blk = [0.0f32; 64];

    let w_usize = width as usize;
    let h_usize = height as usize;

    for by in (0..h_usize).step_by(8) {
        for bx in (0..w_usize).step_by(8) {
            for dy in 0..8 {
                let py = (by + dy).min(h_usize - 1);
                let row_off = py * w_usize;
                for dx in 0..8 {
                    let px = (bx + dx).min(w_usize - 1);
                    let off = (row_off + px) * 4;
                    let r = rgba[off] as i32;
                    let g = rgba[off + 1] as i32;
                    let b = rgba[off + 2] as i32;
                    let idx = dy * 8 + dx;
                    y_blk[idx] = (((77 * r + 150 * g + 29 * b + 128) >> 8) - 128) as f32;
                    cb_blk[idx] = ((-43 * r - 85 * g + 128 * b + 128) >> 8) as f32;
                    cr_blk[idx] = ((128 * r - 107 * g - 21 * b + 128) >> 8) as f32;
                }
            }
            let zz_y = fdct_quantize_zigzag(&y_blk, &qt_lum, &tbl.dct_cos);
            let zz_cb = fdct_quantize_zigzag(&cb_blk, &qt_chr, &tbl.dct_cos);
            let zz_cr = fdct_quantize_zigzag(&cr_blk, &qt_chr, &tbl.dct_cos);
            encode_block(&mut bw, &zz_y, &mut prev_y, &tbl.dc_lum, &tbl.ac_lum);
            encode_block(&mut bw, &zz_cb, &mut prev_cb, &tbl.dc_chr, &tbl.ac_chr);
            encode_block(&mut bw, &zz_cr, &mut prev_cr, &tbl.dc_chr, &tbl.ac_chr);
        }
    }

    bw.flush();
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_jfif_baseline_jpeg_and_respects_quality() {
        let w = 64u32;
        let h = 48u32;
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        let mut x: u32 = 0x9E37_79B9;
        for px in rgba.as_chunks_mut::<4>().0 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            px[0] = (x & 0xff) as u8;
            px[1] = ((x >> 8) & 0xff) as u8;
            px[2] = ((x >> 16) & 0xff) as u8;
            px[3] = 255;
        }
        let low = encode_rgba_to_jpeg(&rgba, w, h, 40);
        let high = encode_rgba_to_jpeg(&rgba, w, h, 85);
        assert_eq!(&low[..2], &[0xFF, 0xD8]);
        assert_eq!(&low[low.len() - 2..], &[0xFF, 0xD9]);
        assert_eq!(&high[..2], &[0xFF, 0xD8]);
        assert_eq!(&high[high.len() - 2..], &[0xFF, 0xD9]);
        assert!(high.len() > low.len());
    }

    #[test]
    fn constant_block_dct_dc_has_exact_8x_scale_and_zero_ac() {
        let tbl = tables();
        let blk = [100.0f32; 64];
        let qt = [1u8; 64];
        let zz = fdct_quantize_zigzag(&blk, &qt, &tbl.dct_cos);
        assert_eq!(zz[0], 800);
        assert!(zz[1..].iter().all(|&v| v == 0));
    }
}

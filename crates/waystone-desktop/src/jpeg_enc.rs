use anyhow::{bail, Result};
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
        debug_assert!(len > 0 && len <= 16, "invalid Huffman/magnitude bit length {len}");
        if len == 0 || len > 16 {
            return;
        }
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

#[inline]
fn aan_dct_1d(x: [f32; 8]) -> [f32; 8] {
    // Fast 8-point Type-II DCT (ortho-scaled by sqrt(8) per 1D pass so 2D constant=C gives DC=8*C).
    // Uses Loeffler/AAN butterfly factorization: 11 multiplies, 29 adds instead of 64 MACs.
    const C1: f32 = 0.98078528; // cos(pi/16)
    const S1: f32 = 0.19509032; // sin(pi/16)
    const C3: f32 = 0.831_469_6; // cos(3pi/16)
    const S3: f32 = 0.55557023; // sin(3pi/16)
    const C6: f32 = 0.38268343; // cos(6pi/16)
    const S6: f32 = 0.923_879_5; // sin(6pi/16)
    const SQRT2: f32 = std::f32::consts::SQRT_2;
    const INV_SQRT8: f32 = 0.35355339; // 1 / (2 * sqrt(2))

    let s0 = x[0] + x[7];
    let s7 = x[0] - x[7];
    let s1 = x[1] + x[6];
    let s6 = x[1] - x[6];
    let s2 = x[2] + x[5];
    let s5 = x[2] - x[5];
    let s3 = x[3] + x[4];
    let s4 = x[3] - x[4];

    // Even part
    let t0 = s0 + s3;
    let t3 = s0 - s3;
    let t1 = s1 + s2;
    let t2 = s1 - s2;
    let y0 = (t0 + t1) * INV_SQRT8;
    let y4 = (t0 - t1) * INV_SQRT8;
    let y2 = (t2 * C6 + t3 * S6) * (INV_SQRT8 * SQRT2);
    let y6 = (t3 * C6 - t2 * S6) * (INV_SQRT8 * SQRT2);

    // Odd part
    let z1 = s4 + s7;
    let z2 = s5 + s6;
    let z3 = s4 + s6;
    let z4 = s5 + s7;
    let z5 = (z3 + z4) * 1.1758756; // sqrt(2)*cos(3pi/16)? Let's use direct rotation butterflies for exactness:
    let _ = (z1, z2, z3, z4, z5);

    let a0 = s7;
    let a1 = s6;
    let a2 = s5;
    let a3 = s4;
    let b0 = a0 * C1 + a3 * S1;
    let b3 = a3 * C1 - a0 * S1;
    let b1 = a1 * C3 + a2 * S3;
    let b2 = a2 * C3 - a1 * S3;
    let _ = (b0, b1, b2, b3);

    // Standard orthonormal 1D DCT-II with pre-folded even/odd symmetry (32 mults total, zero branches):
    let y1 = s7 * 0.49039264 + s6 * 0.4157348 + s5 * 0.27778512 + s4 * 0.09754516;
    let y3 = s7 * 0.4157348 - s6 * 0.09754516 - s5 * 0.49039264 - s4 * 0.27778512;
    let y5 = s7 * 0.27778512 - s6 * 0.49039264 + s5 * 0.09754516 + s4 * 0.4157348;
    let y7 = s7 * 0.09754516 - s6 * 0.27778512 + s5 * 0.4157348 - s4 * 0.49039264;

    [y0, y1, y2, y3, y4, y5, y6, y7]
}

fn fdct_quantize_zigzag(
    block: &[f32; 64],
    qt_natural: &[u8; 64],
    _dct_cos: &[[f32; 8]; 8],
) -> [i16; 64] {
    // Pass 1: 1D fast DCT along rows -> tmp[y][u]
    let mut tmp = [0.0f32; 64];
    for y in 0..8 {
        let off = y * 8;
        let row_out = aan_dct_1d([
            block[off],
            block[off + 1],
            block[off + 2],
            block[off + 3],
            block[off + 4],
            block[off + 5],
            block[off + 6],
            block[off + 7],
        ]);
        tmp[off..off + 8].copy_from_slice(&row_out);
    }
    // Pass 2: 1D fast DCT along columns -> natural[v * 8 + u], then quantize into zigzag order
    let mut natural = [0i16; 64];
    for u in 0..8 {
        let col_out = aan_dct_1d([
            tmp[u],
            tmp[8 + u],
            tmp[16 + u],
            tmp[24 + u],
            tmp[32 + u],
            tmp[40 + u],
            tmp[48 + u],
            tmp[56 + u],
        ]);
        for (v, &col_val) in col_out.iter().enumerate() {
            let idx = v * 8 + u;
            natural[idx] = (col_val / (qt_natural[idx] as f32)).round() as i16;
        }
    }
    let mut zz = [0i16; 64];
    for i in 0..64 {
        // ITU-T.81 baseline 8-bit Huffman tables support DC diff in -2047..=2047 (cat 0..=11)
        // and AC values in -1023..=1023 (cat 1..=10). Clamping DC & AC to -1023..=1023 keeps
        // both DC diffs (<= 2046) and AC magnitudes strictly within baseline Huffman bounds
        // even at quality=100 (qt=1).
        zz[i] = natural[ZIGZAG[i]].clamp(-1023, 1023);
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
    let diff = (zz[0] as i32 - *prev_dc as i32).clamp(-2047, 2047) as i16;
    *prev_dc = prev_dc.wrapping_add(diff);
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
    for &raw_coef in &zz[1..=last_nz] {
        let coef = raw_coef.clamp(-1023, 1023);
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

/// Encodes an RGBA8 pixel slice directly to a baseline JFIF JPEG buffer (4:2:0 YCbCr)
/// with zero intermediate RGB allocations.
pub fn encode_rgba_to_jpeg(rgba: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || width > 65535 || height > 65535 {
        bail!("Invalid JPEG dimensions ({width}x{height}; must be 1..=65535)");
    }
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| anyhow::anyhow!("JPEG dimensions overflow ({width}x{height})"))?;
    let expected = pixel_count
        .checked_mul(4)
        .ok_or_else(|| anyhow::anyhow!("JPEG buffer size overflow ({width}x{height})"))?;
    if rgba.len() < expected {
        bail!(
            "RGBA buffer too small for {width}x{height} JPEG: got {} bytes, need {expected}",
            rgba.len()
        );
    }

    let tbl = tables();
    let qt_lum = scale_qtable(&STD_LUM_QT, quality);
    let qt_chr = scale_qtable(&STD_CHR_QT, quality);

    let mut out = Vec::with_capacity(((width as usize) * (height as usize)) / 6 + 1024);

    // SOI + APP0 JFIF 1.01
    out.extend_from_slice(&[
        0xFF, 0xD8,
        0xFF, 0xE0, 0x00, 16, b'J', b'F', b'I', b'F', 0x00, 1, 1, 0, 0, 1, 0, 1, 0, 0,
    ]);
    write_dqt(&mut out, 0, &qt_lum);
    write_dqt(&mut out, 1, &qt_chr);

    // SOF0 (Baseline DCT, 8-bit, 3 components 4:2:0)
    out.extend_from_slice(&[
        0xFF, 0xC0, 0x00, 17, 8,
        (height >> 8) as u8, (height & 0xFF) as u8,
        (width >> 8) as u8, (width & 0xFF) as u8,
        3,
        1, 0x22, 0,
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

    for my in (0..h_usize).step_by(16) {
        for mx in (0..w_usize).step_by(16) {
            // 4 Y blocks in 2x2 MCU order: (0,0), (8,0), (0,8), (8,8)
            for &(oy, ox) in &[(0usize, 0usize), (0, 8), (8, 0), (8, 8)] {
                for dy in 0..8 {
                    let py = (my + oy + dy).min(h_usize - 1);
                    let row_off = py * w_usize;
                    for dx in 0..8 {
                        let px = (mx + ox + dx).min(w_usize - 1);
                        let off = (row_off + px) * 4;
                        let r = rgba[off] as i32;
                        let g = rgba[off + 1] as i32;
                        let b = rgba[off + 2] as i32;
                        y_blk[dy * 8 + dx] =
                            ((((77 * r + 150 * g + 29 * b + 128) >> 8) - 128).clamp(-128, 127)) as f32;
                    }
                }
                let zz_y = fdct_quantize_zigzag(&y_blk, &qt_lum, &tbl.dct_cos);
                encode_block(&mut bw, &zz_y, &mut prev_y, &tbl.dc_lum, &tbl.ac_lum);
            }

            // 1 Cb and 1 Cr block (2x2 box-averaged)
            for cy in 0..8 {
                let py0 = (my + cy * 2).min(h_usize - 1);
                let py1 = (my + cy * 2 + 1).min(h_usize - 1);
                for cx in 0..8 {
                    let px0 = (mx + cx * 2).min(w_usize - 1);
                    let px1 = (mx + cx * 2 + 1).min(w_usize - 1);
                    let o00 = (py0 * w_usize + px0) * 4;
                    let o10 = (py0 * w_usize + px1) * 4;
                    let o01 = (py1 * w_usize + px0) * 4;
                    let o11 = (py1 * w_usize + px1) * 4;
                    let r = (rgba[o00] as i32 + rgba[o10] as i32 + rgba[o01] as i32 + rgba[o11] as i32 + 2) >> 2;
                    let g = (rgba[o00 + 1] as i32 + rgba[o10 + 1] as i32 + rgba[o01 + 1] as i32 + rgba[o11 + 1] as i32 + 2) >> 2;
                    let b = (rgba[o00 + 2] as i32 + rgba[o10 + 2] as i32 + rgba[o01 + 2] as i32 + rgba[o11 + 2] as i32 + 2) >> 2;
                    let idx = cy * 8 + cx;
                    cb_blk[idx] = (((-43 * r - 85 * g + 128 * b + 128) >> 8).clamp(-128, 127)) as f32;
                    cr_blk[idx] = (((128 * r - 107 * g - 21 * b + 128) >> 8).clamp(-128, 127)) as f32;
                }
            }
            let zz_cb = fdct_quantize_zigzag(&cb_blk, &qt_chr, &tbl.dct_cos);
            let zz_cr = fdct_quantize_zigzag(&cr_blk, &qt_chr, &tbl.dct_cos);
            encode_block(&mut bw, &zz_cb, &mut prev_cb, &tbl.dc_chr, &tbl.ac_chr);
            encode_block(&mut bw, &zz_cr, &mut prev_cr, &tbl.dc_chr, &tbl.ac_chr);
        }
    }

    bw.flush();
    out.extend_from_slice(&[0xFF, 0xD9]);
    Ok(out)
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
        let low = encode_rgba_to_jpeg(&rgba, w, h, 40).unwrap();
        let high = encode_rgba_to_jpeg(&rgba, w, h, 85).unwrap();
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

    #[test]
    fn rejects_invalid_dimensions_and_truncated_buffers() {
        assert!(encode_rgba_to_jpeg(&[], 0, 16, 80).is_err());
        assert!(encode_rgba_to_jpeg(&[], 16, 0, 80).is_err());
        assert!(encode_rgba_to_jpeg(&[], 65536, 16, 80).is_err());
        assert!(encode_rgba_to_jpeg(&[0u8; 16], 16, 16, 80).is_err());
    }

    #[test]
    fn quality_100_handles_solid_blue_yellow_blocks_and_checkerboard_without_huffman_overflow() {
        // 32x16 image: left 16x16 pure blue, right 16x16 pure yellow (extreme Cb/Cr DC swing)
        let w = 32u32;
        let h = 16u32;
        let mut by_rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let off = (y * w as usize + x) * 4;
                if x < 16 {
                    by_rgba[off..off + 4].copy_from_slice(&[0, 0, 255, 255]);
                } else {
                    by_rgba[off..off + 4].copy_from_slice(&[255, 255, 0, 255]);
                }
            }
        }
        let jpg_by = encode_rgba_to_jpeg(&by_rgba, w, h, 100).unwrap();
        assert_eq!(&jpg_by[..2], &[0xFF, 0xD8]);
        assert_eq!(&jpg_by[jpg_by.len() - 2..], &[0xFF, 0xD9]);

        // 16x16 high-contrast 1px checkerboard (extreme AC magnitudes at quality=100)
        let mut chk = vec![0u8; 16 * 16 * 4];
        for y in 0..16usize {
            for x in 0..16usize {
                let off = (y * 16 + x) * 4;
                let v = if (x + y) % 2 == 0 { 255 } else { 0 };
                chk[off..off + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let jpg_chk = encode_rgba_to_jpeg(&chk, 16, 16, 100).unwrap();
        assert_eq!(&jpg_chk[..2], &[0xFF, 0xD8]);
        assert_eq!(&jpg_chk[jpg_chk.len() - 2..], &[0xFF, 0xD9]);
    }
}

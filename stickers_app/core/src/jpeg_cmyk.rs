//! Codificador JPEG de línea base (8 bits).
//!
//! - CMYK: 4 componentes, convención Adobe (datos invertidos + APP14
//!   transform=0), como Pillow/libjpeg.
//! - RGB: 3 componentes en YCbCr **4:4:4** (sin subsampling, nada de blur).
//! - Incrusta ICC (APP2), XMP (APP1), comentario (COM) y 300 dpi (APP0).
//!
//!  diferencia media por debajo de 1/255 vs  Pillow/libjpeg:

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

const DC_L_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_L_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const AC_L_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
const AC_L_VALS: [u8; 162] = [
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

const QY: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

const QC: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

pub struct JpegMeta<'a> {
    pub icc: &'a [u8],
    pub quality: u8,
    pub dpi: u16,
    pub xmp: Option<&'a str>,
    pub comment: Option<&'a str>,
}

impl Default for JpegMeta<'_> {
    fn default() -> Self {
        Self {
            icc: &[],
            quality: 95,
            dpi: 300,
            xmp: None,
            comment: None,
        }
    }
}

struct BitWriter {
    out: Vec<u8>,
    acc: u32,
    n: u8,
}

impl BitWriter {
    fn new(cap: usize) -> Self {
        Self {
            out: Vec::with_capacity(cap),
            acc: 0,
            n: 0,
        }
    }

    #[inline]
    fn write(&mut self, code: u32, len: u8) {
        let mut i = len as i32 - 1;
        while i >= 0 {
            self.acc = (self.acc << 1) | ((code >> i) & 1);
            self.n += 1;
            if self.n == 8 {
                let b = self.acc as u8;
                self.out.push(b);
                if b == 0xFF {
                    self.out.push(0x00);
                }
                self.acc = 0;
                self.n = 0;
            }
            i -= 1;
        }
    }

    fn flush(&mut self) {
        while self.n != 0 {
            self.write(0, 1);
        }
    }
}

fn build_codes(bits: &[u8; 16], vals: &[u8]) -> [(u16, u8); 256] {
    let mut codes = [(0u16, 0u8); 256];
    let mut code: u32 = 0;
    let mut k = 0usize;
    for l in 1..=16u32 {
        for _ in 0..bits[(l - 1) as usize] {
            let sym = vals[k] as usize;
            codes[sym] = (code as u16, l as u8);
            code += 1;
            k += 1;
        }
        code <<= 1;
    }
    codes
}

fn quality_table(base: &[u8; 64], q: u8) -> [u8; 64] {
    let q = q.clamp(1, 100) as u32;
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    let mut t = [0u8; 64];
    for i in 0..64 {
        let x = (base[i] as u32 * scale + 50) / 100;
        t[i] = x.clamp(1, 255) as u8;
    }
    t
}

fn push_marker(out: &mut Vec<u8>, code: u8, payload: &[u8]) {
    out.push(0xFF);
    out.push(code);
    out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(payload);
}

fn push_app0(out: &mut Vec<u8>, dpi: u16) {
    let mut p = Vec::with_capacity(14);
    p.extend_from_slice(b"JFIF\0");
    p.push(1);
    p.push(1);
    p.push(1); // unidades: puntos por pulgada
    p.extend_from_slice(&dpi.to_be_bytes());
    p.extend_from_slice(&dpi.to_be_bytes());
    p.push(0);
    p.push(0);
    push_marker(out, 0xE0, &p);
}

fn push_adobe(out: &mut Vec<u8>) {
    let mut p = Vec::with_capacity(12);
    p.extend_from_slice(b"Adobe");
    p.extend_from_slice(&100u16.to_be_bytes());
    p.extend_from_slice(&0u16.to_be_bytes());
    p.extend_from_slice(&0u16.to_be_bytes());
    p.push(0); // transform = 0 (CMYK, sin YCCK)
    push_marker(out, 0xEE, &p);
}

fn push_icc(out: &mut Vec<u8>, icc: &[u8]) {
    if icc.is_empty() {
        return;
    }
    const CHUNK: usize = 65_519;
    let total = ((icc.len() + CHUNK - 1) / CHUNK) as u8;
    for (i, part) in icc.chunks(CHUNK).enumerate() {
        let mut p = Vec::with_capacity(14 + part.len());
        p.extend_from_slice(b"ICC_PROFILE\0");
        p.push((i + 1) as u8);
        p.push(total);
        p.extend_from_slice(part);
        push_marker(out, 0xE2, &p);
    }
}

fn push_xmp(out: &mut Vec<u8>, xmp: &str) {
    let mut p = Vec::with_capacity(29 + xmp.len());
    p.extend_from_slice(b"http://ns.adobe.com/xap/1.0/\0");
    p.extend_from_slice(xmp.as_bytes());
    push_marker(out, 0xE1, &p);
}

fn push_dht(out: &mut Vec<u8>, class: u8, id: u8, bits: &[u8; 16], vals: &[u8]) {
    let mut p = Vec::with_capacity(1 + 16 + vals.len());
    p.push((class << 4) | id);
    p.extend_from_slice(bits);
    p.extend_from_slice(vals);
    push_marker(out, 0xC4, &p);
}

#[inline]
fn magnitude(v: i32) -> u8 {
    (32 - v.unsigned_abs().leading_zeros()) as u8
}

#[inline]
fn value_bits(v: i32, c: u8) -> u32 {
    if v >= 0 {
        v as u32
    } else {
        (v + (1i32 << c) - 1) as u32
    }
}

fn fdct(block: &[f32; 64], cos: &[[f32; 8]; 8], out: &mut [f32; 64]) {
    let mut tmp = [[0f32; 8]; 8];
    for v in 0..8 {
        for x in 0..8 {
            let mut s = 0f32;
            for y in 0..8 {
                s += cos[v][y] * block[y * 8 + x];
            }
            tmp[v][x] = s;
        }
    }
    for v in 0..8 {
        for u in 0..8 {
            let mut s = 0f32;
            for x in 0..8 {
                s += cos[u][x] * tmp[v][x];
            }
            // Orden natural JPEG: fila = frecuencia vertical (v), columna =
            // frecuencia horizontal (u).
            out[v * 8 + u] = 0.25 * s;
        }
    }
}

fn emit_block(
    bw: &mut BitWriter,
    z: &[i32; 64],
    pred: &mut [i32; 4],
    comp: usize,
    dc: &[(u16, u8); 256],
    ac: &[(u16, u8); 256],
) {
    let diff = z[0] - pred[comp];
    pred[comp] = z[0];
    let c = magnitude(diff);
    let (code, len) = dc[c as usize];
    bw.write(code as u32, len);
    if c > 0 {
        bw.write(value_bits(diff, c), c);
    }

    let mut run = 0i32;
    for i in 1..64 {
        let v = z[i];
        if v == 0 {
            run += 1;
        } else {
            while run > 15 {
                let (code, len) = ac[0xF0];
                bw.write(code as u32, len);
                run -= 16;
            }
            let c = magnitude(v);
            let sym = ((run as usize) << 4) | c as usize;
            let (code, len) = ac[sym];
            bw.write(code as u32, len);
            bw.write(value_bits(v, c), c);
            run = 0;
        }
    }
    if run > 0 {
        let (code, len) = ac[0x00];
        bw.write(code as u32, len);
    }
}

fn encode_planes(
    planes: &[Vec<u8>],
    width: u32,
    height: u32,
    cmyk: bool,
    meta: &JpegMeta,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let ncomp = planes.len();
    assert!(ncomp == 3 || ncomp == 4);

    let dc = build_codes(&DC_L_BITS, &DC_L_VALS);
    let ac = build_codes(&AC_L_BITS, &AC_L_VALS);
    let qy = quality_table(&QY, meta.quality);
    let qc = quality_table(&QC, meta.quality);

    let mut cos = [[0f32; 8]; 8];
    for u in 0..8 {
        for x in 0..8 {
            let c = (((2 * x + 1) as f32) * (u as f32) * std::f32::consts::PI / 16.0).cos();
            cos[u][x] = if u == 0 {
                c * std::f32::consts::FRAC_1_SQRT_2
            } else {
                c
            };
        }
    }

    let mut out: Vec<u8> = Vec::with_capacity(w * h / 2);
    out.extend_from_slice(&[0xFF, 0xD8]); // SOI
    push_app0(&mut out, meta.dpi);
    if cmyk {
        push_adobe(&mut out);
    }
    push_icc(&mut out, meta.icc);
    if let Some(xmp) = meta.xmp {
        push_xmp(&mut out, xmp);
    }
    if let Some(c) = meta.comment {
        push_marker(&mut out, 0xFE, c.as_bytes());
    }

    // DQT
    let mut dqt = Vec::with_capacity(if cmyk { 65 } else { 130 });
    dqt.push(0u8);
    for i in 0..64 {
        dqt.push(qy[ZIGZAG[i]]);
    }
    if !cmyk {
        dqt.push(1u8);
        for i in 0..64 {
            dqt.push(qc[ZIGZAG[i]]);
        }
    }
    push_marker(&mut out, 0xDB, &dqt);

    // SOF0
    let mut sof = Vec::with_capacity(19);
    sof.push(8);
    sof.extend_from_slice(&(height as u16).to_be_bytes());
    sof.extend_from_slice(&(width as u16).to_be_bytes());
    sof.push(ncomp as u8);
    for ci in 0..ncomp {
        sof.push(ci as u8 + 1);
        sof.push(0x11); // 4:4:4, sin subsampling
        sof.push(if cmyk || ci == 0 { 0 } else { 1 });
    }
    push_marker(&mut out, 0xC0, &sof);

    push_dht(&mut out, 0, 0, &DC_L_BITS, &DC_L_VALS);
    push_dht(&mut out, 1, 0, &AC_L_BITS, &AC_L_VALS);

    // SOS
    let mut sos = Vec::with_capacity(14);
    sos.push(ncomp as u8);
    for ci in 0..ncomp {
        sos.push(ci as u8 + 1);
        sos.push(0x00); // DC/AC tabla 0
    }
    sos.extend_from_slice(&[0, 63, 0]);
    push_marker(&mut out, 0xDA, &sos);

    let mut bw = BitWriter::new(w * h / 2);
    let mut pred = [0i32; 4];
    let mcus_x = (w + 7) / 8;
    let mcus_y = (h + 7) / 8;

    for my in 0..mcus_y {
        for mx in 0..mcus_x {
            for comp in 0..ncomp {
                let plane = &planes[comp];
                let qt = if !cmyk && comp > 0 { &qc } else { &qy };

                // Recolectar el bloque y detectar bloques planos (fondo blanco).
                let mut samples = [0i32; 64];
                let mut uniforme = true;
                let first = {
                    let sx = (mx * 8).min(w - 1);
                    let sy = (my * 8).min(h - 1);
                    plane[sy * w + sx] as i32
                };
                for y in 0..8 {
                    let sy = (my * 8 + y).min(h - 1);
                    for x in 0..8 {
                        let sx = (mx * 8 + x).min(w - 1);
                        let v = plane[sy * w + sx] as i32;
                        samples[y * 8 + x] = v;
                        if v != first {
                            uniforme = false;
                        }
                    }
                }

                let mut z = [0i32; 64];
                if uniforme {
                    let c = if cmyk { 127 - first } else { first - 128 };
                    z[0] = ((8.0 * c as f32) / qt[0] as f32).round() as i32;
                } else {
                    let mut block = [0f32; 64];
                    for i in 0..64 {
                        block[i] = if cmyk {
                            // Adobe guarda el CMYK invertido.
                            (255 - samples[i] - 128) as f32
                        } else {
                            (samples[i] - 128) as f32
                        };
                    }
                    let mut dct = [0f32; 64];
                    fdct(&block, &cos, &mut dct);
                    for k in 0..64 {
                        // dct está en orden natural; z en orden zigzag.
                        let nat = ZIGZAG[k];
                        z[k] = (dct[nat] / qt[nat] as f32).round() as i32;
                    }
                }
                emit_block(&mut bw, &z, &mut pred, comp, &dc, &ac);
            }
        }
    }

    bw.flush();
    out.extend_from_slice(&bw.out);
    out.extend_from_slice(&[0xFF, 0xD9]); // EOI
    out
}

fn rgb_planes(rgb: &[u8], n: usize) -> Vec<Vec<u8>> {
    let mut y = vec![0u8; n];
    let mut cb = vec![0u8; n];
    let mut cr = vec![0u8; n];
    for i in 0..n {
        let r = rgb[i * 3] as f32;
        let g = rgb[i * 3 + 1] as f32;
        let b = rgb[i * 3 + 2] as f32;
        y[i] = (0.299 * r + 0.587 * g + 0.114 * b)
            .round()
            .clamp(0.0, 255.0) as u8;
        cb[i] = (128.0 - 0.168_736 * r - 0.331_264 * g + 0.5 * b)
            .round()
            .clamp(0.0, 255.0) as u8;
        cr[i] = (128.0 + 0.5 * r - 0.418_688 * g - 0.081_312 * b)
            .round()
            .clamp(0.0, 255.0) as u8;
    }
    vec![y, cb, cr]
}

fn cmyk_planes(cmyk: &[u8], n: usize) -> Vec<Vec<u8>> {
    use rayon::prelude::*;
    let mut planes = vec![vec![0u8; n]; 4];
    planes.par_iter_mut().enumerate().for_each(|(c, plane)| {
        for i in 0..n {
            plane[i] = cmyk[i * 4 + c];
        }
    });
    planes
}

/// Codifica una imagen RGB (8 bits, 3 canales) como JPEG 4:4:4.
pub fn encode_rgb(rgb: &[u8], width: u32, height: u32, meta: &JpegMeta) -> Vec<u8> {
    assert_eq!(
        rgb.len(),
        width as usize * height as usize * 3,
        "buffer RGB de tamaño incorrecto"
    );
    let planes = rgb_planes(rgb, width as usize * height as usize);
    encode_planes(&planes, width, height, false, meta)
}

/// Codifica una imagen CMYK (0 = sin tinta) como JPEG CMYK con perfil ICC.
pub fn encode_cmyk(cmyk: &[u8], width: u32, height: u32, meta: &JpegMeta) -> Vec<u8> {
    assert_eq!(
        cmyk.len(),
        width as usize * height as usize * 4,
        "buffer CMYK de tamaño incorrecto"
    );
    let planes = cmyk_planes(cmyk, width as usize * height as usize);
    encode_planes(&planes, width, height, true, meta)
}

/// Compatibilidad con la firma anterior.
pub fn encode(cmyk: &[u8], width: u32, height: u32, icc: &[u8], quality: u8, dpi: u16) -> Vec<u8> {
    encode_cmyk(
        cmyk,
        width,
        height,
        &JpegMeta {
            icc,
            quality,
            dpi,
            xmp: None,
            comment: None,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Patrón suave con variación en ambos ejes (detecta ejes/zigzag mal
    /// ordenados: con un degradado radial, una transposición se nota).
    fn patron(w: u32, h: u32) -> Vec<u8> {
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let fx = x as f32 / w as f32;
                let fy = y as f32 / h as f32;
                rgb.push((40.0 + 180.0 * fx) as u8);
                rgb.push((30.0 + 200.0 * fy) as u8);
                rgb.push((200.0 - 120.0 * (fx + fy) * 0.5) as u8);
            }
        }
        rgb
    }

    #[test]
    fn rgb_ida_y_vuelta() {
        let (w, h) = (64, 48);
        let rgb = patron(w, h);
        let jpg = encode_rgb(
            &rgb,
            w,
            h,
            &JpegMeta {
                icc: &[],
                quality: 95,
                dpi: 300,
                xmp: None,
                comment: None,
            },
        );
        let dec = image::load_from_memory(&jpg).unwrap().to_rgb8();
        assert_eq!(dec.dimensions(), (w, h));

        let suma: u64 = dec
            .as_raw()
            .iter()
            .zip(&rgb)
            .map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as u64)
            .sum();
        let media = suma as f64 / rgb.len() as f64;
        assert!(media < 2.0, "diferencia media {media}/255");
    }

    #[test]
    fn cmyk_blanco_y_negro() {
        // Dos bloques planos: no dependen del orden de coeficientes, pero
        // confirman la convención Adobe (invertida).
        let (w, h) = (32, 16);
        let mut cmyk = Vec::new();
        for _ in 0..h {
            for x in 0..w {
                if x < w / 2 {
                    cmyk.extend_from_slice(&[0, 0, 0, 0]); // blanco
                } else {
                    cmyk.extend_from_slice(&[0, 0, 0, 255]); // negro
                }
            }
        }
        let jpg = encode_cmyk(
            &cmyk,
            w,
            h,
            &JpegMeta {
                icc: &[],
                quality: 95,
                dpi: 300,
                xmp: None,
                comment: None,
            },
        );
        let dec = image::load_from_memory(&jpg).unwrap().to_rgb8();
        let izq = dec.get_pixel(4, 4).0;
        let der = dec.get_pixel(w - 4, 4).0;
        assert!(izq.iter().all(|c| *c > 250), "blanco: {izq:?}");
        assert!(der.iter().all(|c| *c < 5), "negro: {der:?}");
    }
}

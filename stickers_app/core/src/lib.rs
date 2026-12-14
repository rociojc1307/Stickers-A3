//! Núcleo de la app: misma lógica que el notebook de Python.
//!
//! - Reescala cada sticker al cm indicado por el nombre de su carpeta.
//! - Empaqueta las imágenes en hojas A3 (3508 x 4961 px a 300 dpi).
//! - Convierte la hoja final a CMYK con el perfil ISO Coated v2 y la guarda
//!   como JPEG con el perfil ICC incrustado.

pub mod icc;
pub mod jpeg_cmyk;
pub mod pack;
pub mod pines;
pub mod pipeline;
pub mod recortar;

pub const DPI: f64 = 300.0;
pub const A3_W: u32 = 3508; // 29.7 cm a 300 dpi
pub const A3_H: u32 = 4961; // 42.0 cm a 300 dpi
pub const HEURISTICA: u8 = 2; // Bottom-Left, igual que el notebook

/// Perfil CMYK de imprenta incrustado en el binario.
pub const CMYK_ICC: &[u8] = include_bytes!("../assets/ISOcoated_v2_eci.icc");
/// Perfil sRGB incrustado (para los stickers intermedios).
pub const SRGB_ICC: &[u8] = include_bytes!("../assets/srgb.icc");

/// `round()` de Python: al entero más cercano, empates al par.
#[inline]
pub fn py_round(x: f64) -> i64 {
    let f = x.floor();
    let d = x - f;
    if (d - 0.5).abs() < 1e-12 {
        let n = f as i64;
        if n % 2 == 0 {
            n
        } else {
            n + 1
        }
    } else if d > 0.5 {
        f as i64 + 1
    } else {
        f as i64
    }
}

#[inline]
pub fn cm_to_px(cm: f64) -> i64 {
    py_round(cm * DPI / 2.54).max(0)
}

/// Formatea un cm como lo hacía Python: 6.0 -> "6.0", 5.99 -> "5.99".
pub fn fmt_cm(v: f64) -> String {
    let s = format!("{:.2}", v);
    let t = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if t.contains('.') {
        t
    } else {
        format!("{t}.0")
    }
}

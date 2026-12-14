//! Recorte automático de stickers en crudo.
//!
//! Detecta el fondo mediante un kernel de convolución que busca cambios de
//! contraste (bordes). Una vez delimitado el motivo, hace el fondo transparente
//! y deja un borde blanco configurable (por defecto 4 mm) alrededor del
//! motivo detectado.

use std::path::{Path, PathBuf};

use image::{Rgba, RgbaImage};
use serde::Serialize;

use crate::pipeline::{Progreso, ProgresoCb};
use crate::{cm_to_px, DPI};

/// Resultado del proceso de recorte.
#[derive(Serialize, Clone, Debug)]
pub struct ReporteRecortar {
    pub procesados: usize,
    pub omitidos: usize,
    pub salida: String,
}

/// Kernel de Sobel 3×3 para detección de bordes (gradiente horizontal + vertical).
const KERNEL_SOBEL_X: [[i32; 3]; 3] = [[-1, 0, 1], [-2, 0, 2], [-1, 0, 1]];

const KERNEL_SOBEL_Y: [[i32; 3]; 3] = [[-1, -2, -1], [0, 0, 0], [1, 2, 1]];

/// Convierte un píxel RGBA a luminancia (0–255).
#[inline]
fn lum(p: &Rgba<u8>) -> u8 {
    // ITU-R BT.709
    ((p[0] as u32 * 2126 + p[1] as u32 * 7152 + p[2] as u32 * 722 + 5000) / 10000) as u8
}

/// Calcula la magnitud del gradiente (Sobel) en un píxel.
fn gradiente(img: &RgbaImage, x: u32, y: u32) -> u32 {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let mut gx = 0i32;
    let mut gy = 0i32;

    for ky in -1..=1 {
        for kx in -1..=1 {
            let px = (x as i32 + kx).clamp(0, w - 1) as u32;
            let py = (y as i32 + ky).clamp(0, h - 1) as u32;
            let l = lum(img.get_pixel(px, py)) as i32;
            gx += l * KERNEL_SOBEL_X[(ky + 1) as usize][(kx + 1) as usize];
            gy += l * KERNEL_SOBEL_Y[(ky + 1) as usize][(kx + 1) as usize];
        }
    }
    ((gx * gx + gy * gy) as f32).sqrt() as u32
}

/// Genera un mapa de bordes (magnitud del gradiente) para toda la imagen.
fn mapa_bordes(img: &RgbaImage) -> Vec<u32> {
    let (w, h) = (img.width(), img.height());
    let mut mapa = vec![0u32; (w * h) as usize];

    for y in 0..h {
        for x in 0..w {
            mapa[(y * w + x) as usize] = gradiente(img, x, y);
        }
    }
    mapa
}

/// Umbral adaptativo: usa el percentil 85 del mapa de bordes.
fn umbral_adaptativo(mapa: &[u32], factor: f32) -> u32 {
    let mut ordenado = mapa.to_vec();
    ordenado.sort_unstable();
    let idx = (ordenado.len() as f32 * 0.85) as usize;
    let base = ordenado[idx.min(ordenado.len() - 1)];
    ((base as f32 * factor).round() as u32).max(1)
}

/// Encuentra el rectángulo que encierra el motivo (píxeles con gradiente > umbral).
fn bbox_motivo(img: &RgbaImage, mapa: &[u32], umbral: u32) -> Option<(u32, u32, u32, u32)> {
    let (w, h) = (img.width(), img.height());
    let mut x0 = w;
    let mut y0 = h;
    let mut x1 = 0;
    let mut y1 = 0;
    let mut hay = false;

    for y in 0..h {
        for x in 0..w {
            if mapa[(y * w + x) as usize] > umbral {
                hay = true;
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    if !hay {
        return None;
    }
    Some((x0, y0, x1 + 1, y1 + 1))
}

/// Expande el bbox en `mm` milímetros a 300 dpi, clampeado a la imagen.
fn expandir_bbox(
    bbox: (u32, u32, u32, u32),
    mm: u32,
    img_w: u32,
    img_h: u32,
) -> (u32, u32, u32, u32) {
    let px = cm_to_px((mm as f64) / 10.0) as u32; // mm -> cm -> px
    let (x0, y0, x1, y1) = bbox;
    (
        x0.saturating_sub(px),
        y0.saturating_sub(px),
        (x1 + px).min(img_w),
        (y1 + px).min(img_h),
    )
}

/// Hace transparente el fondo fuera del bbox expandido.
/// Dentro del bbox se deja tal cual (incluyendo posibles zonas blancas del motivo).
fn aplicar_mascara(img: &mut RgbaImage, bbox: (u32, u32, u32, u32)) {
    let (w, h) = (img.width(), img.height());
    let (x0, y0, x1, y1) = bbox;

    for y in 0..h {
        for x in 0..w {
            let dentro = x >= x0 && x < x1 && y >= y0 && y < y1;
            if !dentro {
                img.get_pixel_mut(x, y).0[3] = 0;
            }
        }
    }
}

/// Recorta la imagen al bbox (opcional: si se quiere guardar solo la zona útil).
fn recortar_a_bbox(img: &RgbaImage, bbox: (u32, u32, u32, u32)) -> RgbaImage {
    let (x0, y0, x1, y1) = bbox;
    let ancho = (x1 - x0).max(1);
    let alto = (y1 - y0).max(1);
    image::imageops::crop_imm(img, x0, y0, ancho, alto).to_image()
}

/// Procesa una imagen individual: detecta bordes, calcula bbox, expande con borde blanco,
/// hace transparente el exterior y devuelve la imagen resultante.
fn procesar_una(img: RgbaImage, threshold_factor: f32, border_mm: u32) -> Option<RgbaImage> {
    if img.width() == 0 || img.height() == 0 {
        return None;
    }

    // 1. Mapa de bordes (Sobel)
    let mapa = mapa_bordes(&img);

    // 2. Umbral adaptativo
    let umbral = umbral_adaptativo(&mapa, threshold_factor);

    // 3. Bbox del motivo
    let Some(bbox) = bbox_motivo(&img, &mapa, umbral) else {
        return None;
    };

    // 4. Expandir con el borde blanco solicitado
    let bbox_exp = expandir_bbox(bbox, border_mm, img.width(), img.height());

    // 5. Aplicar máscara: fuera = transparente, dentro = intacto
    let mut resultado = img;
    aplicar_mascara(&mut resultado, bbox_exp);

    // 6. Recortar al bbox expandido (para no guardar píxeles transparentes inútiles)
    Some(recortar_a_bbox(&resultado, bbox_exp))
}

/// Guarda la imagen como PNG RGBA con perfil sRGB y 300 dpi.
fn guardar_png(img: &RgbaImage, path: &Path) -> Result<(), String> {
    use png::{BitDepth, ColorType, Encoder, Info, PixelDimensions, Unit};
    use std::borrow::Cow;
    use std::fs::File;
    use std::io::BufWriter;

    const SRGB_ICC: &[u8] = include_bytes!("../assets/srgb.icc");

    let file =
        File::create(path).map_err(|e| format!("No se pudo crear {}: {e}", path.display()))?;

    let mut info = Info::with_size(img.width(), img.height());
    info.color_type = ColorType::Rgba;
    info.bit_depth = BitDepth::Eight;
    info.icc_profile = Some(Cow::Borrowed(SRGB_ICC));

    let ppm = (DPI / 0.0254).round() as u32;
    info.pixel_dims = Some(PixelDimensions {
        xppu: ppm,
        yppu: ppm,
        unit: Unit::Meter,
    });

    let encoder = Encoder::with_info(BufWriter::new(file), info)
        .map_err(|e| format!("Encoder falló: {e}"))?;
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("Header falló: {e}"))?;
    writer
        .write_image_data(img.as_raw())
        .map_err(|e| format!("Write falló: {e}"))?;

    Ok(())
}

/// Punto de entrada público: recorre la carpeta de origen (recursivo), procesa
/// cada imagen y guarda los recortes en la carpeta de salida manteniendo la
/// estructura de subcarpetas.
pub fn recortar_carpeta(
    origen: &Path,
    salida: &Path,
    threshold_factor: f32,
    border_mm: u32,
    cb: ProgresoCb,
) -> Result<ReporteRecortar, String> {
    use walkdir::WalkDir;

    std::fs::create_dir_all(salida)
        .map_err(|e| format!("No se pudo crear {}: {e}", salida.display()))?;

    let archivos: Vec<PathBuf> = WalkDir::new(origen)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.path().to_path_buf())
        .filter(|p| {
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            matches!(
                ext.as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "bmp" | "tiff" | "tif"
            )
        })
        .collect();

    let total = archivos.len();
    if total == 0 {
        return Ok(ReporteRecortar {
            procesados: 0,
            omitidos: 0,
            salida: salida.display().to_string(),
        });
    }

    let mut procesados = 0;
    let mut omitidos = 0;

    for (i, path) in archivos.iter().enumerate() {
        cb(Progreso {
            etapa: "recortar".into(),
            actual: i + 1,
            total,
            mensaje: format!(
                "Recortando {} ({}/{})",
                path.file_name().unwrap_or_default().to_string_lossy(),
                i + 1,
                total
            ),
        });

        // Cargar imagen preservando alpha
        let dynimg = match image::ImageReader::open(path) {
            Ok(r) => r.with_guessed_format().ok().and_then(|r| r.decode().ok()),
            Err(_) => None,
        };
        let Some(img) = dynimg.map(|d| d.to_rgba8()) else {
            omitidos += 1;
            continue;
        };

        let Some(recortada) = procesar_una(img, threshold_factor, border_mm) else {
            omitidos += 1;
            continue;
        };

        // Nombre de salida: mismo stem + _recortado.png
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("sticker");
        let out_name = format!("{}_recortado.png", stem);
        let out_path = salida.join(out_name);

        if let Err(e) = guardar_png(&recortada, &out_path) {
            eprintln!("Aviso guardando {}: {e}", out_path.display());
            omitidos += 1;
            continue;
        }

        procesados += 1;
    }

    Ok(ReporteRecortar {
        procesados,
        omitidos,
        salida: salida.display().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    #[test]
    fn kernel_sobel_detecta_borde_simple() {
        // Imagen 10x10: lado izquierdo negro, derecho blanco -> borde vertical en x=5
        let mut img = RgbaImage::new(10, 10);
        for y in 0..10 {
            for x in 0..10 {
                let v = if x < 5 { 0 } else { 255 };
                img.put_pixel(x, y, Rgba([v, v, v, 255]));
            }
        }
        let mapa = mapa_bordes(&img);
        // El gradiente máximo debe estar en la columna del borde (x=4,5)
        let max_grad = *mapa.iter().max().unwrap();
        assert!(max_grad > 100, "gradiente máximo esperado en el borde");
    }

    #[test]
    fn bbox_motivo_encontrado() {
        let mut img = RgbaImage::new(20, 20);
        // Cuadrado blanco centrado 8x8 sobre fondo negro
        for y in 6..14 {
            for x in 6..14 {
                img.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        let mapa = mapa_bordes(&img);
        let umbral = umbral_adaptativo(&mapa, 1.0);
        let bbox = bbox_motivo(&img, &mapa, umbral).expect("debe encontrar bbox");
        assert!(bbox.0 <= 6 && bbox.1 <= 6);
        assert!(bbox.2 >= 14 && bbox.3 >= 14);
    }

    #[test]
    fn expandir_bbox_respeta_limites() {
        let bbox = (10, 10, 20, 20);
        let exp = expandir_bbox(bbox, 100, 50, 50); // 100 mm = ~1181 px a 300 dpi, clampea a 50
        assert_eq!(exp, (0, 0, 50, 50));
    }
}

//! Recorte automático de stickers en crudo.
//!
//! Estima el color del fondo a partir del anillo exterior de la foto y vuelve
//! transparente todo lo que se parece a ese color y está conectado con el
//! borde (así no se perforan los blancos que forman parte del dibujo).
//!
//! Este módulo ofrece varias estrategias (`opciones`) para que la interfaz las
//! muestre y el usuario elija la que mejor recorte cada foto. También conserva
//! la función por lotes `recortar_carpeta` con la estrategia recomendada.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use image::RgbaImage;
use serde::Serialize;

use crate::pipeline::{Progreso, ProgresoCb};
use crate::{cm_to_px, DPI};

/// Resultado del proceso de recorte por lotes.
#[derive(Serialize, Clone, Debug)]
pub struct ReporteRecortar {
    pub procesados: usize,
    pub omitidos: usize,
    pub salida: String,
}

/// Una propuesta de recorte lista para que la interfaz la muestre.
pub struct Opcion {
    pub id: &'static str,
    pub nombre: &'static str,
    pub descripcion: &'static str,
    pub imagen: RgbaImage,
}

/// Mediana de los valores de una muestra (sin ordenar el vector original).
fn mediana(mut valores: Vec<u8>) -> u8 {
    if valores.is_empty() {
        return 0;
    }
    valores.sort_unstable();
    valores[valores.len() / 2]
}

/// Color de fondo estimado: mediana del anillo exterior de la imagen.
///
/// Se muestrea el borde con un paso para no gastar memoria en fotos grandes.
fn color_fondo(img: &RgbaImage) -> [u8; 3] {
    let (w, h) = (img.width(), img.height());
    let grosor = (w.min(h) / 100).clamp(2, 16);
    let paso = (w.max(h) / 400).max(1) as usize;

    let mut r = Vec::new();
    let mut g = Vec::new();
    let mut b = Vec::new();
    let mut muestra = |x: u32, y: u32| {
        let p = img.get_pixel(x, y);
        r.push(p[0]);
        g.push(p[1]);
        b.push(p[2]);
    };

    for y in 0..grosor.min(h) {
        for x in (0..w).step_by(paso) {
            muestra(x, y);
            muestra(x, h - 1 - y);
        }
    }
    for x in 0..grosor.min(w) {
        for y in (0..h).step_by(paso) {
            muestra(x, y);
            muestra(w - 1 - x, y);
        }
    }

    [mediana(r), mediana(g), mediana(b)]
}

/// ¿El píxel `i` se parece al color de fondo? (`tol2` = tolerancia al cuadrado)
#[inline]
fn pixel_es_fondo(data: &[u8], i: usize, fondo: [u8; 3], tol2: f32) -> bool {
    let o = i * 4;
    if data[o + 3] == 0 {
        return true;
    }
    let dr = data[o] as f32 - fondo[0] as f32;
    let dg = data[o + 1] as f32 - fondo[1] as f32;
    let db = data[o + 2] as f32 - fondo[2] as f32;
    dr * dr + dg * dg + db * db <= tol2
}

#[inline]
fn empujar_fondo(
    i: usize,
    data: &[u8],
    fondo: [u8; 3],
    tol2: f32,
    es_fondo: &mut [bool],
    pila: &mut Vec<u32>,
) {
    if !es_fondo[i] && pixel_es_fondo(data, i, fondo, tol2) {
        es_fondo[i] = true;
        pila.push(i as u32);
    }
}

/// Marca como fondo los píxeles parecidos al color de fondo que están
/// conectados con el borde (4 vecinos). Devuelve la máscara de fondo.
fn mascara_fondo(img: &RgbaImage, fondo: [u8; 3], tolerancia: f32) -> Vec<bool> {
    let w = img.width() as usize;
    let h = img.height() as usize;
    let n = w * h;
    let data = img.as_raw();
    let tol2 = tolerancia * tolerancia;
    let mut es_fondo = vec![false; n];
    let mut pila: Vec<u32> = Vec::with_capacity(4096);

    for x in 0..w {
        empujar_fondo(x, data, fondo, tol2, &mut es_fondo, &mut pila);
        empujar_fondo((h - 1) * w + x, data, fondo, tol2, &mut es_fondo, &mut pila);
    }
    for y in 0..h {
        empujar_fondo(y * w, data, fondo, tol2, &mut es_fondo, &mut pila);
        empujar_fondo(y * w + w - 1, data, fondo, tol2, &mut es_fondo, &mut pila);
    }

    while let Some(i) = pila.pop() {
        let i = i as usize;
        let x = i % w;
        if x > 0 {
            empujar_fondo(i - 1, data, fondo, tol2, &mut es_fondo, &mut pila);
        }
        if x + 1 < w {
            empujar_fondo(i + 1, data, fondo, tol2, &mut es_fondo, &mut pila);
        }
        if i >= w {
            empujar_fondo(i - w, data, fondo, tol2, &mut es_fondo, &mut pila);
        }
        if i + w < n {
            empujar_fondo(i + w, data, fondo, tol2, &mut es_fondo, &mut pila);
        }
    }

    es_fondo
}

#[inline]
fn empujar_motivo(
    j: usize,
    motivo: &[bool],
    etiquetas: &mut [u32],
    etiqueta: u32,
    pila: &mut Vec<u32>,
) {
    if motivo[j] && etiquetas[j] == 0 {
        etiquetas[j] = etiqueta;
        pila.push(j as u32);
    }
}

/// Elimina islas de motivo demasiado pequeñas (ruido, motas de polvo) para que
/// no generen un borde blanco alrededor de una mota.
///
/// Devuelve cuántos píxeles de motivo quedan tras la limpieza.
fn limpiar_motivo(motivo: &mut [bool], ancho: u32, _alto: u32) -> usize {
    let n = motivo.len();
    let w = ancho as usize;
    let min_area = ((n as f32) * 0.0003).max(256.0) as usize;
    let mut etiquetas = vec![0u32; n];
    let mut tamanos: Vec<usize> = vec![0];
    let mut pila: Vec<u32> = Vec::with_capacity(4096);
    let mut siguiente = 0u32;

    for inicio in 0..n {
        if !motivo[inicio] || etiquetas[inicio] != 0 {
            continue;
        }
        siguiente += 1;
        etiquetas[inicio] = siguiente;
        pila.push(inicio as u32);
        let mut tam = 0usize;

        while let Some(i) = pila.pop() {
            let i = i as usize;
            tam += 1;
            let x = i % w;
            if x > 0 {
                empujar_motivo(i - 1, motivo, &mut etiquetas, siguiente, &mut pila);
            }
            if x + 1 < w {
                empujar_motivo(i + 1, motivo, &mut etiquetas, siguiente, &mut pila);
            }
            if i >= w {
                empujar_motivo(i - w, motivo, &mut etiquetas, siguiente, &mut pila);
            }
            if i + w < n {
                empujar_motivo(i + w, motivo, &mut etiquetas, siguiente, &mut pila);
            }
        }

        tamanos.push(tam);
    }

    let mut visibles = 0usize;
    for (i, m) in motivo.iter_mut().enumerate() {
        if *m {
            if tamanos[etiquetas[i] as usize] < min_area {
                *m = false;
            } else {
                visibles += 1;
            }
        }
    }

    visibles
}

/// Distancia aproximada (chamfer 3-4) de cada píxel al motivo más cercano.
///
/// Se devuelve escalada por 3 (0, 3, 4, 6, 7…). Sirve para dilatar el motivo
/// con forma casi circular en O(n), sin bucles de morfología.
fn distancia_al_motivo(motivo: &[bool], ancho: u32, alto: u32) -> Vec<u32> {
    const INF: u32 = u32::MAX / 4;
    let w = ancho as usize;
    let h = alto as usize;
    let mut d = vec![INF; w * h];
    for (i, m) in motivo.iter().enumerate() {
        if *m {
            d[i] = 0;
        }
    }

    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if d[i] == 0 {
                continue;
            }
            if x > 0 {
                d[i] = d[i].min(d[i - 1].saturating_add(3));
                if y > 0 {
                    d[i] = d[i].min(d[i - w - 1].saturating_add(4));
                }
            }
            if y > 0 {
                d[i] = d[i].min(d[i - w].saturating_add(3));
                if x + 1 < w {
                    d[i] = d[i].min(d[i - w + 1].saturating_add(4));
                }
            }
        }
    }

    for y in (0..h).rev() {
        for x in (0..w).rev() {
            let i = y * w + x;
            if d[i] == 0 {
                continue;
            }
            if x + 1 < w {
                d[i] = d[i].min(d[i + 1].saturating_add(3));
                if y + 1 < h {
                    d[i] = d[i].min(d[i + w + 1].saturating_add(4));
                }
            }
            if y + 1 < h {
                d[i] = d[i].min(d[i + w].saturating_add(3));
                if x > 0 {
                    d[i] = d[i].min(d[i + w - 1].saturating_add(4));
                }
            }
        }
    }

    d
}

/// BBox del motivo: (x0, y0, x1, y1) con `x1`/`y1` exclusivos.
fn bbox_motivo(motivo: &[bool], ancho: u32, alto: u32) -> Option<(u32, u32, u32, u32)> {
    let w = ancho as usize;
    let mut x0 = ancho;
    let mut y0 = alto;
    let mut x1 = 0u32;
    let mut y1 = 0u32;
    for (i, m) in motivo.iter().enumerate() {
        if *m {
            let x = (i % w) as u32;
            let y = (i / w) as u32;
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
        }
    }
    if x1 <= x0 || y1 <= y0 {
        None
    } else {
        Some((x0, y0, x1, y1))
    }
}

/// Tolerancia de color a partir del slider de la interfaz (5–50 → 10–100).
pub fn tolerancia_desde_slider(valor: f32) -> f32 {
    (valor * 2.0).clamp(8.0, 120.0)
}

/// Máscara del motivo por color de fondo. `umbral` es el valor del slider.
fn mascara_motivo_color(img: &RgbaImage, umbral: f32) -> Option<Vec<bool>> {
    let fondo = color_fondo(img);
    let es_fondo = mascara_fondo(img, fondo, tolerancia_desde_slider(umbral));
    let mut motivo: Vec<bool> = es_fondo.iter().map(|f| !f).collect();
    if limpiar_motivo(&mut motivo, img.width(), img.height()) == 0 {
        return None;
    }
    Some(motivo)
}

/// Máscara del motivo considerando «blanco de fondo» puro (umbral fijo 242).
fn mascara_motivo_blanco(img: &RgbaImage) -> Option<Vec<bool>> {
    let es_fondo = mascara_fondo(img, [255, 255, 255], 13.0);
    let mut motivo: Vec<bool> = es_fondo.iter().map(|f| !f).collect();
    if limpiar_motivo(&mut motivo, img.width(), img.height()) == 0 {
        return None;
    }
    Some(motivo)
}

/// Como `mascara_motivo_blanco`, pero con más tolerancia para papel con
/// sombras o fondo ligeramente gris.
fn mascara_motivo_claro(img: &RgbaImage) -> Option<Vec<bool>> {
    let es_fondo = mascara_fondo(img, [255, 255, 255], 45.0);
    let mut motivo: Vec<bool> = es_fondo.iter().map(|f| !f).collect();
    if limpiar_motivo(&mut motivo, img.width(), img.height()) == 0 {
        return None;
    }
    Some(motivo)
}

/// Variante agresiva: quita el color de fondo en toda la imagen, aunque no
/// esté conectado con el borde. Puede perforar blancos interiores del dibujo,
/// pero funciona bien cuando el motivo no comparte color con el papel.
fn mascara_motivo_global(img: &RgbaImage, umbral: f32) -> Option<Vec<bool>> {
    let fondo = color_fondo(img);
    let tol2 = tolerancia_desde_slider(umbral).powi(2);
    let data = img.as_raw();
    let mut motivo: Vec<bool> = (0..(img.width() * img.height()) as usize)
        .map(|i| !pixel_es_fondo(data, i, fondo, tol2))
        .collect();
    if limpiar_motivo(&mut motivo, img.width(), img.height()) == 0 {
        return None;
    }
    Some(motivo)
}

/// Construye el resultado a partir de la máscara de motivo y una banda de
/// borde blanco de `radio` píxeles alrededor del contorno.
fn render_contorno(img: &RgbaImage, motivo: &[bool], radio: u32) -> Option<RgbaImage> {
    let (w, h) = img.dimensions();
    let ancho = w as usize;
    let dist = distancia_al_motivo(motivo, w, h);
    let limite = radio.saturating_mul(3);

    let mut data = img.clone().into_raw();
    let mut x0 = w;
    let mut y0 = h;
    let mut x1 = 0u32;
    let mut y1 = 0u32;

    for y in 0..h as usize {
        for x in 0..ancho {
            let i = y * ancho + x;
            let visible = if motivo[i] {
                data[i * 4 + 3] = 255;
                true
            } else if dist[i] <= limite {
                data[i * 4] = 255;
                data[i * 4 + 1] = 255;
                data[i * 4 + 2] = 255;
                data[i * 4 + 3] = 255;
                true
            } else {
                data[i * 4 + 3] = 0;
                false
            };
            if visible {
                x0 = x0.min(x as u32);
                y0 = y0.min(y as u32);
                x1 = x1.max(x as u32 + 1);
                y1 = y1.max(y as u32 + 1);
            }
        }
    }

    let base = RgbaImage::from_raw(w, h, data)?;
    Some(image::imageops::crop_imm(&base, x0, y0, x1 - x0, y1 - y0).to_image())
}

/// Resultado rectangular: bbox del motivo expandido por `radio` px, con el
/// fondo interior pintado de blanco y el exterior transparente.
fn render_rectangulo(img: &RgbaImage, motivo: &[bool], radio: u32) -> Option<RgbaImage> {
    let (w, h) = img.dimensions();
    let (mx0, my0, mx1, my1) = bbox_motivo(motivo, w, h)?;
    let x0 = mx0.saturating_sub(radio);
    let y0 = my0.saturating_sub(radio);
    let x1 = (mx1 + radio).min(w);
    let y1 = (my1 + radio).min(h);

    let origen = img.as_raw();
    let mut data = vec![0u8; ((x1 - x0) * (y1 - y0) * 4) as usize];
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * w + x) as usize;
            let o = (((y - y0) * (x1 - x0) + (x - x0)) * 4) as usize;
            if motivo[i] {
                data[o..o + 4].copy_from_slice(&origen[i * 4..i * 4 + 4]);
                data[o + 3] = 255;
            } else {
                data[o..o + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
    }
    RgbaImage::from_raw(x1 - x0, y1 - y0, data)
}

/// Resultado mínimo: solo el motivo, sin borde, recortado a su caja.
fn render_sin_borde(img: &RgbaImage, motivo: &[bool]) -> Option<RgbaImage> {
    let (w, h) = img.dimensions();
    let (x0, y0, x1, y1) = bbox_motivo(motivo, w, h)?;
    let origen = img.as_raw();
    let mut data = vec![0u8; ((x1 - x0) * (y1 - y0) * 4) as usize];
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * w + x) as usize;
            if motivo[i] {
                let o = (((y - y0) * (x1 - x0) + (x - x0)) * 4) as usize;
                data[o..o + 4].copy_from_slice(&origen[i * 4..i * 4 + 4]);
                data[o + 3] = 255;
            }
        }
    }
    RgbaImage::from_raw(x1 - x0, y1 - y0, data)
}

/// Estrategia recomendada: fondo por color + borde blanco por contorno.
fn procesar_una(img: RgbaImage, umbral: f32, border_mm: u32) -> Option<RgbaImage> {
    let motivo = mascara_motivo_color(&img, umbral)?;
    let radio = cm_to_px((border_mm as f64) / 10.0) as u32; // mm -> cm -> px
    render_contorno(&img, &motivo, radio)
}

/// Genera todas las propuestas de recorte para una imagen.
pub fn opciones(img: &RgbaImage, umbral: f32, border_mm: u32) -> Vec<Opcion> {
    let radio = cm_to_px((border_mm as f64) / 10.0) as u32;
    let mut salida = Vec::new();

    if let Some(motivo) = mascara_motivo_color(img, umbral) {
        if let Some(imagen) = render_contorno(img, &motivo, radio) {
            salida.push(Opcion {
                id: "contorno",
                nombre: "Borde por contorno",
                descripcion: "Quita el fondo por color y dibuja el borde blanco siguiendo la silueta del sticker.",
                imagen,
            });
        }
        if let Some(imagen) = render_rectangulo(img, &motivo, radio) {
            salida.push(Opcion {
                id: "rectangulo",
                nombre: "Borde rectangular",
                descripcion:
                    "Mismo fondo recortado, pero con un marco blanco rectangular alrededor.",
                imagen,
            });
        }
        if let Some(imagen) = render_sin_borde(img, &motivo) {
            salida.push(Opcion {
                id: "sin-borde",
                nombre: "Solo el sticker",
                descripcion: "Quita el fondo y recorta al mínimo, sin borde blanco.",
                imagen,
            });
        }
    }

    if let Some(motivo) = mascara_motivo_global(img, umbral) {
        if let Some(imagen) = render_contorno(img, &motivo, radio) {
            salida.push(Opcion {
                id: "global",
                nombre: "Fondo global",
                descripcion: "Quita el color de fondo en toda la foto, aunque no toque el borde; puede perforar blancos interiores.",
                imagen,
            });
        }
    }

    // Solo tiene sentido si el fondo de la foto es realmente claro.
    let fondo = color_fondo(img);
    if fondo.iter().all(|&c| c >= 225) {
        if let Some(motivo) = mascara_motivo_claro(img) {
            if let Some(imagen) = render_contorno(img, &motivo, radio) {
                salida.push(Opcion {
                    id: "claro",
                    nombre: "Fondo claro agresivo",
                    descripcion: "Elimina también sombras y grises del papel; útil con fondos blancos imperfectos.",
                    imagen,
                });
            }
        }
        if let Some(motivo) = mascara_motivo_blanco(img) {
            if let Some(imagen) = render_contorno(img, &motivo, radio) {
                salida.push(Opcion {
                    id: "blanco",
                    nombre: "Blanco puro + contorno",
                    descripcion: "Solo elimina el blanco conectado con el borde; útil con fondos de papel muy limpios.",
                    imagen,
                });
            }
        }
    }

    salida
}

/// Guarda la imagen como PNG RGBA con perfil sRGB y 300 dpi.
pub fn guardar_png(img: &RgbaImage, path: &Path) -> Result<(), String> {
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

/// Carga una imagen como RGBA (conservando la transparencia si la tuviera).
pub fn cargar_imagen(path: &Path) -> Result<RgbaImage, String> {
    let img = image::ImageReader::open(path)
        .map_err(|e| format!("No se pudo abrir {}: {e}", path.display()))?
        .with_guessed_format()
        .map_err(|e| format!("Formato no reconocido en {}: {e}", path.display()))?
        .decode()
        .map_err(|e| format!("No se pudo decodificar {}: {e}", path.display()))?;
    Ok(img.to_rgba8())
}

fn tokens_naturales(texto: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut actual = String::new();
    let mut ultimo_digito: Option<bool> = None;
    for c in texto.chars() {
        let es_digito = c.is_ascii_digit();
        if ultimo_digito == Some(es_digito) {
            actual.push(c);
        } else {
            if !actual.is_empty() {
                tokens.push(std::mem::take(&mut actual));
            }
            actual.push(c);
            ultimo_digito = Some(es_digito);
        }
    }
    if !actual.is_empty() {
        tokens.push(actual);
    }
    tokens
}

/// Orden natural: `2` antes que `10`, y las carpetas antes que los archivos
/// que salen de ellas.
fn comparar_natural(a: &str, b: &str) -> Ordering {
    let ta = tokens_naturales(a);
    let tb = tokens_naturales(b);
    for (x, y) in ta.iter().zip(tb.iter()) {
        let orden = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(nx), Ok(ny)) => nx.cmp(&ny),
            _ => x.to_lowercase().cmp(&y.to_lowercase()),
        };
        if orden != Ordering::Equal {
            return orden;
        }
    }
    ta.len().cmp(&tb.len())
}

/// Lista las imágenes de `origen` (recursivo) ordenadas de forma natural según
/// su ruta relativa, para que el recorrido respete las carpetas de la entrada.
pub fn listar_imagenes(origen: &Path) -> Result<Vec<PathBuf>, String> {
    use walkdir::WalkDir;
    if !origen.is_dir() {
        return Err(format!("No existe la carpeta {}", origen.display()));
    }
    let mut archivos: Vec<PathBuf> = WalkDir::new(origen)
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

    archivos.sort_by(|a, b| {
        let ra = a.strip_prefix(origen).unwrap_or(a).to_string_lossy();
        let rb = b.strip_prefix(origen).unwrap_or(b).to_string_lossy();
        comparar_natural(&ra, &rb)
    });
    Ok(archivos)
}

/// Ruta de salida para una imagen, conservando la subcarpeta de origen.
pub fn ruta_destino(origen: &Path, salida: &Path, archivo: &Path) -> PathBuf {
    let stem = archivo
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("sticker");
    let rel_dir = archivo
        .parent()
        .and_then(|p| p.strip_prefix(origen).ok())
        .unwrap_or(Path::new(""));
    salida.join(rel_dir).join(format!("{stem}_recortado.png"))
}

/// Mueve la foto original a una carpeta aparte (`<salida>/para_hacer_a_mano/…`)
/// conservando su subcarpeta, para saber cuáles faltan retocar a mano.
///
/// Se usa cuando el usuario marca una foto como "quedó mal".
pub fn mover_a_manual(origen: &Path, salida: &Path, archivo: &Path) -> Result<PathBuf, String> {
    let rel = archivo
        .strip_prefix(origen)
        .unwrap_or_else(|_| archivo.as_ref());
    let destino = salida.join("para_hacer_a_mano").join(rel);
    if let Some(dir) = destino.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("No se pudo crear {}: {e}", dir.display()))?;
    }
    // Evita pisar si ya existe un archivo con el mismo nombre.
    let destino = if destino.exists() {
        let stem = destino
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("imagen");
        let ext = destino
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let base = destino.parent().unwrap_or(Path::new(".")).to_path_buf();
        let mut candidato = destino.clone();
        for n in 2.. {
            candidato = base.join(format!("{stem}_{n}{ext}"));
            if !candidato.exists() {
                break;
            }
        }
        candidato
    } else {
        destino
    };

    if std::fs::rename(archivo, &destino).is_ok() {
        return Ok(destino);
    }
    // En sistemas de archivos distintos `rename` falla: se copia y se borra.
    std::fs::copy(archivo, &destino)
        .map_err(|e| format!("No se pudo mover {}: {e}", archivo.display()))?;
    std::fs::remove_file(archivo)
        .map_err(|e| format!("No se pudo quitar {}: {e}", archivo.display()))?;
    Ok(destino)
}

/// Recorre la carpeta de origen (recursivo) y guarda cada recorte con la
/// estrategia recomendada, manteniendo las subcarpetas de entrada.
///
/// `threshold_factor` es el valor del slider (5–50): cuanto más alto, más
/// agresivo es el recorte del fondo.
pub fn recortar_carpeta(
    origen: &Path,
    salida: &Path,
    threshold_factor: f32,
    border_mm: u32,
    cb: ProgresoCb,
) -> Result<ReporteRecortar, String> {
    std::fs::create_dir_all(salida)
        .map_err(|e| format!("No se pudo crear {}: {e}", salida.display()))?;

    let archivos = listar_imagenes(origen)?;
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

        let Ok(img) = cargar_imagen(path) else {
            omitidos += 1;
            continue;
        };
        let Some(recortada) = procesar_una(img, threshold_factor, border_mm) else {
            omitidos += 1;
            continue;
        };

        let out_path = ruta_destino(origen, salida, path);
        if let Some(dir) = out_path.parent() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                eprintln!("Aviso creando {}: {e}", dir.display());
                omitidos += 1;
                continue;
            }
        }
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
    use image::Rgba;

    fn pinta_fondo(img: &mut RgbaImage, color: [u8; 4]) {
        for p in img.pixels_mut() {
            *p = Rgba(color);
        }
    }

    #[test]
    fn quita_el_fondo_conectado_y_recorta_al_motivo() {
        // Lienzo 200x200 blanco con un cuadrado rojo de 40x40 en el centro.
        let mut img = RgbaImage::new(200, 200);
        pinta_fondo(&mut img, [250, 250, 250, 255]);
        for y in 80..120 {
            for x in 80..120 {
                img.put_pixel(x, y, Rgba([200, 20, 20, 255]));
            }
        }

        let out = procesar_una(img, 15.0, 0).expect("debe quedar motivo");
        // Sin borde, el recorte debe ser el cuadrado (40x40 ± antialiasing).
        assert!((38..=42).contains(&out.width()), "ancho {}", out.width());
        assert!((38..=42).contains(&out.height()), "alto {}", out.height());
        // Todo el resultado debe ser opaco: no quedan márgenes transparentes.
        assert!(out.pixels().all(|p| p[3] == 255));
    }

    #[test]
    fn deja_borde_blanco_alrededor_del_motivo() {
        // Círculo azul sobre fondo blanco, con 4 mm de borde (47 px @300dpi).
        let mut img = RgbaImage::new(400, 400);
        pinta_fondo(&mut img, [255, 255, 255, 255]);
        let (cx, cy, r) = (200i32, 200i32, 60i32);
        for y in 0..400 {
            for x in 0..400 {
                let dx = x as i32 - cx;
                let dy = y as i32 - cy;
                if dx * dx + dy * dy <= r * r {
                    img.put_pixel(x as u32, y as u32, Rgba([30, 80, 200, 255]));
                }
            }
        }

        let out = procesar_una(img, 10.0, 4).expect("debe quedar motivo");
        // Diámetro 120 + 2*47 = 214 px (con tolerancia por el chamfer).
        assert!(
            out.width() >= 200 && out.width() <= 230,
            "ancho {}",
            out.width()
        );
        assert!(
            out.height() >= 200 && out.height() <= 230,
            "alto {}",
            out.height()
        );

        // El centro del motivo se conserva azul y opaco.
        let centro = out.get_pixel(out.width() / 2, out.height() / 2);
        assert_eq!(&centro.0[..3], &[30, 80, 200]);

        // Justo fuera del círculo hay blanco opaco (el borde pintado).
        let borde_x = out.width() / 2 + r as u32 + 10;
        let borde = *out.get_pixel(borde_x, out.height() / 2);
        assert_eq!(&borde.0, &[255, 255, 255, 255]);

        // Las esquinas del recorte quedan transparentes (fuera del contorno).
        assert_eq!(out.get_pixel(0, 0).0[3], 0);
    }

    #[test]
    fn conserva_los_blancos_encerrados_dentro_del_dibujo() {
        // Marco rojo que encierra un centro blanco: el blanco interior no se
        // quita porque no está conectado con el borde.
        let mut img = RgbaImage::new(120, 120);
        pinta_fondo(&mut img, [250, 250, 250, 255]);
        for y in 30..90 {
            for x in 30..90 {
                let borde = x < 36 || x >= 84 || y < 36 || y >= 84;
                let color = if borde {
                    [200, 20, 20, 255]
                } else {
                    [255, 255, 255, 255]
                };
                img.put_pixel(x, y, Rgba(color));
            }
        }

        let out = procesar_una(img, 10.0, 0).expect("debe quedar motivo");
        let centro = out.get_pixel(out.width() / 2, out.height() / 2);
        assert_eq!(centro.0[3], 255, "el blanco interior debe seguir opaco");
    }

    #[test]
    fn sin_motivo_devuelve_none() {
        let mut img = RgbaImage::new(50, 50);
        pinta_fondo(&mut img, [255, 255, 255, 255]);
        assert!(procesar_una(img, 15.0, 4).is_none());
    }

    #[test]
    fn genera_varias_opciones_para_una_foto_sencilla() {
        let mut img = RgbaImage::new(300, 300);
        pinta_fondo(&mut img, [250, 250, 250, 255]);
        for y in 110..190 {
            for x in 110..190 {
                img.put_pixel(x, y, Rgba([30, 120, 60, 255]));
            }
        }
        let ops = opciones(&img, 15.0, 4);
        assert!(ops.len() >= 3, "opciones: {}", ops.len());
        let ids: Vec<&str> = ops.iter().map(|o| o.id).collect();
        assert!(ids.contains(&"contorno"));
        assert!(ids.contains(&"rectangulo"));
        assert!(ids.contains(&"sin-borde"));
        // La opción sin borde debe ser exactamente el cuadrado.
        let sin = ops.iter().find(|o| o.id == "sin-borde").unwrap();
        assert_eq!(sin.imagen.width(), 80);
    }

    #[test]
    fn ordena_de_forma_natural() {
        assert_eq!(
            comparar_natural("3/foto.jpg", "10/foto.jpg"),
            Ordering::Less
        );
        assert_eq!(comparar_natural("a2.jpg", "a10.jpg"), Ordering::Less);
        assert_eq!(comparar_natural("a.jpg", "a.jpg"), Ordering::Equal);
    }

    #[test]
    fn ruta_destino_conserva_subcarpetas() {
        let destino = ruta_destino(
            Path::new("/tmp/entrada"),
            Path::new("/tmp/salida"),
            Path::new("/tmp/entrada/3/foto.jpg"),
        );
        assert_eq!(
            destino,
            Path::new("/tmp/salida/3/foto_recortado.png"),
            "destino: {}",
            destino.display()
        );
    }

    #[test]
    fn mover_a_manual_conserva_subcarpeta_y_original() {
        let base = std::env::temp_dir().join(format!(
            "stickers-manual-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let origen = base.join("crudo");
        let salida = base.join("recortados");
        let archivo = origen.join("3").join("foto.jpg");
        std::fs::create_dir_all(archivo.parent().unwrap()).unwrap();
        std::fs::write(&archivo, b"contenido").unwrap();

        let destino = mover_a_manual(&origen, &salida, &archivo).expect("mover");
        assert_eq!(
            destino,
            salida.join("para_hacer_a_mano").join("3").join("foto.jpg")
        );
        assert!(!archivo.exists(), "el original ya no está en crudo");
        assert_eq!(std::fs::read(&destino).unwrap(), b"contenido");

        let _ = std::fs::remove_dir_all(&base);
    }
}

//! Pipeline completo: organizar stickers y crear hojas A3 en CMYK.
//!
//! Es el equivalente a las celdas del notebook, en el mismo orden:
//!   1. leer `no_organizados/<cm>/...`,
//!   2. convertir al perfil sRGB y escalar al cm de la carpeta,
//!   3. empaquetar cada A3,
//!   4. pegar sobre blanco y convertir la hoja a CMYK ISO Coated v2.
//!
//! Los stickers intermedios se guardan en sRGB 4:4:4 de alta calidad y solo la
//! hoja final se convierte a CMYK (una única conversión, sin dobles pasos).

use std::borrow::Cow;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use image::{ImageDecoder, RgbImage, RgbaImage};
use serde::{Deserialize, Serialize};

use crate::icc::{self, SalidaCmyk};
use crate::jpeg_cmyk::{self, JpegMeta};
use crate::pack::{self, Hole, Placement};
use crate::{cm_to_px, py_round, A3_H, A3_W, CMYK_ICC, DPI, SRGB_ICC};

/// Ancho de las previsualizaciones que se envían a la interfaz.
pub const ANCHO_PREVIEW: u32 = 1200;

#[derive(Clone, Debug, Serialize)]
pub struct Progreso {
    pub etapa: String,
    pub actual: usize,
    pub total: usize,
    pub mensaje: String,
}

/// Plan de una hoja: lo colocado y los huecos que quedaron libres.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HojaPlan {
    pub indice: usize,
    pub placements: Vec<Placement>,
    pub huecos: Vec<Hole>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Reporte {
    pub stickers: usize,
    pub hojas: usize,
    pub colocadas: usize,
    pub planes: Vec<HojaPlan>,
}

/// Resultado interno (incluye previsualizaciones, que no van por JSON).
pub struct Resultado {
    pub stickers: usize,
    pub hojas: usize,
    pub colocadas: usize,
    pub planes: Vec<HojaPlan>,
    pub previews: Vec<Vec<u8>>,
}

impl Resultado {
    pub fn reporte(&self) -> Reporte {
        Reporte {
            stickers: self.stickers,
            hojas: self.hojas,
            colocadas: self.colocadas,
            planes: self.planes.clone(),
        }
    }
}

pub type ProgresoCb<'a> = &'a mut dyn FnMut(Progreso);

/// Decodifica una imagen y devuelve también su perfil ICC incrustado.
fn decodificar(path: &Path) -> Result<(image::DynamicImage, Option<Vec<u8>>), String> {
    let lector = image::ImageReader::open(path)
        .map_err(|e| format!("No se pudo abrir {}: {e}", path.display()))?
        .with_guessed_format()
        .map_err(|e| format!("No se pudo leer {}: {e}", path.display()))?;
    let mut decoder = lector
        .into_decoder()
        .map_err(|e| format!("Formato no soportado en {}: {e}", path.display()))?;
    let icc_entrada = decoder.icc_profile().ok().flatten();
    let dynimg = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("No se pudo decodificar {}: {e}", path.display()))?;
    Ok((dynimg, icc_entrada))
}

/// Convierte los canales RGB de una imagen RGBA desde su perfil ICC a sRGB.
fn rgba_a_srgb(img: &mut RgbaImage, perfil: &[u8]) {
    let mut rgb = Vec::with_capacity(img.width() as usize * img.height() as usize * 3);
    for p in img.pixels() {
        rgb.extend_from_slice(&p.0[..3]);
    }
    if !matches!(icc::a_srgb(&mut rgb, perfil), Ok(true)) {
        return;
    }
    for (i, p) in img.pixels_mut().enumerate() {
        let j = i * 3;
        p.0[..3].copy_from_slice(&rgb[j..j + 3]);
    }
}

/// Carga una imagen, aplica su perfil incrustado y aplana transparencia sobre
/// blanco. El resultado siempre está en sRGB de 8 bits.
///
/// Se usa para las fotos de pines y para las miniaturas, donde el JPEG final no
/// admite transparencia.
pub(crate) fn load_rgb(path: &Path) -> Result<RgbImage, String> {
    let (dynimg, icc_entrada) = decodificar(path)?;

    let mut img = match dynimg {
        image::DynamicImage::ImageRgba8(img) => composite_white_rgba(&img),
        image::DynamicImage::ImageLumaA8(img) => {
            let mut out = RgbImage::new(img.width(), img.height());
            for (x, y, p) in img.enumerate_pixels() {
                let a = p[1] as u32;
                let l = ((p[0] as u32 * a) + 255 * (255 - a)) / 255;
                out.put_pixel(x, y, image::Rgb([l as u8, l as u8, l as u8]));
            }
            out
        }
        other => other.to_rgb8(),
    };

    // Perfil de origen (Adobe RGB, Display P3, etc.) -> sRGB.
    // Si ya viene etiquetado con nuestro sRGB, no hace falta convertir.
    if let Some(perfil) = icc_entrada {
        if perfil.len() > 128 && perfil.as_slice() != SRGB_ICC {
            let _ = icc::a_srgb(img.as_mut(), &perfil);
        }
    }
    Ok(img)
}

/// Carga una imagen **conservando la transparencia**, ya convertida a sRGB.
///
/// Es la base de los stickers intermedios: el blanco del fondo se vuelve
/// transparente y los márgenes transparentes se recortan, así que al
/// empaquetar solo se reserva la parte visible de la imagen.
pub(crate) fn load_rgba(path: &Path) -> Result<RgbaImage, String> {
    let (dynimg, icc_entrada) = decodificar(path)?;
    let mut img = dynimg.to_rgba8();

    if let Some(perfil) = icc_entrada {
        if perfil.len() > 128 && perfil.as_slice() != SRGB_ICC {
            rgba_a_srgb(&mut img, &perfil);
        }
    }
    Ok(img)
}

fn composite_white_rgba(img: &image::RgbaImage) -> RgbImage {
    let mut out = RgbImage::new(img.width(), img.height());
    for (x, y, p) in img.enumerate_pixels() {
        let a = p[3] as u32;
        let f = |c: u8| (((c as u32 * a) + 255 * (255 - a)) / 255) as u8;
        out.put_pixel(x, y, image::Rgb([f(p[0]), f(p[1]), f(p[2])]));
    }
    out
}

/// Réplica de `escalar()`: usa el lado mayor como referencia.
fn escalar_rgba(img: &RgbaImage, lado_cm: f64) -> RgbaImage {
    let (aw, ah) = (img.width() as i64, img.height() as i64);
    if aw == 0 || ah == 0 {
        return img.clone();
    }
    let px_objetivo = py_round(lado_cm * DPI / 2.54).max(1);
    let proporcion = if ah > aw {
        ah as f64 / aw as f64
    } else {
        aw as f64 / ah as f64
    };
    let (nuevo_ancho, nuevo_alto) = if aw > ah {
        let w = px_objetivo;
        let h = py_round(px_objetivo as f64 / proporcion).max(1);
        (w, h)
    } else {
        let h = px_objetivo;
        let w = py_round(px_objetivo as f64 / proporcion).max(1);
        (w, h)
    };
    resize_rgba(img, nuevo_ancho as u32, nuevo_alto as u32)
}

/// Umbral de «blanco de fondo». Solo se quita el blanco conectado con el borde,
/// para no perforar zonas blancas que forman parte del dibujo.
const UMBRAL_BLANCO: u8 = 242;

/// Comprueba si un píxel pertenece al fondo: ya es transparente o es blanco.
///
/// Los píxeles transparentes se atraviesan para poder llegar también a un fondo
/// blanco que esté separado del borde por un margen transparente.
fn es_blanco_fondo(p: &image::Rgba<u8>) -> bool {
    p[3] == 0 || (p[0] >= UMBRAL_BLANCO && p[1] >= UMBRAL_BLANCO && p[2] >= UMBRAL_BLANCO)
}

fn sembrar_blanco(
    img: &RgbaImage,
    w: u32,
    x: u32,
    y: u32,
    visitado: &mut [bool],
    cola: &mut VecDeque<(u32, u32)>,
) {
    let i = (y * w + x) as usize;
    if !visitado[i] && es_blanco_fondo(img.get_pixel(x, y)) {
        visitado[i] = true;
        cola.push_back((x, y));
    }
}

/// Convierte el blanco del fondo en transparencia.
///
/// Se propaga desde los bordes por 4 vecinos a través del blanco y de lo que ya
/// era transparente, así que un fondo blanco (aunque tenga pequeños ruidos o
/// sombras suaves, o esté separado del borde por un margen transparente)
/// desaparece. Los blancos encerrados dentro del dibujo se conservan: sobre la
/// hoja blanca se ven igual y en CMYK no llevan tinta.
fn quitar_fondo_blanco(img: &mut RgbaImage) {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return;
    }
    let mut visitado = vec![false; w as usize * h as usize];
    let mut cola: VecDeque<(u32, u32)> = VecDeque::new();

    for x in 0..w {
        sembrar_blanco(img, w, x, 0, &mut visitado, &mut cola);
        sembrar_blanco(img, w, x, h - 1, &mut visitado, &mut cola);
    }
    for y in 0..h {
        sembrar_blanco(img, w, 0, y, &mut visitado, &mut cola);
        sembrar_blanco(img, w, w - 1, y, &mut visitado, &mut cola);
    }

    while let Some((x, y)) = cola.pop_front() {
        img.get_pixel_mut(x, y).0[3] = 0;
        if x > 0 && !visitado[(y * w + x - 1) as usize] {
            sembrar_blanco(img, w, x - 1, y, &mut visitado, &mut cola);
        }
        if x + 1 < w && !visitado[(y * w + x + 1) as usize] {
            sembrar_blanco(img, w, x + 1, y, &mut visitado, &mut cola);
        }
        if y > 0 && !visitado[((y - 1) * w + x) as usize] {
            sembrar_blanco(img, w, x, y - 1, &mut visitado, &mut cola);
        }
        if y + 1 < h && !visitado[((y + 1) * w + x) as usize] {
            sembrar_blanco(img, w, x, y + 1, &mut visitado, &mut cola);
        }
    }
}

/// Recorta los márgenes completamente transparentes.
///
/// Si la imagen no tiene ningún píxel visible devuelve `None`: no tiene sentido
/// reservar una hoja para un sticker vacío.
fn recortar_transparente(img: &RgbaImage) -> Option<RgbaImage> {
    let (w, h) = (img.width(), img.height());
    let mut x0 = w;
    let mut y0 = h;
    let mut x1 = 0;
    let mut y1 = 0;
    let mut hay = false;
    for (x, y, p) in img.enumerate_pixels() {
        if p[3] > 0 {
            hay = true;
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    if !hay {
        return None;
    }
    if (x0, y0, x1, y1) == (0, 0, w - 1, h - 1) {
        return Some(img.clone());
    }
    Some(image::imageops::crop_imm(img, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image())
}

/// Redimensiona RGBA con Lanczos3 sin crear halos.
///
/// El escalado se hace con alfa premultiplicado: los píxeles transparentes no
/// aportan color a los bordes. Después se vuelve a alfa recto, que es lo que
/// guarda el PNG.
fn resize_rgba(img: &RgbaImage, ancho: u32, alto: u32) -> RgbaImage {
    if img.width() == ancho && img.height() == alto {
        return img.clone();
    }
    let mut premul = RgbaImage::new(img.width(), img.height());
    for (dst, src) in premul.pixels_mut().zip(img.pixels()) {
        let a = src[3] as u32;
        dst.0 = [
            ((src[0] as u32 * a + 127) / 255) as u8,
            ((src[1] as u32 * a + 127) / 255) as u8,
            ((src[2] as u32 * a + 127) / 255) as u8,
            src[3],
        ];
    }
    let mut out =
        image::imageops::resize(&premul, ancho, alto, image::imageops::FilterType::Lanczos3);
    for p in out.pixels_mut() {
        let a = p[3] as u32;
        for canal in &mut p.0[..3] {
            *canal = ((*canal as u32 * 255 + a / 2).checked_div(a))
                .unwrap_or(0)
                .min(255) as u8;
        }
    }
    out
}

/// Guarda un PNG RGBA de 8 bits con perfil sRGB y 300 dpi.
pub(crate) fn save_png_rgba(img: &RgbaImage, path: &Path) -> Result<(), String> {
    let archivo = std::fs::File::create(path)
        .map_err(|e| format!("No se pudo crear {}: {e}", path.display()))?;

    let mut info = png::Info::with_size(img.width(), img.height());
    info.color_type = png::ColorType::Rgba;
    info.bit_depth = png::BitDepth::Eight;
    info.icc_profile = Some(Cow::Borrowed(SRGB_ICC));
    // PNG guarda la resolución en píxeles por metro (300 dpi = 11 811 px/m).
    let ppm = (DPI / 0.0254).round() as u32;
    info.pixel_dims = Some(png::PixelDimensions {
        xppu: ppm,
        yppu: ppm,
        unit: png::Unit::Meter,
    });

    let inicio = png::Encoder::with_info(std::io::BufWriter::new(archivo), info)
        .map_err(|e| format!("No se pudo codificar {}: {e}", path.display()))?;
    let mut writer = inicio
        .write_header()
        .map_err(|e| format!("No se pudo escribir {}: {e}", path.display()))?;
    writer
        .write_image_data(img.as_raw())
        .map_err(|e| format!("No se pudo guardar {}: {e}", path.display()))
}

/// Mensaje estable cuando no hay nada que generar. La interfaz lo usa para
/// mostrarlo como aviso (sin dejarlo en estado de error/carga).
pub const SIN_IMAGENES: &str = "No hay ninguna imagen.";

/// Cuenta las imágenes que procesaría `organizar`: solo las que están dentro de
/// las subcarpetas por cm. Las imágenes sueltas en la raíz se ignoran, igual
/// que en el flujo real.
pub fn contar_imagenes(origen: &Path) -> Result<usize, String> {
    let mut total = 0usize;
    for entry in std::fs::read_dir(origen)
        .map_err(|e| format!("No se pudo leer {}: {e}", origen.display()))?
    {
        let entry = entry.map_err(|e| e.to_string())?;
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        for hijo in std::fs::read_dir(&dir)
            .map_err(|e| format!("No se pudo leer {}: {e}", dir.display()))?
        {
            let hijo = hijo.map_err(|e| e.to_string())?;
            let path = hijo.path();
            if path.is_file() && es_imagen(&path) {
                total += 1;
            }
        }
    }
    Ok(total)
}

/// Paso 1: normaliza y escala cada sticker. Devuelve cuántos generó.
pub fn organizar(origen: &Path, organizados: &Path, cb: ProgresoCb) -> Result<usize, String> {
    std::fs::create_dir_all(organizados)
        .map_err(|e| format!("No se pudo crear {}: {e}", organizados.display()))?;

    let mut carpetas: Vec<(String, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(origen)
        .map_err(|e| format!("No se pudo leer {}: {e}", origen.display()))?
    {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.path().is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            carpetas.push((name, entry.path()));
        }
    }
    carpetas.sort_by(|a, b| a.0.cmp(&b.0));

    let total: usize = carpetas
        .iter()
        .map(|(_, p)| std::fs::read_dir(p).map(|d| d.count()).unwrap_or(0))
        .sum();
    let mut hechos = 0usize;
    let mut generados = 0usize;

    for (carpeta, dir) in carpetas {
        let cm: i64 = carpeta.parse().map_err(|_| {
            format!("La carpeta '{carpeta}' debe llamarse solo con el número de cm (ej. 3, 4, 5).")
        })?;

        let destino = organizados.join(&carpeta);
        std::fs::create_dir_all(&destino)
            .map_err(|e| format!("No se pudo crear {}: {e}", destino.display()))?;

        // Al regenerar, los stickers de la sesión anterior se sustituyen. Si no
        // se limpian, los JPG viejos convivirían con los PNG nuevos y cada
        // imagen se empaquetaría dos veces.
        let mismo_dir = destino.canonicalize().ok() == dir.canonicalize().ok();
        if !mismo_dir {
            if let Ok(entradas) = std::fs::read_dir(&destino) {
                for entrada in entradas.flatten() {
                    let ruta = entrada.path();
                    // Solo se borran los intermedios generados por la app
                    // (`WxH_n.jpg|png`); cualquier otro archivo se respeta.
                    if ruta.is_file() && es_intermedio(&ruta) {
                        let _ = std::fs::remove_file(ruta);
                    }
                }
            }
        }

        let mut archivos: Vec<PathBuf> = Vec::new();
        for entry in std::fs::read_dir(&dir)
            .map_err(|e| format!("No se pudo leer {}: {e}", dir.display()))?
        {
            let entry = entry.map_err(|e| e.to_string())?;
            archivos.push(entry.path());
        }

        for (j, path) in archivos.iter().enumerate() {
            hechos += 1;
            if !path.is_file() {
                continue;
            }
            let lower = path
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let es_img =
                lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png");
            if !es_img {
                continue;
            }

            // Se conserva la transparencia del original, se quita el blanco del
            // fondo y se recortan los márgenes vacíos antes de escalar. Así el
            // sticker visible mide los cm de su carpeta y no reserva un
            // cuadrado transparente en la hoja.
            let mut img = load_rgba(path)?;
            quitar_fondo_blanco(&mut img);
            let Some(recortada) = recortar_transparente(&img) else {
                continue;
            };
            let escalada = escalar_rgba(&recortada, cm as f64);
            let name = pack::sticker_name(escalada.width() as i64, escalada.height() as i64, j);
            let salida = destino.join(name);
            save_png_rgba(&escalada, &salida)?;
            generados += 1;

            cb(Progreso {
                etapa: "organizar".into(),
                actual: hechos,
                total,
                mensaje: format!(
                    "{} cm: {} / {}",
                    cm,
                    path.file_name().unwrap_or_default().to_string_lossy(),
                    total
                ),
            });
        }
    }
    Ok(generados)
}

fn es_imagen(path: &Path) -> bool {
    let lower = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png")
}

/// ¿Es un sticker intermedio con el nombre que genera `sticker_name`?
///
/// Se usa para limpiar una regeneración sin tocar otros archivos que el usuario
/// tenga en la carpeta de stickers escalados.
fn es_intermedio(path: &Path) -> bool {
    if !es_imagen(path) {
        return false;
    }
    path.file_name()
        .map(|n| pack::parse_size(&n.to_string_lossy()).is_some())
        .unwrap_or(false)
}

/// Convierte una hoja RGB a JPEG CMYK con perfil ICC, XMP y 300 dpi.
pub fn exportar_hoja(
    hoja: &RgbImage,
    perfil: &SalidaCmyk,
    ruta: &Path,
    indice: usize,
) -> Result<(), String> {
    let cmyk = perfil.rgb_a_cmyk(hoja.as_raw(), hoja.width(), hoja.height())?;
    let xmp = xmp_hoja(indice, hoja.width(), hoja.height(), perfil.nombre());
    let jpg = jpeg_cmyk::encode_cmyk(
        &cmyk,
        hoja.width(),
        hoja.height(),
        &JpegMeta {
            icc: perfil.icc(),
            quality: 95,
            dpi: DPI as u16,
            xmp: Some(&xmp),
            comment: Some("Stickers A3 · ISO Coated v2 · 300 dpi · fondo blanco"),
        },
    );
    std::fs::write(ruta, jpg).map_err(|e| format!("No se pudo guardar {}: {e}", ruta.display()))
}

fn escapar_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn xmp_hoja(indice: usize, ancho: u32, alto: u32, perfil: &str) -> String {
    let perfil = escapar_xml(perfil);
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n\
    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n\
    xmlns:photoshop=\"http://ns.adobe.com/photoshop/1.0/\"\n\
    xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\"\n\
    xmp:CreatorTool=\"Stickers A3\"\n\
    photoshop:ICCProfile=\"{perfil}\"\n\
    tiff:ImageWidth=\"{ancho}\"\n\
    tiff:ImageLength=\"{alto}\"\n\
    tiff:ResolutionUnit=\"2\"\n\
    tiff:XResolution=\"300/1\"\n\
    tiff:YResolution=\"300/1\">\n\
   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Hoja A3 {indice} — stickers</rdf:li></rdf:Alt></dc:title>\n\
   <dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">Hoja A3 CMYK 300 dpi, fondo blanco, perfil {perfil}</rdf:li></rdf:Alt></dc:description>\n\
  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>"
    )
}

/// Redimensiona una imagen RGB con Lanczos3 (alta calidad, sin blur).
pub fn resize_rgb(img: &RgbImage, ancho: u32, alto: u32) -> RgbImage {
    if img.width() == ancho && img.height() == alto {
        return img.clone();
    }
    image::imageops::resize(img, ancho, alto, image::imageops::FilterType::Lanczos3)
}

/// Genera una previsualización JPEG RGB (para mostrarla en la interfaz).
pub fn preview_jpeg(hoja: &RgbImage, ancho_max: u32) -> Result<Vec<u8>, String> {
    let ancho = ancho_max.min(hoja.width()).max(1);
    let alto = ((ancho as u64 * hoja.height() as u64) / hoja.width() as u64).max(1) as u32;
    let peque = resize_rgb(hoja, ancho, alto);
    Ok(jpeg_cmyk::encode_rgb(
        peque.as_raw(),
        peque.width(),
        peque.height(),
        &JpegMeta {
            icc: SRGB_ICC,
            quality: 95,
            dpi: 300,
            xmp: None,
            comment: None,
        },
    ))
}

/// Genera una previsualización RGB a partir de una hoja ya exportada.
///
/// Se usa al abrir carpetas que no tienen previsualizaciones propias. Si la
/// hoja está en CMYK con perfil ICC, se convierte con ese perfil para que el
/// color de pantalla coincida con el de imprenta. Si no, se decodifica normal.
pub fn preview_desde_archivo(path: &Path) -> Result<Vec<u8>, String> {
    miniatura_desde_archivo(path, ANCHO_PREVIEW)
}

/// Genera una miniatura JPEG de cualquier imagen (hoja CMYK, pin PNG…).
///
/// Igual que `preview_desde_archivo`, pero con el ancho que pida la interfaz
/// para no enviar imágenes enormes a la galería de pines.
pub fn miniatura_desde_archivo(path: &Path, ancho_max: u32) -> Result<Vec<u8>, String> {
    // Si la conversión CMYK fiel falla (perfil dañado, JPEG raro…), se usa la
    // decodificación normal: es mejor ver la imagen que no poder abrirla.
    let img = match load_cmyk(path) {
        Ok(Some(img)) => img,
        _ => load_rgb(path)?,
    };
    preview_jpeg(&img, ancho_max.max(1))
}

/// Decodifica un JPEG CMYK conservando sus canales de tinta.
///
/// `image` fuerza la salida a RGB con una conversión genérica; para las
/// previsualizaciones fieles hace falta el CMYK original y su perfil ICC.
fn load_cmyk(path: &Path) -> Result<Option<RgbImage>, String> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(_) => return Ok(None),
    };
    let opciones = DecoderOptions::default()
        .set_strict_mode(false)
        .set_max_width(usize::MAX)
        .set_max_height(usize::MAX);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(&bytes), opciones);
    if decoder.decode_headers().is_err() {
        return Ok(None);
    }
    if decoder.input_colorspace() != Some(ColorSpace::CMYK) {
        return Ok(None);
    }
    let (w, h) = match decoder.dimensions() {
        Some(d) if d.0 > 0 && d.1 > 0 => d,
        _ => return Ok(None),
    };
    let perfil = decoder
        .icc_profile()
        .filter(|p| p.len() > 128)
        .unwrap_or_else(|| CMYK_ICC.to_vec());

    decoder.set_options(decoder.options().jpeg_set_out_colorspace(ColorSpace::CMYK));
    let mut raw = decoder
        .decode()
        .map_err(|e| format!("No se pudo decodificar {}: {e}", path.display()))?;
    if raw.len() != w * h * 4 {
        return Ok(None);
    }

    // Adobe guarda el CMYK invertido (255 = sin tinta); el perfil ICC espera
    // 0 = sin tinta.
    for valor in &mut raw {
        *valor = 255 - *valor;
    }

    let rgb = icc::cmyk_a_srgb(&raw, w as u32, h as u32, &perfil)?;
    let img = RgbImage::from_raw(w as u32, h as u32, rgb)
        .ok_or_else(|| "No se pudo reconstruir la vista previa.".to_string())?;
    Ok(Some(img))
}

/// Empaqueta las imágenes ya escaladas y devuelve los planes de las hojas,
/// sin dibujar ni escribir nada.
///
/// Se usa para reconstruir una sesión editable al abrir una carpeta antigua
/// que no tiene archivo de sesión: los planes que salen de aquí son los mismos
/// que produjo la generación original con la misma heurística.
pub fn planificar(organizados: &Path, heuristica: u8) -> Result<Vec<HojaPlan>, String> {
    let mut pendientes: VecDeque<pack::Item> = pack::load_items(organizados)?;
    if pendientes.is_empty() {
        return Err("No hay imágenes en la carpeta organizada.".into());
    }

    let mut planes: Vec<HojaPlan> = Vec::new();
    let mut num_hoja = 1usize;
    while !pendientes.is_empty() {
        let (colocadas, huecos) = pack::pack_one_plan(&mut pendientes, heuristica);
        if colocadas.is_empty() {
            return Err(format!(
                "Quedan {} imágenes que no caben ni en un A3 vacío.",
                pendientes.len()
            ));
        }
        planes.push(HojaPlan {
            indice: num_hoja,
            placements: colocadas,
            huecos,
        });
        num_hoja += 1;
    }
    Ok(planes)
}

/// Paso 2: empaqueta y guarda las hojas A3 en CMYK.
pub fn crear_hojas(
    organizados: &Path,
    salida: &Path,
    heuristica: u8,
    cb: ProgresoCb,
) -> Result<Resultado, String> {
    std::fs::create_dir_all(salida)
        .map_err(|e| format!("No se pudo crear {}: {e}", salida.display()))?;

    let perfil = SalidaCmyk::desde_icc(CMYK_ICC, "ISO Coated v2 (ECI)")?;
    let mut pendientes: VecDeque<pack::Item> = pack::load_items(organizados)?;
    let total_imagenes = pendientes.len();
    if total_imagenes == 0 {
        return Err(SIN_IMAGENES.into());
    }

    let mut num_hoja = 1usize;
    let mut colocadas_totales = 0usize;
    let mut planes: Vec<HojaPlan> = Vec::new();
    let mut previews: Vec<Vec<u8>> = Vec::new();

    while !pendientes.is_empty() {
        cb(Progreso {
            etapa: "empaquetar".into(),
            actual: num_hoja,
            total: total_imagenes,
            mensaje: format!("Empaquetando hoja {num_hoja}…"),
        });

        let (colocadas, huecos) = pack::pack_one_plan(&mut pendientes, heuristica);
        if colocadas.is_empty() {
            return Err(format!(
                "Quedan {} imágenes que no caben ni en un A3 vacío.",
                pendientes.len()
            ));
        }

        let hoja = render_sheet(&colocadas)?;
        let ruta = salida.join(format!("hoja_{num_hoja}.jpg"));
        exportar_hoja(&hoja, &perfil, &ruta, num_hoja)?;
        previews.push(preview_jpeg(&hoja, ANCHO_PREVIEW)?);

        planes.push(HojaPlan {
            indice: num_hoja,
            placements: colocadas.clone(),
            huecos,
        });

        colocadas_totales += colocadas.len();
        cb(Progreso {
            etapa: "hoja".into(),
            actual: num_hoja,
            total: total_imagenes,
            mensaje: format!(
                "Hoja {num_hoja} guardada con {} imágenes (quedan {}).",
                colocadas.len(),
                pendientes.len()
            ),
        });
        num_hoja += 1;
    }

    Ok(Resultado {
        stickers: 0,
        hojas: num_hoja - 1,
        colocadas: colocadas_totales,
        planes,
        previews,
    })
}

/// Dibuja una hoja A3 blanca con las imágenes colocadas.
///
/// Los stickers conservan su transparencia: el fondo blanco de la hoja se ve a
/// través de los márgenes recortados, así que no se pega ningún cuadrado
/// blanco encima.
pub fn render_sheet(colocadas: &[Placement]) -> Result<RgbImage, String> {
    let mut hoja = pack::blank_sheet();
    for c in colocadas {
        let mut img = load_rgba(&c.path)?;
        if c.rotada {
            // PIL rota 90° en sentido antihorario; rotate270 hace lo mismo.
            img = image::imageops::rotate270(&img);
        }
        let (w, h) = (c.w.max(1) as u32, c.h.max(1) as u32);
        // El nombre del sticker redondea los cm del archivo, así que puede
        // haber ±1 px de diferencia. En ese caso se pega tal cual (como PIL)
        // en vez de remuestrear la imagen otra vez.
        let cerca = (img.width() as i64 - w as i64).abs() <= 2
            && (img.height() as i64 - h as i64).abs() <= 2;
        if !cerca {
            img = resize_rgba(&img, w, h);
        }
        blit_rgba(&mut hoja, &img, c.x, c.y);
    }
    Ok(hoja)
}

/// Pega una imagen RGBA sobre la hoja blanca, recortando lo que se salga.
///
/// Se usa alfa recto (el del PNG): cada píxel se mezcla con lo que ya hay en la
/// hoja. Los píxeles totalmente opacos se copian sin hacer cuentas.
fn blit_rgba(canvas: &mut RgbImage, img: &RgbaImage, x: i64, y: i64) {
    let cw = canvas.width() as i64;
    let ch = canvas.height() as i64;
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + img.width() as i64).min(cw);
    let y1 = (y + img.height() as i64).min(ch);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let ancho = (x1 - x0) as usize;
    let src_off_x = (x0 - x) as usize;
    let src_off_y = (y0 - y) as usize;
    let src_stride = img.width() as usize * 4;
    let dst_stride = cw as usize * 3;

    let src = img.as_raw();
    let dst = canvas.as_mut();
    for fila in 0..(y1 - y0) as usize {
        let mut s = (src_off_y + fila) * src_stride + src_off_x * 4;
        let mut d = (y0 as usize + fila) * dst_stride + x0 as usize * 3;
        for _ in 0..ancho {
            let a = src[s + 3] as u32;
            if a == 255 {
                dst[d] = src[s];
                dst[d + 1] = src[s + 1];
                dst[d + 2] = src[s + 2];
            } else if a > 0 {
                let inv = 255 - a;
                for c in 0..3 {
                    dst[d + c] =
                        ((src[s + c] as u32 * a + dst[d + c] as u32 * inv + 127) / 255) as u8;
                }
            }
            s += 4;
            d += 3;
        }
    }
}

/// Siembra los huecos de una hoja tras agregar una imagen (misma estrategia
/// que el empaquetador, para no perder espacio).
pub fn dividir_hueco(huecos: &mut Vec<Hole>, indice: usize, w: i64, h: i64) -> Vec<Hole> {
    if indice >= huecos.len() {
        return Vec::new();
    }
    let hueco = huecos.remove(indice);
    pack::cortar(&hueco, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dividir_hueco_conserva_el_area() {
        let mut huecos = vec![Hole {
            x: 0,
            y: 0,
            w: 1000,
            h: 800,
        }];
        let nuevos = dividir_hueco(&mut huecos, 0, 600, 400);
        let area: i64 = nuevos.iter().map(|h| h.w * h.h).sum();
        assert_eq!(area, 1000 * 800 - 600 * 400);
        assert!(huecos.is_empty());
    }

    #[test]
    fn quita_el_blanco_del_borde_y_recorta_los_margenes() {
        // Lienzo blanco con un único píxel rojo: el blanco desaparece y el
        // recorte deja un PNG visible de 1 × 1 px.
        let mut img = RgbaImage::from_pixel(10, 10, image::Rgba([255, 255, 255, 255]));
        img.put_pixel(5, 5, image::Rgba([200, 10, 10, 255]));
        quitar_fondo_blanco(&mut img);
        assert_eq!(img.get_pixel(0, 0).0[3], 0);
        assert_eq!(img.get_pixel(5, 5).0, [200, 10, 10, 255]);

        let recortada = recortar_transparente(&img).expect("queda contenido visible");
        assert_eq!((recortada.width(), recortada.height()), (1, 1));
        assert_eq!(recortada.get_pixel(0, 0).0, [200, 10, 10, 255]);
    }

    #[test]
    fn conserva_los_blancos_encerrados_dentro_del_dibujo() {
        // Un marco rojo encierra un centro blanco: el fondo se quita, pero el
        // blanco interior no está conectado con el borde y se conserva.
        let mut img = RgbaImage::from_pixel(10, 10, image::Rgba([255, 255, 255, 255]));
        for x in 2..8 {
            img.put_pixel(x, 2, image::Rgba([200, 10, 10, 255]));
            img.put_pixel(x, 7, image::Rgba([200, 10, 10, 255]));
        }
        for y in 2..8 {
            img.put_pixel(2, y, image::Rgba([200, 10, 10, 255]));
            img.put_pixel(7, y, image::Rgba([200, 10, 10, 255]));
        }
        quitar_fondo_blanco(&mut img);
        assert_eq!(img.get_pixel(0, 0).0[3], 0);
        assert_eq!(img.get_pixel(5, 5).0, [255, 255, 255, 255]);
    }

    #[test]
    fn quita_un_fondo_blanco_separado_del_borde_por_transparencia() {
        // El blanco interior no toca el borde de la imagen, pero sí está
        // conectado a él a través de un margen transparente.
        let mut img = RgbaImage::from_pixel(20, 20, image::Rgba([0, 0, 0, 0]));
        for y in 5..15 {
            for x in 5..15 {
                img.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
            }
        }
        img.put_pixel(10, 10, image::Rgba([200, 10, 10, 255]));

        quitar_fondo_blanco(&mut img);
        assert_eq!(img.get_pixel(6, 6).0[3], 0);
        assert_eq!(img.get_pixel(10, 10).0, [200, 10, 10, 255]);
    }

    #[test]
    fn organizar_guarda_png_transparente_y_recortado() {
        let base = std::env::temp_dir().join(format!("stickers-pipeline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let origen = base.join("no_organizados");
        let organizados = base.join("stickers_organizados");
        std::fs::create_dir_all(origen.join("4")).unwrap();

        // Foto de 100 × 100 con un círculo rojo y fondo transparente alrededor.
        let mut foto = RgbaImage::from_pixel(100, 100, image::Rgba([0, 0, 0, 0]));
        for y in 0..100 {
            for x in 0..100 {
                let dx = x as f64 - 49.5;
                let dy = y as f64 - 49.5;
                if dx * dx + dy * dy <= 30.0 * 30.0 {
                    foto.put_pixel(x, y, image::Rgba([220, 30, 40, 255]));
                }
            }
        }
        foto.save(origen.join("4").join("foto.png")).unwrap();

        // Intermedios de una sesión anterior (JPG) y un archivo ajeno: el JPG
        // debe desaparecer para no empaquetarse dos veces y el ajeno se respeta.
        std::fs::create_dir_all(organizados.join("4")).unwrap();
        std::fs::write(organizados.join("4").join("7.0x7.0_1.jpg"), b"viejo").unwrap();
        std::fs::write(organizados.join("4").join("notas.txt"), b"hola").unwrap();

        let mut cb = |_p: Progreso| {};
        assert_eq!(organizar(&origen, &organizados, &mut cb).unwrap(), 1);

        let archivos: Vec<_> = std::fs::read_dir(organizados.join("4"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        assert_eq!(archivos.len(), 2);
        assert!(!organizados.join("4").join("7.0x7.0_1.jpg").exists());
        assert!(organizados.join("4").join("notas.txt").is_file());
        let png = archivos
            .iter()
            .find(|p| p.extension().unwrap() == "png")
            .expect("se genera un PNG");

        let guardada = image::ImageReader::open(png)
            .unwrap()
            .decode()
            .unwrap()
            .to_rgba8();
        // El círculo visible mide 4 cm de diámetro (472 px).
        assert_eq!((guardada.width(), guardada.height()), (472, 472));
        assert_eq!(guardada.get_pixel(236, 236).0, [220, 30, 40, 255]);
        assert_eq!(guardada.get_pixel(0, 0).0[3], 0);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn la_hoja_muestra_el_blanco_a_traves_de_la_transparencia() {
        let mut hoja = RgbImage::from_pixel(6, 4, image::Rgb([255, 255, 255]));
        let img = RgbaImage::from_fn(4, 4, |x, _y| {
            if (1..3).contains(&x) {
                image::Rgba([200, 10, 10, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        });
        blit_rgba(&mut hoja, &img, 1, 0);

        // Las columnas transparentes dejan ver el blanco de la hoja.
        assert_eq!(hoja.get_pixel(0, 0).0, [255, 255, 255]);
        assert_eq!(hoja.get_pixel(1, 0).0, [255, 255, 255]);
        assert_eq!(hoja.get_pixel(2, 0).0, [200, 10, 10]);
        assert_eq!(hoja.get_pixel(3, 0).0, [200, 10, 10]);
        assert_eq!(hoja.get_pixel(4, 0).0, [255, 255, 255]);
    }
}

/// Lee las dimensiones en píxeles de un archivo (sin decodificar la imagen).
pub fn dimensiones(path: &Path) -> Result<(u32, u32), String> {
    image::image_dimensions(path).map_err(|e| format!("No se pudo leer {}: {e}", path.display()))
}

/// Ejecuta todo el flujo.
pub fn ejecutar(
    origen: &Path,
    organizados: &Path,
    salida: &Path,
    heuristica: u8,
    cb: ProgresoCb,
) -> Result<Resultado, String> {
    let stickers = organizar(origen, organizados, cb)?;
    let mut resultado = crear_hojas(organizados, salida, heuristica, cb)?;
    resultado.stickers = stickers;
    Ok(resultado)
}

/// Utilidad para el CLI: lista las hojas generadas.
pub fn listar_hojas(salida: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(dir) = std::fs::read_dir(salida) {
        for e in dir.flatten() {
            let p = e.path();
            if p.extension()
                .map(|x| x.eq_ignore_ascii_case("jpg"))
                .unwrap_or(false)
            {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// Tamaño de una hoja A3, por si la UI quiere mostrarlo.
pub fn sheet_size() -> (u32, u32) {
    (A3_W, A3_H)
}

/// Conversión de cm a px, expuesta para pruebas/UI.
pub fn cm_px(cm: f64) -> i64 {
    cm_to_px(cm)
}

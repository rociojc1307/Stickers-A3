//! Pines circulares para la máquina de doblar.
//!
//! La carpeta de origen debe tener subcarpetas con el diámetro visible del pin
//! en cm: `3.2`, `4.4`, `5.8`… Cada foto se recorta en círculo a ese tamaño y
//! se le añade un margen de 6 mm por lado (12 mm en total) para que la máquina
//! pueda doblar el papel alrededor del aro sin comerse la imagen.
//!
//! Por cada pin se guardan dos archivos a 300 dpi:
//! - PNG con perfil sRGB, disco de papel **blanco** y esquinas transparentes,
//!   para pantalla y composición.
//! - JPEG **CMYK** con perfil ISO Coated v2, fondo negro y borde blanco, para
//!   imprimir.
//!
//! Solo se procesan las fotos que se reducen: si haría falta ampliarlas, el
//! original se mueve a `pendientes/<tamaño>` para no perder nitidez.

use std::path::{Path, PathBuf};

use image::{Rgb, RgbImage, Rgba, RgbaImage};

use crate::icc::SalidaCmyk;
use crate::jpeg_cmyk::{self, JpegMeta};
use crate::pipeline::{load_rgb, resize_rgb, save_png_rgba, Progreso};
use crate::{cm_to_px, CMYK_ICC, DPI};

/// Borde transparente por cada lado para el doblez de la máquina.
///
/// Los pines estándar de 32, 44 y 58 mm usan papeles de 44, 56 y 70 mm: la
/// diferencia son 12 mm, es decir, 6 mm por lado. Ese margen forma el disco de
/// papel blanco alrededor de la foto (también en el PNG); solo las esquinas de
/// fuera del círculo quedan transparentes.
pub const BORDE_CM: f64 = 0.6;
/// Tamaños de pin que se crean si la carpeta de origen aún no tiene subcarpetas.
pub const TAMANOS_DEFECTO: [&str; 3] = ["3.2", "4.4", "5.8"];

pub type ProgresoCb<'a> = &'a mut dyn FnMut(Progreso);

/// Resultado de un tamaño de pin concreto.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ReporteTamano {
    /// Nombre de la subcarpeta, tal como está en el disco (`3.2`, `5,8`…).
    pub carpeta: String,
    /// Diámetro visible de la foto, sin el borde.
    pub diametro_cm: f64,
    /// Diámetro total del PNG, con los 6 mm de borde por lado.
    pub total_cm: f64,
    pub procesados: usize,
    pub pendientes: usize,
    pub omitidos: usize,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ReportePines {
    pub procesados: usize,
    pub pendientes: usize,
    pub omitidos: usize,
    /// Imágenes sueltas en la raíz de `pines`, que no se procesan.
    pub sueltos: usize,
    /// `true` si la carpeta de entrada no existía y se acaba de crear.
    pub carpeta_creada: bool,
    /// Carpetas usadas, para mostrarlas en la interfaz.
    pub entrada: String,
    pub salida: String,
    pub carpeta_pendientes: String,
    pub tamanos: Vec<ReporteTamano>,
}

enum Estado {
    Listo,
    Pendiente,
    Omitido,
}

fn es_imagen(path: &Path) -> bool {
    let lower = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png")
}

/// Acepta `3.2`, `4,4`, etc. Rechaza nombres que no sean un tamaño razonable.
///
/// Se usa tanto para leer las subcarpetas de entrada como para que la
/// interfaz sepa qué tamaños hay ya creados.
pub fn parse_tamano(nombre: &str) -> Option<f64> {
    let limpio = nombre.trim().replace(',', ".");
    let cm = limpio.parse::<f64>().ok()?;
    if cm.is_finite() && (1.0..=20.0).contains(&cm) {
        Some(cm)
    } else {
        None
    }
}

/// Tamaño total del papel, con los 6 mm de borde por cada lado.
pub fn total_cm(diametro_cm: f64) -> f64 {
    ((diametro_cm + 2.0 * BORDE_CM) * 100.0).round() / 100.0
}

/// Tamaño total del papel según se quiera borde de doblez o no.
pub fn total_cm_con(diametro_cm: f64, con_borde: bool) -> f64 {
    if con_borde {
        total_cm(diametro_cm)
    } else {
        (diametro_cm * 100.0).round() / 100.0
    }
}

/// Devuelve un nombre que no choque con un archivo existente.
fn ruta_libre(ruta: PathBuf) -> PathBuf {
    if !ruta.exists() {
        return ruta;
    }
    let padre = ruta.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = ruta
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "pin".into());
    let ext = ruta
        .extension()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "png".into());
    for n in 2..10_000 {
        let candidato = padre.join(format!("{stem}_{n}.{ext}"));
        if !candidato.exists() {
            return candidato;
        }
    }
    padre.join(format!("{stem}_{}.{ext}", std::process::id()))
}

fn nombre_salida(ruta: &Path, orden: usize) -> String {
    let stem = ruta
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "foto".into());
    // Los nombres raros no rompen el archivo, pero se limpian para que sean
    // fáciles de leer y ordenar.
    let limpio: String = stem
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("pin_{orden:03}_{limpio}")
}

/// Elige un nombre libre para el par PNG + JPEG de un pin.
///
/// Se comprueba que no exista ninguno de los dos para que el PNG transparente
/// y su versión CMYK tengan siempre el mismo nombre base.
fn destinos_nuevos(salida: &Path, base: &str) -> (PathBuf, PathBuf) {
    for n in 1..10_000 {
        let nombre = if n == 1 {
            base.to_string()
        } else {
            format!("{base}_{n}")
        };
        let png = salida.join(format!("{nombre}.png"));
        let jpg = salida.join(format!("{nombre}.jpg"));
        if !png.exists() && !jpg.exists() {
            return (png, jpg);
        }
    }
    let id = std::process::id();
    (
        salida.join(format!("{base}_{id}.png")),
        salida.join(format!("{base}_{id}.jpg")),
    )
}

fn recorte_cuadrado(img: &RgbImage) -> RgbImage {
    let lado = img.width().min(img.height());
    if img.width() == lado && img.height() == lado {
        return img.clone();
    }
    let x = (img.width() - lado) / 2;
    let y = (img.height() - lado) / 2;
    image::imageops::crop_imm(img, x, y, lado, lado).to_image()
}

/// Compone el pin circular con **fondo transparente**.
///
/// `total` es el lado del lienzo en píxeles; la diferencia con el diámetro de
/// la foto es el margen para el doblez de la máquina. El disco de papel es
/// blanco y opaco (así el borde de 6 mm se ve también en el PNG transparente),
/// y solo las esquinas de fuera del círculo quedan transparentes. El borde se
/// calcula con 4 × 4 submuestras por píxel para que quede suave, sin escalones.
fn componer_pin(foto: &RgbImage, total: u32) -> RgbaImage {
    let diametro = foto.width().min(foto.height());
    let total = total.max(diametro);
    let borde = (total.saturating_sub(diametro)) / 2;
    let mut lienzo = RgbaImage::from_pixel(total, total, Rgba([255, 255, 255, 0]));

    let radio_papel = total as f64 / 2.0;
    let radio_foto = diametro as f64 / 2.0;
    let centro = total as f64 / 2.0;
    const MUESTRAS: u32 = 4;
    const TOTAL_MUESTRAS: u32 = MUESTRAS * MUESTRAS;

    for y in 0..total {
        for x in 0..total {
            let mut dentro_papel = 0u32;
            let mut dentro_foto = 0u32;
            for sy in 0..MUESTRAS {
                for sx in 0..MUESTRAS {
                    let px = x as f64 + (sx as f64 + 0.5) / MUESTRAS as f64;
                    let py = y as f64 + (sy as f64 + 0.5) / MUESTRAS as f64;
                    let dx = px - centro;
                    let dy = py - centro;
                    let d2 = dx * dx + dy * dy;
                    if d2 <= radio_papel * radio_papel {
                        dentro_papel += 1;
                    }
                    if d2 <= radio_foto * radio_foto {
                        dentro_foto += 1;
                    }
                }
            }
            if dentro_papel == 0 {
                continue;
            }

            // El papel es blanco; la foto se mezcla encima con su cobertura.
            let mut color = [255u8, 255u8, 255u8];
            if dentro_foto > 0 {
                let fx = x.saturating_sub(borde).min(diametro.saturating_sub(1));
                let fy = y.saturating_sub(borde).min(diametro.saturating_sub(1));
                let p = foto.get_pixel(fx, fy);
                let alfa = dentro_foto as f32 / TOTAL_MUESTRAS as f32;
                for (c, valor) in color.iter_mut().enumerate() {
                    *valor = (p[c] as f32 * alfa + 255.0 * (1.0 - alfa))
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }

            // Solo el borde exterior del disco de papel queda semitransparente.
            let alpha = ((dentro_papel * 255 + TOTAL_MUESTRAS / 2) / TOTAL_MUESTRAS) as u8;
            lienzo.put_pixel(x, y, Rgba([color[0], color[1], color[2], alpha]));
        }
    }
    lienzo
}

/// Compone la versión para imprimir en CMYK.
///
/// Es el disco de papel completo: la foto, el margen blanco de 6 mm para el
/// doblez y **fondo negro** en las esquinas. El negro permite distinguir el
/// borde blanco del papel al cortar y colocar el pin.
fn componer_pin_impresion(foto: &RgbImage, total: u32) -> RgbImage {
    let diametro = foto.width().min(foto.height());
    let total = total.max(diametro);
    let borde = (total.saturating_sub(diametro)) / 2;
    let mut lienzo = RgbImage::from_pixel(total, total, Rgb([0, 0, 0]));

    let radio_papel = total as f64 / 2.0;
    let radio_foto = diametro as f64 / 2.0;
    let centro = total as f64 / 2.0;
    const MUESTRAS: u32 = 4;
    const TOTAL_MUESTRAS: u32 = MUESTRAS * MUESTRAS;

    for y in 0..total {
        for x in 0..total {
            let mut dentro_papel = 0u32;
            let mut dentro_foto = 0u32;
            for sy in 0..MUESTRAS {
                for sx in 0..MUESTRAS {
                    let px = x as f64 + (sx as f64 + 0.5) / MUESTRAS as f64;
                    let py = y as f64 + (sy as f64 + 0.5) / MUESTRAS as f64;
                    let dx = px - centro;
                    let dy = py - centro;
                    let d2 = dx * dx + dy * dy;
                    if d2 <= radio_papel * radio_papel {
                        dentro_papel += 1;
                    }
                    if d2 <= radio_foto * radio_foto {
                        dentro_foto += 1;
                    }
                }
            }
            if dentro_papel == 0 {
                continue;
            }

            // Base blanca del papel; la foto se mezcla encima con su alfa.
            let mut color = [255u8, 255u8, 255u8];
            if dentro_foto > 0 {
                let fx = x.saturating_sub(borde).min(diametro.saturating_sub(1));
                let fy = y.saturating_sub(borde).min(diametro.saturating_sub(1));
                let p = foto.get_pixel(fx, fy);
                let alfa = dentro_foto as f32 / TOTAL_MUESTRAS as f32;
                for (c, valor) in color.iter_mut().enumerate() {
                    *valor = (p[c] as f32 * alfa + 255.0 * (1.0 - alfa))
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }

            // El borde del disco de papel se funde con el fondo negro.
            let alfa_papel = dentro_papel as f32 / TOTAL_MUESTRAS as f32;
            if alfa_papel < 1.0 {
                for valor in &mut color {
                    *valor = (*valor as f32 * alfa_papel).round().clamp(0.0, 255.0) as u8;
                }
            }
            lienzo.put_pixel(x, y, Rgb(color));
        }
    }
    lienzo
}

fn xmp_pin(ancho: u32, alto: u32, perfil: &str) -> String {
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n\
    xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\"\n\
    xmp:CreatorTool=\"Stickers A3\"\n\
    tiff:ImageWidth=\"{ancho}\"\n\
    tiff:ImageLength=\"{alto}\"\n\
    tiff:ResolutionUnit=\"2\"\n\
    tiff:XResolution=\"300\"\n\
    tiff:YResolution=\"300\">\n\
   <xmp:Description>Pin circular · {perfil}</xmp:Description>\n\
  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>"
    )
}

/// Guarda la versión CMYK del pin en JPEG 4:4:4 con ICC, XMP y 300 dpi.
fn save_jpeg_cmyk(img: &RgbImage, path: &Path, perfil: &SalidaCmyk) -> Result<(), String> {
    let cmyk = perfil.rgb_a_cmyk(img.as_raw(), img.width(), img.height())?;
    let xmp = xmp_pin(img.width(), img.height(), perfil.nombre());
    let jpg = jpeg_cmyk::encode_cmyk(
        &cmyk,
        img.width(),
        img.height(),
        &JpegMeta {
            icc: perfil.icc(),
            quality: 95,
            dpi: DPI as u16,
            xmp: Some(&xmp),
            comment: Some("Pines circulares · ISO Coated v2 · 300 dpi · fondo negro"),
        },
    );
    std::fs::write(path, jpg).map_err(|e| format!("No se pudo guardar {}: {e}", path.display()))
}

fn mover_a_pendientes(ruta: &Path, pendientes: &Path) -> Result<(), String> {
    let nombre = ruta
        .file_name()
        .ok_or_else(|| format!("Ruta sin nombre: {}", ruta.display()))?;
    let destino = ruta_libre(pendientes.join(nombre));
    if std::fs::rename(ruta, &destino).is_ok() {
        return Ok(());
    }
    // En sistemas de archivos distintos `rename` falla: se copia y se borra.
    std::fs::copy(ruta, &destino)
        .map_err(|e| format!("No se pudo mover {}: {e}", ruta.display()))?;
    std::fs::remove_file(ruta).map_err(|e| format!("No se pudo quitar {}: {e}", ruta.display()))?;
    Ok(())
}

fn procesar_una(
    ruta: &Path,
    diametro_cm: f64,
    salida: &Path,
    pendientes: &Path,
    orden: usize,
    con_borde: bool,
    perfil: &SalidaCmyk,
) -> Result<Estado, String> {
    let (ancho, alto) = image::image_dimensions(ruta)
        .map_err(|e| format!("No se pudo leer {}: {e}", ruta.display()))?;
    if ancho == 0 || alto == 0 {
        return Ok(Estado::Omitido);
    }

    let objetivo = cm_to_px(diametro_cm).max(1) as u32;
    let lado = ancho.min(alto);

    // Solo se reduce. Si la foto tendría que ampliarse, se aparta sin
    // decodificarla entera (puede ser un archivo enorme).
    if lado < objetivo {
        mover_a_pendientes(ruta, pendientes)?;
        return Ok(Estado::Pendiente);
    }

    let img = load_rgb(ruta)?;
    let cuadrada = recorte_cuadrado(&img);
    let escalada = resize_rgb(&cuadrada, objetivo, objetivo);
    let total = if con_borde {
        cm_to_px(diametro_cm + 2.0 * BORDE_CM).max(objetivo as i64) as u32
    } else {
        objetivo
    };
    let (destino_png, destino_jpg) = destinos_nuevos(salida, &nombre_salida(ruta, orden));

    // PNG con fondo transparente para pantalla y composición.
    let pin = componer_pin(&escalada, total);
    save_png_rgba(&pin, &destino_png)?;

    // JPEG CMYK con fondo negro para imprimir, con el mismo nombre base.
    let impresion = componer_pin_impresion(&escalada, total);
    save_jpeg_cmyk(&impresion, &destino_jpg, perfil)?;
    Ok(Estado::Listo)
}

/// Procesa las fotos de cada subcarpeta de tamaño y guarda los pines en
/// `salida/<tamaño>` como PNG transparente y JPEG CMYK.
///
/// Crea las carpetas si no existen. Si la raíz no tiene ninguna subcarpeta de
/// tamaño, crea `3.2`, `4.4` y `5.8` vacías para dejar clara la estructura.
/// Las fotos que habría que ampliar se mueven a `pendientes/<tamaño>`; los
/// archivos ilegibles se cuentan como omitidos y no detienen el resto. Las
/// imágenes sueltas en la raíz se avisan pero no se tocan.
pub fn crear_pines(
    entrada: &Path,
    salida: &Path,
    pendientes: &Path,
    con_borde: bool,
    cb: ProgresoCb,
) -> Result<ReportePines, String> {
    let carpeta_creada = !entrada.is_dir();
    std::fs::create_dir_all(entrada)
        .map_err(|e| format!("No se pudo crear {}: {e}", entrada.display()))?;
    std::fs::create_dir_all(salida)
        .map_err(|e| format!("No se pudo crear {}: {e}", salida.display()))?;
    std::fs::create_dir_all(pendientes)
        .map_err(|e| format!("No se pudo crear {}: {e}", pendientes.display()))?;
    let perfil = SalidaCmyk::desde_icc(CMYK_ICC, "ISO Coated v2 (ECI)")
        .map_err(|e| format!("No se pudo preparar el perfil CMYK: {e}"))?;

    let mut subcarpetas: Vec<(String, f64, PathBuf)> = Vec::new();
    let mut sueltos = 0usize;
    let entradas = std::fs::read_dir(entrada)
        .map_err(|e| format!("No se pudo leer {}: {e}", entrada.display()))?;
    for entry in entradas {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            let nombre = entry.file_name().to_string_lossy().to_string();
            if let Some(cm) = parse_tamano(&nombre) {
                subcarpetas.push((nombre, cm, path));
            }
        } else if path.is_file() && es_imagen(&path) {
            sueltos += 1;
        }
    }

    // Primera vez: si no hay ninguna carpeta de tamaño, se crean las tres
    // habituales para que el usuario solo tenga que soltar las fotos dentro.
    if subcarpetas.is_empty() {
        for nombre in TAMANOS_DEFECTO {
            let path = entrada.join(nombre);
            std::fs::create_dir_all(&path)
                .map_err(|e| format!("No se pudo crear {}: {e}", path.display()))?;
            subcarpetas.push((
                nombre.to_string(),
                parse_tamano(nombre).expect("tamaño por defecto válido"),
                path,
            ));
        }
    }
    subcarpetas.sort_by(|a, b| a.1.total_cmp(&b.1));

    struct Grupo {
        nombre: String,
        diametro_cm: f64,
        salida: PathBuf,
        pendientes: PathBuf,
        archivos: Vec<PathBuf>,
    }

    let mut grupos: Vec<Grupo> = Vec::with_capacity(subcarpetas.len());
    for (nombre, diametro_cm, dir) in subcarpetas {
        let salida_dir = salida.join(&nombre);
        let pend_dir = pendientes.join(&nombre);
        std::fs::create_dir_all(&salida_dir)
            .map_err(|e| format!("No se pudo crear {}: {e}", salida_dir.display()))?;
        std::fs::create_dir_all(&pend_dir)
            .map_err(|e| format!("No se pudo crear {}: {e}", pend_dir.display()))?;

        let mut archivos: Vec<PathBuf> = Vec::new();
        for entry in std::fs::read_dir(&dir)
            .map_err(|e| format!("No se pudo leer {}: {e}", dir.display()))?
        {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.is_file() && es_imagen(&path) {
                archivos.push(path);
            }
        }
        archivos.sort();

        grupos.push(Grupo {
            nombre,
            diametro_cm,
            salida: salida_dir,
            pendientes: pend_dir,
            archivos,
        });
    }

    let total: usize = grupos.iter().map(|g| g.archivos.len()).sum();
    let mut reporte = ReportePines {
        procesados: 0,
        pendientes: 0,
        omitidos: 0,
        sueltos,
        carpeta_creada,
        entrada: entrada.to_string_lossy().to_string(),
        salida: salida.to_string_lossy().to_string(),
        carpeta_pendientes: pendientes.to_string_lossy().to_string(),
        tamanos: Vec::with_capacity(grupos.len()),
    };

    let mut hechos = 0usize;
    for grupo in &grupos {
        let mut por_tamano = ReporteTamano {
            carpeta: grupo.nombre.clone(),
            diametro_cm: grupo.diametro_cm,
            total_cm: total_cm_con(grupo.diametro_cm, con_borde),
            procesados: 0,
            pendientes: 0,
            omitidos: 0,
        };

        for (i, ruta) in grupo.archivos.iter().enumerate() {
            hechos += 1;
            let nombre = ruta
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            cb(Progreso {
                etapa: "pines".into(),
                actual: hechos,
                total,
                mensaje: format!("Pin {}/{} · {} cm: {nombre}", hechos, total, grupo.nombre),
            });

            match procesar_una(
                ruta,
                grupo.diametro_cm,
                &grupo.salida,
                &grupo.pendientes,
                i + 1,
                con_borde,
                &perfil,
            ) {
                Ok(Estado::Listo) => por_tamano.procesados += 1,
                Ok(Estado::Pendiente) => por_tamano.pendientes += 1,
                Ok(Estado::Omitido) => por_tamano.omitidos += 1,
                Err(e) => {
                    eprintln!("Aviso: {e}");
                    por_tamano.omitidos += 1;
                }
            }
        }

        reporte.procesados += por_tamano.procesados;
        reporte.pendientes += por_tamano.pendientes;
        reporte.omitidos += por_tamano.omitidos;
        reporte.tamanos.push(por_tamano);
    }

    Ok(reporte)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn dir_prueba(nombre: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("stickers-pines-{nombre}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn acepta_tamanos_con_coma_y_rechaza_texto() {
        assert_eq!(parse_tamano("3.2"), Some(3.2));
        assert_eq!(parse_tamano("4,4"), Some(4.4));
        assert_eq!(parse_tamano(" 5.8 "), Some(5.8));
        assert_eq!(parse_tamano("fotos"), None);
        assert_eq!(parse_tamano("0"), None);
    }

    #[test]
    fn compone_un_circulo_con_disco_blanco_y_esquinas_transparentes() {
        // 3.2 cm de foto = 378 px; con 6 mm por lado el lienzo es 4.4 cm = 520 px.
        let diametro = cm_to_px(3.2) as u32;
        let total = cm_to_px(4.4) as u32;
        let foto = RgbImage::from_pixel(diametro, diametro, Rgb([220, 30, 40]));
        let pin = componer_pin(&foto, total);
        assert_eq!((pin.width(), pin.height()), (total, total));

        // Centro opaco con la foto y esquinas transparentes.
        assert_eq!(pin.get_pixel(total / 2, total / 2).0, [220, 30, 40, 255]);
        assert_eq!(pin.get_pixel(0, 0).0[3], 0);

        // El margen de doblez mide unos 71 px (6 mm) por lado y es blanco.
        let borde = (total - diametro) / 2;
        assert!((70..=72).contains(&borde));
        assert_eq!(pin.get_pixel(borde - 1, total / 2).0, [255, 255, 255, 255]);
        let dentro = pin.get_pixel(borde + 2, total / 2).0;
        assert_eq!(dentro[3], 255);
        assert!(dentro[0] > 200);
    }

    #[test]
    fn compone_la_version_impresa_con_borde_blanco_y_fondo_negro() {
        // 3.2 cm de foto = 378 px; con 6 mm por lado el lienzo es 4.4 cm = 520 px.
        let diametro = cm_to_px(3.2) as u32;
        let total = cm_to_px(4.4) as u32;
        let foto = RgbImage::from_pixel(diametro, diametro, Rgb([220, 30, 40]));
        let pin = componer_pin_impresion(&foto, total);
        assert_eq!((pin.width(), pin.height()), (total, total));

        // Esquinas negras, anillo de papel blanco y foto en el centro.
        assert_eq!(pin.get_pixel(0, 0).0, [0, 0, 0]);
        let borde = (total - diametro) / 2;
        assert!((70..=72).contains(&borde));
        assert_eq!(pin.get_pixel(borde - 1, total / 2).0, [255, 255, 255]);
        assert_eq!(pin.get_pixel(total / 2, total / 2).0, [220, 30, 40]);
    }

    #[test]
    fn separa_las_fotos_que_habria_que_ampliar() {
        let dir = dir_prueba("pendientes");
        let entrada = dir.join("pines");
        let salida = dir.join("pines_circulares");
        let pendientes = dir.join("pendientes");
        std::fs::create_dir_all(entrada.join("3.2")).unwrap();

        let pequeña = image::RgbImage::from_pixel(100, 100, image::Rgb([10, 20, 30]));
        let ruta = entrada.join("3.2").join("pequena.png");
        pequeña.save(&ruta).unwrap();

        let mut cb = |_p: Progreso| {};
        let reporte = crear_pines(&entrada, &salida, &pendientes, true, &mut cb).unwrap();
        assert_eq!(reporte.procesados, 0);
        assert_eq!(reporte.pendientes, 1);
        assert_eq!(reporte.tamanos.len(), 1);
        assert_eq!(reporte.tamanos[0].carpeta, "3.2");
        assert!(!ruta.exists());
        assert!(pendientes.join("3.2").join("pequena.png").is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crea_un_pin_de_58_con_borde_de_6_mm() {
        let dir = dir_prueba("grande");
        let entrada = dir.join("pines");
        let salida = dir.join("pines_circulares");
        let pendientes = dir.join("pendientes");
        std::fs::create_dir_all(entrada.join("5.8")).unwrap();

        let foto = RgbImage::from_pixel(1000, 800, Rgb([200, 40, 60]));
        foto.save(entrada.join("5.8").join("foto.png")).unwrap();

        let mut cb = |_p: Progreso| {};
        let reporte = crear_pines(&entrada, &salida, &pendientes, true, &mut cb).unwrap();
        assert_eq!(reporte.procesados, 1);
        assert_eq!(reporte.pendientes, 0);

        let archivo = salida.join("5.8").join("pin_001_foto.png");
        assert!(archivo.is_file());

        // El PNG lleva perfil sRGB y 300 dpi (11 811 px/m).
        let lector = png::Decoder::new(std::io::BufReader::new(
            std::fs::File::open(&archivo).unwrap(),
        ));
        let info = lector.read_info().unwrap();
        assert_eq!(info.info().pixel_dims.unwrap().xppu, 11811);
        assert_eq!(info.info().color_type, png::ColorType::Rgba);
        assert!(info.info().icc_profile.is_some());

        let pin = image::ImageReader::open(&archivo)
            .unwrap()
            .decode()
            .unwrap()
            .to_rgba8();
        // 5.8 cm de foto + 6 mm por lado = 7 cm totales.
        assert_eq!((pin.width(), pin.height()), (827, 827));
        let centro = pin.get_pixel(413, 413).0;
        assert!(centro[0] > 150 && centro[1] < 100 && centro[2] < 120);
        assert_eq!(centro[3], 255);
        assert_eq!(pin.get_pixel(0, 0).0[3], 0);

        // La foto mide 685 px; el anillo blanco de papel empieza justo fuera.
        let borde = (827 - cm_to_px(5.8) as u32) / 2;
        assert!((70..=72).contains(&borde));
        assert_eq!(pin.get_pixel(borde - 1, 413).0, [255, 255, 255, 255]);
        let dentro = pin.get_pixel(borde + 2, 413).0;
        assert_eq!(dentro[3], 255);
        assert!(dentro[0] > 150);

        // También hay un JPEG CMYK con el mismo nombre base.
        let archivo_jpg = salida.join("5.8").join("pin_001_foto.jpg");
        assert!(archivo_jpg.is_file());
        let bytes = std::fs::read(&archivo_jpg).unwrap();
        assert!(bytes
            .windows(b"ICC_PROFILE".len())
            .any(|w| w == b"ICC_PROFILE"));

        let mut dec =
            zune_jpeg::JpegDecoder::new(zune_jpeg::zune_core::bytestream::ZCursor::new(&bytes));
        dec.decode_headers().unwrap();
        assert_eq!(
            dec.input_colorspace(),
            Some(zune_jpeg::zune_core::colorspace::ColorSpace::CMYK)
        );
        assert_eq!(dec.dimensions(), Some((827, 827)));
        dec.set_options(
            dec.options()
                .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::CMYK),
        );
        let mut cmyk = dec.decode().unwrap();
        // Adobe invierte el CMYK en el JPEG: 255 pasa a ser «sin tinta».
        for valor in &mut cmyk {
            *valor = 255 - *valor;
        }
        let pixel = |x: usize, y: usize| {
            let i = (y * 827 + x) * 4;
            [cmyk[i], cmyk[i + 1], cmyk[i + 2], cmyk[i + 3]]
        };

        // Fondo negro en la esquina, anillo de papel blanco y foto en el centro.
        let fondo = pixel(0, 0);
        assert!(fondo[3] > 200, "fondo: {fondo:?}");
        let anillo = pixel(borde as usize - 1, 413);
        assert!(anillo.iter().all(|&c| c < 20), "anillo: {anillo:?}");
        let centro_cmyk = pixel(413, 413);
        assert!(centro_cmyk[3] < 80, "centro: {centro_cmyk:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crea_un_pin_sin_borde_opcional() {
        let dir = dir_prueba("sin-borde");
        let entrada = dir.join("pines");
        let salida = dir.join("pines_circulares");
        let pendientes = dir.join("pendientes");
        std::fs::create_dir_all(entrada.join("5.8")).unwrap();

        let foto = RgbImage::from_pixel(1000, 1000, Rgb([40, 90, 200]));
        foto.save(entrada.join("5.8").join("foto.png")).unwrap();

        let mut cb = |_p: Progreso| {};
        let reporte = crear_pines(&entrada, &salida, &pendientes, false, &mut cb).unwrap();
        assert_eq!(reporte.procesados, 1);
        assert_eq!(reporte.tamanos[0].total_cm, 5.8);

        let archivo = salida.join("5.8").join("pin_001_foto.png");
        let pin = image::ImageReader::open(&archivo)
            .unwrap()
            .decode()
            .unwrap()
            .to_rgba8();
        let lado = cm_to_px(5.8) as u32;
        assert_eq!((pin.width(), pin.height()), (lado, lado));
        // Centro con la foto y esquinas transparentes, sin anillo blanco.
        let centro = pin.get_pixel(lado / 2, lado / 2).0;
        assert_eq!(&centro[..3], &[40, 90, 200]);
        assert_eq!(pin.get_pixel(0, 0).0[3], 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crea_la_estructura_de_tamanos_si_no_existe() {
        let dir = dir_prueba("crear");
        let entrada = dir.join("pines");
        let salida = dir.join("listos");
        let pendientes = dir.join("pendientes");

        let mut cb = |_p: Progreso| {};
        let reporte = crear_pines(&entrada, &salida, &pendientes, true, &mut cb).unwrap();
        assert!(reporte.carpeta_creada);
        assert!(entrada.is_dir());
        assert_eq!(reporte.procesados, 0);
        assert_eq!(reporte.tamanos.len(), TAMANOS_DEFECTO.len());
        for nombre in TAMANOS_DEFECTO {
            assert!(entrada.join(nombre).is_dir());
            assert!(salida.join(nombre).is_dir());
            assert!(pendientes.join(nombre).is_dir());
        }
        assert_eq!(reporte.tamanos[0].total_cm, 4.4);
        assert_eq!(reporte.tamanos[1].total_cm, 5.6);
        assert_eq!(reporte.tamanos[2].total_cm, 7.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mezcla_tamanos_y_avisa_de_las_fotos_sueltas() {
        let dir = dir_prueba("mezcla");
        let entrada = dir.join("pines");
        let salida = dir.join("pines_circulares");
        let pendientes = dir.join("pendientes");
        std::fs::create_dir_all(entrada.join("3.2")).unwrap();
        std::fs::create_dir_all(entrada.join("5.8")).unwrap();

        let peque = RgbImage::from_pixel(600, 600, Rgb([10, 200, 30]));
        peque.save(entrada.join("3.2").join("a.png")).unwrap();
        let grande = RgbImage::from_pixel(800, 800, Rgb([30, 60, 220]));
        grande.save(entrada.join("5.8").join("b.png")).unwrap();
        let suelta = RgbImage::from_pixel(400, 400, Rgb([220, 200, 10]));
        suelta.save(entrada.join("suelta.png")).unwrap();

        let mut cb = |_p: Progreso| {};
        let reporte = crear_pines(&entrada, &salida, &pendientes, true, &mut cb).unwrap();
        assert_eq!(reporte.procesados, 2);
        assert_eq!(reporte.sueltos, 1);
        assert_eq!(reporte.tamanos.len(), 2);

        let pin_peque = image::ImageReader::open(salida.join("3.2").join("pin_001_a.png"))
            .unwrap()
            .decode()
            .unwrap()
            .to_rgb8();
        assert_eq!((pin_peque.width(), pin_peque.height()), (520, 520));
        let pin_grande = image::ImageReader::open(salida.join("5.8").join("pin_001_b.png"))
            .unwrap()
            .decode()
            .unwrap()
            .to_rgb8();
        assert_eq!((pin_grande.width(), pin_grande.height()), (827, 827));

        // La foto suelta de la raíz no se mueve ni se procesa.
        assert!(entrada.join("suelta.png").is_file());
        assert!(!salida.join("suelta.png").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}

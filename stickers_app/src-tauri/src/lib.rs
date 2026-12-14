//! App de escritorio (Tauri) para generar hojas A3 CMYK.
//!
//! Toda la lógica de imágenes vive en el crate `stickers-core`; aquí solo
//! están los comandos que usa la interfaz y el estado de la sesión actual.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use image::{ImageFormat, RgbaImage};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use stickers_core::icc::{self, SalidaCmyk};
use stickers_core::pack::{self, Hole, Placement};
use stickers_core::pines;
use stickers_core::pipeline::{self, HojaPlan};
use stickers_core::recortar;
use stickers_core::{CMYK_ICC, HEURISTICA};

/// Archivo donde se guarda el estado editable de la carpeta de salida.
const MANIFIESTO: &str = "stickers_sesion.json";
/// Subcarpeta con las previsualizaciones RGB de cada hoja.
const CARPETA_PREVIEWS: &str = "previews";
const VERSION_MANIFIESTO: u32 = 1;

/// Datos de la generación actual (no se conserva nada de sesiones anteriores).
#[derive(Default)]
struct Sesion {
    salida: PathBuf,
    planes: Vec<HojaPlan>,
    previews: Vec<Vec<u8>>,
    stickers: usize,
    heuristica: u8,
    /// `false` cuando la carpeta se abrió sin manifiesto (solo vista previa).
    editable: bool,
}

#[derive(Clone, Default)]
struct AppState {
    running: Arc<AtomicBool>,
    sesion: Arc<Mutex<Sesion>>,
    recorte: Arc<Mutex<Option<SesionRecorte>>>,
}

/// Una propuesta de recorte ya guardada en un PNG temporal.
#[derive(Clone)]
struct OpcionRecorte {
    id: String,
    nombre: String,
    descripcion: String,
    ruta: PathBuf,
    ancho: u32,
    alto: u32,
    preview: String,
}

/// Recorrido interactivo del recorte: una foto cada vez, con sus opciones.
struct SesionRecorte {
    origen: PathBuf,
    salida: PathBuf,
    archivos: Vec<PathBuf>,
    indice: usize,
    tmp_dir: PathBuf,
    guardadas: usize,
    omitidas: usize,
    opciones: Vec<OpcionRecorte>,
}

/// Opción tal como la recibe la interfaz (PNG de vista previa en base64).
#[derive(Serialize)]
struct OpcionVista {
    id: String,
    nombre: String,
    descripcion: String,
    ancho: u32,
    alto: u32,
    preview: String,
}

/// Estado que devuelve cada paso del recorrido de recorte.
#[derive(Serialize)]
struct VistaRecorte {
    total: usize,
    indice: usize,
    archivo: String,
    ruta: String,
    destino: String,
    terminado: bool,
    guardadas: usize,
    omitidas: usize,
    /// Vista previa de la foto original, para comparar con las propuestas.
    original: String,
    opciones: Vec<OpcionVista>,
}

#[derive(Serialize)]
struct Info {
    ancho: u32,
    alto: u32,
    dpi: u32,
    perfil: String,
    fondo_blanco: bool,
    metadatos: bool,
}

#[derive(Serialize)]
struct Sugerencias {
    origen: String,
    organizados: String,
    salida: String,
    pines: String,
}

/// Un tamaño de pin con sus archivos ya creados y pendientes.
#[derive(Serialize)]
struct GrupoPines {
    /// Nombre de la subcarpeta (`3.2`, `4,4`…).
    carpeta: String,
    /// Diámetro visible de la foto, sin borde.
    diametro_cm: f64,
    /// Tamaño total del papel, con los 6 mm de borde por lado.
    total_cm: f64,
    hechos: Vec<String>,
    pendientes: Vec<String>,
}

/// Contenido de las carpetas de pines para las pestañas de la interfaz.
#[derive(Serialize)]
struct ListaPines {
    carpeta_hechos: String,
    carpeta_pendientes: String,
    hechos: usize,
    pendientes: usize,
    tamanos: Vec<GrupoPines>,
}

/// Respuesta común para generar y para abrir una carpeta ya empaquetada.
#[derive(Serialize)]
struct ReporteSesion {
    stickers: usize,
    hojas: usize,
    colocadas: usize,
    planes: Vec<HojaPlan>,
    editable: bool,
    heuristica: u8,
}

/// Estado persistente de la carpeta de salida.
///
/// Se escribe junto a las hojas para poder volver a abrirlas y editarlas sin
/// regenerar nada. No se escribe en carpetas abiertas en modo solo vista.
#[derive(Serialize, Deserialize)]
struct Manifiesto {
    version: u32,
    stickers: usize,
    heuristica: u8,
    planes: Vec<HojaPlan>,
}

fn validar_heuristica(heuristica: Option<u8>) -> Result<u8, String> {
    let h = heuristica.unwrap_or(HEURISTICA);
    if h <= 2 {
        Ok(h)
    } else {
        Err("Heurística inválida: usa 0, 1 o 2.".into())
    }
}

fn guardar_manifiesto(salida: &Path, manifiesto: &Manifiesto) -> Result<(), String> {
    let json = serde_json::to_string_pretty(manifiesto)
        .map_err(|e| format!("No se pudo serializar la sesión: {e}"))?;
    let ruta = salida.join(MANIFIESTO);
    std::fs::write(&ruta, json).map_err(|e| format!("No se pudo guardar {}: {e}", ruta.display()))
}

fn leer_manifiesto(salida: &Path) -> Result<Option<Manifiesto>, String> {
    let ruta = salida.join(MANIFIESTO);
    if !ruta.is_file() {
        return Ok(None);
    }
    let texto = std::fs::read_to_string(&ruta)
        .map_err(|e| format!("No se pudo leer {}: {e}", ruta.display()))?;
    let manifiesto: Manifiesto = serde_json::from_str(&texto)
        .map_err(|e| format!("El archivo de sesión está dañado: {e}"))?;
    if manifiesto.version != VERSION_MANIFIESTO {
        return Err(format!(
            "El archivo de sesión usa una versión no compatible ({}).",
            manifiesto.version
        ));
    }
    Ok(Some(manifiesto))
}

fn guardar_preview(salida: &Path, indice: usize, bytes: &[u8]) -> Result<(), String> {
    let dir = salida.join(CARPETA_PREVIEWS);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("No se pudo crear {}: {e}", dir.display()))?;
    let ruta = dir.join(format!("hoja_{indice}.jpg"));
    std::fs::write(&ruta, bytes).map_err(|e| format!("No se pudo guardar {}: {e}", ruta.display()))
}

fn leer_preview(salida: &Path, indice: usize) -> Result<Vec<u8>, String> {
    let propia = salida
        .join(CARPETA_PREVIEWS)
        .join(format!("hoja_{indice}.jpg"));
    if let Ok(bytes) = std::fs::read(&propia) {
        if !bytes.is_empty() {
            return Ok(bytes);
        }
    }
    // Carpetas antiguas: se decodifica la hoja CMYK y se genera la vista previa.
    pipeline::preview_desde_archivo(&salida.join(format!("hoja_{indice}.jpg")))
}

/// Lista las hojas `hoja_<n>.jpg` de una carpeta, ordenadas por número.
fn hojas_numeradas(salida: &Path) -> Vec<(usize, PathBuf)> {
    let mut out = Vec::new();
    if let Ok(dir) = std::fs::read_dir(salida) {
        for entrada in dir.flatten() {
            let nombre = entrada.file_name().to_string_lossy().to_ascii_lowercase();
            let Some(resto) = nombre.strip_prefix("hoja_") else {
                continue;
            };
            let Some(numero) = resto
                .strip_suffix(".jpg")
                .or_else(|| resto.strip_suffix(".jpeg"))
            else {
                continue;
            };
            if let Ok(indice) = numero.parse::<usize>() {
                out.push((indice, entrada.path()));
            }
        }
    }
    out.sort_by_key(|(indice, _)| *indice);
    out
}

/// Busca una carpeta de stickers escalados cerca de la salida.
///
/// Sirve para reconstruir la sesión editable de carpetas generadas antes de
/// que se guardara el archivo de sesión. Solo se aceptan nombres conocidos
/// para no confundirla con otras carpetas de imágenes.
fn carpeta_stickers(salida: &Path) -> Option<PathBuf> {
    let mut candidatas = Vec::new();
    if let Some(padre) = salida.parent() {
        candidatas.push(padre.join("stickers_organizados"));
        candidatas.push(padre.join("stickers"));
    }
    candidatas.push(salida.join("stickers_organizados"));
    candidatas.into_iter().find(|p| p.is_dir())
}

/// Carga una carpeta ya empaquetada sin volver a generar nada.
///
/// Con manifiesto recupera los planes editables y sus previsualizaciones. Si
/// no lo hay (carpetas antiguas), intenta reconstruir los planes desde la
/// carpeta de stickers escalados que suele estar al lado. Si tampoco se puede,
/// devuelve las hojas en modo solo vista.
fn cargar_carpeta(salida: &Path) -> Result<(ReporteSesion, Vec<Vec<u8>>), String> {
    if !salida.is_dir() {
        return Err(format!("No existe la carpeta {}.", salida.display()));
    }

    if let Some(m) = leer_manifiesto(salida)? {
        if m.planes.is_empty() {
            return Err("La carpeta no tiene hojas en su archivo de sesión.".into());
        }
        let mut previews = Vec::with_capacity(m.planes.len());
        for plan in &m.planes {
            previews.push(leer_preview(salida, plan.indice)?);
        }
        let colocadas = m.planes.iter().map(|p| p.placements.len()).sum();
        let reporte = ReporteSesion {
            stickers: m.stickers,
            hojas: m.planes.len(),
            colocadas,
            planes: m.planes,
            editable: true,
            heuristica: m.heuristica,
        };
        return Ok((reporte, previews));
    }

    let hojas = hojas_numeradas(salida);
    if hojas.is_empty() {
        return Err("No hay hojas (hoja_1.jpg, hoja_2.jpg…) en esa carpeta.".into());
    }
    let mut previews = Vec::with_capacity(hojas.len());
    for (_numero, ruta) in &hojas {
        previews.push(pipeline::preview_desde_archivo(ruta)?);
    }

    // Sin archivo de sesión: si al lado están los stickers escalados, se
    // reempaquetan con la heurística del notebook. Así las carpetas antiguas
    // se pueden editar sin volver a escalar ni a exportar nada.
    let reconstruidos = carpeta_stickers(salida)
        .and_then(|organizados| pipeline::planificar(&organizados, HEURISTICA).ok())
        .filter(|planes| planes.len() == hojas.len());

    let (mut planes, editable) = match reconstruidos {
        Some(planes) => (planes, true),
        None => (
            (1..=hojas.len())
                .map(|indice| HojaPlan {
                    indice,
                    placements: Vec::new(),
                    huecos: Vec::new(),
                })
                .collect::<Vec<_>>(),
            false,
        ),
    };
    for (pos, plan) in planes.iter_mut().enumerate() {
        plan.indice = pos + 1;
    }
    let colocadas: usize = planes.iter().map(|p| p.placements.len()).sum();
    let reporte = ReporteSesion {
        stickers: if editable { colocadas } else { 0 },
        hojas: planes.len(),
        colocadas,
        planes,
        editable,
        heuristica: HEURISTICA,
    };
    Ok((reporte, previews))
}

/// Abre el selector nativo de carpetas.
///
/// Debe ser asíncrono y no bloquear el hilo principal: los comandos síncronos
/// de Tauri se ejecutan en el hilo de la interfaz y el diálogo nativo necesita
/// ese mismo bucle de eventos, así que `blocking_pick_folder` lo congelaba.
#[tauri::command]
async fn elegir_carpeta(app: AppHandle, titulo: String, inicial: Option<String>) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut dialogo = app.dialog().file().set_title(&titulo);
    // El selector arranca en la carpeta que ya tiene el campo (por defecto,
    // una de las tres rutas habituales), si existe.
    if let Some(dir) = inicial.as_deref().map(Path::new).filter(|p| p.is_dir()) {
        dialogo = dialogo.set_directory(dir);
    }
    dialogo.pick_folder(move |p| {
        let _ = tx.send(p);
    });
    tauri::async_runtime::spawn_blocking(move || rx.recv().ok().flatten())
        .await
        .ok()
        .flatten()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().to_string())
}

/// Abre el selector nativo de imágenes (ver nota en `elegir_carpeta`).
#[tauri::command]
async fn elegir_imagen(app: AppHandle) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.dialog()
        .file()
        .set_title("Elige la imagen que quieres agregar")
        .add_filter("Imágenes", &["jpg", "jpeg", "png"])
        .pick_file(move |p| {
            let _ = tx.send(p);
        });
    tauri::async_runtime::spawn_blocking(move || rx.recv().ok().flatten())
        .await
        .ok()
        .flatten()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().to_string())
}

#[tauri::command]
fn info() -> Info {
    let (ancho, alto) = pipeline::sheet_size();
    Info {
        ancho,
        alto,
        dpi: 300,
        perfil: icc::nombre_perfil(CMYK_ICC),
        fondo_blanco: true,
        metadatos: true,
    }
}

/// Cuenta las imágenes de origen para avisar antes de empezar.
#[tauri::command]
fn contar_imagenes(origen: String) -> Result<usize, String> {
    pipeline::contar_imagenes(Path::new(&origen))
}

/// Recorta stickers en crudo (modo por lotes, estrategia recomendada).
#[tauri::command]
async fn recortar_carpeta(
    origen: String,
    salida: String,
    threshold_factor: Option<f32>,
    border_mm: Option<u32>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<recortar::ReporteRecortar, String> {
    let running = state.running.clone();
    if running.swap(true, Ordering::SeqCst) {
        return Err("Ya hay un proceso en curso.".into());
    }

    let handle = app.clone();
    let origen_p = PathBuf::from(origen);
    let salida_p = PathBuf::from(salida);
    let threshold = threshold_factor.unwrap_or(15.0);
    let border = border_mm.unwrap_or(4);

    let resultado = tauri::async_runtime::spawn_blocking(move || {
        let mut cb = |p: pipeline::Progreso| {
            let _ = handle.emit("progreso", p);
        };
        recortar::recortar_carpeta(&origen_p, &salida_p, threshold, border, &mut cb)
    })
    .await;

    running.store(false, Ordering::SeqCst);

    resultado.map_err(|e| format!("La tarea se interrumpió: {e}"))?
}

/* ---------- Recorte interactivo (una foto cada vez) ---------- */

/// Codificador base64 estándar (sin dependencias extra).
fn base64(datos: &[u8]) -> String {
    const TABLA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut salida = String::with_capacity(datos.len().div_ceil(3) * 4);
    for trozo in datos.chunks(3) {
        let b0 = trozo[0] as u32;
        let b1 = *trozo.get(1).unwrap_or(&0) as u32;
        let b2 = *trozo.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        salida.push(TABLA[((n >> 18) & 63) as usize] as char);
        salida.push(TABLA[((n >> 12) & 63) as usize] as char);
        if trozo.len() > 1 {
            salida.push(TABLA[((n >> 6) & 63) as usize] as char);
        } else {
            salida.push('=');
        }
        if trozo.len() > 2 {
            salida.push(TABLA[(n & 63) as usize] as char);
        } else {
            salida.push('=');
        }
    }
    salida
}

/// Vista previa PNG (máx. `max` px de lado) como data URL para la interfaz.
fn miniatura_base64(img: &RgbaImage, max: u32) -> Result<String, String> {
    let (w, h) = img.dimensions();
    let escala = (max as f64 / w.max(h).max(1) as f64).min(1.0);
    let pw = ((w as f64 * escala).round() as u32).max(1);
    let ph = ((h as f64 * escala).round() as u32).max(1);
    let mini = image::imageops::resize(img, pw, ph, image::imageops::FilterType::Triangle);
    let mut buf = Vec::new();
    image::DynamicImage::ImageRgba8(mini)
        .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .map_err(|e| format!("No se pudo crear la vista previa: {e}"))?;
    Ok(format!("data:image/png;base64,{}", base64(&buf)))
}

fn vista_actual(sesion: &SesionRecorte, archivo: &Path) -> VistaRecorte {
    let rel = archivo.strip_prefix(&sesion.origen).unwrap_or(archivo);
    VistaRecorte {
        total: sesion.archivos.len(),
        indice: sesion.indice,
        archivo: rel.to_string_lossy().to_string(),
        ruta: archivo.to_string_lossy().to_string(),
        destino: recortar::ruta_destino(&sesion.origen, &sesion.salida, archivo)
            .to_string_lossy()
            .to_string(),
        terminado: false,
        guardadas: sesion.guardadas,
        omitidas: sesion.omitidas,
        original: String::new(),
        opciones: sesion
            .opciones
            .iter()
            .map(|o| OpcionVista {
                id: o.id.clone(),
                nombre: o.nombre.clone(),
                descripcion: o.descripcion.clone(),
                ancho: o.ancho,
                alto: o.alto,
                preview: o.preview.clone(),
            })
            .collect(),
    }
}

/// Genera las propuestas de la foto actual y las deja en la sesión.
fn construir_vista(estado: &AppState, umbral: f32, borde: u32) -> Result<VistaRecorte, String> {
    let mut guard = estado
        .recorte
        .lock()
        .map_err(|_| "El estado de recorte está bloqueado.".to_string())?;
    let sesion = guard
        .as_mut()
        .ok_or("No hay un recorrido de recorte activo.")?;

    let dir_actual = sesion.tmp_dir.join(format!("{}", sesion.indice));
    let _ = std::fs::remove_dir_all(&dir_actual);

    if sesion.indice >= sesion.archivos.len() {
        return Ok(VistaRecorte {
            total: sesion.archivos.len(),
            indice: sesion.indice,
            archivo: String::new(),
            ruta: String::new(),
            destino: String::new(),
            terminado: true,
            guardadas: sesion.guardadas,
            omitidas: sesion.omitidas,
            original: String::new(),
            opciones: Vec::new(),
        });
    }

    let archivo = sesion.archivos[sesion.indice].clone();
    let img = recortar::cargar_imagen(&archivo)?;
    let propuestas = recortar::opciones(&img, umbral, borde);

    std::fs::create_dir_all(&dir_actual)
        .map_err(|e| format!("No se pudo crear {}: {e}", dir_actual.display()))?;

    sesion.opciones.clear();
    for (i, opcion) in propuestas.into_iter().enumerate() {
        let ruta = dir_actual.join(format!("{i}-{}.png", opcion.id));
        recortar::guardar_png(&opcion.imagen, &ruta)?;
        let preview = miniatura_base64(&opcion.imagen, 720)?;
        sesion.opciones.push(OpcionRecorte {
            id: opcion.id.to_string(),
            nombre: opcion.nombre.to_string(),
            descripcion: opcion.descripcion.to_string(),
            ruta,
            ancho: opcion.imagen.width(),
            alto: opcion.imagen.height(),
            preview,
        });
    }

    let mut vista = vista_actual(sesion, &archivo);
    vista.original = miniatura_base64(&img, 720)?;
    Ok(vista)
}

async fn ejecutar_vista(estado: AppState, umbral: f32, borde: u32) -> Result<VistaRecorte, String> {
    tauri::async_runtime::spawn_blocking(move || construir_vista(&estado, umbral, borde))
        .await
        .map_err(|e| format!("La tarea se interrumpió: {e}"))?
}

/// Inicia el recorrido interactivo de recorte.
#[tauri::command]
async fn recortar_iniciar(
    origen: String,
    salida: String,
    threshold_factor: Option<f32>,
    border_mm: Option<u32>,
    state: State<'_, AppState>,
) -> Result<VistaRecorte, String> {
    let origen_p = PathBuf::from(origen);
    let salida_p = PathBuf::from(salida);
    let archivos = recortar::listar_imagenes(&origen_p)?;
    if archivos.is_empty() {
        return Err("No hay ninguna imagen en la carpeta de origen.".into());
    }
    std::fs::create_dir_all(&salida_p)
        .map_err(|e| format!("No se pudo crear {}: {e}", salida_p.display()))?;

    let tmp_dir = std::env::temp_dir().join(format!("stickers-recorte-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir)
        .map_err(|e| format!("No se pudo crear {}: {e}", tmp_dir.display()))?;

    {
        let mut guard = state
            .recorte
            .lock()
            .map_err(|_| "El estado de recorte está bloqueado.".to_string())?;
        *guard = Some(SesionRecorte {
            origen: origen_p,
            salida: salida_p,
            archivos,
            indice: 0,
            tmp_dir,
            guardadas: 0,
            omitidas: 0,
            opciones: Vec::new(),
        });
    }

    ejecutar_vista(
        state.inner().clone(),
        threshold_factor.unwrap_or(15.0),
        border_mm.unwrap_or(4),
    )
    .await
}

/// Vuelve a calcular las opciones de la foto actual con los ajustes nuevos.
#[tauri::command]
async fn recortar_regenerar(
    threshold_factor: Option<f32>,
    border_mm: Option<u32>,
    state: State<'_, AppState>,
) -> Result<VistaRecorte, String> {
    ejecutar_vista(
        state.inner().clone(),
        threshold_factor.unwrap_or(15.0),
        border_mm.unwrap_or(4),
    )
    .await
}

/// Guarda la opción elegida para la foto actual y pasa a la siguiente.
#[tauri::command]
async fn recortar_elegir(
    indice: usize,
    opcion: String,
    threshold_factor: Option<f32>,
    border_mm: Option<u32>,
    state: State<'_, AppState>,
) -> Result<VistaRecorte, String> {
    let estado = state.inner().clone();
    let umbral = threshold_factor.unwrap_or(15.0);
    let borde = border_mm.unwrap_or(4);

    tauri::async_runtime::spawn_blocking(move || -> Result<VistaRecorte, String> {
        {
            let mut guard = estado
                .recorte
                .lock()
                .map_err(|_| "El estado de recorte está bloqueado.".to_string())?;
            let sesion = guard
                .as_mut()
                .ok_or("No hay un recorrido de recorte activo.")?;
            if sesion.indice != indice {
                return Err("La foto actual cambió. Vuelve a abrir el recorrido.".into());
            }
            let elegida = sesion
                .opciones
                .iter()
                .find(|o| o.id == opcion)
                .cloned()
                .ok_or("Esa opción ya no está disponible.")?;
            let archivo = sesion
                .archivos
                .get(sesion.indice)
                .cloned()
                .ok_or("El recorrido ya terminó.")?;
            let destino = recortar::ruta_destino(&sesion.origen, &sesion.salida, &archivo);
            if let Some(dir) = destino.parent() {
                std::fs::create_dir_all(dir)
                    .map_err(|e| format!("No se pudo crear {}: {e}", dir.display()))?;
            }
            std::fs::copy(&elegida.ruta, &destino)
                .map_err(|e| format!("No se pudo guardar {}: {e}", destino.display()))?;
            let _ = std::fs::remove_dir_all(sesion.tmp_dir.join(format!("{}", sesion.indice)));
            sesion.opciones.clear();
            sesion.guardadas += 1;
            sesion.indice += 1;
        }
        construir_vista(&estado, umbral, borde)
    })
    .await
    .map_err(|e| format!("La tarea se interrumpió: {e}"))?
}

/// Omite la foto actual: la mueve a una carpeta aparte para retocarla a mano
/// y pasa a la siguiente.
#[tauri::command]
async fn recortar_omitir(
    indice: usize,
    threshold_factor: Option<f32>,
    border_mm: Option<u32>,
    state: State<'_, AppState>,
) -> Result<VistaRecorte, String> {
    let estado = state.inner().clone();
    let umbral = threshold_factor.unwrap_or(15.0);
    let borde = border_mm.unwrap_or(4);

    tauri::async_runtime::spawn_blocking(move || -> Result<VistaRecorte, String> {
        {
            let mut guard = estado
                .recorte
                .lock()
                .map_err(|_| "El estado de recorte está bloqueado.".to_string())?;
            let sesion = guard
                .as_mut()
                .ok_or("No hay un recorrido de recorte activo.")?;
            if sesion.indice != indice {
                return Err("La foto actual cambió. Vuelve a abrir el recorrido.".into());
            }
            let archivo = sesion
                .archivos
                .get(sesion.indice)
                .cloned()
                .ok_or("El recorrido ya terminó.")?;
            recortar::mover_a_manual(&sesion.origen, &sesion.salida, &archivo)?;
            let _ = std::fs::remove_dir_all(sesion.tmp_dir.join(format!("{}", sesion.indice)));
            sesion.opciones.clear();
            sesion.omitidas += 1;
            sesion.indice += 1;
        }
        construir_vista(&estado, umbral, borde)
    })
    .await
    .map_err(|e| format!("La tarea se interrumpió: {e}"))?
}

/// Cancela el recorrido y borra las propuestas temporales.
#[tauri::command]
async fn recortar_cancelar(state: State<'_, AppState>) -> Result<(), String> {
    let estado = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = estado
            .recorte
            .lock()
            .map_err(|_| "El estado de recorte está bloqueado.".to_string())?;
        if let Some(sesion) = guard.take() {
            let _ = std::fs::remove_dir_all(&sesion.tmp_dir);
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("La tarea se interrumpió: {e}"))?
}

/// Busca la carpeta de trabajo típica (`~/Escritorio/stickers`, `~/Desktop/stickers`, cwd).
#[tauri::command]
fn carpetas_sugeridas() -> Sugerencias {
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let home = PathBuf::from(home);
        bases.push(home.join("Escritorio").join("stickers"));
        bases.push(home.join("Desktop").join("stickers"));
        bases.push(home.join("stickers"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        bases.push(cwd);
    }

    let base = bases
        .into_iter()
        .find(|b| b.join("no_organizados").is_dir())
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join("Escritorio").join("stickers"))
        })
        .unwrap_or_else(|| PathBuf::from("."));

    let s = |p: PathBuf| p.to_string_lossy().to_string();
    Sugerencias {
        origen: s(base.join("no_organizados")),
        organizados: s(base.join("stickers_organizados")),
        salida: s(base.join("mis_hojas_a3")),
        pines: s(base.join("pines")),
    }
}

/// Genera los stickers y las hojas. Emite el evento `progreso`.
#[tauri::command]
async fn generar(
    origen: String,
    organizados: String,
    salida: String,
    heuristica: Option<u8>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ReporteSesion, String> {
    let heuristica = validar_heuristica(heuristica)?;
    // Sin imágenes no se toca nada (ni carpetas de salida): se avisa y se sale.
    if pipeline::contar_imagenes(Path::new(&origen))? == 0 {
        return Err(pipeline::SIN_IMAGENES.into());
    }
    let running = state.running.clone();
    if running.swap(true, Ordering::SeqCst) {
        return Err("Ya hay una generación en curso.".into());
    }

    let handle = app.clone();
    let salida_tarea = salida.clone();
    let resultado = tauri::async_runtime::spawn_blocking(move || {
        let mut cb = |p: pipeline::Progreso| {
            let _ = handle.emit("progreso", p);
        };
        let resultado = pipeline::ejecutar(
            Path::new(&origen),
            Path::new(&organizados),
            Path::new(&salida_tarea),
            heuristica,
            &mut cb,
        )?;
        // Metadatos para poder volver a abrir la carpeta sin regenerar.
        for (i, bytes) in resultado.previews.iter().enumerate() {
            if let Err(e) = guardar_preview(Path::new(&salida_tarea), i + 1, bytes) {
                eprintln!("Aviso: {e}");
                break;
            }
        }
        let manifiesto = Manifiesto {
            version: VERSION_MANIFIESTO,
            stickers: resultado.stickers,
            heuristica,
            planes: resultado.planes.clone(),
        };
        if let Err(e) = guardar_manifiesto(Path::new(&salida_tarea), &manifiesto) {
            eprintln!("Aviso: {e}");
        }
        Ok::<pipeline::Resultado, String>(resultado)
    })
    .await;

    running.store(false, Ordering::SeqCst);

    let resultado = resultado
        .map_err(|e| format!("La tarea se interrumpió: {e}"))?
        .map_err(|e| e)?;

    let reporte = ReporteSesion {
        stickers: resultado.stickers,
        hojas: resultado.hojas,
        colocadas: resultado.colocadas,
        planes: resultado.planes.clone(),
        editable: true,
        heuristica,
    };
    {
        let mut sesion = state
            .sesion
            .lock()
            .map_err(|_| "Estado interno bloqueado.".to_string())?;
        sesion.salida = PathBuf::from(salida);
        sesion.planes = resultado.planes;
        sesion.previews = resultado.previews;
        sesion.stickers = resultado.stickers;
        sesion.heuristica = heuristica;
        sesion.editable = true;
    }
    Ok(reporte)
}

/// Envía la previsualización (JPEG RGB) de la hoja `indice` (1-based).
#[tauri::command]
fn previsualizar(
    indice: usize,
    state: State<'_, AppState>,
) -> Result<tauri::ipc::Response, String> {
    let sesion = state
        .sesion
        .lock()
        .map_err(|_| "Estado interno bloqueado.".to_string())?;
    let idx = indice
        .checked_sub(1)
        .ok_or_else(|| "Índice de hoja inválido.".to_string())?;
    let bytes = sesion
        .previews
        .get(idx)
        .cloned()
        .ok_or_else(|| "No hay previsualización para esa hoja.".to_string())?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Pega una imagen nueva en un hueco libre de la hoja indicada.
///
/// Acepta tanto `indice`/`indiceHueco` (versión actual de la interfaz) como
/// `hoja`/`hueco` con coordenadas (versión anterior), para que una ventana
/// abierta con el frontend viejo siga funcionando.
#[tauri::command]
async fn agregar_imagen(
    indice: Option<usize>,
    hoja: Option<usize>,
    indice_hueco: Option<usize>,
    hueco: Option<Hole>,
    imagen: String,
    state: State<'_, AppState>,
) -> Result<HojaPlan, String> {
    let indice = indice
        .or(hoja)
        .ok_or_else(|| "Falta el índice de la hoja.".to_string())?;
    let sesion = state.sesion.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let indice_hueco = match indice_hueco {
            Some(i) => i,
            None => {
                let buscado = hueco
                    .ok_or_else(|| "Falta el espacio libre donde pegar la imagen.".to_string())?;
                let s = sesion
                    .lock()
                    .map_err(|_| "Estado interno bloqueado.".to_string())?;
                let idx = indice
                    .checked_sub(1)
                    .ok_or_else(|| "Índice de hoja inválido.".to_string())?;
                let plan = s
                    .planes
                    .get(idx)
                    .ok_or_else(|| "Esa hoja no existe en esta sesión.".to_string())?;
                plan.huecos
                    .iter()
                    .position(|h| {
                        h.x == buscado.x && h.y == buscado.y && h.w == buscado.w && h.h == buscado.h
                    })
                    .ok_or_else(|| "Ese espacio ya no está libre.".to_string())?
            }
        };
        agregar_imagen_bloqueante(sesion, indice, indice_hueco, PathBuf::from(imagen))
    })
    .await
    .map_err(|e| format!("La edición se interrumpió: {e}"))?
}

/// Quita una imagen de la hoja y libera su espacio.
///
/// Acepta `indice`/`indiceColocado` o, desde una interfaz anterior,
/// `hoja`/`imagen` con la ruta de la imagen colocada.
#[tauri::command]
async fn quitar_imagen(
    indice: Option<usize>,
    hoja: Option<usize>,
    indice_colocado: Option<usize>,
    imagen: Option<String>,
    state: State<'_, AppState>,
) -> Result<HojaPlan, String> {
    let indice = indice
        .or(hoja)
        .ok_or_else(|| "Falta el índice de la hoja.".to_string())?;
    let sesion = state.sesion.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let indice_colocado = match indice_colocado {
            Some(i) => i,
            None => {
                let ruta =
                    imagen.ok_or_else(|| "Falta la imagen que se quiere quitar.".to_string())?;
                let ruta = PathBuf::from(ruta);
                let s = sesion
                    .lock()
                    .map_err(|_| "Estado interno bloqueado.".to_string())?;
                let idx = indice
                    .checked_sub(1)
                    .ok_or_else(|| "Índice de hoja inválido.".to_string())?;
                let plan = s
                    .planes
                    .get(idx)
                    .ok_or_else(|| "Esa hoja no existe en esta sesión.".to_string())?;
                plan.placements
                    .iter()
                    .position(|p| p.path == ruta)
                    .ok_or_else(|| "Esa imagen ya no está en la hoja.".to_string())?
            }
        };
        quitar_imagen_bloqueante(sesion, indice, indice_colocado)
    })
    .await
    .map_err(|e| format!("La edición se interrumpió: {e}"))?
}

/// Reempaqueta las imágenes ya colocadas en una hoja con otra heurística.
///
/// Conserva los tamaños y la orientación de cada imagen; solo cambia las
/// posiciones. Si alguna no cabe, se mantiene la distribución anterior.
#[tauri::command]
async fn reorganizar_hoja(
    indice: Option<usize>,
    hoja: Option<usize>,
    heuristica: u8,
    state: State<'_, AppState>,
) -> Result<HojaPlan, String> {
    let indice = indice
        .or(hoja)
        .ok_or_else(|| "Falta el índice de la hoja.".to_string())?;
    let heuristica = validar_heuristica(Some(heuristica))?;
    let sesion = state.sesion.clone();
    tauri::async_runtime::spawn_blocking(move || {
        reorganizar_hoja_bloqueante(sesion, indice, heuristica)
    })
    .await
    .map_err(|e| format!("La reorganización se interrumpió: {e}"))?
}

fn reorganizar_hoja_bloqueante(
    sesion: Arc<Mutex<Sesion>>,
    indice: usize,
    heuristica: u8,
) -> Result<HojaPlan, String> {
    let (plan, salida) = {
        let mut s = sesion
            .lock()
            .map_err(|_| "Estado interno bloqueado.".to_string())?;
        if !s.editable {
            return Err(
                "Esta carpeta se abrió en modo solo vista previa; vuelve a generarla para editarla."
                    .into(),
            );
        }
        let idx = indice
            .checked_sub(1)
            .ok_or_else(|| "Índice de hoja inválido.".to_string())?;
        let plan = s
            .planes
            .get(idx)
            .cloned()
            .ok_or_else(|| "Esa hoja no existe en esta sesión.".to_string())?;
        s.heuristica = heuristica;
        (plan, s.salida.clone())
    };

    let (colocadas, huecos) =
        pack::repack_placements(&plan.placements, heuristica).ok_or_else(|| {
            "No se pudo reorganizar: alguna imagen no cabe con esa heurística.".to_string()
        })?;
    let nuevo = HojaPlan {
        indice: plan.indice,
        placements: colocadas,
        huecos,
    };
    guardar_plan(&sesion, plan.indice, nuevo, &salida)
}

/// Abre una carpeta ya empaquetada sin volver a generar las hojas.
#[tauri::command]
async fn abrir_empaquetada(
    ruta: String,
    state: State<'_, AppState>,
) -> Result<ReporteSesion, String> {
    if state.running.load(Ordering::SeqCst) {
        return Err("Espera a que termine la generación actual.".into());
    }
    let salida = PathBuf::from(ruta);
    let para_cargar = salida.clone();
    let (reporte, previews) =
        tauri::async_runtime::spawn_blocking(move || cargar_carpeta(&para_cargar))
            .await
            .map_err(|e| format!("No se pudo abrir la carpeta: {e}"))??;

    {
        let mut sesion = state
            .sesion
            .lock()
            .map_err(|_| "Estado interno bloqueado.".to_string())?;
        sesion.salida = salida;
        sesion.stickers = reporte.stickers;
        sesion.heuristica = reporte.heuristica;
        sesion.editable = reporte.editable;
        sesion.planes = reporte.planes.clone();
        sesion.previews = previews;
    }
    Ok(reporte)
}

/// Crea pines circulares a partir de las fotos de `entrada`, una subcarpeta
/// por tamaño (`3.2`, `4.4`, `5.8`…). Añade 6 mm de margen transparente por
/// lado y guarda PNG con fondo transparente en `pines_circulares/<tamaño>`.
/// Las fotos que habría que ampliar se mueven a `pendientes/<tamaño>`.
#[tauri::command]
async fn preparar_pines(
    entrada: String,
    con_borde: Option<bool>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<pines::ReportePines, String> {
    let running = state.running.clone();
    if running.swap(true, Ordering::SeqCst) {
        return Err("Ya hay un proceso en curso.".into());
    }

    let handle = app.clone();
    let entrada = PathBuf::from(entrada);
    let con_borde = con_borde.unwrap_or(true);
    let resultado = tauri::async_runtime::spawn_blocking(move || {
        let base = entrada
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| entrada.clone());
        let salida = base.join("pines_circulares");
        let pendientes = base.join("pendientes");
        let mut cb = |p: pipeline::Progreso| {
            let _ = handle.emit("progreso", p);
        };
        pines::crear_pines(&entrada, &salida, &pendientes, con_borde, &mut cb)
    })
    .await;

    running.store(false, Ordering::SeqCst);
    resultado.map_err(|e| format!("La tarea se interrumpió: {e}"))?
}

fn es_imagen(ruta: &Path) -> bool {
    let nombre = ruta
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    [".jpg", ".jpeg", ".png"]
        .iter()
        .any(|ext| nombre.ends_with(ext))
}

/// Lista las imágenes de una carpeta en orden alfabético.
fn listar_imagenes(dir: &Path) -> Vec<String> {
    let mut salida = Vec::new();
    if let Ok(entradas) = std::fs::read_dir(dir) {
        for entrada in entradas.flatten() {
            let ruta = entrada.path();
            if ruta.is_file() && es_imagen(&ruta) {
                salida.push(ruta.to_string_lossy().into_owned());
            }
        }
    }
    salida.sort();
    salida
}

/// Devuelve los pines ya creados y las fotos apartadas a `pendientes`,
/// agrupados por la subcarpeta de tamaño.
///
/// Las carpetas se calculan a partir de la carpeta `pines` elegida, igual que
/// al crearlos, para que la interfaz no tenga que adivinar las rutas. Los
/// archivos antiguos guardados en la raíz se muestran como «Sin clasificar».
#[tauri::command]
fn listar_pines(entrada: String, con_borde: Option<bool>) -> Result<ListaPines, String> {
    let con_borde = con_borde.unwrap_or(true);
    let entrada = PathBuf::from(entrada);
    let base = entrada
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| entrada.clone());
    let hechos_dir = base.join("pines_circulares");
    let pendientes_dir = base.join("pendientes");

    let mut nombres: Vec<(String, f64)> = Vec::new();
    for dir in [&hechos_dir, &pendientes_dir] {
        let Ok(entradas) = std::fs::read_dir(dir) else {
            continue;
        };
        for entrada in entradas.flatten() {
            if !entrada.path().is_dir() {
                continue;
            }
            let nombre = entrada.file_name().to_string_lossy().to_string();
            let Some(cm) = pines::parse_tamano(&nombre) else {
                continue;
            };
            if !nombres.iter().any(|(n, _)| n == &nombre) {
                nombres.push((nombre, cm));
            }
        }
    }
    nombres.sort_by(|a, b| a.1.total_cmp(&b.1));

    let mut tamanos: Vec<GrupoPines> = nombres
        .into_iter()
        .map(|(carpeta, diametro_cm)| GrupoPines {
            hechos: listar_imagenes(&hechos_dir.join(&carpeta)),
            pendientes: listar_imagenes(&pendientes_dir.join(&carpeta)),
            total_cm: pines::total_cm_con(diametro_cm, con_borde),
            diametro_cm,
            carpeta,
        })
        .collect();

    // Pines antiguos que quedaron directamente en la raíz, sin subcarpeta.
    let sueltos_hechos = listar_imagenes(&hechos_dir);
    let sueltos_pendientes = listar_imagenes(&pendientes_dir);
    if !sueltos_hechos.is_empty() || !sueltos_pendientes.is_empty() {
        tamanos.push(GrupoPines {
            carpeta: "Sin clasificar".into(),
            diametro_cm: 0.0,
            total_cm: 0.0,
            hechos: sueltos_hechos,
            pendientes: sueltos_pendientes,
        });
    }

    let hechos = tamanos.iter().map(|t| t.hechos.len()).sum();
    let pendientes = tamanos.iter().map(|t| t.pendientes.len()).sum();
    Ok(ListaPines {
        carpeta_hechos: hechos_dir.to_string_lossy().into_owned(),
        carpeta_pendientes: pendientes_dir.to_string_lossy().into_owned(),
        hechos,
        pendientes,
        tamanos,
    })
}

/// Envía una miniatura JPEG de un archivo de imagen para la galería de pines.
#[tauri::command]
async fn miniatura(ruta: String, ancho: Option<u32>) -> Result<tauri::ipc::Response, String> {
    let ruta = PathBuf::from(ruta);
    let ancho = ancho.unwrap_or(360).clamp(48, 1200);
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        pipeline::miniatura_desde_archivo(&ruta, ancho)
    })
    .await
    .map_err(|e| format!("No se pudo generar la miniatura: {e}"))??;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Elige el tamaño y la orientación que mejor aprovechan el hueco.
fn mejor_encaje(iw: u32, ih: u32, hueco: &Hole) -> (i64, i64, bool) {
    let hw = hueco.w.max(1) as f64;
    let hh = hueco.h.max(1) as f64;
    let iw = iw.max(1) as f64;
    let ih = ih.max(1) as f64;

    // Nunca ampliamos por encima del tamaño nativo (evita verse borroso).
    let normal = (hw / iw).min(hh / ih).min(1.0);
    let rotada = (hw / ih).min(hh / iw).min(1.0);

    let (w, h, rot) = if normal >= rotada {
        (iw * normal, ih * normal, false)
    } else {
        (ih * rotada, iw * rotada, true)
    };
    (
        (w.floor() as i64).clamp(1, hueco.w),
        (h.floor() as i64).clamp(1, hueco.h),
        rot,
    )
}

fn agregar_imagen_bloqueante(
    sesion: Arc<Mutex<Sesion>>,
    indice: usize,
    indice_hueco: usize,
    imagen: PathBuf,
) -> Result<HojaPlan, String> {
    let (mut plan, salida) = {
        let s = sesion
            .lock()
            .map_err(|_| "Estado interno bloqueado.".to_string())?;
        if !s.editable {
            return Err(
                "Esta carpeta se abrió en modo solo vista previa; vuelve a generarla para editarla."
                    .into(),
            );
        }
        let idx = indice
            .checked_sub(1)
            .ok_or_else(|| "Índice de hoja inválido.".to_string())?;
        (
            s.planes
                .get(idx)
                .cloned()
                .ok_or_else(|| "Esa hoja no existe en esta sesión.".to_string())?,
            s.salida.clone(),
        )
    };

    let hueco = plan
        .huecos
        .get(indice_hueco)
        .cloned()
        .ok_or_else(|| "Ese espacio ya no está libre.".to_string())?;
    let (iw, ih) = pipeline::dimensiones(&imagen)?;
    if iw == 0 || ih == 0 {
        return Err("La imagen no tiene tamaño válido.".into());
    }

    let (w, h, rotada) = mejor_encaje(iw, ih, &hueco);
    let nuevos = pipeline::dividir_hueco(&mut plan.huecos, indice_hueco, w, h);
    plan.huecos.extend(nuevos);
    plan.huecos
        .retain(|x| x.w >= pack::MIN_HOLE_PX && x.h >= pack::MIN_HOLE_PX);
    plan.huecos.sort_by(|a, b| (b.w * b.h).cmp(&(a.w * a.h)));

    plan.placements.push(Placement {
        path: imagen,
        x: hueco.x,
        y: hueco.y,
        w,
        h,
        rotada,
    });

    guardar_plan(&sesion, indice, plan, &salida)
}

fn quitar_imagen_bloqueante(
    sesion: Arc<Mutex<Sesion>>,
    indice: usize,
    indice_colocado: usize,
) -> Result<HojaPlan, String> {
    let (mut plan, salida) = {
        let s = sesion
            .lock()
            .map_err(|_| "Estado interno bloqueado.".to_string())?;
        if !s.editable {
            return Err(
                "Esta carpeta se abrió en modo solo vista previa; vuelve a generarla para editarla."
                    .into(),
            );
        }
        let idx = indice
            .checked_sub(1)
            .ok_or_else(|| "Índice de hoja inválido.".to_string())?;
        (
            s.planes
                .get(idx)
                .cloned()
                .ok_or_else(|| "Esa hoja no existe en esta sesión.".to_string())?,
            s.salida.clone(),
        )
    };

    if indice_colocado >= plan.placements.len() {
        return Err("Esa imagen ya no está en la hoja.".into());
    }
    let p = plan.placements.remove(indice_colocado);
    plan.huecos.push(Hole {
        x: p.x,
        y: p.y,
        w: p.w,
        h: p.h,
    });
    plan.huecos
        .retain(|x| x.w >= pack::MIN_HOLE_PX && x.h >= pack::MIN_HOLE_PX);
    plan.huecos.sort_by(|a, b| (b.w * b.h).cmp(&(a.w * a.h)));

    guardar_plan(&sesion, indice, plan, &salida)
}

/// Reexporta la hoja editada en CMYK y actualiza la previsualización.
fn guardar_plan(
    sesion: &Arc<Mutex<Sesion>>,
    indice: usize,
    plan: HojaPlan,
    salida: &Path,
) -> Result<HojaPlan, String> {
    let perfil = SalidaCmyk::desde_icc(CMYK_ICC, "ISO Coated v2 (ECI)")?;
    let hoja = pipeline::render_sheet(&plan.placements)?;
    let ruta = salida.join(format!("hoja_{indice}.jpg"));
    pipeline::exportar_hoja(&hoja, &perfil, &ruta, indice)?;
    let preview = pipeline::preview_jpeg(&hoja, pipeline::ANCHO_PREVIEW)?;

    let mut s = sesion
        .lock()
        .map_err(|_| "Estado interno bloqueado.".to_string())?;
    let idx = indice
        .checked_sub(1)
        .ok_or_else(|| "Índice de hoja inválido.".to_string())?;
    if let Some(p) = s.planes.get_mut(idx) {
        *p = plan.clone();
    }
    let preview_guardado = if let Some(p) = s.previews.get_mut(idx) {
        *p = preview.clone();
        Some(preview)
    } else {
        None
    };
    let manifiesto = Manifiesto {
        version: VERSION_MANIFIESTO,
        stickers: s.stickers,
        heuristica: s.heuristica,
        planes: s.planes.clone(),
    };
    drop(s);

    // La hoja ya está reexportada; si falla el manifiesto, la edición no se pierde.
    if let Err(e) = guardar_manifiesto(salida, &manifiesto) {
        eprintln!("Aviso: {e}");
    }
    if let Some(bytes) = preview_guardado {
        if let Err(e) = guardar_preview(salida, indice, &bytes) {
            eprintln!("Aviso: {e}");
        }
    }
    Ok(plan)
}

#[tauri::command]
fn abrir_carpeta(app: AppHandle, ruta: String) -> Result<(), String> {
    app.opener()
        .open_path(ruta, None::<&str>)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_amplia_imagenes_pequenas() {
        let hueco = Hole {
            x: 0,
            y: 0,
            w: 2000,
            h: 2000,
        };
        let (w, h, rotada) = mejor_encaje(300, 200, &hueco);
        assert_eq!((w, h, rotada), (300, 200, false));
    }

    #[test]
    fn elige_la_orientacion_que_aprovecha_mejor() {
        // En un hueco vertical la imagen apaisada rinde más rotada: conserva
        // su tamaño nativo (200 × 800) en vez de encogerse a 400 × 100.
        let hueco = Hole {
            x: 0,
            y: 0,
            w: 400,
            h: 1000,
        };
        let (w, h, rotada) = mejor_encaje(800, 200, &hueco);
        assert!(rotada);
        assert_eq!((w, h), (200, 800));

        // En un hueco apaisado gana la orientación normal, sin rotar.
        let hueco = Hole {
            x: 0,
            y: 0,
            w: 1000,
            h: 400,
        };
        let (w, h, rotada) = mejor_encaje(800, 200, &hueco);
        assert!(!rotada);
        assert_eq!((w, h), (800, 200));
    }

    #[test]
    fn nunca_se_sale_del_hueco() {
        let hueco = Hole {
            x: 0,
            y: 0,
            w: 333,
            h: 777,
        };
        let (w, h, _) = mejor_encaje(1000, 1000, &hueco);
        assert!(w <= 333 && h <= 777 && w >= 1 && h >= 1);
    }

    #[test]
    fn solo_acepta_heuristicas_conocidas() {
        assert_eq!(validar_heuristica(None).unwrap(), HEURISTICA);
        assert_eq!(validar_heuristica(Some(0)).unwrap(), 0);
        assert_eq!(validar_heuristica(Some(1)).unwrap(), 1);
        assert_eq!(validar_heuristica(Some(2)).unwrap(), 2);
        assert!(validar_heuristica(Some(3)).is_err());
    }

    #[test]
    fn lista_los_pines_agrupados_por_tamano() {
        let dir = std::env::temp_dir().join(format!("stickers-pines-lista-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let entrada = dir.join("pines");
        let hechos = dir.join("pines_circulares");
        let pendientes = dir.join("pendientes");
        std::fs::create_dir_all(hechos.join("3.2")).unwrap();
        std::fs::create_dir_all(hechos.join("5.8")).unwrap();
        std::fs::create_dir_all(pendientes.join("3.2")).unwrap();
        std::fs::create_dir_all(&entrada).unwrap();

        std::fs::write(hechos.join("3.2").join("pin_001_a.png"), b"x").unwrap();
        std::fs::write(hechos.join("5.8").join("pin_001_b.png"), b"x").unwrap();
        std::fs::write(hechos.join("pin_viejo.png"), b"x").unwrap();
        std::fs::write(pendientes.join("3.2").join("pequena.jpg"), b"x").unwrap();

        let lista = listar_pines(entrada.to_string_lossy().into_owned(), None).unwrap();
        assert_eq!(lista.hechos, 3);
        assert_eq!(lista.pendientes, 1);
        assert_eq!(lista.tamanos.len(), 3);

        // Los tamaños se ordenan de menor a mayor y el total incluye el borde.
        assert_eq!(lista.tamanos[0].carpeta, "3.2");
        assert_eq!(lista.tamanos[0].total_cm, 4.4);
        assert_eq!(lista.tamanos[0].hechos.len(), 1);
        assert_eq!(lista.tamanos[0].pendientes.len(), 1);
        assert_eq!(lista.tamanos[1].carpeta, "5.8");
        assert_eq!(lista.tamanos[1].total_cm, 7.0);
        assert_eq!(lista.tamanos[2].carpeta, "Sin clasificar");
        assert_eq!(lista.tamanos[2].hechos.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn carga_una_carpeta_con_manifiesto() {
        let dir = std::env::temp_dir().join(format!("stickers-carga-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let plan = HojaPlan {
            indice: 1,
            placements: Vec::new(),
            huecos: vec![Hole {
                x: 0,
                y: 0,
                w: 100,
                h: 100,
            }],
        };
        guardar_manifiesto(
            &dir,
            &Manifiesto {
                version: VERSION_MANIFIESTO,
                stickers: 7,
                heuristica: 1,
                planes: vec![plan],
            },
        )
        .unwrap();
        guardar_preview(&dir, 1, b"vista-previa").unwrap();

        let (reporte, previews) = cargar_carpeta(&dir).unwrap();
        assert!(reporte.editable);
        assert_eq!(reporte.stickers, 7);
        assert_eq!(reporte.hojas, 1);
        assert_eq!(reporte.heuristica, 1);
        assert_eq!(previews.len(), 1);
        assert_eq!(previews[0], b"vista-previa");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn carga_una_carpeta_antigua_solo_para_ver() {
        let dir = std::env::temp_dir().join(format!("stickers-vieja-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // El nombre es .jpg, pero el contenido PNG: el lector detecta el formato.
        std::fs::write(dir.join("hoja_1.jpg"), PNG_2X2).unwrap();

        let (reporte, previews) = cargar_carpeta(&dir).unwrap();
        assert!(!reporte.editable);
        assert_eq!(reporte.hojas, 1);
        assert_eq!(reporte.colocadas, 0);
        assert_eq!(previews.len(), 1);
        assert!(previews[0].starts_with(&[0xFF, 0xD8]));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconstruye_una_carpeta_antigua_con_stickers_al_lado() {
        let base =
            std::env::temp_dir().join(format!("stickers-reconstruir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let salida = base.join("mis_hojas_a3");
        let organizados = base.join("stickers_organizados").join("7");
        std::fs::create_dir_all(&salida).unwrap();
        std::fs::create_dir_all(&organizados).unwrap();
        std::fs::write(salida.join("hoja_1.jpg"), PNG_2X2).unwrap();
        std::fs::write(organizados.join("7.0x7.0_1.jpg"), PNG_2X2).unwrap();

        let (reporte, previews) = cargar_carpeta(&salida).unwrap();
        assert!(reporte.editable);
        assert_eq!(reporte.hojas, 1);
        assert_eq!(reporte.colocadas, 1);
        assert_eq!(reporte.stickers, 1);
        assert_eq!(reporte.planes[0].placements.len(), 1);
        assert!(!reporte.planes[0].huecos.is_empty());
        assert_eq!(previews.len(), 1);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// PNG de 2 × 2 rojo, incrustado para no depender de archivos externos.
    const PNG_2X2: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xFD,
        0xD4, 0x9A, 0x73, 0x00, 0x00, 0x00, 0x16, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xBC,
        0x23, 0xA7, 0xC1, 0xC0, 0xC0, 0xC0, 0xC4, 0xC0, 0xC0, 0xC0, 0xC0, 0xC0, 0x00, 0x00, 0x0E,
        0x76, 0x01, 0x26, 0x92, 0xBF, 0xC5, 0xA6, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44,
        0xAE, 0x42, 0x60, 0x82,
    ];

    #[test]
    #[ignore = "renderiza y exporta una hoja A3 completa (lento en debug)"]
    fn agregar_y_quitar_reexporta_la_hoja() {
        let dir = std::env::temp_dir().join(format!("stickers-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let imagen = dir.join("pixel.png");
        std::fs::write(&imagen, PNG_2X2).unwrap();

        let sesion = Arc::new(Mutex::new(Sesion {
            salida: dir.clone(),
            planes: vec![HojaPlan {
                indice: 1,
                placements: Vec::new(),
                huecos: vec![Hole {
                    x: 0,
                    y: 0,
                    w: stickers_core::A3_W as i64,
                    h: stickers_core::A3_H as i64,
                }],
            }],
            previews: vec![Vec::new()],
            editable: true,
            ..Default::default()
        }));

        let plan = agregar_imagen_bloqueante(sesion.clone(), 1, 0, imagen).unwrap();
        assert_eq!(plan.placements.len(), 1);
        assert_eq!((plan.placements[0].x, plan.placements[0].y), (0, 0));
        // Un PNG de 2 px nunca se amplía.
        assert_eq!((plan.placements[0].w, plan.placements[0].h), (2, 2));

        let jpg = std::fs::read(dir.join("hoja_1.jpg")).unwrap();
        assert!(jpg.starts_with(&[0xFF, 0xD8]), "no es un JPEG");
        assert!(jpg.len() > 100_000, "JPEG sospechosamente pequeño");
        assert!(jpg.windows(4).any(|v| v == b"acsp"), "falta el perfil ICC");
        let xmp = b"http://ns.adobe.com/xap/";
        assert!(jpg.windows(xmp.len()).any(|v| v == xmp), "falta el XMP");

        let plan = quitar_imagen_bloqueante(sesion.clone(), 1, 0).unwrap();
        assert!(plan.placements.is_empty());
        assert!(!plan.huecos.is_empty());
        assert!(plan.huecos.iter().all(|h| h.w >= pack::MIN_HOLE_PX));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            elegir_carpeta,
            elegir_imagen,
            carpetas_sugeridas,
            contar_imagenes,
            recortar_carpeta,
            recortar_iniciar,
            recortar_regenerar,
            recortar_elegir,
            recortar_omitir,
            recortar_cancelar,
            info,
            generar,
            previsualizar,
            agregar_imagen,
            quitar_imagen,
            reorganizar_hoja,
            abrir_empaquetada,
            preparar_pines,
            listar_pines,
            miniatura,
            abrir_carpeta
        ])
        .run(tauri::generate_context!())
        .expect("Error al iniciar Stickers A3");
}

//! Empaquetado de imágenes en hojas A3, portado tal cual del notebook.
//!
//! Mantiene la misma estrategia de huecos:
//!   - opciones normal / rotada,
//!   - heurística Bottom-Left (puntaje `y * 10000 + x`),
//!   - corte por el eje más corto,
//!   - huecos ordenados por área ascendente.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{cm_to_px, fmt_cm, A3_H, A3_W, DPI, HEURISTICA};

/// Tamaño mínimo (px) de un hueco que merece mostrarse en la interfaz:
/// unos 0,5 cm a 300 dpi. Los huecos más finos no son utilizables.
pub const MIN_HOLE_PX: i64 = 60;

#[derive(Clone, Debug, Serialize)]
pub struct Item {
    pub path: PathBuf,
    pub w_cm: f64,
    pub h_cm: f64,
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hole {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Placement {
    pub path: PathBuf,
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
    pub rotada: bool,
}

/// Lee `2023x1519_3.jpg` -> (2023.0, 1519.0), igual que el regex de Python.
pub fn parse_size(name: &str) -> Option<(f64, f64)> {
    let bytes = name.as_bytes();
    let mut i = 0;
    let start1 = i;
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
        i += 1;
    }
    if i == start1 || i >= bytes.len() || bytes[i] != b'x' {
        return None;
    }
    let w: f64 = name[start1..i].parse().ok()?;
    i += 1;
    let start2 = i;
    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
        i += 1;
    }
    if i == start2 || i >= bytes.len() || bytes[i] != b'_' {
        return None;
    }
    let h: f64 = name[start2..i].parse().ok()?;
    Some((w, h))
}

fn parse_folder_cm(name: &str) -> i64 {
    name.parse::<i64>().unwrap_or(0)
}

/// Nombre de sticker. El intermedio es PNG para conservar la transparencia.
pub fn sticker_name(w_px: i64, h_px: i64, index: usize) -> String {
    let w_cm = (w_px as f64) * 2.54 / DPI;
    let h_cm = (h_px as f64) * 2.54 / DPI;
    format!("{}x{}_{}.png", fmt_cm(w_cm), fmt_cm(h_cm), index)
}

/// Carga y ordena las imágenes.
pub fn load_items(root: &Path) -> Result<VecDeque<Item>, String> {
    let mut subdirs: Vec<(i64, PathBuf)> = Vec::new();
    let entries =
        std::fs::read_dir(root).map_err(|e| format!("No se pudo leer {}: {e}", root.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            subdirs.push((parse_folder_cm(&name), path));
        }
    }
    // Orden estable descendente por número de cm.
    subdirs.sort_by(|a, b| b.0.cmp(&a.0));

    let mut imagenes: Vec<Item> = Vec::new();
    for (_, dir) in subdirs {
        let mut archivos: Vec<(f64, PathBuf, String)> = Vec::new();
        let entries = std::fs::read_dir(&dir)
            .map_err(|e| format!("No se pudo leer {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let lower = name.to_ascii_lowercase();
            let es_img =
                lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png");
            let area = parse_size(&name).map(|(w, h)| w * h).unwrap_or(0.0);
            if es_img {
                archivos.push((area, path, name));
            }
        }
        // Orden estable descendente por área.
        archivos.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

        for (_, path, name) in archivos {
            let (w_cm, h_cm) = match parse_size(&name) {
                Some(x) => x,
                None => {
                    let (pw, ph) = image::image_dimensions(&path)
                        .map_err(|e| format!("No se pudo leer {}: {e}", path.display()))?;
                    (pw as f64 * 2.54 / DPI, ph as f64 * 2.54 / DPI)
                }
            };
            imagenes.push(Item {
                path,
                w_cm,
                h_cm,
                id: name,
            });
        }
    }
    Ok(VecDeque::from(imagenes))
}

/// Puntaje de un hueco para una imagen de `w × h` (menor es mejor).
///
/// - 0: mejor ajuste por eje (el sobrante más pequeño en cualquiera de los ejes).
/// - 1: menor área desperdiciada (el hueco de área más parecida a la imagen).
/// - 2: Bottom-Left, igual que el notebook (`y * 10000 + x`).
pub fn puntaje(heuristica: u8, hueco: &Hole, w: i64, h: i64) -> f64 {
    match heuristica {
        0 => (hueco.w - w).abs().min((hueco.h - h).abs()) as f64,
        1 => (hueco.w * hueco.h - w * h) as f64,
        _ => (hueco.y * 10000 + hueco.x) as f64,
    }
}

/// Corta un hueco tras colocar un rectángulo `w × h` en su esquina superior
/// izquierda. Devuelve los huecos nuevos (0, 1 o 2).
pub fn cortar(hueco: &Hole, w: i64, h: i64) -> Vec<Hole> {
    let sobra_w = hueco.w - w;
    let sobra_h = hueco.h - h;
    let mut nuevos = Vec::with_capacity(2);
    if sobra_w > sobra_h {
        if sobra_w > 0 {
            nuevos.push(Hole {
                x: hueco.x + w,
                y: hueco.y,
                w: sobra_w,
                h: hueco.h,
            });
        }
        if sobra_h > 0 {
            nuevos.push(Hole {
                x: hueco.x,
                y: hueco.y + h,
                w,
                h: sobra_h,
            });
        }
    } else {
        if sobra_w > 0 {
            nuevos.push(Hole {
                x: hueco.x + w,
                y: hueco.y,
                w: sobra_w,
                h,
            });
        }
        if sobra_h > 0 {
            nuevos.push(Hole {
                x: hueco.x,
                y: hueco.y + h,
                w: hueco.w,
                h: sobra_h,
            });
        }
    }
    nuevos
}

/// Empaqueta una hoja. Devuelve lo colocado y los huecos que quedaron libres.
pub fn pack_one_plan(
    pendientes: &mut VecDeque<Item>,
    heuristica: u8,
) -> (Vec<Placement>, Vec<Hole>) {
    let items: Vec<Item> = pendientes.drain(..).collect();
    let mut huecos: Vec<Hole> = vec![Hole {
        x: 0,
        y: 0,
        w: A3_W as i64,
        h: A3_H as i64,
    }];
    let mut colocadas: Vec<Placement> = Vec::new();

    for img in items {
        let mut mejor_puntaje = f64::INFINITY;
        let mut mejor_idx: i64 = -1;
        let mut rotada = false;
        let mut mejor_dim = (0i64, 0i64);

        let opciones = [
            (cm_to_px(img.w_cm), cm_to_px(img.h_cm), false),
            (cm_to_px(img.h_cm), cm_to_px(img.w_cm), true),
        ];

        for (w_px, h_px, es_rotada) in opciones {
            for (i, hueco) in huecos.iter().enumerate() {
                if w_px <= hueco.w && h_px <= hueco.h {
                    let p = puntaje(heuristica, hueco, w_px, h_px);
                    if p < mejor_puntaje {
                        mejor_puntaje = p;
                        mejor_idx = i as i64;
                        rotada = es_rotada;
                        mejor_dim = (w_px, h_px);
                    }
                }
            }
        }

        if mejor_idx != -1 {
            let hueco = huecos.remove(mejor_idx as usize);
            let (w_px, h_px) = mejor_dim;
            colocadas.push(Placement {
                path: img.path,
                x: hueco.x,
                y: hueco.y,
                w: w_px,
                h: h_px,
                rotada,
            });

            huecos.extend(cortar(&hueco, w_px, h_px));
            huecos.sort_by_key(|h| h.w * h.h);
        } else {
            pendientes.push_back(img);
        }
    }

    // Huecos útiles (que aún pueden alojar algo) ordenados de mayor a menor,
    // para que la interfaz los muestre como espacios libres.
    huecos.retain(|h| h.w >= MIN_HOLE_PX && h.h >= MIN_HOLE_PX);
    huecos.sort_by(|a, b| (b.w * b.h).cmp(&(a.w * a.h)));

    (colocadas, huecos)
}

/// Reorganiza las imágenes ya colocadas en una hoja.
///
/// Conserva el tamaño y la orientación de cada imagen (no las amplía ni las
/// gira) y solo cambia su posición. Se procesan las más grandes primero para
/// reducir la fragmentación. Devuelve `None` si alguna no cabe en ningún
/// hueco, para no perder la distribución anterior.
pub fn repack_placements(
    placements: &[Placement],
    heuristica: u8,
) -> Option<(Vec<Placement>, Vec<Hole>)> {
    let mut items: Vec<Placement> = placements.to_vec();
    items.sort_by(|a, b| (b.w * b.h).cmp(&(a.w * a.h)));

    let mut huecos: Vec<Hole> = vec![Hole {
        x: 0,
        y: 0,
        w: A3_W as i64,
        h: A3_H as i64,
    }];
    let mut colocadas: Vec<Placement> = Vec::with_capacity(items.len());

    for item in items {
        let mut mejor_puntaje = f64::INFINITY;
        let mut mejor_idx: Option<usize> = None;
        for (i, hueco) in huecos.iter().enumerate() {
            if item.w <= hueco.w && item.h <= hueco.h {
                let p = puntaje(heuristica, hueco, item.w, item.h);
                if p < mejor_puntaje {
                    mejor_puntaje = p;
                    mejor_idx = Some(i);
                }
            }
        }

        let idx = mejor_idx?;
        let hueco = huecos.remove(idx);
        let (path, w, h, rotada) = (item.path, item.w, item.h, item.rotada);
        colocadas.push(Placement {
            path,
            x: hueco.x,
            y: hueco.y,
            w,
            h,
            rotada,
        });
        huecos.extend(cortar(&hueco, w, h));
        huecos.sort_by_key(|h| h.w * h.h);
    }

    huecos.retain(|h| h.w >= MIN_HOLE_PX && h.h >= MIN_HOLE_PX);
    huecos.sort_by(|a, b| (b.w * b.h).cmp(&(a.w * a.h)));
    Some((colocadas, huecos))
}

/// Compatibilidad: solo las colocaciones de una hoja.
pub fn pack_one(pendientes: &mut VecDeque<Item>) -> Vec<Placement> {
    pack_one_plan(pendientes, HEURISTICA).0
}

/// Genera una hoja blanca del tamaño A3.
pub fn blank_sheet() -> image::RgbImage {
    image::RgbImage::from_pixel(A3_W, A3_H, image::Rgb([255, 255, 255]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(x: i64, y: i64, w: i64, h: i64) -> Placement {
        Placement {
            path: std::path::PathBuf::from("x.jpg"),
            x,
            y,
            w,
            h,
            rotada: false,
        }
    }

    fn se_solapan(a: &Placement, b: &Placement) -> bool {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    }

    #[test]
    fn cortar_conserva_el_area() {
        let hueco = Hole {
            x: 0,
            y: 0,
            w: 1000,
            h: 800,
        };
        let nuevos = cortar(&hueco, 600, 400);
        let area: i64 = nuevos.iter().map(|h| h.w * h.h).sum();
        assert_eq!(area, 1000 * 800 - 600 * 400);
    }

    #[test]
    fn repack_conserva_tamano_y_no_solapa() {
        let original = vec![
            col(0, 0, 1200, 900),
            col(1200, 0, 800, 900),
            col(0, 900, 2000, 700),
            col(0, 1600, 700, 700),
            col(700, 1600, 900, 500),
        ];
        let area_original: i64 = original.iter().map(|p| p.w * p.h).sum();

        for h in 0..=2 {
            let (colocadas, _) = repack_placements(&original, h).expect("debe caber");
            assert_eq!(colocadas.len(), original.len());
            let area: i64 = colocadas.iter().map(|p| p.w * p.h).sum();
            assert_eq!(area, area_original, "heurística {h}");
            for (i, a) in colocadas.iter().enumerate() {
                assert!(a.x >= 0 && a.y >= 0);
                assert!(a.x + a.w <= A3_W as i64 && a.y + a.h <= A3_H as i64);
                for b in colocadas.iter().skip(i + 1) {
                    assert!(!se_solapan(a, b), "heurística {h}: se solapan");
                }
            }
        }
    }
}

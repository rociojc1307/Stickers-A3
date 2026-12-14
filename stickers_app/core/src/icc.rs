//! Gestión de color.
//!
//! La conversión final sRGB -> CMYK se hace con `moxcms`, el mismo motor que
//! usa el crate `image` (así que no agrega dependencias nuevas). Implementa la
//! LUT del perfil ICC con la misma interpolación que lcms/Pillow, lo que da
//! una precisión de ±1/255 frente a Photoshop.
//!
//! También convierte las imágenes de entrada desde su perfil incrustado
//! (Adobe RGB, Display P3, etc.) a sRGB antes de escalarlas, para que no haya
//! sorpresas de color.

use std::sync::Arc;

use moxcms::{
    ColorProfile, DataColorSpace, Layout, ProfileText, RenderingIntent, Transform8BitExecutor,
    TransformOptions,
};
use rayon::prelude::*;

/// Perfil de salida CMYK listo para convertir buffers RGB.
pub struct SalidaCmyk {
    icc: Vec<u8>,
    nombre: String,
    transform: Arc<Transform8BitExecutor>,
}

impl SalidaCmyk {
    /// Prepara la conversión sRGB -> perfil CMYK. `intencion` 0 = perceptual.
    pub fn desde_icc(icc: &[u8], nombre: &str) -> Result<Self, String> {
        let destino =
            ColorProfile::new_from_slice(icc).map_err(|e| format!("Perfil CMYK inválido: {e}"))?;
        if destino.color_space != DataColorSpace::Cmyk {
            return Err("El perfil de salida no es CMYK.".into());
        }
        let origen = ColorProfile::new_srgb();

        let mut opciones = TransformOptions::default();
        opciones.rendering_intent = RenderingIntent::Perceptual;

        // CMYK se transporta en 4 canales, igual que RGBA (sin alfa).
        let transform = origen
            .create_transform_8bit(Layout::Rgb, &destino, Layout::Rgba, opciones)
            .map_err(|e| format!("No se pudo preparar la conversión CMYK: {e}"))?;

        Ok(Self {
            icc: icc.to_vec(),
            nombre: nombre.to_string(),
            transform,
        })
    }

    pub fn icc(&self) -> &[u8] {
        &self.icc
    }

    pub fn nombre(&self) -> &str {
        &self.nombre
    }

    /// Convierte un buffer RGB (8 bits, 3 canales) a CMYK (8 bits, 4 canales).
    /// Reparte las filas entre los núcleos.
    pub fn rgb_a_cmyk(&self, rgb: &[u8], ancho: u32, alto: u32) -> Result<Vec<u8>, String> {
        let w = ancho as usize;
        let h = alto as usize;
        if rgb.len() != w * h * 3 {
            return Err("Buffer RGB de tamaño incorrecto.".into());
        }
        let mut out = vec![0u8; w * h * 4];
        out.par_chunks_mut(w * 4)
            .enumerate()
            .try_for_each(|(y, dst)| {
                let src = &rgb[y * w * 3..(y + 1) * w * 3];
                self.transform
                    .transform(src, dst)
                    .map_err(|e| e.to_string())
            })?;
        Ok(out)
    }

    /// Convierte un único color (para pruebas o muestras de la interfaz).
    pub fn un_pixel(&self, r: u8, g: u8, b: u8) -> Result<[u8; 4], String> {
        let mut dst = [0u8; 4];
        self.transform
            .transform(&[r, g, b], &mut dst)
            .map_err(|e| e.to_string())?;
        Ok(dst)
    }
}

/// Convierte un buffer CMYK (8 bits, 4 canales, 0 = sin tinta) a sRGB usando
/// el perfil ICC de origen.
///
/// Se usa para las previsualizaciones de hojas ya exportadas: así el color que
/// se ve en pantalla es el mismo que se obtiene al imprimir, en vez de una
/// conversión CMYK→RGB genérica.
pub fn cmyk_a_srgb(
    cmyk: &[u8],
    ancho: u32,
    alto: u32,
    icc_origen: &[u8],
) -> Result<Vec<u8>, String> {
    let w = ancho as usize;
    let h = alto as usize;
    if cmyk.len() != w * h * 4 {
        return Err("Buffer CMYK de tamaño incorrecto.".into());
    }

    let origen = ColorProfile::new_from_slice(icc_origen)
        .map_err(|e| format!("Perfil CMYK incrustado inválido: {e}"))?;
    if origen.color_space != DataColorSpace::Cmyk {
        return Err("El perfil incrustado no es CMYK.".into());
    }
    let destino = ColorProfile::new_srgb();

    let mut opciones = TransformOptions::default();
    opciones.rendering_intent = RenderingIntent::Perceptual;

    // Un CMYK de 8 bits ocupa 4 canales, igual que RGBA (sin alfa).
    let transform = origen
        .create_transform_8bit(Layout::Rgba, &destino, Layout::Rgb, opciones)
        .map_err(|e| format!("No se pudo preparar la vista previa: {e}"))?;

    let mut out = vec![0u8; w * h * 3];
    out.par_chunks_mut(w * 3)
        .enumerate()
        .try_for_each(|(y, dst)| {
            let src = &cmyk[y * w * 4..(y + 1) * w * 4];
            transform
                .transform(src, dst)
                .map_err(|e| format!("No se pudo convertir la vista previa: {e}"))
        })?;
    Ok(out)
}

/// Convierte un buffer RGB desde el perfil incrustado `icc` a sRGB.
///
/// Devuelve `true` si convirtió. Si el perfil no es RGB (por ejemplo CMYK),
/// lo deja intacto: la imagen ya vino decodificada a RGB por el lector.
pub fn a_srgb(rgb: &mut [u8], icc: &[u8]) -> Result<bool, String> {
    let origen = match ColorProfile::new_from_slice(icc) {
        Ok(p) => p,
        Err(_) => return Ok(false), // perfil dañado: mejor no tocarlo
    };
    if origen.color_space != DataColorSpace::Rgb {
        return Ok(false);
    }
    let destino = ColorProfile::new_srgb();
    let transform = origen
        .create_transform_8bit(
            Layout::Rgb,
            &destino,
            Layout::Rgb,
            TransformOptions::default(),
        )
        .map_err(|e| format!("Perfil de entrada incompatible: {e}"))?;

    let mut out = vec![0u8; rgb.len()];
    transform
        .transform(rgb, &mut out)
        .map_err(|e| format!("No se pudo convertir el color de entrada: {e}"))?;
    rgb.copy_from_slice(&out);
    Ok(true)
}

fn texto_perfil(t: &ProfileText) -> String {
    match t {
        ProfileText::PlainString(s) => s.clone(),
        ProfileText::Description(d) => {
            if !d.unicode_string.is_empty() {
                d.unicode_string.clone()
            } else {
                d.ascii_string.clone()
            }
        }
        ProfileText::Localizable(v) => v
            .iter()
            .find(|l| !l.value.is_empty())
            .map(|l| l.value.clone())
            .unwrap_or_default(),
    }
}

/// Descripción legible del perfil CMYK (para la interfaz).
pub fn nombre_perfil(icc: &[u8]) -> String {
    ColorProfile::new_from_slice(icc)
        .ok()
        .and_then(|p| p.description.as_ref().map(texto_perfil))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Perfil CMYK".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CMYK_ICC;

    #[test]
    fn blanco_es_sin_tinta() {
        let p = SalidaCmyk::desde_icc(CMYK_ICC, "ISO Coated v2").unwrap();
        assert_eq!(p.un_pixel(255, 255, 255).unwrap(), [0, 0, 0, 0]);
    }

    #[test]
    fn negro_usa_k() {
        let p = SalidaCmyk::desde_icc(CMYK_ICC, "ISO Coated v2").unwrap();
        let c = p.un_pixel(0, 0, 0).unwrap();
        assert!(c[3] > 200);
    }
}

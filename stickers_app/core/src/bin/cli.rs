//! CLI de pruebas: mismo flujo que la app.
//!
//!   cargo run -p stickers-core --bin stickers-cli -- <origen> <organizados> <salida>
//!
//! Sin argumentos usa las carpetas del notebook.

use std::path::PathBuf;
use std::time::Instant;

use stickers_core::{pipeline, HEURISTICA};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let origen = PathBuf::from(
        args.get(0)
            .cloned()
            .unwrap_or_else(|| "no_organizados".into()),
    );
    let organizados = PathBuf::from(
        args.get(1)
            .cloned()
            .unwrap_or_else(|| "stickers_organizados".into()),
    );
    let salida = PathBuf::from(
        args.get(2)
            .cloned()
            .unwrap_or_else(|| "mis_hojas_a3".into()),
    );
    let heuristica = args
        .get(3)
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(HEURISTICA);

    println!("Origen:     {}", origen.display());
    println!("Stickers:   {}", organizados.display());
    println!("Hojas A3:   {}", salida.display());
    println!("Heurística: {heuristica}");

    let inicio = Instant::now();
    let mut ultimo = String::new();
    let mut cb = |p: pipeline::Progreso| {
        let linea = format!("[{}] {}/{} {}", p.etapa, p.actual, p.total, p.mensaje);
        if linea != ultimo {
            println!("{linea}");
            ultimo = linea;
        }
    };

    match pipeline::ejecutar(&origen, &organizados, &salida, heuristica, &mut cb) {
        Ok(r) => {
            println!(
                "\nListo en {:.1}s: {} stickers, {} hojas, {} imágenes colocadas.",
                inicio.elapsed().as_secs_f64(),
                r.stickers,
                r.hojas,
                r.colocadas
            );
            for h in pipeline::listar_hojas(&salida) {
                let size = std::fs::metadata(&h).map(|m| m.len()).unwrap_or(0);
                println!("  {} ({:.1} MB)", h.display(), size as f64 / 1_048_576.0);
            }
        }
        Err(e) => {
            eprintln!("\nError: {e}");
            std::process::exit(1);
        }
    }
}

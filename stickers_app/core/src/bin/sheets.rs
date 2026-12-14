//! Genera solo las hojas A3 desde una carpeta ya organizada.
//!
//!   cargo run --release -p stickers-core --bin sheets -- <organizados> <salida>

use std::path::PathBuf;
use std::time::Instant;

use stickers_core::{pipeline, HEURISTICA};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let organizados = PathBuf::from(
        args.get(0)
            .cloned()
            .unwrap_or_else(|| "stickers_organizados".into()),
    );
    let salida = PathBuf::from(
        args.get(1)
            .cloned()
            .unwrap_or_else(|| "mis_hojas_a3".into()),
    );
    let heuristica = args
        .get(2)
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(HEURISTICA);

    let inicio = Instant::now();
    let mut cb = |p: pipeline::Progreso| println!("[{}] {}", p.etapa, p.mensaje);
    match pipeline::crear_hojas(&organizados, &salida, heuristica, &mut cb) {
        Ok(r) => println!(
            "Listo en {:.1}s: {} hojas, {} imágenes.",
            inicio.elapsed().as_secs_f64(),
            r.hojas,
            r.colocadas
        ),
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    }
}

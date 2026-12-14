//! Imprime el plan de empaquetado sin generar imágenes (para comparar con Python).
//!
//!   cargo run -p stickers-core --bin stickers-plan -- <stickers_organizados>

use std::collections::VecDeque;
use std::path::PathBuf;

use stickers_core::{pack, HEURISTICA};

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().unwrap_or_else(|| "stickers_organizados".into()));
    let heuristica = args
        .next()
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(HEURISTICA);
    let mut pendientes: VecDeque<pack::Item> = match pack::load_items(&root) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    println!("total\t{}", pendientes.len());
    let mut hoja = 1usize;
    while !pendientes.is_empty() {
        let colocadas = pack::pack_one_plan(&mut pendientes, heuristica).0;
        if colocadas.is_empty() {
            eprintln!("no caben {} imágenes", pendientes.len());
            break;
        }
        for c in &colocadas {
            println!(
                "hoja{}\t{}\t{}\t{}\t{}\t{}\t{}",
                hoja,
                c.path.to_string_lossy(),
                c.x,
                c.y,
                c.w,
                c.h,
                c.rotada
            );
        }
        hoja += 1;
    }
}

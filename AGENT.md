# AGENT.md

Guía para agentes que trabajen en este repositorio. El código de la app vive en
`stickers_app/`; en la raíz están los datos de ejemplo y el notebook original.

## Qué es

App de escritorio **Rust + Tauri 2** que replica el flujo de `rocio.ipynb`:

1. **Recortar** (nuevo): recibe stickers en crudo, estima el color del fondo a
   partir del borde de la foto, hace transparente el fondo conectado con el
   borde y deja un borde blanco configurable (por defecto 4 mm) alrededor del
   motivo detectado.
2. Reescala las imágenes de `no_organizados/<cm>/` a ese tamaño en cm, a 300 dpi,
   les quita el fondo blanco y recorta los márgenes transparentes.
3. Las empaqueta en hojas **A3 (3508 × 4961 px)** con heurística Bottom-Left (o
   las otras dos variantes).
4. Compone los stickers sobre papel blanco y exporta solo la hoja final a
   **CMYK** con el perfil **ISO Coated v2 (ECI)** (JPEG 4:4:4 con ICC, XMP y
   300 dpi).
5. También genera **pines circulares** (PNG con transparencia + JPEG CMYK).

## Estructura

```
stickers_app/
├── core/src/
│   ├── lib.rs          # constantes (DPI, A3, heurística), fmt_cm/cm_to_px
│   ├── pipeline.rs     # decodificar, alfa/ICC, organizar, render_sheet, previews
│   ├── pack.rs         # parse_size, sticker_name, empaquetado por huecos
│   ├── pines.rs        # recorte circular, borde de 6 mm y exportación
│   ├── recortar.rs     # color de fondo, flood fill, borde blanco
│   ├── icc.rs          # sRGB -> CMYK con moxcms y el perfil ECI
│   ├── jpeg_cmyk.rs    # codificador JPEG CMYK propio (ICC/XMP/DPI)
│   └── bin/            # cli.rs, sheets.rs, plan.rs (CLIs del core)
├── src-tauri/src/lib.rs # comandos Tauri, manifiesto de sesión, previews
├── src/                # UI sin framework: index.html, main.js, styles.css
└── README.md           # documentación de usuario y del formato de salida
```

Datos en la raíz del repo:

- `no_organizados/<cm>/`: imágenes de entrada.
- `stickers_organizados/<cm>/WxH_n.png`: intermedios generados.
- `mis_hojas_a3/`: hojas finales, previews y `stickers_sesion.json`.
- `pines/` (o la carpeta elegida): fotos por tamaño, resultados y pendientes.
- `ISOcoated_v2_eci.icc`: perfil CMYK usado por la app.
- `rocio.ipynb`: implementación de referencia en Python; no romper la paridad.

## Comandos

```bash
cd stickers_app

# Pruebas (siempre antes de terminar)
cargo test -p stickers-core -p stickers-app
cargo fmt --all
cargo fmt --all -- --check

# App de escritorio
cargo run --release -p stickers-app

# Flujo completo por CLI (origen, organizados, salida, heurística 0/1/2)
cargo run -q -p stickers-core --bin stickers-cli -- \
  ../no_organizados /tmp/org /tmp/hojas 2

# Solo empaquetar una carpeta ya organizada
cargo run -q -p stickers-core --bin sheets -- ../stickers_organizados /tmp/hojas 2
```

## Invariantes importantes

- **Los stickers intermedios son PNG RGBA**, no JPEG. Se guardan en sRGB con
  ICC y 300 dpi (`pipeline::save_png_rgba`). No los aplanes sobre blanco: la
  transparencia es parte del resultado.
- El blanco del fondo se elimina solo si está conectado con el borde (o con
  transparencia ya existente), para no perforar blancos del dibujo. Después se
  recortan los márgenes transparentes: el empaquetador reserva solo el área
  visible.
- El escalado RGBA usa **alfa premultiplicado** para no contaminar los bordes.
- La hoja se dibuja sobre lienzo blanco RGB y se **compone con alfa**; la
  transparencia deja ver el papel. Solo la hoja final pasa a CMYK.
- **Recortar (nuevo)**: recorrido **foto a foto**. Para cada imagen se generan
  varias propuestas (borde por contorno, marco rectangular, solo el sticker,
  fondo global y, si el fondo es claro, blanco puro y fondo claro agresivo);
  la UI las muestra todas y el usuario elige la mejor o pulsa «Quedó mal» para
  mover la foto original a `para_hacer_a_mano/<subcarpeta>` y retocarla a mano.
  El orden es natural por ruta relativa y cada recorte se guarda en su
  subcarpeta de origen (`<stem>_recortado.png`).
  - Estima el color del fondo con la mediana del anillo exterior de la foto y
    aplica un flood fill desde el borde (4 vecinos) para volver transparente
    solo el fondo conectado; los blancos encerrados dentro del dibujo se
    conservan.
  - La tolerancia de color depende del slider (5–50 → 10–100 de distancia RGB):
    más alto = más agresivo quitando fondo.
  - Se eliminan las islas de motivo menores de 0,03 % del área (ruido/polvo).
  - El borde blanco de N mm se pinta siguiendo el contorno del motivo con una
    distancia chamfer 3-4 (sin bucles de morfología).
  - Se recorta la imagen al área visible y se guarda como PNG RGBA sRGB 300 dpi.
  - Parámetros ajustables en UI: tolerancia (5–50, default 15) y borde (0–10 mm,
    default 4); «Aplicar ajustes» recalcula las propuestas de la foto actual.
- **Icono de la app**: SVG fuente en `assets/icon.svg` (hoja A3 con stickers CMYK + marcas de corte + panel lateral con iconos de las 3 funciones: tijeras Recortar, hoja Hojas A3, círculo Pines). Se exporta a PNG/ICO en `src-tauri/icons/` con `convert` (ImageMagick).
- Nombres de intermedios: `WxH_n.png` con los cm redondeados a un decimal. Al
  regenerar se borran solo esos intermedios (JPG/PNG viejos con ese patrón),
  nunca otros archivos de la carpeta.
- La UI arranca **siempre** en las tres carpetas por defecto
  (`no_organizados`, `stickers_organizados`, `mis_hojas_a3`) calculadas por
  `carpetas_sugeridas`; no se recuerdan rutas entre ejecuciones. Los diálogos
  de «Elegir…» se abren en la carpeta que muestra su campo.
- **Pestañas principales**: tres tabs en la barra superior — **Recortar**,
  **Hojas A3**, **Pines** — para separar flujos. Cada tab tiene su propio
  panel, barra de progreso y estado. El listener de progreso reacciona a
  `etapa: "recortar"`.
- Antes de generar se llama a `contar_imagenes`; si devuelve 0, la UI muestra
  «No hay ninguna imagen» y no limpia la sesión, no crea carpetas ni deja la
  barra animada. El comando `generar` repite la comprobación como red de
  seguridad y devuelve `pipeline::SIN_IMAGENES`.
- Respetar DPI = 300, A3 = 3508 × 4961 y el perfil ICC tal como están; cambiarlos
  altera los tamaños físicos y los colores de impresión.

## Consejos

- No añadir dependencias sin necesidad: el objetivo es no usar ImageMagick,
  Pillow, lcms ni Node en tiempo de ejecución.
- `load_rgb` aplana sobre blanco y se usa para pines y previews; `load_rgba`
  conserva la transparencia y se usa para stickers y composición de hojas.
- Hay pruebas de extremo a extremo en `pipeline.rs` y `pines.rs`; úsalas como
  referencia del comportamiento esperado.

# Stickers A3 — app de escritorio

App de escritorio en **Rust + Tauri** que replica el flujo del notebook
`rocio.ipynb`:

1. **Recortar** (nuevo): recibe stickers en crudo, estima el fondo por color y
   lo hace transparente. Para cada foto genera varias propuestas con borde
   blanco configurable (por defecto 4 mm) y las muestra una a una para elegir
   la mejor; «Quedó mal» mueve la foto original a `para_hacer_a_mano/…` para
   retocarla a mano.
2. Reescala las imágenes de `no_organizados/<cm>/…` a ese ancho/alto en cm,
   a 300 dpi, les quita el fondo blanco y recorta los márgenes transparentes.
   El resultado se guarda como **PNG con transparencia**.
3. Las empaqueta en hojas **A3 (3508 × 4961 px)** con la misma heurística
   Bottom-Left y el mismo corte por el eje más corto del notebook.
4. Pega cada sticker transparente sobre **fondo blanco** (la transparencia deja
   ver el papel, no se pega ningún cuadrado blanco).
5. Convierte solo la hoja final de **sRGB → CMYK** con el perfil
   **ISO Coated v2 (ECI)** y la guarda como JPEG con ICC, XMP y 300 dpi.

No usa ImageMagick, Pillow, lcms ni Node. La decodificación, el escalado, el
empaquetado, la conversión de color y el codificador JPEG están en Rust.

## Funciones de la interfaz

La app está organizada en **tres pestañas principales** (barra superior):
- **Recortar** → limpieza de fondo + borde blanco de stickers en crudo
- **Hojas A3** → escalado, empaquetado y exportación CMYK
- **Pines** → pines circulares con borde de 6 mm

Cada pestaña tiene su propio panel, barra de progreso y estado.

- **Carpetas por defecto al arrancar**: los campos de origen, stickers
  escalados y hojas A3 siempre se rellenan con las rutas sugeridas
  (`no_organizados`, `stickers_organizados` y `mis_hojas_a3`); no se recuerdan
  las rutas de la sesión anterior. Los selectores «Elegir…» se abren en la
  carpeta que muestra cada campo.
- **Recortar**: tolerancia de fondo ajustable (slider 5–50) y borde blanco en
  mm (slider 0–10, default 4 mm). Recorre las fotos en orden natural y, para
  cada una, muestra todas las propuestas (contorno, marco rectangular, solo el
  sticker, fondo global y, con fondos claros, blanco puro y fondo claro
  agresivo) para elegir una, moverla a `para_hacer_a_mano` con «Quedó mal» o
  recalcular con «Aplicar ajustes».
- **Sin imágenes no se genera nada**: al pulsar Generar se comprueba antes la
  carpeta de origen; si no hay imágenes muestra «No hay ninguna imagen» y no
  crea carpetas ni deja la barra de progreso animada.
- **Vista previa** de cada hoja generada (miniatura y vista grande).
- **Edición**: al abrir una hoja se listan sus espacios libres (solo los de al
  menos 0,5 cm por lado, para no ofrecer rendijas inútiles); al pulsar uno se
  elige una imagen y se coloca ahí. También se pueden quitar imágenes.
- **Reorganizar hoja**: vuelve a colocar las mismas imágenes con otra
  heurística, sin cambiar sus tamaños ni su orientación. Si alguna no cabe, se
  conserva la distribución anterior.
- **Selector de heurística** en la generación y en el editor:
  - `Mejor ajuste por eje`: elige el hueco con el sobrante más pequeño.
  - `Menor área desperdiciada`: elige el hueco de área más parecida.
  - `Bottom-Left`: la heurística del notebook (valor por defecto).
- **Abrir empaquetada…**: carga una carpeta de hojas ya generada sin volver a
  generarla. Si tiene el archivo de sesión se puede seguir editando. Si no lo
  tiene pero al lado está `stickers_organizados`, la app reconstruye los planes
  y también permite editar; solo si no encuentra esa carpeta se abre en **modo
  solo vista previa**.
- **Pines circulares**: recorta en círculo las fotos de las subcarpetas de
  tamaño (`3.2`, `4.4`, `5.8` cm) y, por defecto, añade **6 mm de margen por
  lado** para el doblez de la máquina; el borde se puede desmarcar para dejar
  el pin del tamaño justo. Guarda un **PNG** en sRGB (con el disco de papel
  blanco y las esquinas transparentes) y un **JPEG CMYK** (ISO Coated v2) con
  fondo negro y borde blanco, ambos a 300 dpi y con el mismo escalado Lanczos3.
  En la interfaz aparecen dos pestañas: **Hechos** y **Pendientes**.
  Las fotos que habría que ampliar se mueven a `pendientes/<tamaño>` para no
  perder nitidez.
- Cada edición **reexporta esa hoja** en CMYK con el perfil y los metadatos.
- Solo se muestra la generación o la carpeta abierta actualmente: al volver a
  generar se limpia la sesión anterior.
- La app lee el **perfil ICC incrustado** en las imágenes de origen (Adobe RGB,
  Display P3, sRGB…) y las convierte a sRGB antes de escalarlas. Las imágenes
  de origen deben estar en RGB (JPG/PNG); un CMYK de origen se decodifica a RGB
  con la conversión estándar del decodificador.
- Los stickers intermedios se guardan en **PNG RGBA** de alta calidad (sRGB,
  300 dpi, con perfil ICC y transparencia) y las hojas finales en **JPEG
  4:4:4**, sin submuestreo de color (esto elimina el aspecto borroso).

## Estructura

```
stickers_app/
├── Cargo.toml              # workspace
├── core/                   # lógica de imágenes (sin interfaz)
│   ├── assets/
│   │   ├── ISOcoated_v2_eci.icc
│   │   └── srgb.icc
│   └── src/
│       ├── icc.rs          # color: perfiles de entrada y sRGB → CMYK
│       ├── jpeg_cmyk.rs    # codificador JPEG CMYK/RGB 8 bits + metadatos
│       ├── pack.rs         # empaquetado A3 idéntico al notebook
│       ├── pines.rs        # fotos por tamaño → pines circulares con borde
│       ├── pipeline.rs     # organizar, hojas, planes, previews y edición
│       └── bin/
│           ├── cli.rs      # flujo completo por línea de comandos
│           ├── sheets.rs   # solo hojas desde una carpeta organizada
│           └── plan.rs     # imprime el plan de empaquetado
├── src/                    # interfaz (HTML/CSS/JS, sin build de Node)
└── src-tauri/              # ventana, estado de sesión y comandos Tauri
```

## Dependencias

El núcleo de imágenes (`core`) usa solo seis crates directos:

| Crate | Para qué |
| --- | --- |
| `image` | decodificar JPG/PNG y escalar con Lanczos3 |
| `moxcms` | conversión de color ICC (ya venía dentro de `image`) |
| `png` | escribir los stickers intermedios y los pines con ICC, 300 dpi y transparencia (ya venía dentro de `image`) |
| `rayon` | paralelizar escalado y conversión CMYK |
| `serde` | serializar los planes de las hojas |
| `zune-jpeg` | decodificar el CMYK de las hojas al abrirlas (ya venía dentro de `image`) |

`moxcms` es el mismo motor que usa `image` para color, `zune-jpeg` es el
decodificador que usa `image` para JPEG y `png` su codificador PNG; no agregan
dependencias nuevas al árbol: solo se declaran para acceder a funciones que
`image` no expone (perfil ICC y resolución física en el PNG).

## Requisitos

- Rust stable.
- Linux: paquetes de Tauri v2

  ```bash
  sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file \
    libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev
  ```

- Para generar instaladores:

  ```bash
  cargo install tauri-cli --version "^2"
  ```

## Uso

### App de escritorio

```bash
cd stickers_app
cargo run --release -p stickers-app
```

o, con el CLI de Tauri:

```bash
cargo tauri dev          # desarrollo
cargo tauri build        # binario + paquete .deb/.AppImage
```

En la ventana eliges tres carpetas:

| Campo | Ejemplo |
| --- | --- |
| Imágenes originales | `~/Escritorio/stickers/no_organizados` |
| Stickers escalados | `~/Escritorio/stickers/stickers_organizados` |
| Hojas A3 finales | `~/Escritorio/stickers/mis_hojas_a3` |

Las subcarpetas de origen **deben llamarse solo con el número de cm** (`3`,
`4`, `5`, `6`, …). El nombre del archivo no importa: la app calcula el tamaño
igual que el notebook.

El selector de heurística afecta a cómo se colocan los stickers en cada hoja.
El valor por defecto (`Bottom-Left`) es el del notebook. Después de generar,
puedes abrir una hoja y usar **Reorganizar hoja** para probar otra heurística
sobre las mismas imágenes; **Abrir empaquetada…** carga una carpeta ya
generada sin rehacer el trabajo.

### Pines circulares

En la misma ventana hay una sección **Pines circulares** que apunta a
`~/Escritorio/stickers/pines` (la crea si no existe) y espera una subcarpeta
por tamaño, con el diámetro visible en cm:

```text
pines/
├── 3.2/   fotos para pines de 32 mm
├── 4.4/   fotos para pines de 44 mm
└── 5.8/   fotos para pines de 58 mm
```

Si la carpeta no tiene ninguna subcarpeta, se crean `3.2`, `4.4` y `5.8`
vacías. Cada foto se recorta en el cuadrado central y se ajusta al círculo del
tamaño de su carpeta:

1. La foto ocupa el diámetro visible (3,2, 4,4 o 5,8 cm).
2. Por defecto se añaden **6 mm de margen por cada lado** (12 mm en total)
   **por fuera** del círculo, sin quitar espacio a la imagen. Es la medida
   estándar de las máquinas de pines: papel de 44, 56 y 70 mm para aros de 32,
   44 y 58 mm, respectivamente. El borde se puede desmarcar en la interfaz para
   dejar el pin del tamaño justo.
3. Se generan **dos archivos por pin**:
   - **PNG** de 8 bits con ICC sRGB, **esquinas transparentes** y el disco de
     papel **blanco** de 6 mm alrededor de la foto. Así el borde blanco se ve
     sobre cualquier fondo.
   - **JPEG CMYK** de 8 bits con perfil **ISO Coated v2 (ECI)**, XMP y 300 dpi.
     Como el JPEG no admite transparencia, lleva **fondo negro**, el disco de
     papel **blanco** y la foto en el centro; así se distingue el borde al
     cortar.
4. Con borde, ambos miden el diámetro + 1,2 cm: **4,4 × 4,4 cm** (520 × 520 px),
   **5,6 × 5,6 cm** (661 × 661 px) o **7 × 7 cm** (827 × 827 px), a 300 dpi.
   Sin borde miden el diámetro exacto: **3,2**, **4,4** o **5,8 cm**.
5. Si la foto tendría que ampliarse para llegar al diámetro de su carpeta, no
   se toca: el original se mueve a `pendientes/<tamaño>`.

Salidas: `pines_circulares/<tamaño>/pin_001_<nombre>.png` y
`pines_circulares/<tamaño>/pin_001_<nombre>.jpg`; si hay fotos pequeñas,
`pendientes/<tamaño>/<nombre original>`. Al terminar, la ventana muestra una
pestaña **Hechos** con los pines agrupados por tamaño y otra **Pendientes** con
las fotos apartadas.

### Línea de comandos

```bash
cargo run --release -p stickers-core --bin stickers-cli -- \
  ../no_organizados ../stickers_organizados ../mis_hojas_a3 [heurística]
```

El cuarto argumento es opcional: `0` mejor ajuste por eje, `1` menor área
desperdiciada y `2` Bottom-Left (por defecto).

Solo hojas (sin volver a escalar):

```bash
cargo run --release -p stickers-core --bin sheets -- \
  ../stickers_organizados ../mis_hojas_a3 [heurística]
```

## Salida

- `stickers_organizados/<cm>/WxH_n.png` con cada sticker recortado, en sRGB,
  RGBA, 300 dpi y con fondo transparente.
- `mis_hojas_a3/hoja_1.jpg`, `hoja_2.jpg`, …
- `mis_hojas_a3/previews/hoja_1.jpg`, … con las miniaturas RGB.
- `mis_hojas_a3/stickers_sesion.json` con los planes, la heurística y los
  espacios libres, para poder reabrir y editar la carpeta.
- Modo CMYK, 8 bits por canal, 3508 × 4961 px, 300 dpi.
- Perfil **ISO Coated v2 (ECI)** incrustado en cada JPEG (APP2).
- Metadatos **XMP**: perfil, tamaño, resolución y herramienta (APP1).
- Fondo blanco → en CMYK queda `(0, 0, 0, 0)` (sin tinta).
- JPEG **4:4:4** (sin submuestreo de croma).
- `pines_circulares/<tamaño>/pin_001_…png` con el pin en sRGB y 300 dpi: disco
  de papel blanco de 6 mm y esquinas transparentes.
- `pines_circulares/<tamaño>/pin_001_…jpg` con el pin en CMYK (ISO Coated v2),
  fondo negro, ICC, XMP y 300 dpi, listo para imprimir.
- `pendientes/<tamaño>/` con las fotos que habría que ampliar para hacer el
  pin.

## Precisión de color

- La conversión sRGB → CMYK usa la LUT del propio perfil con la intención
  perceptual, igual que Pillow/ImageCms con `renderingIntent=0`.
- La hoja se comparó contra la salida exacta del notebook (Pillow) partiendo
  de los mismos píxeles RGB: la diferencia media es **0,46–0,49/255**, la
  máxima 16 y ningún píxel supera ±10. El color y el codificador de la hoja
  coinciden con Pillow.
- En el flujo completo los stickers intermedios ya no se recodifican con
  pérdida: se guardan como PNG RGBA y solo la hoja final pasa a CMYK.
- El blanco se mapea exactamente a `(0, 0, 0, 0)`.
- El codificador JPEG CMYK usa la convención Adobe (datos invertidos +
  APP14 transform=0), APP0 JFIF con 300 dpi y el ICC en APP2.

## Notas técnicas

- **JPEG no admite 16 bits por canal** en el estándar (8 bits, con una variante
  rara de 12). La salida es CMYK de 8 bits, igual que Pillow/libjpeg. Para
  16 bits haría falta TIFF/PNG/JPEG XL/JPEG 2000.
- Los stickers intermedios se guardan en sRGB y solo la hoja final se convierte
  a CMYK: una única conversión, sin dobles pasos.
- El blanco del fondo se elimina solo si está conectado con el borde de la
  imagen, así no se perforan los blancos que forman parte del dibujo. Después
  se recortan los márgenes transparentes: el hueco que reserva el empaquetador
  es el del sticker visible, no un cuadrado vacío.
- El escalado de los stickers con transparencia usa alfa premultiplicado para
  que los bordes no se contaminen con el color de los píxeles transparentes.
- La imagen de entrada nunca se amplía al agregarla a un hueco: se coloca a su
  tamaño nativo o más pequeña, para no introducir blur.
- El escalado usa Lanczos3 y las previsualizaciones se generan desde el mismo
  render RGB, no desde el JPEG CMYK. Al abrir una carpeta antigua sin
  previsualizaciones, la hoja CMYK se decodifica con sus tintas y se convierte
  a sRGB con el perfil ICC incrustado (no con una conversión genérica).
- Los selectores de carpetas e imágenes se abren de forma asíncrona: el diálogo
  nativo necesita el bucle de eventos de la ventana y bloquearlo congelaba la
  app al pulsar «Elegir…» o un espacio libre.

## Resultado con los datos del notebook

Con las 122 imágenes de `no_organizados` genera **3 hojas** con **38, 61 y 23**
imágenes. En esta máquina el flujo completo tarda unos **32 s** en release
(reescalar y recodificar los 122 stickers incluidos); regenerar solo las hojas
desde la carpeta ya organizada tarda unos **8 s**.

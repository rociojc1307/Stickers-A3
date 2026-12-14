const $ = (id) => document.getElementById(id);
const tauri = window.__TAURI__;
const invoke = tauri?.core?.invoke;
const listen = tauri?.event?.listen;

const campos = ["origen", "organizados", "salida"];
const camposRecortar = ["recortar-origen", "recortar-salida"];

let ocupado = false;
let eligiendo = false;
let ultimaSalida = "";
let reloj = null;
let inicio = 0;

/** Planes de la sesión actual: { indice, placements, huecos }. */
let planes = [];
/** Hoja abierta en el editor (1-based) o null. */
let hojaActiva = null;
/** `false` cuando la carpeta se abrió sin manifiesto (solo vista previa). */
let editable = true;
/** Heurística con la que se empaquetó/abrió la sesión actual. */
let heuristicaActual = 2;
/** Object URLs de las previsualizaciones, por índice de hoja. */
const previews = new Map();

/** Pestañas de pines: grupos por tamaño y miniaturas ya descargadas. */
let pinesGrupos = [];
let tabPines = "hechos";
let observadorPines = null;
const miniaturasPines = new Map();

/** Pestaña principal activa. */
let tabPrincipal = "hojas";

function textoError(e) {
  if (!e) return "Error desconocido";
  if (typeof e === "string") return e;
  return e.message || JSON.stringify(e);
}

function setStatus(texto, tipo = "") {
  const el = $("status");
  if (el) {
    el.className = "status" + (tipo ? " " + tipo : "");
    $("status-texto").textContent = texto;
  }
}

function setStatusRecortar(texto, tipo = "") {
  const el = $("recortar-status");
  if (el) {
    el.className = "status" + (tipo ? " " + tipo : "");
    $("recortar-status-texto").textContent = texto;
  }
}

function agregarLog(linea) {
  const pre = $("log");
  pre.textContent += linea + "\n";
  const lineas = pre.textContent.split("\n");
  if (lineas.length > 400) pre.textContent = lineas.slice(-400).join("\n");
  pre.scrollTop = pre.scrollHeight;
}

function iniciarReloj() {
  inicio = performance.now();
  clearInterval(reloj);
  $("reloj").textContent = "0.0 s";
  reloj = setInterval(() => {
    $("reloj").textContent = ((performance.now() - inicio) / 1000).toFixed(1) + " s";
  }, 100);
}

function iniciarRelojRecortar() {
  inicio = performance.now();
  clearInterval(reloj);
  $("recortar-reloj").textContent = "0.0 s";
  reloj = setInterval(() => {
    $("recortar-reloj").textContent = ((performance.now() - inicio) / 1000).toFixed(1) + " s";
  }, 100);
}

function pararReloj() {
  clearInterval(reloj);
  reloj = null;
}

function ponerBarra(fraccion) {
  const bar = $("barra");
  if (bar) {
    bar.classList.remove("indeterminate");
    bar.style.width = Math.max(0, Math.min(100, fraccion * 100)).toFixed(1) + "%";
  }
}

function ponerBarraRecortar(fraccion) {
  const bar = $("recortar-barra");
  if (bar) {
    bar.classList.remove("indeterminate");
    bar.style.width = Math.max(0, Math.min(100, fraccion * 100)).toFixed(1) + "%";
  }
}

function barraIndeterminada() {
  const bar = $("barra");
  if (bar) {
    bar.classList.add("indeterminate");
    bar.style.width = "";
  }
}

function barraIndeterminadaRecortar() {
  const bar = $("recortar-barra");
  if (bar) {
    bar.classList.add("indeterminate");
    bar.style.width = "";
  }
}

function faseEtapa(etapa) {
  const nombres = {
    organizar: "Escalando stickers",
    empaquetar: "Empaquetando hojas",
    hoja: "Guardando hoja CMYK",
    pines: "Creando pines",
    recortar: "Recortando stickers",
  };
  const el = $("fase") || $("recortar-fase");
  if (el) el.textContent = nombres[etapa] || etapa;
}

function setOcupado(valor, etiqueta = "Generando…") {
  ocupado = valor;
  const btnGenerar = $("generar");
  if (btnGenerar) {
    btnGenerar.disabled = valor;
    const texto = btnGenerar.querySelector("#generar-texto");
    if (texto) texto.textContent = valor ? etiqueta : "Generar hojas A3";
    btnGenerar.querySelector(".spinner").hidden = !valor;
  }
  const btnRecortar = $("recortar-btn");
  if (btnRecortar) {
    btnRecortar.disabled = valor;
    btnRecortar.querySelector(".spinner").hidden = !valor;
  }
  document.querySelectorAll("[data-pick]").forEach((b) => (b.disabled = valor));
  campos.forEach((id) => ($(id).disabled = valor));
  camposRecortar.forEach((id) => ($(id).disabled = valor));
  document.querySelectorAll(".heuristica").forEach((b) => {
    const enEditor = b.closest("#heuristicas-hoja");
    b.disabled = valor || (enEditor && !editable);
  });
  const abrirEmp = $("abrir-empaquetada");
  if (abrirEmp) abrirEmp.disabled = valor;
  const pinesInput = $("pines");
  if (pinesInput) pinesInput.disabled = valor;
  const crearPinesBtn = $("crear-pines");
  if (crearPinesBtn) crearPinesBtn.disabled = valor;
  const abrirBtn = $("abrir");
  if (abrirBtn) abrirBtn.disabled = valor || !ultimaSalida;
  const reorganizarBtn = $("reorganizar");
  if (reorganizarBtn) reorganizarBtn.disabled = valor || !editable;
  document.querySelectorAll(".hueco-chip, .quitar").forEach((b) => (b.disabled = valor));
}

/* ---------- Cambio de pestaña principal ---------- */

function cambiarTabPrincipal(nueva) {
  if (tabPrincipal === nueva) return;
  tabPrincipal = nueva;

  document.querySelectorAll(".main-tab").forEach((b) => {
    const activa = b.dataset.tab === nueva;
    b.classList.toggle("activa", activa);
    b.setAttribute("aria-selected", activa);
  });

  document.querySelectorAll(".tab-panel").forEach((p) => {
    const activa = p.id === "panel-" + nueva;
    p.hidden = !activa;
    p.classList.toggle("activa", activa);
  });
}

/* ---------- Selección de carpeta ---------- */

async function elegir(id) {
  if (eligiendo) return;
  const titulos = {
    origen: "Elige la carpeta con las imágenes originales",
    organizados: "Elige la carpeta para los stickers escalados",
    salida: "Elige la carpeta para las hojas A3",
    "recortar-origen": "Elige la carpeta con imágenes en crudo",
    "recortar-salida": "Elige la carpeta para los stickers recortados",
    pines: "Elige la carpeta pines",
  };
  eligiendo = true;
  try {
    const ruta = await invoke("elegir_carpeta", {
      titulo: titulos[id] || "Elige una carpeta",
      inicial: $(id).value.trim() || null,
    });
    if (ruta) $(id).value = ruta;
  } catch (e) {
    setStatus(textoError(e), "error");
    setStatusRecortar(textoError(e), "error");
  } finally {
    eligiendo = false;
  }
}

/* ---------- Generación de hojas A3 ---------- */

async function generar() {
  if (ocupado) return;
  const origen = $("origen").value.trim();
  const organizados = $("organizados").value.trim();
  const salida = $("salida").value.trim();
  const heuristica = valorHeuristica("heuristicas");

  if (!origen || !organizados || !salida) {
    setStatus("Completa las tres carpetas antes de generar.", "error");
    return;
  }

  // Sin imágenes no se empieza: ni se limpia la sesión anterior ni se crean
  // carpetas de salida. Solo se avisa y se deja la app lista.
  let total = 0;
  try {
    total = await invoke("contar_imagenes", { origen });
  } catch (e) {
    setStatus(textoError(e), "error");
    return;
  }
  if (total === 0) {
    $("fase").textContent = "Sin imágenes";
    setStatus("No hay ninguna imagen en la carpeta de origen.", "");
    agregarLog("No hay ninguna imagen: no se generó nada.");
    return;
  }

  limpiarSesion();
  setOcupado(true);
  setStatus("Preparando…", "busy");
  $("log").textContent = "";
  agregarLog(`Origen:      ${origen}`);
  agregarLog(`Stickers:    ${organizados}`);
  agregarLog(`Hojas A3:    ${salida}`);
  agregarLog(`Heurística:  ${textoHeuristica(heuristica)}`);
  ["stat-stickers", "stat-hojas", "stat-colocadas"].forEach((id) => ($(id).textContent = "—"));
  ponerBarra(0);
  $("fase").textContent = "Preparando";
  iniciarReloj();

  try {
    const reporte = await invoke("generar", { origen, organizados, salida, heuristica });
    pararReloj();
    ponerBarra(1);
    $("fase").textContent = "Terminado";
    aplicarReporte(reporte, salida);
    setStatus(
      `Listo: ${reporte.hojas} hojas A3 con ${reporte.colocadas} imágenes en CMYK.`,
      "ok"
    );
    agregarLog(`Listo en ${$("reloj").textContent}.`);
    await pintarGaleria();
  } catch (e) {
    pararReloj();
    ponerBarra(0);
    const mensaje = textoError(e);
    const sinImagenes = mensaje.includes("No hay ninguna imagen");
    $("fase").textContent = sinImagenes ? "Sin imágenes" : "Con error";
    setStatus(mensaje, sinImagenes ? "" : "error");
    agregarLog((sinImagenes ? "AVISO: " : "ERROR: ") + mensaje);
  } finally {
    setOcupado(false);
  }
}

/* ---------- Recortar stickers en crudo ---------- */

/** `true` mientras el recorrido foto a foto está abierto. */
let recorteActivo = false;
/** Última vista recibida del backend (foto actual y sus propuestas). */
let vistaRecorte = null;
/** Carpeta de salida del recorrido activo. */
let salidaRecorte = "";

function ajustesRecorte() {
  return {
    thresholdFactor: parseFloat($("kernel-threshold").value),
    borderMm: parseInt($("white-border-mm").value, 10),
  };
}

function actualizarBotonesRecorte() {
  const btn = $("recortar-btn");
  if (btn) btn.disabled = ocupado || recorteActivo;
  ["recorte-regenerar", "recorte-omitir", "recorte-cancelar"].forEach((id) => {
    const b = $(id);
    if (b) b.disabled = !recorteActivo || ocupado;
  });
  document.querySelectorAll("#recorte-opciones .opcion-recorte").forEach((b) => {
    b.disabled = ocupado;
  });
}

function cerrarAsistenteRecorte() {
  recorteActivo = false;
  vistaRecorte = null;
  const wizard = $("recorte-wizard");
  if (wizard) wizard.hidden = true;
  actualizarBotonesRecorte();
}

function pintarVistaRecorte(vista) {
  vistaRecorte = vista;

  if (!vista || vista.terminado) {
    cerrarAsistenteRecorte();
    const guardadas = vista?.guardadas ?? 0;
    const omitidas = vista?.omitidas ?? 0;
    pararReloj();
    ponerBarraRecortar(1);
    $("recortar-fase").textContent = "Terminado";
    setStatusRecortar(
      `Recorrido terminado: ${guardadas} recortadas y ${omitidas} omitidas.`,
      "ok"
    );
    agregarLog(
      `Recorte terminado en ${$("recortar-reloj").textContent}: ` +
        `${guardadas} guardadas, ${omitidas} omitidas.`
    );
    if (salidaRecorte) {
      const abrirBtn = $("abrir-recortados");
      if (abrirBtn) {
        abrirBtn.disabled = false;
        abrirBtn.onclick = () => invoke("abrir_carpeta", { ruta: salidaRecorte });
      }
    }
    return;
  }

  recorteActivo = true;
  const wizard = $("recorte-wizard");
  if (wizard) wizard.hidden = false;
  $("recorte-contador").textContent = `${vista.indice + 1} / ${vista.total}`;
  $("recorte-archivo").textContent = vista.archivo;
  $("recorte-barra-paso").style.width =
    (vista.total ? (vista.indice / vista.total) * 100 : 0).toFixed(1) + "%";
  ponerBarraRecortar(vista.total ? vista.indice / vista.total : 0);
  $("recortar-fase").textContent = "Elige una propuesta";

  const contenedor = $("recorte-opciones");
  contenedor.innerHTML = "";

  // Referencia: la foto original tal como está en crudo.
  if (vista.original) {
    const original = document.createElement("figure");
    original.className = "opcion-recorte referencia";

    const img = document.createElement("img");
    img.src = vista.original;
    img.alt = "Foto original";

    const titulo = document.createElement("h4");
    titulo.textContent = "Original (referencia)";

    const descripcion = document.createElement("p");
    descripcion.textContent = "Así viene la foto en crudo; compara con las propuestas.";

    original.append(img, titulo, descripcion);
    contenedor.append(original);
  }

  if (!vista.opciones.length) {
    const aviso = document.createElement("p");
    aviso.className = "recorte-vacio";
    aviso.textContent =
      "No se pudo separar el fondo de esta foto. Prueba con otra tolerancia o usa «Quedó mal» para hacerla a mano.";
    contenedor.append(aviso);
    setStatusRecortar(`Foto ${vista.indice + 1} de ${vista.total}: sin propuestas automáticas.`, "error");
    actualizarBotonesRecorte();
    return;
  }

  for (const opcion of vista.opciones) {
    const boton = document.createElement("button");
    boton.type = "button";
    boton.className = "opcion-recorte";
    boton.dataset.id = opcion.id;

    const img = document.createElement("img");
    img.src = opcion.preview;
    img.alt = opcion.nombre;

    const titulo = document.createElement("h4");
    titulo.textContent = opcion.nombre;

    const descripcion = document.createElement("p");
    descripcion.textContent = opcion.descripcion;

    const medidas = document.createElement("small");
    medidas.textContent = `${opcion.ancho} × ${opcion.alto} px`;

    boton.append(img, titulo, descripcion, medidas);
    boton.addEventListener("click", () => elegirRecorte(opcion.id, boton));
    contenedor.append(boton);
  }

  setStatusRecortar(
    `Foto ${vista.indice + 1} de ${vista.total}: elige la propuesta que mejor quede.`,
    "busy"
  );
  actualizarBotonesRecorte();
}

async function recortar() {
  if (ocupado || recorteActivo) return;
  const origen = $("recortar-origen").value.trim();
  const salida = $("recortar-salida").value.trim();

  if (!origen || !salida) {
    setStatusRecortar("Completa las dos carpetas antes de recortar.", "error");
    return;
  }

  setOcupado(true);
  setStatusRecortar("Preparando la primera foto…", "busy");
  $("log").textContent = "";
  agregarLog(`Recortar - Origen:  ${origen}`);
  agregarLog(`Recortar - Salida:  ${salida}`);
  agregarLog(`Recortar - Tolerancia: ${$("kernel-threshold").value}`);
  agregarLog(`Recortar - Borde:   ${$("white-border-mm").value} mm`);
  ponerBarraRecortar(0);
  $("recortar-fase").textContent = "Preparando";
  iniciarRelojRecortar();

  try {
    const vista = await invoke("recortar_iniciar", {
      origen,
      salida,
      ...ajustesRecorte(),
    });
    salidaRecorte = salida;
    pintarVistaRecorte(vista);
  } catch (e) {
    pararReloj();
    ponerBarraRecortar(0);
    $("recortar-fase").textContent = "Con error";
    setStatusRecortar(textoError(e), "error");
    agregarLog("ERROR: " + textoError(e));
  } finally {
    setOcupado(false);
    actualizarBotonesRecorte();
  }
}

async function elegirRecorte(opcion, boton) {
  if (ocupado || !vistaRecorte) return;
  const vista = vistaRecorte;
  document.querySelectorAll("#recorte-opciones .opcion-recorte").forEach((b) => {
    b.classList.toggle("elegida", b === boton);
  });
  setOcupado(true);
  setStatusRecortar("Guardando la propuesta elegida…", "busy");

  try {
    const siguiente = await invoke("recortar_elegir", {
      indice: vista.indice,
      opcion,
      ...ajustesRecorte(),
    });
    agregarLog(`Guardada foto ${vista.indice + 1}: ${opcion}`);
    pintarVistaRecorte(siguiente);
  } catch (e) {
    setStatusRecortar(textoError(e), "error");
    agregarLog("ERROR: " + textoError(e));
  } finally {
    setOcupado(false);
    actualizarBotonesRecorte();
  }
}

async function omitirRecorte() {
  if (ocupado || !vistaRecorte) return;
  const vista = vistaRecorte;
  setOcupado(true);
  setStatusRecortar("Moviendo la foto a 'para_hacer_a_mano'…", "busy");

  try {
    const siguiente = await invoke("recortar_omitir", {
      indice: vista.indice,
      ...ajustesRecorte(),
    });
    agregarLog(`Omitida (movida a para_hacer_a_mano) foto ${vista.indice + 1}: ${vista.archivo}`);
    pintarVistaRecorte(siguiente);
  } catch (e) {
    setStatusRecortar(textoError(e), "error");
    agregarLog("ERROR: " + textoError(e));
  } finally {
    setOcupado(false);
    actualizarBotonesRecorte();
  }
}

async function regenerarRecorte() {
  if (ocupado || !recorteActivo) return;
  setOcupado(true);
  setStatusRecortar("Recalculando propuestas con los ajustes nuevos…", "busy");

  try {
    const vista = await invoke("recortar_regenerar", { ...ajustesRecorte() });
    pintarVistaRecorte(vista);
  } catch (e) {
    setStatusRecortar(textoError(e), "error");
    agregarLog("ERROR: " + textoError(e));
  } finally {
    setOcupado(false);
    actualizarBotonesRecorte();
  }
}

async function cancelarRecorte() {
  if (ocupado) return;
  try {
    await invoke("recortar_cancelar");
  } catch (e) {
    agregarLog("Aviso: " + textoError(e));
  }
  cerrarAsistenteRecorte();
  pararReloj();
  ponerBarraRecortar(0);
  $("recortar-fase").textContent = "Cancelado";
  setStatusRecortar("Recorrido cancelado. Las fotos ya elegidas se conservan.", "");
  actualizarBotonesRecorte();
}

/* ---------- Pines ---------- */

async function crearPines() {
  if (ocupado) return;
  const entrada = $("pines").value.trim();

  if (!entrada) {
    setStatus("Indica la carpeta pines antes de crear los pines.", "error");
    return;
  }

  setOcupado(true, "Creando pines…");
  setStatus("Preparando los pines…", "busy");
  $("log").textContent = "";
  const conBorde = $("pines-borde").checked;
  agregarLog(`Pines:       ${entrada}`);
  agregarLog(`Borde:       ${conBorde ? "6 mm por lado" : "sin borde extra"}`);
  $("fase").textContent = "Creando pines";
  barraIndeterminada();
  iniciarReloj();

  try {
    const r = await invoke("preparar_pines", { entrada, conBorde });
    pararReloj();
    ponerBarra(1);
    $("fase").textContent = "Pines listos";
    agregarLog(`Carpeta pines:       ${r.entrada}`);
    agregarLog(`Pines terminados:    ${r.salida}`);
    for (const t of r.tamanos || []) {
      agregarLog(
        `  ${t.carpeta} cm: ${t.procesados} pines · PNG + JPEG CMYK · ` +
          `papel ${t.total_cm} cm · ${t.pendientes} pendientes`
      );
    }
    if (r.pendientes > 0) {
      agregarLog(`Movidas a pendientes: ${r.pendientes} (${r.carpeta_pendientes})`);
    }
    if (r.omitidos > 0) agregarLog(`Omitidas: ${r.omitidos}`);
    if (r.sueltos > 0) {
      agregarLog(
        `Aviso: ${r.sueltos} imágenes sueltas en la raíz de pines no se procesan; ` +
          "muévelas a una subcarpeta de tamaño (3.2, 4.4, 5.8…)."
      );
    }
    if (r.carpeta_creada) {
      agregarLog("La carpeta pines no existía y se creó con las subcarpetas 3.2, 4.4 y 5.8.");
    }

    try {
      await cargarListaPines(entrada, true);
    } catch (e) {
      agregarLog("No se pudieron listar los pines: " + textoError(e));
    }

    const movidas = r.pendientes > 0 ? ` · ${r.pendientes} movidas a pendientes.` : ".";
    if (r.procesados > 0) {
      setStatus(
        `Pines creados: ${r.procesados} (PNG + JPEG CMYK) en ${r.salida}${movidas}`,
        "ok"
      );
    } else if (r.carpeta_creada) {
      setStatus(
        `La carpeta pines no existía; se creó con 3.2, 4.4 y 5.8 en ${entrada}.`,
        "ok"
      );
    } else {
      setStatus(`No quedan fotos por convertir.${movidas}`, "ok");
    }
  } catch (e) {
    pararReloj();
    ponerBarra(0);
    $("fase").textContent = "Con error";
    setStatus(textoError(e), "error");
    agregarLog("ERROR: " + textoError(e));
  } finally {
    setOcupado(false);
  }
}

/* ---------- Slider labels ---------- */

function actualizarSlider(idInput, idValor) {
  const el = $(idInput);
  const val = $(idValor);
  if (el && val) val.textContent = el.value;
}

/* ---------- Lógica de pines (pestañas hechos/pendientes) ---------- */

function contarPines(tipo) {
  return pinesGrupos.reduce((total, grupo) => total + (grupo[tipo]?.length || 0), 0);
}

async function cargarListaPines(entrada, forzar = false) {
  if (entrada) {
    const lista = await invoke("listar_pines", {
      entrada,
      conBorde: $("pines-borde").checked,
    });
    pinesGrupos = lista.tamanos || [];
  }

  const total = contarPines("hechos") + contarPines("pendientes");
  const conArchivos = pinesGrupos.filter((g) => (g[tabPines]?.length || 0) > 0);
  const panel = $("pines-panel");

  if (!forzar && total === 0 && !entrada) {
    if (panel) panel.hidden = true;
    return;
  }
  if (panel) panel.hidden = !(forzar || total > 0);

  if (conArchivos.length === 0) {
    $("pines-grid").innerHTML = "";
    $("pines-vacio").hidden = false;
    $("pines-vacio").textContent =
      tabPines === "pendientes"
        ? "No hay fotos pendientes: ninguna necesitaba ampliarse."
        : "Todavía no hay pines creados.";
    return;
  }
  $("pines-vacio").hidden = true;

  await dibujarPines();
}

async function dibujarPines() {
  const grid = $("pines-grid");
  grid.innerHTML = "";

  const gruposConArchivos = pinesGrupos.filter((g) => (g[tabPines]?.length || 0) > 0);

  for (const grupo of gruposConArchivos) {
    const cabecera = document.createElement("div");
    cabecera.className = "pines-grupo";
    const etiqueta = grupo.diametro_cm > 0 ? `${grupo.carpeta} cm` : grupo.carpeta;
    cabecera.innerHTML = `<span>${etiqueta}</span><span>${grupo.hechos?.length || 0} · ${grupo.pendientes?.length || 0}</span>`;
    grid.appendChild(cabecera);

    const lista = grupo[tabPines] || [];
    for (const ruta of lista) {
      const card = document.createElement("figure");
      card.className = "pin-card";
      const nombre = ruta.split(/[\\/]/).pop() || ruta;

      const img = document.createElement("img");
      img.dataset.ruta = ruta;
      img.alt = nombre;
      img.loading = "lazy";

      const mini = miniaturasPines.get(ruta);
      if (mini) {
        img.src = mini;
      } else {
        try {
          const blob = await invoke("miniatura", { ruta, ancho: 120 });
          const url = URL.createObjectURL(new Blob([new Uint8Array(blob)], { type: "image/jpeg" }));
          img.src = url;
          miniaturasPines.set(ruta, url);
        } catch (_) {
          img.src = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'%3E%3Crect fill='%23222' width='100' height='100'/%3E%3C/svg%3E";
        }
      }

      const cap = document.createElement("figcaption");
      cap.textContent = nombre;
      card.append(img, cap);
      grid.appendChild(card);
    }
  }

  $("n-hechos").textContent = contarPines("hechos");
  $("n-pendientes").textContent = contarPines("pendientes");
}

/* ---------- Apertura de carpeta empaquetada ---------- */

async function abrirEmpaquetada() {
  if (ocupado || eligiendo) return;
  eligiendo = true;
  try {
    const ruta = await invoke("elegir_carpeta", {
      titulo: "Elige la carpeta con las hojas A3 ya empaquetadas",
      inicial: $("salida").value.trim() || null,
    });
    if (!ruta) return;

    limpiarSesion();
    setOcupado(true, "Abriendo…");
    setStatus("Leyendo las hojas de la carpeta…", "busy");
    $("log").textContent = "";
    agregarLog(`Carpeta:     ${ruta}`);
    $("fase").textContent = "Abriendo";
    barraIndeterminada();
    iniciarReloj();

    try {
      const reporte = await invoke("abrir_empaquetada", { ruta });
      pararReloj();
      ponerBarra(1);
      $("fase").textContent = "Abierta";
      aplicarReporte(reporte, ruta);
      if (reporte.editable) {
        agregarLog(`Heurística: ${reporte.heuristica}.`);
        setStatus(
          `Carpeta abierta: ${reporte.hojas} hojas con ${reporte.colocadas} imágenes listas para editar.`,
          "ok"
        );
      } else {
        agregarLog("Sin archivo de sesión: modo solo vista previa.");
        setStatus(
          `Carpeta abierta en modo solo vista previa: ${reporte.hojas} hojas. Genera de nuevo para editarlas.`,
          "ok"
        );
      }
      await pintarGaleria();
    } catch (e) {
      pararReloj();
      ponerBarra(0);
      $("fase").textContent = "Con error";
      setStatus(textoError(e), "error");
      agregarLog("ERROR: " + textoError(e));
    } finally {
      setOcupado(false);
    }
  } catch (e) {
    setStatus(textoError(e), "error");
  } finally {
    eligiendo = false;
  }
}

async function abrirSalida() {
  if (!ultimaSalida) return;
  try {
    await invoke("abrir_carpeta", { ruta: ultimaSalida });
  } catch (e) {
    setStatus(textoError(e), "error");
  }
}

/* ---------- Sesión y galería ---------- */

function limpiarSesion() {
  for (const indice of previews.keys()) liberarPreview(indice);
  planes = [];
  hojaActiva = null;
  editable = true;
  ultimaSalida = "";
  cerrarModal();
  $("galeria").innerHTML = "";
  $("stats").hidden = true;
  const abrirBtn = $("abrir");
  if (abrirBtn) abrirBtn.disabled = true;
  $("vacio").hidden = false;
  $("vacio").textContent = "Genera las hojas para verlas y editar los espacios libres.";
}

function liberarPreview(indice) {
  const viejo = previews.get(indice);
  if (viejo) URL.revokeObjectURL(viejo);
  previews.delete(indice);
}

/** Pinta los datos de una generación o de una carpeta abierta. */
function aplicarReporte(reporte, salida) {
  editable = reporte.editable !== false;
  heuristicaActual = Number(reporte.heuristica ?? 2);
  fijarHeuristica("heuristicas", heuristicaActual);
  const statStickers = $("stat-stickers");
  const statHojas = $("stat-hojas");
  const statColocadas = $("stat-colocadas");
  if (statStickers) statStickers.textContent = editable ? reporte.stickers : "—";
  if (statHojas) statHojas.textContent = reporte.hojas;
  if (statColocadas) statColocadas.textContent = editable ? reporte.colocadas : "—";
  planes = reporte.planes || [];
  ultimaSalida = salida;
  const abrirBtn = $("abrir");
  if (abrirBtn) abrirBtn.disabled = false;
}

/** Actualiza una sola hoja tras agregar, quitar o reorganizar imágenes. */
function aplicarPlanEditado(plan, indice = indiceHojaActual()) {
  if (!plan || !indice) return;
  planes[indice - 1] = plan;
  const total = planes.reduce((n, hoja) => n + (hoja.placements?.length || 0), 0);
  $("stat-hojas").textContent = planes.length;
  $("stat-colocadas").textContent = total;
}

async function pintarGaleria() {
  $("vacio").hidden = planes.length > 0;
  if (planes.length === 0) return;

  $("stats").hidden = false;
  const galeria = $("galeria");
  galeria.innerHTML = "";

  for (let i = 0; i < planes.length; i++) {
    const hoja = planes[i];
    const card = document.createElement("article");
    card.className = "hoja-card";
    card.dataset.indice = i + 1;

    const thumb = document.createElement("div");
    thumb.className = "hoja-thumb";
    const img = document.createElement("img");
    img.alt = `Hoja ${i + 1}`;
    img.loading = "lazy";

    try {
      const bytes = await invoke("previsualizar", { indice: i + 1 });
      const url = URL.createObjectURL(new Blob([new Uint8Array(bytes)], { type: "image/jpeg" }));
      img.src = url;
      previews.set(i + 1, url);
    } catch (_) {
      img.src = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 3508 4961'%3E%3Crect fill='%23fff' width='3508' height='4961'/%3E%3C/svg%3E";
    }
    thumb.appendChild(img);

    const meta = document.createElement("div");
    meta.className = "hoja-meta";
    meta.innerHTML = `<strong>Hoja ${i + 1}</strong><span>${hoja.placements.length} imágenes · ${hoja.huecos.length} huecos</span>`;

    card.append(thumb, meta);
    card.addEventListener("click", () => abrirModal(i + 1));
    galeria.appendChild(card);
  }
}

/* ---------- Modal de edición de hoja ---------- */

function abrirModal(indice) {
  hojaActiva = indice;
  const hoja = planes[indice - 1];
  if (!hoja) return;

  $("modal-titulo").textContent = `Hoja ${indice}`;
  $("modal-sub").textContent = `${hoja.placements.length} imágenes · ${hoja.huecos.length} huecos`;
  $("solo-vista").hidden = editable;

  const preview = document.createElement("img");
  preview.id = "preview-grande";
  preview.alt = `Previsualización hoja ${indice}`;
  preview.loading = "lazy";
  const contenedor = document.querySelector(".modal-preview");
  contenedor.innerHTML = "";
  contenedor.appendChild(preview);

  const url = previews.get(indice);
  if (url) preview.src = url;

  pintarHuecos(hoja.huecos);
  pintarColocadas(hoja.placements);

  document.body.classList.add("modal-abierto");
  $("modal").hidden = false;
}

function cerrarModal() {
  document.body.classList.remove("modal-abierto");
  $("modal").hidden = true;
  hojaActiva = null;
}

function pintarHuecos(huecos) {
  const contenedor = $("huecos");
  contenedor.innerHTML = "";
  $("n-huecos").textContent = huecos.length;
  for (const [i, h] of huecos.entries()) {
    if (h.w < 60 || h.h < 60) continue;
    const chip = document.createElement("button");
    chip.className = "hueco-chip";
    chip.dataset.x = h.x;
    chip.dataset.y = h.y;
    chip.dataset.w = h.w;
    chip.dataset.h = h.h;
    chip.innerHTML = `${h.w} × ${h.h} <span class="mas">+</span>`;
    chip.addEventListener("click", () =>
      elegirImagenParaHueco(i)
    );
    contenedor.appendChild(chip);
  }
}

function pintarColocadas(placements) {
  const contenedor = $("colocados");
  contenedor.innerHTML = "";
  $("n-colocadas").textContent = placements.length;
  for (const [i, c] of placements.entries()) {
    const fila = document.createElement("div");
    fila.className = "colocado";
    const nombre = c.path.split(/[\\/]/).pop() || c.path;
    fila.innerHTML = `
      <span class="colocado-nombre" title="${nombre}">${nombre}</span>
      <span class="colocado-dim">${c.w} × ${c.h} px</span>
      <button class="quitar" data-path="${c.path}">✕</button>
    `;
    fila.querySelector(".quitar").addEventListener("click", (e) => {
      e.stopPropagation();
      quitarImagen(indiceHojaActual(), i);
    });
    contenedor.appendChild(fila);
  }
}

function indiceHojaActual() {
  return hojaActiva;
}

async function elegirImagenParaHueco(indiceHueco) {
  if (ocupado) return;
  try {
    const ruta = await invoke("elegir_imagen");
    if (!ruta) return;
    await agregarImagenAHueco(indiceHueco, ruta);
  } catch (e) {
    setStatus(textoError(e), "error");
  }
}

async function agregarImagenAHueco(indiceHueco, ruta) {
  setOcupado(true, "Agregando…");
  setStatus("Procesando imagen…", "busy");
  const indice = indiceHojaActual();
  try {
    const plan = await invoke("agregar_imagen", {
      indice,
      indiceHueco,
      imagen: ruta,
    });
    aplicarPlanEditado(plan, indice);
    await pintarGaleria();
    abrirModal(indice);
    setStatus(`Imagen agregada a la hoja ${indice}.`, "ok");
  } catch (e) {
    setStatus(textoError(e), "error");
  } finally {
    setOcupado(false);
  }
}

async function quitarImagen(indiceHoja, indiceColocado) {
  if (ocupado) return;
  setOcupado(true, "Quitando…");
  try {
    const plan = await invoke("quitar_imagen", {
      indice: indiceHoja,
      indiceColocado,
    });
    aplicarPlanEditado(plan, indiceHoja);
    await pintarGaleria();
    abrirModal(indiceHoja);
    setStatus(`Imagen quitada de la hoja ${indiceHoja}.`, "ok");
  } catch (e) {
    setStatus(textoError(e), "error");
  } finally {
    setOcupado(false);
  }
}

async function reorganizarHoja() {
  if (ocupado || !editable) return;
  const heuristica = valorHeuristica("heuristicas-hoja");
  setOcupado(true, "Reorganizando…");
  setStatus("Recolocando imágenes…", "busy");
  try {
    const plan = await invoke("reorganizar_hoja", {
      indice: indiceHojaActual(),
      heuristica,
    });
    if (plan) {
      aplicarPlanEditado(plan);
      await pintarGaleria();
      abrirModal(indiceHojaActual());
      setStatus(`Hoja reorganizada con heurística ${textoHeuristica(heuristica)}.`, "ok");
    } else {
      setStatus("No se pudo reorganizar: alguna imagen no cabe con esa heurística.", "error");
    }
  } catch (e) {
    setStatus(textoError(e), "error");
  } finally {
    setOcupado(false);
  }
}

/* ---------- Utilidades ---------- */

function valorHeuristica(contenedor) {
  const activa = document.querySelector(`#${contenedor} .heuristica.activa`);
  return Number(activa?.dataset.h ?? 2);
}

function fijarHeuristica(contenedor, valor) {
  const v = Number(valor);
  document.querySelectorAll(`#${contenedor} .heuristica`).forEach((b) => {
    b.classList.toggle("activa", Number(b.dataset.h) === v);
  });
}

function textoHeuristica(valor) {
  const nombres = {
    0: "Mejor ajuste por eje",
    1: "Menor área desperdiciada",
    2: "Bottom-Left",
  };
  return nombres[Number(valor)] || nombres[2];
}

/* ---------- Arranque ---------- */

async function init() {
  if (!invoke) {
    setStatus("Abre la app con Tauri; en un navegador no hay acceso a archivos.", "error");
    setStatusRecortar("Abre la app con Tauri; en un navegador no hay acceso a archivos.", "error");
    setOcupado(false);
    return;
  }

  try {
    // Las tres rutas se fijan siempre al arrancar, sin recordar las de la
    // sesión anterior. Se hace antes que el resto para que un fallo posterior
    // no deje los campos vacíos.
    const sug = await invoke("carpetas_sugeridas");
    $("origen").value = sug.origen;
    $("organizados").value = sug.organizados;
    $("salida").value = sug.salida;
    if (!$("pines").value) $("pines").value = sug.pines;
    if (!$("recortar-origen").value) $("recortar-origen").value = sug.origen.replace("no_organizados", "crudo");
    if (!$("recortar-salida").value) $("recortar-salida").value = sug.organizados.replace("stickers_organizados", "recortados");
    cargarListaPines(sug.pines).catch((e) =>
      agregarLog("No se pudieron listar los pines: " + textoError(e))
    );

    const info = await invoke("info");
    $("badge-size").textContent = `A3 · ${info.ancho} × ${info.alto} px · ${info.dpi} dpi`;
    $("badge-profile").textContent = info.perfil || "CMYK";
    $("perfil-nombre").textContent = info.perfil || "ISO Coated v2 (ECI)";
  } catch (e) {
    agregarLog("No se pudieron cargar los datos iniciales: " + textoError(e));
  }

  if (listen) {
    await listen("progreso", (evento) => {
      const p = evento.payload || {};
      faseEtapa(p.etapa);
      if (p.etapa === "organizar" && p.total > 0) {
        ponerBarra(p.actual / p.total);
      } else if (p.etapa === "pines" && p.total > 0) {
        ponerBarra(p.actual / p.total);
      } else if (p.etapa === "recortar" && p.total > 0) {
        ponerBarraRecortar(p.actual / p.total);
      } else {
        barraIndeterminada();
        barraIndeterminadaRecortar();
      }
      if (p.mensaje) {
        setStatus(p.mensaje, "busy");
        setStatusRecortar(p.mensaje, "busy");
        agregarLog(p.mensaje);
      }
    });
  }

  document.querySelectorAll("[data-pick]").forEach((b) => {
    b.addEventListener("click", () => elegir(b.dataset.pick));
  });
  document.querySelectorAll(".heuristicas").forEach((grupo) => {
    grupo.addEventListener("click", (e) => {
      const boton = e.target.closest(".heuristica");
      if (!boton || boton.disabled) return;
      grupo
        .querySelectorAll(".heuristica")
        .forEach((b) => b.classList.toggle("activa", b === boton));
    });
  });
  document.querySelectorAll(".main-tab").forEach((boton) => {
    boton.addEventListener("click", () => cambiarTabPrincipal(boton.dataset.tab));
  });
  document.querySelectorAll(".tab").forEach((boton) => {
    boton.addEventListener("click", () => {
      if (tabPines === boton.dataset.tab) return;
      tabPines = boton.dataset.tab;
      cargarListaPines().catch((e) =>
        agregarLog("No se pudieron mostrar los pines: " + textoError(e))
      );
    });
  });
  $("generar").addEventListener("click", generar);
  $("recortar-btn").addEventListener("click", recortar);
  $("recorte-regenerar").addEventListener("click", regenerarRecorte);
  $("recorte-omitir").addEventListener("click", omitirRecorte);
  $("recorte-cancelar").addEventListener("click", cancelarRecorte);
  $("abrir-empaquetada").addEventListener("click", abrirEmpaquetada);
  $("abrir").addEventListener("click", abrirSalida);
  $("crear-pines").addEventListener("click", crearPines);
  $("reorganizar").addEventListener("click", reorganizarHoja);
  $("cerrar-modal").addEventListener("click", cerrarModal);
  document.querySelectorAll("[data-cerrar-modal]").forEach((el) => {
    el.addEventListener("click", cerrarModal);
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !$("modal").hidden) cerrarModal();
  });
  campos.forEach((id) => {
    $(id).addEventListener("keydown", (e) => {
      if (e.key === "Enter") generar();
    });
  });
  camposRecortar.forEach((id) => {
    $(id).addEventListener("keydown", (e) => {
      if (e.key === "Enter") recortar();
    });
  });
  $("pines").addEventListener("keydown", (e) => {
    if (e.key === "Enter") crearPines();
  });

  // Sliders
  $("kernel-threshold").addEventListener("input", () => actualizarSlider("kernel-threshold", "kernel-threshold-value"));
  $("white-border-mm").addEventListener("input", () => actualizarSlider("white-border-mm", "white-border-value"));
}

init();
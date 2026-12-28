// Små hjälpare för att bygga sidan. Text läggs alltid in som text, aldrig som HTML.

export function el(tagg, egenskaper = {}, ...barn) {
  const nod = document.createElement(tagg);
  for (const [namn, varde] of Object.entries(egenskaper)) {
    if (varde === undefined || varde === null || varde === false) continue;
    if (namn.startsWith("on")) nod.addEventListener(namn.slice(2), varde);
    else nod.setAttribute(namn, varde === true ? "" : varde);
  }
  nod.append(...barn.flat(Infinity).filter((b) => b !== null && b !== undefined && b !== false));
  return nod;
}

const belopp = new Intl.NumberFormat("sv-SE", { minimumFractionDigits: 2, maximumFractionDigits: 2 });
/** Belopp i ören som kronor, till exempel 1 234,50. */
export const kr = (ore) => belopp.format(ore / 100);

/** Ett skrivet tal till heltal med så många decimaler, så att inget öre försvinner. Ger null om det inte är ett tal. */
function tillHeltal(text, decimaler) {
  const delar = /^([-−]?)(\d{1,11})(?:[.,](\d+))?$/.exec(text.replace(/\s/g, ""));
  if (!delar || (delar[3] ?? "").length > decimaler) return null;
  const tal = Number(delar[2] + (delar[3] ?? "").padEnd(decimaler, "0"));
  return delar[1] ? -tal : tal;
}

/** Kronor som användaren har skrivit, till hela ören. */
export function tillOre(text, { negativt = false } = {}) {
  if (text.trim() === "") return 0;
  const ore = tillHeltal(text, 2);
  if (ore === null || (ore < 0 && !negativt)) throw new Error(`”${text}” är inte ett belopp. Skriv till exempel 1234,50.`);
  return ore;
}

/** Ett antal med upp till tre decimaler, till tusendelar. */
export function tillTusendelar(text) {
  const antal = tillHeltal(text, 3);
  if (antal === null || antal <= 0) throw new Error(`”${text}” är inte ett antal. Skriv till exempel 1,5.`);
  return antal;
}

/** Ören som text i ett inmatningsfält. Tomt om beloppet saknas. */
export const beloppsfalt = (ore) => (ore === null || ore === undefined ? "" : kr(ore));

/** Dagens datum på den här datorn, som ÅÅÅÅ-MM-DD. */
export function idag() {
  const d = new Date();
  return [d.getFullYear(), d.getMonth() + 1, d.getDate()].map((n) => String(n).padStart(2, "0")).join("-");
}

/** Tolkar en UTC-tidpunkt från servern (RFC 3339 eller SQLite-format) till ett Date-objekt. */
function tolkaTid(iso) {
  if (!iso) return null;
  const text = /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}/.test(iso) ? `${iso.replace(" ", "T")}Z` : iso;
  const d = new Date(text);
  return Number.isNaN(d.getTime()) ? null : d;
}

/** Tidpunkt från servern i webbläsarens lokala tid, t.ex. "2026-03-02 13:03". */
export function tidpunkt(iso) {
  const d = tolkaTid(iso);
  return d ? d.toLocaleString("sv-SE", { dateStyle: "short", timeStyle: "short" }) : String(iso ?? "");
}

/** Datumdelen av en tidpunkt från servern i webbläsarens lokala tid, som ÅÅÅÅ-MM-DD. */
export function lokalDag(iso) {
  const d = tolkaTid(iso);
  return d ? d.toLocaleDateString("sv-SE") : String(iso ?? "").slice(0, 10);
}

let raknare = 0;

/** Etikett och inmatningsfält. */
export function falt(etikett, namn, egenskaper = {}, hjalp) {
  const id = `falt-${++raknare}`;
  const hjalpId = hjalp && `${id}-hjalp`;
  return el("div", { class: "falt" },
    el("label", { for: id }, etikett),
    el("input", { id, name: namn, "aria-describedby": hjalpId, ...egenskaper }),
    hjalp && el("small", { id: hjalpId }, hjalp));
}

/** Etikett och lista. `val` är [värde, text]. */
export function lista(etikett, namn, val, egenskaper = {}, hjalp) {
  const id = `falt-${++raknare}`;
  const hjalpId = hjalp && `${id}-hjalp`;
  return el("div", { class: "falt" },
    el("label", { for: id }, etikett),
    el("select", { id, name: namn, "aria-describedby": hjalpId, ...egenskaper },
      val.map(([varde, text]) => el("option", { value: varde }, text))),
    hjalp && el("small", { id: hjalpId }, hjalp));
}

/** Formulär som visar serverns felmeddelande och inte kan skickas två gånger. */
export function formular(knapptext, faltlista, nar) {
  const fel = el("p", { class: "fel", role: "alert", hidden: true });
  const knapp = el("button", { type: "submit" }, knapptext);
  const form = el("form", {}, faltlista, fel, knapp);
  form.addEventListener("input", () => { fel.hidden = true; });
  form.addEventListener("submit", async (handelse) => {
    handelse.preventDefault();
    fel.hidden = true;
    knapp.disabled = true;
    try {
      await nar(new FormData(form));
    } catch (e) {
      fel.textContent = e.message;
      fel.hidden = false;
    } finally {
      knapp.disabled = false;
    }
  });
  return form;
}

/** Knapp som gör något direkt. Går det fel visas orsaken bredvid. Med `fraga` får användaren bekräfta först. */
export function handling(text, nar, { klass = "lank", fraga } = {}) {
  const fel = el("p", { class: "fel", role: "alert" });
  const knapp = el("button", { type: "button", class: klass, onclick: async () => {
    if (fraga && !confirm(fraga)) return;
    fel.textContent = "";
    knapp.disabled = true;
    try {
      await nar();
    } catch (e) {
      fel.textContent = e.message;
    } finally {
      knapp.disabled = false;
    }
  } }, text);
  return el("div", {}, knapp, fel);
}

/** Kontrollerar om råa bytes ser ut som en binärfil (PDF, bild, ZIP/Excel m.fl.) i stället för text. */
function arBinarFil(bytes) {
  const borjar = (...sig) => sig.every((b, i) => bytes[i] === b);
  if (borjar(0x25, 0x50, 0x44, 0x46, 0x2d)) return true; // %PDF-
  if (borjar(0x50, 0x4b, 0x03, 0x04)) return true; // ZIP / .xlsx / .docx
  if (borjar(0xd0, 0xcf, 0x11, 0xe0)) return true; // Äldre binär Excel (.xls) / OLE2
  if (borjar(0x89, 0x50, 0x4e, 0x47)) return true; // PNG
  if (borjar(0xff, 0xd8, 0xff)) return true; // JPEG
  if (borjar(0x47, 0x49, 0x46, 0x38)) return true; // GIF
  if (borjar(0x52, 0x49, 0x46, 0x46) && bytes[8] === 0x57 && bytes[9] === 0x45 && bytes[10] === 0x42 && bytes[11] === 0x50) return true; // WebP
  const prov = bytes.subarray(0, Math.min(bytes.length, 8192));
  let kontroll = 0;
  for (const b of prov) {
    if (b === 0) return true;
    if (b < 0x20 && b !== 0x09 && b !== 0x0a && b !== 0x0d && b !== 0x0c) kontroll += 1;
  }
  return prov.length > 0 && kontroll * 50 > prov.length;
}

/** Texten i en CSV-fil. De är ofta sparade i Windows gamla teckenkodning i stället för UTF-8. */
export async function lasText(fil) {
  const data = await fil.arrayBuffer();
  const bytes = new Uint8Array(data);
  if (arBinarFil(bytes)) {
    throw new Error("Filen går inte att läsa som text. Välj CSV eller Excel (.xlsx) när du exporterar från banken.");
  }
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return new TextDecoder("windows-1252").decode(bytes);
  }
}

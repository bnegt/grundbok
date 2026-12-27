// Små hjälpare för att bygga sidan. Text läggs alltid in som text, aldrig som HTML.

export function el(tagg, egenskaper = {}, ...barn) {
  const nod = document.createElement(tagg);
  for (const [namn, varde] of Object.entries(egenskaper)) {
    if (varde === undefined || varde === null || varde === false) continue;
    if (namn.startsWith("on")) nod.addEventListener(namn.slice(2), varde);
    else nod.setAttribute(namn, varde === true ? "" : varde);
  }
  nod.append(...barn.flat().filter((b) => b !== null && b !== undefined && b !== false));
  return nod;
}

const belopp = new Intl.NumberFormat("sv-SE", { minimumFractionDigits: 2, maximumFractionDigits: 2 });
/** Belopp i ören som kronor, till exempel 1 234,50. */
export const kr = (ore) => belopp.format(ore / 100);

/** Kronor som användaren har skrivit, till hela ören. Räknas som heltal, så att inget öre försvinner. */
export function tillOre(text) {
  const t = text.replace(/\s/g, "");
  if (t === "") return 0;
  const delar = /^(\d{1,12})(?:[.,](\d{1,2}))?$/.exec(t);
  if (!delar) throw new Error(`”${text}” är inte ett belopp. Skriv till exempel 1234,50.`);
  return Number(delar[1]) * 100 + Number((delar[2] ?? "").padEnd(2, "0"));
}

/** Ören som text i ett inmatningsfält. Tomt om beloppet saknas. */
export const beloppsfalt = (ore) => (ore === null || ore === undefined ? "" : kr(ore));

/** Dagens datum på den här datorn, som ÅÅÅÅ-MM-DD. */
export function idag() {
  const d = new Date();
  return [d.getFullYear(), d.getMonth() + 1, d.getDate()].map((n) => String(n).padStart(2, "0")).join("-");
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

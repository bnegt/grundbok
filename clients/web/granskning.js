import { provkor, utfor } from "./api.js";
import { el, formular, kr } from "./dom.js";

/** Kontorader med debet och kredit. Raderna är { konto, kontonamn, ore }. */
export function kontotabell(rubrik, rader) {
  const summa = (tecken) => rader.reduce((s, r) => s + Math.max(0, tecken * r.ore), 0);
  const tal = (ore) => el("td", { class: "tal" }, ore > 0 ? kr(ore) : "");
  return el("div", { class: "rulla" }, el("table", {},
    rubrik && el("caption", {}, rubrik),
    el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Konto"), el("th", { scope: "col", class: "tal" }, "Debet"),
      el("th", { scope: "col", class: "tal" }, "Kredit"))),
    el("tbody", {}, rader.map((r) => el("tr", {}, el("th", { scope: "row" }, `${r.konto} ${r.kontonamn}`),
      tal(r.ore), tal(-r.ore)))),
    el("tfoot", {}, el("tr", {}, el("th", { scope: "row" }, "Summa"), tal(summa(1)), tal(summa(-1))))));
}

/**
 * Formulär i två steg: servern provkör, användaren ser resultatet och bokför sedan exakt samma uppgifter.
 * Utan `kommando` ger `uppgifter` både kommandot och uppgifterna: [kommando, payload].
 * Ger `uppgifter` inget tillbaka finns det inget att bokföra.
 * `lasFast` lägger till det som visades i uppgifterna, så att servern nekar om det har ändrats sedan dess.
 */
export function medGranskning({
  foretag, kommando, faltlista, uppgifter, visa, klar, rubrik = "Så här bokförs det", knapp = "Bokför",
  lasFast = (payload) => payload,
}) {
  const granskning = el("section", { hidden: true, "aria-label": "Granska" });
  const form = formular("Granska", faltlista, async (data) => {
    const svar = await uppgifter(data);
    if (!svar) return;
    const [namn, payload] = kommando ? [kommando, svar] : svar;
    const resultat = await provkor(foretag.id, namn, payload);
    const slutliga = lasFast(payload, resultat);
    const nyckel = crypto.randomUUID();
    const bokfor = formular(knapp, [], async () => klar(await utfor(foretag.id, namn, slutliga, nyckel)));
    granskning.replaceChildren(el("h2", {}, rubrik), ...visa(resultat), bokfor,
      el("button", { type: "button", class: "lank", onclick: () => {
        granskning.hidden = true;
        form.hidden = false;
      } }, "Ändra"));
    form.hidden = true;
    granskning.hidden = false;
    bokfor.querySelector("button").focus();
  });
  return [form, granskning];
}

export const forhandsvisning = (rubrik, p) => [
  el("p", {}, [rubrik, p.datum, p.text, p.motpart].filter(Boolean).join(" · ")),
  kontotabell(null, p.rader),
];

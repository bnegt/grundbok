import { hamta } from "./api.js";
import { el, kr } from "./dom.js";

const MANADER = ["Januari", "Februari", "Mars", "April", "Maj", "Juni", "Juli", "Augusti", "September", "Oktober",
  "November", "December"];

/** Företagets räkenskapsår och det som är valt i adressen, annars det senaste. */
export async function hamtaAr(foretag, fraga) {
  const ar = await hamta(`/companies/${foretag.id}/fiscal-years`);
  return { ar, valt: ar.find((a) => a.id === Number(fraga.get("ar"))) ?? ar[0] };
}

export function arsval(ar, valt, nar) {
  return el("select", { "aria-label": "Räkenskapsår", onchange: (e) => nar(e.target.value) },
    ar.map((a) => el("option", { value: a.id, selected: a.id === valt.id },
      `${a.start} – ${a.slut}${a.stangt ? " (avslutat)" : ""}`)));
}

function kort(etikett, varde, adress) {
  return el(adress ? "a" : "div", { class: "kort", href: adress }, el("span", {}, etikett), el("strong", {}, varde));
}

export async function oversikt({ foretag, fraga, adress, gaTill }) {
  const { ar, valt } = await hamtaAr(foretag, fraga);
  if (!valt) {
    return [el("h1", {}, "Översikt"), el("p", {}, "Inget är bokfört än. Räkenskapsåret skapas med den första verifikationen.")];
  }
  const { kort: k, manader: { manader } } = await hamta(`/companies/${foretag.id}/overview?ar_id=${valt.id}`);
  const flera = new Set(manader.map((m) => m.ar)).size > 1;
  const moms = `#/${foretag.id}/rapporter/moms?ar=${valt.id}`;
  const summa = (falt) => manader.reduce((s, m) => s + m[falt], 0);
  return [
    el("div", { class: "rubrikrad" },
      el("h1", {}, "Översikt"),
      arsval(ar, valt, (id) => gaTill(`${adress}?ar=${id}`))),
    el("div", { class: "korten" },
      kort("Resultat", `${kr(k.resultat)} kr`, `#/${foretag.id}/rapporter/resultat?ar=${valt.id}`),
      k.moms_att_betala_ore !== null && (k.moms_att_betala_ore < 0
        ? kort("Årets moms att få tillbaka", `${kr(-k.moms_att_betala_ore)} kr`, moms)
        : kort("Årets moms att betala", `${kr(k.moms_att_betala_ore)} kr`, moms)),
      kort("Bankrader att bokföra", k.obokforda_bankrader, `#/${foretag.id}/bank`),
      kort("Kvitton att godkänna", k.kvitton_att_godkanna, `#/${foretag.id}/underlag`),
      kort("Förslag att ta ställning till", k.vantande_forslag, `#/${foretag.id}/forslag`)),
    el("table", {},
      el("caption", {}, "Bokförda inkomster och utgifter, inklusive moms (kr)"),
      el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Månad"), el("th", { scope: "col", class: "tal" }, "In"),
        el("th", { scope: "col", class: "tal" }, "Ut"))),
      el("tbody", {}, manader.map((m) => el("tr", {}, el("th", { scope: "row" }, `${MANADER[m.manad - 1]}${flera ? ` ${m.ar}` : ""}`),
        el("td", { class: "tal" }, kr(m.in_ore)), el("td", { class: "tal" }, kr(m.ut_ore))))),
      el("tfoot", {}, el("tr", {}, el("th", { scope: "row" }, "Summa"), el("td", { class: "tal" }, kr(summa("in_ore"))),
        el("td", { class: "tal" }, kr(summa("ut_ore")))))),
  ];
}

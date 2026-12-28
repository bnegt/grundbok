import { hamta } from "./api.js";
import { hamtaBankkonton } from "./bank.js";
import { el, falt, idag, kr, lista, tillOre } from "./dom.js";
import { medGranskning } from "./granskning.js";
import { arsval, hamtaAr } from "./oversikt.js";

export async function avstamning({ foretag, fraga, adress, farSkriva, gaTill }) {
  const har = `${adress}/avstamning`;
  const { ar, valt } = await hamtaAr(foretag, fraga);
  const huvud = [el("p", {}, el("a", { href: adress }, "Alla bankrader"))];
  if (!valt) return [...huvud, el("h1", {}, "Avstämning"), el("p", {}, "Inget är bokfört än.")];
  const [bankkonton, gjorda] = await Promise.all([
    hamtaBankkonton(foretag), hamta(`/companies/${foretag.id}/bank/reconciliations?ar_id=${valt.id}`)]);
  const till = `${har}?ar=${valt.id}`;
  const kronor = (ore) => el("td", { class: "tal" }, kr(ore));
  return [
    ...huvud,
    el("div", { class: "rubrikrad" }, el("h1", {}, "Avstämning"), arsval(ar, valt, (id) => gaTill(`${har}?ar=${id}`))),
    el("p", {}, "Jämför saldot på kontoutdraget med det som är bokfört. Inför årsavslutet ska varje bankkonto vara avstämt på årets sista dag."),
    ...(farSkriva && !valt.stangt ? nyAvstamning({ foretag, valt, bankkonton, konto: fraga.get("konto"), klar: () => gaTill(till) }) : []),
    el("h2", {}, "Gjorda avstämningar"),
    gjorda.length === 0 ? el("p", {}, "Inga avstämningar det här året.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Datum", "Konto", "Enligt banken", "Bokfört", "Skillnad", "Förklaring"].map((t, i) =>
        el("th", { scope: "col", class: i > 1 && i < 5 && "tal" }, t)))),
      el("tbody", {}, gjorda.map((a) => el("tr", {}, el("td", { class: "datum" }, a.datum), el("td", {}, a.konto_id),
        kronor(a.bank_ore), kronor(a.bokfort_ore), kronor(a.bank_ore - a.bokfort_ore), el("td", {}, a.forklaring)))))),
  ];
}

function nyAvstamning({ foretag, valt, bankkonton, konto, klar }) {
  if (bankkonton.length === 0) return [el("p", {}, "Företaget har inget bankkonto.")];
  const kontoval = lista("Konto", "konto", bankkonton);
  if (bankkonton.some(([nummer]) => String(nummer) === konto)) kontoval.querySelector("select").value = konto;
  return medGranskning({
    foretag,
    kommando: "skapa_avstamning",
    rubrik: "Kontrollera avstämningen",
    knapp: "Spara avstämningen",
    faltlista: [
      el("div", { class: "faltrad" }, kontoval,
        falt("Datum", "datum", { type: "date", required: true, min: valt.start, max: valt.slut, value: valt.slut < idag() ? valt.slut : idag() }),
        falt("Saldo enligt kontoutdraget", "saldo", { required: true, inputmode: "decimal", autocomplete: "off" })),
      falt("Vad skillnaden beror på", "forklaring", {}, "Bara om saldot inte stämmer med bokföringen och felet inte går att rätta"),
    ],
    uppgifter: (data) => ({
      ar_id: valt.id, konto: Number(data.get("konto")), datum: data.get("datum"),
      bank_ore: tillOre(data.get("saldo"), { negativt: true }), forklaring: data.get("forklaring"),
    }),
    lasFast: (payload, a) => ({ ...payload, bokfort_ore: a.bokfort_ore }),
    visa: (a) => [
      el("dl", {}, [["Konto", a.konto_id], ["Datum", a.datum], ["Enligt banken", `${kr(a.bank_ore)} kr`], ["Bokfört", `${kr(a.bokfort_ore)} kr`],
        a.bank_ore !== a.bokfort_ore && ["Skillnad", `${kr(a.bank_ore - a.bokfort_ore)} kr`], a.forklaring && ["Förklaring", a.forklaring]]
        .filter(Boolean).flatMap(([namn, varde]) => [el("dt", {}, namn), el("dd", {}, varde)])),
      el("p", {}, a.bank_ore === a.bokfort_ore ? "Saldot stämmer. " : "", "En sparad avstämning kan inte ändras, men du kan göra en ny."),
    ],
    klar,
  });
}

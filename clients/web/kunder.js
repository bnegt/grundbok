import { hamta, utfor } from "./api.js";
import { el, falt, formular, idag } from "./dom.js";
import { importera } from "./kundimport.js";

export function kunder(sida) {
  if (sida.del === "ny") return nyKund(sida);
  if (sida.del === "importera") return importera(sida);
  return sida.del ? visaKund(sida) : listan(sida);
}

async function listan({ foretag, adress, farSkriva }) {
  const alla = await hamta(`/companies/${foretag.id}/customers`);
  return [
    el("div", { class: "rubrikrad" }, el("h1", {}, "Kunder"),
      farSkriva && el("a", { class: "knapp", href: `${adress}/ny` }, "Ny kund")),
    el("nav", { class: "flikar", "aria-label": "Import och export" },
      farSkriva && el("a", { href: `${adress}/importera` }, "Importera från fil"),
      alla.length > 0 && el("a", { href: `/api/v1/companies/${foretag.id}/customers/export`, download: `kunder-${idag()}.csv` }, "Exportera till fil")),
    alla.length === 0 ? el("p", {}, "Inga kunder än.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Namn", "Ort", "E-post"].map((t) => el("th", { scope: "col" }, t)))),
      el("tbody", {}, alla.map((k) => el("tr", {},
        el("td", {}, el("a", { href: `${adress}/${k.id}` }, k.namn), !k.aktiv && " (används inte)"),
        el("td", {}, k.ort), el("td", { class: "bryt" }, k.epost)))))),
  ];
}

const faltlista = (k = {}) => [
  falt("Namn", "namn", { required: true, value: k.namn, autofocus: !k.id }),
  falt("Adress", "adress", { value: k.adress }),
  el("div", { class: "faltrad" }, falt("Postnummer", "postnr", { value: k.postnr }), falt("Ort", "ort", { value: k.ort })),
  falt("Land", "land", { value: k.land }, "Bara för kunder utanför Sverige"),
  falt("E-post", "epost", { type: "email", value: k.epost }),
  falt("Referens", "referens", { value: k.referens }, "Den person hos kunden som fakturan gäller"),
  el("div", { class: "faltrad" }, falt("Organisationsnummer", "orgnr", { value: k.orgnr }),
    falt("Momsregistreringsnummer", "momsregnr", { value: k.momsregnr }, "Krävs när kunden själv ska redovisa momsen")),
];

function nyKund({ foretag, adress, farSkriva, fraga, gaTill }) {
  if (!farSkriva) throw new Error("Du får läsa men inte ändra i det här företaget");
  return [
    el("p", {}, el("a", { href: adress }, "Alla kunder")),
    el("h1", {}, "Ny kund"),
    formular("Spara", faltlista(), async (data) => {
      const k = await utfor(foretag.id, "skapa_kund", Object.fromEntries(data));
      gaTill(fraga.has("faktura") ? `#/${foretag.id}/fakturor/ny?kund=${k.id}` : adress);
    }),
  ];
}

async function visaKund({ foretag, del, adress, farSkriva, gaTill }) {
  const k = await hamta(`/companies/${foretag.id}/customers/${encodeURIComponent(del)}`);
  const huvud = [
    el("p", {}, el("a", { href: adress }, "Alla kunder")),
    el("div", { class: "rubrikrad" }, el("h1", {}, k.namn),
      farSkriva && k.aktiv && el("a", { class: "knapp", href: `#/${foretag.id}/fakturor/ny?kund=${k.id}` }, "Ny faktura")),
  ];
  if (!farSkriva) {
    const uppgift = (namn, varde) => varde && [el("dt", {}, namn), el("dd", {}, varde)];
    return [...huvud, el("dl", {}, uppgift("Adress", [k.adress, `${k.postnr} ${k.ort}`.trim(), k.land].filter(Boolean).join(", ")),
      uppgift("E-post", k.epost), uppgift("Organisationsnummer", k.orgnr), uppgift("Referens", k.referens))];
  }
  return [...huvud,
    formular("Spara", [
      ...faltlista(k),
      falt("Betalningsvillkor i dagar", "villkor", { type: "number", min: 0, value: k.betalningsvillkor ?? "" },
        "Lämna tomt för företagets vanliga villkor"),
      el("div", { class: "val" }, el("label", {}, el("input", { type: "checkbox", name: "aktiv", checked: k.aktiv }),
        "Kunden kan väljas på nya fakturor")),
    ], async (data) => {
      const { villkor, aktiv, ...uppgifter } = Object.fromEntries(data);
      await utfor(foretag.id, "uppdatera_kund", {
        kund_id: k.id, ...uppgifter, aktiv: aktiv !== undefined, ...(villkor !== "" && { betalningsvillkor: Number(villkor) }),
      });
      gaTill(adress);
    }),
    el("p", {}, "En faktura som redan är utfärdad behåller de gamla uppgifterna."),
  ];
}

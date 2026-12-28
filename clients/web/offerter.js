import { hamta, utfor } from "./api.js";
import { el, falt, formular, handling, idag, lista } from "./dom.js";
import { radredigerare, radtabell } from "./fakturor.js";

const SLAG = { offert: "Offert", foljesedel: "Följesedel" };
const SVAR = { "": "Inget svar än", ja: "Ja", nej: "Nej" };
const URVAL = {
  oppna: ["Offerter utan svar", (d) => d.slag === "offert" && d.nummer && !d.svar],
  utkast: ["Utkast", (d) => !d.nummer],
  offerter: ["Alla offerter", (d) => d.slag === "offert"],
  foljesedlar: ["Alla följesedlar", (d) => d.slag === "foljesedel"],
};

export function offerter(sida) {
  if (sida.del === "ny") return nytt(sida);
  return sida.del ? visaDokument(sida) : listan(sida);
}

const heter = (d) => (d.nummer ? `${SLAG[d.slag]} ${d.nummer}` : `Utkast till ${SLAG[d.slag].toLowerCase()}`);

function status(d) {
  if (!d.nummer) return "Utkast";
  if (d.faktura_id) return "Hör till en faktura";
  if (d.slag !== "offert") return "Utfärdad";
  if (!d.svar && d.giltig_till < idag()) return "Har gått ut";
  return d.svar ? `Svar: ${SVAR[d.svar].toLowerCase()}` : SVAR[""];
}

async function listan({ foretag, fraga, adress, farSkriva, gaTill }) {
  const [alla, kunder] = await Promise.all([hamta(`/companies/${foretag.id}/documents`), hamta(`/companies/${foretag.id}/customers`)]);
  const namn = new Map(kunder.map((k) => [k.id, k.namn]));
  const urval = Object.hasOwn(URVAL, fraga.get("visa") ?? "") ? fraga.get("visa") : "oppna";
  const valda = alla.filter(URVAL[urval][1]);
  return [
    el("div", { class: "rubrikrad" }, el("h1", {}, "Offerter och följesedlar"), farSkriva && el("div", { class: "knappar" },
      el("a", { class: "knapp", href: `${adress}/ny` }, "Ny offert"), el("a", { class: "knapp", href: `${adress}/ny?slag=foljesedel` }, "Ny följesedel"))),
    el("p", {}, el("select", { "aria-label": "Visa", onchange: (e) => gaTill(`${adress}?visa=${e.target.value}`) },
      Object.entries(URVAL).map(([varde, [text, passar]]) =>
        el("option", { value: varde, selected: varde === urval }, `${text} (${alla.filter(passar).length})`)))),
    valda.length === 0 ? el("p", {}, "Här finns inget just nu.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Dokument", "Kund", "Datum", "Giltig till", "Status"].map((t) => el("th", { scope: "col" }, t)))),
      el("tbody", {}, valda.map((d) => el("tr", {}, el("td", {}, el("a", { href: `${adress}/${d.id}` }, heter(d))),
        el("td", {}, namn.get(d.kund_id)), el("td", { class: "datum" }, d.datum ?? ""), el("td", { class: "datum" }, d.giltig_till ?? ""),
        el("td", {}, status(d))))))),
  ];
}

const hamtaGrund = (foretag) => Promise.all([hamta(`/companies/${foretag.id}`), hamta(`/companies/${foretag.id}/customers`)]);

/** Formuläret för ett utkast, nytt eller befintligt. */
function utkastformular({ slag, foretaget, kunder, vald, detalj, spara }) {
  const d = detalj?.dokument;
  const offert = slag === "offert";
  const valbara = kunder.filter((k) => k.aktiv || k.id === vald);
  const { ruta, las } = radredigerare(foretaget.momsregistrerad, detalj?.rader, offert);
  const kund = lista("Kund", "kund", valbara.map((k) => [k.id, k.namn]), { onchange: (e) => {
    form.elements.er_referens.value = kunder.find((k) => k.id === Number(e.target.value)).referens;
  } });
  const start = vald ?? valbara[0].id;
  kund.querySelector("select").value = start;
  const leverans = el("textarea", { id: "leveransadress", name: "leveransadress", rows: 3 });
  leverans.value = d?.leveransadress ?? "";
  const form = formular("Spara utkast", [
    kund, ruta,
    el("div", { class: "faltrad" },
      falt("Datum", "datum", { type: "date", value: d?.datum ?? "" }, "Tomt ger datumet då dokumentet får sitt nummer"),
      offert && falt("Giltig till", "giltig_till", { type: "date", value: d?.giltig_till ?? "" }, "Tomt följer inställningen i mallen")),
    el("div", { class: "faltrad" },
      falt("Kundens referens", "er_referens", { value: d?.er_referens ?? kunder.find((k) => k.id === start)?.referens }),
      falt("Märkning", "markning", { value: d?.markning }, "Till exempel ett projekt eller ordernummer")),
    falt("Meddelande", "meddelande", { value: d?.meddelande }),
    el("div", { class: "falt" }, el("label", { for: "leveransadress" }, "Leveransadress"), leverans,
      el("small", {}, "Bara om den inte är kundens vanliga adress")),
    el("div", { class: "faltrad" }, falt("Fraktsätt", "fraktsatt", { value: d?.fraktsatt }),
      falt("Kolli", "kolli", { value: d?.kolli }), falt("Vikt", "vikt", { value: d?.vikt })),
  ], async (data) => {
    const { kund: kundId, datum, giltig_till, ...texter } = Object.fromEntries(data);
    // Ett nytt utkast utelämnar tomma datum. I ett sparat tar tom text bort datumet.
    const datumen = Object.entries({ datum, giltig_till }).filter(([, v]) => v || (d && v !== undefined));
    await spara({ kund_id: Number(kundId), rader: las(), ...texter, ...Object.fromEntries(datumen) });
  });
  return form;
}

async function nytt({ foretag, fraga, adress, farSkriva, gaTill }) {
  if (!farSkriva) throw new Error("Du får läsa men inte ändra i det här företaget");
  const slag = fraga.get("slag") === "foljesedel" ? "foljesedel" : "offert";
  const [foretaget, kunder] = await hamtaGrund(foretag);
  const huvud = [el("p", {}, el("a", { href: adress }, "Alla offerter och följesedlar")), el("h1", {}, `Ny ${SLAG[slag].toLowerCase()}`)];
  if (!kunder.some((k) => k.aktiv)) {
    return [...huvud, el("p", {}, "Du behöver en kund först. ", el("a", { href: `#/${foretag.id}/kunder/ny` }, "Lägg till en ny kund"))];
  }
  let skickat;
  return [...huvud, utkastformular({
    slag, foretaget, kunder, vald: kunder.find((k) => k.id === Number(fraga.get("kund")))?.id,
    spara: async (uppgifter) => {
      // Ett nytt försök med samma uppgifter ger inte två utkast
      const denna = JSON.stringify(uppgifter);
      if (skickat?.denna !== denna) skickat = { denna, nyckel: crypto.randomUUID() };
      gaTill(`${adress}/${(await utfor(foretag.id, "skapa_dokument_utkast", { slag, ...uppgifter }, skickat.nyckel)).id}`);
    },
  })];
}

async function visaDokument({ foretag, del, fraga, adress, farSkriva, gaTill }) {
  const [detalj, [foretaget, kunder]] = await Promise.all([
    hamta(`/companies/${foretag.id}/documents/${encodeURIComponent(del)}`), hamtaGrund(foretag)]);
  const { dokument: d, rader, summor } = detalj;
  const har = `${adress}/${d.id}`;
  const offert = d.slag === "offert";
  if (!d.nummer && farSkriva && fraga.has("andra")) {
    return [el("p", {}, el("a", { href: har }, "Tillbaka")), el("h1", {}, "Ändra utkast"), utkastformular({
      slag: d.slag, foretaget, kunder, vald: d.kund_id, detalj,
      spara: async (uppgifter) => {
        await utfor(foretag.id, "uppdatera_dokument_utkast", { dokument_id: d.id, ...uppgifter });
        gaTill(har);
      },
    })];
  }
  const uppgift = (namn, varde) => varde && [el("dt", {}, namn), el("dd", {}, varde)];
  const kor = (kommando, uppgifter = {}) => utfor(foretag.id, kommando, { dokument_id: d.id, ...uppgifter });
  const innehall = [
    el("p", {}, el("a", { href: adress }, "Alla offerter och följesedlar")),
    el("div", { class: "rubrikrad" }, el("h1", {}, `${heter(d)} till ${kunder.find((k) => k.id === d.kund_id).namn}`),
      !d.nummer && farSkriva && el("a", { class: "knapp", href: `${har}?andra` }, "Ändra")),
    el("dl", {}, uppgift("Status", status(d)), uppgift("Datum", d.datum), uppgift("Giltig till", d.giltig_till),
      uppgift("Kundens svar", offert && d.nummer && SVAR[d.svar]),
      uppgift("Kundens referens", d.er_referens), uppgift("Märkning", d.markning), uppgift("Leveransadress", d.leveransadress),
      uppgift("Fraktsätt", d.fraktsatt), uppgift("Kolli", d.kolli), uppgift("Vikt", d.vikt), uppgift("Meddelande", d.meddelande),
      uppgift("Gjord av", d.fran_id && el("a", { href: `${adress}/${d.fran_id}` }, "Visa offerten")),
      uppgift("Faktura", d.faktura_id && el("a", { href: `#/${foretag.id}/fakturor/${d.faktura_id}` }, "Visa fakturan"))),
    radtabell(rader, summor),
    el("p", {}, el("a", { href: `/api/v1/companies/${foretag.id}/documents/${d.id}/pdf`, target: "_blank", rel: "noopener" },
      d.nummer ? "Öppna som PDF" : "Förhandsgranska som PDF")),
  ];
  if (!farSkriva) return innehall;
  if (!d.nummer) {
    return [...innehall, el("h2", {}, `Utfärda ${offert ? "offerten" : "följesedeln"}`),
      el("p", {}, "Då får den ett nummer och kan inte längre ändras. Skicka sedan PDF-filen till kunden. Inget bokförs."),
      formular("Utfärda", [falt("Datum", "datum", { type: "date", required: true, value: d.datum ?? idag() })], async (data) => {
        await kor("utfarda_dokument", { datum: data.get("datum") });
        gaTill(har);
      }),
      handling("Ta bort utkastet", async () => {
        await kor("ta_bort_dokument_utkast");
        gaTill(`${adress}?visa=utkast`);
      }, { fraga: "Ta bort utkastet?" })];
  }
  const svara = (svar, text) => handling(text, async () => {
    await kor("svara_pa_offert", { svar });
    gaTill(har);
  });
  const nyttAv = (text, kommando) => handling(text, async () => gaTill(`${adress}/${(await kor(kommando)).id}`));
  return [...innehall,
    offert && el("section", {}, el("h2", {}, "Kundens svar"), el("div", { class: "knappar" },
      d.svar !== "ja" && svara("ja", "Kunden tackade ja"), d.svar !== "nej" && !d.faktura_id && svara("nej", "Kunden tackade nej"),
      d.svar && svara("oppen", "Ta bort svaret"))),
    el("h2", {}, "Gå vidare"),
    el("div", { class: "knappar" },
      !d.faktura_id && handling("Gör en faktura", async () =>
        gaTill(`#/${foretag.id}/fakturor/${(await kor("gor_faktura_av_dokument")).id}`), { klass: "" }),
      offert && nyttAv("Gör en följesedel", "gor_foljesedel"), nyttAv("Kopiera till ett nytt utkast", "kopiera_dokument")),
  ];
}

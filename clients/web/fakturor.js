import { hamta, utfor } from "./api.js";
import { el, falt, formular, handling, idag, kr, lista, tillOre, tillTusendelar } from "./dom.js";
import { saknas } from "./foretag.js";
import { forhandsvisning, medGranskning } from "./granskning.js";

const SATSER = [[25, "25 %"], [12, "12 %"], [6, "6 %"], [0, "0 %"]];
const URVAL = {
  obetalda: ["Obetalda", (f, kvar) => kvar.has(f.id)],
  utkast: ["Utkast", (f) => !f.nummer],
  alla: ["Alla", () => true],
};

export function fakturor(sida) {
  if (sida.del === "ny") return nyFaktura(sida);
  return sida.del ? visaFaktura(sida) : listan(sida);
}

/** Det som är kvar att betala på varje obetald faktura, i ören. */
async function hamtaKvar(foretag) {
  // Med en dag långt fram kommer även fakturor med senare datum än i dag med
  const { grupper } = await hamta(`/companies/${foretag.id}/ledger/receivables?dag=9999-12-31`);
  return new Map(grupper.flatMap((g) => g.poster).filter((p) => p.ore > 0).map((p) => [p.id, p.ore]));
}

const heter = (f) => !f.nummer ? "Utkast" : `${f.krediterar_id ? "Kreditfaktura" : "Faktura"} ${f.nummer}`;

function status(f, kvar) {
  if (!f.nummer) return "Utkast";
  if (f.krediterar_id) return "Kreditfaktura";
  if (!kvar.has(f.id)) return "Reglerad";
  return f.forfallodatum < idag() ? "Förfallen" : "Obetald";
}

async function listan({ foretag, fraga, adress, farSkriva, gaTill }) {
  const [alla, kunder, kvar] = await Promise.all([
    hamta(`/companies/${foretag.id}/invoices`), hamta(`/companies/${foretag.id}/customers`), hamtaKvar(foretag)]);
  const namn = new Map(kunder.map((k) => [k.id, k.namn]));
  const urval = Object.hasOwn(URVAL, fraga.get("visa") ?? "") ? fraga.get("visa") : "obetalda";
  const passar = (nyckel) => alla.filter((f) => URVAL[nyckel][1](f, kvar));
  const valda = passar(urval);
  const rubriker = ["Nr", "Kund", "Datum", "Förfaller", "Kvar att betala", "Status"];
  return [
    el("div", { class: "rubrikrad" }, el("h1", {}, "Fakturor"),
      farSkriva && el("a", { class: "knapp", href: `${adress}/ny` }, "Ny faktura")),
    el("p", {}, el("select", { "aria-label": "Visa", onchange: (e) => gaTill(`${adress}?visa=${e.target.value}`) },
      Object.entries(URVAL).map(([varde, [text]]) =>
        el("option", { value: varde, selected: varde === urval }, `${text} (${passar(varde).length})`)))),
    valda.length === 0 ? el("p", {}, "Här finns inget just nu.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, rubriker.map((t) => el("th", { scope: "col", class: t.startsWith("Kvar") && "tal" }, t)))),
      el("tbody", {}, valda.map((f) => el("tr", {},
        el("td", {}, el("a", { href: `${adress}/${f.id}` }, f.nummer ?? "Utkast")), el("td", {}, namn.get(f.kund_id)),
        el("td", { class: "datum" }, f.datum ?? ""), el("td", { class: "datum" }, f.forfallodatum ?? ""),
        el("td", { class: "tal" }, kvar.has(f.id) && kr(kvar.get(f.id))), el("td", {}, status(f, kvar))))))),
  ];
}

const antalstext = (tusendelar) => String(tusendelar / 1000).replace(".", ",");

/** Inmatning av rader. Ger tillbaka rutan och en funktion som läser raderna. Bara en följesedel får sakna pris. */
export function radredigerare(medMoms, rader, prisKravs = true) {
  const kropp = el("tbody");
  const las = () => {
    const klara = [...kropp.rows].map((tr) => {
      const [beskrivning, antal, enhet, pris, sats] = [...tr.querySelectorAll("input, select")].map((i) => i.value.trim());
      if (!beskrivning && !pris) return null;
      if (!beskrivning) throw new Error("Skriv vad raden gäller");
      if (!pris && prisKravs) throw new Error(`Ange ett pris för ”${beskrivning}”`);
      return {
        beskrivning, enhet, antal_tusendelar: tillTusendelar(antal), apris_ore: tillOre(pris, { negativt: true }),
        momssats: Number(sats ?? 0), extern_artikel_ref: tr.dataset.artikel ?? "",
      };
    }).filter(Boolean);
    if (klara.length === 0) throw new Error("Lägg till minst en rad");
    return klara;
  };
  const lagg = (r) => {
    const ruta = (etikett, value, egenskaper) =>
      el("td", {}, el("input", { "aria-label": etikett, value, autocomplete: "off", ...egenskaper }));
    const sats = medMoms && el("select", { "aria-label": "Moms" }, SATSER.map(([v, t]) =>
      el("option", { value: v, selected: v === (r?.momssats ?? 25) }, t)));
    const tr = el("tr", { "data-artikel": r?.extern_artikel_ref },
      ruta("Beskrivning", r?.beskrivning ?? "", { class: "bred" }),
      ruta("Antal", r ? antalstext(r.antal_tusendelar) : "1", { inputmode: "decimal", class: "tal" }),
      ruta("Enhet", r?.enhet ?? "st"),
      ruta("Pris per enhet", r ? kr(r.apris_ore) : "", { inputmode: "decimal", class: "tal" }),
      sats && el("td", {}, sats),
      el("td", {}, el("button", { type: "button", class: "lank", onclick: () => tr.remove() }, "Ta bort")));
    kropp.append(tr);
  };
  (rader ?? [null]).forEach(lagg);
  const ruta = el("fieldset", {}, el("legend", {}, "Rader"),
    el("div", { class: "rulla" }, el("table", {}, el("thead", {}, el("tr", {},
      el("th", { scope: "col" }, "Beskrivning"), el("th", { scope: "col", class: "tal" }, "Antal"),
      el("th", { scope: "col" }, "Enhet"), el("th", { scope: "col", class: "tal" }, medMoms ? "Pris utan moms" : "Pris"),
      medMoms && el("th", { scope: "col" }, "Moms"), el("td"))), kropp)),
    el("button", { type: "button", class: "lank", onclick: () => {
      lagg(null);
      kropp.lastElementChild.querySelector("input").focus();
    } }, "Lägg till rad"));
  return { ruta, las };
}

/** Formuläret för ett utkast, nytt eller befintligt. */
function utkastformular({ foretaget, kunder, vald, detalj, spara }) {
  const f = detalj?.faktura;
  const valbara = kunder.filter((k) => k.aktiv || k.id === vald);
  const { ruta, las } = radredigerare(foretaget.momsregistrerad, detalj?.rader);
  const villkor = (id) => kunder.find((k) => k.id === id)?.betalningsvillkor ?? foretaget.betalningsvillkor;
  const kund = lista("Kund", "kund", valbara.map((k) => [k.id, k.namn]), { onchange: (e) => {
    const k = kunder.find((x) => x.id === Number(e.target.value));
    form.elements.villkor.value = villkor(k.id);
    form.elements.referens.value = k.referens;
  } });
  const start = vald ?? valbara[0].id;
  kund.querySelector("select").value = start;
  const form = formular("Spara utkast", [
    kund, ruta,
    el("div", { class: "faltrad" },
      falt("Betalningsvillkor i dagar", "villkor", { type: "number", min: 0, required: true, value: f?.betalningsvillkor ?? villkor(start) }),
      falt("Kundens referens", "referens", { value: f?.er_referens ?? kunder.find((k) => k.id === start)?.referens })),
    falt("Leveransdatum", "leveransdatum", { type: "date", value: f?.leveransdatum ?? "" },
      "När varan eller tjänsten levererades, om det inte är samma dag som fakturadatumet"),
    falt("Meddelande", "meddelande", { value: f?.meddelande }),
    foretaget.momsregistrerad && falt("Varför raden är utan moms", "momstext", { value: f?.momstext },
      "Krävs när en rad har 0 % moms, till exempel ”Omvänd betalningsskyldighet”"),
  ], async (data) => {
    const rader = las();
    const momstext = (data.get("momstext") ?? "").trim();
    if (foretaget.momsregistrerad && !momstext && rader.some((r) => r.momssats === 0)) {
      throw new Error("Skriv varför raden med 0 % är utan moms. Det måste stå på fakturan.");
    }
    await spara({
      kund_id: Number(data.get("kund")), betalningsvillkor: Number(data.get("villkor")), rader,
      er_referens: data.get("referens"), meddelande: data.get("meddelande"), momstext,
      // Tomt tar bort datumet från ett sparat utkast
      ...((f || data.get("leveransdatum")) && { leveransdatum: data.get("leveransdatum") }),
    });
  });
  return form;
}

const hamtaGrund = (foretag) => Promise.all([hamta(`/companies/${foretag.id}`), hamta(`/companies/${foretag.id}/customers`)]);

async function nyFaktura({ foretag, fraga, adress, farSkriva, gaTill }) {
  if (!farSkriva) throw new Error("Du får läsa men inte ändra i det här företaget");
  const [foretaget, kunder] = await hamtaGrund(foretag);
  const huvud = [el("p", {}, el("a", { href: adress }, "Alla fakturor")), el("h1", {}, "Ny faktura")];
  const nyKund = el("a", { href: `#/${foretag.id}/kunder/ny?faktura` }, "Lägg till en ny kund");
  if (!kunder.some((k) => k.aktiv)) return [...huvud, el("p", {}, "Fakturan behöver en kund. ", nyKund)];
  let skickat;
  return [...huvud, el("p", {}, nyKund), utkastformular({
    foretaget, kunder, vald: kunder.find((k) => k.id === Number(fraga.get("kund")))?.id,
    spara: async (uppgifter) => {
      // Ett nytt försök med samma uppgifter ger inte två utkast. Ändrade uppgifter är ett nytt kommando.
      const denna = JSON.stringify(uppgifter);
      if (skickat?.denna !== denna) skickat = { denna, nyckel: crypto.randomUUID() };
      gaTill(`${adress}/${(await utfor(foretag.id, "skapa_faktura_utkast", uppgifter, skickat.nyckel)).id}`);
    },
  })];
}

export function radtabell(rader, summor) {
  const summa = (namn, ore, klass) => el("tr", { class: klass }, el("th", { scope: "row", colspan: 4 }, namn), el("td", { class: "tal" }, kr(ore)));
  const kolumner = ["Beskrivning", "Antal", "Pris", "Moms", "Belopp"];
  return el("div", { class: "rulla" }, el("table", {},
    el("thead", {}, el("tr", {}, kolumner.map((t) => el("th", { scope: "col", class: t !== "Beskrivning" && "tal" }, t)))),
    el("tbody", {}, rader.map((r) => el("tr", {}, el("td", {}, r.beskrivning),
      el("td", { class: "tal" }, `${antalstext(r.antal_tusendelar)} ${r.enhet}`), el("td", { class: "tal" }, kr(r.apris_ore)),
      el("td", { class: "tal" }, `${r.momssats} %`), el("td", { class: "tal" }, kr(r.netto_ore))))),
    el("tfoot", {}, summa("Summa utan moms", summor.netto),
      summor.satser.filter(([sats]) => sats > 0).map(([sats, , moms]) => summa(`Moms ${sats} %`, moms)),
      summa("Totalt", summor.total, "summa"))));
}

const sammanfattning = ({ faktura: f, summor, verifikation }) => [
  el("dl", {}, [["Nummer", f.nummer], ["Datum", f.datum], ["Förfaller", f.forfallodatum], ["Totalt", `${kr(summor.total)} kr`]]
    .flatMap(([namn, varde]) => [el("dt", {}, namn), el("dd", {}, varde)])),
  ...(verifikation ? forhandsvisning(null, verifikation)
    : [el("p", {}, "Inget bokförs nu. Med kontantmetoden bokförs fakturan när den betalas.")]),
];

async function visaFaktura(sida) {
  const { foretag, del, fraga, adress, farSkriva, gaTill } = sida;
  const [detalj, [foretaget, kunder]] = await Promise.all([
    hamta(`/companies/${foretag.id}/invoices/${encodeURIComponent(del)}`), hamtaGrund(foretag)]);
  const { faktura: f, rader, summor } = detalj;
  const kund = kunder.find((k) => k.id === f.kund_id);
  const har = `${adress}/${f.id}`;
  const pdf = el("a", { href: `/api/v1/companies/${foretag.id}/invoices/${f.id}/pdf`, target: "_blank", rel: "noopener" },
    f.nummer ? "Öppna som PDF" : "Förhandsgranska som PDF");
  const huvud = (...knappar) => [el("p", {}, el("a", { href: adress }, "Alla fakturor")),
    el("div", { class: "rubrikrad" }, el("h1", {}, `${heter(f)} till ${kund.namn}`), el("div", { class: "knappar" }, knappar))];

  if (!f.nummer && farSkriva && fraga.has("andra")) {
    return [el("p", {}, el("a", { href: har }, "Tillbaka")), el("h1", {}, "Ändra utkast"), utkastformular({
      foretaget, kunder, vald: f.kund_id, detalj,
      spara: async (uppgifter) => {
        await utfor(foretag.id, "uppdatera_faktura_utkast", { faktura_id: f.id, ...uppgifter });
        gaTill(har);
      },
    })];
  }

  const kvar = f.nummer && !f.krediterar_id ? await hamtaKvar(foretag) : new Map();
  const uppgift = (namn, varde) => varde && [el("dt", {}, namn), el("dd", {}, varde)];
  const uppgifter = el("dl", {}, uppgift("Status", status(f, kvar)), uppgift("Datum", f.datum), uppgift("Leveransdatum", f.leveransdatum),
    uppgift("Förfaller", f.forfallodatum), uppgift("Betalningsvillkor", !f.nummer && `${f.betalningsvillkor} dagar`),
    uppgift("Kvar att betala", kvar.has(f.id) && `${kr(kvar.get(f.id))} kr`),
    uppgift("Krediterar", f.krediterar_id && el("a", { href: `${adress}/${f.krediterar_id}` }, "Visa den ursprungliga fakturan")),
    uppgift("Kundens referens", f.er_referens), uppgift("Meddelande", f.meddelande), uppgift("Utan moms", f.momstext),
    uppgift("Bokföring", f.nummer && el("a", {
      href: `#/${foretag.id}/verifikationer?${new URLSearchParams({ q: `Faktura ${f.nummer}` })}` }, "Sök verifikationerna")));
  const innehall = [uppgifter, radtabell(rader, summor), el("p", {}, pdf)];
  if (!farSkriva) return [...huvud(), ...innehall];
  if (!f.nummer) return [...huvud(el("a", { class: "knapp", href: `${har}?andra` }, "Ändra")), ...innehall,
    ...utfarda(sida, f, saknas(foretaget, kund))];
  if (f.krediterar_id) return [...huvud(), ...innehall];
  return [...huvud(), ...innehall,
    handling("Gör en följesedel", async () => {
      const d = await utfor(foretag.id, "gor_foljesedel", { faktura_id: f.id });
      gaTill(`#/${foretag.id}/offerter/${d.id}`);
    }),
    ...(kvar.has(f.id) ? await betala(sida, f, kvar.get(f.id)) : []), ...kreditera(sida, f, rader, foretaget)];
}

function utfarda({ foretag, adress, farAdministrera, gaTill }, f, brister) {
  const fel = el("p", { class: "fel", role: "alert" });
  return [
    el("h2", {}, "Utfärda fakturan"),
    el("p", {}, "Då får den ett nummer och kan inte längre ändras. Skicka sedan PDF-filen till kunden."),
    brister.length > 0 && el("p", { class: "obs" }, `Det här saknas på fakturan: ${brister.join(", ")}. Fyll i det först, om inte fakturan får vara förenklad. `,
      farAdministrera && el("a", { href: `#/${foretag.id}/foretag` }, "Företagets uppgifter"), farAdministrera && " ",
      el("a", { href: `#/${foretag.id}/kunder/${f.kund_id}` }, "Kundens uppgifter")),
    ...medGranskning({
      foretag, kommando: "utfarda_faktura", rubrik: "Så här blir fakturan", knapp: "Utfärda",
      faltlista: [falt("Fakturadatum", "datum", { type: "date", required: true, value: idag() })],
      uppgifter: (data) => ({ faktura_id: f.id, datum: data.get("datum") }),
      visa: sammanfattning,
      klar: () => gaTill(`${adress}/${f.id}`),
    }),
    el("button", { type: "button", class: "lank", onclick: async () => {
      if (!confirm("Ta bort utkastet?")) return;
      try {
        await utfor(foretag.id, "ta_bort_faktura_utkast", { faktura_id: f.id });
        gaTill(`${adress}?visa=utkast`);
      } catch (e) {
        fel.textContent = e.message;
      }
    } }, "Ta bort utkastet"), fel,
  ];
}

async function betala({ foretag, adress, gaTill }, f, kvar) {
  const [bankkonton, konton] = await Promise.all([
    hamta(`/companies/${foretag.id}/bank/accounts`), hamta(`/companies/${foretag.id}/accounts`)]);
  const namn = (nummer) => konton.find((k) => k.nummer === nummer)?.namn ?? "Bankkonto";
  return [
    el("h2", {}, "Registrera betalning"),
    ...medGranskning({
      foretag, kommando: "betala_kundfaktura",
      faltlista: [el("div", { class: "faltrad" },
        falt("Dagen då pengarna kom", "datum", { type: "date", required: true, value: idag() }),
        falt("Belopp", "belopp", { required: true, inputmode: "decimal", value: kr(kvar) }),
        lista("Konto", "konto", bankkonton.map((b) => [b.konto_id, `${b.konto_id} ${namn(b.konto_id)}`])))],
      uppgifter: (data) => ({
        faktura_id: f.id, datum: data.get("datum"), belopp: tillOre(data.get("belopp")), bankkonto: Number(data.get("konto")),
      }),
      visa: (p) => forhandsvisning(null, p),
      klar: () => gaTill(`${adress}/${f.id}`),
    }),
  ];
}

function kreditera({ foretag, adress, gaTill }, f, rader, foretaget) {
  const { ruta, las } = radredigerare(foretaget.momsregistrerad || rader.some((r) => r.momssats > 0), rader);
  ruta.hidden = true;
  const val = (varde, etikett, vald) => el("label", {}, el("input", {
    type: "radio", name: "slag", value: varde, checked: vald, onchange: () => { ruta.hidden = varde === "allt"; },
  }), etikett);
  return [el("details", {}, el("summary", {}, "Kreditera fakturan"),
    el("p", {}, "En utfärdad faktura ändras aldrig. Kreditfakturan tar bort hela eller en del av den."),
    ...medGranskning({
      foretag, kommando: "kreditera_faktura", rubrik: "Så här blir kreditfakturan", knapp: "Utfärda kreditfaktura",
      faltlista: [
        falt("Datum", "datum", { type: "date", required: true, value: idag() }),
        el("fieldset", { class: "val" }, el("legend", {}, "Vad ska krediteras?"),
          val("allt", "Hela fakturan", true), val("del", "En del. Ändra raderna till det som ska krediteras.", false)),
        ruta,
      ],
      uppgifter: (data) => ({
        faktura_id: f.id, datum: data.get("datum"), ...(data.get("slag") === "del" && { rader: las() }),
      }),
      visa: sammanfattning,
      klar: (k) => gaTill(`${adress}/${k.id}`),
    }))];
}

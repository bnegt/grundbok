import { hamta } from "./api.js";
import { el, kr, tidpunkt } from "./dom.js";
import { forhandsvisning, medGranskning } from "./granskning.js";
import { arsval, hamtaAr } from "./oversikt.js";
import { reskontra } from "./reskontra.js";

// Rapporterna som går att visa för en del av året
const MED_PERIOD = ["resultat", "balans", "huvudbok"];

const RAPPORTER = {
  resultat: ["Resultaträkning", resultat],
  balans: ["Balansräkning", balans],
  grundbok: ["Grundbok", grundbok],
  huvudbok: ["Huvudbok", huvudbok],
  reskontra: ["Reskontra", reskontra],
  moms: ["Moms", moms],
};

// Skatteverkets rutor i momsdeklarationen
const RUTOR = {
  "05": "Momspliktig försäljning",
  10: "Utgående moms 25 %",
  11: "Utgående moms 12 %",
  12: "Utgående moms 6 %",
  20: "Inköp av varor från annat EU-land",
  21: "Inköp av tjänster från annat EU-land",
  22: "Inköp av tjänster från land utanför EU",
  23: "Inköp av varor i Sverige som köparen är betalningsskyldig för",
  24: "Övriga inköp av tjänster i Sverige som köparen är betalningsskyldig för",
  30: "Utgående moms 25 % på inköp i ruta 20–24",
  31: "Utgående moms 12 % på inköp i ruta 20–24",
  32: "Utgående moms 6 % på inköp i ruta 20–24",
  35: "Försäljning av varor till annat EU-land",
  36: "Försäljning av varor utanför EU",
  39: "Försäljning av tjänster till annat EU-land",
  40: "Övrig försäljning av tjänster som tillhandahållits utomlands",
  41: "Försäljning när köparen är betalningsskyldig i Sverige",
  42: "Övrig försäljning med mera",
  48: "Ingående moms att dra av",
  49: "Moms att betala eller få tillbaka",
};

export async function rapporter(sida) {
  const { foretag, fraga, adress, gaTill } = sida;
  const vald = Object.hasOwn(RAPPORTER, sida.del ?? "") ? sida.del : "resultat";
  const [rubrik, bygg] = RAPPORTER[vald];
  const { ar, valt } = await hamtaAr(foretag, fraga);
  if (!valt) return [el("h1", {}, "Rapporter"), el("p", {}, "Inget är bokfört än.")];
  const period = MED_PERIOD.includes(vald) ? valdPeriod(fraga, valt) : {};
  // Perioden följer med mellan rapporterna, men inte till ett annat år
  const till = (rapport, val = {}) => `${adress}/${rapport}?${new URLSearchParams({ ar: valt.id,
    ...(MED_PERIOD.includes(rapport) && (!val.ar || val.ar === valt.id) && period), ...val })}`;
  return [
    el("div", { class: "rubrikrad" }, el("h1", {}, rubrik), arsval(ar, valt, (id) => gaTill(`${adress}/${vald}?ar=${id}`))),
    el("nav", { class: "flikar", "aria-label": "Rapporter" },
      Object.entries(RAPPORTER).map(([namn, [text]]) => el("a", { href: till(namn), "aria-current": namn === vald && "page" }, text)),
      el("a", { href: `/api/v1/companies/${foretag.id}/reports/sie4?ar_id=${valt.id}`, download: `grundbok-${valt.start}-${valt.slut}.se` },
        "Ladda ner SIE")),
    MED_PERIOD.includes(vald) && periodval(valt, period, vald, (p) => {
      const konto = vald === "huvudbok" && fraga.get("konto");
      gaTill(`${adress}/${vald}?${new URLSearchParams({ ar: valt.id, ...(konto && { konto }), ...p })}`);
    }),
    ...await bygg({ ...sida, ar: valt, till, period: new URLSearchParams(period) }),
  ];
}

/* Datumen i adressen. Tomt när rapporten gäller hela året. */
function valdPeriod(fraga, ar) {
  const { fran, tom } = { fran: fraga.get("fran") || ar.start, tom: fraga.get("tom") || ar.slut };
  return fran === ar.start && tom === ar.slut ? {} : { fran, tom };
}

const manad = new Intl.DateTimeFormat("sv-SE", { month: "long", year: "numeric", timeZone: "UTC" });
const kortManad = new Intl.DateTimeFormat("sv-SE", { month: "short", timeZone: "UTC" });

/* Årets månader, och kvartalen räknade från årets slut så att de stämmer även när det första året är kort. */
function perioder(ar) {
  const manader = [];
  for (let fran = ar.start; fran <= ar.slut;) {
    const [y, m] = fran.split("-").map(Number);
    const sista = new Date(Date.UTC(y, m, 0)).toISOString().slice(0, 10);
    manader.push({ fran, tom: sista < ar.slut ? sista : ar.slut });
    fran = new Date(Date.UTC(y, m, 1)).toISOString().slice(0, 10);
  }
  const kvartal = [];
  for (let i = manader.length; i > 0; i -= 3) kvartal.unshift({ fran: manader[Math.max(i - 3, 0)].fran, tom: manader[i - 1].tom });
  const text = ({ fran, tom }) => `${kortManad.format(new Date(fran))} – ${manad.format(new Date(tom))}`;
  return { kvartal: kvartal.map((p) => ({ ...p, text: text(p) })), manader: manader.map((p) => ({ ...p, text: manad.format(new Date(p.fran)) })) };
}

function periodval(ar, period, rapport, nar) {
  const { kvartal, manader } = perioder(ar);
  const nyckel = (p) => `${p.fran}/${p.tom}`;
  const vald = period.fran ? nyckel(period) : "";
  const snabbval = [...kvartal, ...manader].some((p) => nyckel(p) === vald) || !vald;
  const val = (p) => el("option", { value: nyckel(p), selected: nyckel(p) === vald }, p.text);
  const datum = (namn, text, varde) => el("label", {}, text, " ", el("input", { type: "date", name: namn, value: varde, min: ar.start, max: ar.slut, required: true }));
  return el("form", { class: "filter period", onsubmit: (e) => {
    e.preventDefault();
    nar(Object.fromEntries(new FormData(e.target)));
  } },
    el("select", { "aria-label": "Period", onchange: (e) => {
      const [fran, tom] = e.target.value.split("/");
      nar(tom ? { fran, tom } : {});
    } },
      el("option", { value: "" }, "Hela året"),
      !snabbval && el("option", { value: vald, selected: true }, "Egna datum"),
      el("optgroup", { label: "Kvartal" }, kvartal.map(val)), el("optgroup", { label: "Månad" }, manader.map(val))),
    // Balansräkningen gäller en dag, så där spelar bara den sista dagen roll
    rapport === "balans" ? el("input", { type: "hidden", name: "fran", value: ar.start }) : datum("fran", "Från", period.fran ?? ar.start),
    datum("tom", rapport === "balans" ? "Per" : "Till", period.tom ?? ar.slut),
    el("button", { type: "submit" }, "Visa"));
}

const belopp = (ore) => el("td", { class: "tal" }, kr(ore));

const somPdf = (vag, ar, period, val = "") => el("p", {},
  el("a", { href: `/api/v1${vag}/pdf?ar_id=${ar.id}&${period}${val}`, target: "_blank", rel: "noopener" }, "Visa som PDF"));

/* Beloppet i år och, om det finns ett år att jämföra med, förra årets belopp och skillnaden. */
const kolumner = (ore, fore) => [belopp(ore), fore !== undefined && [belopp(fore), belopp(ore - fore)]];

function grupp(rubrik, rader, summatext, summa, fore, summaFore, till) {
  // Ett konto som bara har belopp förra året länkar till det året
  const lank = (r) => till("huvudbok", { konto: r.konto, ...(fore && r.ore === 0 && r.foregaende !== 0 && { ar: fore.id }) });
  return el("tbody", {},
    el("tr", { class: "grupp" }, el("th", { scope: "colgroup", colspan: fore ? 4 : 2 }, rubrik)),
    rader.map((r) => el("tr", {}, el("th", { scope: "row" }, el("a", { href: lank(r) }, `${r.konto} ${r.namn}`)), kolumner(r.ore, r.foregaende))),
    el("tr", { class: "summa" }, el("th", { scope: "row" }, summatext), kolumner(summa, summaFore)));
}

const slutrad = (text, ore, fore) => el("tfoot", {}, el("tr", {}, el("th", { scope: "row" }, text), kolumner(ore, fore)));

/* Tabellen, med årtal över kolumnerna när rapporten jämförs med förra året. */
const jamforelse = (rapport, ...delar) => {
  const fore = rapport.foregaende;
  return [
    fore?.annan_langd && el("p", { class: "obs" }, `Åren är olika långa. Förra räkenskapsåret var ${fore.start} – ${fore.slut}.`),
    el("div", { class: "rulla" }, el("table", { class: fore && "jamfor" },
      fore && el("thead", {}, el("tr", {}, el("td", {}), [rapport.ar, fore.ar, "Skillnad"].map((t) => el("th", { scope: "col", class: "tal" }, t)))),
      ...delar)),
  ];
};

async function resultat({ foretag, ar, till, period }) {
  const vag = `/companies/${foretag.id}/reports/income-statement`;
  const r = await hamta(`${vag}?ar_id=${ar.id}&jamfor=true&${period}`);
  const f = r.foregaende;
  return [...jamforelse(r,
    grupp("Intäkter", r.intakter, "Summa intäkter", r.summa_intakter, f, f?.summa_intakter, till),
    grupp("Kostnader", r.kostnader, "Summa kostnader", r.summa_kostnader, f, f?.summa_kostnader, till),
    slutrad("Resultat", r.resultat, f?.resultat)), somPdf(vag, ar, period, "&jamfor=true")];
}

async function balans({ foretag, ar, till, period }) {
  const vag = `/companies/${foretag.id}/reports/balance-sheet`;
  const b = await hamta(`${vag}?ar_id=${ar.id}&jamfor=true&${period}`);
  const f = b.foregaende;
  // Efter årsavslutet ligger resultatet redan på eget kapital
  const inteBokfort = (x) => x && x.summa_tillgangar - x.summa_ek_skulder;
  return [...jamforelse(b,
    grupp("Tillgångar", b.tillgangar, "Summa tillgångar", b.summa_tillgangar, f, f?.summa_tillgangar, till),
    grupp("Eget kapital och skulder", b.eget_kapital_och_skulder, "Summa eget kapital och skulder", b.summa_ek_skulder, f, f?.summa_ek_skulder, till),
    Boolean(inteBokfort(b) || inteBokfort(f)) && slutrad("Årets resultat, inte bokfört på eget kapital än", inteBokfort(b), inteBokfort(f))), somPdf(vag, ar, period, "&jamfor=true")];
}

async function grundbok({ foretag, ar }) {
  const g = await hamta(`/companies/${foretag.id}/reports/journal?ar_id=${ar.id}`);
  const pdfLank = el("p", {},
    el("a", {
      class: "knapp",
      href: `/api/v1/companies/${foretag.id}/reports/journal/pdf?ar_id=${ar.id}`,
      download: `grundbok-${ar.start}-${ar.slut}.pdf`,
    }, "Ladda ner grundbok (PDF)"),
    " ",
    `${g.antal} verifikationer · Omslutning ${kr(g.summa_debet)} kr`);

  if (g.poster.length === 0) {
    return [pdfLank, el("p", {}, "Inget är bokfört det här året.")];
  }

  const PER_SIDA = 100;
  let visade = 0;
  const behallare = el("div", {});

  const byggPost = (p) => el("div", { class: "rulla" }, el("table", {},
    el("caption", { class: "konto" },
      el("a", { href: `#/${foretag.id}/verifikationer/${p.verifikation_id}` }, p.nr),
      ` · ${p.datum} · ${p.text}`,
      p.motpart ? ` (${p.motpart})` : "",
      " ",
      el("small", {}, `Registrerad ${tidpunkt(p.skapad)}`)),
    el("thead", {}, el("tr", {},
      el("th", { scope: "col" }, "Konto"),
      el("th", { scope: "col", class: "tal" }, "Debet"),
      el("th", { scope: "col", class: "tal" }, "Kredit"))),
    el("tbody", {}, p.rader.map((r) => el("tr", {},
      el("th", { scope: "row" }, `${r.konto} ${r.namn}`),
      el("td", { class: "tal" }, r.ore > 0 ? kr(r.ore) : ""),
      el("td", { class: "tal" }, r.ore < 0 ? kr(-r.ore) : ""))))));

  const visaFler = () => {
    const nasta = g.poster.slice(visade, visade + PER_SIDA);
    behallare.append(...nasta.map(byggPost));
    visade += nasta.length;
    flerKnapp.hidden = visade >= g.poster.length;
    if (!flerKnapp.hidden) {
      flerKnapp.textContent = `Visa fler (${visade} av ${g.poster.length} visade)`;
    }
  };

  const flerKnapp = el("button", { type: "button", onclick: visaFler }, "Visa fler");
  visaFler();

  return [pdfLank, behallare, el("p", {}, flerKnapp)];
}

async function huvudbok({ foretag, ar, fraga, till, gaTill, period }) {
  const konto = /^\d{4}$/.test(fraga.get("konto") ?? "") ? fraga.get("konto") : "";
  const vag = `/companies/${foretag.id}/reports/general-ledger`;
  const konton = await hamta(`${vag}?ar_id=${ar.id}&${period}${konto && `&konto=${konto}`}`);
  const sokfalt = el("input", { type: "search", inputmode: "numeric", maxlength: 4, value: konto, "aria-label": "Konto",
    placeholder: "Kontonummer, tomt för alla" });
  return [
    el("form", { class: "filter", role: "search", onsubmit: (e) => {
      e.preventDefault();
      const k = sokfalt.value.trim();
      gaTill(till("huvudbok", k && { konto: k }));
    } }, sokfalt, el("button", { type: "submit" }, "Visa")),
    konton.length === 0 && el("p", {}, konto ? `Inget är bokfört på konto ${konto} i perioden.` : "Inget är bokfört i perioden."),
    ...konton.map((k) => el("div", { class: "rulla" }, el("table", {},
      el("caption", { class: "konto" }, `${k.konto} ${k.namn}`),
      el("thead", {}, el("tr", {}, ["Datum", "Nr", "Text", "Belopp", "Saldo"].map((t) =>
        el("th", { scope: "col", class: (t === "Belopp" || t === "Saldo") && "tal" }, t)))),
      el("tbody", {},
        el("tr", {}, el("td", { colspan: 4 }, "Ingående saldo"), belopp(k.ingaende)),
        k.poster.map((r) => el("tr", {}, el("td", { class: "datum" }, r.datum),
          el("td", {}, el("a", { href: `#/${foretag.id}/verifikationer/${r.verifikation_id}` }, r.nr)),
          el("td", {}, r.text), belopp(r.ore), belopp(r.saldo)))),
      el("tfoot", {}, el("tr", {}, el("th", { scope: "row", colspan: 4 }, "Utgående saldo"), belopp(k.utgaende)))))),
    konton.length > 0 && somPdf(vag, ar, period, konto && `&konto=${konto}`),
  ];
}

/** Rutorna i hela kronor, som i momsdeklarationen. Rutor utan belopp utelämnas, utom ruta 49. */
function rutor(varden) {
  const rader = Object.entries(RUTOR).sort(([a], [b]) => a.localeCompare(b)).filter(([nr]) => varden[nr] || nr === "49");
  return el("div", { class: "rulla" }, el("table", {},
    el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Ruta"), el("th", { scope: "col" }, ""), el("th", { scope: "col", class: "tal" }, "Kronor"))),
    el("tbody", {}, rader.map(([nr, text]) => el("tr", { class: nr === "49" && "summa" }, el("th", { scope: "row" }, nr), el("td", {}, text),
      el("td", { class: "tal" }, (varden[nr] ?? 0).toLocaleString("sv-SE")))))));
}

async function moms({ foretag, ar, fraga, till, gaTill, farSkriva }) {
  const [foretaget, perioder, redovisade] = await Promise.all([hamta(`/companies/${foretag.id}`),
    hamta(`/companies/${foretag.id}/vat-periods/available?ar_id=${ar.id}`), hamta(`/companies/${foretag.id}/vat-periods`)]);
  if (perioder.length === 0) {
    return [el("p", {}, foretaget.momsregistrerad ? "Det finns ingen momsperiod det här året." : "Företaget är inte momsregistrerat.")];
  }
  // Den första perioden som inte är redovisad, annars den sista
  const vald = perioder.find((p) => p.start === fraga.get("period")) ?? perioder.find((p) => !p.redovisad_id) ?? perioder.at(-1);
  const redovisad = redovisade.find((p) => p.id === vald.redovisad_id);
  const senasteRedovisad = redovisade.filter((p) => !p.aterkallad).reduce((b, p) => (!b || p.slut > b.slut ? p : b), null);
  const arSenaste = redovisad && senasteRedovisad && redovisad.id === senasteRedovisad.id;
  const varden = redovisad ? JSON.parse(redovisad.rutor)
    : await hamta(`/companies/${foretag.id}/reports/vat?${new URLSearchParams({ fran: vald.start, tom: vald.slut })}`);
  const period = { start: vald.start, slut: vald.slut };

  let aterkallaDel = [];
  if (redovisad) {
    if (ar.stangt) {
      aterkallaDel = [el("p", {}, "Räkenskapsåret är stängt, så momsperioden går inte att återkalla.")];
    } else if (!arSenaste) {
      aterkallaDel = [el("p", {},
        `Äldre momsperioder kan inte återkallas direkt. Återkalla den senaste redovisade perioden (${senasteRedovisad.start} – ${senasteRedovisad.slut}) först.`)];
    } else if (farSkriva) {
      aterkallaDel = [
        el("details", {},
          el("summary", {}, "Återkalla momsperiod"),
          el("p", {},
            "Återkallelse låser upp den senaste momsperioden med en vändande verifikation. ",
            "Har du redan lämnat in momsdeklarationen måste du själv skicka in en rättad deklaration hos Skatteverket."),
          ...medGranskning({
            foretag,
            kommando: "aterkalla_momsperiod",
            rubrik: "Så här återkallas momsperioden",
            knapp: "Återkalla momsperiod",
            faltlista: [],
            uppgifter: () => ({ momsperiod_id: redovisad.id }),
            visa: (p) => [
              el("p", { class: "fel" }, "Kom ihåg: om momsdeklarationen redan har lämnats in måste den rättas hos Skatteverket."),
              ...(p.verifikation ? forhandsvisning("Vändande verifikation", p.verifikation)
                : [el("p", {}, "Ingen ny verifikation behövs. Perioden låses upp.")]),
            ],
            klar: () => gaTill(till("moms", { period: vald.start })),
          })),
      ];
    }
  }

  return [
    el("p", {}, el("select", { "aria-label": "Period", onchange: (e) => gaTill(till("moms", { period: e.target.value })) },
      perioder.map((p) => el("option", { value: p.start, selected: p === vald },
        `${p.start} – ${p.slut}${p.redovisad_id ? " (redovisad)" : ""}`)))),
    rutor(varden),
    redovisad && el("p", {}, "Perioden är redovisad och låst. ", redovisad.verifikation_id
      && el("a", { href: `#/${foretag.id}/verifikationer/${redovisad.verifikation_id}` }, "Visa verifikationen")),
    redovisad && (foretaget.orgnr?.trim()
      ? el("p", {},
        el("a", {
          class: "knapp",
          href: `/api/v1/companies/${foretag.id}/vat-periods/${redovisad.id}/eskd`,
          download: `momsdeklaration-${vald.start}-${vald.slut}.xml`,
        }, "Ladda ner fil till Skatteverket"),
        " ",
        "Filen är inte en inlämnad deklaration. Ladda upp den i Skatteverkets e-tjänst för momsdeklaration, kontrollera rutorna och skriv under där.")
      : el("p", { class: "fel" },
        "Organisationsnummer saknas. Fyll i det under ",
        el("a", { href: `#/${foretag.id}/foretag` }, "Företaget"),
        " innan du laddar ner momsfilen.")),
    ...aterkallaDel,
    !redovisad && !vald.passerad && el("p", {}, "Perioden är inte slut än, så siffrorna kan ändras."),
    ...(!redovisad && vald.passerad && farSkriva ? [
      el("p", {}, "När du har kontrollerat rutorna bokför du momsen. Då låses perioden. Deklarationen lämnar du själv hos Skatteverket."),
      ...medGranskning({
        foretag,
        kommando: "bokfor_momsperiod",
        faltlista: [],
        uppgifter: () => period,
        visa: (p) => p.verifikation ? forhandsvisning(null, p.verifikation) : [el("p", {}, "Det finns ingen moms att bokföra. Perioden låses.")],
        klar: () => gaTill(till("moms", { period: vald.start })),
      }),
    ] : []),
  ];
}

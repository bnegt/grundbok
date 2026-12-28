import { hamta, utfor } from "./api.js";
import { hamtaBankkonton } from "./bank.js";
import { el, falt, formular, handling, idag, kr, lista, tillOre } from "./dom.js";
import { forhandsvisning, medGranskning } from "./granskning.js";
import { arsval, hamtaAr } from "./oversikt.js";

const KONTON = [["1220", "Inventarier och verktyg"], ["1240", "Bilar och andra fordon"], ["1250", "Datorer"]];
const AVGANG = { sald: "Såld", utrangerad: "Skrotad" };
// Försäljningen är redan bokförd, till exempel från en faktura
const REDAN_BOKFORD = 3970;

export function inventarier(sida) {
  if (sida.del === "nytt") return nytt(sida);
  return sida.del ? visaInventarie(sida) : listan(sida);
}

const status = (i) => (i.avgang ? `${AVGANG[i.avgang]} ${i.avgang_datum}` : "Används");
const tal = (ore) => el("td", { class: "tal" }, kr(ore));
const tabell = (rubriker, rader) => el("div", { class: "rulla" }, el("table", {},
  el("thead", {}, el("tr", {}, rubriker.map(([text, klass]) => el("th", { scope: "col", class: klass }, text)))), el("tbody", {}, rader)));

async function listan(sida) {
  const { foretag, fraga, adress, farSkriva, gaTill } = sida;
  const [alla, foretaget, { ar, valt }] = await Promise.all([
    hamta(`/companies/${foretag.id}/assets`), hamta(`/companies/${foretag.id}`), hamtaAr(foretag, fraga)]);
  return [
    el("div", { class: "rubrikrad" }, el("h1", {}, "Inventarier"), farSkriva && el("a", { class: "knapp", href: `${adress}/nytt` }, "Nytt inventarie")),
    el("p", {}, "Här finns det som är för dyrt för att dras av direkt och som används i flera år."),
    alla.length === 0 ? el("p", {}, "Inga inventarier än.") : tabell([["Namn"], ["Köpt"], ["Pris utan moms", "tal"], ["Status"]],
      alla.map((i) => el("tr", {}, el("td", {}, el("a", { href: `${adress}/${i.id}` }, i.namn)),
        el("td", { class: "datum" }, i.anskaffad), tal(i.anskaffning_ore), el("td", {}, status(i))))),
    ...(valt ? [
      el("div", { class: "rubrikrad" }, el("h2", {}, "Årets avskrivning"), arsval(ar, valt, (id) => gaTill(`${adress}?ar=${id}`))),
      ...await avskrivning(sida, valt, foretaget.form === "enskild"),
    ] : []),
  ];
}

async function avskrivning(sida, ar, enskild) {
  const { foretag, fraga, adress, farSkriva, gaTill } = sida;
  const manader = /^\d{1,2}$/.test(fraga.get("manader") ?? "") ? fraga.get("manader") : "";
  const d = await hamta(`/companies/${foretag.id}/depreciation?ar_id=${ar.id}${manader && `&manader=${manader}`}`);
  const har = `${adress}?ar=${ar.id}`;
  const klar = () => gaTill(har);
  if (d.verifikation_id) {
    return [
      el("p", {}, "Årets avskrivning är bokförd. ", el("a", { href: `#/${foretag.id}/verifikationer/${d.verifikation_id}` }, "Visa verifikationen")),
      farSkriva && !ar.stangt && el("details", {}, el("summary", {}, "Ångra avskrivningen"), medGranskning({
        foretag, kommando: "angra_avskrivning", faltlista: [el("p", {}, "Då kan du bokföra den igen, till exempel med en annan metod.")],
        uppgifter: () => ({ ar_id: ar.id }), visa: (p) => forhandsvisning(null, p), knapp: "Ångra avskrivningen", klar,
      })),
    ];
  }
  if (ar.stangt) return [el("p", {}, "Året är avslutat utan avskrivning.")];
  return enskild ? gemensam({ foretag, ar, d, har, farSkriva, gaTill, klar }) : planenlig({ foretag, ar, d, adress, farSkriva, klar });
}

/** Enskild firma skriver av alla inventarier tillsammans, med en metod som väljs varje år. */
function gemensam({ foretag, ar, d, har, farSkriva, gaTill, klar }) {
  const valj = (utan, text) => farSkriva && handling(text, async () => {
    await utfor(foretag.id, "valj_utan_avskrivning", { ar_id: ar.id, utan });
    klar();
  });
  if (ar.utan_avskrivning) return [el("p", {}, "Du har valt att inte skriva av det här året."), valj(false, "Skriv av ändå")];
  if (d.skillnad !== 0) {
    return [el("p", { class: "fel" }, `Listan stämmer inte med bokföringen. Det skiljer ${kr(Math.abs(d.skillnad))} kr mot kontona 1200–1299.`),
      el("p", {}, "Kontrollera att alla köp finns både i listan och i bokföringen, med samma pris utan moms.")];
  }
  const metoder = d.metoder.filter((m) => m.belopp !== 0);
  if (metoder.length === 0) return [el("p", {}, "Det finns inget att skriva av.")];
  return [
    d.forsta && el("p", {}, el("label", {}, "Månader som firman har drivits det här året ", el("select", {
      onchange: (e) => gaTill(`${har}&manader=${e.target.value}`) },
    Array.from({ length: 18 }, (_, i) => el("option", { value: i + 1, selected: i + 1 === d.manader }, i + 1))))),
    tabell([["Metod"], ["Avskrivning", "tal"], ["Värde kvar", "tal"]],
      metoder.map((m) => el("tr", {}, el("td", {}, m.text), tal(m.belopp), tal(m.varde)))),
    d.saknas > 0 && el("p", {}, "Alternativregeln visas inte, eftersom det finns äldre inventarier som inte är med i listan."),
    !d.kant_ar && el("p", { class: "fel" }, "Prisbasbeloppet för året är inte inlagt i Grundbok än. Kontrollera gränsen för att dra av hela värdet."),
    ...(farSkriva ? [...medGranskning({
      foretag, kommando: "bokfor_avskrivning_ef", faltlista: [lista("Metod", "metod", metoder.map((m) => [m.kod, m.text]))],
      uppgifter: (data) => ({ ar_id: ar.id, metod: data.get("metod"), manader: d.manader }),
      visa: (p) => forhandsvisning(null, p), klar,
    }), valj(true, "Skriv inte av något i år")] : []),
  ];
}

/** Bolag skriver av varje inventarie för sig, lika mycket varje år. */
function planenlig({ foretag, ar, d, adress, farSkriva, klar }) {
  if (d.rader.length === 0 && d.andring_overavskrivning === 0) return [el("p", {}, "Det finns inget att skriva av.")];
  const saknar = d.rader.filter((r) => d.utan_anvandningstid.includes(r.inventarie_id));
  const over = d.andring_overavskrivning;
  return [
    d.rader.length > 0 && tabell([["Inventarie"], ["Pris", "tal"], ["Avskrivet tidigare", "tal"], ["I år", "tal"], ["Värde kvar", "tal"]],
      d.rader.map((r) => el("tr", {}, el("td", {}, el("a", { href: `${adress}/${r.inventarie_id}` }, r.namn)),
        tal(r.anskaffning_ore), tal(r.fore), tal(r.arets), tal(r.kvarvarde)))),
    saknar.length > 0 && el("p", { class: "fel" }, `Ange först hur många år de här ska användas: ${saknar.map((r) => r.namn).join(", ")}.`),
    ...(farSkriva && saknar.length === 0 && (d.plan_summa !== 0 || over !== 0) ? medGranskning({
      foretag, kommando: "bokfor_avskrivning_planenlig",
      faltlista: [over !== 0 && el("div", { class: "val" }, el("label", {}, el("input", { type: "checkbox", name: "over" }),
        over > 0 ? `Gör också en överavskrivning på ${kr(over)} kr, som skattereglerna tillåter`
          : `Ta också tillbaka ${kr(-over)} kr av tidigare överavskrivningar`))],
      uppgifter: (data) => ({ ar_id: ar.id, med_overavskrivning: data.has("over") }),
      visa: (p) => forhandsvisning(null, p), klar,
    }) : []),
  ];
}

const tidsfalt = (varde) => falt("Används i antal år", "anvandningstid", { type: "number", min: 1, max: 100, value: varde ?? "" },
  "Ofta 5 år. Årets avskrivning räknas på den här tiden.");

const underlagEtikett = (u) => [u.filnamn, u.leverantor, u.datum].filter(Boolean).join(" — ");
const underlagVal = (kvitton, valtId) => {
  const val = [["", "Inget underlag kopplat"], ...kvitton.map((u) => [String(u.id), underlagEtikett(u)])];
  const l = lista("Faktura eller kvitto", "underlag_id", val, {},
    "Valfritt. Ett obokfört underlag blir bilaga så att det inte bokförs två gånger.");
  if (valtId) l.querySelector("select").value = String(valtId);
  return l;
};

async function nytt({ foretag, adress, farSkriva, gaTill }) {
  if (!farSkriva) throw new Error("Du får läsa men inte ändra i det här företaget");
  const [{ form }, kvitton] = await Promise.all([
    hamta(`/companies/${foretag.id}`), hamta(`/companies/${foretag.id}/receipts`)]);
  const bolag = form !== "enskild";
  return [
    el("p", {}, el("a", { href: adress }, "Alla inventarier")), el("h1", {}, "Nytt inventarie"),
    el("p", {}, "Själva köpet bokför du som vanligt, från kvittot eller banken. Välj samma konto här som där."),
    formular("Spara", [
      falt("Namn", "namn", { required: true, autofocus: true }),
      lista("Konto", "konto", KONTON.map(([nr, text]) => [nr, `${nr} ${text}`])),
      el("div", { class: "faltrad" }, falt("Köpt", "anskaffad", { type: "date", required: true, max: idag() }),
        falt("Pris utan moms", "anskaffning", { required: true, inputmode: "decimal" })),
      bolag && tidsfalt(),
      bolag && falt("Redan avskrivet", "avskrivet", { inputmode: "decimal" }, "Bara om det har skrivits av i en tidigare bokföring"),
      kvitton.length > 0 && underlagVal(kvitton, null),
      falt("Anteckning", "anteckning", {}, "Till exempel serienummer"),
    ], async (data) => {
      const tid = data.get("anvandningstid");
      const uid = data.get("underlag_id");
      await utfor(foretag.id, "skapa_inventarie", {
        namn: data.get("namn"), konto: Number(data.get("konto")), anskaffad: data.get("anskaffad"),
        anskaffning_ore: tillOre(data.get("anskaffning")), anvandningstid: tid ? Number(tid) : null,
        avskrivet_ore: tillOre(data.get("avskrivet") ?? ""), anteckning: data.get("anteckning"),
        underlag_id: uid ? Number(uid) : null,
      });
      gaTill(adress);
    }),
  ];
}

async function visaInventarie({ foretag, del, adress, farSkriva, gaTill }) {
  const [i, foretaget, bankkonton, kvitton] = await Promise.all([
    hamta(`/companies/${foretag.id}/assets/${encodeURIComponent(del)}`),
    hamta(`/companies/${foretag.id}`), hamtaBankkonton(foretag), hamta(`/companies/${foretag.id}/receipts`)]);
  const har = `${adress}/${i.id}`;
  const kopplat = i.underlag_id ? kvitton.find((u) => u.id === i.underlag_id) : null;
  const uppgift = (namn, varde) => varde && [el("dt", {}, namn), el("dd", {}, varde)];
  const innehall = [
    el("p", {}, el("a", { href: adress }, "Alla inventarier")), el("h1", {}, i.namn),
    el("dl", {}, uppgift("Status", status(i)), uppgift("Köpt", i.anskaffad), uppgift("Pris utan moms", `${kr(i.anskaffning_ore)} kr`),
      uppgift("Konto", String(i.konto_id)),
      uppgift("Faktura / underlag", i.underlag_id && [
        el("a", { href: `#/${foretag.id}/underlag/${i.underlag_id}` }, kopplat ? kopplat.filnamn : `Underlag #${i.underlag_id}`),
        " · ",
        el("a", { href: `/api/v1/companies/${foretag.id}/receipts/${i.underlag_id}/download`, target: "_blank", rel: "noopener" }, "Öppna filen"),
      ]),
      uppgift("Såld för", i.ersattning_ore > 0 && `${kr(i.ersattning_ore)} kr utan moms`),
      uppgift("Bokföring", i.avgang_ver_id && el("a", { href: `#/${foretag.id}/verifikationer/${i.avgang_ver_id}` }, "Visa verifikationen")),
      !farSkriva && [uppgift("Används i", i.anvandningstid && `${i.anvandningstid} år`), uppgift("Anteckning", i.anteckning)]),
  ];
  if (!farSkriva) return innehall;
  innehall.push(formular("Spara", [
    falt("Namn", "namn", { required: true, value: i.namn }), foretaget.form !== "enskild" && tidsfalt(i.anvandningstid),
    (kvitton.length > 0 || i.underlag_id) && underlagVal(kvitton, i.underlag_id),
    falt("Anteckning", "anteckning", { value: i.anteckning }),
  ], async (data) => {
    const tid = data.get("anvandningstid");
    const harUnderlagFalt = data.has("underlag_id");
    const uid = data.get("underlag_id");
    await utfor(foretag.id, "uppdatera_inventarie", {
      inventarie_id: i.id, namn: data.get("namn"), anteckning: data.get("anteckning"),
      ...(tid && { anvandningstid: Number(tid) }),
      ...(harUnderlagFalt && { underlag_id: uid ? Number(uid) : null }),
    });
    gaTill(har);
  }));
  if (i.avgang) {
    return [...innehall, el("p", {}), handling(i.avgang === "sald" ? "Ångra försäljningen" : "Ångra skrotningen", async () => {
      await utfor(foretag.id, "angra_avyttring", { inventarie_id: i.id });
      gaTill(har);
    }, { fraga: i.avgang_ver_id ? "Verifikationen vänds och inventariet finns kvar igen. Vill du fortsätta?" : "Inventariet finns kvar igen. Vill du fortsätta?" })];
  }
  const salt = el("div", {},
    el("div", { class: "faltrad" }, falt("Pris utan moms", "ersattning", { inputmode: "decimal" }),
      foretaget.momsregistrerad && falt("Moms", "moms", { inputmode: "decimal" })),
    lista("Betalningen", "betalkonto", [...bankkonton.map(([nr, text]) => [nr, `Kom in på ${text}`]),
      [REDAN_BOKFORD, "Är redan bokförd, till exempel från en faktura"]]),
    falt("Köpare", "motpart"));
  return [...innehall,
    el("h2", {}, "Sålt eller skrotat"),
    ...medGranskning({
      foretag, kommando: "avyttra_inventarie", knapp: "Spara", visa: (p) => p ? forhandsvisning(null, p)
        : [el("p", {}, "Inget bokförs nu. Det som är kvar av värdet dras av med årets avskrivning.")],
      faltlista: [
        el("div", { class: "faltrad" }, lista("Vad har hänt?", "slag", [["sald", "Det är sålt"], ["utrangerad", "Det är skrotat eller borta"]], {
          onchange: (e) => { salt.hidden = e.target.value !== "sald"; } }),
        falt("Datum", "datum", { type: "date", required: true, value: idag(), max: idag() })),
        salt,
      ],
      uppgifter: (data) => {
        const sald = data.get("slag") === "sald";
        return { inventarie_id: i.id, slag: data.get("slag"), datum: data.get("datum"), motpart: sald ? data.get("motpart") : "",
          ersattning_ore: sald ? tillOre(data.get("ersattning")) : 0, moms_ore: sald ? tillOre(data.get("moms") ?? "") : 0,
          betalkonto: Number(data.get("betalkonto")) };
      },
      klar: () => gaTill(har),
    }),
    handling("Ta bort ur listan", async () => {
      await utfor(foretag.id, "ta_bort_inventarie", { inventarie_id: i.id });
      gaTill(adress);
    }, { fraga: "Ta bort inventariet? Gör det bara om det lades in av misstag." }),
  ];
}

import { hamta, laddaNer, laddaUpp, utfor } from "./api.js";
import { el, falt, formular, idag, kr, lista, lokalDag, tidpunkt, tillOre } from "./dom.js";
import { forhandsvisning, medGranskning } from "./granskning.js";
import { arsval, hamtaAr } from "./oversikt.js";

const UPPLYSNINGAR = [["u1", "Upplysning U1"], ["u2", "Upplysning U2"], ["u3", "Upplysning U3"], ["u4", "Upplysning U4"]];
// Skatten räknas ur bokföringen och kan inte ändras här
const BOKFORD_SKATT = "4.3a";

const PERIOD = { periodisering: ["Periodisering", periodisering], sru: ["Filer till Skatteverket", sru] };
const DELAR_AB = { ...PERIOD, skatt: ["Skatt och periodiseringsfonder", skatt], ink2: ["Inkomstdeklaration 2", ink2], arsredovisning: ["Årsredovisning", arsredovisning], genomgang: ["Genomgång före årsavslutet", genomgang] };
const DELAR_HB = { ...PERIOD, ink4: ["Inkomstdeklaration 4", ink4] };
const DELAR = { ab: DELAR_AB, hb: DELAR_HB, kb: DELAR_HB };

export async function bokslut(sida) {
  const { foretag, fraga, adress, gaTill } = sida;
  const [foretaget, { ar, valt }] = await Promise.all([hamta(`/companies/${foretag.id}`), hamtaAr(foretag, fraga)]);
  if (!valt) return [el("h1", {}, "Bokslut"), el("p", {}, "Inget är bokfört än.")];
  const delar = DELAR[foretaget.form] ?? PERIOD;
  const del = Object.hasOwn(delar, sida.del ?? "") ? sida.del : "";
  const till = (d = "") => `${adress}${d && `/${d}`}?ar=${valt.id}`;
  const s = { ...sida, foretaget, ar: valt, till, bolag: foretaget.form === "ab", handelsbolag: foretaget.form in DELAR && foretaget.form !== "ab", las: (vad) => hamta(`/companies/${foretag.id}/closing/${vad}?ar_id=${valt.id}`),
    farAndra: sida.farSkriva && !valt.stangt, igen: () => gaTill(till(del)) };
  const [rubrik, bygg] = del ? delar[del] : ["Bokslut", oversikt];
  return [
    del && el("p", {}, el("a", { href: till() }, "Bokslut")),
    el("div", { class: "rubrikrad" }, el("h1", {}, rubrik), arsval(ar, valt, (id) => gaTill(`${adress}${del && `/${del}`}?ar=${id}`))),
    ...await bygg(s),
  ];
}

const pdf = (foretag, vag, text) => el("a", { href: `/api/v1/companies/${foretag.id}/closing/${vag}`, target: "_blank", rel: "noopener" }, text);
const kronor = (tal) => `${tal.toLocaleString("sv-SE")} kr`;
const visaEn = (p) => forhandsvisning(null, p);
const uppgift = (namn, varde) => varde && [el("dt", {}, namn), el("dd", {}, varde)];

async function oversikt(s) {
  return s.ar.stangt ? avslutat(s) : oppet(s);
}

/* Före årsavslutet */

async function oppet({ foretag, foretaget, ar, till, bolag, handelsbolag, las, farSkriva, igen }) {
  const [{ hinder, kan_stangas, varningar = [] }, period, gjord, ink] = await Promise.all([
    las("checks"), las("accruals"), bolag && las("review"), bolag && las("ink2")]);
  const antal = (n, text) => n > 0 && `${n} ${text}`;
  const periodlage = [antal(period.att_aterfora.length, "att återföra"), antal(period.forslag.length, "att ta ställning till"),
    antal(period.bokforda.length, "bokförda")].filter(Boolean).join(", ");
  const lank = (sida, text) => el("a", { href: `#/${foretag.id}/${sida}` }, text);
  const utkastVag = bolag ? "k2" : foretaget.form === "enskild" ? "k1" : "hb-arsbokslut";
  const utkast = pdf(foretag, `${utkastVag}/pdf?ar_id=${ar.id}`, `Se ett utkast till ${bolag ? "årsredovisningen" : "årsbokslutet"} som PDF`);
  return [
    attKontrollera(varningar),
    el("h2", {}, "Förbered"),
    el("dl", {},
      uppgift(el("a", { href: till("periodisering") }, "Periodisering"), periodlage || "Inga poster är märkta med en period"),
      ...(bolag ? [
        uppgift(el("a", { href: till("skatt") }, "Skatt och fonder"), ink.beraknad_bolagsskatt_kr === ink.bokford_skatt_kr
          ? "Bolagsskatten stämmer med beräkningen"
          : `Beräknad skatt ${kronor(ink.beraknad_bolagsskatt_kr)}, bokförd ${kronor(ink.bokford_skatt_kr)}`),
        uppgift(el("a", { href: till("genomgang") }, "Genomgång"), gjord.genomgang
          ? `Gjord av ${gjord.genomgang.av} ${lokalDag(gjord.genomgang.tid)}` : "Inte gjord än"),
        uppgift(el("a", { href: till("arsredovisning") }, "Årsredovisning"), "Texter, noter och förslag till utdelning. Går att fylla i även efter årsavslutet"),
        uppgift(el("a", { href: till("ink2") }, "Inkomstdeklaration 2"), "Siffrorna så här långt, ruta för ruta"),
      ] : [])),
    ...(farSkriva && foretaget.metod === "kontant" ? [el("details", {}, el("summary", {}, "Ta upp obetalda fakturor vid årets slut"),
      el("p", {}, "Med kontantmetoden bokförs fakturor som inte var betalda när året tog slut, både dina egna och leverantörernas."),
      medGranskning({
        foretag, kommando: "bokfor_bokslutsfordringar", faltlista: [], uppgifter: () => ({ ar_id: ar.id }),
        visa: (alla) => alla.length === 0 ? [el("p", {}, "Det finns inga obetalda fakturor att ta upp.")] : alla.flatMap(visaEn), klar: igen,
      }))] : []),
    el("h2", {}, "Avsluta året"),
    ...(kan_stangas ? [
      el("p", {}, "Allt som behövs är klart. När året är avslutat kan inget mer bokföras i det, och det går inte att öppna igen."),
      ...(farSkriva ? medGranskning({
        foretag, kommando: "arsavslut", faltlista: [], uppgifter: () => ({ ar_id: ar.id }), knapp: "Avsluta året", klar: igen,
        visa: (p) => p ? visaEn(p) : [el("p", {}, "Året har inget resultat, så ingen verifikation bokförs.")],
      }) : []),
    ] : [
      el("p", {}, "Det här behöver göras först:"),
      el("ul", {}, hinder.map((h) => el("li", {}, h))),
      el("p", { class: "knappar" }, lank(`rapporter/moms?ar=${ar.id}`, "Moms"), lank("bank", "Bankrader"), lank(`bank/avstamning?ar=${ar.id}`, "Avstämning"),
        lank("underlag", "Kvitton"), lank(`inventarier?ar=${ar.id}`, "Inventarier"),
        handelsbolag && lank(`foretag/delagare?ar=${ar.id}`, "Delägare")),
    ]),
    el("p", {}, utkast),
    handelsbolag && el("p", {}, el("a", { href: till("ink4") }, "Inkomstdeklaration 4, siffrorna så här långt")),
    bolag && el("p", {}, "När året är avslutat visar den här sidan hur du lämnar in årsredovisningen till Bolagsverket."),
  ];
}

/* Efter årsavslutet */

async function avslutat(s) {
  const { foretag, ar, bolag, farSkriva, igen } = s;
  const sparade = (await hamta(`/companies/${foretag.id}/closing/statements`)).filter((b) => b.ar_id === ar.id);
  const namn = bolag ? "årsredovisning" : "årsbokslut";
  const undertecknat = sparade.find((b) => b.undertecknat_id);
  const k2 = bolag ? await s.las("k2") : null;
  let uppladdad;
  return [
    el("p", {}, "Året är avslutat."),
    el("h2", {}, bolag ? "Årsredovisning" : "Årsbokslut"),
    sparade.length > 0 && el("ul", {}, sparade.map((b) => el("li", {},
      pdf(foretag, `statements/${b.id}/pdf`, `Från ${tidpunkt(b.skapad)}`), b.undertecknat_id && [" – undertecknat, ",
        el("a", { href: `#/${foretag.id}/underlag/${b.undertecknat_id}` }, "visa exemplaret")]))),
    ...(farSkriva && !undertecknat ? [
      sparade.length === 0 && el("p", {}, `Spara först ${bolag ? "årsredovisningen" : "årsbokslutet"} som PDF och skriv sedan under.`),
      sparade.length > 0 && formular("Ladda upp det undertecknade", [
        falt("Det undertecknade exemplaret", "fil", { type: "file", required: true, accept: "application/pdf,image/*" },
          "Skriv under den senaste versionen här ovanför. När exemplaret är uppladdat är bokslutet låst."),
      ], async (data) => {
        const fil = data.get("fil");
        // Ett nytt försök med samma fil laddar inte upp den igen
        if (uppladdad?.namn !== fil.name || uppladdad.andrad !== fil.lastModified) {
          uppladdad = { namn: fil.name, andrad: fil.lastModified, id: (await laddaUpp(foretag.id, fil)).id };
        }
        await utfor(foretag.id, "underteckna_arsbokslut", { arsbokslut_id: sparade[0].id, underlag_id: uppladdad.id });
        igen();
      }),
      k2 && el("p", {}, el("a", { href: s.till("arsredovisning") }, "Fyll i årsredovisningen"), k2.fel.length > 0 && ". Det här återstår:"),
      k2?.fel.length > 0 && el("ul", {}, k2.fel.map((f) => el("li", {}, f))),
      !k2?.fel.length && el("details", { open: sparade.length === 0 }, el("summary", {}, sparade.length > 0 ? "Gör en ny version" : `Skapa ${namn}`),
        formular("Spara som PDF", s.foretaget.form === "enskild"
          ? [el("p", {}, "Fyll i de upplysningar som behövs. Tomma fält kommer inte med."),
            UPPLYSNINGAR.map(([id, text]) => el("div", { class: "falt" }, el("label", { for: `uppl-${id}` }, text), el("textarea", { id: `uppl-${id}`, name: id, rows: 2 })))]
          : [],
        async (data) => {
          await utfor(foretag.id, "uppratta_arsbokslut", {
            ar_id: ar.id,
            ...(s.foretaget.form === "enskild" && { upplysningar: Object.fromEntries(data) }),
          });
          igen();
        })),
    ] : []),
    ...(bolag ? await stamma(s) : []),
    ...(bolag ? lamnaIn(s, Boolean(undertecknat), k2) : []),
    ...(bolag ? [
      el("h2", {}, "Inkomstdeklaration 2"),
      el("p", {}, el("a", { href: s.till("ink2") }, "Visa blanketten ruta för ruta")),
    ] : []),
    ...(s.handelsbolag ? [
      el("h2", {}, "Inkomstdeklaration 4"),
      el("p", {}, el("a", { href: s.till("ink4") }, "Visa blanketten ruta för ruta")),
    ] : []),
    !bolag && !s.handelsbolag && el("h2", {}, "Bilagan NE till deklarationen"),
    el("p", {}, el("a", { href: s.till("sru") }, "Ladda ner som filer till Skatteverket")),
  ];
}

const ROLLER = ["Styrelseledamot", "Styrelsesuppleant", "Verkställande direktör", "Likvidator", "Likvidatorssuppleant"];

/** Filen i Bolagsverkets format, eller varför den inte går att skapa. */
function ixbrlFil({ foretag, ar }, k2, stamma) {
  const inledning = [
    el("h3", {}, "Som fil i Bolagsverkets format (iXBRL)"),
    el("p", {}, "Filen har samma innehåll som årsredovisningen här, med fastställelseintyg. Jämför den med den undertecknade innan du använder den. Den är inte inlämnad när du har laddat ner den. Bolagsverket tar bara emot den genom ett program eller en tjänst som är ansluten till dem, och Grundbok är inte det. Använd filen om du har en sådan tjänst som tar emot färdiga filer. Efter uppladdningen skriver den som intygar under med e-legitimation hos Bolagsverket, som då sätter rätt datum på intyget."),
  ];
  if (ar.start < "2024-07-01" || ar.start > "2025-12-31") {
    return [...inledning, el("p", { class: "obs" }, "Filen går att skapa för räkenskapsår som börjar 2024-07-01 till 2025-12-31. För det här året är Bolagsverkets begrepp inte inlagda.")];
  }
  if (!k2 || k2.fel.length > 0 || !stamma) {
    return [...inledning, el("p", {}, "Fyll i årsredovisningen och registrera årsstämmans beslut först.")];
  }
  const personer = k2.uppgifter.underskrifter;
  const namn = (personer[0]?.namn ?? "").trim().split(/\s+/);
  const roll = ROLLER.find((r) => r.toLowerCase() === (personer[0]?.roll ?? "").trim().toLowerCase()) ?? ROLLER[0];
  return [
    ...inledning,
    formular("Ladda ner filen", [
      el("p", {}, "Vem intygar att stämman har fastställt årsredovisningen?"),
      el("div", { class: "faltrad" },
        falt("Förnamn", "tilltalsnamn", { required: true, value: namn.slice(0, -1).join(" ") }),
        falt("Efternamn", "efternamn", { required: true, value: namn.at(-1) }),
        lista("Roll", "roll", [roll, ...ROLLER.filter((r) => r !== roll)].map((r) => [r, r]))),
      personer.map((p, i) => !p.datum && falt(`Dag då ${p.namn} skrev under årsredovisningen`, `skrev${i}`, { type: "date", required: true, max: idag() })),
      el("div", { class: "val" }, el("label", {}, el("input", { type: "checkbox", name: "utan_revisor", required: true }), "Bolaget har ingen revisor")),
    ], (data) => laddaNer(`/companies/${foretag.id}/closing/k2/ixbrl?ar_id=${ar.id}`, {
      tilltalsnamn: data.get("tilltalsnamn"),
      efternamn: data.get("efternamn"),
      roll: data.get("roll"),
      utan_revisor: data.has("utan_revisor"),
      underskriftsdatum: personer.map((p, i) => p.datum || data.get(`skrev${i}`)),
    }, `arsredovisning-${ar.start}-${ar.slut}.xhtml`)),
  ];
}

function lamnaIn({ foretag, ar }, undertecknat, k2) {
  const stamma = JSON.parse(ar.uppgifter).stamma;
  return [
    el("h2", {}, "Lämna in årsredovisningen"),
    el("p", {}, "Årsredovisningen ska vara hos Bolagsverket senast en månad efter att årsstämman har fastställt den. Kommer den in senare än sju månader efter räkenskapsårets slut blir det en förseningsavgift. Grundbok skickar inte in något själv. Du väljer hur du lämnar in den:"),
    el("h3", {}, "Digitalt med Gredor"),
    el("p", {}, el("a", { href: "https://gredor.se", target: "_blank", rel: "noopener noreferrer" }, "Gredor"),
      " är en gratis och fristående tjänst som gör årsredovisningen i Bolagsverkets format. Den passar aktiebolag som följer K2 och inte har revisor. Har bolaget revisor, följer K3 eller gör koncernredovisning behöver du ett annat program."),
    ar.start > "2025-12-31" && el("p", { class: "obs" }, "K2 har nya regler för år som börjar efter 2025-12-31. När det här skrevs hade Gredor bara de äldre posterna. Kontrollera att året stöds innan du lämnar in."),
    el("ol", {},
      el("li", {}, el("a", { href: `/api/v1/companies/${foretag.id}/reports/sie4?ar_id=${ar.id}&bara_saldon=true`, download: `gredor-${ar.start}-${ar.slut}.se` }, "Ladda ner filen till Gredor"),
        ". Den har bara kontonas saldon, inga verifikationer eller namn på kunder."),
      el("li", {}, "Välj ny årsredovisning i Gredor och lägg in filen."),
      el("li", {}, "Fyll i det som inte finns i filen: verksamhet, äldre år i flerårsöversikten, förändringar i eget kapital, resultatdisposition, noter och underskrifter. Allt står i årsredovisningen som du har sparat här."),
      el("li", {}, "Jämför med årsredovisningen härifrån och följ sedan stegen i Gredor. Gredor avrundar varje post för sig och kan därför varna för avrundningsfel. Ändra då posten till samma krontal som i årsredovisningen.")),
    ...ixbrlFil({ foretag, ar }, k2, stamma),
    el("h3", {}, "På papper"),
    el("p", {}, "Skicka en kopia av den undertecknade årsredovisningen med ifyllt och undertecknat fastställelseintyg till Bolagsverket."),
    (!undertecknat || !stamma) && el("p", {}, `Innan du lämnar in återstår: ${[!undertecknat && "ladda upp den undertecknade årsredovisningen", !stamma && "registrera årsstämmans beslut"].filter(Boolean).join(" och ")}.`),
  ];
}

async function stamma({ foretag, ar, farSkriva, igen }) {
  const beslut = JSON.parse(ar.uppgifter).stamma;
  // Är verifikationen rättad gäller inte beslutet längre
  const ver = beslut && await hamta(`/companies/${foretag.id}/vouchers/${beslut.ver_id}`);
  const galler = ver && ver.rattas_av.length === 0;
  return [
    el("h2", {}, "Årsstämma"),
    galler ? el("dl", {}, uppgift("Datum", beslut.datum), uppgift("Utdelning", `${kr(beslut.utdelning_ore)} kr`), uppgift("Ordförande", beslut.ordforande),
      uppgift("Justerare", beslut.justerare), uppgift("Bokföring", el("a", { href: `#/${foretag.id}/verifikationer/${beslut.ver_id}` }, `Visa ${ver.nr}`)))
      : el("p", {}, "Stämman beslutar vad som ska hända med årets resultat. Det som inte delas ut förs över till nästa år."),
    ...(farSkriva && !galler ? medGranskning({
      foretag, kommando: "ab_bokfor_vinstdisposition", visa: visaEn, klar: igen,
      faltlista: [
        el("div", { class: "faltrad" }, falt("Stämmans datum", "datum", { type: "date", required: true, max: idag() }),
          falt("Utdelning", "utdelning", { inputmode: "decimal" }, "Tomt om inget delas ut")),
        el("div", { class: "faltrad" }, falt("Ordförande", "ordforande"), falt("Justerare", "justerare")),
      ],
      uppgifter: (data) => {
        if (data.get("datum") <= ar.slut) throw new Error(`Stämman hålls efter att räkenskapsåret är slut, ${ar.slut}`);
        return { stamma_datum: data.get("datum"), utdelning: tillOre(data.get("utdelning")), ordforande: data.get("ordforande"), justerare: data.get("justerare") };
      },
    }) : []),
    el("p", {}, pdf(foretag, `meeting-minutes/pdf?ar_id=${ar.id}`, "Underlag till stämmoprotokollet som PDF")),
  ];
}

/* Kostnader och intäkter som hör till ett annat år */

async function periodisering({ foretag, ar, las, farSkriva, farAndra, igen }) {
  const { grans, forslag, bokforda, att_aterfora: attAterfora } = await las("accruals");
  const verifikation = (id, text) => el("a", { href: `#/${foretag.id}/verifikationer/${id}` }, text);
  const slag = (f) => f.konto < 4000 || (f.konto >= 8300 && f.konto < 8400) ? "Intäkt" : "Kostnad";
  const visaAlla = (alla) => alla.flatMap(visaEn);
  const rubriker = (namn) => el("thead", {}, el("tr", {}, namn.map((t) => el("th", { scope: "col", class: t === "Flyttas" && "tal" }, t))));
  const val = (f) => el("input", { type: "checkbox", name: "post", value: f.periodisering_id, checked: f.vald, "aria-label": `Periodisera ${f.nr} ${f.text}` });
  const tabell = el("div", { class: "rulla" }, el("table", {},
    rubriker([farAndra && "Välj", "Verifikation", "Period", "Flyttas", "Konto"].filter(Boolean)),
    el("tbody", {}, forslag.map((f) => el("tr", {},
      farAndra && el("td", {}, val(f)),
      el("td", {}, verifikation(f.verifikation_id, f.nr), ` ${f.text}`, el("small", {}, el("br"), `${slag(f)}, ${f.konto} ${f.kontonamn}, ${kr(Math.abs(f.ore))} kr`)),
      el("td", {}, `${f.fran} – ${f.tom}`),
      el("td", { class: "tal" }, kr(Math.abs(f.periodiseras))),
      el("td", {}, farAndra ? el("input", { name: `konto-${f.periodisering_id}`, class: "konto", value: f.interimskonto, inputmode: "numeric", pattern: "[0-9]{4}", required: true,
        "aria-label": `Konto för ${f.nr} ${f.text}` }) : f.interimskonto))))));
  const efter = { foretag, klar: igen, visa: visaAlla };
  return [
    el("p", {}, "En kostnad eller intäkt som gäller flera år kan delas upp, så att varje år får sin del. Ange perioden på verifikationen, så visas beloppet här."),
    el("p", {}, grans.forklaring, el("small", {}, el("br"), `Källa: ${grans.kalla}. Du bestämmer själv vad som bokförs.`)),

    ...(attAterfora.length > 0 ? [
      el("h2", {}, "Återför från förra året"),
      el("p", {}, `${attAterfora.length === 1 ? "En post" : `${attAterfora.length} poster`} från förra bokslutet ska bokföras tillbaka den ${ar.start}. Det måste göras innan året avslutas.`),
      ...(farAndra ? medGranskning({ ...efter, kommando: "aterfor_periodisering", faltlista: [], uppgifter: () => ({ ar_id: ar.id }) }) : []),
    ] : []),

    el("h2", {}, "Poster att ta ställning till"),
    ...(forslag.length === 0 ? [el("p", {}, "Det finns inget att periodisera.")]
      : !farAndra ? [tabell]
        : medGranskning({
          ...efter, kommando: "bokfor_periodisering", faltlista: [tabell],
          uppgifter: (data) => {
            const poster = data.getAll("post").map((id) => ({ periodisering_id: Number(id), interimskonto: Number(data.get(`konto-${id}`)) }));
            if (poster.length === 0) throw new Error("Välj minst en post");
            return { ar_id: ar.id, poster };
          },
        })),

    ...(bokforda.length > 0 ? [
      el("h2", {}, "Bokförda"),
      el("ul", {}, bokforda.map((b) => el("li", {},
        verifikation(b.verifikation_id, b.text), `, ${kr(Math.abs(b.ore))} kr på ${b.interimskonto}. `,
        b.aterforing_id ? verifikation(b.aterforing_id, "Återförd nästa år") : "Återförs nästa år",
        farSkriva && !ar.stangt && el("details", {}, el("summary", {}, "Ångra"),
          medGranskning({ ...efter, kommando: "angra_periodisering", faltlista: [], uppgifter: () => ({ bokning_id: b.id }) }))))),
    ] : []),
  ];
}

/* Aktiebolagets skatt */

async function skatt({ foretag, ar, las, farAndra, igen }) {
  const [ink, fonder] = await Promise.all([las("ink2"), las("allocation-funds")]);
  const bokfor = (kommando, faltlista, uppgifter, knapp) => medGranskning({
    foretag, kommando, faltlista, uppgifter: (data) => ({ ar_id: ar.id, ...uppgifter?.(data) }), klar: igen, knapp,
    visa: (p) => p.vandningar ? p.vandningar.flatMap(visaEn) : visaEn(p) });
  const tidigare = fonder.filter((f) => f.avsatt_ar !== Number(ar.slut.slice(0, 4)));
  const bokford = ink.bokford_skatt_kr !== 0;
  return [
    ink.varningar.length > 0 && el("section", { "aria-label": "Kontrollera själv" }, el("h2", {}, "Kontrollera själv"), el("ul", {}, ink.varningar.map((v) => el("li", {}, v)))),

    el("h2", {}, "Periodiseringsfonder"),
    fonder.length === 0 ? el("p", {}, "Det finns inga periodiseringsfonder.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Från år", "Konto", "Återförs senast"].map((t) => el("th", { scope: "col" }, t)), el("th", { scope: "col", class: "tal" }, "Belopp"))),
      el("tbody", {}, fonder.map((f) => el("tr", {}, el("td", {}, f.avsatt_ar ?? "Okänt"), el("td", {}, f.konto),
        el("td", {}, f.aterfors_senast ?? "Bevaka själv", f.maste_aterforas && " – måste återföras i år"), el("td", { class: "tal" }, kr(f.belopp))))))),
    ...(farAndra ? [
      bokford && el("p", {}, "Skatten är redan bokförd. Ta bort den nedan innan du ändrar fonderna, och bokför den igen efteråt."),
      el("details", {}, el("summary", {}, "Sätt av till en fond"),
        bokfor("ab_bokfor_periodiseringsfond", [falt("Belopp", "belopp", { required: true, inputmode: "decimal" }, "Högst 25 % av det skattemässiga resultatet")],
          (data) => ({ belopp: tillOre(data.get("belopp")) }))),
      tidigare.length > 0 && el("details", {}, el("summary", {}, "Återför en fond"),
        bokfor("ab_aterfor_periodiseringsfond", [
          lista("Fond", "konto", tidigare.map((f) => [f.konto, `${f.avsatt_ar ?? "Okänt år"}, ${kr(f.belopp)} kr`])),
          falt("Belopp", "belopp", { required: true, inputmode: "decimal" })],
        (data) => ({ belopp: tillOre(data.get("belopp")), konto: Number(data.get("konto")) }))),
    ] : []),

    el("h2", {}, "Skattemässiga justeringar"),
    el("p", {}, "Punkterna är desamma som i Inkomstdeklaration 2. Ändra bara det som bokföringen inte vet om, i hela kronor och utan minus."),
    justeringar({ foretag, ar, ink, farAndra, igen }),

    el("h2", {}, "Bolagsskatt"),
    el("dl", {}, uppgift("Resultat före skatt", kronor(ink.bokfort_resultat_fore_skatt_kr)), uppgift("Skattemässigt resultat", kronor(ink.skattemassigt_resultat_kr)),
      uppgift("Beräknad skatt", kronor(ink.beraknad_bolagsskatt_kr)), uppgift("Bokförd skatt", kronor(ink.bokford_skatt_kr)),
      uppgift("Underskott till nästa år", ink.underskott_kvar_kr > 0 && kronor(ink.underskott_kvar_kr))),
    ...(farAndra ? [
      !bokford && ink.beraknad_bolagsskatt_kr > 0 && el("section", { "aria-label": "Bokför skatten" }, bokfor("ab_bokfor_bolagsskatt", [])),
      bokford && el("details", {}, el("summary", {}, "Räkna av betald F-skatt"),
        el("p", {}, "Den F-skatt som är betald på konto 2518 jämförs med årets skatt. Resten blir en skuld eller en fordran."), bokfor("ab_avrakna_fskatt", [])),
      bokford && el("details", {}, el("summary", {}, "Ta bort skatten för att räkna om den"),
        el("p", {}, "Verifikationen vänds. Är F-skatten avräknad vänds den också."), bokfor("ab_ta_bort_bolagsskatt", [], undefined, "Ta bort skatten")),
    ] : []),
  ];
}

function justeringar({ foretag, ar, ink, farAndra, igen }) {
  const andringsbar = (j) => farAndra && j.punkt !== BOKFORD_SKATT;
  const tabell = el("div", { class: "rulla" }, el("table", {},
    el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Punkt"), el("th", { scope: "col" }, ""), el("th", { scope: "col", class: "tal" }, "Kronor"))),
    el("tbody", {}, ink.justeringar.filter((j) => farAndra || j.kronor !== 0).map((j) => el("tr", {},
      el("th", { scope: "row" }, j.punkt),
      el("td", {}, `${j.namn} (${j.tecken > 0 ? "läggs till" : "dras av"})`, j.varfor && el("small", {}, el("br"), j.varfor)),
      el("td", { class: "tal" }, andringsbar(j)
        ? el("input", { name: j.punkt, inputmode: "numeric", "aria-label": `${j.punkt} ${j.namn}`, value: j.sparat ? j.kronor : "", placeholder: j.beraknat_kr })
        : j.kronor.toLocaleString("sv-SE")))))));
  if (!farAndra) return tabell;
  return formular("Spara justeringarna", [tabell, el("p", {}, el("small", {}, "Ett tomt fält följer bokföringen. Det beloppet visas i grått."))], async (data) => {
    const belopp = Object.fromEntries([...data].map(([punkt, text]) => {
      const rent = text.replace(/\s/g, "");
      if (rent && !/^\d{1,12}$/.test(rent)) throw new Error(`”${text}” på punkt ${punkt} är inte ett helt antal kronor utan minus`);
      return [punkt, rent ? Number(rent) : null];
    }));
    await utfor(foretag.id, "ab_spara_skattejusteringar", { ar_id: ar.id, justeringar: belopp });
    igen();
  });
}

/* Årsredovisning (K2) */

const helaKronor = (text, namn) => {
  const rent = text.replace(/\s/g, "").replace("−", "-");
  if (rent && !/^-?\d{1,12}$/.test(rent)) throw new Error(`”${text}” i ${namn} är inte hela kronor`);
  return rent ? Number(rent) : null;
};

async function arsredovisning({ foretag, ar, las, farSkriva, igen }) {
  const [k2, sparade] = await Promise.all([las("k2"), hamta(`/companies/${foretag.id}/closing/statements`)]);
  const u = k2.uppgifter;
  const last = !farSkriva || sparade.some((b) => b.ar_id === ar.id && b.undertecknat_id);
  let nr = 0;
  const text = (etikett, namn, varde, hjalp, rows = 3) => {
    const id = `k2-${++nr}`;
    return el("div", { class: "falt" }, el("label", { for: id }, etikett),
      el("textarea", { id, name: namn, rows, "aria-describedby": hjalp && `${id}-hjalp` }, varde), hjalp && el("small", { id: `${id}-hjalp` }, hjalp));
  };
  const cell = (namn, etikett, varde, egenskaper = {}) => el("td", {}, el("input", { name: namn, "aria-label": etikett, value: varde ?? "", ...egenskaper }));
  const tabell = (rubrik, kolumner, rader) => el("div", { class: "rulla" }, el("table", {}, el("caption", {}, rubrik),
    el("thead", {}, el("tr", {}, kolumner.map((k) => el("th", { scope: "col" }, k)))), rader));

  const fragor = k2.fragor.map((f) => el("fieldset", { class: "val" }, el("legend", {}, f.text),
    [["nej", "Nej"], ["ja", "Ja"]].map(([varde, namn]) => el("label", {},
      el("input", { type: "radio", name: `hinder-${f.id}`, value: varde, checked: u.hinder[f.id] === (varde === "ja") }), namn))));
  const egnaAr = k2.flerarsoversikt.filter((r) => !u.tidigare_ar.some((t) => t.ar === r.ar)).length;
  const tidigare = Array.from({ length: Math.max(0, 4 - egnaAr) }, (_, i) => u.tidigare_ar[i] ?? {}).map((t) => el("tr", { class: "tidigare" },
    cell("ar", "År", t.ar), cell("oms", "Nettoomsättning", t.nettoomsattning_kr, { inputmode: "numeric" }),
    cell("res", "Resultat efter finansiella poster", t.resultat_efter_fin_kr), cell("sol", "Soliditet i procent", t.soliditet_procent, { inputmode: "decimal" })));
  const person = (p = {}) => el("tr", { class: "person" }, cell("namn", "Namn", p.namn), cell("roll", "Roll", p.roll, { placeholder: "Styrelseledamot" }),
    cell("skrev", "Datum för underskrift", p.datum, { type: "date" }));
  const personer = el("tbody", {}, (u.underskrifter.length > 0 ? u.underskrifter : [{}]).map(person));
  const fritt = k2.disposition.till_forfogande_kr;

  const form = formular("Spara uppgifterna", [
    k2.uppgifter_foreslagna && el("p", { class: "obs" }, "Något är hämtat från förra året eller från företagets uppgifter. Kontrollera och spara."),
    el("h2", {}, "Får bolaget använda K2?"), el("p", {}, "Är svaret ja på någon fråga behöver bolaget en årsredovisning enligt K3, och den kan Grundbok inte göra."), fragor,
    el("h2", {}, "Förvaltningsberättelse"),
    text("Verksamhet", "verksamhet", u.verksamhet, "Vad bolaget gör, och om det till exempel bytt namn eller lagt ner någon del under året."),
    text("Väsentliga händelser under året", "handelser", u.handelser, "Lämna tomt om det inte har hänt något särskilt."),
    text("Egna aktier", "egna_aktier", u.egna_aktier, "Bara om bolaget har köpt, sålt eller ägt egna aktier."),
    tidigare.length > 0 && el("p", {}, "Flerårsöversikten ska visa fyra år. Fyll i åren som inte finns i Grundbok, det senaste först. Är bolaget nytt lämnar du dem tomma."),
    tidigare.length > 0 && tabell("Tidigare år", ["År", "Nettoomsättning (kr)", "Resultat efter finansiella poster (kr)", "Soliditet (%)"], el("tbody", {}, tidigare)),
    text("Kommentar till omsättningen", "omsattning_kommentar", u.omsattning_kommentar, "Behövs om omsättningen har ändrats mer än 30 % mellan två år."),
    el("h2", {}, "Resultatdisposition"),
    el("p", {}, `Till årsstämmans förfogande står ${kronor(fritt)}. Det som inte delas ut förs över i ny räkning.`),
    falt("Förslag till utdelning (kr)", "utdelning_kr", { inputmode: "numeric", value: u.utdelning_kr || "" }),
    text("Styrelsens yttrande om utdelningen", "yttrande_utdelning", u.yttrande_utdelning, "Behövs vid utdelning. Motivera att bolaget klarar den, med tanke på verksamhetens risker, likviditet och ställning."),
    el("h2", {}, "Noter"), el("p", {}, "Tomma fält kommer inte med i årsredovisningen."),
    falt("Medelantal anställda", "medelantal_anstallda", { type: "number", min: 0, step: 1, value: u.medelantal_anstallda ?? "" }, "Lämna tomt om bolaget inte haft några lönekostnader under året."),
    k2.saknar_nyttjandeperiod.map((p) => falt(`Nyttjandeperiod: ${p.text}`, `period-${p.id}`, { value: u.nyttjandeperioder[p.id] ?? "", placeholder: "5 år" }, "Hur lång tid tillgångarna skrivs av på. För inventarier som finns i registret hämtas den därifrån.")),
    text("Fler redovisningsprinciper", "principer", u.principer, "Till exempel huvudregeln eller alternativregeln för uppdrag till fast pris."),
    falt("Skulder som ska betalas senare än om fem år (kr)", "skulder_over_fem_ar_kr", { inputmode: "numeric", value: u.skulder_over_fem_ar_kr ?? "" }),
    text("Exceptionella intäkter och kostnader", "exceptionella_poster", u.exceptionella_poster),
    text("Ställda säkerheter", "sakerheter", u.sakerheter, "Slag och belopp, till exempel företagsinteckning."),
    text("Eventualförpliktelser", "eventualforpliktelser", u.eventualforpliktelser, "Till exempel borgen, eller möjliga skulder som inte är bokförda."),
    text("Lån till styrelse och ledning", "lan_till_ledningen", u.lan_till_ledningen, "Belopp, villkor, ränta och återbetalat, även säkerheter för deras lån."),
    text("Väsentliga händelser efter årets slut", "handelser_efter", u.handelser_efter, "Även om bolaget har upprättat eller måste upprätta en kontrollbalansräkning."),
    text("Övriga upplysningar", "ovriga_noter", u.ovriga_noter),
    el("h2", {}, "Underskrifter"), el("p", {}, "Alla i styrelsen skriver under, och vd om det finns en. Tomma datum blir linjer att fylla i för hand."),
    falt("Ort", "ort", { value: u.ort }), falt("Datum för styrelsens beslut", "datum", { type: "date", value: u.datum }),
    tabell("Personer", ["Namn", "Roll", "Datum"], personer),
    el("p", {}, el("button", { type: "button", class: "sekundar", onclick: () => personer.append(person()) }, "Lägg till en person")),
  ], async (data) => {
    const enkla = Object.fromEntries(["verksamhet", "handelser", "egna_aktier", "omsattning_kommentar", "yttrande_utdelning", "principer", "exceptionella_poster",
      "sakerheter", "eventualforpliktelser", "lan_till_ledningen", "handelser_efter", "ovriga_noter", "ort", "datum"].map((n) => [n, data.get(n).trim()]));
    const svar = k2.fragor.map((f) => [f.id, data.get(`hinder-${f.id}`)]).filter(([, s]) => s);
    const rad = (tr) => Object.fromEntries([...tr.querySelectorAll("input")].map((i) => [i.name, i.value.trim()]));
    const anstallda = data.get("medelantal_anstallda").trim();
    await utfor(foretag.id, "ab_spara_k2_uppgifter", { ar_id: ar.id, uppgifter: {
      ...enkla,
      hinder: Object.fromEntries(svar.map(([id, s]) => [id, s === "ja"])),
      utdelning_kr: helaKronor(data.get("utdelning_kr"), "utdelningen") ?? 0,
      skulder_over_fem_ar_kr: helaKronor(data.get("skulder_over_fem_ar_kr"), "skulderna"),
      medelantal_anstallda: anstallda ? Number(anstallda) : null,
      nyttjandeperioder: { ...u.nyttjandeperioder, ...Object.fromEntries(k2.saknar_nyttjandeperiod.map((p) => [p.id, data.get(`period-${p.id}`).trim()])) },
      tidigare_ar: [...form.querySelectorAll(".tidigare")].map(rad).filter((t) => t.ar || t.oms || t.res || t.sol).map((t) => {
        const soliditet = Number(t.sol.replace(",", "."));
        if (Number.isNaN(soliditet)) throw new Error(`”${t.sol}” är inte en soliditet i procent`);
        return { ar: t.ar, nettoomsattning_kr: helaKronor(t.oms, "nettoomsättningen") ?? 0, resultat_efter_fin_kr: helaKronor(t.res, "resultatet") ?? 0, soliditet_procent: soliditet };
      }),
      underskrifter: [...form.querySelectorAll(".person")].map(rad).filter((p) => p.namn || p.roll || p.skrev).map((p) => ({ namn: p.namn, roll: p.roll, datum: p.skrev })),
    } });
    igen();
  });
  return [
    k2.fel.length > 0
      ? el("section", { "aria-label": "Det här återstår" }, el("h2", {}, "Det här återstår"), el("ul", {}, k2.fel.map((f) => el("li", {}, f))))
      : el("p", {}, ar.stangt ? "Allt som krävs är ifyllt. Spara årsredovisningen som PDF under Bokslut." : "Allt som krävs är ifyllt. Avsluta året innan du sparar årsredovisningen."),
    k2.varningar.length > 0 && el("section", { "aria-label": "Kontrollera själv" }, el("h2", {}, "Kontrollera själv"), el("ul", {}, k2.varningar.map((v) => el("li", {}, v)))),
    el("p", {}, pdf(foretag, `k2/pdf?ar_id=${ar.id}`, "Se årsredovisningen som PDF")),
    last ? el("p", {}, farSkriva ? "Årsredovisningen är undertecknad och går inte att ändra." : "Du har inte rätt att ändra årsredovisningen.") : form,
  ];
}

/* Inkomstdeklaration 2 ruta för ruta */

/* Deklarationen */

const DEKLARERA = "Det här är ett underlag. Grundbok lämnar inte in något, så för över siffrorna till din deklaration hos Skatteverket.";

/* En del av en blankett. Kontona bakom varje ruta länkar till huvudboken. */
function blankettabell({ foretag, ar }, rubrik, rader, cell) {
  const konto = (k) => el("a", { href: `#/${foretag.id}/rapporter/huvudbok?ar=${ar.id}&konto=${k}` }, k);
  return el("div", { class: "rulla" }, el("table", {},
    el("caption", {}, rubrik),
    el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Ruta"), el("th", { scope: "col" }, ""), el("th", { scope: "col", class: "tal" }, "Kronor"))),
    el("tbody", {}, rader.map((r) => el("tr", {},
      el("th", { scope: "row" }, r.ruta),
      el("td", {}, r.namn, r.konton?.length > 0 && el("small", {}, el("br"), "Konto ", r.konton.flatMap((k, i) => [i > 0 && ", ", konto(k)]))),
      el("td", { class: "tal" }, cell(r)))))));
}

const attKontrollera = (varningar) => varningar.length > 0 && el("section", { "aria-label": "Kontrollera själv" },
  el("h2", {}, "Kontrollera själv"), el("ul", {}, varningar.map((v) => el("li", {}, v))));

async function ink2(s) {
  const { foretag, ar, las, farSkriva, till, igen } = s;
  const b = await las("ink2/form");
  // Ett tryckt tecken på blanketten visas framför beloppet, så att det går att jämföra rakt av
  const belopp = (r) => r.kronor === null ? "" : `${r.tecken && `${r.tecken} `}${r.kronor.toLocaleString("sv-SE")}`;
  const cell = (r) => {
    if (r.kalla !== "hand") return belopp(r);
    if (!farSkriva) return r.kronor === null ? "Kontrollera själv" : belopp(r);
    return el("input", { name: r.ruta, inputmode: "numeric", "aria-label": `${r.ruta} ${r.namn}`, value: r.kronor ?? "", placeholder: "Kontrollera själv" });
  };
  const tabell = (rubrik, rader) => blankettabell(s, rubrik, rader, cell);
  const val = (text, namn, alternativ, valt) => {
    const falt = lista(text, namn, alternativ);
    falt.querySelector("select").value = valt;
    return falt;
  };
  const svar = (f) => f.svar ? (f.svar === "ja" ? "Ja" : "Nej") : "Inte besvarad";
  const blankett = [
    el("h2", {}, "Sida 1: Inkomstdeklaration 2"),
    tabell("Underlag för skatt och avgift", b.huvudblankett),
    farSkriva
      ? el("div", { class: "val" }, el("label", {}, el("input", { type: "checkbox", name: "ovriga_upplysningar", checked: b.ovriga_upplysningar }), "Övriga upplysningar lämnas i en särskild skrivelse"))
      : b.ovriga_upplysningar && el("p", {}, "Övriga upplysningar lämnas i en särskild skrivelse."),
    el("h2", {}, "Sida 2–3: Räkenskapsschema, INK2R"),
    tabell("Tillgångar", b.tillgangar),
    tabell("Eget kapital och skulder", b.eget_kapital_och_skulder),
    farSkriva && val("Varuinköp på konto 4000–4799 hör till", "varuinkop", [["3.6", "3.6 Handelsvaror"], ["3.5", "3.5 Råvaror och förnödenheter"]], b.varuinkop),
    tabell("Resultaträkning", b.resultat),
    el("h2", {}, "Sida 4: Skattemässiga justeringar, INK2S"),
    !ar.stangt && el("p", {}, "Justeringarna ändras under ", el("a", { href: till("skatt") }, "Skatt och fonder"), "."),
    tabell("Skattemässiga justeringar", b.justeringar),
    tabell("Övriga uppgifter", b.ovriga_uppgifter),
    farSkriva
      ? b.fragor.map((f) => val(f.text, f.id, [["", "Inte besvarad"], ["ja", "Ja"], ["nej", "Nej"]], f.svar ?? ""))
      : el("dl", {}, b.fragor.map((f) => uppgift(f.text, svar(f)))),
  ];
  return [
    el("p", {}, DEKLARERA),
    !ar.stangt && el("p", { class: "obs" }, "Året är inte avslutat än, så siffrorna kan ändras."),
    attKontrollera(b.varningar),
    ...(farSkriva ? [formular("Spara uppgifterna", blankett, async (data) => {
      const uppgifter = { ovriga_upplysningar: data.has("ovriga_upplysningar") || null, varuinkop: data.get("varuinkop") };
      for (const f of b.fragor) uppgifter[f.id] = data.get(f.id) || null;
      for (const r of [...b.huvudblankett, ...b.ovriga_uppgifter].filter((r) => r.kalla === "hand")) {
        const rent = data.get(r.ruta).replace(/\s/g, "");
        if (rent && !/^\d{1,12}$/.test(rent)) throw new Error(`”${data.get(r.ruta)}” på ruta ${r.ruta} är inte ett helt antal kronor utan minus`);
        uppgifter[r.ruta] = rent ? Number(rent) : null;
      }
      await utfor(foretag.id, "ab_spara_ink2_uppgifter", { ar_id: ar.id, uppgifter });
      igen();
    })] : blankett),
  ];
}

/* Handels- och kommanditbolag. Bolaget deklarerar, men skatten betalas av delägarna. */
async function ink4(s) {
  const { foretag, ar, las } = s;
  const u = await las("ink4");
  const tal = (n) => n.toLocaleString("sv-SE");
  const tabell = (rubrik, rader, cell = (r) => tal(r.kronor)) => rader.length > 0 && blankettabell(s, rubrik, rader, cell);
  const handelsvaror = u.resultat.some((r) => r.ruta === "3.6");
  return [
    el("p", {}, DEKLARERA),
    !ar.stangt && el("p", { class: "obs" }, "Året är inte avslutat än, så siffrorna kan ändras."),
    attKontrollera(u.varningar),
    el("h2", {}, "Räkenskapsschema, INK4R"),
    tabell("Tillgångar", u.tillgangar),
    tabell("Eget kapital", u.eget_kapital),
    tabell("Obeskattade reserver, avsättningar och skulder", u.skulder),
    // Rutorna 3.2, 3.11–3.13 och 3.17 finns både som plus och minus på blanketten
    tabell("Resultaträkning", u.resultat),
    handelsvaror && el("p", {}, "Inköp på konto 4000–4799 står på 3.6. Är de råvaror eller förnödenheter hör de till 3.5."),
    el("h2", {}, "Skattemässiga justeringar, INK4S"),
    tabell("Det som syns i bokföringen", u.justeringar, (r) => `${r.tecken > 0 ? "+" : "-"} ${tal(r.kronor)}`),
    el("p", {}, "Lägg själv till det som inte syns i bokföringen, till exempel för sålda fastigheter och värdepapper, uttag av varor, avskrivning på byggnader och andelar i andra handelsbolag. Då ändras också över- eller underskottet och delägarnas belopp."),
    el("h2", {}, "Delägaruppgifter, INK4DU"),
    u.delagare.length === 0 ? el("p", {}, "Inga delägare är inlagda. ", el("a", { href: `#/${foretag.id}/foretag/delagare?ar=${ar.id}` }, "Lägg till delägare"))
      : el("div", { class: "rulla" }, el("table", {},
        el("caption", {}, "Så fördelas resultatet"),
        el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Delägare"), ["Andel", "Överskott", "Underskott", "Tillskott", "Uttag"].map((t) => el("th", { scope: "col", class: "tal" }, t)))),
        el("tbody", {}, u.delagare.map((d) => el("tr", {}, el("th", { scope: "row" }, d.namn),
          [`${d.andel_t}/${d.andel_n}`, tal(Math.max(d.skattemassigt_resultat_kr, 0)), tal(Math.max(-d.skattemassigt_resultat_kr, 0)), tal(d.tillskott_kr), tal(d.uttag_kr)]
            .map((t) => el("td", { class: "tal" }, t))))))),
    el("p", {}, "Överskottet beskattas hos delägarna, inte hos bolaget. Varje delägare tar upp sin del i sin egen deklaration."),
  ];
}

async function sru({ foretag, ar, bolag, las }) {
  const u = await las("sru");
  const fil = (namn) => el("a", { class: "knapp", href: `/api/v1/companies/${foretag.id}/closing/sru/${namn}?ar_id=${ar.id}`, download: namn }, `Ladda ner ${namn}`);
  const blanketter = [...new Set(u.blanketter.map((b) => b.typ.split("-")[0]))].join(", ");
  return [
    el("p", {}, `Filerna innehåller ${blanketter} för perioden ${u.period}. Grundbok skickar inte in något.`),
    u.hinder.length > 0 && el("section", { "aria-label": "Det här behöver göras först" },
      el("h2", {}, "Det här behöver göras först"), el("ul", {}, u.hinder.map((h) => el("li", {}, h))),
      el("p", {}, el("a", { href: `#/${foretag.id}/foretag` }, "Företaget"))),
    attKontrollera(u.varningar),
    el("h2", {}, "Det här följer inte med"),
    el("p", {}, "Grundbok kan inte räkna ut de här uppgifterna. Fyll i dem som gäller dig hos Skatteverket."),
    el("ul", {}, u.saknas.map((t) => el("li", {}, t))),
    u.hinder.length === 0 && [
      el("h2", {}, "Ladda ner"),
      el("p", {}, "Skatteverket vill ha båda filerna. Byt inte namn på dem."),
      el("p", { class: "knappar" }, fil("INFO.SRU"), fil("BLANKETTER.SRU")),
      el("p", {}, "Lämna dem i Skatteverkets e-tjänst Filöverföring. ", bolag && "Inkomstdeklaration 2 blir då ett utkast som måste skrivas under på Mina sidor. ",
        "Kontrollera alla belopp där innan du skriver under."),
    ],
  ];
}

async function genomgang({ foretag, ar, las, farAndra, till, gaTill }) {
  const { punkter, genomgang: gjord } = await las("review");
  return [
    gjord && el("p", {}, `Genomgången är gjord av ${gjord.av} ${lokalDag(gjord.tid)}.`),
    !farAndra ? el("ul", {}, punkter.map((p) => el("li", {}, p.text)))
      : formular(gjord ? "Spara en ny genomgång" : "Spara genomgången", [
        el("p", {}, "Kryssa i varje punkt när du har kontrollerat den, även om den inte gäller ditt bolag."),
        punkter.map((p) => el("div", { class: "val" }, el("label", {}, el("input", { type: "checkbox", name: "klar", value: p.id, required: true }), p.text))),
      ], async (data) => {
        await utfor(foretag.id, "ab_spara_genomgang", { ar_id: ar.id, klara: data.getAll("klar") });
        gaTill(till());
      }),
  ];
}

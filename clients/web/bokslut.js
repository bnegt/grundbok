import { hamta, laddaUpp, utfor } from "./api.js";
import { el, falt, formular, idag, kr, lista, lokalDag, tidpunkt, tillOre } from "./dom.js";
import { forhandsvisning, medGranskning } from "./granskning.js";
import { arsval, hamtaAr } from "./oversikt.js";

const UPPLYSNINGAR = [["u1", "Upplysning U1"], ["u2", "Upplysning U2"], ["u3", "Upplysning U3"], ["u4", "Upplysning U4"]];
// Skatten räknas ur bokföringen och kan inte ändras här
const BOKFORD_SKATT = "4.3a";

const DELAR = { periodisering: ["Periodisering", periodisering] };
const DELAR_AB = { ...DELAR, skatt: ["Skatt och periodiseringsfonder", skatt], genomgang: ["Genomgång före årsavslutet", genomgang] };

export async function bokslut(sida) {
  const { foretag, fraga, adress, gaTill } = sida;
  const [foretaget, { ar, valt }] = await Promise.all([hamta(`/companies/${foretag.id}`), hamtaAr(foretag, fraga)]);
  if (!valt) return [el("h1", {}, "Bokslut"), el("p", {}, "Inget är bokfört än.")];
  const delar = foretaget.form === "ab" ? DELAR_AB : DELAR;
  const del = Object.hasOwn(delar, sida.del ?? "") ? sida.del : "";
  const till = (d = "") => `${adress}${d && `/${d}`}?ar=${valt.id}`;
  const s = { ...sida, foretaget, ar: valt, till, bolag: foretaget.form === "ab", las: (vad) => hamta(`/companies/${foretag.id}/closing/${vad}?ar_id=${valt.id}`),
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

async function oppet({ foretag, foretaget, ar, till, bolag, las, farSkriva, igen }) {
  const [{ hinder, kan_stangas, varningar = [] }, period, gjord, ink] = await Promise.all([
    las("checks"), las("accruals"), bolag && las("review"), bolag && las("ink2")]);
  const antal = (n, text) => n > 0 && `${n} ${text}`;
  const periodlage = [antal(period.att_aterfora.length, "att återföra"), antal(period.forslag.length, "att ta ställning till"),
    antal(period.bokforda.length, "bokförda")].filter(Boolean).join(", ");
  const lank = (sida, text) => el("a", { href: `#/${foretag.id}/${sida}` }, text);
  const utkastVag = bolag ? "k2" : foretaget.form === "enskild" ? "k1" : "hb-arsbokslut";
  const utkast = pdf(foretag, `${utkastVag}/pdf?ar_id=${ar.id}`, `Se ett utkast till ${bolag ? "årsredovisningen" : "årsbokslutet"} som PDF`);
  return [
    varningar.length > 0 && el("section", { "aria-label": "Kontrollera själv" },
      el("h2", {}, "Kontrollera själv"), el("ul", {}, varningar.map((v) => el("li", {}, v)))),
    el("h2", {}, "Förbered"),
    el("dl", {},
      uppgift(el("a", { href: till("periodisering") }, "Periodisering"), periodlage || "Inga poster är märkta med en period"),
      ...(bolag ? [
        uppgift(el("a", { href: till("skatt") }, "Skatt och fonder"), ink.beraknad_bolagsskatt_kr === ink.bokford_skatt_kr
          ? "Bolagsskatten stämmer med beräkningen"
          : `Beräknad skatt ${kronor(ink.beraknad_bolagsskatt_kr)}, bokförd ${kronor(ink.bokford_skatt_kr)}`),
        uppgift(el("a", { href: till("genomgang") }, "Genomgång"), gjord.genomgang
          ? `Gjord av ${gjord.genomgang.av} ${lokalDag(gjord.genomgang.tid)}` : "Inte gjord än"),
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
        ["hb", "kb"].includes(foretaget.form) && lank(`foretag/delagare?ar=${ar.id}`, "Delägare")),
    ]),
    el("p", {}, utkast),
  ];
}

/* Efter årsavslutet */

async function avslutat(s) {
  const { foretag, ar, bolag, farSkriva, igen } = s;
  const sparade = (await hamta(`/companies/${foretag.id}/closing/statements`)).filter((b) => b.ar_id === ar.id);
  const namn = bolag ? "årsredovisning" : "årsbokslut";
  const undertecknat = sparade.find((b) => b.undertecknat_id);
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
      el("details", { open: sparade.length === 0 }, el("summary", {}, sparade.length > 0 ? "Gör en ny version" : `Skapa ${namn}`),
        formular("Spara som PDF", bolag
          ? [falt("Medelantal anställda", "medelantal_anstallda", { type: "number", min: 0, step: 1 },
            "Lämna tomt om bolaget inte haft några lönekostnader under året.")]
          : s.foretaget.form === "enskild"
            ? [el("p", {}, "Fyll i de upplysningar som behövs. Tomma fält kommer inte med."),
              UPPLYSNINGAR.map(([id, text]) => el("div", { class: "falt" }, el("label", { for: `uppl-${id}` }, text), el("textarea", { id: `uppl-${id}`, name: id, rows: 2 })))]
            : [],
        async (data) => {
          const anstallda = data.get("medelantal_anstallda")?.trim();
          await utfor(foretag.id, "uppratta_arsbokslut", {
            ar_id: ar.id,
            ...(bolag ? anstallda && { medelantal_anstallda: Number(anstallda) }
              : s.foretaget.form === "enskild" ? { upplysningar: Object.fromEntries(data) } : {}),
          });
          igen();
        })),
    ] : []),
    ...(bolag ? await stamma(s) : []),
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

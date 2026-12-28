import { hamta, laddaUpp, skicka, utfor } from "./api.js";
import { hamtaBankkonton } from "./bank.js";
import { el, falt, formular, idag, kr, lista, tidpunkt, tillOre } from "./dom.js";
import { forhandsvisning, kontotabell, medGranskning } from "./granskning.js";
import { konteringsmallar } from "./konteringsmallar.js";
import { arsval, hamtaAr } from "./oversikt.js";

const PER_SIDA = 100;

export function verifikationer(sida) {
  if (sida.del === "ny") return nyVerifikation(sida);
  if (sida.del === "uttag") return egetUttag(sida);
  if (sida.del === "mallar") return konteringsmallar(sida);
  if (sida.del) return visaVerifikation(sida);
  return listan(sida);
}

async function listan({ foretag, fraga, adress, farSkriva, gaTill }) {
  const [{ ar, valt }, foretaget] = await Promise.all([hamtaAr(foretag, fraga), hamta(`/companies/${foretag.id}`)]);
  const knappar = farSkriva && el("div", { class: "knappar" },
    el("a", { class: "knapp", href: `${adress}/mallar` }, "Mallar"),
    foretaget.form !== "ab" && el("a", { class: "knapp", href: `${adress}/uttag` }, "Eget uttag"),
    el("a", { class: "knapp", href: `${adress}/ny` }, "Ny verifikation"));
  if (!valt) return [el("h1", {}, "Verifikationer"), el("p", {}, "Inget är bokfört än."), knappar];

  const sok = fraga.get("q") ?? "";
  const hamtaFler = (offset) => hamta(`/companies/${foretag.id}/vouchers?${new URLSearchParams({
    ar_id: valt.id, q: sok, limit: PER_SIDA, offset,
  })}`);
  const rad = (v) => el("tr", {},
    el("td", {}, el("a", { href: `${adress}/${v.id}` }, `${v.serie}${v.nummer}`)),
    el("td", { class: "datum" }, v.datum), el("td", {}, v.text), el("td", {}, v.motpart));

  const forsta = await hamtaFler(0);
  const kropp = el("tbody", {}, forsta.map(rad));
  const fel = el("p", { class: "fel", role: "alert" });
  const fler = el("button", {
    type: "button", hidden: forsta.length < PER_SIDA, onclick: async () => {
      fler.disabled = true;
      fel.textContent = "";
      try {
        const nasta = await hamtaFler(kropp.rows.length);
        kropp.append(...nasta.map(rad));
        fler.hidden = nasta.length < PER_SIDA;
      } catch (e) {
        fel.textContent = e.message;
      } finally {
        fler.disabled = false;
      }
    },
  }, "Visa fler");
  const till = (id, q) => gaTill(`${adress}?${new URLSearchParams({ ar: id, ...(q && { q }) })}`);
  const sokfalt = el("input", { type: "search", name: "q", value: sok, "aria-label": "Sök",
    placeholder: "Text, motpart eller nummer" });

  return [
    el("div", { class: "rubrikrad" }, el("h1", {}, "Verifikationer"), knappar),
    el("form", { class: "filter", role: "search", onsubmit: (e) => {
      e.preventDefault();
      till(valt.id, sokfalt.value.trim());
    } }, arsval(ar, valt, (id) => till(id, sok)), sokfalt, el("button", { type: "submit" }, "Sök")),
    forsta.length === 0
      ? el("p", {}, sok ? "Ingen verifikation passar sökningen." : "Inget är bokfört det här året.")
      : el("div", { class: "rulla" }, el("table", {},
        el("thead", {}, el("tr", {}, ["Nr", "Datum", "Text", "Motpart"].map((t) => el("th", { scope: "col" }, t)))),
        kropp)),
    fel, fler,
  ];
}

const medKonto = (rader) => rader.map((r) => ({ konto: r.konto_id, kontonamn: r.kontonamn, ore: r.ore }));

async function visaVerifikation(sida) {
  const { foretag, del, fraga, adress, farSkriva, gaTill } = sida;
  const v = await hamta(`/companies/${foretag.id}/vouchers/${encodeURIComponent(del)}`);
  if (fraga.has("ratta")) return rattaVerifikation(sida, v);
  const { verifikation: ver } = v;
  const uppgift = (namn, varde) => varde && [el("dt", {}, namn), el("dd", {}, varde)];
  const lank = (r) => el("a", { href: `${adress}/${r.id}` }, r.nr);
  const farRattas = farSkriva && v.rattas_av.length === 0 && !v.rattar;

  let laggTillUnderlag = null;
  if (farSkriva) {
    const obokforda = (await hamta(`/companies/${foretag.id}/receipts`))
      .filter((u) => u.status === "ny" || u.status === "klar");
    let uppladdad;
    laggTillUnderlag = el("details", {},
      el("summary", {}, "Lägg till underlag"),
      el("p", {},
        "Underlaget kopplas till verifikationen utan att ändra några bokföringsrader. ",
        "Skulle fel fil kopplas kan kopplingen markeras som felaktig med en orsak (filen ligger kvar i historiken). ",
        "Gäller det ett köp där momsen ska dras av, använd i stället ",
        el("a", { href: `#/${foretag.id}/bank/kvitton` }, "Bank → Köp utan kvitto"),
        "."),
      formular("Koppla underlag", [
        falt("Ladda upp en ny fil", "fil", { type: "file", accept: "application/pdf,image/*" }),
        obokforda.length > 0 && lista("Eller välj ett obokfört underlag", "underlag_id", [
          ["", "– Välj –"],
          ...obokforda.map((u) => [u.id, `${u.filnamn}${u.leverantor ? ` (${u.leverantor})` : ""}`]),
        ]),
      ].filter(Boolean), async (data) => {
        const fil = data.get("fil");
        const valtId = data.get("underlag_id");
        const harFil = fil && fil.size > 0;
        if (harFil && valtId) throw new Error("Välj antingen en ny fil eller ett befintligt underlag, inte båda");
        if (!harFil && !valtId) throw new Error("Välj en fil eller ett obokfört underlag");
        let underlagId;
        if (harFil) {
          // Samma fil laddas inte upp två gånger om kopplingen misslyckas och användaren försöker igen
          if (uppladdad?.namn !== fil.name || uppladdad.andrad !== fil.lastModified) {
            uppladdad = { namn: fil.name, andrad: fil.lastModified, id: (await laddaUpp(foretag.id, fil)).id };
          }
          underlagId = uppladdad.id;
        } else {
          underlagId = Number(valtId);
        }
        await utfor(foretag.id, "koppla_underlag", { verifikation_id: ver.id, underlag_id: underlagId });
        gaTill(`${adress}/${ver.id}`);
      }));
  }

  const sparaSomMall = farSkriva && el("details", {},
    el("summary", {}, "Spara som mall"),
    formular("Spara som mall", [
      falt("Namn på mallen", "namn", { required: true, value: ver.text }),
      el("div", { class: "val" }, el("label", {},
        el("input", { type: "checkbox", name: "som_andelar", checked: true }),
        "Skala raderna procentuellt efter totalbelopp när mallen används")),
    ], async (data) => {
      await utfor(foretag.id, "spara_verifikation_som_mall", {
        verifikation_id: ver.id,
        namn: data.get("namn"),
        som_andelar: data.has("som_andelar"),
      });
      gaTill(`${adress}/mallar`);
    }));

  return [
    el("p", {}, el("a", { href: `${adress}?ar=${ver.ar_id}` }, "Alla verifikationer")),
    el("div", { class: "rubrikrad" }, el("h1", {}, `${v.nr} ${ver.text}`),
      farSkriva && el("div", { class: "knappar" },
        el("a", { class: "knapp", href: `${adress}/ny?kopia=${ver.id}` }, "Kopiera till ny"),
        farRattas && el("a", { class: "knapp", href: `${adress}/${ver.id}?ratta` }, "Rätta"))),
    el("dl", {},
      uppgift("Datum", ver.datum), uppgift("Motpart", ver.motpart), uppgift("Hänvisning", ver.hanvisning),
      uppgift("Bokförd", tidpunkt(ver.skapad)),
      uppgift("Rättar", v.rattar && lank(v.rattar)),
      uppgift("Rättad av", v.rattas_av.length > 0 && el("span", {}, v.rattas_av.flatMap((r, i) => i ? [", ", lank(r)] : [lank(r)]))),
      uppgift("Underlag", (v.kopplingar?.length > 0 || v.underlag.length > 0) && el("ul", {},
        (v.kopplingar?.length > 0 ? v.kopplingar : v.underlag.map((u) => ({ underlag_id: u.id, filnamn: u.filnamn, makulerad: false }))).map((k) => {
          const filLank = el("a", { href: `/api/v1/companies/${foretag.id}/receipts/${k.underlag_id}/download`, target: "_blank", rel: "noopener" }, k.filnamn);
          if (k.makulerad) {
            const vemNar = [k.makulerad_av, k.makulerad_tid && tidpunkt(k.makulerad_tid)].filter(Boolean).join(", ");
            return el("li", {}, el("del", {}, filLank),
              ` — Felaktig: ${k.makulerad_orsak}${vemNar ? ` (${vemNar})` : ""}`);
          }
          const markera = farSkriva && k.kan_makuleras && el("details", {},
            el("summary", {}, "Markera som felaktig"),
            formular("Markera koppling som felaktig", [
              falt("Orsak", "orsak", { required: true, placeholder: "T.ex. fel kvitto kopplat" },
                "Filen och kopplingen ligger kvar i historiken. Markeringen kan inte tas tillbaka."),
            ], async (data) => {
              await utfor(foretag.id, "makulera_koppling", { koppling_id: k.id, orsak: data.get("orsak") });
              gaTill(`${adress}/${ver.id}`);
            }));
          return el("li", {}, filLank, markera);
        })))),
    laggTillUnderlag,
    sparaSomMall,
    kontotabell(null, medKonto(v.rader)),
    perioder(sida, v),
  ];
}

/** Perioden som en kostnad eller intäkt gäller. Används vid bokslutet, och ändrar inte verifikationen. */
function perioder({ foretag, adress, farSkriva, gaTill }, v) {
  const rader = v.rader.filter((r) => r.konto_id >= 3000 && r.konto_id < 8800);
  const farAndra = farSkriva && v.kan_periodiseras && rader.length > 0;
  if (!farAndra && v.perioder.length === 0) return null;
  const namn = (r) => `${r.konto_id} ${r.kontonamn}, ${kr(Math.abs(r.ore))} kr`;
  const igen = () => gaTill(`${adress}/${v.verifikation.id}`);
  return el("details", { open: v.perioder.length > 0 },
    el("summary", {}, "Gäller en annan period"),
    v.perioder.length > 0 && el("ul", {}, v.perioder.map((p) => el("li", {},
      `${namn(v.rader.find((r) => r.id === p.rad_id))}: ${p.fran} – ${p.tom}`,
      farAndra && formular("Ta bort perioden", [], async () => {
        await utfor(foretag.id, "ta_bort_periodisering", { periodisering_id: p.id });
        igen();
      })))),
    farAndra && [
      el("p", {}, "Ange perioden om kostnaden eller intäkten gäller flera år, till exempel en försäkring eller en årsavgift. Inget bokförs nu. Uppdelningen föreslås under Bokslut."),
      formular("Spara perioden", [
        lista("Rad", "rad_id", rader.map((r) => [r.id, namn(r)])),
        el("div", { class: "faltrad" }, falt("Från och med", "fran", { type: "date", required: true }), falt("Till och med", "tom", { type: "date", required: true })),
      ], async (data) => {
        await utfor(foretag.id, "satt_periodisering", { rad_id: Number(data.get("rad_id")), fran: data.get("fran"), tom: data.get("tom") });
        igen();
      })]);
}

/** Inmatning av kontorader. `rader` är { konto, ore }. Ger tillbaka rutan och en funktion som läser raderna. */
function radredigerare(konton, rader) {
  const listId = "kontolista";
  const kropp = el("tbody");
  const status = el("p", { "aria-live": "polite" });

  const las = () => [...kropp.rows].map((tr) => {
    const [konto, debet, kredit] = [...tr.querySelectorAll("input")].map((i) => i.value.trim());
    if (!konto && !debet && !kredit) return null;
    const nummer = /^\d{4}/.exec(konto)?.[0];
    if (!nummer) throw new Error(konto ? `”${konto}” är inget kontonummer` : "Välj konto på raden med belopp");
    const [d, k] = [tillOre(debet), tillOre(kredit)];
    if (d && k) throw new Error(`Konto ${nummer} har både debet och kredit. Använd två rader.`);
    if (!d && !k) throw new Error(`Ange ett belopp för konto ${nummer}`);
    return { konto: Number(nummer), ore: d - k };
  }).filter(Boolean);

  const rakna = () => {
    try {
      const skillnad = las().reduce((s, r) => s + r.ore, 0);
      status.textContent = skillnad === 0 ? "Debet och kredit är lika."
        : `Det skiljer ${kr(Math.abs(skillnad))} kr. ${skillnad > 0 ? "Kredit" : "Debet"} är för lågt.`;
    } catch {
      status.textContent = "";
    }
  };

  const lagg = (rad) => {
    const inmatning = (etikett, varde, egenskaper) =>
      el("td", {}, el("input", { "aria-label": etikett, value: varde, oninput: rakna, autocomplete: "off", ...egenskaper }));
    const tr = el("tr", {},
      inmatning("Konto", rad?.konto ?? "", { list: listId, class: "konto" }),
      inmatning("Debet", rad?.ore > 0 ? kr(rad.ore) : "", { inputmode: "decimal", class: "tal" }),
      inmatning("Kredit", rad?.ore < 0 ? kr(-rad.ore) : "", { inputmode: "decimal", class: "tal" }),
      el("td", {}, el("button", { type: "button", class: "lank", onclick: () => {
        tr.remove();
        rakna();
      } }, "Ta bort")));
    kropp.append(tr);
  };
  (rader ?? [null, null, null]).forEach(lagg);
  rakna();

  const ruta = el("fieldset", {}, el("legend", {}, "Kontorader"),
    el("datalist", { id: listId }, konton.filter((k) => k.aktiv).map((k) => el("option", { value: k.nummer }, `${k.nummer} ${k.namn}`))),
    el("div", { class: "rulla" }, el("table", {}, el("thead", {}, el("tr", {},
      ["Konto", "Debet", "Kredit"].map((t) => el("th", { scope: "col", class: t !== "Konto" && "tal" }, t)), el("td"))), kropp)),
    el("button", { type: "button", class: "lank", onclick: () => {
      lagg(null);
      kropp.lastElementChild.querySelector("input").focus();
    } }, "Lägg till rad"),
    status);
  const fyll = (nyaRader) => {
    kropp.replaceChildren();
    (nyaRader?.length ? nyaRader : [null, null]).forEach(lagg);
    rakna();
  };
  return { ruta, las, fyll };
}

async function egetUttag({ foretag, adress, farSkriva, gaTill }) {
  if (!farSkriva) throw new Error("Du får läsa men inte bokföra i det här företaget");
  const [foretaget, bankkonton] = await Promise.all([
    hamta(`/companies/${foretag.id}`), hamtaBankkonton(foretag)]);
  if (foretaget.form === "ab") {
    return [
      el("p", {}, el("a", { href: adress }, "Alla verifikationer")),
      el("h1", {}, "Eget uttag"),
      el("p", { class: "fel" }, "Aktiebolag gör inte egna uttag. Ta ut lön eller utdelning i stället."),
    ];
  }
  const arHbKb = foretaget.form === "hb" || foretaget.form === "kb";
  const delagare = arHbKb ? await hamta(`/companies/${foretag.id}/partners`) : [];
  if (arHbKb && delagare.length === 0) {
    return [
      el("p", {}, el("a", { href: adress }, "Alla verifikationer")),
      el("h1", {}, "Eget uttag"),
      el("p", {}, "Lägg först till delägare under ", el("a", { href: `#/${foretag.id}/foretag/delagare` }, "Företaget → Delägare"), "."),
    ];
  }
  return [
    el("p", {}, el("a", { href: adress }, "Alla verifikationer")),
    el("h1", {}, "Eget uttag"),
    el("p", {}, arHbKb
      ? "Bokför ett eget uttag för vald delägare. Rätt uttagskonto väljs automatiskt."
      : "Bokför ett eget uttag på konto 2013 i din enskilda firma."),
    ...medGranskning({
      foretag,
      kommando: "bokfor_eget_uttag",
      faltlista: [
        el("div", { class: "faltrad" },
          falt("Datum", "datum", { type: "date", required: true, value: idag(), max: idag() }),
          falt("Belopp (kr)", "belopp", { required: true, inputmode: "decimal", autofocus: true })),
        lista("Bankkonto", "bankkonto", bankkonton),
        arHbKb && lista("Delägare", "delagare_id", delagare.map((d) => [d.id, `${d.namn} (plats ${d.plats})`])),
        falt("Beskrivning (valfri)", "text", { placeholder: "Eget uttag" }),
      ].filter(Boolean),
      uppgifter: (data) => ({
        datum: data.get("datum"),
        belopp_ore: tillOre(data.get("belopp")),
        bankkonto: Number(data.get("bankkonto")),
        ...(arHbKb && { delagare_id: Number(data.get("delagare_id")) }),
        ...(data.get("text")?.trim() && { text: data.get("text").trim() }),
      }),
      visa: (p) => forhandsvisning(null, p),
      klar: (v) => gaTill(`${adress}/${v.verifikation.id}`),
    }),
  ];
}

/* Med `?kopia=` i adressen är texten, motparten och raderna ifyllda från en tidigare verifikation. */
async function nyVerifikation({ foretag, fraga, adress, farSkriva, gaTill }) {
  if (!farSkriva) throw new Error("Du får läsa men inte bokföra i det här företaget");
  const kopia = fraga.get("kopia");
  const [konton, mallar, fran] = await Promise.all([
    hamta(`/companies/${foretag.id}/accounts`),
    hamta(`/companies/${foretag.id}/voucher-templates`),
    kopia && hamta(`/companies/${foretag.id}/vouchers/${encodeURIComponent(kopia)}`),
  ]);
  const { ruta, las, fyll } = radredigerare(konton, fran ? medKonto(fran.rader) : undefined);
  const textFalt = falt("Text", "text", { required: true, autofocus: true, value: fran?.verifikation.text }, "Vad det gäller");
  const motpartFalt = falt("Motpart", "motpart", { required: true, value: fran?.verifikation.motpart }, "Den du köpt av eller sålt till");

  const mallVal = [
    ["", "– Välj mall –"],
    ...mallar.egna.map((m) => [`egen:${m.id}`, `${m.namn} (egen)`]),
    ...mallar.fardiga.map((f) => [`fardig:${f.kod}`, f.namn]),
  ];
  const mallSel = el("select", { "aria-label": "Använd mall" },
    mallVal.map(([v, t]) => el("option", { value: v }, t)));
  const beloppInp = el("input", { inputmode: "decimal", placeholder: "Totalbelopp (kr)", "aria-label": "Totalbelopp (kr)" });
  const mallFel = el("p", { class: "fel", role: "alert" });
  const mallRuta = el("section", { class: "plugin-kort" },
    el("h2", {}, "Använd mall"),
    el("div", { class: "faltrad" },
      mallSel,
      beloppInp,
      el("button", {
        type: "button",
        onclick: async () => {
          mallFel.textContent = "";
          const val = mallSel.value;
          if (!val) {
            mallFel.textContent = "Välj en mall först";
            return;
          }
          try {
            const body = {
              ...(val.startsWith("egen:") ? { mall_id: Number(val.slice(5)) } : { fardig_kod: val.slice(7) }),
              ...(beloppInp.value.trim() ? { total_ore: tillOre(beloppInp.value.trim()) } : {}),
            };
            const svar = await skicka(`/companies/${foretag.id}/voucher-templates/preview`, body);
            if (svar.text) textFalt.querySelector("input").value = svar.text;
            if (svar.motpart) motpartFalt.querySelector("input").value = svar.motpart;
            fyll(svar.rader);
          } catch (e) {
            mallFel.textContent = e.message;
          }
        },
      }, "Fyll i rader")),
    el("p", {}, el("a", { href: `${adress}/mallar` }, "Hantera egna konteringsmallar")),
    mallFel);

  return [
    el("p", {}, el("a", { href: adress }, "Alla verifikationer")),
    el("h1", {}, "Ny verifikation"),
    fran && el("p", {}, "Ifylld från ", el("a", { href: `${adress}/${fran.verifikation.id}` }, fran.nr),
      ". Datumet är dagens. Hänvisningen och underlaget följer inte med."),
    !fran && mallRuta,
    ...medGranskning({
      foretag,
      kommando: "bokfor_verifikation",
      faltlista: [el("div", { class: "faltrad" },
        falt("Datum", "datum", { type: "date", required: true, value: idag() }),
        textFalt,
        motpartFalt,
        falt("Hänvisning", "hanvisning", {}, "Till exempel ett fakturanummer")), ruta],
      uppgifter: (data) => ({ ...Object.fromEntries(data), rader: las() }),
      visa: (p) => forhandsvisning(null, p),
      klar: (v) => gaTill(`${adress}/${v.verifikation.id}`),
    }),
  ];
}

async function rattaVerifikation({ foretag, adress, farSkriva, gaTill }, v) {
  if (!farSkriva) throw new Error("Du får läsa men inte bokföra i det här företaget");
  const konton = await hamta(`/companies/${foretag.id}/accounts`);
  const { ruta, las } = radredigerare(konton, medKonto(v.rader));
  const text = falt("Text", "text", { value: v.verifikation.text, required: true });
  const nytt = el("div", {}, text, ruta);
  const val = (varde, etikett, vald) => el("label", {}, el("input", {
    type: "radio", name: "slag", value: varde, checked: vald, onchange: () => {
      nytt.hidden = varde === "vand";
      text.querySelector("input").required = varde !== "vand";
    },
  }), etikett);
  return [
    el("p", {}, el("a", { href: `${adress}/${v.verifikation.id}` }, "Tillbaka")),
    el("h1", {}, `Rätta ${v.nr}`),
    el("p", {}, "En bokförd verifikation ändras aldrig. Den tas ut av en ny verifikation med omvända belopp."),
    ...medGranskning({
      foretag,
      kommando: "ratta_verifikation",
      faltlista: [
        falt("Datum för rättelsen", "datum", { type: "date", required: true, value: idag() }),
        el("fieldset", { class: "val" }, el("legend", {}, "Vad ska göras?"),
          val("ny", "Ta ut den och bokför rätt uppgifter", true), val("vand", "Bara ta ut den", false)),
        nytt,
      ],
      uppgifter: (data) => ({
        verifikation_id: v.verifikation.id,
        datum: data.get("datum"),
        ...(data.get("slag") === "ny" && { nya_rader: las(), text: data.get("text") }),
      }),
      visa: ({ vandning, ny }) => [
        ...forhandsvisning("Tar ut den gamla", vandning), ...(ny ? forhandsvisning("Ny verifikation", ny) : []),
      ],
      klar: ({ vandning, ny }) => gaTill(`${adress}/${(ny ?? vandning).verifikation.id}`),
    }),
  ];
}

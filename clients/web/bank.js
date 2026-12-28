import { hamta, skicka, utfor } from "./api.js";
import { avstamning } from "./avstamning.js";
import { bankregler } from "./bankregler.js";
import { el, falt, formular, kr, lasText, lista, lokalDag } from "./dom.js";
import { forhandsvisning, medGranskning } from "./granskning.js";
import { kopkvitton } from "./kopkvitton.js";

const URVAL = { ny: "Att göra", bokford: "Bokförda", ignorerad: "Överhoppade" };

export function bank(sida) {
  if (sida.del === "importera") return importera(sida);
  if (sida.del === "importer") return importerna(sida);
  if (sida.del === "regler") return bankregler(sida);
  if (sida.del === "avstamning") return avstamning(sida);
  if (sida.del === "kvitton") return kopkvitton(sida);
  return sida.del ? visaRad(sida) : listan(sida);
}

const hamtaForslag = async (foretag) => new Map(
  (await hamta(`/companies/${foretag.id}/bank/suggestions`)).map((f) => [f.bankrad.id, f.forslag]));

async function listan({ foretag, fraga, adress, farSkriva }) {
  const [alla, forslag] = await Promise.all([hamta(`/companies/${foretag.id}/bank/transactions`), hamtaForslag(foretag)]);
  const urval = Object.hasOwn(URVAL, fraga.get("visa") ?? "") ? fraga.get("visa") : "ny";
  const valda = alla.filter((r) => r.status === urval);
  return [
    el("div", { class: "rubrikrad" }, el("h1", {}, "Bank"),
      farSkriva && el("a", { class: "knapp", href: `${adress}/importera` }, "Lägg in bankrader")),
    el("nav", { class: "flikar", "aria-label": "Mer om banken" },
      [["avstamning", "Avstämning"], ["kvitton", "Köp utan kvitto"], ["regler", "Regler"], ["importer", "Importer"]].map(([del, namn]) =>
        el("a", { href: `${adress}/${del}` }, namn))),
    el("nav", { class: "flikar", "aria-label": "Urval" }, Object.entries(URVAL).map(([nyckel, namn]) =>
      el("a", { href: `${adress}?visa=${nyckel}`, "aria-current": nyckel === urval && "page" },
        `${namn} (${alla.filter((r) => r.status === nyckel).length})`))),
    valda.length === 0 ? el("p", {}, alla.length === 0 ? "Inga bankrader än." : "Här finns inget just nu.")
      : el("div", { class: "rulla" }, el("table", {},
        el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Datum"), el("th", { scope: "col" }, "Text"),
          el("th", { scope: "col", class: "tal" }, "Belopp"), urval === "ny" && el("th", { scope: "col" }, "Förslag"))),
        el("tbody", {}, valda.map((r) => el("tr", {}, el("td", { class: "datum" }, r.datum),
          el("td", {}, el("a", { href: `${adress}/${r.id}` }, r.text || "(ingen text)")), el("td", { class: "tal" }, kr(r.ore)),
          urval === "ny" && el("td", {}, forslag.get(r.id)?.[0].text ?? "")))))),
  ];
}

export async function hamtaBankkonton(foretag) {
  const [bankkonton, konton] = await Promise.all([
    hamta(`/companies/${foretag.id}/bank/accounts`), hamta(`/companies/${foretag.id}/accounts`)]);
  return bankkonton.map((b) => [b.konto_id, `${b.konto_id} ${konton.find((k) => k.nummer === b.konto_id)?.namn ?? "Bankkonto"}`]);
}

async function importera({ foretag, adress, farSkriva }) {
  if (!farSkriva) throw new Error("Du får läsa men inte ändra i det här företaget");
  const bankkonton = await hamtaBankkonton(foretag);
  const granskning = el("section", { hidden: true, "aria-label": "Granska" });
  const text = el("textarea", { id: "bankrader", name: "innehall", rows: 8, "aria-describedby": "bankrader-hjalp" });
  const form = formular("Granska", [
    lista("Konto", "konto", bankkonton),
    falt("Fil från banken", "fil", {
      type: "file",
      accept: ".csv,.txt,.xlsx,text/csv,text/plain,application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    }, "En CSV- eller Excel-fil (.xlsx) som du har laddat ner från internetbanken."),
    el("div", { class: "falt" }, el("label", { for: "bankrader" }, "Eller klistra in rader"), text,
      el("small", { id: "bankrader-hjalp" },
        "Klistra in direkt från internetbanken (t.ex. Swedbank) eller en rad per händelse med datum (ÅÅÅÅ-MM-DD), text, belopp och gärna saldo.")),
  ], async (data) => {
    const fil = data.get("fil");
    const harFil = fil.size > 0;
    if (harFil && text.value.trim()) throw new Error("Välj en fil eller klistra in rader, inte båda");
    if (!harFil && !text.value.trim()) throw new Error("Välj en fil eller klistra in rader");
    let kalla;
    if (harFil) {
      const bytes = new Uint8Array(await fil.arrayBuffer());
      const arZip = bytes.length >= 4 && bytes[0] === 0x50 && bytes[1] === 0x4b && bytes[2] === 0x03 && bytes[3] === 0x04;
      if (arZip) {
        let bin = "";
        for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
        kalla = { format: "xlsx", filnamn: fil.name, innehall: btoa(bin) };
      } else {
        kalla = { format: "csv", filnamn: fil.name, innehall: await lasText(fil) };
      }
    } else {
      kalla = { format: "klistrad", innehall: text.value };
    }
    await granska({ ...kalla, konto: Number(data.get("konto")) });
    form.hidden = true;
    granskning.hidden = false;
    granskning.querySelector("h2").focus();
  });

  async function granska(kalla, kolumner) {
    const svar = await skicka(`/companies/${foretag.id}/bank/import/preview`, {
      format: kalla.format, innehall: kalla.innehall, konto: kalla.konto, kolumner });
    const { fil, rader, olasta, varningar, foreslaget_konto: foreslaget } = svar;
    const rutor = rader.map((r) => el("input", { type: "checkbox", value: r.rad, checked: !r.finns && !r.liknar, disabled: r.finns,
      "aria-label": `Lägg in ${r.datum} ${r.text}` }));
    const bekrafta = varningar.length > 0 && el("div", { class: "val" },
      el("label", {}, el("input", { type: "checkbox", name: "bekrafta", required: true }),
        "Jag har kontrollerat varningarna och vill lägga in raderna ändå"));
    const spara = rader.some((r) => !r.finns) && formular("Lägg in valda rader", [bekrafta].filter(Boolean), async () => {
      const valda = rutor.filter((r) => r.checked).map((r) => Number(r.value));
      const { nya, dubbletter } = await skicka(`/companies/${foretag.id}/bank/import`, { ...kalla, valda, ...(fil && {
        delimiter: fil.avgransare, rubrikrad: fil.rubrikrad, datum_col: fil.kolumner.datum, text_col: fil.kolumner.text,
        belopp_col: fil.kolumner.belopp, saldo_col: fil.kolumner.saldo, referens_col: fil.kolumner.referens, spara_kolumner: true }) });
      granskning.replaceChildren(el("p", { role: "status" },
        `${nya === 1 ? "1 ny rad" : `${nya} nya rader`} lades in.${dubbletter ? ` ${dubbletter} fanns redan och hoppades över.` : ""}`),
      el("a", { class: "knapp", href: adress }, "Visa bankraderna"));
    });
    const finns = rader.filter((r) => r.finns).length;
    const troliga = rader.filter((r) => !r.finns && r.liknar).length;
    const bytKonto = foreslaget && el("p", {}, el("button", { type: "button", class: "knapp", onclick: () => {
      form.querySelector("[name=konto]").value = String(foreslaget);
      granska({ ...kalla, konto: foreslaget }, kolumner);
    } }, `Byt till bankkonto ${foreslaget}`));
    granskning.replaceChildren(...[
      el("h2", { tabindex: -1 }, `${antalRader(rader.length)} hittades (konto ${kalla.konto})`),
      fil && kolumnval(fil, (nya) => granska(kalla, nya)),
      ...varningar.map((v) => el("p", { class: "obs" }, v)),
      bytKonto,
      finns > 0 && el("p", {}, `${antalRader(finns)} är redan inlagda och hoppas över.`),
      troliga > 0 && el("p", { class: "obs" },
        `${antalRader(troliga)} liknar redan inlagda rader (samma datum och belopp) och är inte förvalda. Kryssa i om det är en ny händelse.`),
      olasta.length > 0 && el("details", { class: "obs" },
        el("summary", {}, `${antalRader(olasta.length)} kunde inte läsas och kommer inte med`),
        el("ul", {}, olasta.map((o) => el("li", {}, `Rad ${o.rad}: ${o.orsak}`, o.text && el("br"), o.text)))),
      rader.length > 0 && el("div", { class: "rulla" }, el("table", {},
        el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Lägg in"), el("th", { scope: "col" }, "Datum"),
          el("th", { scope: "col" }, "Text"), el("th", { scope: "col", class: "tal" }, "Belopp"))),
        el("tbody", {}, rader.map((r, i) => el("tr", {}, el("td", {}, r.finns ? "Finns" : rutor[i]),
          el("td", { class: "datum" }, r.datum),
          el("td", {}, r.text, r.liknar && [el("br"), el("small", {},
            r.finns
              ? `Redan inlagd (${r.liknar.datum}): ${r.liknar.text}`
              : `Trolig dubblett — liknar (${r.liknar.datum}): ${r.liknar.text}`)]),
          el("td", { class: "tal" }, kr(r.ore))))))),
      spara,
      el("button", { type: "button", class: "lank", onclick: () => {
        granskning.hidden = true;
        form.hidden = false;
      } }, "Ändra"),
    ].filter(Boolean));
  }
  return [el("p", {}, el("a", { href: adress }, "Alla bankrader")), el("h1", {}, "Lägg in bankrader"), form, granskning];
}

/** Vilken kolumn i filen som är vad. Granskningen görs om när valet ändras. */
function kolumnval(fil, nar) {
  const antal = Math.max(fil.rubriker.length, ...fil.prov.map((p) => p.length));
  const kolumner = Array.from({ length: antal }, (_, i) => {
    const exempel = fil.prov.map((p) => p[i]).find(Boolean);
    return [i, `${fil.rubriker[i] || `Kolumn ${i + 1}`}${exempel ? ` (${exempel.slice(0, 30)})` : ""}`];
  });
  const val = (etikett, namn, tomt) => {
    const nod = lista(etikett, namn, [["", tomt], ...kolumner]);
    nod.querySelector("select").value = fil.kolumner?.[namn] ?? "";
    return nod;
  };
  const fel = el("p", { class: "fel", role: "alert" });
  const falten = el("div", { class: "faltrad" }, val("Datum", "datum", "Välj"), val("Text", "text", "Välj"),
    val("Referens", "referens", "Ingen"), val("Belopp", "belopp", "Välj"), val("Saldo", "saldo", "Finns inte"));
  falten.addEventListener("change", async () => {
    const valt = Object.fromEntries([...falten.querySelectorAll("select")].map((s) => [s.name, s.value === "" ? null : Number(s.value)]));
    fel.textContent = "";
    if ([valt.datum, valt.text, valt.belopp].includes(null)) return;
    falten.querySelectorAll("select").forEach((s) => { s.disabled = true; });
    try {
      await nar(valt);
    } catch (e) {
      fel.textContent = e.message;
      falten.querySelectorAll("select").forEach((s) => { s.disabled = false; });
    }
  });
  return el("details", { open: fil.kalla !== "sparade" },
    el("summary", {}, "Kolumner i filen"),
    el("p", {}, fil.kolumner ? "Kontrollera att kolumnerna stämmer. Valet sparas till nästa fil från samma bank."
      : "Kolumnerna gick inte att känna igen. Välj dem här."), falten, fel);
}

async function importerna({ foretag, adress, farSkriva, gaTill }) {
  const alla = await hamta(`/companies/${foretag.id}/bank/imports`);
  const fel = el("p", { class: "fel", role: "alert" });
  const angra = (i) => el("button", { type: "button", class: "lank", onclick: async (e) => {
    if (!confirm(`Ta bort ${antalRader(i.antal_nya)} från ${i.filnamn}?`)) return;
    e.target.disabled = true;
    try {
      await utfor(foretag.id, "angra_bankimport", { import_id: i.id });
      gaTill(`${adress}/importer`);
    } catch (orsak) {
      fel.textContent = orsak.message;
      e.target.disabled = false;
    }
  } }, "Ångra");
  return [
    el("p", {}, el("a", { href: adress }, "Alla bankrader")), el("h1", {}, "Importer"), fel,
    alla.length === 0 ? el("p", {}, "Inga importer än.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Inlagd", "Fil", "Konto", "Period"].map((r) => el("th", { scope: "col" }, r)),
        el("th", { scope: "col", class: "tal" }, "Rader"), el("th", { scope: "col", class: "tal" }, "Bokförda"),
        farSkriva && el("th", { scope: "col" }, "Ångra"))),
      el("tbody", {}, alla.map((i) => el("tr", {}, el("td", { class: "datum" }, lokalDag(i.skapad)),
        el("td", {}, i.inklistrad ? "Inklistrad text" : i.filnamn), el("td", {}, i.konto_id),
        el("td", { class: "datum" }, i.fran ? `${i.fran} till ${i.tom}` : ""), el("td", { class: "tal" }, i.antal_nya),
        el("td", { class: "tal" }, i.antal_bokforda),
        farSkriva && el("td", {}, i.kan_angras ? angra(i) : "Har bokförda rader")))))),
  ];
}

const antalRader = (n) => (n === 1 ? "1 rad" : `${n} rader`);

/** Kommandot som bokför raden mot en faktura eller ett kvitto. */
async function kommandot(foretag, rad, f) {
  const betalning = { datum: rad.datum, belopp: Math.abs(rad.ore), bankrad_id: rad.id };
  if (f.slag === "kundfaktura") return ["betala_kundfaktura", { faktura_id: f.id, ...betalning }];
  if (f.slag === "leverantorsfaktura") return ["betala_leverantorsfaktura", { underlag_id: f.id, ...betalning }];
  const u = (await hamta(`/companies/${foretag.id}/receipts`)).find((k) => k.id === f.id);
  if (!u) throw new Error("Kvittot finns inte längre");
  const leverantor = u.leverantor || rad.text;
  return ["bokfor_underlag", {
    underlag_id: u.id, bankrad_id: rad.id, datum: rad.datum, leverantor, text: u.beskrivning || leverantor,
    total_ore: u.total_ore, moms_ore: u.moms_ore ?? 0,
  }];
}

async function visaRad({ foretag, del, adress, farSkriva, gaTill }) {
  const [alla, forslagen, konton, regler] = await Promise.all([
    hamta(`/companies/${foretag.id}/bank/transactions`), hamtaForslag(foretag), hamta(`/companies/${foretag.id}/accounts`),
    hamta(`/companies/${foretag.id}/bank/rules`)]);
  const rad = alla.find((r) => r.id === Number(del));
  if (!rad) throw new Error("Bankraden finns inte");
  const klar = () => gaTill(adress);
  const fel = el("p", { class: "fel", role: "alert" });
  const direkt = (namn, kommando, payload, klass) => el("button", { type: "button", class: klass, onclick: async (e) => {
    e.target.disabled = true;
    try {
      await utfor(foretag.id, kommando, payload);
      klar();
    } catch (orsak) {
      fel.textContent = orsak.message;
      e.target.disabled = false;
    }
  } }, namn);
  const huvud = [el("p", {}, el("a", { href: adress }, "Alla bankrader")), el("h1", {}, rad.text || "Bankrad"),
    el("dl", {}, el("dt", {}, "Datum"), el("dd", {}, rad.datum), el("dt", {}, "Belopp"), el("dd", {}, `${kr(rad.ore)} kr`),
      el("dt", {}, "Status"), el("dd", {}, URVAL[rad.status] ?? rad.status),
      rad.verifikation_id && [el("dt", {}, "Bokföring"), el("dd", {},
        el("a", { href: `#/${foretag.id}/verifikationer/${rad.verifikation_id}` }, "Visa verifikationen"))])];
  if (rad.status === "ignorerad" && farSkriva) {
    return [...huvud, direkt("Ta tillbaka raden", "aterstall_bankrad", { bankrad_id: rad.id }), fel];
  }
  if (rad.status !== "ny" || !farSkriva) return huvud;

  const forslag = forslagen.get(rad.id) ?? [];
  const bokforda = forslag.filter((f) => f.slag === "verifikation");
  const val = forslag.filter((f) => f.slag !== "verifikation");
  // En regel eller en överföring fyller i fälten, så att uppgifterna går att ändra
  const ifyllt = (f) => ({
    konto: f?.konto ?? "",
    motpart: (f?.slag === "flytt" ? foretag.namn : regler.find((r) => f?.slag === "regel" && r.id === f.id)?.motpart) ?? "",
  });
  const egnaFalt = (f) => !f || f.slag === "flytt" || f.slag === "regel";
  const eget = el("fieldset", { hidden: !egnaFalt(val[0]) },
    el("div", { class: "faltrad" },
      falt("Konto", "konto", { inputmode: "numeric", list: "bankmotkonton", autocomplete: "off", value: ifyllt(val[0]).konto }, "Skriv numret eller sök på namnet"),
      falt("Text", "text", { value: rad.text }), falt("Motpart", "motpart", { value: ifyllt(val[0]).motpart }, "Vem du betalade till eller fick pengar från")),
    el("datalist", { id: "bankmotkonton" }, konton.filter((k) => k.aktiv).map((k) =>
      el("option", { value: k.nummer }, `${k.nummer} ${k.namn}`))));
  const alternativ = [...val.map((f, i) => [String(i), f.text]), ["eget", "Välj konto själv"]].map(([varde, text], i) =>
    el("label", {}, el("input", { type: "radio", name: "val", value: varde, checked: i === 0,
      onchange: () => {
        const f = val[varde];
        eget.hidden = !egnaFalt(f);
        for (const [namn, v] of Object.entries(ifyllt(f))) eget.querySelector(`[name=${namn}]`).value = v;
      } }), text));
  let valt;
  return [...huvud,
    bokforda.length > 0 && [el("h2", {}, "Är den redan bokförd?"), ...bokforda.map((f) => el("p", {}, `${f.text} `,
      direkt("Koppla ihop", "koppla_bankrad", { bankrad_id: rad.id, verifikation_id: f.id }, "lank")))],
    el("h2", {}, "Bokför raden"),
    medGranskning({
      foretag,
      faltlista: [el("fieldset", { class: "val", hidden: val.length === 0 }, alternativ), eget],
      uppgifter: (data) => {
        valt = val[data.get("val")];
        if (!egnaFalt(valt)) return kommandot(foretag, rad, valt);
        if (!/^\d{4}$/.test(data.get("konto").trim())) throw new Error("Skriv ett konto med fyra siffror");
        if (!data.get("motpart").trim()) throw new Error("Fyll i motpart");
        return ["bokfor_bankrad", { bankrad_id: rad.id, motkonto: Number(data.get("konto")),
          text: data.get("text").trim() || rad.text, motpart: data.get("motpart") }];
      },
      visa: (r) => forhandsvisning("", r),
      klar: async (ver) => {
        // En överföring syns på båda kontona men bokförs en gång
        if (valt?.slag === "flytt" && ver.rader.some((r) => r.konto_id === valt.konto)) {
          await utfor(foretag.id, "koppla_bankrad", { bankrad_id: valt.id, verifikation_id: ver.verifikation.id });
        }
        klar();
      },
    }),
    el("p", {}, direkt("Hoppa över raden", "ignorera_bankrad", { bankrad_id: rad.id }, "lank")), fel,
  ].flat(2);
}

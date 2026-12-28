import { hamta, laddaUpp, utfor } from "./api.js";
import { beloppsfalt, el, falt, handling, kr, lista, tillOre } from "./dom.js";
import { forhandsvisning, medGranskning } from "./granskning.js";

/** Köp och insättningar som är bokförda från banken men saknar kvitto eller underlag. */
export async function kopkvitton(sida) {
  const { foretag, fraga, adress, farSkriva, gaTill } = sida;
  const [kop, insattningar, uttag] = await Promise.all([
    hamta(`/companies/${foretag.id}/bank/missing-receipts`),
    hamta(`/companies/${foretag.id}/bank/missing-deposit-docs`),
    hamta(`/companies/${foretag.id}/bank/unmatched-withdrawals`),
  ]);
  const har = `${adress}/kvitton`;
  if (fraga.has("kop")) return laggTillKvitto(sida, har, kop.find((k) => k.verifikation_id === Number(fraga.get("kop"))));
  return [
    el("p", {}, el("a", { href: adress }, "Alla bankrader")),
    el("h1", {}, "Köp utan kvitto"),
    el("p", {}, "Köpen är bokförda från banken, men kvittot saknas. Momsen får dras av först när kvittot finns."),
    kop.length === 0 ? el("p", {}, "Alla köp har kvitto.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Datum", "Text", "Belopp", "Verifikation", farSkriva && "Kvitto"].filter(Boolean).map((t) =>
        el("th", { scope: "col", class: t === "Belopp" && "tal" }, t)))),
      el("tbody", {}, kop.map((k) => el("tr", {}, el("td", { class: "datum" }, k.datum), el("td", { class: "bryt" }, k.text),
        el("td", { class: "tal" }, kr(-k.ore)),
        el("td", {}, el("a", { href: `#/${foretag.id}/verifikationer/${k.verifikation_id}` }, k.verifikation_nr)),
        farSkriva && el("td", {}, el("a", { href: `${har}?kop=${k.verifikation_id}` }, "Lägg till kvitto"))))))),
    el("h2", {}, "Insättningar utan underlag"),
    el("p", {}, "Insättningar bokförda från banken utan kopplat underlag eller faktura (inklusive skattekonto och momsåterbäring)."),
    insattningar.length === 0 ? el("p", {}, "Alla insättningar har underlag.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Datum", "Text", "Belopp", "Verifikation"].map((t) =>
        el("th", { scope: "col", class: t === "Belopp" && "tal" }, t)))),
      el("tbody", {}, insattningar.map((k) => el("tr", {}, el("td", { class: "datum" }, k.datum), el("td", { class: "bryt" }, k.text),
        el("td", { class: "tal" }, kr(k.ore)),
        el("td", {}, el("a", { href: `#/${foretag.id}/verifikationer/${k.verifikation_id}` }, k.verifikation_nr))))))),
    ...(uttag.length > 0 ? [
      el("h2", {}, "Egna uttag utan privat betalt köp"),
      el("p", {}, "Uttag på 2013 som inte matchar något privat betalt kvitto på 2018. Om uttaget var ersättning för ett köp, lägg in kvittot. Annars kan du markera det som rent privat."),
      el("div", { class: "rulla" }, el("table", {},
        el("thead", {}, el("tr", {}, ["Datum", "Text", "Belopp", "Verifikation", farSkriva && ""].filter((x) => x !== false).map((t) =>
          el("th", { scope: "col", class: t === "Belopp" && "tal" }, t)))),
        el("tbody", {}, uttag.map((u) => el("tr", {},
          el("td", { class: "datum" }, u.datum),
          el("td", { class: "bryt" }, u.text),
          el("td", { class: "tal" }, kr(-u.ore)),
          el("td", {}, el("a", { href: `#/${foretag.id}/verifikationer/${u.verifikation_id}` }, u.verifikation_nr)),
          farSkriva && el("td", {}, handling("Rent privat", async () => {
            await utfor(foretag.id, "markera_privat_uttag", { bankrad_id: u.bankrad_id, privat: true });
            gaTill(har);
          }))))))),
    ] : []),
  ];
}

async function laggTillKvitto({ foretag, fraga, farSkriva, gaTill }, har, kop) {
  if (!farSkriva) throw new Error("Du får läsa men inte ändra i det här företaget");
  if (!kop) throw new Error("Köpet finns inte, eller har redan fått sitt kvitto");
  const [alla, foretaget] = await Promise.all([hamta(`/companies/${foretag.id}/receipts`), hamta(`/companies/${foretag.id}`)]);
  const obokforda = alla.filter((u) => u.status === "ny" || u.status === "klar");
  const ifyllt = (u) => ({
    leverantor: u?.leverantor || kop.text, datum: u?.datum ?? kop.datum, moms: u?.moms_ore ? beloppsfalt(u.moms_ore) : "" });
  const start = obokforda.find((u) => u.id === Number(fraga.get("kvitto")));
  const fil = falt("Bild eller PDF", "fil", { type: "file", accept: "image/*,application/pdf" });
  fil.hidden = Boolean(start);
  const val = lista("Kvitto", "underlag", [["", "Ladda upp ett nytt"], ...obokforda.map((u) =>
    [u.id, [u.leverantor || u.filnamn, u.datum, u.total_ore !== null && `${kr(u.total_ore)} kr`].filter(Boolean).join(", ")])],
  { onchange: (e) => {
    const u = obokforda.find((x) => x.id === Number(e.target.value));
    fil.hidden = Boolean(u);
    for (const [namn, varde] of Object.entries(ifyllt(u))) {
      if (form.elements[namn]) form.elements[namn].value = varde;
    }
  } });
  val.querySelector("select").value = start?.id ?? "";
  const fyllda = ifyllt(start);
  // Samma fil laddas bara upp en gång, även om uppgifterna ändras och granskas igen
  let uppladdad;
  const [form, granskning] = medGranskning({
    foretag,
    kommando: "komplettera_kvitto",
    faltlista: [
      val, fil,
      el("div", { class: "faltrad" },
        falt("Leverantör", "leverantor", { required: true, value: fyllda.leverantor }),
        falt("Kvittots datum", "datum", { type: "date", required: true, value: fyllda.datum }),
        foretaget.momsregistrerad && falt("Varav moms", "moms", { inputmode: "decimal", value: fyllda.moms }, "Enligt kvittot")),
    ],
    uppgifter: async (data) => {
      const moms = tillOre(data.get("moms") ?? "");
      let id = Number(data.get("underlag"));
      if (!id) {
        const vald = data.get("fil");
        if (vald.size === 0) throw new Error("Välj en fil eller ett kvitto som redan är uppladdat");
        if (uppladdad?.namn !== vald.name || uppladdad.storlek !== vald.size || uppladdad.andrad !== vald.lastModified) {
          uppladdad = { namn: vald.name, storlek: vald.size, andrad: vald.lastModified, id: (await laddaUpp(foretag.id, vald)).id };
        }
        id = uppladdad.id;
      }
      await utfor(foretag.id, "spara_underlag_uppgifter", {
        underlag_id: id, leverantor: data.get("leverantor"), datum: data.get("datum"), total_ore: -kop.ore, moms_ore: moms });
      return { underlag_id: id, verifikation_id: kop.verifikation_id };
    },
    visa: (p) => p ? forhandsvisning(null, p) : [el("p", {}, "Bokföringen stämmer redan. Kvittot kopplas till köpet.")],
    knapp: "Spara",
    klar: () => gaTill(`#/${foretag.id}/verifikationer/${kop.verifikation_id}`),
  });
  return [
    el("p", {}, el("a", { href: har }, "Alla köp utan kvitto")),
    el("h1", { class: "bryt" }, `Kvitto till ${kop.text}`),
    el("p", {}, `${kop.datum} · ${kr(-kop.ore)} kr · `, el("a", { href: `#/${foretag.id}/verifikationer/${kop.verifikation_id}` }, "Visa verifikationen")),
    form, granskning,
  ];
}

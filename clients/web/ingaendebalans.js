import { hamta } from "./api.js";
import { el, kr, tillOre } from "./dom.js";
import { kontotabell, medGranskning } from "./granskning.js";

/** Sida under Företaget: ange och granska ingående balans för företagets första räkenskapsår (#323). */
export async function ingaendeBalans({ foretag, adress, farSkriva, gaTill }) {
  const [arLista, konton] = await Promise.all([
    hamta(`/companies/${foretag.id}/fiscal-years`),
    hamta(`/companies/${foretag.id}/accounts`),
  ]);

  const ut = [
    el("p", {}, el("a", { href: adress }, "← Företaget")),
    el("h1", {}, "Ingående balans"),
  ];

  if (arLista.length === 0) {
    ut.push(el("p", {}, "Företaget har inget räkenskapsår än. Ange först när det första året börjar och slutar, under ",
      el("a", { href: adress }, "Företaget"), ". Kom sedan tillbaka hit."));
    return ut;
  }

  // Företagets första räkenskapsår (tidigaste startdatum).
  const forsta = [...arLista].sort((a, b) => a.start.localeCompare(b.start))[0];
  const huvudbok = await hamta(`/companies/${foretag.id}/reports/general-ledger?ar_id=${forsta.id}`);
  const befintliga = huvudbok
    .filter((k) => k.ingaende !== 0 && k.konto < 3000)
    .map((k) => ({ konto: k.konto, kontonamn: k.namn, ore: k.ingaende }));

  ut.push(el("p", {},
    `Första räkenskapsåret: ${forsta.start} – ${forsta.slut}. `,
    "Ingående balans anges bara på balanskonton (1000–2999) för företagets första räkenskapsår. ",
    "För senare år förs utgående balans över automatiskt vid årsavslut."));

  if (forsta.stangt) {
    ut.push(el("p", { class: "fel" },
      "Det första räkenskapsåret är avslutat och stängt. Ingående balans kan inte längre ändras."));
    if (befintliga.length > 0) {
      ut.push(kontotabell("Sparad ingående balans", befintliga));
    }
    return ut;
  }

  if (!farSkriva) {
    ut.push(el("p", {}, "Bara den som får bokföra kan ändra ingående balans."));
    if (befintliga.length > 0) {
      ut.push(kontotabell("Sparad ingående balans", befintliga));
    }
    return ut;
  }

  const balanskonton = konton.filter((k) => k.aktiv && k.nummer >= 1000 && k.nummer < 3000);
  const listId = "balans-kontolista";
  const kropp = el("tbody");
  const status = el("p", { "aria-live": "polite" });
  const radFel = el("p", { class: "fel", role: "alert" });

  let granskaKnapp = null;

  const las = () => [...kropp.rows].map((tr) => {
    const [kontoStr, debetStr, kreditStr] = [...tr.querySelectorAll("input")].map((i) => i.value.trim());
    if (!kontoStr && !debetStr && !kreditStr) return null;
    const match = /^\d{4}/.exec(kontoStr);
    if (!match) throw new Error(kontoStr ? `”${kontoStr}” är inget kontonummer` : "Välj balanskonto på raden");
    const nr = Number(match[0]);
    if (nr < 1000 || nr >= 3000) {
      throw new Error(`Konto ${nr} är ett resultatkonto. Ingående balans får bara innehålla balanskonton (1000–2999).`);
    }
    const [d, k] = [tillOre(debetStr), tillOre(kreditStr)];
    if (d && k) throw new Error(`Konto ${nr} har både debet och kredit. Ange bara en sida.`);
    if (!d && !k) throw new Error(`Ange ett belopp för konto ${nr}`);
    return { konto: nr, ore: d - k };
  }).filter(Boolean);

  const uppdateraSumma = () => {
    radFel.textContent = "";
    try {
      const rader = las();
      const debet = rader.reduce((s, r) => s + Math.max(0, r.ore), 0);
      const kredit = rader.reduce((s, r) => s + Math.max(0, -r.ore), 0);
      const skillnad = debet - kredit;
      if (rader.length === 0) {
        status.textContent = "Inga rader angivna (sparar tom ingående balans).";
        if (granskaKnapp) granskaKnapp.disabled = false;
      } else if (skillnad === 0) {
        status.textContent = `Summa debet ${kr(debet)} kr · Summa kredit ${kr(kredit)} kr · Balanserar (skillnad 0,00 kr).`;
        if (granskaKnapp) granskaKnapp.disabled = false;
      } else {
        status.textContent = `Summa debet ${kr(debet)} kr · Summa kredit ${kr(kredit)} kr · Skiljer ${kr(Math.abs(skillnad))} kr (${skillnad > 0 ? "kredit" : "debet"} är för lågt).`;
        if (granskaKnapp) granskaKnapp.disabled = true;
      }
    } catch (e) {
      status.textContent = "";
      radFel.textContent = e.message;
      if (granskaKnapp) granskaKnapp.disabled = true;
    }
  };

  const lagg = (rad) => {
    const inp = (etikett, varde, eg) =>
      el("td", {}, el("input", { "aria-label": etikett, value: varde, oninput: uppdateraSumma, autocomplete: "off", ...eg }));
    const tr = el("tr", {},
      inp("Balanskonto", rad?.konto ?? "", { list: listId, class: "konto" }),
      inp("Debet", rad?.ore > 0 ? kr(rad.ore) : "", { inputmode: "decimal", class: "tal" }),
      inp("Kredit", rad?.ore < 0 ? kr(-rad.ore) : "", { inputmode: "decimal", class: "tal" }),
      el("td", {}, el("button", {
        type: "button",
        class: "lank",
        onclick: () => {
          tr.remove();
          uppdateraSumma();
        },
      }, "Ta bort")));
    kropp.append(tr);
  };

  (befintliga.length > 0 ? befintliga : [null, null]).forEach(lagg);

  const editor = el("fieldset", {},
    el("legend", {}, "Balanskonton (1000–2999)"),
    el("datalist", { id: listId }, balanskonton.map((k) => el("option", { value: k.nummer }, `${k.nummer} ${k.namn}`))),
    el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {},
        el("th", { scope: "col" }, "Konto"),
        el("th", { scope: "col", class: "tal" }, "Debet"),
        el("th", { scope: "col", class: "tal" }, "Kredit"),
        el("td"))),
      kropp)),
    el("p", {}, el("button", {
      type: "button",
      class: "lank",
      onclick: () => {
        lagg(null);
        kropp.lastElementChild.querySelector("input").focus();
      },
    }, "Lägg till konto")),
    status,
    radFel);

  const [form, granskning] = medGranskning({
    foretag,
    kommando: "satt_ingaende_balans",
    rubrik: "Så här sparas ingående balans",
    knapp: "Spara ingående balans",
    faltlista: [editor],
    uppgifter: () => {
      const rader = las();
      const summa = rader.reduce((s, r) => s + r.ore, 0);
      if (summa !== 0) {
        throw new Error(`Ingående balans balanserar inte (skiljer ${kr(Math.abs(summa))} kr).`);
      }
      return { ar_id: forsta.id, rader };
    },
    visa: (res) => res.rader.length > 0
      ? [el("p", {}, `Räkenskapsår ${res.ar_etikett} · Balansomslutning ${kr(res.omslutning)} kr`), kontotabell(null, res.rader)]
      : [el("p", {}, `Räkenskapsår ${res.ar_etikett} · Ingen ingående balans (0,00 kr).`)],
    klar: () => gaTill(`${adress}/ingaende-balans`),
  });

  granskaKnapp = form.querySelector("button[type='submit']");
  uppdateraSumma();

  ut.push(form, granskning);
  return ut;
}

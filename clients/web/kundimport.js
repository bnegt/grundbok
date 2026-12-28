import { skicka, utforHandelse, utfor } from "./api.js";
import { el, falt, formular, handling, lasText, lista } from "./dom.js";

const FALT = {
  namn: "Namn", orgnr: "Organisationsnummer", momsregnr: "Momsregistreringsnummer", referens: "Referens", adress: "Adress",
  postnr: "Postnummer", ort: "Ort", land: "Land", epost: "E-post", betalningsvillkor: "Betalningsvillkor", aktiv: "Aktiv",
};
const antalKunder = (n) => (n === 1 ? "1 kund" : `${n} kunder`);

export function importera({ foretag, adress, farSkriva }) {
  if (!farSkriva) throw new Error("Du får läsa men inte ändra i det här företaget");
  const granskning = el("section", { hidden: true, "aria-label": "Granska" });
  const form = formular("Granska", [
    falt("CSV-fil med kunder", "fil", { type: "file", required: true, accept: ".csv,.txt,text/csv,text/plain" },
      "Den första raden ska vara rubriker, till exempel Namn, Organisationsnummer och E-post. Från Excel sparar du filen som CSV."),
  ], async (data) => {
    await granska(await lasText(data.get("fil")));
    form.hidden = true;
    granskning.hidden = false;
    granskning.querySelector("h2").focus();
  });

  async function granska(innehall, kolumner) {
    const svar = await skicka(`/companies/${foretag.id}/customers/import/preview`, { innehall, kolumner });
    const trasiga = svar.rader.filter((r) => r.fel);
    const hela = svar.rader.filter((r) => !r.fel);
    const lika = hela.filter((r) => r.kund_id && r.andrar.length === 0);
    // En kund som finns ändras bara om man väljer det
    const val = hela.filter((r) => !lika.includes(r)).map((r) => ({ ...r, ruta: el("input", { type: "checkbox", checked: !r.kund_id,
      "aria-label": `${r.kund_id ? "Ändra" : "Lägg till"} ${r.uppgifter.namn}` }) }));
    const spara = val.length > 0 && formular("Spara valda kunder", [], async () => {
      const kunder = val.filter((r) => r.ruta.checked).map((r) => ({ kund_id: r.kund_id, ...r.uppgifter }));
      if (kunder.length === 0) throw new Error("Välj minst en kund");
      const { result, handelse_id } = await utforHandelse(foretag.id, "importera_kunder", { kunder });
      visaKlart(result, handelse_id);
    });
    granskning.replaceChildren(...[
      el("h2", { tabindex: -1 }, `${antalKunder(svar.rader.length)} i filen`),
      kolumnval(svar, (nya) => granska(innehall, nya)),
      lika.length > 0 && el("p", {}, `${antalKunder(lika.length)} finns redan med samma uppgifter och hoppas över.`),
      trasiga.length > 0 && el("details", { class: "obs", open: true },
        el("summary", {}, `${antalKunder(trasiga.length)} kommer inte med`),
        el("ul", {}, trasiga.map((r) => el("li", {}, `Rad ${r.rad}${r.uppgifter.namn ? `, ${r.uppgifter.namn}` : ""}: ${r.fel}`)))),
      val.length > 0 && el("div", { class: "rulla" }, el("table", {},
        el("thead", {}, el("tr", {}, ["Ta med", "Namn", "Organisationsnummer", "Ort", "Vad som händer"].map((t) => el("th", { scope: "col" }, t)))),
        el("tbody", {}, val.map((r) => el("tr", {}, el("td", {}, r.ruta), el("td", {}, r.uppgifter.namn), el("td", {}, r.uppgifter.orgnr),
          el("td", {}, r.uppgifter.ort),
          el("td", {}, r.kund_id ? `Finns. Ändrar ${r.andrar.map((f) => FALT[f].toLowerCase()).join(", ")}` : "Ny kund")))))),
      spara,
      el("button", { type: "button", class: "lank", onclick: () => {
        granskning.hidden = true;
        form.hidden = false;
      } }, "Välj en annan fil"),
    ].filter(Boolean));
  }

  function visaKlart({ nya, andrade }, handelseId) {
    const text = [nya > 0 && `${antalKunder(nya)} lades till.`, andrade > 0 && `${antalKunder(andrade)} ändrades.`].filter(Boolean).join(" ");
    granskning.replaceChildren(el("p", { role: "status" }, text),
      el("a", { class: "knapp", href: adress }, "Visa kunderna"),
      handling("Ångra importen", async () => {
        await utfor(foretag.id, "angra_handelse", { handelse_id: handelseId });
        granskning.replaceChildren(el("p", { role: "status" }, "Importen är ångrad."), el("a", { class: "knapp", href: adress }, "Visa kunderna"));
      }));
  }
  return [el("p", {}, el("a", { href: adress }, "Alla kunder")), el("h1", {}, "Importera kunder"), form, granskning];
}

/** Vilken kolumn i filen som är vad. Granskningen görs om när valet ändras. */
function kolumnval({ rubriker, prov, kolumner }, nar) {
  const val = rubriker.map((r, i) => {
    const exempel = prov.map((p) => p[i]).find(Boolean);
    return [i, `${r || `Kolumn ${i + 1}`}${exempel ? ` (${exempel.slice(0, 30)})` : ""}`];
  });
  const fel = el("p", { class: "fel", role: "alert" });
  const falten = el("div", { class: "faltrad" }, Object.entries(FALT).map(([namn, etikett]) => {
    const nod = lista(etikett, namn, [["", namn === "namn" ? "Välj" : "Finns inte"], ...val]);
    nod.querySelector("select").value = kolumner[namn] ?? "";
    return nod;
  }));
  falten.addEventListener("change", async () => {
    const valda = [...falten.querySelectorAll("select")];
    fel.textContent = "";
    valda.forEach((s) => { s.disabled = true; });
    try {
      await nar(Object.fromEntries(valda.filter((s) => s.value !== "").map((s) => [s.name, Number(s.value)])));
    } catch (e) {
      fel.textContent = e.message;
      valda.forEach((s) => { s.disabled = false; });
    }
  });
  const hittad = kolumner.namn !== undefined;
  return el("details", { open: !hittad }, el("summary", {}, "Kolumner i filen"),
    el("p", {}, hittad ? "Kontrollera att kolumnerna stämmer." : "Välj kolumnen med kundens namn."), falten, fel);
}

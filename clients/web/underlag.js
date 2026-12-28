import { hamta, laddaUpp, utfor } from "./api.js";
import { beloppsfalt, el, falt, idag, kr, lista, tillOre } from "./dom.js";
import { forhandsvisning, medGranskning } from "./granskning.js";

const STATUS = { ny: "Ny", klar: "Att bokföra", obetald: "Obetald faktura", bokford: "Bokförd", bilaga: "Bilaga" };
const URVAL = {
  kvar: ["Att bokföra", (u) => u.status === "ny" || u.status === "klar"],
  obetald: ["Obetalda fakturor", (u) => u.status === "obetald"],
  bokford: ["Bokförda", (u) => u.status === "bokford"],
  bilaga: ["Bilagor", (u) => u.status === "bilaga"],
  alla: ["Alla", () => true],
};
const OMVAND = [["", "Nej"], ["eu_tjanst", "Tjänst från ett annat EU-land"], ["utanfor_eu_tjanst", "Tjänst från ett land utanför EU"],
  ["eu_vara", "Vara från ett annat EU-land"], ["bygg", "Byggtjänst i Sverige"]];

export function underlag(sida) {
  return sida.del ? visaUnderlag(sida) : listan(sida);
}

async function listan({ foretag, fraga, adress, farSkriva, gaTill }) {
  const alla = await hamta(`/companies/${foretag.id}/receipts`);
  const urval = Object.hasOwn(URVAL, fraga.get("visa") ?? "") ? fraga.get("visa") : "kvar";
  const valda = alla.filter(URVAL[urval][1]);
  return [
    el("h1", {}, "Kvitton och leverantörsfakturor"),
    farSkriva && uppladdning(foretag, adress, gaTill),
    el("p", {}, el("select", { "aria-label": "Visa", onchange: (e) => gaTill(`${adress}?visa=${e.target.value}`) },
      Object.entries(URVAL).map(([varde, [text, passar]]) =>
        el("option", { value: varde, selected: varde === urval }, `${text} (${alla.filter(passar).length})`)))),
    valda.length === 0 ? el("p", {}, "Här finns inget just nu.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Fil", "Leverantör", "Datum", "Belopp", "Status"].map((t) =>
        el("th", { scope: "col", class: t === "Belopp" && "tal" }, t)))),
      el("tbody", {}, valda.map((u) => el("tr", {},
        el("td", { class: "bryt" }, el("a", { href: `${adress}/${u.id}` }, u.filnamn)), el("td", {}, u.leverantor),
        el("td", { class: "datum" }, u.datum ?? ""), el("td", { class: "tal" }, beloppsfalt(u.total_ore)),
        el("td", {}, STATUS[u.status] ?? u.status)))))),
  ];
}

function uppladdning(foretag, adress, gaTill) {
  const status = el("div", { role: "status" });
  const valj = el("input", { type: "file", id: "filer", multiple: true, accept: "image/*,application/pdf" });
  valj.addEventListener("change", async () => {
    const filer = [...valj.files];
    valj.disabled = true;
    const fel = [];
    let senaste;
    for (const [i, fil] of filer.entries()) {
      status.textContent = `Laddar upp ${i + 1} av ${filer.length} …`;
      try {
        senaste = await laddaUpp(foretag.id, fil);
      } catch (e) {
        fel.push(el("p", { class: "fel" }, `${fil.name}: ${e.message}`));
      }
    }
    valj.disabled = false;
    valj.value = "";
    if (fel.length === 0) return gaTill(filer.length === 1 ? `${adress}/${senaste.id}` : adress);
    status.replaceChildren(...fel, senaste && el("p", {}, el("a", { href: `${adress}?visa=kvar`, onclick: (e) => {
      e.preventDefault();
      gaTill(`${adress}?visa=kvar`);
    } }, "Visa de andra")) || "");
  });
  return el("div", { class: "falt uppladdning" }, el("label", { for: "filer" }, "Ladda upp bilder eller PDF"), valj, status);
}

function forhandsbild(foretag, u) {
  const adress = `/api/v1/companies/${foretag.id}/receipts/${u.id}/download`;
  const visas = /^image\/(jpeg|png|webp|gif)$/.test(u.mime) ? el("img", { src: adress, alt: `Bild av ${u.filnamn}` })
    : u.mime === "application/pdf" && el("iframe", { src: adress, title: u.filnamn });
  return el("div", { class: "forhandsbild" }, visas,
    el("p", {}, el("a", { href: adress, target: "_blank", rel: "noopener" }, "Öppna filen")));
}

/** Avläsningens varningar, sparade som JSON. */
function varningar(u) {
  const texter = [];
  const samla = (v) => typeof v === "string" ? texter.push(v) : v && Object.values(v).forEach(samla);
  try {
    samla(JSON.parse(u.varningar));
  } catch {
    return null;
  }
  return texter.length > 0 && el("ul", { class: "varning" }, texter.map((t) => el("li", {}, t)));
}

/** Hur köpet är betalt: konton som pengarna kan ha gått från, och vad som gäller för det som inte är betalt. */
function betalsatt(foretaget, bankkonton, konton) {
  const namn = (nummer) => konton.find((k) => k.nummer === nummer && k.aktiv)?.namn;
  const val = bankkonton.map((b) => [b.konto_id, `${b.konto_id} ${namn(b.konto_id) ?? "Bankkonto"}`]);
  if (namn(1910) && !bankkonton.some((b) => b.konto_id === 1910)) val.push([1910, `1910 ${namn(1910)}`]);
  if (foretaget.form === "enskild") val.push([2018, "Med privata pengar"]);
  val.push(foretaget.metod === "faktura" ? [2440, "Inte betald än"] : ["obetald", "Inte betald än"]);
  return val;
}

async function visaUnderlag({ foretag, del, adress, farSkriva, gaTill }) {
  const [alla, foretaget, bankkonton, konton, inventarier] = await Promise.all([
    hamta(`/companies/${foretag.id}/receipts`), hamta(`/companies/${foretag.id}`),
    hamta(`/companies/${foretag.id}/bank/accounts`), hamta(`/companies/${foretag.id}/accounts`),
    hamta(`/companies/${foretag.id}/assets`)]);
  const u = alla.find((x) => x.id === Number(del));
  if (!u) throw new Error("Kvittot finns inte");

  const koppladeInv = inventarier.filter((i) => i.underlag_id === u.id);
  const invLankar = koppladeInv.flatMap((i, idx) => [idx > 0 && ", ", el("a", { href: `#/${foretag.id}/inventarier/${i.id}` }, i.namn)]);

  const huvud = [el("p", {}, el("a", { href: adress }, "Alla kvitton")), el("h1", { class: "bryt" }, u.leverantor || u.filnamn)];
  if (u.status === "bokford" || !farSkriva) {
    const uppgift = (namn, varde) => varde && [el("dt", {}, namn), el("dd", {}, varde)];
    return [...huvud, el("div", { class: "sidvid" }, forhandsbild(foretag, u), el("dl", {},
      uppgift("Status", STATUS[u.status]), uppgift("Datum", u.datum),
      uppgift("Belopp", u.total_ore !== null && `${kr(u.total_ore)} kr`),
      uppgift("Varav moms", u.moms_ore > 0 && `${kr(u.moms_ore)} kr`), uppgift("Beskrivning", u.beskrivning),
      uppgift("Inventarium", koppladeInv.length > 0 && invLankar)))];
  }

  const kop = await hamta(`/companies/${foretag.id}/receipts/${u.id}/bank-matches`);
  const redanBokfort = kop.length > 0 && el("div", { class: "obs" },
    el("p", {}, "Köpet verkar redan vara bokfört från banken. Koppla ihop dem, så att det inte bokförs två gånger."),
    kop.map((k) => el("p", {}, `${k.datum} ${k.text} `,
      el("a", { href: `#/${foretag.id}/bank/kvitton?kop=${k.verifikation_id}&kvitto=${u.id}` }, `Koppla till ${k.verifikation_nr}`))));

  const val = betalsatt(foretaget, bankkonton, konton);
  const kostnader = konton.filter((k) => k.aktiv && k.nummer >= 1000 && !(k.nummer >= 1900 && k.nummer < 3000));
  const formularet = medGranskning({
    foretag,
    kommando: "bokfor_underlag",
    faltlista: [
      falt("Leverantör", "leverantor", { required: true, value: u.leverantor, autofocus: true }),
      falt("Datum", "datum", { type: "date", required: true, value: u.datum ?? idag() },
        foretaget.metod === "faktura" ? "Fakturans eller kvittots datum" : "Dagen då köpet betalades. För en obetald faktura: fakturans datum."),
      falt("Vad köpet gäller", "text", { required: true, value: u.beskrivning }),
      el("div", { class: "faltrad" },
        falt("Totalt, inklusive moms", "total", { required: true, inputmode: "decimal", value: beloppsfalt(u.total_ore) }),
        foretaget.momsregistrerad && falt("Varav moms", "moms", { inputmode: "decimal", value: u.moms_ore ? kr(u.moms_ore) : "" }, "Enligt kvittot")),
      falt("Konto", "konto", { required: true, list: "kostnadskonton", inputmode: "numeric", autocomplete: "off", value: u.konto_id ?? "" },
        "Vad köpet ska bokföras som, till exempel 6110 för kontorsmaterial"),
      el("datalist", { id: "kostnadskonton" }, kostnader.map((k) => el("option", { value: k.nummer }, `${k.nummer} ${k.namn}`))),
      lista("Betalt med", "betalt", val, {}, u.status === "obetald" ? "Sparad som obetald. Välj konto när den är betald." : undefined),
      falt("Förfallodag", "forfallodatum", { type: "date", value: u.forfallodatum ?? "" }, "Bara för fakturor"),
      foretaget.momsregistrerad && lista("Omvänd moms", "omvand", OMVAND, {}, "När säljaren inte har tagit ut moms, utan du ska redovisa den"),
    ],
    uppgifter: async (data) => {
      const konto = /^\d{4}$/.exec(data.get("konto").trim())?.[0];
      if (!konto) throw new Error("Välj ett konto med fyra siffror");
      const obetald = data.get("betalt") === "obetald";
      const gemensamt = {
        underlag_id: u.id,
        datum: data.get("datum"),
        leverantor: data.get("leverantor"),
        total_ore: tillOre(data.get("total")),
        moms_ore: tillOre(data.get("moms") ?? ""),
      };
      // Uppgifterna sparas på kvittot först. Bokföringen läser typen av omvänd moms därifrån.
      await utfor(foretag.id, "spara_underlag_uppgifter", {
        ...gemensamt,
        konto: Number(konto),
        beskrivning: data.get("text"),
        ...(data.get("forfallodatum") && { forfallodatum: data.get("forfallodatum") }),
        ...(data.has("omvand") && { omvand: data.get("omvand") }),
        obetald,
      });
      if (obetald) {
        gaTill(`${adress}?visa=obetald`);
        return null;
      }
      return { ...gemensamt, text: data.get("text"), kostnadskonto: Number(konto), motkonto: Number(data.get("betalt")) };
    },
    visa: (p) => forhandsvisning(null, p),
    klar: (v) => gaTill(`#/${foretag.id}/verifikationer/${v.verifikation.id}`),
  });
  const [form] = formularet;
  form.elements.omvand && (form.elements.omvand.value = u.omvand);
  if (u.status === "obetald") form.elements.betalt.value = "obetald";
  // En obetald faktura bokförs inte än vid kontantmetoden, så då finns inget att granska
  const knapp = form.querySelector("button[type=submit]");
  const namnge = () => { knapp.textContent = form.elements.betalt.value === "obetald" ? "Spara som obetald" : "Granska"; };
  form.elements.betalt.addEventListener("change", namnge);
  namnge();

  const fel = el("p", { class: "fel", role: "alert" });
  const invInfo = koppladeInv.length > 0 && el("div", { class: "obs" },
    el("p", {}, "Hör till inventarium: ", invLankar, ". Underlaget sparas som bilaga och bokförs inte två gånger."));
  const invSelect = inventarier.length > 0 && el("select", { "aria-label": "Välj inventarium" },
    inventarier.map((i) => el("option", { value: i.id }, `${i.namn} (${i.anskaffad})`)));
  const kopplaInv = inventarier.length > 0 && el("details", {},
    el("summary", {}, "Hör till ett inventarium"),
    el("p", {}, "Koppla fakturan till ett inventarium i förteckningen. Underlaget blir då bilaga och bokförs inte."),
    el("div", { class: "filter" }, invSelect, el("button", { type: "button", onclick: async () => {
      try {
        await utfor(foretag.id, "uppdatera_inventarie", { inventarie_id: Number(invSelect.value), underlag_id: u.id });
        gaTill(`${adress}/${u.id}`);
      } catch (e) {
        fel.textContent = e.message;
      }
    } }, "Koppla till inventarium")));
  const bilaga = u.status !== "bilaga" && el("button", { type: "button", class: "lank", onclick: async () => {
    try {
      await utfor(foretag.id, "markera_bilaga", { underlag_id: u.id });
      gaTill(`${adress}?visa=bilaga`);
    } catch (e) {
      fel.textContent = e.message;
    }
  } }, "Ska inte bokföras");
  const bort = !["bilaga", "obetald"].includes(u.status) && el("button", { type: "button", class: "lank", onclick: async () => {
    if (!confirm("Ta bort kvittot och filen? Det går inte att ångra.")) return;
    try {
      await utfor(foretag.id, "ta_bort_underlag", { underlag_id: u.id });
      gaTill(adress);
    } catch (e) {
      fel.textContent = e.message;
    }
  } }, "Ta bort kvittot");
  return [...huvud, el("div", { class: "sidvid" }, forhandsbild(foretag, u), el("div", {}, invInfo, redanBokfort, varningar(u), formularet,
    kopplaInv, el("div", { class: "knappar" }, bilaga, bort), fel))];
}

import { hamta, utfor } from "./api.js";
import { aiInstallningar } from "./ai.js";
import { bankkonton } from "./bankkonton.js";
import { delagare } from "./delagare.js";
import { exportera } from "./export.js";
import { ingaendeBalans } from "./ingaendebalans.js";
import { sieImport } from "./sieimport.js";
import { medlemmar } from "./medlemmar.js";
import { nycklar } from "./nycklar.js";
import { fakturamall } from "./mall.js";
import { pluginHantering } from "./plugin.js";
import { el, falt, formular, idag, lista } from "./dom.js";

/** Det som fakturan behöver men som inte är ifyllt. Den kan utfärdas ändå, eftersom små fakturor får vara enklare. */
export function saknas(f, kund) {
  const adress = (p) => p.adress && p.ort;
  return [
    ["företagets adress", adress(f)],
    ["organisationsnummer", f.orgnr],
    ["momsregistreringsnummer", !f.momsregistrerad || f.momsregnr],
    ["bankgiro eller något annat sätt att betala", f.bankgiro || f.plusgiro || f.iban || f.swish],
    ["kundens adress", adress(kund)],
  ].filter(([, finns]) => !finns).map(([namn]) => namn);
}

/** Visas bara innan den första fakturan är utfärdad. Sedan är serien låst. */
function nummerserie(foretag, nasta) {
  const sparat = el("p", { role: "status" });
  const form = formular("Spara nummer", [
    falt("Din första faktura får nummer", "nummer", { type: "number", min: 1, max: 999999999, required: true, value: nasta },
      "Har du fakturerat i ett annat program? Fortsätt med nästa nummer därifrån. Det går inte att ändra när den första fakturan är utfärdad."),
  ], async (data) => {
    const { nasta_nummer } = await utfor(foretag.id, "satt_nasta_nummer", { slag: "faktura", nummer: Number(data.get("nummer")) });
    sparat.textContent = `Nästa faktura får nummer ${nasta_nummer}.`;
  });
  return el("section", {}, el("h2", {}, "Fakturanummer"), form, sparat);
}

const FORMER = [["enskild", "Enskild firma"], ["ab", "Aktiebolag"], ["hb", "Handelsbolag"], ["kb", "Kommanditbolag"]];

/** Visas bara innan något är bokfört. Sedan ligger bolagsformen och räkenskapsåret fast. */
function grunderna(f, forsta, ladda) {
  const form = lista("Företagsform", "form", FORMER);
  form.querySelector("select").value = f.form;
  const ar = idag().slice(0, 4);
  return el("section", {}, el("h2", {}, "Företagsform och räkenskapsår"),
    el("p", {}, "Går att ändra tills den första verifikationen är bokförd."),
    formular("Byt företagsform", [form], async (data) => {
      await utfor(f.id, "byt_bolagsform", { form: data.get("form") });
      ladda();
    }),
    formular("Spara räkenskapsår", [
      el("div", { class: "faltrad" },
        falt("Första året börjar", "start", { type: "date", required: true, value: forsta?.start ?? `${ar}-01-01` }),
        falt("Första året slutar", "slut", { type: "date", required: true, value: forsta?.slut ?? `${ar}-12-31` })),
      el("p", {}, f.form === "enskild" ? "En enskild firma slutar året den 31 december. Det första året får vara högst 18 månader."
        : "Det första året får vara kortare eller längre än tolv månader, men högst 18."),
    ], async (data) => {
      await utfor(f.id, "satt_forsta_rakenskapsar", Object.fromEntries(data));
      ladda();
    }));
}

export function foretaget(sida) {
  if (sida.del === "ai") return aiInstallningar(sida);
  if (sida.del === "delagare") return delagare(sida);
  if (sida.del === "bankkonton") return bankkonton(sida);
  if (sida.del === "export") return exportera(sida);
  if (sida.del === "ingaende-balans") return ingaendeBalans(sida);
  if (sida.del === "sie") return sieImport(sida);
  if (sida.del === "nycklar") return nycklar(sida);
  if (sida.del === "anvandare") return medlemmar(sida);
  if (sida.del === "plugin") return pluginHantering(sida);
  return sida.del === "mall" ? fakturamall(sida) : uppgifterna(sida);
}

async function uppgifterna({ foretag, farSkriva, farAdministrera, bytNamn, adress, gaTill }) {
  const [f, fakturor, ar] = await Promise.all([hamta(`/companies/${foretag.id}`), hamta(`/companies/${foretag.id}/invoices`),
    hamta(`/companies/${foretag.id}/fiscal-years`)]);
  const rubrik = [el("h1", {}, "Företaget"), (f.form === "hb" || f.form === "kb")
    && el("p", {}, el("a", { href: `${adress}/delagare` }, "Delägare och fördelning av resultatet")),
    el("p", {}, el("a", { href: `${adress}/export` }, "Exportera bokföringen med kvitton och filer")),
    el("p", {}, el("a", { href: `${adress}/ingaende-balans` }, "Ingående balans (första räkenskapsåret)")),
    farSkriva && el("p", {}, el("a", { href: `${adress}/sie` }, "Importera SIE 4-fil")),
    farAdministrera && el("p", {}, el("a", { href: `${adress}/bankkonton` }, "Bankkonton")),
    farAdministrera && el("p", {}, el("a", { href: `${adress}/ai` }, "AI och kvittoavläsning")),
    farAdministrera && el("p", {}, el("a", { href: `${adress}/anvandare` }, "Användare och vad de får göra")),
    farAdministrera && el("p", {}, el("a", { href: `${adress}/nycklar` }, "API-nycklar för andra program")),
    el("p", {}, el("a", { href: `${adress}/plugin` }, "Plugin"))];
  if (!farAdministrera) {
    const uppgift = (namn, varde) => varde && [el("dt", {}, namn), el("dd", {}, varde)];
    return [...rubrik, el("dl", {}, uppgift("Namn", f.namn), uppgift("Organisationsnummer", f.orgnr),
      uppgift("Momsregistreringsnummer", f.momsregnr),
      uppgift("Adress", [f.adress, `${f.postnr} ${f.ort}`.trim()].filter(Boolean).join(", ")),
      uppgift("E-post", f.epost), uppgift("Telefon", f.telefon), uppgift("Bankgiro", f.bankgiro),
      uppgift("Plusgiro", f.plusgiro), uppgift("IBAN", f.iban), uppgift("Swish", f.swish)),
    el("p", {}, "Bara en administratör kan ändra uppgifterna.")];
  }

  const sparat = el("p", { role: "status" });
  const form = formular("Spara", [
    falt("Namn", "namn", { required: true, value: f.namn }),
    el("div", { class: "faltrad" },
      falt("Organisationsnummer", "orgnr", { value: f.orgnr }, f.form === "enskild" && "För enskild firma är det ditt personnummer"),
      f.momsregistrerad && falt("Momsregistreringsnummer", "momsregnr", { value: f.momsregnr },
        "Börjar med SE och har tolv siffror. Det måste stå på fakturan.")),
    el("div", { class: "val" }, el("label", {}, el("input", { type: "checkbox", name: "f_skatt", checked: f.f_skatt }),
      "Företaget är godkänt för F-skatt")),
    el("h2", {}, "Adress"),
    falt("Adress", "adress", { value: f.adress }),
    el("div", { class: "faltrad" }, falt("Postnummer", "postnr", { value: f.postnr }), falt("Ort", "ort", { value: f.ort })),
    f.form !== "enskild" && falt("Säte", "sate", { value: f.sate }, "Kommunen där styrelsen har sitt säte"),
    el("div", { class: "faltrad" }, falt("E-post", "epost", { type: "email", value: f.epost }),
      falt("Telefon", "telefon", { type: "tel", value: f.telefon })),
    el("h2", {}, "Så här betalar kunderna"),
    el("div", { class: "faltrad" }, falt("Bankgiro", "bankgiro", { value: f.bankgiro }),
      falt("Plusgiro", "plusgiro", { value: f.plusgiro })),
    el("div", { class: "faltrad" }, falt("IBAN", "iban", { value: f.iban }, "För kunder i andra länder"),
      falt("Swish", "swish", { value: f.swish }, "Fakturan får en QR-kod som kunden kan skanna")),
    falt("Betalningsvillkor i dagar", "villkor", { type: "number", min: 0, required: true, value: f.betalningsvillkor }),
  ].filter(Boolean), async (data) => {
    const { villkor, f_skatt, ...uppgifter } = Object.fromEntries(data);
    const nu = await utfor(foretag.id, "uppdatera_foretag", {
      ...uppgifter, f_skatt: f_skatt !== undefined, betalningsvillkor: Number(villkor) });
    bytNamn(nu.namn);
    sparat.textContent = "Uppgifterna är sparade.";
  });
  form.addEventListener("input", () => { sparat.textContent = ""; });
  return [...rubrik, el("p", {}, "Uppgifterna skrivs ut på dina fakturor. En faktura som redan är utfärdad behåller de gamla."),
    el("p", {}, el("a", { href: `${adress}/mall` }, "Ändra hur fakturor, offerter och följesedlar ser ut")), form, sparat,
    !fakturor.some((x) => x.nummer) && nummerserie(foretag, f.nasta_fakturanr),
    ar.every((a) => a.nasta_vernr === 1 && !a.stangt) && grunderna(f, ar[0], () => gaTill(adress))];
}

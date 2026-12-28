import { hamta } from "./api.js";
import { el, idag } from "./dom.js";

/** Företagets namn i ett filnamn, utan tecken som Windows inte tillåter. */
const filnamn = (namn) => namn.replace(/[\\/:*?"<>|\s]+/g, "-").replace(/^[-.]+|[-.]+$/g, "") || "foretag";

export async function exportera({ foretag, adress }) {
  const bas = `/companies/${foretag.id}`;
  // Filerna kontrolleras först, så att ingen får ett arkiv där något fattas utan att veta om det
  const [{ antal, trasiga }, ar] = await Promise.all([hamta(`${bas}/files/check`), hamta(`${bas}/fiscal-years`)]);
  const paket = (text, fraga = "") => el("p", {}, el("a", { class: "knapp", href: `/api/v1${bas}/package${fraga}`,
    download: `grundbok-${filnamn(foretag.namn)}-${idag()}.zip` }, text));
  return [
    el("p", {}, el("a", { href: adress }, "Företaget")),
    el("h1", {}, "Exportera bokföringen"),
    el("section", {}, el("h2", {}, "Allt i en zip-fil"),
      el("p", {}, "Bra att spara i arkivet eller lämna till en revisor. Filen innehåller:"),
      el("ul", {}, ["Bokföringen som SIE-filer, en för varje räkenskapsår", "Kvitton och andra underlag",
        "Utfärdade fakturor, offerter och följesedlar", "Filer från banken", "Årsbokslut som har laddats upp",
        "Logotyp och brevpapper", "En förteckning med kontrollsummor"].map((t) => el("li", {}, t))),
      trasiga.length === 0
        ? [el("p", {}, antal === 0 ? "Inga filer är sparade än, så bara SIE-filerna följer med."
          : `${antal} ${antal === 1 ? "fil är kontrollerad" : "filer är kontrollerade"} och ingen fattas.`), paket("Ladda ner allt")]
        : [el("p", { class: "fel", role: "alert" }, `${trasiga.length} av ${antal} filer saknas eller är skadade. Leta upp dem i en säkerhetskopia.`),
          el("ul", {}, trasiga.map((t) => el("li", {}, `${t.namn || t.fil} (${t.orsak})`))),
          paket("Ladda ner utan de filerna", "?tillat_trasiga=true")],
      el("p", {}, "Zip-filen går inte att läsa in i Grundbok igen. Vill du kunna återställa Grundbok säkerhetskopierar du hela datakatalogen.")),
    el("section", {}, el("h2", {}, "Bara SIE"),
      el("p", {}, "SIE-filen går att läsa in i de flesta andra bokföringsprogram. Kvitton och filer följer inte med."),
      ar.length === 0 ? el("p", {}, "Inget är bokfört än.") : el("ul", {}, ar.map((a) => el("li", {},
        el("a", { href: `/api/v1${bas}/reports/sie4?ar_id=${a.id}`, download: `grundbok-${a.start}-${a.slut}.se` },
          `${a.start} till ${a.slut}`))))),
  ];
}

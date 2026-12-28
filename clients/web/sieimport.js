import { skicka, utfor } from "./api.js";
import { el, falt, formular, kr } from "./dom.js";

function tillBase64(buffer) {
  const bytes = new Uint8Array(buffer);
  let bin = "";
  const steg = 0x8000;
  for (let i = 0; i < bytes.length; i += steg) {
    bin += String.fromCharCode(...bytes.subarray(i, i + steg));
  }
  return btoa(bin);
}

/** Sida under Företaget: välj, granska (inkl. PC8-avkodning) och importera en SIE 4-fil (#324). */
export async function sieImport({ foretag, adress, farSkriva, gaTill }) {
  const ut = [
    el("p", {}, el("a", { href: adress }, "← Företaget")),
    el("h1", {}, "Importera SIE 4-fil"),
  ];
  if (!farSkriva) {
    ut.push(el("p", {}, "Bara den som får bokföra kan importera en SIE 4-fil."));
    return ut;
  }

  const granskning = el("section", {});
  const fel = el("p", { class: "fel", role: "alert" });
  const status = el("p", { role: "status" });

  ut.push(
    el("p", {},
      "Välj en SIE 4-fil (.se eller .si) för att granska innehållet innan något bokförs. ",
      "Filer i både PC8 (standard för svenska bokföringsprogram) och UTF-8 stöds."),
    formular("Granska SIE-fil", [
      falt("SIE 4-fil", "fil", { type: "file", accept: ".se,.si,.sie,text/plain", required: true }),
    ], async (data) => {
      fel.textContent = "";
      status.textContent = "";
      const fil = data.get("fil");
      if (!fil || fil.size === 0) throw new Error("Välj en SIE 4-fil");
      const base64 = tillBase64(await fil.arrayBuffer());
      const { innehall, granskning: g } = await skicka(`/companies/${foretag.id}/reports/sie4/preview`, { base64 });

      // Samma nyckel vid ett nytt försök, så att filen inte bokförs två gånger om svaret försvann
      const nyckel = crypto.randomUUID();
      const uppgift = (namn, varde) => varde && [el("dt", {}, namn), el("dd", {}, varde)];
      const kanImportera = g.antal_verifikationer > 0 && !g.hinder;

      granskning.replaceChildren(el("div", {},
        el("h2", {}, "Granskning av SIE-filen"),
        el("dl", {},
          uppgift("Företag i filen", g.foretag_namn),
          uppgift("Organisationsnummer i filen", g.orgnr),
          uppgift("Räkenskapsår i filen", g.rakenskapsar.map(([s, e]) => `${s} – ${e}`).join(", ")),
          uppgift("Antal verifikationer", String(g.antal_verifikationer)),
          uppgift("Ingående balans i filen", g.ingaende_balans.length > 0
            ? `${g.ingaende_balans.length} konton (importeras inte, ange dem under Företaget → Ingående balans)`
            : "Ingen")),
        g.saknade_konton.length > 0 && el("p", { class: "fel", role: "alert" },
          `Följande konton saknas eller är inaktiva i kontoplanen: ${g.saknade_konton.join(", ")}. Aktivera eller lägg till dem före import.`),
        g.hinder && g.saknade_konton.length === 0 && el("p", { class: "fel", role: "alert" }, `Filen går inte att importera: ${g.hinder}`),
        ...g.varningar.map((v) => el("p", { class: "fel", role: "alert" }, v)),
        g.ingaende_balans.length > 0 && el("details", {},
          el("summary", {}, `Visa ingående balans ur filen (${g.ingaende_balans.length} konton)`),
          el("table", {},
            el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Konto"), el("th", { scope: "col", class: "tal" }, "Belopp"))),
            el("tbody", {}, g.ingaende_balans.map((r) => el("tr", {}, el("td", {}, r.konto), el("td", { class: "tal" }, `${kr(r.ore)} kr`)))))),
        el("p", { class: "fel" },
          "Importen går inte att ångra. De importerade verifikationerna bokförs direkt och kan därefter bara rättas en och en."),
        kanImportera && el("p", {}, el("button", {
          type: "button",
          onclick: async (e) => {
            e.target.disabled = true;
            fel.textContent = "";
            try {
              const res = await utfor(foretag.id, "importera_sie4", { innehall }, nyckel);
              status.textContent = `${res.importerade} verifikationer importerades.`;
              granskning.replaceChildren(
                el("p", { role: "status" }, `${res.importerade} verifikationer har bokförts.`),
                el("p", {}, el("a", { href: `#/${foretag.id}/verifikationer` }, "Visa verifikationerna")));
            } catch (err) {
              fel.textContent = err.message;
              e.target.disabled = false;
            }
          },
        }, `Importera ${g.antal_verifikationer} verifikationer`)),
      ));
    }),
    fel,
    status,
    granskning,
  );
  return ut;
}

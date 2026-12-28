import { hamta, utfor } from "./api.js";
import { el, falt, formular, handling } from "./dom.js";

/** Företagets bankkonton (1900–1999). Bara för administratörer. */
export async function bankkonton({ foretag, adress, farAdministrera, gaTill }) {
  if (!farAdministrera) throw new Error("Bara en administratör kan ändra bankkonton");
  const [alla, konton] = await Promise.all([
    hamta(`/companies/${foretag.id}/bank/accounts`),
    hamta(`/companies/${foretag.id}/accounts`),
  ]);
  const har = `${adress}/bankkonton`;
  const kontoMap = new Map(konton.map((k) => [k.nummer, k]));
  const bankforslag = konton.filter((k) => k.nummer >= 1900 && k.nummer <= 1999 && k.aktiv);

  const laggTill = el("section", {},
    el("h2", {}, "Lägg till eller ändra bankkonto"),
    el("datalist", { id: "bankkonto-lista" }, bankforslag.map((k) => el("option", { value: k.nummer }, `${k.nummer} ${k.namn}`))),
    formular("Spara bankkonto", [
      el("div", { class: "faltrad" },
        falt("Bokföringskonto (1900–1999)", "konto", { type: "number", min: 1900, max: 1999, required: true, list: "bankkonto-lista" },
          "Till exempel 1930, 1931 eller 1940."),
        falt("Namn på kontot (valfritt)", "namn", { autocomplete: "off" },
          "Fyll i om du vill namnge ett nytt konto, t.ex. Sparkonto.")),
      falt("Bankkontonummer (valfritt)", "kontonr", { autocomplete: "off" },
        "Clearing- och kontonummer, bara som hjälp för dig."),
    ], async (data) => {
      const konto = Number(data.get("konto"));
      const namn = data.get("namn").trim();
      const kontonr = data.get("kontonr").trim();
      if (namn || !kontoMap.has(konto)) {
        await utfor(foretag.id, "spara_kontoval", {
          konto,
          namn: namn || `Bankkonto ${konto}`,
          kategori: "T",
          aktiv: true,
        });
      }
      await utfor(foretag.id, "lagg_till_bankkonto", { konto, kontonr });
      gaTill(har);
    }));

  return [
    el("p", {}, el("a", { href: adress }, "Företaget")),
    el("h1", {}, "Bankkonton"),
    el("p", {}, "Bankkontona här syns när du importerar bankrader, stämmer av mot kontoutdraget eller registrerar betalningar."),
    alla.length === 0 ? el("p", {}, "Inga bankkonton än.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Konto", "Namn", "Kontonummer", ""].map((t) => el("th", { scope: "col" }, t)))),
      el("tbody", {}, alla.map((b) => el("tr", {},
        el("td", {}, String(b.konto_id)),
        el("td", {}, kontoMap.get(b.konto_id)?.namn ?? "Bankkonto"),
        el("td", {}, b.kontonr || "–"),
        el("td", {}, handling("Ta bort", async () => {
          await utfor(foretag.id, "ta_bort_bankkonto", { konto: b.konto_id });
          gaTill(har);
        }, { fraga: `Ta bort bankkonto ${b.konto_id} ur listan? Det som redan är bokfört ligger kvar.` }))))))),
    laggTill,
  ];
}

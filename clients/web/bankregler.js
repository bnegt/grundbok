import { hamta, utfor } from "./api.js";
import { beloppsfalt, el, falt, formular, handling, kr, lista, tillOre } from "./dom.js";

const RIKTNING = { ut: "Pengar ut", in: "Pengar in" };

export async function bankregler({ foretag, fraga, adress, farSkriva, gaTill }) {
  const har = `${adress}/regler`;
  const [regler, aterkommande, konton] = await Promise.all([
    hamta(`/companies/${foretag.id}/bank/rules`), hamta(`/companies/${foretag.id}/bank/recurring`),
    hamta(`/companies/${foretag.id}/accounts`)]);
  const andras = regler.find((r) => r.id === Number(fraga.get("regel")));
  const konto = (nummer) => `${nummer} ${konton.find((k) => k.nummer === nummer)?.namn ?? ""}`;
  const belopp = (ore) => (ore ? kr(ore) : "Alla");
  const tabell = (rubriker, rader) => el("div", { class: "rulla" }, el("table", {},
    el("thead", {}, el("tr", {}, rubriker.filter(Boolean).map((t) => el("th", { scope: "col", class: t === "Belopp" && "tal" }, t)))),
    el("tbody", {}, rader)));
  return [
    el("p", {}, el("a", { href: adress }, "Alla bankrader")),
    el("h1", {}, "Regler för bankrader"),
    el("p", {}, "En regel föreslår konto och motpart när texten på bankraden stämmer. Du godkänner fortfarande varje rad."),
    regler.length === 0 ? el("p", {}, "Inga regler än.")
      : tabell(["Texten innehåller", "Gäller", "Belopp", "Konto", "Motpart", farSkriva && "Ändra"], regler.map((r) => el("tr", {},
        el("td", { class: "bryt" }, r.innehaller), el("td", {}, RIKTNING[r.riktning]), el("td", { class: "tal" }, belopp(r.ore)),
        el("td", {}, konto(r.konto_id)), el("td", {}, r.motpart),
        farSkriva && el("td", {}, el("a", { href: `${har}?regel=${r.id}` }, "Ändra"),
          handling("Ta bort", async () => {
            await utfor(foretag.id, "ta_bort_bankregel", { regel_id: r.id });
            gaTill(har);
          }, { fraga: `Ta bort regeln för ”${r.innehaller}”?` }))))),
    farSkriva && regelformular({ foretag, fraga, har, konton, andras, gaTill }),
    farSkriva && !andras && aterkommande.length > 0 && [
      el("h2", {}, "Återkommande rader utan regel"),
      tabell(["Text", "Gäller", "Belopp", "Antal", "Regel"], aterkommande.map((a) => el("tr", {},
        el("td", { class: "bryt" }, a.text), el("td", {}, RIKTNING[a.riktning]),
        el("td", { class: "tal" }, a.ore === null ? "Olika" : kr(Math.abs(a.ore))), el("td", {}, a.antal),
        el("td", {}, el("a", { href: `${har}?${new URLSearchParams({ text: a.text, riktning: a.riktning })}` }, "Skapa regel"))))),
    ],
  ].flat();
}

function regelformular({ foretag, fraga, har, konton, andras, gaTill }) {
  const riktning = lista("Gäller", "riktning", Object.entries(RIKTNING));
  riktning.querySelector("select").value = andras?.riktning ?? (fraga.get("riktning") === "in" ? "in" : "ut");
  return el("section", {}, el("h2", {}, andras ? "Ändra regeln" : "Ny regel"),
    formular("Spara regeln", [
      el("div", { class: "faltrad" },
        falt("Texten innehåller", "innehaller", { required: true, value: andras?.innehaller ?? fraga.get("text") ?? "",
          autofocus: Boolean(andras || fraga.has("text")) }, "Stora och små bokstäver spelar ingen roll"),
        riktning,
        falt("Belopp", "ore", { inputmode: "decimal", value: andras?.ore ? beloppsfalt(andras.ore) : "" }, "Lämna tomt om regeln gäller alla belopp")),
      el("div", { class: "faltrad" },
        falt("Konto", "konto", { required: true, inputmode: "numeric", list: "regelkonton", autocomplete: "off", value: andras?.konto_id ?? "" },
          "Skriv numret eller sök på namnet"),
        falt("Motpart", "motpart", { value: andras?.motpart ?? "" }, "Vem du betalar till eller får pengar från")),
      el("datalist", { id: "regelkonton" }, konton.filter((k) => k.aktiv).map((k) =>
        el("option", { value: k.nummer }, `${k.nummer} ${k.namn}`))),
    ], async (data) => {
      if (!/^\d{4}$/.test(data.get("konto").trim())) throw new Error("Skriv ett konto med fyra siffror");
      await utfor(foretag.id, andras ? "andra_bankregel" : "skapa_bankregel", {
        ...(andras && { regel_id: andras.id, namn: andras.namn }),
        innehaller: data.get("innehaller"), riktning: data.get("riktning"), konto: Number(data.get("konto")),
        motpart: data.get("motpart"), ore: tillOre(data.get("ore")),
      });
      gaTill(har);
    }),
    andras && el("p", {}, el("a", { href: har }, "Avbryt")));
}

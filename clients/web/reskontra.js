import { hamta } from "./api.js";
import { el, idag, kr } from "./dom.js";

const HINKAR = ["Ej förfallet", "1–30 dagar", "31–60 dagar", "Över 60 dagar"];
const SLAG = {
  receivables: "Kunder (kundreskontra)",
  payables: "Leverantörer (leverantörsreskontra)",
};

const belopp = (ore) => el("td", { class: "tal" }, kr(ore));

/** Kund- och leverantörsreskontra med åldersfördelning och avstämning mot 1510 och 2440. */
export async function reskontra({ foretag, fraga, till, gaTill }) {
  const slag = Object.hasOwn(SLAG, fraga.get("slag") ?? "") ? fraga.get("slag") : "receivables";
  const dag = /^\d{4}-\d{2}-\d{2}$/.test(fraga.get("dag") ?? "") ? fraga.get("dag") : idag();
  const q = new URLSearchParams({ dag });

  const [rapport, avstamning] = await Promise.all([
    hamta(`/companies/${foretag.id}/ledger/${slag}?${q}`),
    hamta(`/companies/${foretag.id}/ledger/reconcile?${q}`),
  ]);

  const slagVal = el("select", { "aria-label": "Reskontra", onchange: () => gaTill(till("reskontra", { slag: slagVal.value, dag: dagFalt.value })) },
    Object.entries(SLAG).map(([k, text]) => el("option", { value: k, selected: k === slag }, text)));
  const dagFalt = el("input", { type: "date", value: dag, "aria-label": "Datum" });
  const filter = el("form", {
    class: "filter",
    onsubmit: (e) => {
      e.preventDefault();
      gaTill(till("reskontra", { slag: slagVal.value, dag: dagFalt.value || idag() }));
    },
  }, slagVal, dagFalt, el("button", { type: "submit" }, "Visa"));

  // Åldersfördelning direkt från motorn
  const alderskort = el("div", { class: "korten" },
    ...HINKAR.map((rubrik, idx) => el("div", { class: "kort" },
      el("span", {}, rubrik),
      el("strong", {}, `${kr(rapport.hinkar[idx] ?? 0)} kr`))),
    el("div", { class: "kort" },
      el("span", {}, "Totalt kvar"),
      el("strong", {}, `${kr(rapport.summa)} kr`)));

  const arKund = slag === "receivables";
  const postLank = (p) => el("a", {
    href: arKund ? `#/${foretag.id}/fakturor/${p.id}` : `#/${foretag.id}/underlag/${p.id}`,
  }, p.referens || `#${p.id}`);

  const posterSektion = rapport.grupper.length === 0
    ? el("p", {}, arKund
      ? `Inga obetalda kundfakturor per ${dag}.`
      : `Inga obetalda leverantörsfakturor per ${dag}.`)
    : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, [
        arKund ? "Faktura" : "Underlag",
        "Datum",
        "Förfallodag",
        "Ålder",
        "Kvar att betala",
      ].map((t) => el("th", { scope: "col", class: t === "Kvar att betala" && "tal" }, t)))),
      ...rapport.grupper.map((g) => el("tbody", {},
        el("tr", { class: "grupp" }, el("th", { scope: "colgroup", colspan: 5 }, g.namn)),
        ...g.poster.map((p) => el("tr", {},
          el("td", {}, postLank(p)),
          el("td", { class: "datum" }, p.datum),
          el("td", { class: "datum" }, p.forfallodatum ?? "–"),
          el("td", {}, p.dagar_forfallen > 0
            ? `${HINKAR[p.hink] ?? ""} (${p.dagar_forfallen} d)`
            : HINKAR[p.hink] ?? "Ej förfallet"),
          belopp(p.ore))),
        el("tr", { class: "summa" },
          el("th", { scope: "row", colspan: 4 }, `Summa ${g.namn}`),
          belopp(g.summa)))),
      el("tfoot", {}, el("tr", {},
        el("th", { scope: "row", colspan: 4 }, "Totalt"),
        belopp(rapport.summa)))));

  // Avstämning mot huvudboken (1510 och 2440)
  const harSkillnad = avstamning.some((a) => a.skillnad !== 0);
  const avstamningSektion = [
    el("h2", {}, `Avstämning mot huvudboken (${dag})`),
    harSkillnad && el("p", { class: "fel", role: "alert" },
      "Reskontran skiljer sig från huvudboken på minst ett konto. Kontrollera bokföringar direkt på 1510 eller 2440."),
    el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Konto", "Bokfört saldo", "Reskontra", "Skillnad"].map((t) =>
        el("th", { scope: "col", class: t !== "Konto" && "tal" }, t)))),
      el("tbody", {}, avstamning.map((a) => el("tr", {},
        el("th", { scope: "row" }, el("a", { href: till("huvudbok", { konto: a.konto }) }, `${a.konto} ${a.namn}`)),
        belopp(a.bokfort_saldo),
        belopp(a.reskontra_summa),
        el("td", { class: a.skillnad !== 0 ? "tal fel" : "tal" }, kr(a.skillnad))))))),
  ];

  return [filter, alderskort, posterSektion, ...avstamningSektion];
}

import { hamta, utfor } from "./api.js";
import { hamtaBankkonton } from "./bank.js";
import { el, falt, formular, idag, kr, lista, tillOre } from "./dom.js";
import { forhandsvisning, medGranskning } from "./granskning.js";

const MANADER = [
  [1, "Januari"], [2, "Februari"], [3, "Mars"], [4, "April"],
  [5, "Maj"], [6, "Juni"], [7, "Juli"], [8, "Augusti"],
  [9, "September"], [10, "Oktober"], [11, "November"], [12, "December"],
];

const belopp = (ore) => el("td", { class: "tal" }, kr(ore));

/** Egen lön i aktiebolag med en anställd: inställning, bokföring, lönebesked och AGI-siffror. */
export async function lon({ foretag, adress, farSkriva, gaTill }) {
  const [foretaget, data, bankkonton] = await Promise.all([
    hamta(`/companies/${foretag.id}`),
    hamta(`/companies/${foretag.id}/payroll`),
    hamtaBankkonton(foretag),
  ]);

  if (foretaget.form !== "ab") {
    return [
      el("h1", {}, "Lön"),
      el("p", {}, "Egen lön gäller bara aktiebolag. I enskild firma, handelsbolag och kommanditbolag gör du i stället ",
        el("a", { href: `#/${foretag.id}/verifikationer/uttag` }, "eget uttag"), "."),
    ];
  }

  const a = data.anstalld;
  const pluginAktivt = Boolean(data.loneplugin_aktivt);
  const innehall = [
    el("h1", {}, "Egen lön"),
    el("p", {},
      "För ett aktiebolag med en anställd. Personnummer sparas aldrig. ",
      "Lön och födelsedatum döljs i ändringsloggen, men den som har läsrätt ser ändå lönen i verifikationen. ",
      "Har företaget flera anställda används lönepluginet grundbok_lon."),
  ];

  if (pluginAktivt) {
    innehall.push(el("div", { class: "obs" },
      el("p", {}, "Lönepluginet grundbok_lon är aktivt för det här företaget. Nya löner bokförs i pluginet, medan historiken fortfarande syns nedan.")));
  }

  // 1. Uppgifter om den anställda
  if (farSkriva && !pluginAktivt) {
    innehall.push(
      el("h2", {}, "Anställd (1 person)"),
      formular("Spara uppgifter", [
        el("div", { class: "faltrad" },
          falt("Namn", "namn", { required: true, value: a?.namn ?? "" }),
          falt("Födelsedatum", "fodelsedatum", { type: "date", required: true, value: a?.fodelsedatum ?? "" },
            "Används för rätt arbetsgivaravgiftssats. Personnummer sparas inte.")),
        el("div", { class: "faltrad" },
          falt("Månadslön (brutto, kr)", "manadslon", { required: true, inputmode: "decimal", value: a ? kr(a.manadslon_ore) : "" }),
          falt("Skatteavdrag (kr)", "skatteavdrag", { required: true, inputmode: "decimal", value: a ? kr(a.skatteavdrag_ore) : "" },
            "Enligt din skattetabell hos Skatteverket.")),
      ], async (fd) => {
        await utfor(foretag.id, "spara_egen_anstalld", {
          namn: fd.get("namn"),
          fodelsedatum: fd.get("fodelsedatum"),
          manadslon_ore: tillOre(fd.get("manadslon")),
          skatteavdrag_ore: tillOre(fd.get("skatteavdrag")),
        });
        gaTill(adress);
      }),
    );
  } else if (a) {
    innehall.push(el("dl", {},
      el("dt", {}, "Anställd"), el("dd", {}, a.namn),
      el("dt", {}, "Månadslön"), el("dd", {}, `${kr(a.manadslon_ore)} kr`),
      el("dt", {}, "Skatteavdrag"), el("dd", {}, `${kr(a.skatteavdrag_ore)} kr`)));
  }

  // 2. Bokför månadens lön
  if (farSkriva && !pluginAktivt && a) {
    const nu = new Date();
    const arNu = nu.getFullYear();
    const manadNu = nu.getMonth() + 1;
    innehall.push(
      el("h2", {}, "Bokför månadens lön"),
      ...medGranskning({
        foretag,
        kommando: "bokfor_egen_lon",
        faltlista: [
          el("div", { class: "faltrad" },
            falt("År", "ar", { type: "number", required: true, min: 2026, max: 2030, value: String(arNu) }),
            lista("Månad", "manad", MANADER.map(([m, namn]) => [String(m), namn]))),
          el("div", { class: "faltrad" },
            falt("Utbetalningsdag", "utbetalningsdag", { type: "date", required: true, value: idag() }),
            lista("Bankkonto", "bankkonto", bankkonton)),
          el("div", { class: "faltrad" },
            falt("Bruttolön denna månad (kr)", "brutto", { required: true, inputmode: "decimal", value: kr(a.manadslon_ore) }),
            falt("Skatteavdrag denna månad (kr)", "skatt", { required: true, inputmode: "decimal", value: kr(a.skatteavdrag_ore) })),
        ],
        uppgifter: (fd) => ({
          ar: Number(fd.get("ar")),
          manad: Number(fd.get("manad")),
          utbetalningsdag: fd.get("utbetalningsdag"),
          bankkonto: Number(fd.get("bankkonto")),
          brutto_ore: tillOre(fd.get("brutto")),
          skatt_ore: tillOre(fd.get("skatt")),
        }),
        visa: (p) => forhandsvisning(null, p),
        klar: () => gaTill(adress),
      }),
    );
    // Sätt nuvarande månad som förvald i formuläret
    const manadSelect = innehall.at(-2)?.querySelector?.('select[name="manad"]');
    if (manadSelect) manadSelect.value = String(manadNu);
  }

  // 3. AGI-underlag (Arbetsgivardeklaration) per månad
  if (data.agi.length > 0) {
    innehall.push(
      el("h2", {}, "Arbetsgivardeklaration (AGI)"),
      el("p", {}, "Siffror i hela kronor att fylla i hos Skatteverket (Grundbok lämnar inte in deklarationen)."),
      el("div", { class: "rulla" }, el("table", {},
        el("thead", {}, el("tr", {}, [
          "Månad", "Sista dag", "011 Bruttolön", "001 / 497 Skatt", "487 Arbetsgivaravg.", "Att betala", "Skattekonto (1630)",
        ].map((t, i) => el("th", { scope: "col", class: i >= 2 && i <= 5 && "tal" }, t)))),
        el("tbody", {}, data.agi.map((m) => {
          const skattCell = m.skatt_verifikation_id
            ? el("a", { href: `#/${foretag.id}/verifikationer/${m.skatt_verifikation_id}` }, "Bokförd")
            : (farSkriva && !pluginAktivt
              ? el("details", {},
                el("summary", {}, "För över till 1630"),
                ...medGranskning({
                  foretag,
                  kommando: "bokfor_loneskatt",
                  knapp: "Granska",
                  faltlista: [falt("Datum", "datum", { type: "date", required: true, value: m.sista_dag })],
                  uppgifter: (fd) => ({ loneutbetalning_id: m.utbetalning_id, datum: fd.get("datum") }),
                  visa: (p) => forhandsvisning(null, p),
                  klar: () => gaTill(adress),
                }))
              : "Inte bokförd");
          return el("tr", {},
            el("td", { class: "datum" }, `${m.ar}-${String(m.manad).padStart(2, "0")}`),
            el("td", { class: "datum" }, m.sista_dag),
            el("td", { class: "tal" }, m.ruta_011_kr.toLocaleString("sv-SE")),
            el("td", { class: "tal" }, m.ruta_001_kr.toLocaleString("sv-SE")),
            el("td", { class: "tal" }, m.ruta_487_kr.toLocaleString("sv-SE")),
            el("td", { class: "tal" }, m.summa_att_betala_kr.toLocaleString("sv-SE")),
            el("td", {}, skattCell));
        })))),
    );
  }

  // 4. Lönehistorik & lönebesked (PDF)
  innehall.push(el("h2", {}, "Lönehistorik"));
  if (data.utbetalningar.length === 0) {
    innehall.push(el("p", {}, "Inga löneutbetalningar bokförda än."));
  } else {
    innehall.push(el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, [
        "Månad", "Utbetald", "Brutto", "Skatt", "Netto", "Arbetsgivaravg.", "Lönebesked", "Verifikation",
      ].map((t, i) => el("th", { scope: "col", class: i >= 2 && i <= 5 && "tal" }, t)))),
      el("tbody", {}, data.utbetalningar.map((p) => {
        const manadStr = `${p.ar}-${String(p.manad).padStart(2, "0")}${p.rattad ? " (rättad)" : ""}`;
        return el("tr", {},
          el("td", { class: "datum" }, manadStr),
          el("td", { class: "datum" }, p.utbetalningsdag),
          belopp(p.brutto_ore),
          belopp(p.skatt_ore),
          belopp(p.netto_ore),
          belopp(p.arbetsgivaravgift_ore),
          el("td", {}, el("a", {
            href: `/api/v1/companies/${foretag.id}/payroll/${p.id}/pdf`,
            target: "_blank",
            rel: "noopener",
          }, "PDF")),
          el("td", {}, el("a", { href: `#/${foretag.id}/verifikationer/${p.verifikation_id}` }, "Visa")));
      })))));
  }

  return innehall;
}

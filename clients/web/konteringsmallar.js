import { hamta, utfor } from "./api.js";
import { el, falt, formular, kr, lista, tillOre } from "./dom.js";

const SLAG = [
  ["andel", "Andel av totalen (%)"],
  ["moms_netto", "Netto ur totalbelopp (moms)"],
  ["moms", "Momsdel ur totalbelopp"],
  ["fast", "Fast belopp (kr)"],
];

function radTillForm(r) {
  if (r.slag === "fast") {
    return {
      konto: r.konto,
      slag: "fast",
      varde: kr(Math.abs(r.ore)),
      kredit: r.ore < 0,
      avrundningsrad: !!r.avrundningsrad,
    };
  }
  if (r.slag === "moms") {
    return {
      konto: r.konto,
      slag: r.netto ? "moms_netto" : "moms",
      varde: String(r.sats),
      kredit: !!r.kredit,
      avrundningsrad: !!r.avrundningsrad,
    };
  }
  return {
    konto: r.konto,
    slag: "andel",
    varde: String(r.procent),
    kredit: !!r.kredit,
    avrundningsrad: !!r.avrundningsrad,
  };
}

function mallradEditor(konton, initiala) {
  const listId = "mall-kontolista";
  const kropp = el("tbody");

  const lagg = (r = {}) => {
    const konto = el("input", { value: r.konto ?? "", list: listId, class: "konto", "aria-label": "Konto" });
    const slag = el("select", { "aria-label": "Typ" },
      SLAG.map(([v, t]) => el("option", { value: v, selected: (r.slag || "andel") === v }, t)));
    const varde = el("input", { value: r.varde ?? "100", class: "tal", "aria-label": "Värde (%, sats eller kr)" });
    const sida = el("select", { "aria-label": "Sida" },
      el("option", { value: "debet", selected: !r.kredit }, "Debet"),
      el("option", { value: "kredit", selected: !!r.kredit }, "Kredit"));
    const avrund = el("input", { type: "radio", name: "avrundning", checked: !!r.avrundningsrad, "aria-label": "Avrundningsrad" });
    const tr = el("tr", {},
      el("td", {}, konto),
      el("td", {}, slag),
      el("td", {}, varde),
      el("td", {}, sida),
      el("td", {}, avrund),
      el("td", {}, el("button", { type: "button", class: "lank", onclick: () => tr.remove() }, "Ta bort")));
    kropp.append(tr);
  };
  (initiala?.length ? initiala : [{ slag: "andel", varde: "100", avrundningsrad: true }, { slag: "andel", varde: "100", kredit: true }]).forEach(lagg);

  const las = () => [...kropp.rows].map((tr) => {
    const [kontoInp, vardeInp, avrundInp] = tr.querySelectorAll("input");
    const [slagSel, sidaSel] = tr.querySelectorAll("select");
    const nr = /^\d{4}/.exec(kontoInp.value.trim())?.[0];
    if (!nr) throw new Error("Ange ett fyrsiffrigt kontonummer på varje rad");
    const konto = Number(nr);
    const kredit = sidaSel.value === "kredit";
    const avrundningsrad = avrundInp.checked;
    const raw = vardeInp.value.trim().replace(",", ".");
    if (slagSel.value === "fast") {
      const ore = tillOre(vardeInp.value.trim());
      if (!ore) throw new Error(`Ange ett belopp för konto ${konto}`);
      return { slag: "fast", konto, ore: kredit ? -Math.abs(ore) : Math.abs(ore), avrundningsrad };
    }
    if (slagSel.value === "moms" || slagSel.value === "moms_netto") {
      const sats = Number(raw);
      if (![25, 12, 6].includes(sats)) throw new Error("Momssats måste vara 25, 12 eller 6");
      return { slag: "moms", konto, sats, kredit, netto: slagSel.value === "moms_netto", avrundningsrad };
    }
    const procent = Number(raw);
    if (!Number.isFinite(procent) || procent <= 0) throw new Error(`Ange procent > 0 för konto ${konto}`);
    return { slag: "andel", konto, procent, kredit, avrundningsrad };
  });

  const ruta = el("fieldset", {},
    el("legend", {}, "Mallrader"),
    el("datalist", { id: listId }, konton.filter((k) => k.aktiv).map((k) => el("option", { value: k.nummer }, `${k.nummer} ${k.namn}`))),
    el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Konto", "Beräkning", "Värde", "Sida", "Avrundning", ""].map((t) => el("th", { scope: "col" }, t)))),
      kropp)),
    el("p", {}, el("button", { type: "button", class: "lank", onclick: () => lagg() }, "Lägg till rad")));
  return { ruta, las };
}

/** Sida för att lista, skapa, ändra och ta bort företagets konteringsmallar. */
export async function konteringsmallar({ foretag, adress, farSkriva, gaTill }) {
  const [{ egna, fardiga }, konton] = await Promise.all([
    hamta(`/companies/${foretag.id}/voucher-templates`),
    hamta(`/companies/${foretag.id}/accounts`),
  ]);
  const laddaOm = () => gaTill(`${adress}/mallar`);
  const fel = el("p", { class: "fel", role: "alert" });

  const ut = [
    el("p", {}, el("a", { href: adress }, "← Alla verifikationer")),
    el("h1", {}, "Konteringsmallar"),
    el("p", {}, "Mallar förifyller rader på en ny verifikation. De bokför aldrig själva och ändringar påverkar inte redan bokförda verifikationer."),
    fel,
  ];

  if (egna.length === 0) {
    ut.push(el("p", {}, "Företaget har inga egna sparade mallar ännu."));
  } else {
    for (const m of egna) {
      const ed = mallradEditor(konton, m.rader.map(radTillForm));
      ut.push(el("details", { class: "plugin-kort" },
        el("summary", {}, el("strong", {}, m.namn), m.text ? ` — ${m.text}` : ""),
        farSkriva ? [
          formular("Spara ändringar", [
            falt("Namn", "namn", { required: true, value: m.namn }),
            falt("Text", "text", { value: m.text }),
            falt("Motpart", "motpart", { value: m.motpart }),
            ed.ruta,
          ], async (data) => {
            await utfor(foretag.id, "uppdatera_konteringsmall", {
              mall_id: m.id,
              namn: data.get("namn"),
              text: data.get("text"),
              motpart: data.get("motpart"),
              rader: ed.las(),
            });
            laddaOm();
          }),
          el("p", {}, el("button", {
            type: "button",
            class: "lank",
            onclick: async () => {
              if (!confirm(`Ta bort mallen "${m.namn}"?`)) return;
              try {
                await utfor(foretag.id, "ta_bort_konteringsmall", { mall_id: m.id });
                laddaOm();
              } catch (e) {
                fel.textContent = e.message;
              }
            },
          }, "Ta bort mall")),
        ] : el("p", {}, "Bara den som får bokföra kan ändra mallar."),
      ));
    }
  }

  if (farSkriva) {
    const nyEd = mallradEditor(konton);
    ut.push(el("section", {},
      el("h2", {}, "Ny konteringsmall"),
      formular("Skapa mall", [
        falt("Namn", "namn", { required: true, placeholder: "T.ex. Kontorshyra" }),
        falt("Förifylld text", "text", { placeholder: "Lokalhyra" }),
        falt("Förifylld motpart", "motpart", { placeholder: "Hyresvärden AB" }),
        nyEd.ruta,
      ], async (data) => {
        await utfor(foretag.id, "skapa_konteringsmall", {
          namn: data.get("namn"),
          text: data.get("text"),
          motpart: data.get("motpart"),
          rader: nyEd.las(),
        });
        laddaOm();
      })));
  }

  if (fardiga.length > 0) {
    ut.push(el("section", {},
      el("h2", {}, "Färdiga mallar"),
      el("p", {}, "Dessa finns alltid tillgängliga under ", el("a", { href: `${adress}/ny` }, "Ny verifikation → Använd mall"), ":"),
      el("ul", {}, fardiga.map((f) => el("li", {}, el("strong", {}, f.namn), ` (${f.rader.map((r) => r.konto).join(", ")})`)))));
  }

  return ut;
}

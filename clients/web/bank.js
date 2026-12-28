import { hamta, skicka, utfor } from "./api.js";
import { el, falt, formular, kr, lista } from "./dom.js";
import { forhandsvisning, medGranskning } from "./granskning.js";

const URVAL = { ny: "Att göra", bokford: "Bokförda", ignorerad: "Överhoppade" };

export function bank(sida) {
  if (sida.del === "importera") return importera(sida);
  return sida.del ? visaRad(sida) : listan(sida);
}

const hamtaForslag = async (foretag) => new Map(
  (await hamta(`/companies/${foretag.id}/bank/suggestions`)).map((f) => [f.bankrad.id, f.forslag]));

async function listan({ foretag, fraga, adress, farSkriva }) {
  const [alla, forslag] = await Promise.all([hamta(`/companies/${foretag.id}/bank/transactions`), hamtaForslag(foretag)]);
  const urval = Object.hasOwn(URVAL, fraga.get("visa") ?? "") ? fraga.get("visa") : "ny";
  const valda = alla.filter((r) => r.status === urval);
  return [
    el("div", { class: "rubrikrad" }, el("h1", {}, "Bank"),
      farSkriva && el("a", { class: "knapp", href: `${adress}/importera` }, "Lägg in bankrader")),
    el("nav", { class: "flikar", "aria-label": "Urval" }, Object.entries(URVAL).map(([nyckel, namn]) =>
      el("a", { href: `${adress}?visa=${nyckel}`, "aria-current": nyckel === urval && "page" },
        `${namn} (${alla.filter((r) => r.status === nyckel).length})`))),
    valda.length === 0 ? el("p", {}, alla.length === 0 ? "Inga bankrader än." : "Här finns inget just nu.")
      : el("div", { class: "rulla" }, el("table", {},
        el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Datum"), el("th", { scope: "col" }, "Text"),
          el("th", { scope: "col", class: "tal" }, "Belopp"), urval === "ny" && el("th", { scope: "col" }, "Förslag"))),
        el("tbody", {}, valda.map((r) => el("tr", {}, el("td", { class: "datum" }, r.datum),
          el("td", {}, el("a", { href: `${adress}/${r.id}` }, r.text || "(ingen text)")), el("td", { class: "tal" }, kr(r.ore)),
          urval === "ny" && el("td", {}, forslag.get(r.id)?.[0].text ?? "")))))),
  ];
}

async function hamtaBankkonton(foretag) {
  const [bankkonton, konton] = await Promise.all([
    hamta(`/companies/${foretag.id}/bank/accounts`), hamta(`/companies/${foretag.id}/accounts`)]);
  return bankkonton.map((b) => [b.konto_id, `${b.konto_id} ${konton.find((k) => k.nummer === b.konto_id)?.namn ?? "Bankkonto"}`]);
}

async function importera({ foretag, adress, farSkriva, gaTill }) {
  if (!farSkriva) throw new Error("Du får läsa men inte ändra i det här företaget");
  const bankkonton = await hamtaBankkonton(foretag);
  const granskning = el("section", { hidden: true, "aria-label": "Granska" });
  const text = el("textarea", { id: "bankrader", name: "innehall", rows: 10, required: true, "aria-describedby": "bankrader-hjalp" });
  const form = formular("Granska", [
    lista("Konto", "konto", bankkonton),
    el("div", { class: "falt" }, el("label", { for: "bankrader" }, "Rader från banken"), text,
      el("small", { id: "bankrader-hjalp" },
        "Markera raderna i internetbanken, kopiera och klistra in dem här. Varje rad ska ha datum (ÅÅÅÅ-MM-DD), text, belopp och gärna saldo, i den ordningen.")),
  ], async (data) => {
    const uppgifter = { format: "klistrad", innehall: data.get("innehall"), konto: Number(data.get("konto")) };
    const { rader } = await skicka(`/companies/${foretag.id}/bank/import?dry_run=true`, uppgifter);
    const olasta = uppgifter.innehall.split("\n").filter((r) => r.trim()).length - rader.length;
    const spara = formular("Lägg in", [], async () => {
      const { nya, dubbletter } = await skicka(`/companies/${foretag.id}/bank/import`, uppgifter);
      granskning.replaceChildren(el("p", { role: "status" },
        `${nya === 1 ? "1 ny rad" : `${nya} nya rader`} lades in.${dubbletter ? ` ${dubbletter} fanns redan och hoppades över.` : ""}`),
      el("a", { class: "knapp", href: adress }, "Visa bankraderna"));
    });
    granskning.replaceChildren(
      el("h2", {}, `${antalRader(rader.length)} hittades`),
      olasta > 0 && el("p", { class: "obs" },
        `${antalRader(olasta)} kunde inte läsas och kommer inte med. Det är som det ska för rubriker. Annars behöver du rätta texten.`) || "",
      el("div", { class: "rulla" }, el("table", {},
        el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Datum"), el("th", { scope: "col" }, "Text"),
          el("th", { scope: "col", class: "tal" }, "Belopp"))),
        el("tbody", {}, rader.map((r) => el("tr", {}, el("td", { class: "datum" }, r.datum), el("td", {}, r.text),
          el("td", { class: "tal" }, kr(r.ore))))))),
      spara, el("button", { type: "button", class: "lank", onclick: () => {
        granskning.hidden = true;
        form.hidden = false;
      } }, "Ändra"));
    form.hidden = true;
    granskning.hidden = false;
    spara.querySelector("button").focus();
  });
  return [el("p", {}, el("a", { href: adress }, "Alla bankrader")), el("h1", {}, "Lägg in bankrader"), form, granskning];
}

const antalRader = (n) => (n === 1 ? "1 rad" : `${n} rader`);

/** Kommandot som bokför raden mot en faktura eller ett kvitto. */
async function kommandot(foretag, rad, f) {
  const betalning = { datum: rad.datum, belopp: Math.abs(rad.ore), bankrad_id: rad.id };
  if (f.slag === "kundfaktura") return ["betala_kundfaktura", { faktura_id: f.id, ...betalning }];
  if (f.slag === "leverantorsfaktura") return ["betala_leverantorsfaktura", { underlag_id: f.id, ...betalning }];
  const u = (await hamta(`/companies/${foretag.id}/receipts`)).find((k) => k.id === f.id);
  if (!u) throw new Error("Kvittot finns inte längre");
  const leverantor = u.leverantor || rad.text;
  return ["bokfor_underlag", {
    underlag_id: u.id, bankrad_id: rad.id, datum: rad.datum, leverantor, text: u.beskrivning || leverantor,
    total_ore: u.total_ore, moms_ore: u.moms_ore ?? 0,
  }];
}

async function visaRad({ foretag, del, adress, farSkriva, gaTill }) {
  const [alla, forslagen, konton, regler] = await Promise.all([
    hamta(`/companies/${foretag.id}/bank/transactions`), hamtaForslag(foretag), hamta(`/companies/${foretag.id}/accounts`),
    hamta(`/companies/${foretag.id}/bank/rules`)]);
  const rad = alla.find((r) => r.id === Number(del));
  if (!rad) throw new Error("Bankraden finns inte");
  const klar = () => gaTill(adress);
  const fel = el("p", { class: "fel", role: "alert" });
  const direkt = (namn, kommando, payload, klass) => el("button", { type: "button", class: klass, onclick: async (e) => {
    e.target.disabled = true;
    try {
      await utfor(foretag.id, kommando, payload);
      klar();
    } catch (orsak) {
      fel.textContent = orsak.message;
      e.target.disabled = false;
    }
  } }, namn);
  const huvud = [el("p", {}, el("a", { href: adress }, "Alla bankrader")), el("h1", {}, rad.text || "Bankrad"),
    el("dl", {}, el("dt", {}, "Datum"), el("dd", {}, rad.datum), el("dt", {}, "Belopp"), el("dd", {}, `${kr(rad.ore)} kr`),
      el("dt", {}, "Status"), el("dd", {}, URVAL[rad.status] ?? rad.status),
      rad.verifikation_id && [el("dt", {}, "Bokföring"), el("dd", {},
        el("a", { href: `#/${foretag.id}/verifikationer/${rad.verifikation_id}` }, "Visa verifikationen"))])];
  if (rad.status === "ignorerad" && farSkriva) {
    return [...huvud, direkt("Ta tillbaka raden", "aterstall_bankrad", { bankrad_id: rad.id }), fel];
  }
  if (rad.status !== "ny" || !farSkriva) return huvud;

  const forslag = forslagen.get(rad.id) ?? [];
  const bokforda = forslag.filter((f) => f.slag === "verifikation");
  const val = forslag.filter((f) => f.slag !== "verifikation");
  // En regel eller en överföring fyller i fälten, så att uppgifterna går att ändra
  const ifyllt = (f) => ({
    konto: f?.konto ?? "",
    motpart: (f?.slag === "flytt" ? foretag.namn : regler.find((r) => f?.slag === "regel" && r.id === f.id)?.motpart) ?? "",
  });
  const egnaFalt = (f) => !f || f.slag === "flytt" || f.slag === "regel";
  const eget = el("fieldset", { hidden: !egnaFalt(val[0]) },
    el("div", { class: "faltrad" },
      falt("Konto", "konto", { inputmode: "numeric", list: "bankmotkonton", autocomplete: "off", value: ifyllt(val[0]).konto }, "Skriv numret eller sök på namnet"),
      falt("Text", "text", { value: rad.text }), falt("Motpart", "motpart", { value: ifyllt(val[0]).motpart }, "Vem du betalade till eller fick pengar från")),
    el("datalist", { id: "bankmotkonton" }, konton.filter((k) => k.aktiv).map((k) =>
      el("option", { value: k.nummer }, `${k.nummer} ${k.namn}`))));
  const alternativ = [...val.map((f, i) => [String(i), f.text]), ["eget", "Välj konto själv"]].map(([varde, text], i) =>
    el("label", {}, el("input", { type: "radio", name: "val", value: varde, checked: i === 0,
      onchange: () => {
        const f = val[varde];
        eget.hidden = !egnaFalt(f);
        for (const [namn, v] of Object.entries(ifyllt(f))) eget.querySelector(`[name=${namn}]`).value = v;
      } }), text));
  let valt;
  return [...huvud,
    bokforda.length > 0 && [el("h2", {}, "Är den redan bokförd?"), ...bokforda.map((f) => el("p", {}, `${f.text} `,
      direkt("Koppla ihop", "koppla_bankrad", { bankrad_id: rad.id, verifikation_id: f.id }, "lank")))],
    el("h2", {}, "Bokför raden"),
    medGranskning({
      foretag,
      faltlista: [el("fieldset", { class: "val", hidden: val.length === 0 }, alternativ), eget],
      uppgifter: (data) => {
        valt = val[data.get("val")];
        if (!egnaFalt(valt)) return kommandot(foretag, rad, valt);
        if (!/^\d{4}$/.test(data.get("konto").trim())) throw new Error("Skriv ett konto med fyra siffror");
        if (!data.get("motpart").trim()) throw new Error("Fyll i motpart");
        return ["bokfor_bankrad", { bankrad_id: rad.id, motkonto: Number(data.get("konto")),
          text: data.get("text").trim() || rad.text, motpart: data.get("motpart") }];
      },
      visa: (r) => forhandsvisning("", r),
      klar: async (ver) => {
        // En överföring syns på båda kontona men bokförs en gång
        if (valt?.slag === "flytt" && ver.rader.some((r) => r.konto_id === valt.konto)) {
          await utfor(foretag.id, "koppla_bankrad", { bankrad_id: valt.id, verifikation_id: ver.verifikation.id });
        }
        klar();
      },
    }),
    el("p", {}, direkt("Hoppa över raden", "ignorera_bankrad", { bankrad_id: rad.id }, "lank")), fel,
  ].flat(2);
}

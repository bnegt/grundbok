import { hamta, skicka, taBort } from "./api.js";
import { el, falt, formular, kr, lista } from "./dom.js";

const app = document.getElementById("app");
let session;
let visning = 0;

const MANADER = ["Januari", "Februari", "Mars", "April", "Maj", "Juni", "Juli", "Augusti", "September", "Oktober",
  "November", "December"];

function visa(...innehall) {
  app.replaceChildren(...innehall);
  app.querySelector("[autofocus]")?.focus();
}

function ruta(rubrik, ...innehall) {
  document.title = `${rubrik} – Grundbok`;
  visa(el("main", { class: "smal" }, el("p", { class: "marke" }, "Grundbok"), el("h1", {}, rubrik), innehall));
}

function visaInloggning() {
  ruta("Logga in", formular("Logga in", [
    falt("Användarnamn", "anvandarnamn", { required: true, autofocus: true, autocomplete: "username" }),
    falt("Lösenord", "losenord", { required: true, type: "password", autocomplete: "current-password" }),
  ], async (data) => {
    session = await skicka("/auth/session", Object.fromEntries(data));
    await visaSida();
  }));
}

function visaForstaStart() {
  ruta("Välkommen", el("p", {}, "Börja med att skapa en användare. Den loggar du in med nästa gång."),
    formular("Skapa användare", [
      falt("Användarnamn", "anvandarnamn", { required: true, autofocus: true, autocomplete: "username" }),
      falt("Ditt namn", "namn", { autocomplete: "name" }),
      falt("Lösenord", "losenord", { required: true, type: "password", minlength: 8, autocomplete: "new-password" },
        "Minst 8 tecken. Skriv upp det, för det går inte att återställa här."),
      falt("Lösenordet igen", "igen", { required: true, type: "password", autocomplete: "new-password" }),
    ], async (data) => {
      const { igen, ...uppgifter } = Object.fromEntries(data);
      if (igen !== uppgifter.losenord) throw new Error("Lösenorden är inte lika");
      session = await skicka("/auth/setup", uppgifter);
      await visaSida();
    }));
}

function visaNyttForetag() {
  const forsta = session.foretag.length === 0;
  if (!session.far_skapa_foretag) {
    ruta("Inget företag", el("p", {}, "Du har inte tillgång till något företag. Be en administratör om hjälp."), loggaUtKnapp());
    return;
  }
  ruta(forsta ? "Ditt företag" : "Nytt företag", formular("Skapa företag", [
    falt("Företagets namn", "namn", { required: true, autofocus: true, autocomplete: "organization" }),
    falt("Organisationsnummer", "orgnr", {}, "För enskild firma är det ditt personnummer."),
    lista("Företagsform", "form", [["enskild", "Enskild firma"], ["ab", "Aktiebolag"], ["hb", "Handelsbolag"],
      ["kb", "Kommanditbolag"]]),
    lista("Bokföringsmetod", "metod", [["kontant", "Kontantmetoden"], ["faktura", "Faktureringsmetoden"]], {},
      "Kontantmetoden bokför en faktura när den betalas. Faktureringsmetoden bokför den redan när den skickas eller tas emot."),
    lista("Moms", "momsperiod", [["ar", "Redovisas varje år"], ["kvartal", "Redovisas varje kvartal"],
      ["manad", "Redovisas varje månad"], ["", "Inte momsregistrerat"]]),
  ], async (data) => {
    const { momsperiod, ...uppgifter } = Object.fromEntries(data);
    const nytt = await skicka("/companies", {
      ...uppgifter,
      user_id: session.anvandare.id,
      momsregistrerad: momsperiod !== "",
      momsperiod: momsperiod || null,
    });
    session = await hamta("/auth/session");
    gaTill(`#/${nytt.id}`);
  }), forsta ? loggaUtKnapp() : el("p", {}, el("a", { href: "#/" }, "Avbryt")));
}

function loggaUtKnapp() {
  return el("button", {
    class: "lank", type: "button", onclick: async () => {
      try {
        await taBort("/auth/session");
      } finally {
        await starta();
      }
    },
  }, "Logga ut");
}

function sidhuvud(foretag) {
  const val = session.foretag.map((f) => el("option", { value: f.id, selected: f.id === foretag.id }, f.namn));
  if (session.far_skapa_foretag) val.push(el("option", { value: "nytt" }, "Nytt företag …"));
  return el("header", {},
    el("a", { class: "marke", href: `#/${foretag.id}` }, "Grundbok"),
    el("select", { "aria-label": "Företag", onchange: (e) => gaTill(`#/${e.target.value}`) }, val),
    el("span", { class: "vem" }, session.anvandare.namn || session.anvandare.anvandarnamn),
    loggaUtKnapp());
}

function kort(etikett, varde) {
  return el("div", { class: "kort" }, el("span", {}, etikett), el("strong", {}, varde));
}

async function oversikt(foretag, arId) {
  const ar = await hamta(`/companies/${foretag.id}/fiscal-years`);
  if (ar.length === 0) {
    return [el("h1", {}, "Översikt"), el("p", {}, "Inget är bokfört än. Räkenskapsåret skapas med den första verifikationen.")];
  }
  const valt = ar.find((a) => a.id === arId) ?? ar[0];
  const { kort: k, manader: { manader } } = await hamta(`/companies/${foretag.id}/overview?ar_id=${valt.id}`);
  const summa = (falt) => manader.reduce((s, m) => s + m[falt], 0);
  return [
    el("div", { class: "rubrikrad" },
      el("h1", {}, "Översikt"),
      el("select", { "aria-label": "Räkenskapsår", onchange: (e) => gaTill(`#/${foretag.id}/${e.target.value}`) },
        ar.map((a) => el("option", { value: a.id, selected: a.id === valt.id },
          `${a.start} – ${a.slut}${a.stangt ? " (avslutat)" : ""}`)))),
    el("div", { class: "korten" },
      kort("Resultat", `${kr(k.resultat)} kr`),
      k.moms_att_betala_ore !== null && (k.moms_att_betala_ore < 0
        ? kort("Årets moms att få tillbaka", `${kr(-k.moms_att_betala_ore)} kr`)
        : kort("Årets moms att betala", `${kr(k.moms_att_betala_ore)} kr`)),
      kort("Bankrader att bokföra", k.obokforda_bankrader),
      kort("Kvitton att godkänna", k.kvitton_att_godkanna),
      kort("Förslag att ta ställning till", k.vantande_forslag)),
    el("table", {},
      el("caption", {}, "Bokförda inkomster och utgifter, inklusive moms (kr)"),
      el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Månad"), el("th", { scope: "col", class: "tal" }, "In"),
        el("th", { scope: "col", class: "tal" }, "Ut"))),
      el("tbody", {}, manader.map((m) => el("tr", {}, el("th", { scope: "row" }, MANADER[m.manad - 1]),
        el("td", { class: "tal" }, kr(m.in_ore)), el("td", { class: "tal" }, kr(m.ut_ore))))),
      el("tfoot", {}, el("tr", {}, el("th", { scope: "row" }, "Summa"), el("td", { class: "tal" }, kr(summa("in_ore"))),
        el("td", { class: "tal" }, kr(summa("ut_ore")))))),
  ];
}

function gaTill(adress) {
  if (location.hash === adress) visaSida();
  else location.hash = adress;
}

// Adressen är #/<företag>/<räkenskapsår>, så att bakåtknappen och bokmärken fungerar.
async function visaSida() {
  if (!session.inloggad) return session.forsta_start ? visaForstaStart() : visaInloggning();
  const [, foretagId, arId] = location.hash.split("/");
  if (foretagId === "nytt" || session.foretag.length === 0) return visaNyttForetag();
  const foretag = session.foretag.find((f) => f.id === Number(foretagId)) ?? session.foretag[0];

  const denna = ++visning;
  let innehall;
  try {
    innehall = await oversikt(foretag, Number(arId));
  } catch (e) {
    // Sessionen kan ha upphört. Fråga servern, så att den som saknar en rättighet inte loggas ut.
    if (e.status === 401) {
      session = await hamta("/auth/session");
      if (!session.inloggad) return visaSida();
    }
    innehall = [el("p", { class: "fel", role: "alert" }, e.message)];
  }
  // Har användaren hunnit byta sida gäller det nyare valet
  if (denna !== visning || !session.inloggad) return;
  document.title = `${foretag.namn} – Grundbok`;
  visa(sidhuvud(foretag), el("main", {}, innehall));
}

async function starta() {
  try {
    session = await hamta("/auth/session");
    await visaSida();
  } catch (e) {
    ruta("Grundbok kan inte visas", el("p", { class: "fel", role: "alert" }, e.message),
      el("button", { type: "button", onclick: starta }, "Försök igen"));
  }
}

window.addEventListener("hashchange", visaSida);
starta();

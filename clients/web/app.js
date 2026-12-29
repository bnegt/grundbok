import { hamta, skicka, taBort } from "./api.js";
import { bank } from "./bank.js";
import { bokslut } from "./bokslut.js";
import { el, falt, formular, lista } from "./dom.js";
import { fakturor } from "./fakturor.js";
import { foretaget } from "./foretag.js";
import { forslag } from "./forslag.js";
import { inventarier } from "./inventarier.js";
import { kunder } from "./kunder.js";
import { lon } from "./lon.js";
import { offerter } from "./offerter.js";
import { oversikt } from "./oversikt.js";
import { visaPluginSida } from "./plugin.js";
import { rapporter } from "./rapporter.js";
import { underlag } from "./underlag.js";
import { verifikationer } from "./verifikationer.js";

const app = document.getElementById("app");
let session;
let visning = 0;

const SIDOR = {
  oversikt: ["Översikt", oversikt],
  forslag: ["Förslag", forslag],
  verifikationer: ["Verifikationer", verifikationer],
  underlag: ["Kvitton", underlag],
  bank: ["Bank", bank],
  fakturor: ["Fakturor", fakturor],
  offerter: ["Offerter", offerter],
  kunder: ["Kunder", kunder],
  inventarier: ["Inventarier", inventarier],
  lon: ["Lön", lon],
  rapporter: ["Rapporter", rapporter],
  bokslut: ["Bokslut", bokslut],
  foretag: ["Företaget", foretaget],
};

function visa(...innehall) {
  app.replaceChildren(...innehall);
  app.querySelector("[autofocus]")?.focus();
}

function ruta(rubrik, ...innehall) {
  document.title = `${rubrik} – Grundbok`;
  visa(el("main", { class: "smal" },
    el("p", { class: "marke marke-stor" }, el("img", { src: "/webb/ikon.png", alt: "", width: 36, height: 36 }), "Grundbok"),
    el("h1", {}, rubrik), innehall));
}

function visaInloggning() {
  ruta("Logga in", formular("Logga in", [
    falt("Användarnamn", "anvandarnamn", { required: true, autofocus: true, autocomplete: "username" }),
    falt("Lösenord", "losenord", { required: true, type: "password", autocomplete: "current-password" }),
  ], async (data) => {
    session = await skicka("/auth/session", Object.fromEntries(data));
    await visaSida();
  }), session.kan_aterstalla && el("p", {},
    el("button", { class: "lank", type: "button", onclick: visaGlomt }, "Glömt lösenordet?")));
}

/** Två fält för ett nytt lösenord. Läs dem med `nyttLosenord`. */
const losenordsfalt = (hjalp = "Minst 8 tecken.") => [
  falt("Nytt lösenord", "losenord", { required: true, type: "password", minlength: 8, autocomplete: "new-password" }, hjalp),
  falt("Lösenordet igen", "igen", { required: true, type: "password", autocomplete: "new-password" }),
];

function nyttLosenord(data) {
  if (data.get("igen") !== data.get("losenord")) throw new Error("Lösenorden är inte lika");
  return data.get("losenord");
}

const tillInloggning = () => el("p", {}, el("button", { class: "lank", type: "button", onclick: visaInloggning }, "Till inloggningen"));

function visaGlomt() {
  ruta("Glömt lösenordet", el("p", {}, "Du kan välja ett nytt på datorn där Grundbok är installerat. ",
    "Grundbok sparar en kod i en fil där, och den skriver du in i nästa steg."),
  formular("Skapa en kod", [], async () => visaAterstall((await skicka("/auth/recovery")).fil)), tillInloggning());
}

function visaAterstall(fil) {
  ruta("Välj ett nytt lösenord", el("p", {}, "Öppna den här filen på datorn där Grundbok är installerat. Koden gäller i 15 minuter."),
    el("p", {}, el("code", { class: "sokvag" }, fil)),
    formular("Spara och logga in", [
      falt("Koden från filen", "kod", { required: true, autofocus: true, autocomplete: "off", spellcheck: "false" }),
      falt("Användarnamn", "anvandarnamn", { required: true, autocomplete: "username" }, "Står också i filen."),
      losenordsfalt(),
    ], async (data) => {
      session = await skicka("/auth/recovery/password",
        { kod: data.get("kod"), anvandarnamn: data.get("anvandarnamn"), losenord: nyttLosenord(data) });
      await visaSida();
    }), tillInloggning());
}

function visaKonto() {
  ruta("Byt lösenord", el("p", {}, `Du är inloggad som ${session.anvandare.anvandarnamn}. `,
    "När du byter lösenord loggas du ut i andra webbläsare."),
  formular("Byt lösenord", [
    // Dolt fält, så att webbläsarens lösenordshanterare vet vilket konto det gäller
    el("input", { type: "text", name: "anvandarnamn", autocomplete: "username", value: session.anvandare.anvandarnamn, hidden: true }),
    falt("Nuvarande lösenord", "nuvarande", { required: true, type: "password", autofocus: true, autocomplete: "current-password" }),
    losenordsfalt(),
  ], async (data) => {
    session = await skicka("/auth/password", { nuvarande: data.get("nuvarande"), nytt: nyttLosenord(data) });
    ruta("Lösenordet är bytt", el("p", { role: "status" }, "Använd det nya nästa gång du loggar in."),
      el("p", {}, el("a", { href: "#/" }, "Tillbaka till bokföringen")));
  }), el("p", {}, el("a", { href: "#/" }, "Avbryt")));
}

function visaForstaStart() {
  ruta("Välkommen", el("p", {}, "Börja med att skapa en användare. Den loggar du in med nästa gång."),
    formular("Skapa användare", [
      falt("Användarnamn", "anvandarnamn", { required: true, autofocus: true, autocomplete: "username" }),
      falt("Ditt namn", "namn", { autocomplete: "name" }),
      falt("Lösenord", "losenord", { required: true, type: "password", minlength: 8, autocomplete: "new-password" },
        "Minst 8 tecken."),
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

/** Finns bara när Grundbok är startat från skrivbordet. Annars avslutas servern där den startades. */
function avslutaKnapp() {
  return session.kan_avslutas && el("button", {
    class: "lank", type: "button", onclick: async () => {
      try {
        await skicka("/app/quit");
      } catch (e) {
        app.querySelector("main").prepend(el("p", { class: "fel", role: "alert" }, e.message));
        return;
      }
      visning++;
      session = { inloggad: false, avslutat: true };
      visaAvslutat();
    },
  }, "Avsluta Grundbok");
}

function visaAvslutat() {
  ruta("Grundbok är avslutat", el("p", {}, "Du kan stänga fliken. Starta Grundbok från programmenyn när du vill fortsätta."));
}

function sidhuvud(foretag, vald, aktivaPlugin = [], valtPlugin = null) {
  const val = session.foretag.map((f) => el("option", { value: f.id, selected: f.id === foretag.id }, f.namn));
  if (session.far_skapa_foretag) val.push(el("option", { value: "nytt" }, "Nytt företag …"));
  const navLankar = Object.entries(SIDOR).map(([sida, [namn]]) =>
    el("a", { href: `#/${foretag.id}/${sida}`, "aria-current": !valtPlugin && sida === vald && "page" }, namn));
  for (const p of aktivaPlugin) {
    navLankar.push(el("a", {
      href: `#/${foretag.id}/plugin/${p.installerat.namn}`,
      "aria-current": valtPlugin === p.installerat.namn && "page",
    }, p.installerat.titel));
  }
  return el("header", {},
    el("a", { class: "marke", href: `#/${foretag.id}` }, el("img", { src: "/webb/ikon.png", alt: "", width: 24, height: 24 }), "Grundbok"),
    el("select", { "aria-label": "Företag", onchange: (e) => gaTill(`#/${e.target.value}`) }, val),
    el("nav", { "aria-label": "Sidor" }, navLankar),
    el("div", { class: "vem" },
      el("a", { href: "#/konto", title: "Byt lösenord" }, session.anvandare.namn || session.anvandare.anvandarnamn), loggaUtKnapp(), avslutaKnapp()));
}

function gaTill(adress) {
  if (location.hash === adress) visaSida();
  else location.hash = adress;
}

function uppgraderingsNotis() {
  const u = session.uppgradering;
  if (!u) return null;
  const rutan = el("section", { class: "kort", role: "status" },
    el("p", {},
      `Bokföringen har uppgraderats (databasversion ${u.fran_version} till ${u.till_version}). `,
      "En kontrollerad säkerhetskopia sparades före uppgraderingen här:"),
    el("p", {}, el("code", { class: "sokvag" }, u.kopia_sokvag)),
    el("p", {}, el("button", {
      type: "button",
      onclick: async () => {
        try {
          await skicka("/auth/upgrade-notice/dismiss");
        } finally {
          session.uppgradering = null;
          rutan.remove();
        }
      },
    }, "Jag förstår")));
  return rutan;
}

// Adressen är #/<företag>/<sida>/<del>?ar=<räkenskapsår>, så att bakåtknappen och bokmärken fungerar.
async function visaSida() {
  if (session.avslutat) return visaAvslutat();
  if (!session.inloggad) return session.forsta_start ? visaForstaStart() : visaInloggning();
  const [vag, fraga] = location.hash.split("?");
  const [, foretagId, sida, del] = vag.split("/");
  if (foretagId === "konto") return visaKonto();
  if (foretagId === "nytt" || session.foretag.length === 0) return visaNyttForetag();
  const foretag = session.foretag.find((f) => f.id === Number(foretagId)) ?? session.foretag[0];
  const arPlugin = sida === "plugin" && del;
  const vald = !arPlugin && Object.hasOwn(SIDOR, sida ?? "") ? sida : "oversikt";

  const denna = ++visning;
  const aktivaPlugin = (await hamta(`/companies/${foretag.id}/plugins`).catch(() => []))
    .filter((p) => p.aktiv);

  let namn;
  let innehall;
  try {
    if (arPlugin) {
      const hittat = aktivaPlugin.find((p) => p.installerat.namn === del);
      namn = hittat ? hittat.installerat.titel : del;
      innehall = await visaPluginSida({ foretag, pluginNamn: del });
    } else {
      const [sidNamn, bygg] = SIDOR[vald];
      namn = sidNamn;
      innehall = await bygg({
        foretag,
        del,
        fraga: new URLSearchParams(fraga),
        adress: `#/${foretag.id}/${vald}`,
        farSkriva: foretag.ratter.some((r) => r === "skriv" || r === "admin"),
        farAdministrera: foretag.ratter.includes("admin"),
        bytNamn(nyttNamn) {
          foretag.namn = nyttNamn;
          app.querySelector("header option:checked").textContent = nyttNamn;
        },
        gaTill,
      });
    }
  } catch (e) {
    // Sessionen kan ha upphört. Fråga servern, så att den som saknar en rättighet inte loggas ut.
    if (e.status === 401) {
      session = await hamta("/auth/session");
      if (!session.inloggad) return visaSida();
    }
    namn = namn || "Fel";
    innehall = [el("p", { class: "fel", role: "alert" }, e.message)];
  }
  // Har användaren hunnit byta sida gäller det nyare valet
  if (denna !== visning || !session.inloggad) return;
  document.title = `${namn} – ${foretag.namn} – Grundbok`;
  visa(sidhuvud(foretag, vald, aktivaPlugin, arPlugin ? del : null), el("main", {}, uppgraderingsNotis(), innehall));
  scrollTo(0, 0);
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

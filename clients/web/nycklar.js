import { hamta, skicka, taBort } from "./api.js";
import { el, falt, formular, handling, lista } from "./dom.js";
import { ROLLER } from "./medlemmar.js";

/** Det mesta en nyckel får göra. */
const farGora = (ratter) => ROLLER.findLast(([r]) => ratter.includes(r))?.[1] ?? "Inget";
const tid = (t) => new Date(t).toLocaleString("sv-SE", { dateStyle: "short", timeStyle: "short" });

/** API-nycklar för andra program. Bara för administratörer. */
export async function nycklar({ foretag, adress, farAdministrera, gaTill }) {
  if (!farAdministrera) throw new Error("Bara en administratör kan se och skapa API-nycklar");
  const bas = `/companies/${foretag.id}/api-keys`;
  const alla = await hamta(bas);
  const har = `${adress}/nycklar`;
  const ny = el("section", {}, el("h2", {}, "Skapa en nyckel"), formular("Skapa nyckel", [
    falt("Vad ska den användas till?", "namn", { required: true, autocomplete: "off" }, "Till exempel namnet på programmet."),
    lista("Får göra", "roll", ROLLER, {}, "Välj inte mer än programmet behöver."),
  ], async (data) => {
    const { nyckel } = await skicka(bas, Object.fromEntries(data));
    ny.replaceChildren(el("h2", { tabindex: -1 }, "Nyckeln är skapad"),
      el("p", {}, "Kopiera den nu. Den visas bara den här gången. Den som har nyckeln kommer åt bokföringen, så behandla den som ett lösenord."),
      el("p", {}, el("code", { class: "sokvag" }, nyckel)),
      el("button", { type: "button", onclick: () => gaTill(har) }, "Klart"));
    ny.querySelector("h2").focus();
  }));
  return [
    el("p", {}, el("a", { href: adress }, "Företaget")),
    el("h1", {}, "API-nycklar"),
    el("p", {}, `Med en nyckel kan ett annat program arbeta med bokföringen för ${foretag.namn}. Det den gör sparas i loggen under den som skapade nyckeln.`),
    alla.length === 0 ? el("p", {}, "Inga nycklar än.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Används till", "Börjar med", "Får göra", "Skapad av", "Skapad", "Senast använd", ""].map((t) => el("th", { scope: "col" }, t)))),
      el("tbody", {}, alla.map((n) => el("tr", {}, el("td", {}, n.namn), el("td", {}, el("code", {}, n.prefix)), el("td", {}, farGora(n.ratter)),
        el("td", {}, n.anvandarnamn), el("td", { class: "datum" }, tid(n.skapad)), el("td", { class: "datum" }, n.senast_anvand ? tid(n.senast_anvand) : "Aldrig"),
        el("td", {}, handling("Återkalla", async () => {
          await taBort(`${bas}/${n.id}`);
          gaTill(har);
        }, { fraga: `Återkalla nyckeln för ${n.namn}? Programmet som använder den slutar fungera.` }))))))),
    ny,
  ];
}

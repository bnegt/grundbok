import { andra, hamta, skicka, taBort } from "./api.js";
import { el, falt, formular, handling, lista } from "./dom.js";

export const ROLLER = [["las", "Läsa"], ["forslag", "Läsa och lämna förslag"], ["skriv", "Bokföra och fakturera"], ["admin", "Administrera"]];

/** Vilka som har tillgång till företaget. Bara för administratörer. */
export async function medlemmar({ foretag, adress, farAdministrera, gaTill }) {
  if (!farAdministrera) throw new Error("Bara en administratör kan se och ändra användarna");
  const bas = `/companies/${foretag.id}/members`;
  const alla = await hamta(bas);
  const har = `${adress}/anvandare`;
  const status = el("p", { role: "status" });
  const fel = el("p", { class: "fel", role: "alert" });

  const rollval = (m) => {
    const val = el("select", { "aria-label": `Vad ${m.anvandarnamn} får göra`, onchange: async () => {
      status.textContent = fel.textContent = "";
      val.disabled = true;
      try {
        m.roll = (await andra(`${bas}/${m.anvandare_id}`, { roll: val.value })).roll;
        status.textContent = `Ändrat för ${m.namn || m.anvandarnamn}.`;
      } catch (e) {
        fel.textContent = e.message;
      }
      val.value = m.roll ?? "";
      val.disabled = false;
    } }, !m.roll && el("option", { value: "" }, "Inget"), ROLLER.map(([varde, text]) => el("option", { value: varde }, text)));
    val.value = m.roll ?? "";
    return val;
  };

  const ny = lista("Användaren", "ny", [["ja", "Är ny i Grundbok"], ["", "Har redan en inloggning här"]]);
  const namn = falt("Namn", "namn", {});
  ny.addEventListener("change", (e) => { namn.hidden = e.target.value === ""; });
  const form = formular("Lägg till", [
    ny,
    falt("Användarnamn", "anvandarnamn", { required: true, autocomplete: "off", spellcheck: "false" }, "Används för att logga in."),
    namn,
    lista("Får göra", "roll", ROLLER),
  ], async (data) => {
    const m = await skicka(bas, { anvandarnamn: data.get("anvandarnamn"), namn: data.get("namn"), roll: data.get("roll"), ny: data.get("ny") !== "" });
    if (!m.losenord) return gaTill(har);
    nytt.replaceChildren(el("h2", { tabindex: -1 }, `${m.anvandarnamn} är tillagd`),
      el("p", {}, "Lämna det här lösenordet till användaren. Det visas bara nu."),
      el("p", {}, el("code", { class: "sokvag" }, m.losenord)),
      el("p", {}, "Användaren byter det genom att klicka på sitt namn uppe till höger."),
      el("button", { type: "button", onclick: () => gaTill(har) }, "Klart"));
    nytt.querySelector("h2").focus();
  });
  const nytt = el("section", {}, el("h2", {}, "Lägg till en användare"), form);

  return [
    el("p", {}, el("a", { href: adress }, "Företaget")),
    el("h1", {}, "Användare"),
    el("p", {}, `De här har tillgång till ${foretag.namn}. Ändringar gäller direkt.`),
    el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Namn", "Användarnamn", "Får göra", ""].map((t) => el("th", { scope: "col" }, t)))),
      el("tbody", {}, alla.map((m) => el("tr", {}, el("td", {}, m.namn, m.du && " (du)"), el("td", {}, m.anvandarnamn),
        // Den egna tillgången ändras av en annan administratör, så att ingen stänger ute sig själv av misstag
        el("td", {}, m.du ? ROLLER.find(([r]) => r === m.roll)?.[1] : rollval(m)),
        el("td", {}, !m.du && handling("Ta bort", async () => {
          await taBort(`${bas}/${m.anvandare_id}`);
          gaTill(har);
        }, { fraga: `Ta bort tillgången för ${m.namn || m.anvandarnamn}? Det användaren har bokfört finns kvar.` }))))))),
    status, fel, nytt,
  ];
}

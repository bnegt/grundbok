import { hamta, utfor } from "./api.js";
import { beloppsfalt, el, falt, formular, handling, kr, lista, tillOre } from "./dom.js";
import { arsval, hamtaAr } from "./oversikt.js";

const ROLLER = [["komplementar", "Komplementär"], ["kommanditdelagare", "Kommanditdelägare"]];
const PLATSER = [1, 2, 3, 4];

export async function delagare(sida) {
  const { foretag, fraga, adress, farSkriva, gaTill } = sida;
  const har = `${adress}/delagare`;
  const [{ form }, alla, { ar, valt }] = await Promise.all([
    hamta(`/companies/${foretag.id}`), hamta(`/companies/${foretag.id}/partners`), hamtaAr(foretag, fraga)]);
  const huvud = [el("p", {}, el("a", { href: adress }, "Företaget")), el("h1", {}, "Delägare")];
  if (form !== "hb" && form !== "kb") return [...huvud, el("p", {}, "Bara handelsbolag och kommanditbolag har delägare här.")];

  const vald = alla.find((d) => d.id === Number(fraga.get("andra")));
  if (farSkriva && (vald || fraga.has("ny"))) return redigera({ foretag, kb: form === "kb", alla, d: vald, har, gaTill });
  return [
    el("div", { class: "rubrikrad" }, ...huvud.slice(1),
      farSkriva && alla.length < PLATSER.length && el("a", { class: "knapp", href: `${har}?ny` }, "Ny delägare")),
    huvud[0],
    alla.length === 0 ? el("p", {}, "Inga delägare än. Lägg till minst två.") : el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Namn", form === "kb" && "Roll", "Andel"].filter(Boolean).map((t) => el("th", { scope: "col" }, t)))),
      el("tbody", {}, alla.map((d) => el("tr", {}, el("td", {}, farSkriva ? el("a", { href: `${har}?andra=${d.id}` }, d.namn) : d.namn),
        form === "kb" && el("td", {}, ROLLER.find(([roll]) => roll === d.roll)?.[1]), el("td", {}, `${d.andel_t}/${d.andel_n}`)))))),
    ...(alla.length > 0 && valt ? [
      el("div", { class: "rubrikrad" }, el("h2", {}, "Delägarnas kapital"), arsval(ar, valt, (id) => gaTill(`${har}?ar=${id}`))),
      ...await kapital({ foretag, valt, farSkriva, gaTill: () => gaTill(`${har}?ar=${valt.id}`) }),
    ] : []),
  ];
}

async function kapital({ foretag, valt, farSkriva, gaTill }) {
  const k = await hamta(`/companies/${foretag.id}/partners/capital?ar_id=${valt.id}`);
  const tal = (ore) => el("td", { class: "tal" }, kr(ore));
  const bekrafta = (delar) => utfor(foretag.id, "bekrafta_resultatfordelning", { ar_id: valt.id, ...delar });
  return [
    el("div", { class: "rulla" }, el("table", {},
      el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Delägare"),
        ["Vid årets början", "Uttag", "Insatt", "Resultat", "Kapital"].map((t) => el("th", { scope: "col", class: "tal" }, t)))),
      el("tbody", {}, k.delagare.map((d) => el("tr", {}, el("th", { scope: "row" }, d.namn),
        tal(d.borjan), tal(d.uttag), tal(d.insatt), tal(d.resultat), tal(d.slut)))))),
    !valt.stangt && el("p", {}, k.bekraftad ? "Fördelningen av resultatet är bekräftad. Ändras resultatet behöver du bekräfta den igen."
      : "Resultatet är fördelat efter andelarna, men inte bekräftat än. Det behövs före årsavslutet."),
    ...(farSkriva && !valt.stangt ? [
      el("h3", {}, "Fördela årets resultat"),
      el("p", {}, "Fördela som ni har kommit överens om. Skriv en förlust med minus."),
      formular("Bekräfta fördelningen", k.delagare.map((d) =>
        falt(d.namn, `del_${d.delagare_id}`, { required: true, inputmode: "text", value: beloppsfalt(d.resultat) })), async (data) => {
        await bekrafta({ delar: k.delagare.map((d) => ({
          delagare_id: d.delagare_id, belopp: tillOre(data.get(`del_${d.delagare_id}`), { negativt: true }) })) });
        gaTill();
      }),
      handling("Fördela efter andelarna och bekräfta", async () => {
        await bekrafta({});
        gaTill();
      }),
    ] : []),
  ];
}

function redigera({ foretag, kb, alla, d, har, gaTill }) {
  const lediga = PLATSER.filter((p) => !alla.some((a) => a.plats === p));
  if (!d && lediga.length === 0) throw new Error("Det får vara högst fyra delägare");
  const slag = lista("Är", "slag", [["person", "En person"], ["foretag", "Ett företag"]]);
  const roll = kb && lista("Roll", "roll", ROLLER, {}, "En kommanditdelägare ansvarar bara för sin insats.");
  if (d) slag.querySelector("select").value = d.slag;
  if (d && kb) roll.querySelector("select").value = d.roll;
  return [
    el("p", {}, el("a", { href: har }, "Alla delägare")), el("h1", {}, d ? d.namn : "Ny delägare"),
    formular("Spara", [
      falt("Namn", "namn", { required: true, value: d?.namn, autofocus: !d }), slag,
      falt("Personnummer eller organisationsnummer", "nr", { value: d?.nr }),
      el("div", { class: "faltrad" }, falt("Andel", "andel_t", { type: "number", min: 1, required: true, value: d?.andel_t ?? 1 }),
        falt("av", "andel_n", { type: "number", min: 1, required: true, value: d?.andel_n ?? 2 }, "Till exempel 1 av 2 för halva bolaget")),
      roll, kb && falt("Insats", "insats", { inputmode: "decimal", value: beloppsfalt(d?.insats_ore) }, "Krävs för en kommanditdelägare"),
    ], async (data) => {
      const uppgifter = { namn: data.get("namn"), slag: data.get("slag"), nr: data.get("nr"), andel_t: Number(data.get("andel_t")),
        andel_n: Number(data.get("andel_n")), ...(kb && { roll: data.get("roll"), insats_ore: tillOre(data.get("insats")) }) };
      if (d) await utfor(foretag.id, "uppdatera_delagare", { delagare_id: d.id, ...uppgifter });
      else await utfor(foretag.id, "lagg_till_delagare", { plats: lediga[0], ...uppgifter });
      gaTill(har);
    }),
    d && handling("Ta bort delägaren", async () => {
      await utfor(foretag.id, "ta_bort_delagare", { delagare_id: d.id });
      gaTill(har);
    }, { fraga: `Ta bort ${d.namn}?` }),
  ];
}

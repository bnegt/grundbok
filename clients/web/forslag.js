import { hamta, utfor } from "./api.js";
import { el, falt } from "./dom.js";
import { forhandsvisning } from "./granskning.js";

const STATUS = {
  vantar: "Väntar",
  godkant: "Godkända",
  avslaget: "Avslagna",
  tillbakataget: "Tillbakatagna",
};

const SLAG = {
  ny: "Ny verifikation",
  kvitto: "Kvitto",
  bank: "Bankrad",
  rattelse: "Rättelse",
};

function objektLank(foretagId, f) {
  if (!f.objekt) return null;
  if (f.slag === "kvitto") return el("a", { href: `#/${foretagId}/underlag/${f.objekt}` }, `Kvitto #${f.objekt}`);
  if (f.slag === "bank") return el("a", { href: `#/${foretagId}/bank/${f.objekt}` }, `Bankrad #${f.objekt}`);
  if (f.slag === "rattelse") return el("a", { href: `#/${foretagId}/verifikationer/${f.objekt}` }, `Verifikation #${f.objekt}`);
  return null;
}

function avsandare(f) {
  const delar = [f.skapad_av || `Användare #${f.skapad_av_id}`];
  const kanal = [f.via, f.nyckel_namn && `nyckel: ${f.nyckel_namn}`].filter(Boolean).join(", ");
  if (kanal) delar.push(`(${kanal})`);
  if (f.skapad) delar.push(`· ${f.skapad.slice(0, 16).replace("T", " ")}`);
  return delar.join(" ");
}

function parsaUtfall(f) {
  try {
    return JSON.parse(f.resultat || "{}");
  } catch {
    return {};
  }
}

function forslagKort({ foretag, f, farSkriva, laddaOm }) {
  const utfall = parsaUtfall(f);
  const verifikationer = utfall.verifikationer ?? [];
  const lank = objektLank(foretag.id, f);
  const fel = el("p", { class: "fel", role: "alert" });

  let atgarder = null;
  if (f.status === "vantar" && farSkriva) {
    const svarFalt = falt("Svar (valfritt)", "svar", { autocomplete: "off" });
    const svarInput = svarFalt.querySelector("input");
    const godkannKnapp = el("button", { type: "button" }, "Godkänn och bokför");
    const avslaKnapp = el("button", { type: "button", class: "lank" }, "Avslå");

    const kor = async (kommando) => {
      fel.textContent = "";
      godkannKnapp.disabled = true;
      avslaKnapp.disabled = true;
      try {
        await utfor(foretag.id, kommando, { forslag_id: f.id, svar: svarInput.value.trim() });
        laddaOm();
      } catch (e) {
        fel.textContent = e.message;
        godkannKnapp.disabled = false;
        avslaKnapp.disabled = false;
      }
    };
    godkannKnapp.addEventListener("click", () => kor("godkann_forslag"));
    avslaKnapp.addEventListener("click", () => kor("avsla_forslag"));
    atgarder = el("div", {}, svarFalt, el("p", {}, godkannKnapp, " ", avslaKnapp), fel);
  }

  return el("section", {},
    el("h2", {}, `${SLAG[f.slag] ?? f.slag} #${f.id}`, lank && [" — ", lank]),
    el("p", {}, `Lämnat av ${avsandare(f)}`),
    f.motivering && el("p", {}, el("strong", {}, "Motivering: "), f.motivering),
    f.varning && el("p", { class: "obs" }, f.varning),
    ...verifikationer.flatMap((v, idx) => forhandsvisning(
      verifikationer.length > 1 ? `Verifikation ${idx + 1}` : "Verifikation",
      v,
    )),
    utfall.kopplas_till && el("p", {}, "Kopplas till ",
      el("a", { href: `#/${foretag.id}/verifikationer/${utfall.kopplas_till}` }, `verifikation #${utfall.kopplas_till}`), "."),
    verifikationer.length === 0 && !utfall.kopplas_till && el("p", {}, "Ingen ny verifikation bokförs av detta förslag."),
    f.status !== "vantar" && f.svar && el("p", {}, el("strong", {}, "Svar: "), f.svar),
    f.verifikation_id && el("p", {}, el("a", { href: `#/${foretag.id}/verifikationer/${f.verifikation_id}` }, "Visa bokförd verifikation")),
    atgarder);
}

/** Lista över väntande och avgjorda förslag (t.ex. från rollen `forslag` eller MCP). */
export async function forslag({ foretag, fraga, adress, farSkriva, gaTill }) {
  const alla = await hamta(`/companies/${foretag.id}/proposals`);
  const urval = Object.hasOwn(STATUS, fraga.get("visa") ?? "") ? fraga.get("visa") : "vantar";
  const valda = alla.filter((f) => f.status === urval);
  const laddaOm = () => gaTill(`${adress}?visa=${urval}`);

  return [
    el("h1", {}, "Förslag"),
    el("nav", { class: "flikar", "aria-label": "Status" }, Object.entries(STATUS).map(([nyckel, namn]) =>
      el("a", { href: `${adress}?visa=${nyckel}`, "aria-current": nyckel === urval && "page" },
        `${namn} (${alla.filter((f) => f.status === nyckel).length})`))),
    valda.length === 0
      ? el("p", {}, urval === "vantar" ? "Det finns inga väntande förslag att ta ställning till." : "Här finns inget just nu.")
      : valda.map((f) => forslagKort({ foretag, f, farSkriva, laddaOm })),
  ];
}

import { forhandsvisaMall, hamta, laddaUppMallbild, utfor } from "./api.js";
import { el, falt, formular, lista } from "./dom.js";

const SLAG = [["faktura", "Faktura"], ["offert", "Offert"], ["foljesedel", "Följesedel"]];
const BILDER = { logotyp: "Logotyp", brevpapper: "Brevpapper", faktura_logotyp: "Egen logotyp på fakturor",
  offert_logotyp: "Egen logotyp på offerter", foljesedel_logotyp: "Egen logotyp på följesedlar" };
const TAL = ["logotyp_bredd", "topp", "offert_dagar"];
const KRYSS = ["fylld_tabell", "visa_fot", "visa_qr", "offert_underskrift", "foljesedel_underskrift"];

export async function fakturamall({ foretag, farAdministrera, adress }) {
  if (!farAdministrera) throw new Error("Bara en administratör kan ändra mallen");
  const mall = await hamta(`/companies/${foretag.id}/template`);
  const bilder = Object.fromEntries(Object.keys(BILDER).map((namn) => [namn, mall[namn]]));
  const sparat = el("p", { role: "status" });

  const text = (etikett, namn, hjalp) => falt(etikett, namn, { value: mall[namn] }, hjalp);
  const langText = (etikett, namn) => {
    const ruta = el("textarea", { id: `mall-${namn}`, name: namn, rows: 3 });
    ruta.value = mall[namn];
    return el("div", { class: "falt" }, el("label", { for: ruta.id }, etikett), ruta);
  };
  const tal = (etikett, namn, min, max, hjalp) => falt(etikett, namn, { type: "number", min, max, required: true, value: mall[namn] }, hjalp);
  const kryss = (etikett, namn) => el("div", { class: "val" }, el("label", {},
    el("input", { type: "checkbox", name: namn, checked: mall[namn] }), etikett));

  /** Bilden laddas upp direkt men används först när mallen sparas. */
  const bildfalt = (namn, hjalp) => {
    const fel = el("p", { class: "fel", role: "alert" });
    const finns = el("span");
    const visa = () => finns.replaceChildren(bilder[namn] ? "En bild är vald. " : "", bilder[namn] ? el("button", { type: "button", class: "lank",
      onclick: () => {
        bilder[namn] = "";
        visa();
        andrat();
      } }, "Ta bort bilden") : "");
    visa();
    const nod = falt(BILDER[namn], `fil_${namn}`, { type: "file", accept: "image/png,image/jpeg,image/webp", onchange: async (e) => {
      const [fil] = e.target.files;
      if (!fil) return;
      fel.textContent = "";
      e.target.disabled = true;
      try {
        bilder[namn] = await laddaUppMallbild(foretag.id, namn, fil);
        visa();
        andrat();
      } catch (orsak) {
        fel.textContent = orsak.message;
      } finally {
        e.target.disabled = false;
        e.target.value = "";
      }
    } }, hjalp);
    nod.append(el("div", {}, finns), fel);
    return nod;
  };

  const form = formular("Spara mallen", [
    el("h2", {}, "Utseende"),
    bildfalt("logotyp", "PNG, JPEG eller WebP"),
    el("div", { class: "faltrad" }, tal("Logotypens bredd i mm", "logotyp_bredd", 10, 95), falt("Färg", "farg", { type: "color", value: mall.farg })),
    kryss("Färgad rubrikrad i tabellen", "fylld_tabell"),
    bildfalt("brevpapper", "En bild av hela sidan, stående A4. Fakturan skrivs ovanpå."),
    tal("Texten börjar så här långt ner i mm", "topp", 10, 120, "Gäller bara på ett brevpapper"),
    kryss("Skriv företagets uppgifter i sidfoten", "visa_fot"),
    el("details", {}, el("summary", {}, "Olika logotyper"), bildfalt("faktura_logotyp"), bildfalt("offert_logotyp"), bildfalt("foljesedel_logotyp")),
    el("h2", {}, "Gemensamt"),
    text("Vår referens", "var_referens"),
    text("Extra text i sidfoten", "fot_text"),
    el("h2", {}, "Faktura"),
    langText("Text före raderna", "faktura_inledning"), langText("Text efter raderna", "faktura_avslut"),
    kryss("QR-kod för Swish", "visa_qr"),
    el("h2", {}, "Offert"),
    el("div", { class: "faltrad" }, text("Rubrik", "offert_rubrik"), tal("Gäller i antal dagar", "offert_dagar", 0, 3650)),
    langText("Text före raderna", "offert_inledning"), langText("Text efter raderna", "offert_avslut"),
    kryss("Plats för kundens underskrift", "offert_underskrift"),
    el("h2", {}, "Följesedel"),
    text("Rubrik", "foljesedel_rubrik"),
    langText("Text före raderna", "foljesedel_inledning"), langText("Text efter raderna", "foljesedel_avslut"),
    kryss("Plats för underskrift när varorna tas emot", "foljesedel_underskrift"),
  ], async () => {
    await utfor(foretag.id, "uppdatera_mall", uppgifter());
    sparat.textContent = "Mallen är sparad.";
  });
  function uppgifter() {
    const data = Object.fromEntries([...new FormData(form)].filter(([namn]) => !namn.startsWith("fil_")));
    for (const namn of TAL) data[namn] = Number(data[namn]);
    for (const namn of KRYSS) data[namn] = namn in data;
    return { ...data, ...bilder };
  }

  const ram = el("iframe", { title: "Förhandsvisning" });
  const ramfel = el("p", { class: "fel", role: "alert" });
  const slag = lista("Visa som", "slag", SLAG, { onchange: () => rita() });
  let senaste = 0;
  let url;
  async function rita() {
    const denna = ++senaste;
    ramfel.textContent = "";
    try {
      const pdf = await forhandsvisaMall(foretag.id, slag.querySelector("select").value, uppgifter());
      if (denna !== senaste) return;
      if (url) URL.revokeObjectURL(url);
      url = URL.createObjectURL(pdf);
      ram.src = url;
    } catch (e) {
      if (denna === senaste) ramfel.textContent = e.message;
    }
  }
  function andrat() {
    sparat.textContent = "";
    rita();
  }
  form.addEventListener("change", (e) => { if (!e.target.name.startsWith("fil_")) andrat(); });
  rita();

  return [
    el("p", {}, el("a", { href: adress }, "Företaget")),
    el("h1", {}, "Fakturamall"),
    el("p", {}, "Det som redan har fått ett nummer behåller mallen det hade då."),
    el("div", { class: "sidvid" }, el("div", {}, form, sparat),
      el("div", { class: "forhandsbild fast" }, slag, ramfel, ram, el("small", {}, "Kunden och raderna är påhittade."))),
  ];
}

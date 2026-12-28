import { hamta, skicka, utfor } from "./api.js";
import { el, falt, formular, handling, lista } from "./dom.js";

const LEVERANTORER = [
  ["ollama", "Ollama (lokal)"],
  ["strata", "Strata / llama.cpp (lokal)"],
  ["lmstudio", "LM Studio (lokal)"],
  ["vllm", "vLLM / OpenAI-kompatibel (lokal)"],
  ["custom", "Egen lokal AI-server (adress och port)"],
  ["claude", "Claude (Anthropic API — moln)"],
  ["codex", "ChatGPT (OpenAI API — moln)"],
  ["agy", "Antigravity (Gemini API — moln)"],
];

const MOLN = new Set(["claude", "codex", "agy"]);

const STANDARD_URL = {
  ollama: "http://127.0.0.1:11434",
  strata: "http://127.0.0.1:8080",
  lmstudio: "http://127.0.0.1:1234",
  vllm: "http://127.0.0.1:8000",
  custom: "http://127.0.0.1:8080",
  claude: "https://api.anthropic.com",
  codex: "https://api.openai.com/v1",
  agy: "https://generativelanguage.googleapis.com",
};

const STANDARD_MODELL = {
  claude: "claude-opus-5-6",
  codex: "gpt-4.1",
  agy: "gemini-2.5-pro",
};

function etikett(id) {
  return LEVERANTORER.find(([k]) => k === id)?.[1] ?? id;
}

/** AI-inställningar och upptäckt av lokala modeller. Bara för administratörer. */
export async function aiInstallningar({ foretag, adress, farAdministrera, gaTill }) {
  if (!farAdministrera) throw new Error("Bara en administratör kan ändra AI-inställningar");

  const har = `${adress}/ai`;
  let oversikt = await hamta(`/companies/${foretag.id}/ai/discover`);

  const sparadMap = () => new Map((oversikt.installningar ?? []).map((i) => [i.leverantor, i]));
  const allaInfo = () => [...(oversikt.lokala ?? []), ...(oversikt.moln ?? [])];
  const infoFor = (id) => allaInfo().find((x) => x.id === id);

  const aktiv = oversikt.aktiv_leverantor || "ollama";
  const valdLev = LEVERANTORER.some(([k]) => k === aktiv) ? aktiv : "ollama";

  // Datalist för modellförslag (uppdateras när leverantör byts eller efter anslutningstest)
  const modellLista = el("datalist", { id: "ai-modell-lista" });
  const fyllModeller = (modeller) => {
    modellLista.replaceChildren(...(modeller ?? []).map((m) => el("option", { value: m })));
  };

  // Formulärfält
  const levVal = lista("AI-leverantör", "leverantor", LEVERANTORER);
  const levSelect = levVal.querySelector("select");
  levSelect.value = valdLev;

  const molnVarning = el("p", { class: "varning", role: "note" },
    "Molntjänst vald: kvitton och fakturor skickas externt till leverantören och kan innebära kostnad per avläsning. "
    + "Välj en lokal modell om underlagen aldrig ska lämna din dator.");

  const modellFalt = falt("Modell", "modell", {
    list: "ai-modell-lista",
    autocomplete: "off",
    value: oversikt.aktiv_modell || STANDARD_MODELL[valdLev] || "",
  }, "Välj en upptäckt modell eller skriv modellens namn.");
  const modellInput = modellFalt.querySelector("input");

  const urlFalt = falt("Serveradress (valfri bas-URL och port)", "bas_url", {
    autocomplete: "off",
    placeholder: STANDARD_URL[valdLev] ?? "",
  }, "Lämna tomt för standardadressen. Obligatoriskt för egen lokal AI-server.");
  const urlInput = urlFalt.querySelector("input");

  const nyckelStatus = el("p", { class: "hjalp" });
  const nyckelFalt = falt("API-nyckel", "api_nyckel", {
    type: "password",
    autocomplete: "off",
    placeholder: "Lämna tomt för att behålla befintlig nyckel",
  }, "Nyckeln sparas dolt och visas aldrig i klartext eller i ändringsloggen.");
  const nyckelInput = nyckelFalt.querySelector("input");

  const rensaRuta = el("input", { type: "checkbox", name: "rensa_nyckel" });
  const rensaVal = el("div", { class: "val" },
    el("label", {}, rensaRuta, "Ta bort sparad API-nyckel för vald leverantör"));

  const probeStatus = el("p", { role: "status" });
  const sparatStatus = el("p", { role: "status" });

  const uppdateraFalt = (id, behallModell = false) => {
    const sparad = sparadMap().get(id);
    const info = infoFor(id);
    const arMoln = MOLN.has(id);

    molnVarning.hidden = !arMoln;
    urlInput.placeholder = STANDARD_URL[id] ?? "http://127.0.0.1:8080";
    urlInput.required = id === "custom";
    urlInput.value = sparad?.bas_url ?? "";

    fyllModeller(info?.modeller ?? []);
    if (!behallModell) {
      modellInput.value = sparad?.modell
        || (id === aktiv ? oversikt.aktiv_modell : "")
        || info?.modeller?.[0]
        || STANDARD_MODELL[id]
        || "";
    }

    nyckelInput.value = "";
    rensaRuta.checked = false;
    const harSparad = Boolean(sparad?.har_nyckel);
    const harEnv = Boolean(sparad?.har_env_nyckel);
    const olaslig = Boolean(sparad?.nyckel_olaslig);
    if (arMoln) {
      nyckelStatus.textContent = olaslig
        ? "Sparad API-nyckel kunde inte läsas (t.ex. efter flytt eller återställning). Ange API-nyckeln igen nedan."
        : harSparad
          ? "En sparad API-nyckel finns för den här leverantören."
          : harEnv
            ? "En API-nyckel finns via serverns miljövariabel."
            : "Ingen API-nyckel är sparad ännu. Ange en nyckel nedan eller via miljövariabel.";
      nyckelFalt.hidden = false;
      rensaVal.hidden = !(harSparad || olaslig);
    } else {
      nyckelStatus.textContent = olaslig
        ? "Sparad åtkomstnyckel kunde inte läsas (t.ex. efter flytt eller återställning). Ange den igen eller ta bort den."
        : harSparad
          ? "En valfri åtkomstnyckel (Bearer) är sparad för den här lokala servern."
          : "Lokala servrar kräver normalt ingen API-nyckel.";
      nyckelFalt.hidden = id === "ollama";
      rensaVal.hidden = !(harSparad || olaslig);
    }
  };

  levSelect.addEventListener("change", () => {
    probeStatus.textContent = "";
    sparatStatus.textContent = "";
    uppdateraFalt(levSelect.value, false);
  });
  uppdateraFalt(valdLev, true);

  // Sektion för upptäckta lokala servrar
  const lokalTabell = el("div");
  const ritaLokala = () => {
    const rader = (oversikt.lokala ?? []).map((s) => {
      const modellerCell = s.modeller?.length
        ? el("span", {}, s.modeller.map((m, idx) => el("span", {},
          idx > 0 ? " " : "",
          handling(m, () => {
            levSelect.value = LEVERANTORER.some(([k]) => k === s.id) ? s.id : "custom";
            uppdateraFalt(levSelect.value, false);
            modellInput.value = m;
            if (!LEVERANTORER.some(([k]) => k === s.id)) urlInput.value = s.url;
            sparatStatus.textContent = `Valde ${m} (${s.namn}). Klicka på Spara inställningar för att aktivera.`;
          }))))
        : (s.tillganglig ? "Inga modeller listade" : "–");
      return el("tr", {},
        el("td", {}, s.namn),
        el("td", {}, s.url),
        el("td", {}, s.tillganglig ? "Tillgänglig" : "Ej nåbar"),
        el("td", {}, modellerCell));
    });
    lokalTabell.replaceChildren(
      rader.length === 0
        ? el("p", {}, "Inga lokala servrar hittades.")
        : el("div", { class: "rulla" }, el("table", {},
          el("thead", {}, el("tr", {}, ["Server", "Adress", "Status", "Modeller (klicka för att välja)"].map((t) => el("th", { scope: "col" }, t)))),
          el("tbody", {}, rader))));
  };
  ritaLokala();

  const sokKnapp = handling("Sök efter lokala AI-servrar", async () => {
    probeStatus.textContent = "Söker efter lokala servrar…";
    oversikt = await hamta(`/companies/${foretag.id}/ai/discover`);
    ritaLokala();
    fyllModeller(infoFor(levSelect.value)?.modeller ?? []);
    const antal = (oversikt.lokala ?? []).filter((s) => s.tillganglig).length;
    probeStatus.textContent = antal > 0
      ? `Hittade ${antal} tillgänglig${antal === 1 ? "" : "a"} lokal${antal === 1 ? "" : "a"} server${antal === 1 ? "" : "ar"}.`
      : "Ingen lokal AI-server svarade på standardportarna. Du kan ange en egen adress nedan.";
  });

  const provaKnapp = handling("Prova anslutning", async () => {
    probeStatus.textContent = "Provar anslutningen…";
    const res = await skicka(`/companies/${foretag.id}/ai/probe`, {
      leverantor: levSelect.value,
      bas_url: urlInput.value.trim() || null,
      api_nyckel: nyckelInput.value.trim() || null,
    });
    if (res.ok) {
      fyllModeller(res.modeller ?? []);
      if (!modellInput.value.trim() && res.modeller?.length) {
        modellInput.value = res.modeller[0];
      }
      probeStatus.textContent = res.modeller?.length
        ? `Anslutningen fungerar (${res.url}). Hittade ${res.modeller.length} modeller.`
        : `Anslutningen fungerar (${res.url}).`;
    } else {
      probeStatus.textContent = res.fel || "Kunde inte nå servern.";
    }
  });

  const form = formular("Spara inställningar", [
    modellLista,
    levVal,
    molnVarning,
    modellFalt,
    urlFalt,
    nyckelStatus,
    nyckelFalt,
    rensaVal,
  ], async (data) => {
    const leverantor = data.get("leverantor");
    const modell = String(data.get("modell") ?? "").trim();
    const basUrl = String(data.get("bas_url") ?? "").trim();
    const apiNyckel = String(data.get("api_nyckel") ?? "").trim();
    const rensaNyckel = data.get("rensa_nyckel") !== null;
    await utfor(foretag.id, "valj_ai_leverantor", {
      leverantor,
      modell,
      bas_url: basUrl,
      api_nyckel: apiNyckel || null,
      rensa_nyckel: rensaNyckel,
    });
    gaTill(har);
  });

  return [
    el("p", {}, el("a", { href: adress }, "Företaget")),
    el("h1", {}, "AI och kvittoavläsning"),
    el("p", {}, `Aktiv leverantör: ${etikett(valdLev)}${oversikt.aktiv_modell ? ` (${oversikt.aktiv_modell})` : " (ingen modell vald)"}.`),
    el("section", {},
      el("h2", {}, "Lokala AI-servrar"),
      el("p", {}, "Grundbok kan läsa av kvitton helt lokalt med Ollama, Strata, LM Studio, llama.cpp eller vLLM."),
      el("p", {}, sokKnapp),
      lokalTabell),
    el("section", {},
      el("h2", {}, "Konfigurera leverantör"),
      form,
      el("p", {}, provaKnapp),
      probeStatus,
      sparatStatus),
  ];
}

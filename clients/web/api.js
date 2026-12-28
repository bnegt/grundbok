// Anrop till Grundboks API. Webbläsaren skickar själv med sessionscookien.

export class ApiFel extends Error {
  constructor(status, text) {
    super(text);
    this.status = status;
  }
}

/** Svaret som det är. Ger ett fel med serverns text om anropet nekas. */
async function skickaRatt(metod, adress, innehall, huvuden = {}) {
  let svar;
  try {
    svar = await fetch(`/api/v1${adress}`, {
      method: metod,
      // Vid filer sätter webbläsaren själv typen
      headers: innehall === undefined || innehall instanceof FormData
        ? huvuden : { "Content-Type": "application/json", ...huvuden },
      body: innehall === undefined || innehall instanceof FormData ? innehall : JSON.stringify(innehall),
    });
  } catch {
    throw new ApiFel(0, "Grundbok svarar inte. Kontrollera att programmet är igång.");
  }
  if (!svar.ok) throw new ApiFel(svar.status, (await svar.json().catch(() => null))?.fel ?? `Något gick fel (${svar.status})`);
  return svar;
}

async function anropa(...anrop) {
  const svar = await skickaRatt(...anrop);
  return svar.status === 204 ? null : svar.json().catch(() => null);
}

/** Laddar upp en bild till fakturamallen och ger filens namn. Den används först när namnet sparas i mallen. */
export async function laddaUppMallbild(foretagId, falt, fil) {
  const data = new FormData();
  data.append("fil", fil);
  return (await anropa("POST", `/companies/${foretagId}/template/images?falt=${falt}`, data)).fil;
}

/** Mallen som PDF, med ändringar som inte är sparade. */
export async function forhandsvisaMall(foretagId, slag, andring) {
  const svar = await skickaRatt("POST", `/companies/${foretagId}/template/preview/pdf?slag=${slag}`, andring);
  return svar.blob();
}

/** Skickar uppgifter och sparar svaret som en fil på datorn. */
export async function laddaNer(adress, innehall, filnamn) {
  const url = URL.createObjectURL(await (await skickaRatt("POST", adress, innehall)).blob());
  const lank = document.createElement("a");
  lank.href = url;
  lank.download = filnamn;
  lank.click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

export const hamta = (adress) => anropa("GET", adress);
export const skicka = (adress, innehall) => anropa("POST", adress, innehall);
export const andra = (adress, innehall) => anropa("PUT", adress, innehall);
export const taBort = (adress) => anropa("DELETE", adress);

/** Visar vad ett kommando skulle göra, utan att spara något. */
export async function provkor(foretagId, command, payload) {
  const svar = await anropa("POST", `/companies/${foretagId}/commands?dry_run=true`, { command, payload });
  return svar.result;
}

/** Utför ett kommando. Samma nyckel vid ett nytt försök gör att inget bokförs två gånger. */
export async function utfor(foretagId, command, payload, nyckel) {
  return (await utforHandelse(foretagId, command, payload, nyckel)).result;
}

/** Som `utfor`, men svaret har också `handelse_id`, som behövs för att ångra. */
export const utforHandelse = (foretagId, command, payload, nyckel = crypto.randomUUID()) =>
  anropa("POST", `/companies/${foretagId}/commands`, { command, payload }, { "Idempotency-Key": nyckel });

export function laddaUpp(foretagId, fil) {
  const data = new FormData();
  data.append("fil", fil);
  return anropa("POST", `/companies/${foretagId}/receipts`, data);
}

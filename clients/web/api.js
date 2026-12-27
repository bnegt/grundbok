// Anrop till Grundboks API. Webbläsaren skickar själv med sessionscookien.

export class ApiFel extends Error {
  constructor(status, text) {
    super(text);
    this.status = status;
  }
}

async function anropa(metod, adress, innehall, huvuden = {}) {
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
  if (svar.status === 204) return null;
  const data = await svar.json().catch(() => null);
  if (!svar.ok) throw new ApiFel(svar.status, data?.fel ?? `Något gick fel (${svar.status})`);
  return data;
}

export const hamta = (adress) => anropa("GET", adress);
export const skicka = (adress, innehall) => anropa("POST", adress, innehall);
export const taBort = (adress) => anropa("DELETE", adress);

/** Visar vad ett kommando skulle göra, utan att spara något. */
export async function provkor(foretagId, command, payload) {
  const svar = await anropa("POST", `/companies/${foretagId}/commands?dry_run=true`, { command, payload });
  return svar.result;
}

/** Utför ett kommando. Samma nyckel vid ett nytt försök gör att inget bokförs två gånger. */
export async function utfor(foretagId, command, payload, nyckel = crypto.randomUUID()) {
  const svar = await anropa("POST", `/companies/${foretagId}/commands`, { command, payload }, { "Idempotency-Key": nyckel });
  return svar.result;
}

export function laddaUpp(foretagId, fil) {
  const data = new FormData();
  data.append("fil", fil);
  return anropa("POST", `/companies/${foretagId}/receipts`, data);
}

// Anrop till Grundboks API. Webbläsaren skickar själv med sessionscookien.

export class ApiFel extends Error {
  constructor(status, text) {
    super(text);
    this.status = status;
  }
}

async function anropa(metod, adress, innehall) {
  let svar;
  try {
    svar = await fetch(`/api/v1${adress}`, {
      method: metod,
      headers: innehall === undefined ? {} : { "Content-Type": "application/json" },
      body: innehall === undefined ? undefined : JSON.stringify(innehall),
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

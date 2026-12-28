import { hamta, skicka, taBort } from "./api.js";
import { el, falt, formular } from "./dom.js";

const RATT_NAMN = {
  las: "Läsa bokföring",
  forslag: "Skapa förslag",
  skriv: "Bokföra och ändra",
};

const STATUS_NAMN = {
  kor: "Kör",
  startar: "Startar",
  avstangd: "Avstängd",
  fel: "Fel",
};

function ratterText(ratter) {
  if (!ratter || ratter.length === 0) return "Inga bokföringsrättigheter";
  return ratter.map((r) => RATT_NAMN[r] || r).join(", ");
}

/** Sida under Företaget: visa, installera, uppdatera, aktivera och stänga av plugin. */
export async function pluginHantering({ foretag, farAdministrera, adress, gaTill }) {
  const [globalInfo, foretagPlugins] = await Promise.all([
    hamta("/plugins"),
    hamta(`/companies/${foretag.id}/plugins`),
  ]);

  const laddaOm = () => gaTill(`${adress}/plugin`);
  const meddelande = el("p", { role: "status" });
  const felruta = el("p", { class: "fel", role: "alert" });

  const ut = [
    el("p", {}, el("a", { href: adress }, "← Företaget")),
    el("h1", {}, "Plugin"),
    meddelande,
    felruta,
  ];

  if (globalInfo.demo) {
    ut.push(el("p", {}, "Plugin är avstängda i demoläget."));
    return ut;
  }

  if (foretagPlugins.length === 0) {
    ut.push(el("p", {}, "Inga plugin är installerade ännu."));
  } else {
    const lista = el("div", { class: "plugin-lista" });
    for (const post of foretagPlugins) {
      const p = post.installerat;
      const proc = post.process;
      const statusText = proc ? (STATUS_NAMN[proc.status] || proc.status) : (post.aktiv ? "Inte startat" : "Avstängd");
      const kort = el("section", { class: "plugin-kort" },
        el("h2", {}, p.titel, " ", el("small", {}, `v${p.version} (${p.officiell ? "officiellt" : "tredjepart"})`)),
        el("p", {}, el("code", {}, p.repo), " · Rättigheter: ", ratterText(p.ratter)),
        el("p", {}, "Status för företaget: ", el("strong", {}, post.aktiv ? "Aktiverat" : "Avstängt"),
          " · Program: ", el("strong", {}, statusText)),
      );

      if (post.kraver_nytt_godkannande) {
        kort.append(el("p", { class: "fel", role: "alert" },
          `Uppdateringen begär fler rättigheter (${ratterText(post.nya_ratter)}) och måste godkännas på nytt av en administratör.`));
      }
      if (proc?.fel) {
        kort.append(el("p", { class: "fel", role: "alert" }, proc.fel));
      }

      const knappar = el("p", { class: "knapprad" });
      if (post.aktiv && !post.kraver_nytt_godkannande) {
        knappar.append(el("a", { href: `#/${foretag.id}/plugin/${p.namn}` }, "Öppna"));
      }
      if (farAdministrera) {
        if (!post.aktiv || post.kraver_nytt_godkannande) {
          knappar.append(el("button", {
            type: "button",
            onclick: async () => {
              felruta.textContent = "";
              try {
                await skicka(`/companies/${foretag.id}/plugins/${p.namn}/activate`);
                laddaOm();
              } catch (e) {
                felruta.textContent = e.message;
              }
            },
          }, post.kraver_nytt_godkannande ? "Godkänn nya rättigheter" : "Aktivera för företaget"));
        } else {
          knappar.append(el("button", {
            type: "button",
            onclick: async () => {
              felruta.textContent = "";
              try {
                await skicka(`/companies/${foretag.id}/plugins/${p.namn}/deactivate`);
                laddaOm();
              } catch (e) {
                felruta.textContent = e.message;
              }
            },
          }, "Stäng av"));
        }
        if (globalInfo.kan_hantera_i_webb) {
          knappar.append(el("button", {
            type: "button",
            onclick: async () => {
              felruta.textContent = "";
              meddelande.textContent = `Uppdaterar ${p.titel}…`;
              try {
                await skicka(`/plugins/${p.namn}/update`);
                laddaOm();
              } catch (e) {
                meddelande.textContent = "";
                felruta.textContent = e.message;
              }
            },
          }, "Uppdatera"));
          knappar.append(el("button", {
            type: "button",
            onclick: async () => {
              if (!confirm(`Ta bort pluginet ${p.titel}? Sparade data behålls i datakatalogen.`)) return;
              felruta.textContent = "";
              try {
                await taBort(`/plugins/${p.namn}`);
                laddaOm();
              } catch (e) {
                felruta.textContent = e.message;
              }
            },
          }, "Ta bort"));
        }
      }
      if (knappar.childNodes.length > 0) kort.append(knappar);
      lista.append(kort);
    }
    ut.push(lista);
  }

  if (globalInfo.kan_hantera_i_webb && farAdministrera) {
    const granskning = el("div", {});
    ut.push(
      el("section", {},
        el("h2", {}, "Installera nytt plugin från GitHub"),
        formular("Granska release", [
          falt("GitHub-projekt", "repo", { required: true, placeholder: "bnegt/grundbok_lon" },
            "Ange ägare/projekt eller fullständig GitHub-adress. Inget laddas ner förrän du bekräftar."),
        ], async (data) => {
          const repo = data.get("repo");
          const info = await skicka("/plugins/preview", { repo });
          const bekrafta = el("input", { type: "checkbox", name: "bekrafta" });
          granskning.replaceChildren(
            el("h3", {}, info.manifest.titel, ` v${info.manifest.version}`),
            el("p", {}, info.officiell ? "Officiellt Grundbok-plugin." : "Tredjepartsplugin (inte från Grundbok)."),
            el("p", {}, "Begärda rättigheter: ", ratterText(info.manifest.ratter)),
            el("p", { class: "fel", role: "alert" }, info.varning),
            !info.officiell && el("p", {}, el("label", {}, bekrafta, " Jag litar på utgivaren och vill installera programmet")),
            el("p", {}, el("button", {
              type: "button",
              onclick: async () => {
                if (!info.officiell && !bekrafta.checked) {
                  felruta.textContent = "Bekräfta att du litar på tredjepartspluginet innan installation.";
                  return;
                }
                felruta.textContent = "";
                meddelande.textContent = `Installerar ${info.manifest.titel}…`;
                try {
                  await skicka("/plugins/install", { repo: info.repo, bekrafta_tredjepart: !info.officiell });
                  laddaOm();
                } catch (e) {
                  meddelande.textContent = "";
                  felruta.textContent = e.message;
                }
              },
            }, "Ladda ner och installera")),
          );
        }),
        granskning,
      ),
    );
  } else if (!globalInfo.kan_hantera_i_webb) {
    ut.push(el("p", {}, "På en server installeras och uppdateras plugin i terminalen med ",
      el("code", {}, "grundbok-server plugin install <ägare/projekt>"), "."));
  }

  return ut;
}

/** Öppnar ett aktivt plugin isolerat i en sandbox-iframe utan allow-same-origin. */
export async function visaPluginSida({ foretag, pluginNamn }) {
  const lista = await hamta(`/companies/${foretag.id}/plugins`);
  const post = lista.find((p) => p.installerat.namn === pluginNamn);
  if (!post || !post.aktiv) {
    return [
      el("h1", {}, "Pluginet är inte aktiverat"),
      el("p", {}, el("a", { href: `#/${foretag.id}/foretag/plugin` }, "Hantera plugin under Företaget")),
    ];
  }
  const titel = post.installerat.titel;
  if (post.kraver_nytt_godkannande) {
    return [
      el("h1", {}, titel),
      el("p", { class: "fel", role: "alert" },
        "Pluginet har uppdaterats och begär fler rättigheter som måste godkännas av en administratör."),
      el("p", {}, el("a", { href: `#/${foretag.id}/foretag/plugin` }, "Gå till plugininställningar")),
    ];
  }
  if (post.process && post.process.status === "fel") {
    return [
      el("h1", {}, titel),
      el("p", { class: "fel", role: "alert" },
        `Pluginet kunde inte starta: ${post.process.fel || "okänt fel"}. Resten av Grundbok fungerar som vanligt.`),
      el("p", {}, el("a", { href: `#/${foretag.id}/foretag/plugin` }, "Visa status under Företaget")),
    ];
  }
  const { biljett } = await skicka(`/companies/${foretag.id}/plugins/${pluginNamn}/session`);
  return [
    el("iframe", {
      class: "plugin-ram",
      title: titel,
      src: `/plugin/${encodeURIComponent(pluginNamn)}/${encodeURIComponent(biljett)}/`,
      sandbox: "allow-scripts allow-forms allow-downloads",
      referrerpolicy: "no-referrer",
    }),
  ];
}

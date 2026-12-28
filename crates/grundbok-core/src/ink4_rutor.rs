//! INK4R: vilken ruta och fältkod varje konto hör till.
//!
//! Konton: BAS kopplingstabell för INK4, `INK4_P1_Intervall-241119.pdf` (BAS 2024), <https://www.bas.se/kontoplaner/sru/>.
//! Rutor, namn och fältkoder: Skatteverkets blankett INK4R-2026P4 (SKV 2004, utgåva 33).
//! Konton som saknas i tabellen får ingen ruta. Lägg inte till dem på en gissning.

use crate::ink2_rutor::{Kod, Ruta};

pub const TILLGANGAR: &[Ruta] = &[
    Ruta {
        ruta: "2.1",
        namn: "Koncessioner, patent, licenser, varumärken, hyresrätter, goodwill och liknande rättigheter",
        kod: Kod::Plus(7201),
        konton: &[(1000, 1087), (1089, 1099)],
    },
    Ruta {
        ruta: "2.2",
        namn: "Pågående förbättringar och förskott avseende immateriella anläggningstillgångar",
        kod: Kod::Plus(7202),
        konton: &[(1088, 1088)],
    },
    Ruta {
        ruta: "2.3",
        namn: "Byggnader och mark",
        kod: Kod::Plus(7214),
        konton: &[(1100, 1119), (1130, 1179), (1190, 1199)],
    },
    Ruta {
        ruta: "2.4",
        namn: "Maskiner, inventarier och övriga materiella anläggningstillgångar",
        kod: Kod::Plus(7215),
        konton: &[(1200, 1279), (1290, 1299)],
    },
    Ruta {
        ruta: "2.5",
        namn: "Förbättringsutgifter på annans fastighet",
        kod: Kod::Plus(7216),
        konton: &[(1120, 1129)],
    },
    Ruta {
        ruta: "2.6",
        namn: "Pågående nyanläggningar och förskott avseende materiella anläggningstillgångar",
        kod: Kod::Plus(7217),
        konton: &[(1180, 1189), (1280, 1289)],
    },
    Ruta {
        ruta: "2.7",
        namn: "Andelar i koncernföretag, intresseföretag, gemensamt styrda företag och övriga företag som det finns ett ägarintresse i",
        kod: Kod::Plus(7236),
        konton: &[(1310, 1319), (1330, 1339)],
    },
    Ruta {
        ruta: "2.8",
        namn: "Fordringar hos koncernföretag, intresseföretag, gemensamt styrda företag och övriga företag som det finns ett ägarintresse i",
        kod: Kod::Plus(7232),
        konton: &[(1320, 1329), (1340, 1349)],
    },
    Ruta {
        ruta: "2.9",
        namn: "Lån till delägare eller närstående",
        kod: Kod::Plus(7234),
        konton: &[(1360, 1369)],
    },
    Ruta {
        ruta: "2.10",
        namn: "Andra finansiella anläggningstillgångar",
        kod: Kod::Plus(7237),
        konton: &[(1350, 1359), (1370, 1389)],
    },
    Ruta {
        ruta: "2.11",
        namn: "Varulager",
        kod: Kod::Plus(7247),
        konton: &[(1400, 1469), (1490, 1499)],
    },
    Ruta {
        ruta: "2.12",
        namn: "Pågående arbeten för annans räkning (tillgång)",
        kod: Kod::Plus(7245),
        konton: &[(1470, 1479)],
    },
    Ruta {
        ruta: "2.13",
        namn: "Förskott till leverantörer",
        kod: Kod::Plus(7246),
        konton: &[(1480, 1489)],
    },
    Ruta {
        ruta: "2.14",
        namn: "Kundfordringar",
        kod: Kod::Plus(7253),
        konton: &[(1500, 1559), (1580, 1599)],
    },
    Ruta {
        ruta: "2.15",
        namn: "Övriga fordringar",
        kod: Kod::Plus(7264),
        konton: &[(1560, 1579), (1600, 1699)],
    },
    Ruta {
        ruta: "2.16",
        namn: "Förutbetalda kostnader och upplupna intäkter",
        kod: Kod::Plus(7263),
        konton: &[(1700, 1799)],
    },
    Ruta {
        ruta: "2.17",
        namn: "Kortfristiga placeringar",
        kod: Kod::Plus(7272),
        konton: &[(1800, 1899)],
    },
    Ruta {
        ruta: "2.18",
        namn: "Kassa, bank och redovisningsmedel",
        kod: Kod::Plus(7281),
        konton: &[(1900, 1999)],
    },
];

/// Ruta 2.19–2.22 förklarar hur kapitalet i 2.23 har ändrats och räknas i [`crate::ink4`].
pub const KAPITAL_OCH_SKULDER: &[Ruta] = &[
    Ruta {
        ruta: "2.23",
        namn: "Utgående kapital",
        kod: Kod::Plus(7314),
        konton: &[(2010, 2013), (2016, 2023), (2026, 2033), (2036, 2043), (2046, 2049)],
    },
    Ruta {
        ruta: "2.24",
        namn: "Ackumulerade överavskrivningar",
        kod: Kod::Plus(7322),
        konton: &[(2150, 2159)],
    },
    Ruta {
        ruta: "2.25",
        namn: "Övriga obeskattade reserver",
        kod: Kod::Plus(7323),
        konton: &[(2100, 2149), (2160, 2199)],
    },
    Ruta {
        ruta: "2.26",
        namn: "Avsättningar för pensioner och liknande förpliktelser enligt lagen (1967:531) om tryggande av pensionsförpliktelser m.m.",
        kod: Kod::Plus(7331),
        konton: &[(2210, 2219)],
    },
    Ruta {
        ruta: "2.27",
        namn: "Övriga avsättningar för pensioner och liknande förpliktelser",
        kod: Kod::Plus(7332),
        konton: &[(2230, 2239)],
    },
    Ruta {
        ruta: "2.28",
        namn: "Övriga avsättningar",
        kod: Kod::Plus(7333),
        konton: &[(2220, 2229), (2240, 2299)],
    },
    Ruta {
        ruta: "2.29",
        namn: "Skulder till koncernföretag, intresseföretag, gemensamt styrda företag och övriga företag som det finns ett ägarintresse i",
        kod: Kod::Plus(7353),
        konton: &[(2360, 2379)],
    },
    Ruta {
        ruta: "2.30",
        namn: "Övriga långfristiga skulder",
        kod: Kod::Plus(7355),
        konton: &[(2300, 2359), (2380, 2399)],
    },
    Ruta {
        ruta: "2.31",
        namn: "Förskott från kunder",
        kod: Kod::Plus(7362),
        konton: &[(2420, 2429)],
    },
    Ruta {
        ruta: "2.32",
        namn: "Pågående arbeten för annans räkning (skuld)",
        kod: Kod::Plus(7363),
        konton: &[(2430, 2439)],
    },
    Ruta {
        ruta: "2.33",
        namn: "Leverantörsskulder",
        kod: Kod::Plus(7365),
        konton: &[(2440, 2449)],
    },
    Ruta {
        ruta: "2.34",
        namn: "Skatteskulder",
        kod: Kod::Plus(7368),
        konton: &[(2500, 2599)],
    },
    Ruta {
        ruta: "2.35",
        namn: "Övriga skulder",
        kod: Kod::Plus(7371),
        konton: &[(2410, 2419), (2450, 2499), (2600, 2899)],
    },
    Ruta {
        ruta: "2.36",
        namn: "Upplupna kostnader och förutbetalda intäkter",
        kod: Kod::Plus(7370),
        konton: &[(2900, 2999)],
    },
];

pub const RESULTAT: &[Ruta] = &[
    Ruta {
        ruta: "3.1",
        namn: "Nettoomsättning",
        kod: Kod::Plus(7410),
        konton: &[(3000, 3799)],
    },
    Ruta {
        ruta: "3.2",
        namn: "Förändring av lager av produkter i arbete, färdiga varor och pågående arbete för annans räkning",
        kod: Kod::Bada(7411, 7510),
        konton: &[(4900, 4909), (4930, 4959), (4970, 4979), (4990, 4999)],
    },
    Ruta {
        ruta: "3.3",
        namn: "Aktiverat arbete för egen räkning",
        kod: Kod::Plus(7412),
        konton: &[(3800, 3899)],
    },
    Ruta {
        ruta: "3.4",
        namn: "Övriga rörelseintäkter",
        kod: Kod::Plus(7413),
        konton: &[(3900, 3999)],
    },
    Ruta {
        ruta: "3.5",
        namn: "Råvaror och förnödenheter",
        kod: Kod::Minus(7511),
        konton: &[(4910, 4920)],
    },
    Ruta {
        ruta: "3.6",
        namn: "Handelsvaror",
        kod: Kod::Minus(7512),
        konton: &[(4000, 4799), (4960, 4969), (4980, 4989)],
    },
    Ruta {
        ruta: "3.7",
        namn: "Övriga externa kostnader",
        kod: Kod::Minus(7513),
        konton: &[(5000, 6999)],
    },
    Ruta {
        ruta: "3.8",
        namn: "Personalkostnader",
        kod: Kod::Minus(7514),
        konton: &[(7000, 7699)],
    },
    Ruta {
        ruta: "3.9",
        namn: "Av- och nedskrivningar av materiella och immateriella anläggningstillgångar",
        kod: Kod::Minus(7515),
        konton: &[(7700, 7739), (7750, 7789), (7800, 7899)],
    },
    Ruta {
        ruta: "3.10",
        namn: "Övriga rörelsekostnader",
        kod: Kod::Minus(7535),
        konton: &[(7740, 7749), (7790, 7799), (7900, 7999)],
    },
    Ruta {
        ruta: "3.11",
        namn: "Resultat från andelar i koncernföretag",
        kod: Kod::Bada(7414, 7518),
        konton: &[(8000, 8069), (8090, 8099)],
    },
    Ruta {
        ruta: "3.12",
        namn: "Resultat från andelar i intresseföretag, gemensamt styrda företag och övriga företag som det finns ett ägarintresse i",
        kod: Kod::Bada(7415, 7519),
        konton: &[(8100, 8169), (8190, 8199)],
    },
    Ruta {
        ruta: "3.13",
        namn: "Resultat från övriga finansiella anläggningstillgångar",
        kod: Kod::Bada(7416, 7520),
        konton: &[(8200, 8269), (8290, 8299)],
    },
    Ruta {
        ruta: "3.14",
        namn: "Övriga ränteintäkter och liknande resultatposter",
        kod: Kod::Plus(7417),
        konton: &[(8300, 8369), (8390, 8399)],
    },
    Ruta {
        ruta: "3.15",
        namn: "Nedskrivningar av finansiella anläggningstillgångar och kortfristiga placeringar",
        kod: Kod::Minus(7521),
        konton: &[(8070, 8089), (8170, 8189), (8270, 8289), (8370, 8389)],
    },
    Ruta {
        ruta: "3.16",
        namn: "Räntekostnader och liknande resultatposter",
        kod: Kod::Minus(7522),
        konton: &[(8400, 8499)],
    },
    Ruta {
        ruta: "3.17",
        namn: "Bokslutsdispositioner",
        kod: Kod::Bada(7427, 7537),
        konton: &[(8800, 8899)],
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ink2_rutor::hitta;

    #[test]
    fn varje_konto_har_hogst_en_ruta() {
        for (tabell, konton) in [(TILLGANGAR, 1000..=1999), (KAPITAL_OCH_SKULDER, 2000..=2999), (RESULTAT, 3000..=8989)] {
            let intervall: Vec<_> = tabell.iter().flat_map(|r| r.konton).collect();
            assert!(intervall.iter().all(|(a, b)| a <= b && konton.contains(a) && konton.contains(b)));
            for k in konton {
                assert!(intervall.iter().filter(|(a, b)| (*a..=*b).contains(&k)).count() <= 1, "{k}");
            }
        }
    }

    #[test]
    fn rutorna_foljer_blankettens_ordning_utan_luckor() {
        let nummer = |t: &[Ruta]| -> Vec<u16> { t.iter().map(|r| r.ruta[2..].parse().unwrap()).collect() };
        assert_eq!(nummer(TILLGANGAR), (1..=18).collect::<Vec<_>>());
        assert_eq!(nummer(KAPITAL_OCH_SKULDER), (23..=36).collect::<Vec<_>>());
        assert_eq!(nummer(RESULTAT), (1..=17).collect::<Vec<_>>());
    }

    #[test]
    fn granserna_foljer_bas() {
        type Prov = (&'static [Ruta], &'static [(u16, &'static str)]);
        let prov: &[Prov] = &[
            (TILLGANGAR, &[
                (1087, "2.1"), (1088, "2.2"), (1089, "2.1"), (1119, "2.3"), (1120, "2.5"), (1130, "2.3"), (1180, "2.6"),
                (1190, "2.3"), (1279, "2.4"), (1280, "2.6"), (1290, "2.4"), (1309, ""), (1310, "2.7"), (1320, "2.8"),
                (1330, "2.7"), (1340, "2.8"), (1350, "2.10"), (1360, "2.9"), (1370, "2.10"), (1389, "2.10"), (1390, ""),
                (1469, "2.11"), (1470, "2.12"), (1480, "2.13"), (1490, "2.11"), (1510, "2.14"), (1560, "2.15"),
                (1579, "2.15"), (1580, "2.14"), (1630, "2.15"), (1790, "2.16"), (1810, "2.17"), (1930, "2.18"),
            ]),
            (KAPITAL_OCH_SKULDER, &[
                (2010, "2.23"), (2013, "2.23"), (2014, ""), (2019, "2.23"), (2049, "2.23"), (2050, ""), (2081, ""),
                (2149, "2.25"), (2150, "2.24"), (2160, "2.25"), (2210, "2.26"), (2220, "2.28"), (2230, "2.27"),
                (2240, "2.28"), (2359, "2.30"), (2360, "2.29"), (2379, "2.29"), (2380, "2.30"), (2400, ""), (2410, "2.35"),
                (2420, "2.31"), (2430, "2.32"), (2440, "2.33"), (2450, "2.35"), (2510, "2.34"), (2650, "2.35"),
                (2893, "2.35"), (2990, "2.36"),
            ]),
            (RESULTAT, &[
                (3799, "3.1"), (3800, "3.3"), (3970, "3.4"), (4010, "3.6"), (4800, ""), (4909, "3.2"), (4920, "3.5"),
                (4921, ""), (4930, "3.2"), (4960, "3.6"), (4970, "3.2"), (4980, "3.6"), (4990, "3.2"), (6999, "3.7"),
                (7690, "3.8"), (7739, "3.9"), (7740, "3.10"), (7750, "3.9"), (7790, "3.10"), (7832, "3.9"), (7960, "3.10"),
                (8069, "3.11"), (8070, "3.15"), (8090, "3.11"), (8110, "3.12"), (8170, "3.15"), (8210, "3.13"),
                (8310, "3.14"), (8370, "3.15"), (8390, "3.14"), (8410, "3.16"), (8500, ""), (8850, "3.17"), (8910, ""),
            ]),
        ];
        for (tabell, konton) in prov {
            for (konto, ruta) in *konton {
                assert_eq!(hitta(tabell, *konto, 100).map_or("", |i| tabell[i].ruta), *ruta, "{konto}");
            }
        }
    }
}

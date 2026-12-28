//! INK2R: vilken ruta och fältkod varje konto hör till.
//!
//! Konton: BAS kopplingstabell för INK2, `INK2_P1_intervall-241119.pdf` (BAS 2023), <https://www.bas.se/kontoplaner/sru/>.
//! Rutor, namn och fältkoder: Skatteverkets blankett INK2R-2026P4 (SKV 2002, utgåva 34).
//! Konton som saknas i tabellen får ingen ruta. Lägg inte till dem på en gissning.

/// Skatteverkets fältkod och hur beloppet räknas in i summan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kod {
    /// Tillgång, skuld eller intäkt
    Plus(u16),
    /// Kostnad: skrivs utan minus på blanketten men dras av
    Minus(u16),
    /// Fältkod när beloppet är plus, och när det är minus
    Bada(u16, u16),
}

pub struct Ruta {
    pub ruta: &'static str,
    pub namn: &'static str,
    pub kod: Kod,
    pub konton: &'static [(u16, u16)],
}

impl Ruta {
    fn har(&self, konto: u16) -> bool {
        self.konton.iter().any(|&(a, b)| (a..=b).contains(&konto))
    }
}

/// Konto som hör till en avsättning eller en återföring beroende på tecknet.
const PERIODISERINGSFOND: u16 = 8810;

/// Raden i `tabell` för ett konto. `ore` är beloppet i bokföringen, där minus är kredit.
pub fn hitta(tabell: &[Ruta], konto: u16, ore: i64) -> Option<usize> {
    let konto = match konto {
        PERIODISERINGSFOND if ore < 0 => 8819,
        PERIODISERINGSFOND => 8811,
        k => k,
    };
    tabell.iter().position(|r| r.har(konto))
}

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
        namn: "Andelar i koncernföretag",
        kod: Kod::Plus(7230),
        konton: &[(1310, 1319)],
    },
    Ruta {
        ruta: "2.8",
        namn: "Andelar i intresseföretag och gemensamt styrda företag",
        kod: Kod::Plus(7231),
        konton: &[(1330, 1335), (1338, 1339)],
    },
    Ruta {
        ruta: "2.9",
        namn: "Ägarintressen i övriga företag och andra långfristiga värdepappersinnehav",
        kod: Kod::Plus(7233),
        konton: &[(1336, 1337), (1350, 1359)],
    },
    Ruta {
        ruta: "2.10",
        namn: "Fordringar hos koncern-, intresse- och gemensamt styrda företag (långfristiga)",
        kod: Kod::Plus(7232),
        konton: &[(1320, 1329), (1340, 1345), (1348, 1349)],
    },
    Ruta {
        ruta: "2.11",
        namn: "Lån till delägare eller närstående",
        kod: Kod::Plus(7234),
        konton: &[(1360, 1369)],
    },
    Ruta {
        ruta: "2.12",
        namn: "Fordringar hos övriga företag som det finns ett ägarintresse i och andra långfristiga fordringar",
        kod: Kod::Plus(7235),
        konton: &[(1346, 1347), (1370, 1389)],
    },
    Ruta {
        ruta: "2.13",
        namn: "Råvaror och förnödenheter",
        kod: Kod::Plus(7241),
        konton: &[(1410, 1429)],
    },
    Ruta {
        ruta: "2.14",
        namn: "Varor under tillverkning",
        kod: Kod::Plus(7242),
        konton: &[(1440, 1449)],
    },
    Ruta {
        ruta: "2.15",
        namn: "Färdiga varor och handelsvaror",
        kod: Kod::Plus(7243),
        konton: &[(1450, 1469)],
    },
    Ruta {
        ruta: "2.16",
        namn: "Övriga lagertillgångar",
        kod: Kod::Plus(7244),
        konton: &[(1490, 1499)],
    },
    Ruta {
        ruta: "2.17",
        namn: "Pågående arbeten för annans räkning (tillgång)",
        kod: Kod::Plus(7245),
        konton: &[(1470, 1479)],
    },
    Ruta {
        ruta: "2.18",
        namn: "Förskott till leverantörer",
        kod: Kod::Plus(7246),
        konton: &[(1480, 1489)],
    },
    Ruta {
        ruta: "2.19",
        namn: "Kundfordringar",
        kod: Kod::Plus(7251),
        konton: &[(1510, 1559), (1580, 1589)],
    },
    Ruta {
        ruta: "2.20",
        namn: "Fordringar hos koncern-, intresse- och gemensamt styrda företag (kortfristiga)",
        kod: Kod::Plus(7252),
        konton: &[(1560, 1572), (1574, 1579), (1660, 1669), (1671, 1672), (1674, 1679)],
    },
    Ruta {
        ruta: "2.21",
        namn: "Fordringar hos övriga företag som det finns ett ägarintresse i och övriga fordringar",
        kod: Kod::Plus(7261),
        konton: &[(1573, 1573), (1610, 1619), (1630, 1659), (1673, 1673), (1680, 1699)],
    },
    Ruta {
        ruta: "2.22",
        namn: "Upparbetad men ej fakturerad intäkt",
        kod: Kod::Plus(7262),
        konton: &[(1620, 1629)],
    },
    Ruta {
        ruta: "2.23",
        namn: "Förutbetalda kostnader och upplupna intäkter",
        kod: Kod::Plus(7263),
        konton: &[(1700, 1799)],
    },
    Ruta {
        ruta: "2.24",
        namn: "Andelar i koncernföretag (kortfristiga)",
        kod: Kod::Plus(7270),
        konton: &[(1860, 1869)],
    },
    Ruta {
        ruta: "2.25",
        namn: "Övriga kortfristiga placeringar",
        kod: Kod::Plus(7271),
        konton: &[(1800, 1859), (1870, 1899)],
    },
    Ruta {
        ruta: "2.26",
        namn: "Kassa, bank och redovisningsmedel",
        kod: Kod::Plus(7281),
        konton: &[(1900, 1999)],
    },
];

pub const EGET_KAPITAL_OCH_SKULDER: &[Ruta] = &[
    Ruta {
        ruta: "2.27",
        namn: "Bundet eget kapital",
        kod: Kod::Plus(7301),
        konton: &[(2080, 2089)],
    },
    Ruta {
        ruta: "2.28",
        namn: "Fritt eget kapital",
        kod: Kod::Plus(7302),
        konton: &[(2090, 2099)],
    },
    Ruta {
        ruta: "2.29",
        namn: "Periodiseringsfonder",
        kod: Kod::Plus(7321),
        konton: &[(2110, 2139)],
    },
    Ruta {
        ruta: "2.30",
        namn: "Ackumulerade överavskrivningar",
        kod: Kod::Plus(7322),
        konton: &[(2150, 2159)],
    },
    Ruta {
        ruta: "2.31",
        namn: "Övriga obeskattade reserver",
        kod: Kod::Plus(7323),
        konton: &[(2160, 2199)],
    },
    Ruta {
        ruta: "2.32",
        namn: "Avsättningar för pensioner och liknande förpliktelser enligt lagen (1967:531) om tryggande av pensionsutfästelse m.m.",
        kod: Kod::Plus(7331),
        konton: &[(2210, 2219)],
    },
    Ruta {
        ruta: "2.33",
        namn: "Övriga avsättningar för pensioner och liknande förpliktelser",
        kod: Kod::Plus(7332),
        konton: &[(2230, 2239)],
    },
    Ruta {
        ruta: "2.34",
        namn: "Övriga avsättningar",
        kod: Kod::Plus(7333),
        konton: &[(2220, 2229), (2240, 2299)],
    },
    Ruta {
        ruta: "2.35",
        namn: "Obligationslån",
        kod: Kod::Plus(7350),
        konton: &[(2310, 2329)],
    },
    Ruta {
        ruta: "2.36",
        namn: "Kontokredit (långfristig)",
        kod: Kod::Plus(7351),
        konton: &[(2330, 2339)],
    },
    Ruta {
        ruta: "2.37",
        namn: "Övriga skulder till kreditinstitut (långfristiga)",
        kod: Kod::Plus(7352),
        konton: &[(2340, 2359)],
    },
    Ruta {
        ruta: "2.38",
        namn: "Skulder till koncern-, intresse- och gemensamt styrda företag (långfristiga)",
        kod: Kod::Plus(7353),
        konton: &[(2360, 2372), (2374, 2379)],
    },
    Ruta {
        ruta: "2.39",
        namn: "Skulder till övriga företag som det finns ett ägarintresse i och övriga skulder (långfristiga)",
        kod: Kod::Plus(7354),
        konton: &[(2373, 2373), (2380, 2399)],
    },
    Ruta {
        ruta: "2.40",
        namn: "Kontokredit (kortfristig)",
        kod: Kod::Plus(7360),
        konton: &[(2480, 2489)],
    },
    Ruta {
        ruta: "2.41",
        namn: "Övriga skulder till kreditinstitut (kortfristiga)",
        kod: Kod::Plus(7361),
        konton: &[(2410, 2419)],
    },
    Ruta {
        ruta: "2.42",
        namn: "Förskott från kunder",
        kod: Kod::Plus(7362),
        konton: &[(2420, 2429)],
    },
    Ruta {
        ruta: "2.43",
        namn: "Pågående arbeten för annans räkning (skuld)",
        kod: Kod::Plus(7363),
        konton: &[(2430, 2439)],
    },
    Ruta {
        ruta: "2.44",
        namn: "Fakturerad men ej upparbetad intäkt",
        kod: Kod::Plus(7364),
        konton: &[(2450, 2459)],
    },
    Ruta {
        ruta: "2.45",
        namn: "Leverantörsskulder",
        kod: Kod::Plus(7365),
        konton: &[(2440, 2449)],
    },
    Ruta {
        ruta: "2.46",
        namn: "Växelskulder",
        kod: Kod::Plus(7366),
        konton: &[(2492, 2492)],
    },
    Ruta {
        ruta: "2.47",
        namn: "Skulder till koncern-, intresse- och gemensamt styrda företag (kortfristiga)",
        kod: Kod::Plus(7367),
        konton: &[(2460, 2472), (2474, 2479), (2874, 2879)],
    },
    Ruta {
        ruta: "2.48",
        namn: "Skulder till övriga företag som det finns ett ägarintresse i och övriga skulder (kortfristiga)",
        kod: Kod::Plus(7369),
        konton: &[(2490, 2491), (2493, 2499), (2600, 2859), (2880, 2899)],
    },
    Ruta {
        ruta: "2.49",
        namn: "Skatteskulder",
        kod: Kod::Plus(7368),
        konton: &[(2500, 2599)],
    },
    Ruta {
        ruta: "2.50",
        namn: "Upplupna kostnader och förutbetalda intäkter",
        kod: Kod::Plus(7370),
        konton: &[(2900, 2999)],
    },
];

/// 4000–4799 hör enligt BAS till både 3.5 och 3.6. Här står de som handelsvaror, men
/// företaget kan välja (`ink2_blankett::VARUINKOP`).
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
        namn: "Nedskrivningar av omsättningstillgångar utöver normala nedskrivningar",
        kod: Kod::Minus(7516),
        konton: &[(7740, 7749), (7790, 7799)],
    },
    Ruta {
        ruta: "3.11",
        namn: "Övriga rörelsekostnader",
        kod: Kod::Minus(7517),
        konton: &[(7900, 7999)],
    },
    Ruta {
        ruta: "3.12",
        namn: "Resultat från andelar i koncernföretag",
        kod: Kod::Bada(7414, 7518),
        konton: &[(8000, 8069), (8090, 8099)],
    },
    Ruta {
        ruta: "3.13",
        namn: "Resultat från andelar i intresseföretag och gemensamt styrda företag",
        kod: Kod::Bada(7415, 7519),
        konton: &[(8100, 8112), (8114, 8117), (8119, 8122), (8124, 8132), (8134, 8169), (8190, 8199)],
    },
    Ruta {
        ruta: "3.14",
        namn: "Resultat från övriga företag som det finns ett ägarintresse i",
        kod: Kod::Bada(7423, 7530),
        konton: &[(8113, 8113), (8118, 8118), (8123, 8123), (8133, 8133)],
    },
    Ruta {
        ruta: "3.15",
        namn: "Resultat från övriga finansiella anläggningstillgångar",
        kod: Kod::Bada(7416, 7520),
        konton: &[(8200, 8269), (8290, 8299)],
    },
    Ruta {
        ruta: "3.16",
        namn: "Övriga ränteintäkter och liknande resultatposter",
        kod: Kod::Plus(7417),
        konton: &[(8300, 8369), (8390, 8399)],
    },
    Ruta {
        ruta: "3.17",
        namn: "Nedskrivningar av finansiella anläggningstillgångar och kortfristiga placeringar",
        kod: Kod::Minus(7521),
        konton: &[(8070, 8089), (8170, 8189), (8270, 8289), (8370, 8389)],
    },
    Ruta {
        ruta: "3.18",
        namn: "Räntekostnader och liknande resultatposter",
        kod: Kod::Minus(7522),
        konton: &[(8400, 8499)],
    },
    Ruta {
        ruta: "3.19",
        namn: "Lämnade koncernbidrag",
        kod: Kod::Minus(7524),
        konton: &[(8830, 8839)],
    },
    Ruta {
        ruta: "3.20",
        namn: "Mottagna koncernbidrag",
        kod: Kod::Plus(7419),
        konton: &[(8820, 8829)],
    },
    Ruta {
        ruta: "3.21",
        namn: "Återföring av periodiseringsfond",
        kod: Kod::Plus(7420),
        konton: &[(8819, 8819)],
    },
    Ruta {
        ruta: "3.22",
        namn: "Avsättning till periodiseringsfond",
        kod: Kod::Minus(7525),
        konton: &[(8811, 8811)],
    },
    Ruta {
        ruta: "3.23",
        namn: "Förändring av överavskrivningar",
        kod: Kod::Bada(7421, 7526),
        konton: &[(8850, 8859)],
    },
    Ruta {
        ruta: "3.24",
        namn: "Övriga bokslutsdispositioner",
        kod: Kod::Bada(7422, 7527),
        konton: &[(8840, 8849), (8860, 8899)],
    },
    Ruta {
        ruta: "3.25",
        namn: "Skatt på årets resultat",
        kod: Kod::Minus(7528),
        konton: &[(8900, 8989)],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn rutan(tabell: &[Ruta], konto: u16) -> Option<&'static str> {
        hitta(tabell, konto, 100).map(|i| tabell[i].ruta)
    }

    #[test]
    fn varje_konto_har_hogst_en_ruta() {
        for (tabell, konton) in [(TILLGANGAR, 1000..=1999), (EGET_KAPITAL_OCH_SKULDER, 2000..=2999), (RESULTAT, 3000..=8989)] {
            for r in tabell {
                for &(a, b) in r.konton {
                    assert!(a <= b && konton.contains(&a) && konton.contains(&b), "{} {a}-{b}", r.ruta);
                }
            }
            for k in konton {
                assert!(tabell.iter().filter(|r| r.har(k)).count() <= 1, "{k}");
            }
        }
    }

    #[test]
    fn rutorna_foljer_blankettens_ordning_utan_luckor() {
        let nummer = |t: &[Ruta]| -> Vec<u16> { t.iter().map(|r| r.ruta[2..].parse().unwrap()).collect() };
        assert_eq!([nummer(TILLGANGAR), nummer(EGET_KAPITAL_OCH_SKULDER)].concat(), (1..=50).collect::<Vec<_>>());
        assert_eq!(nummer(RESULTAT), (1..=25).collect::<Vec<_>>());
    }

    #[test]
    fn granserna_foljer_bas() {
        for (konto, ruta) in [
            (1087, Some("2.1")), (1088, Some("2.2")), (1089, Some("2.1")), (1119, Some("2.3")), (1120, Some("2.5")),
            (1130, Some("2.3")), (1180, Some("2.6")), (1279, Some("2.4")), (1280, Some("2.6")), (1335, Some("2.8")),
            (1336, Some("2.9")), (1338, Some("2.8")), (1345, Some("2.10")), (1346, Some("2.12")), (1348, Some("2.10")),
            (1430, None), (1460, Some("2.15")), (1510, Some("2.19")), (1572, Some("2.20")), (1573, Some("2.21")),
            (1574, Some("2.20")), (1590, None), (1620, Some("2.22")), (1630, Some("2.21")), (1670, None),
            (1673, Some("2.21")), (1790, Some("2.23")), (1860, Some("2.24")), (1870, Some("2.25")), (1930, Some("2.26")),
        ] {
            assert_eq!(rutan(TILLGANGAR, konto), ruta, "{konto}");
        }
        for (konto, ruta) in [
            (2019, None), (2081, Some("2.27")), (2099, Some("2.28")), (2139, Some("2.29")), (2140, None),
            (2150, Some("2.30")), (2210, Some("2.32")), (2220, Some("2.34")), (2230, Some("2.33")), (2240, Some("2.34")),
            (2350, Some("2.37")), (2372, Some("2.38")), (2373, Some("2.39")), (2374, Some("2.38")), (2393, Some("2.39")),
            (2440, Some("2.45")), (2473, None), (2491, Some("2.48")), (2492, Some("2.46")), (2493, Some("2.48")),
            (2510, Some("2.49")), (2650, Some("2.48")), (2860, None), (2874, Some("2.47")), (2893, Some("2.48")),
            (2990, Some("2.50")),
        ] {
            assert_eq!(rutan(EGET_KAPITAL_OCH_SKULDER, konto), ruta, "{konto}");
        }
        for (konto, ruta) in [
            (3799, Some("3.1")), (3800, Some("3.3")), (3900, Some("3.4")), (4010, Some("3.6")), (4800, None),
            (4909, Some("3.2")), (4920, Some("3.5")), (4921, None), (4960, Some("3.6")), (6999, Some("3.7")),
            (7690, Some("3.8")), (7739, Some("3.9")), (7740, Some("3.10")), (7790, Some("3.10")), (7960, Some("3.11")),
            (8069, Some("3.12")), (8070, Some("3.17")), (8112, Some("3.13")), (8113, Some("3.14")), (8210, Some("3.15")),
            (8310, Some("3.16")), (8370, Some("3.17")), (8390, Some("3.16")), (8410, Some("3.18")), (8500, None),
            (8811, Some("3.22")), (8819, Some("3.21")), (8820, Some("3.20")), (8830, Some("3.19")), (8850, Some("3.23")),
            (8860, Some("3.24")), (8910, Some("3.25")),
        ] {
            assert_eq!(rutan(RESULTAT, konto), ruta, "{konto}");
        }
    }

    #[test]
    fn konto_8810_foljer_tecknet() {
        assert_eq!(RESULTAT[hitta(RESULTAT, 8810, 100).unwrap()].ruta, "3.22");
        assert_eq!(RESULTAT[hitta(RESULTAT, 8810, -100).unwrap()].ruta, "3.21");
    }
}

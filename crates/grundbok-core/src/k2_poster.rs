//! K2:s resultat- och balansräkning för aktiebolag: rubriker, poster, summeringsrader och vilka konton som hör till varje post.
//!
//! Uppställning: BFNAR 2016:10 punkt 4.4, 4.7 och 4.10–4.12. Lydelsen enligt BFNAR 2025:2 gäller räkenskapsår som
//! börjar efter 2025-12-31. För år från 2024-07-01 gäller vägledningen uppdaterad 2024-12-13.
//! Konton: BAS 2023. Ett konto som K2 inte har någon post för saknas här, och då går årsredovisningen inte att
//! upprätta. Det gäller till exempel egna utvecklingsutgifter (1010), uppskjuten skatt (1370 och 2240) och
//! konvertibler (2320). Lägg inte till konton på en gissning.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Omfang {
    /// Posterna sedan närmaste underrubrik
    Grupp,
    /// Posterna sedan närmaste rubrik
    Rubrik,
    /// Alla poster hittills
    Allt,
}

#[derive(Debug, Clone, Copy)]
pub enum Del {
    Rubrik(&'static str),
    Underrubrik(&'static str),
    /// Id, namn och konton
    Post(&'static str, &'static str, &'static [(u16, u16)]),
    Summa(&'static str, Omfang),
}

use Del::{Post, Rubrik, Summa, Underrubrik};

pub const NETTOOMSATTNING: &str = "nettoomsattning";
pub const PERSONALKOSTNADER: &str = "personalkostnader";
pub const RAVAROR: &str = "ravaror";
pub const HANDELSVAROR: &str = "handelsvaror";
pub const FRI_OVERKURSFOND: &str = "fri_overkursfond";
pub const BALANSERAT: &str = "balanserat_resultat";
pub const ARETS_RESULTAT: &str = "arets_resultat";
pub const AKTIEKAPITAL: &str = "aktiekapital";
pub const EFTER_FINANSIELLA: &str = "Resultat efter finansiella poster";

/// Har posten i tabellen kontot?
pub fn hitta(tabell: &[Del], konto: u16) -> Option<&'static str> {
    tabell.iter().find_map(|d| match d {
        Post(id, _, konton) if konton.iter().any(|&(a, b)| (a..=b).contains(&konto)) => Some(*id),
        _ => None,
    })
}

/// Punkt 4.4. Varuinköp på 4000–4799 läggs i råvaror eller handelsvaror efter företagets val och finns inte här.
pub const RESULTAT: &[Del] = &[
    Underrubrik("Rörelseintäkter, lagerförändringar m.m."),
    Post(NETTOOMSATTNING, "Nettoomsättning", &[(3000, 3799)]),
    Post(
        "lagerforandring",
        "Förändring av lager av produkter i arbete, färdiga varor och pågående arbete för annans räkning",
        &[(4900, 4909), (4930, 4959), (4970, 4979), (4990, 4999)],
    ),
    Post("aktiverat_arbete", "Aktiverat arbete för egen räkning", &[(3800, 3899)]),
    Post("ovriga_rorelseintakter", "Övriga rörelseintäkter", &[(3900, 3999)]),
    Summa("Summa rörelseintäkter, lagerförändringar m.m.", Omfang::Grupp),
    Underrubrik("Rörelsekostnader"),
    Post(RAVAROR, "Råvaror och förnödenheter", &[(4910, 4929)]),
    Post(HANDELSVAROR, "Handelsvaror", &[(4960, 4969), (4980, 4989)]),
    Post("ovriga_externa", "Övriga externa kostnader", &[(5000, 6999)]),
    Post(PERSONALKOSTNADER, "Personalkostnader", &[(7000, 7699)]),
    Post(
        "avskrivningar",
        "Av- och nedskrivningar av materiella och immateriella anläggningstillgångar",
        &[(7700, 7739), (7750, 7789), (7800, 7899)],
    ),
    Post(
        "nedskrivning_omsattning",
        "Nedskrivningar av omsättningstillgångar utöver normala nedskrivningar",
        &[(7740, 7749), (7790, 7799)],
    ),
    Post("ovriga_rorelsekostnader", "Övriga rörelsekostnader", &[(7900, 7999)]),
    Summa("Summa rörelsekostnader", Omfang::Grupp),
    Summa("Rörelseresultat", Omfang::Allt),
    Underrubrik("Finansiella poster"),
    Post("resultat_koncern", "Resultat från andelar i koncernföretag", &[(8000, 8069), (8090, 8099)]),
    Post(
        "resultat_intresse",
        "Resultat från andelar i intresseföretag och gemensamt styrda företag",
        &[(8100, 8112), (8114, 8117), (8119, 8122), (8124, 8132), (8134, 8169), (8190, 8199)],
    ),
    Post(
        "resultat_agarintresse",
        "Resultat från övriga företag som det finns ett ägarintresse i",
        &[(8113, 8113), (8118, 8118), (8123, 8123), (8133, 8133)],
    ),
    Post(
        "resultat_finansiella_anlaggning",
        "Resultat från övriga finansiella anläggningstillgångar",
        &[(8200, 8269), (8290, 8299)],
    ),
    Post("ranteintakter", "Övriga ränteintäkter och liknande resultatposter", &[(8300, 8369), (8390, 8399)]),
    Post(
        "nedskrivning_finansiella",
        "Nedskrivningar av finansiella anläggningstillgångar och kortfristiga placeringar",
        &[(8070, 8089), (8170, 8189), (8270, 8289), (8370, 8389)],
    ),
    Post("rantekostnader", "Räntekostnader och liknande resultatposter", &[(8400, 8499)]),
    Summa("Summa finansiella poster", Omfang::Grupp),
    Summa(EFTER_FINANSIELLA, Omfang::Allt),
    Underrubrik("Bokslutsdispositioner"),
    Post("erhallna_koncernbidrag", "Erhållna koncernbidrag", &[(8820, 8829)]),
    Post("lamnade_koncernbidrag", "Lämnade koncernbidrag", &[(8830, 8839)]),
    Post("andring_periodiseringsfonder", "Förändring av periodiseringsfonder", &[(8810, 8819)]),
    Post("andring_overavskrivningar", "Förändring av överavskrivningar", &[(8850, 8859)]),
    Post("ovriga_dispositioner", "Övriga bokslutsdispositioner", &[(8840, 8849), (8860, 8899)]),
    Summa("Summa bokslutsdispositioner", Omfang::Grupp),
    Summa("Resultat före skatt", Omfang::Allt),
    Underrubrik("Skatter"),
    Post("skatt", "Skatt på årets resultat", &[(8900, 8979)]),
    Post("ovriga_skatter", "Övriga skatter", &[(8980, 8989)]),
    Summa("Årets resultat", Omfang::Allt),
];

/// Poster där anläggningsnoten har egna rader för avskrivningar. Resten har bara anskaffningsvärden och nedskrivningar.
pub const PAGAENDE: [&str; 2] = ["forskott_immateriella", "pagaende_nyanlaggningar"];

/// Punkt 4.7 och 4.10–4.11. `nya` är lydelsen för räkenskapsår som börjar efter 2025-12-31.
pub fn tillgangar(nya: bool) -> Vec<Del> {
    let mut t = vec![
        Post("tecknat_ej_inbetalt", "Tecknat men ej inbetalt kapital", &[(1690, 1699)]),
        Rubrik("Anläggningstillgångar"),
        Underrubrik("Immateriella anläggningstillgångar"),
        Post("koncessioner", "Koncessioner, patent, licenser, varumärken samt liknande rättigheter", &[(1020, 1059)]),
        Post("hyresratter", "Hyresrätter och liknande rättigheter", &[(1060, 1069)]),
        Post("goodwill", "Goodwill", &[(1070, 1079)]),
        Post(
            "forskott_immateriella",
            if nya {
                "Pågående förbättringar och förskott avseende immateriella anläggningstillgångar"
            } else {
                "Förskott avseende immateriella anläggningstillgångar"
            },
            if nya { &[(1080, 1088)] } else { &[(1088, 1088)] },
        ),
        Summa("Summa immateriella anläggningstillgångar", Omfang::Grupp),
        Underrubrik("Materiella anläggningstillgångar"),
        Post("byggnader", "Byggnader och mark", &[(1100, 1119), (1130, 1179)]),
        Post("maskiner", "Maskiner och andra tekniska anläggningar", &[(1200, 1219)]),
        Post("inventarier", "Inventarier, verktyg och installationer", &[(1220, 1259)]),
        Post("annans_fastighet", "Förbättringsutgifter på annans fastighet", &[(1120, 1129)]),
        Post("ovriga_materiella", "Övriga materiella anläggningstillgångar", &[(1290, 1299)]),
        Post(
            "pagaende_nyanlaggningar",
            "Pågående nyanläggningar och förskott avseende materiella anläggningstillgångar",
            &[(1180, 1189), (1280, 1289)],
        ),
        Summa("Summa materiella anläggningstillgångar", Omfang::Grupp),
        Underrubrik("Finansiella anläggningstillgångar"),
        Post("andelar_koncern", "Andelar i koncernföretag", &[(1310, 1319)]),
        Post("fordringar_koncern_lang", "Fordringar hos koncernföretag", &[(1320, 1329)]),
        Post("andelar_intresse", "Andelar i intresseföretag och gemensamt styrda företag", &[(1330, 1335), (1338, 1339)]),
        Post(
            "fordringar_intresse_lang",
            "Fordringar hos intresseföretag och gemensamt styrda företag",
            &[(1340, 1345), (1348, 1349)],
        ),
        Post("agarintressen", "Ägarintressen i övriga företag", &[(1336, 1337)]),
        Post(
            "fordringar_agarintresse_lang",
            "Fordringar hos övriga företag som det finns ett ägarintresse i",
            &[(1346, 1347)],
        ),
        Post("langfristiga_vardepapper", "Andra långfristiga värdepappersinnehav", &[(1350, 1359)]),
        Post("lan_delagare", "Lån till delägare eller närstående", &[(1360, 1369)]),
        Post("langfristiga_fordringar", "Andra långfristiga fordringar", &[(1380, 1389)]),
        Summa("Summa finansiella anläggningstillgångar", Omfang::Grupp),
        Summa("Summa anläggningstillgångar", Omfang::Rubrik),
        Rubrik("Omsättningstillgångar"),
        Underrubrik("Varulager m.m."),
        Post("lager_ravaror", "Råvaror och förnödenheter", &[(1410, 1429)]),
        Post("lager_tillverkning", "Varor under tillverkning", &[(1440, 1449)]),
    ];
    if nya {
        t.push(Post("lager_fardiga", "Färdiga varor", &[(1450, 1459)]));
        t.push(Post("lager_handelsvaror", "Handelsvaror", &[(1460, 1469)]));
    } else {
        t.push(Post("lager_fardiga", "Färdiga varor och handelsvaror", &[(1450, 1469)]));
    }
    t.extend([
        Post("lager_ovrigt", "Övriga lagertillgångar", &[(1490, 1499)]),
        Post("pagaende_arbete_tillgang", "Pågående arbete för annans räkning", &[(1470, 1479)]),
        Post("forskott_leverantorer", "Förskott till leverantörer", &[(1480, 1489)]),
        Summa("Summa varulager m.m.", Omfang::Grupp),
        Underrubrik("Kortfristiga fordringar"),
        Post("kundfordringar", "Kundfordringar", &[(1510, 1559), (1580, 1589)]),
        Post("fordringar_koncern", "Fordringar hos koncernföretag", &[(1560, 1569), (1660, 1669)]),
        Post(
            "fordringar_intresse",
            "Fordringar hos intresseföretag och gemensamt styrda företag",
            &[(1570, 1572), (1574, 1579), (1670, 1672), (1674, 1679)],
        ),
        Post(
            "fordringar_agarintresse",
            "Fordringar hos övriga företag som det finns ett ägarintresse i",
            &[(1573, 1573), (1673, 1673)],
        ),
        Post("ovriga_fordringar", "Övriga fordringar", &[(1610, 1619), (1630, 1659), (1680, 1689)]),
        Post("upparbetad_ej_fakturerad", "Upparbetad men ej fakturerad intäkt", &[(1620, 1629)]),
        Post("forutbetalda", "Förutbetalda kostnader och upplupna intäkter", &[(1700, 1799)]),
        Summa("Summa kortfristiga fordringar", Omfang::Grupp),
        Underrubrik("Kortfristiga placeringar"),
        Post("placeringar_koncern", "Andelar i koncernföretag", &[(1860, 1869)]),
        Post("placeringar", "Övriga kortfristiga placeringar", &[(1800, 1859), (1870, 1899)]),
        Summa("Summa kortfristiga placeringar", Omfang::Grupp),
        Underrubrik("Kassa och bank"),
        Post("kassa_bank", "Kassa och bank", &[(1900, 1989)]),
        Post("redovisningsmedel", "Redovisningsmedel", &[(1990, 1999)]),
        Summa("Summa kassa och bank", Omfang::Grupp),
        Summa("Summa omsättningstillgångar", Omfang::Rubrik),
        Summa("SUMMA TILLGÅNGAR", Omfang::Allt),
    ]);
    t
}

/// Punkt 4.7 och 4.12.
pub fn eget_kapital_och_skulder(nya: bool) -> Vec<Del> {
    let kontokredit = if nya { "Kontokredit" } else { "Checkräkningskredit" };
    vec![
        Rubrik("Eget kapital"),
        Underrubrik("Bundet eget kapital"),
        Post(AKTIEKAPITAL, "Aktiekapital", &[(2081, 2081)]),
        Post("ej_registrerat", "Ej registrerat aktiekapital", &[(2082, 2082)]),
        Post("bunden_overkursfond", "Bunden överkursfond", &[(2087, 2087)]),
        Post("uppskrivningsfond", "Uppskrivningsfond", &[(2085, 2085)]),
        Post("reservfond", "Reservfond", &[(2086, 2086)]),
        Summa("Summa bundet eget kapital", Omfang::Grupp),
        Underrubrik("Fritt eget kapital"),
        Post(FRI_OVERKURSFOND, "Fri överkursfond", &[(2097, 2097)]),
        Post(BALANSERAT, "Balanserat resultat", &[(2090, 2095), (2098, 2098)]),
        Post(ARETS_RESULTAT, "Årets resultat", &[(2099, 2099)]),
        Summa("Summa fritt eget kapital", Omfang::Grupp),
        Summa("Summa eget kapital", Omfang::Rubrik),
        Rubrik("Obeskattade reserver"),
        Post("periodiseringsfonder", "Periodiseringsfonder", &[(2110, 2149)]),
        Post("overavskrivningar", "Ackumulerade överavskrivningar", &[(2150, 2159)]),
        Post("ovriga_obeskattade", "Övriga obeskattade reserver", &[(2160, 2199)]),
        Summa("Summa obeskattade reserver", Omfang::Rubrik),
        Rubrik("Avsättningar"),
        Post(
            "pension_tryggande",
            "Avsättningar för pensioner och liknande förpliktelser enligt lagen (1967:531) om tryggande av pensionsutfästelse m.m.",
            &[(2210, 2219)],
        ),
        Post("pension_ovriga", "Övriga avsättningar för pensioner och liknande förpliktelser", &[(2230, 2239)]),
        Post("avsattningar", "Övriga avsättningar", &[(2220, 2229), (2250, 2299)]),
        Summa("Summa avsättningar", Omfang::Rubrik),
        Rubrik("Långfristiga skulder"),
        Post("obligationslan", "Obligationslån", &[(2310, 2319)]),
        Post("kontokredit_lang", kontokredit, &[(2330, 2339)]),
        Post("kreditinstitut_lang", "Övriga skulder till kreditinstitut", &[(2340, 2359)]),
        Post("skulder_koncern_lang", "Skulder till koncernföretag", &[(2360, 2369)]),
        Post(
            "skulder_intresse_lang",
            "Skulder till intresseföretag och gemensamt styrda företag",
            &[(2370, 2372), (2374, 2379)],
        ),
        Post(
            "skulder_agarintresse_lang",
            "Skulder till övriga företag som det finns ett ägarintresse i",
            &[(2373, 2373)],
        ),
        Post("skulder_ovriga_lang", "Övriga skulder", &[(2390, 2399)]),
        Summa("Summa långfristiga skulder", Omfang::Rubrik),
        Rubrik("Kortfristiga skulder"),
        Post("kontokredit", kontokredit, &[(2480, 2489)]),
        Post("kreditinstitut", "Övriga skulder till kreditinstitut", &[(2410, 2419)]),
        Post("forskott_kunder", "Förskott från kunder", &[(2420, 2429)]),
        Post("pagaende_arbete_skuld", "Pågående arbete för annans räkning", &[(2430, 2439)]),
        Post("fakturerad_ej_upparbetad", "Fakturerad men ej upparbetad intäkt", &[(2450, 2459)]),
        Post("leverantorsskulder", "Leverantörsskulder", &[(2440, 2449)]),
        Post("vaxelskulder", "Växelskulder", &[(2492, 2492)]),
        Post("skulder_koncern", "Skulder till koncernföretag", &[(2460, 2469), (2860, 2869)]),
        Post(
            "skulder_intresse",
            "Skulder till intresseföretag och gemensamt styrda företag",
            &[(2470, 2472), (2474, 2479), (2870, 2872), (2874, 2879)],
        ),
        Post(
            "skulder_agarintresse",
            "Skulder till övriga företag som det finns ett ägarintresse i",
            &[(2473, 2473), (2873, 2873)],
        ),
        Post("skatteskulder", "Skatteskulder", &[(2500, 2599)]),
        Post(
            "ovriga_skulder",
            "Övriga skulder",
            &[(2490, 2491), (2493, 2499), (2600, 2859), (2880, 2899)],
        ),
        Post("upplupna", "Upplupna kostnader och förutbetalda intäkter", &[(2900, 2999)]),
        Summa("Summa kortfristiga skulder", Omfang::Rubrik),
        Summa("SUMMA EGET KAPITAL OCH SKULDER", Omfang::Allt),
    ]
}

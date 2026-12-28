//! BAS-kontoplan, nyckelkonton och momsrutor för Grundbok.

/// En post i startkontoplanen.
#[derive(Debug, Clone, Copy)]
pub struct KontoDef {
    pub nummer: u16,
    pub namn: &'static str,
    pub momskod: &'static str,
    pub kategori: &'static str,
    pub egen: bool,
}

pub const BANK: u16 = 1930;
pub const KUNDFORDRAN: u16 = 1510;
pub const LEVSKULD: u16 = 2440;
pub const EGEN_INSATTNING: u16 = 2018;
pub const EGET_UTTAG: u16 = 2013;
pub const INGAENDE_MOMS: u16 = 2641;
pub const UTGAENDE_MOMS_OMVAND: u16 = 2614;
pub const JUSTERING_OMVAND: u16 = 4598;
pub const MOMSKONTO: u16 = 2650;
pub const UTJAMNING: u16 = 3740;
pub const KURSVINST: u16 = 3960;
pub const KURSFORLUST: u16 = 7960;
pub const EGET_KAPITAL: u16 = 2010;
pub const ARETS_RESULTAT_BALANS: u16 = 2019;
pub const ARETS_RESULTAT: u16 = 8999;
pub const KUNDFORLUST: u16 = 6351;
pub const OVERAVSKRIVNING: u16 = 2150;
pub const OVERAVSKRIVNING_KOSTNAD: u16 = 8850;
pub const AVYTTRINGSVINST: u16 = 3973;
pub const AVYTTRINGSFORLUST: u16 = 7973;

// Aktiebolagets nyckelkonton (BAS 2024)
pub const AKTIEKAPITAL: u16 = 2081;
pub const UPPSKRIVNINGSFOND: u16 = 2085;
pub const RESERVFOND: u16 = 2086;
pub const BALANSERAD_VINST: u16 = 2091;
pub const AKTIEAGARTILLSKOTT: u16 = 2093;
pub const OVERKURSFOND: u16 = 2097;
pub const FOREGAENDE_RESULTAT: u16 = 2098;
pub const ARETS_RESULTAT_AB: u16 = 2099;
pub const PFOND_AVSATTNING: u16 = 8811;
pub const PFOND_ATERFORING: u16 = 8819;
pub const SKATTEFORDRAN: u16 = 1640;
pub const SKATTESKULD: u16 = 2510;
pub const BERAKNAD_SKATT: u16 = 2512;
pub const BETALD_FSKATT: u16 = 2518;
pub const BOLAGSSKATT: u16 = 8910;
pub const AGARLAN_LANG: u16 = 2393;
pub const AGARSKULD: u16 = 2893;
pub const OUTTAGEN_UTDELNING: u16 = 2898;
pub const SKATTEKONTO: u16 = 1630;
pub const SKATTEKONTO_RANTA_IN: u16 = 8314;
pub const SKATTEKONTO_RANTA_UT: u16 = 8423;

pub const EJ_MOMSREGISTRERAD: &str = "Undantagen från momsplikt enligt 18 kap. 4 § mervärdesskattelagen";

/// Startkontoplan (gemensamma BAS-konton).
pub const KONTON: &[KontoDef] = &[
    KontoDef { nummer: 1220, namn: "Inventarier och verktyg", momskod: "", kategori: "Maskin eller inventarie (dyrare, skrivs av)", egen: false },
    KontoDef { nummer: 1229, namn: "Ackumulerade avskrivningar på inventarier", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1240, namn: "Bilar och andra transportmedel", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1249, namn: "Ackumulerade avskrivningar på bilar", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1250, namn: "Datorer", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1259, namn: "Ackumulerade avskrivningar på datorer", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1460, namn: "Lager av handelsvaror", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1510, namn: "Kundfordringar", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1630, namn: "Skattekonto", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1650, namn: "Momsfordran", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1790, namn: "Förutbetalda kostnader och upplupna intäkter", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1910, namn: "Kassa", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1920, namn: "PlusGiro", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1930, namn: "Företagskonto", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 1940, namn: "Övriga bankkonton", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 2010, namn: "Eget kapital", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 2011, namn: "Egna varuuttag", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 2012, namn: "Avräkning för skatter och avgifter", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 2013, namn: "Övriga egna uttag", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 2017, namn: "Årets kapitaltillskott", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 2018, namn: "Övriga egna insättningar", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 2019, namn: "Årets resultat", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 2350, namn: "Banklån", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 2440, namn: "Leverantörsskulder", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 2611, namn: "Utgående moms på försäljning, 25 %", momskod: "10", kategori: "", egen: false },
    KontoDef { nummer: 2614, namn: "Utgående moms omvänd betalningsskyldighet, 25 %", momskod: "30", kategori: "", egen: false },
    KontoDef { nummer: 2621, namn: "Utgående moms på försäljning, 12 %", momskod: "11", kategori: "", egen: false },
    KontoDef { nummer: 2624, namn: "Utgående moms omvänd betalningsskyldighet, 12 %", momskod: "31", kategori: "", egen: false },
    KontoDef { nummer: 2631, namn: "Utgående moms på försäljning, 6 %", momskod: "12", kategori: "", egen: false },
    KontoDef { nummer: 2634, namn: "Utgående moms omvänd betalningsskyldighet, 6 %", momskod: "32", kategori: "", egen: false },
    KontoDef { nummer: 2641, namn: "Ingående moms", momskod: "48", kategori: "", egen: false },
    KontoDef { nummer: 2645, namn: "Beräknad ingående moms på förvärv från utlandet", momskod: "48", kategori: "", egen: false },
    KontoDef { nummer: 2647, namn: "Ingående moms omvänd betalningsskyldighet i Sverige", momskod: "48", kategori: "", egen: false },
    KontoDef { nummer: 2650, namn: "Redovisningskonto för moms", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 2990, namn: "Upplupna kostnader och förutbetalda intäkter", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 3001, namn: "Försäljning inom Sverige, 25 % moms", momskod: "05", kategori: "", egen: false },
    KontoDef { nummer: 3002, namn: "Försäljning inom Sverige, 12 % moms", momskod: "05", kategori: "", egen: false },
    KontoDef { nummer: 3003, namn: "Försäljning inom Sverige, 6 % moms", momskod: "05", kategori: "", egen: false },
    KontoDef { nummer: 3004, namn: "Försäljning inom Sverige, momsfri", momskod: "42", kategori: "", egen: false },
    KontoDef { nummer: 3105, namn: "Försäljning av varor till land utanför EU", momskod: "36", kategori: "", egen: false },
    KontoDef { nummer: 3108, namn: "Försäljning av varor till annat EU-land, momsfri", momskod: "35", kategori: "", egen: false },
    KontoDef { nummer: 3231, namn: "Försäljning inom byggsektorn, omvänd betalningsskyldighet", momskod: "41", kategori: "", egen: false },
    KontoDef { nummer: 3305, namn: "Försäljning av tjänster till land utanför EU", momskod: "40", kategori: "", egen: false },
    KontoDef { nummer: 3308, namn: "Försäljning av tjänster till annat EU-land", momskod: "39", kategori: "", egen: false },
    KontoDef { nummer: 3740, namn: "Öres- och kronutjämning", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 3960, namn: "Valutakursvinster", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 3970, namn: "Försäljning av inventarier, omföring och vinst", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 3990, namn: "Övriga ersättningar och intäkter", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 4000, namn: "Inköp av varor och material", momskod: "", kategori: "Material och varor till försäljning eller uppdrag", egen: false },
    KontoDef { nummer: 4425, namn: "Inköpta byggtjänster i Sverige, omvänd betalningsskyldighet", momskod: "24", kategori: "", egen: false },
    KontoDef { nummer: 4515, namn: "Inköp av varor från annat EU-land", momskod: "20", kategori: "", egen: false },
    KontoDef { nummer: 4531, namn: "Inköp av tjänster från land utanför EU", momskod: "22", kategori: "", egen: false },
    KontoDef { nummer: 4535, namn: "Inköp av tjänster från annat EU-land", momskod: "21", kategori: "", egen: false },
    KontoDef { nummer: 4598, namn: "Justering, omvänd moms", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 4600, namn: "Legoarbeten och underentreprenader", momskod: "", kategori: "Underentreprenör eller legoarbete", egen: false },
    KontoDef { nummer: 5010, namn: "Lokalhyra", momskod: "", kategori: "Hyra av lokal", egen: false },
    KontoDef { nummer: 5020, namn: "El för lokal", momskod: "", kategori: "El", egen: false },
    KontoDef { nummer: 5060, namn: "Städning och renhållning", momskod: "", kategori: "Städning och renhållning", egen: false },
    KontoDef { nummer: 5220, namn: "Hyra av inventarier och verktyg", momskod: "", kategori: "Hyra av maskin eller verktyg", egen: false },
    KontoDef { nummer: 5410, namn: "Förbrukningsinventarier", momskod: "", kategori: "Verktyg och utrustning", egen: false },
    KontoDef { nummer: 5420, namn: "Programvaror", momskod: "", kategori: "Programvara och appar", egen: false },
    KontoDef { nummer: 5460, namn: "Förbrukningsmaterial", momskod: "", kategori: "Förbrukningsmaterial (skruv, lim, elmaterial)", egen: false },
    KontoDef { nummer: 5480, namn: "Arbetskläder och skyddsmaterial", momskod: "", kategori: "Arbetskläder och skydd", egen: false },
    KontoDef { nummer: 5500, namn: "Reparation och underhåll", momskod: "", kategori: "Reparation och service", egen: false },
    KontoDef { nummer: 5611, namn: "Drivmedel för personbilar", momskod: "", kategori: "Drivmedel", egen: false },
    KontoDef { nummer: 5612, namn: "Försäkring och skatt för personbilar", momskod: "", kategori: "Bilförsäkring och fordonsskatt", egen: false },
    KontoDef { nummer: 5613, namn: "Reparation och underhåll av personbilar", momskod: "", kategori: "Bilreparation och bilservice", egen: false },
    KontoDef { nummer: 5619, namn: "Övriga personbilskostnader", momskod: "", kategori: "Parkering, biltvätt och övrigt för bil", egen: false },
    KontoDef { nummer: 5700, namn: "Frakter och transporter", momskod: "", kategori: "Frakt", egen: false },
    KontoDef { nummer: 5800, namn: "Resekostnader", momskod: "", kategori: "Resor (tåg, flyg, taxi, buss)", egen: false },
    KontoDef { nummer: 5831, namn: "Kost och logi i Sverige", momskod: "", kategori: "Hotell och logi", egen: false },
    KontoDef { nummer: 5910, namn: "Annonsering", momskod: "", kategori: "Annonser och reklam", egen: false },
    KontoDef { nummer: 6071, namn: "Representation, avdragsgill", momskod: "", kategori: "Representation (mat med kund)", egen: false },
    KontoDef { nummer: 6072, namn: "Representation, ej avdragsgill", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 6110, namn: "Kontorsmaterial", momskod: "", kategori: "Kontorsmaterial", egen: false },
    KontoDef { nummer: 6212, namn: "Mobiltelefon", momskod: "", kategori: "Telefon och mobil", egen: false },
    KontoDef { nummer: 6230, namn: "Datakommunikation", momskod: "", kategori: "Internet", egen: false },
    KontoDef { nummer: 6250, namn: "Postbefordran", momskod: "", kategori: "Porto", egen: false },
    KontoDef { nummer: 6310, namn: "Företagsförsäkringar", momskod: "", kategori: "Företagsförsäkring", egen: false },
    KontoDef { nummer: 6530, namn: "Redovisningstjänster", momskod: "", kategori: "Redovisning och bokföringshjälp", egen: false },
    KontoDef { nummer: 6540, namn: "IT-tjänster", momskod: "", kategori: "IT-tjänster, domän och webbhotell", egen: false },
    KontoDef { nummer: 6550, namn: "Konsultarvoden", momskod: "", kategori: "Konsulter", egen: false },
    KontoDef { nummer: 6570, namn: "Bankkostnader", momskod: "", kategori: "Bankavgift", egen: false },
    KontoDef { nummer: 6970, namn: "Tidningar, tidskrifter och facklitteratur", momskod: "", kategori: "Böcker och tidningar", egen: false },
    KontoDef { nummer: 6980, namn: "Föreningsavgifter", momskod: "", kategori: "Föreningsavgift", egen: false },
    KontoDef { nummer: 6990, namn: "Övriga externa kostnader", momskod: "", kategori: "Övrigt", egen: false },
    KontoDef { nummer: 6992, namn: "Övriga externa kostnader, ej avdragsgilla", momskod: "", kategori: "Ej avdragsgillt (böter, förseningsavgifter)", egen: false },
    KontoDef { nummer: 7832, namn: "Avskrivningar på inventarier och verktyg", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 7834, namn: "Avskrivningar på bilar", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 7835, namn: "Avskrivningar på datorer", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 7960, namn: "Valutakursförluster", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 8310, namn: "Ränteintäkter", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 8314, namn: "Skattefria ränteintäkter", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 8410, namn: "Räntekostnader", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 8423, namn: "Räntekostnader för skatter och avgifter", momskod: "", kategori: "", egen: false },
    KontoDef { nummer: 8999, namn: "Årets resultat", momskod: "", kategori: "", egen: false },
    // Extra konton för HB, AB och faktureringsmetoden (egen = true)
    KontoDef { nummer: 2150, namn: "Ackumulerade överavskrivningar", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 3973, namn: "Vinst vid avyttring av inventarier", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 6351, namn: "Konstaterade förluster på kundfordringar", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 7973, namn: "Förlust vid avyttring av inventarier", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 8850, namn: "Förändring av överavskrivningar", momskod: "", kategori: "", egen: true },
    // Delägare 2–4
    KontoDef { nummer: 2020, namn: "Eget kapital", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2021, namn: "Egna varuuttag", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2022, namn: "Avräkning för skatter och avgifter", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2023, namn: "Övriga egna uttag", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2027, namn: "Årets kapitaltillskott", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2028, namn: "Övriga egna insättningar", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2029, namn: "Årets resultat", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2030, namn: "Eget kapital", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2031, namn: "Egna varuuttag", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2032, namn: "Avräkning för skatter och avgifter", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2033, namn: "Övriga egna uttag", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2037, namn: "Årets kapitaltillskott", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2038, namn: "Övriga egna insättningar", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2039, namn: "Årets resultat", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2040, namn: "Eget kapital", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2041, namn: "Egna varuuttag", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2042, namn: "Avräkning för skatter och avgifter", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2043, namn: "Övriga egna uttag", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2047, namn: "Årets kapitaltillskott", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2048, namn: "Övriga egna insättningar", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2049, namn: "Årets resultat", momskod: "", kategori: "", egen: true },
    // AB-konton
    KontoDef { nummer: 1640, namn: "Skattefordringar", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2081, namn: "Aktiekapital", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2085, namn: "Uppskrivningsfond", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2086, namn: "Reservfond", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2091, namn: "Balanserad vinst eller förlust", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2093, namn: "Erhållna aktieägartillskott", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2097, namn: "Överkursfond", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2098, namn: "Vinst eller förlust från föregående år", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2099, namn: "Årets resultat", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2110, namn: "Periodiseringsfonder", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2120, namn: "Periodiseringsfond, avsatt för år som slutar på 0", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2121, namn: "Periodiseringsfond, avsatt för år som slutar på 1", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2122, namn: "Periodiseringsfond, avsatt för år som slutar på 2", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2123, namn: "Periodiseringsfond, avsatt för år som slutar på 3", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2124, namn: "Periodiseringsfond, avsatt för år som slutar på 4", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2125, namn: "Periodiseringsfond, avsatt för år som slutar på 5", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2126, namn: "Periodiseringsfond, avsatt för år som slutar på 6", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2127, namn: "Periodiseringsfond, avsatt för år som slutar på 7", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2128, namn: "Periodiseringsfond, avsatt för år som slutar på 8", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2129, namn: "Periodiseringsfond, avsatt för år som slutar på 9", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2393, namn: "Lån från närstående personer, långfristig del", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2510, namn: "Skatteskulder", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2512, namn: "Beräknad inkomstskatt", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2518, namn: "Betald F-skatt", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2710, namn: "Personalskatt", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2731, namn: "Avräkning lagstadgade sociala avgifter", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2893, namn: "Skulder till närstående personer, kortfristig del", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 2898, namn: "Outtagen vinstutdelning", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 6982, namn: "Föreningsavgifter, ej avdragsgilla", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 6993, namn: "Lämnade bidrag och gåvor", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 7010, namn: "Löner till kollektivanställda", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 7210, namn: "Löner till tjänstemän", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 7220, namn: "Löner till företagsledare", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 7510, namn: "Lagstadgade sociala avgifter", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 8811, namn: "Avsättning till periodiseringsfond", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 8819, namn: "Återföring från periodiseringsfond", momskod: "", kategori: "", egen: true },
    KontoDef { nummer: 8910, namn: "Skatt som belastar årets resultat", momskod: "", kategori: "", egen: true },
];

/// Momsdeklarationens rutor.
pub const RUTOR: &[(&str, &str)] = &[
    ("05", "Momspliktig försäljning"),
    ("10", "Utgående moms 25 %"),
    ("11", "Utgående moms 12 %"),
    ("12", "Utgående moms 6 %"),
    ("20", "Inköp av varor från annat EU-land"),
    ("21", "Inköp av tjänster från annat EU-land"),
    ("22", "Inköp av tjänster från land utanför EU"),
    ("23", "Inköp av varor i Sverige som köparen är betalningsskyldig för"),
    ("24", "Övriga inköp av tjänster i Sverige som köparen är betalningsskyldig för"),
    ("30", "Utgående moms 25 % på inköp i ruta 20–24"),
    ("31", "Utgående moms 12 % på inköp i ruta 20–24"),
    ("32", "Utgående moms 6 % på inköp i ruta 20–24"),
    ("35", "Försäljning av varor till annat EU-land"),
    ("36", "Försäljning av varor utanför EU"),
    ("39", "Försäljning av tjänster till annat EU-land"),
    ("40", "Övrig försäljning av tjänster som tillhandahållits utomlands"),
    ("41", "Försäljning när köparen är betalningsskyldig i Sverige"),
    ("42", "Övrig försäljning med mera"),
    ("48", "Ingående moms att dra av"),
    ("49", "Moms att betala eller få tillbaka"),
];

pub fn is_debetruta(ruta: &str) -> bool {
    matches!(ruta, "20" | "21" | "22" | "23" | "24" | "48")
}

/// Omvänd moms på ett inköp: (inköpskonto för momsrutan, konto för ingående moms). `None` för okänt slag.
pub fn omvand_moms(slag: &str) -> Option<(u16, u16)> {
    match slag {
        "eu_tjanst" => Some((4535, 2645)),
        "utanfor_eu_tjanst" => Some((4531, 2645)),
        "eu_vara" => Some((4515, 2645)),
        "bygg" => Some((4425, 2647)),
        _ => None,
    }
}

/// Försäljnings- och momskonto för given momssats (25, 12, 6).
pub fn forsaljningskonton(momssats: u8) -> Option<(u16, u16)> {
    match momssats {
        25 => Some((3001, 2611)),
        12 => Some((3002, 2621)),
        6 => Some((3003, 2631)),
        _ => None,
    }
}

/// Konto för delägare på plats 1..=4.
pub fn delagarkonto(plats: u8, slag: &str) -> Option<u16> {
    if !(1..=4).contains(&plats) {
        return None;
    }
    let offset = match slag {
        "kapital" => 0,
        "varuuttag" => 1,
        "skatt" => 2,
        "uttag" => 3,
        "tillskott" => 7,
        "insattning" => 8,
        "resultat" => 9,
        _ => return None,
    };
    Some(2000 + 10 * u16::from(plats) + offset)
}

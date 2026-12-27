-- Grundbok: Initialt SQLite-schema med samtliga 36 bokföringstabeller, auth, idempotency och BFL-triggers.
-- Alla belopp är heltal i ören (INTEGER / i64). Debet = plus, kredit = minus.

PRAGMA foreign_keys = ON;

-- ── Användare, behörighet och API-nycklar ─────────────────────────────────────

CREATE TABLE anvandare (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    anvandarnamn TEXT NOT NULL UNIQUE,
    namn TEXT NOT NULL DEFAULT '',
    epost TEXT NOT NULL DEFAULT '',
    losenord_hash TEXT NOT NULL DEFAULT '',
    aktiv INTEGER NOT NULL DEFAULT 1,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE foretag (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    form TEXT NOT NULL DEFAULT 'enskild' CHECK (form IN ('enskild', 'hb', 'kb', 'ab')),
    metod TEXT NOT NULL DEFAULT 'kontant' CHECK (metod IN ('kontant', 'faktura')),
    ar_borjar INTEGER NOT NULL DEFAULT 1 CHECK (ar_borjar BETWEEN 1 AND 12),
    namn TEXT NOT NULL DEFAULT '',
    orgnr TEXT NOT NULL DEFAULT '',
    momsregnr TEXT NOT NULL DEFAULT '',
    adress TEXT NOT NULL DEFAULT '',
    postnr TEXT NOT NULL DEFAULT '',
    ort TEXT NOT NULL DEFAULT '',
    sate TEXT NOT NULL DEFAULT '',
    i_likvidation INTEGER NOT NULL DEFAULT 0,
    epost TEXT NOT NULL DEFAULT '',
    telefon TEXT NOT NULL DEFAULT '',
    bankgiro TEXT NOT NULL DEFAULT '',
    plusgiro TEXT NOT NULL DEFAULT '',
    swish TEXT NOT NULL DEFAULT '',
    iban TEXT NOT NULL DEFAULT '',
    f_skatt INTEGER NOT NULL DEFAULT 1,
    momsregistrerad INTEGER NOT NULL DEFAULT 1,
    momsperiod TEXT NOT NULL DEFAULT 'ar' CHECK (momsperiod IN ('ar', 'kvartal', 'manad')),
    betalningsvillkor INTEGER NOT NULL DEFAULT 30,
    nasta_fakturanr INTEGER NOT NULL DEFAULT 1,
    verksamhet TEXT NOT NULL DEFAULT '',
    arkivplats TEXT NOT NULL DEFAULT '',
    ovriga_bokforingar TEXT NOT NULL DEFAULT '',
    avlasare TEXT NOT NULL DEFAULT 'lokal',
    claude_modell TEXT NOT NULL DEFAULT '',
    lokal_modell TEXT NOT NULL DEFAULT ''
);

CREATE TABLE medlemskap (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    anvandare_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE CASCADE,
    admin INTEGER NOT NULL DEFAULT 0,
    ratter TEXT NOT NULL DEFAULT '[]',
    UNIQUE (foretag_id, anvandare_id)
);

CREATE TABLE api_nyckel (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE CASCADE,
    anvandare_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE CASCADE,
    namn TEXT NOT NULL,
    prefix TEXT NOT NULL,
    nyckel_hash TEXT NOT NULL UNIQUE,
    ratter TEXT NOT NULL DEFAULT '["las"]',
    aktiv INTEGER NOT NULL DEFAULT 1,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    senast_anvand TEXT
);

CREATE TABLE idempotency_post (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE CASCADE,
    nyckel TEXT NOT NULL,
    metod TEXT NOT NULL,
    sokvag TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    statuskod INTEGER NOT NULL,
    svar_json TEXT NOT NULL,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (foretag_id, nyckel)
);

CREATE TABLE webhook (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE CASCADE,
    url TEXT NOT NULL,
    handelser TEXT NOT NULL DEFAULT '[]',
    hemlighet TEXT NOT NULL DEFAULT '',
    aktiv INTEGER NOT NULL DEFAULT 1,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE extern_modul (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE CASCADE,
    namn TEXT NOT NULL,
    version TEXT NOT NULL DEFAULT '0.1.0',
    beskrivning TEXT NOT NULL DEFAULT '',
    bas_url TEXT NOT NULL DEFAULT '',
    aktiv INTEGER NOT NULL DEFAULT 1,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (foretag_id, namn)
);

-- ── Delägare, räkenskapsår och kontoplan ──────────────────────────────────────

CREATE TABLE delagare (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    plats INTEGER NOT NULL CHECK (plats BETWEEN 1 AND 4),
    namn TEXT NOT NULL,
    slag TEXT NOT NULL DEFAULT 'person' CHECK (slag IN ('person', 'foretag')),
    roll TEXT NOT NULL DEFAULT 'bolagsman' CHECK (roll IN ('bolagsman', 'komplementar', 'kommanditdelagare')),
    insats_ore INTEGER NOT NULL DEFAULT 0,
    nr TEXT NOT NULL DEFAULT '',
    andel_t INTEGER NOT NULL DEFAULT 1 CHECK (andel_t > 0),
    andel_n INTEGER NOT NULL DEFAULT 1 CHECK (andel_n > 0),
    intrade INTEGER,
    anvandare_id INTEGER REFERENCES anvandare(id) ON DELETE SET NULL,
    UNIQUE (foretag_id, plats)
);

CREATE TABLE rakenskapsar (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    start TEXT NOT NULL,
    slut TEXT NOT NULL,
    nasta_vernr INTEGER NOT NULL DEFAULT 1,
    last_till TEXT,
    stangt INTEGER NOT NULL DEFAULT 0,
    utan_avskrivning INTEGER NOT NULL DEFAULT 0,
    arkiv_hamtat TEXT,
    metod TEXT NOT NULL DEFAULT 'kontant' CHECK (metod IN ('kontant', 'faktura')),
    uppgifter TEXT NOT NULL DEFAULT '{}',
    UNIQUE (foretag_id, start)
);

CREATE TABLE konto (
    nummer INTEGER PRIMARY KEY,
    namn TEXT NOT NULL,
    momskod TEXT NOT NULL DEFAULT '',
    kategori TEXT NOT NULL DEFAULT '',
    aktiv INTEGER NOT NULL DEFAULT 1,
    egen INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE kontoval (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    konto_id INTEGER NOT NULL REFERENCES konto(nummer) ON DELETE CASCADE,
    namn TEXT NOT NULL,
    kategori TEXT NOT NULL DEFAULT '',
    momskod TEXT NOT NULL DEFAULT '',
    aktiv INTEGER NOT NULL DEFAULT 1,
    UNIQUE (foretag_id, konto_id)
);

CREATE TABLE bankkonto (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    konto_id INTEGER NOT NULL REFERENCES konto(nummer) ON DELETE RESTRICT,
    kontonr TEXT NOT NULL DEFAULT '',
    UNIQUE (foretag_id, konto_id)
);

CREATE TABLE ingaendebalans (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ar_id INTEGER NOT NULL REFERENCES rakenskapsar(id) ON DELETE RESTRICT,
    konto_id INTEGER NOT NULL REFERENCES konto(nummer) ON DELETE RESTRICT,
    ore INTEGER NOT NULL,
    UNIQUE (ar_id, konto_id)
);

-- ── Verifikationer & rader (LÅSTA AV BFL-TRIGGERS) ────────────────────────────

CREATE TABLE verifikation (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ar_id INTEGER NOT NULL REFERENCES rakenskapsar(id) ON DELETE RESTRICT,
    serie TEXT NOT NULL DEFAULT 'A',
    nummer INTEGER NOT NULL,
    datum TEXT NOT NULL,
    text TEXT NOT NULL,
    motpart TEXT NOT NULL DEFAULT '',
    hanvisning TEXT NOT NULL DEFAULT '',
    kalla TEXT NOT NULL,
    rattar_id INTEGER UNIQUE REFERENCES verifikation(id) ON DELETE RESTRICT,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT,
    UNIQUE (ar_id, serie, nummer)
);

CREATE TABLE verifikationrad (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    verifikation_id INTEGER NOT NULL REFERENCES verifikation(id) ON DELETE RESTRICT,
    konto_id INTEGER NOT NULL REFERENCES konto(nummer) ON DELETE RESTRICT,
    ore INTEGER NOT NULL
);

CREATE INDEX idx_verifikationrad_ver ON verifikationrad(verifikation_id);
CREATE INDEX idx_verifikationrad_konto ON verifikationrad(konto_id);

-- ── Händelse- och ändringsloggar (LÅSTA AV BFL-TRIGGERS) ──────────────────────

CREATE TABLE handelse (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    tid TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    anvandare_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT,
    text TEXT NOT NULL
);

CREATE TABLE andring (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    tid TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    anvandare_id INTEGER REFERENCES anvandare(id) ON DELETE RESTRICT,
    via TEXT NOT NULL DEFAULT '',
    slag TEXT NOT NULL,
    objekt INTEGER NOT NULL,
    handling TEXT NOT NULL CHECK (handling IN ('ny', 'andrad', 'bort')),
    namn TEXT NOT NULL DEFAULT '',
    falt TEXT NOT NULL DEFAULT '{}',
    anrop TEXT NOT NULL DEFAULT '',
    efterhand INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_andring_tid ON andring(tid);
CREATE INDEX idx_andring_objekt ON andring(slag, objekt);

-- ── Underlag, filer, mejl, avläsning och notiser ──────────────────────────────

CREATE TABLE underlag (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    fil TEXT NOT NULL,
    visning TEXT NOT NULL DEFAULT '',
    filnamn TEXT NOT NULL,
    mime TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT,
    status TEXT NOT NULL DEFAULT 'ny',
    forsok INTEGER NOT NULL DEFAULT 0,
    leverantor TEXT NOT NULL DEFAULT '',
    datum TEXT,
    forfallodatum TEXT,
    total_ore INTEGER,
    moms_ore INTEGER NOT NULL DEFAULT 0,
    valuta TEXT NOT NULL DEFAULT 'SEK',
    konto_id INTEGER REFERENCES konto(nummer) ON DELETE RESTRICT,
    betalt_med TEXT NOT NULL DEFAULT 'foretag',
    bankkonto_id INTEGER REFERENCES konto(nummer) ON DELETE RESTRICT,
    delagare_id INTEGER REFERENCES delagare(id) ON DELETE RESTRICT,
    utlagg_av_id INTEGER REFERENCES anvandare(id) ON DELETE RESTRICT,
    omvand TEXT NOT NULL DEFAULT '',
    beskrivning TEXT NOT NULL DEFAULT '',
    egna_rader TEXT,
    tolkning TEXT,
    varningar TEXT NOT NULL DEFAULT '[]',
    UNIQUE (foretag_id, sha256)
);

CREATE TABLE fil (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    fil TEXT NOT NULL,
    namn TEXT NOT NULL,
    beskrivning TEXT NOT NULL DEFAULT '',
    mime TEXT NOT NULL,
    storlek INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT,
    UNIQUE (foretag_id, sha256)
);

CREATE TABLE mejlkonto (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL UNIQUE REFERENCES foretag(id) ON DELETE RESTRICT,
    adress TEXT NOT NULL,
    server TEXT NOT NULL DEFAULT 'imap.gmail.com',
    aktiv INTEGER NOT NULL DEFAULT 1,
    uidvalidity INTEGER NOT NULL DEFAULT 0,
    sista_uid INTEGER NOT NULL DEFAULT 0,
    senast TEXT,
    fel TEXT NOT NULL DEFAULT '',
    fel_losen INTEGER NOT NULL DEFAULT 0,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT
);

CREATE TABLE mejl (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    nyckel TEXT NOT NULL,
    avsandare TEXT NOT NULL DEFAULT '',
    amne TEXT NOT NULL DEFAULT '',
    skickat TEXT,
    hamtat TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    notis TEXT NOT NULL DEFAULT '',
    att_kolla INTEGER NOT NULL DEFAULT 0,
    UNIQUE (foretag_id, nyckel)
);

CREATE TABLE mejl_underlag (
    mejl_id INTEGER NOT NULL REFERENCES mejl(id) ON DELETE CASCADE,
    underlag_id INTEGER NOT NULL REFERENCES underlag(id) ON DELETE CASCADE,
    PRIMARY KEY (mejl_id, underlag_id)
);

CREATE TABLE claudebatch (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    api_id TEXT NOT NULL DEFAULT '',
    modell TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'skapas',
    antal INTEGER NOT NULL DEFAULT 0,
    svar TEXT,
    fel TEXT NOT NULL DEFAULT '',
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    klar TEXT,
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT
);

CREATE TABLE avlasning (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    underlag_id INTEGER REFERENCES underlag(id) ON DELETE SET NULL,
    filnamn TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    motor TEXT NOT NULL,
    modell TEXT NOT NULL,
    satt TEXT NOT NULL,
    batch_id INTEGER REFERENCES claudebatch(id) ON DELETE RESTRICT,
    status TEXT NOT NULL DEFAULT 'vantar',
    fel TEXT NOT NULL DEFAULT '',
    data TEXT,
    svar TEXT,
    fore TEXT,
    anvand INTEGER NOT NULL DEFAULT 0,
    tokens_in INTEGER,
    tokens_ut INTEGER,
    kostnad_usd TEXT,
    sekunder REAL,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    klar TEXT,
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT
);

CREATE TABLE notisval (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    anvandare_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE CASCADE,
    push INTEGER NOT NULL DEFAULT 1,
    mejl TEXT NOT NULL DEFAULT '',
    fel TEXT NOT NULL DEFAULT '',
    UNIQUE (foretag_id, anvandare_id)
);

CREATE TABLE notis (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    underlag_id INTEGER UNIQUE REFERENCES underlag(id) ON DELETE CASCADE,
    mejl_id INTEGER UNIQUE REFERENCES mejl(id) ON DELETE CASCADE,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skickad TEXT,
    kvar TEXT
);

-- ── Kunder, fakturor, dokument och kopplingar ─────────────────────────────────

CREATE TABLE kund (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    namn TEXT NOT NULL,
    orgnr TEXT NOT NULL DEFAULT '',
    momsregnr TEXT NOT NULL DEFAULT '',
    referens TEXT NOT NULL DEFAULT '',
    adress TEXT NOT NULL,
    postnr TEXT NOT NULL DEFAULT '',
    ort TEXT NOT NULL,
    land TEXT NOT NULL DEFAULT '',
    epost TEXT NOT NULL DEFAULT '',
    betalningsvillkor INTEGER,
    aktiv INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE faktura (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    nummer INTEGER,
    kund_id INTEGER NOT NULL REFERENCES kund(id) ON DELETE RESTRICT,
    krediterar_id INTEGER REFERENCES faktura(id) ON DELETE RESTRICT,
    datum TEXT,
    leveransdatum TEXT,
    betalningsvillkor INTEGER NOT NULL DEFAULT 30,
    forfallodatum TEXT,
    er_referens TEXT NOT NULL DEFAULT '',
    meddelande TEXT NOT NULL DEFAULT '',
    momsfritt TEXT NOT NULL DEFAULT '',
    momstext TEXT NOT NULL DEFAULT '',
    kopia TEXT,
    pdf TEXT NOT NULL DEFAULT '',
    pdf_sha256 TEXT NOT NULL DEFAULT '',
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT,
    utfardad TEXT,
    UNIQUE (foretag_id, nummer)
);

CREATE TABLE fakturagodkannande (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    faktura_id INTEGER NOT NULL UNIQUE REFERENCES faktura(id) ON DELETE RESTRICT,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT
);

CREATE TABLE fakturarad (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    faktura_id INTEGER NOT NULL REFERENCES faktura(id) ON DELETE CASCADE,
    extern_artikel_ref TEXT NOT NULL DEFAULT '',
    article_number TEXT NOT NULL DEFAULT '',
    stock_location TEXT NOT NULL DEFAULT '',
    beskrivning TEXT NOT NULL,
    antal_tusendelar INTEGER NOT NULL DEFAULT 1000,
    enhet TEXT NOT NULL DEFAULT '',
    apris_ore INTEGER NOT NULL DEFAULT 0,
    momssats INTEGER NOT NULL DEFAULT 25
);

CREATE TABLE koppling (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    verifikation_id INTEGER NOT NULL REFERENCES verifikation(id) ON DELETE RESTRICT,
    faktura_id INTEGER REFERENCES faktura(id) ON DELETE RESTRICT,
    underlag_id INTEGER REFERENCES underlag(id) ON DELETE RESTRICT,
    makulerad INTEGER NOT NULL DEFAULT 0,
    skapad TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER REFERENCES anvandare(id) ON DELETE RESTRICT
);

-- ── Bank, regler och momsperioder ─────────────────────────────────────────────

CREATE TABLE bankimport (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    fil TEXT NOT NULL,
    filnamn TEXT NOT NULL,
    konto_id INTEGER NOT NULL DEFAULT 1930 REFERENCES konto(nummer) ON DELETE RESTRICT,
    klar INTEGER NOT NULL DEFAULT 0,
    inklistrad INTEGER NOT NULL DEFAULT 0,
    antal_nya INTEGER NOT NULL DEFAULT 0,
    antal_dubbletter INTEGER NOT NULL DEFAULT 0,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT
);

CREATE TABLE bankmall (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    rubriker TEXT NOT NULL UNIQUE,
    kolumner TEXT NOT NULL
);

CREATE TABLE banktransaktion (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    imp_id INTEGER NOT NULL REFERENCES bankimport(id) ON DELETE RESTRICT,
    datum TEXT NOT NULL,
    text TEXT NOT NULL,
    ore INTEGER NOT NULL,
    saldo_ore INTEGER,
    nyckel TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL DEFAULT 'ny' CHECK (status IN ('ny', 'bokford', 'ignorerad')),
    verifikation_id INTEGER REFERENCES verifikation(id) ON DELETE RESTRICT
);

CREATE TABLE regel (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    innehaller TEXT NOT NULL,
    riktning TEXT NOT NULL CHECK (riktning IN ('ut', 'in')),
    konto_id INTEGER NOT NULL REFERENCES konto(nummer) ON DELETE RESTRICT,
    namn TEXT NOT NULL DEFAULT '',
    motpart TEXT NOT NULL DEFAULT '',
    ore INTEGER NOT NULL DEFAULT 0,
    UNIQUE (foretag_id, innehaller, riktning, ore)
);

CREATE TABLE momsperiod (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    start TEXT NOT NULL,
    slut TEXT NOT NULL,
    rutor TEXT NOT NULL,
    verifikation_id INTEGER REFERENCES verifikation(id) ON DELETE RESTRICT,
    aterkallad INTEGER NOT NULL DEFAULT 0,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT
);

-- ── Mallar, dokument, inventarier, bokslut, förslag & dokumentation ──────────

CREATE TABLE mall (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL UNIQUE REFERENCES foretag(id) ON DELETE RESTRICT,
    logotyp TEXT NOT NULL DEFAULT '',
    logotyp_bredd INTEGER NOT NULL DEFAULT 45,
    farg TEXT NOT NULL DEFAULT '#333333',
    typsnitt TEXT NOT NULL DEFAULT 'DejaVuSans',
    fylld_tabell INTEGER NOT NULL DEFAULT 0,
    brevpapper TEXT NOT NULL DEFAULT '',
    topp INTEGER NOT NULL DEFAULT 45,
    visa_fot INTEGER NOT NULL DEFAULT 1,
    var_referens TEXT NOT NULL DEFAULT '',
    fot_text TEXT NOT NULL DEFAULT '',
    faktura_inledning TEXT NOT NULL DEFAULT '',
    faktura_avslut TEXT NOT NULL DEFAULT '',
    offert_rubrik TEXT NOT NULL DEFAULT 'Offert',
    offert_inledning TEXT NOT NULL DEFAULT '',
    offert_avslut TEXT NOT NULL DEFAULT '',
    offert_dagar INTEGER NOT NULL DEFAULT 30,
    offert_underskrift INTEGER NOT NULL DEFAULT 1,
    foljesedel_rubrik TEXT NOT NULL DEFAULT 'Följesedel',
    foljesedel_inledning TEXT NOT NULL DEFAULT '',
    foljesedel_avslut TEXT NOT NULL DEFAULT '',
    foljesedel_underskrift INTEGER NOT NULL DEFAULT 1,
    bestallning_rubrik TEXT NOT NULL DEFAULT 'Beställning',
    bestallning_inledning TEXT NOT NULL DEFAULT '',
    bestallning_avslut TEXT NOT NULL DEFAULT '',
    bestallning_underskrift INTEGER NOT NULL DEFAULT 0,
    faktura_logotyp TEXT NOT NULL DEFAULT '',
    offert_logotyp TEXT NOT NULL DEFAULT '',
    foljesedel_logotyp TEXT NOT NULL DEFAULT '',
    bestallning_logotyp TEXT NOT NULL DEFAULT '',
    val TEXT NOT NULL DEFAULT '{}',
    nasta_offert INTEGER NOT NULL DEFAULT 1,
    nasta_foljesedel INTEGER NOT NULL DEFAULT 1,
    visa_qr INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE dokument (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    slag TEXT NOT NULL CHECK (slag IN ('offert', 'foljesedel')),
    nummer INTEGER,
    kund_id INTEGER NOT NULL REFERENCES kund(id) ON DELETE RESTRICT,
    datum TEXT,
    giltig_till TEXT,
    svar TEXT NOT NULL DEFAULT '',
    er_referens TEXT NOT NULL DEFAULT '',
    markning TEXT NOT NULL DEFAULT '',
    leveransadress TEXT NOT NULL DEFAULT '',
    fraktsatt TEXT NOT NULL DEFAULT '',
    kolli TEXT NOT NULL DEFAULT '',
    vikt TEXT NOT NULL DEFAULT '',
    meddelande TEXT NOT NULL DEFAULT '',
    fran_id INTEGER REFERENCES dokument(id) ON DELETE SET NULL,
    faktura_id INTEGER REFERENCES faktura(id) ON DELETE SET NULL,
    kopia TEXT,
    pdf TEXT NOT NULL DEFAULT '',
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT,
    UNIQUE (foretag_id, slag, nummer)
);

CREATE TABLE dokumentrad (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    dokument_id INTEGER NOT NULL REFERENCES dokument(id) ON DELETE CASCADE,
    extern_artikel_ref TEXT NOT NULL DEFAULT '',
    article_number TEXT NOT NULL DEFAULT '',
    stock_location TEXT NOT NULL DEFAULT '',
    beskrivning TEXT NOT NULL,
    antal_tusendelar INTEGER NOT NULL DEFAULT 1000,
    enhet TEXT NOT NULL DEFAULT '',
    apris_ore INTEGER NOT NULL DEFAULT 0,
    momssats INTEGER NOT NULL DEFAULT 25
);

CREATE TABLE inventarie (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    namn TEXT NOT NULL,
    konto_id INTEGER NOT NULL DEFAULT 1220 REFERENCES konto(nummer) ON DELETE RESTRICT,
    anskaffad TEXT NOT NULL,
    anskaffning_ore INTEGER NOT NULL,
    underlag_id INTEGER UNIQUE REFERENCES underlag(id) ON DELETE RESTRICT,
    avgang TEXT NOT NULL DEFAULT '',
    avgang_datum TEXT,
    ersattning_ore INTEGER NOT NULL DEFAULT 0,
    avgang_ver_id INTEGER REFERENCES verifikation(id) ON DELETE RESTRICT,
    anteckning TEXT NOT NULL DEFAULT '',
    anvandningstid INTEGER,
    avskrivningar TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE avstamning (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    ar_id INTEGER NOT NULL REFERENCES rakenskapsar(id) ON DELETE RESTRICT,
    konto_id INTEGER NOT NULL REFERENCES konto(nummer) ON DELETE RESTRICT,
    datum TEXT NOT NULL,
    bank_ore INTEGER NOT NULL,
    bokfort_ore INTEGER NOT NULL,
    forklaring TEXT NOT NULL DEFAULT '',
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT
);

CREATE TABLE arsbokslut (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    slag TEXT NOT NULL DEFAULT 'forenklat' CHECK (slag IN ('forenklat', 'arsbokslut', 'arsredovisning')),
    ar_id INTEGER NOT NULL REFERENCES rakenskapsar(id) ON DELETE RESTRICT,
    rutor TEXT NOT NULL,
    pdf TEXT NOT NULL,
    pdf_sha256 TEXT NOT NULL,
    undertecknat_id INTEGER REFERENCES underlag(id) ON DELETE RESTRICT,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT
);

CREATE TABLE forslag (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    slag TEXT NOT NULL CHECK (slag IN ('bank', 'kvitto', 'ny', 'rattelse')),
    objekt INTEGER,
    data TEXT NOT NULL,
    motivering TEXT NOT NULL,
    varning TEXT NOT NULL DEFAULT '',
    resultat TEXT NOT NULL,
    fore TEXT,
    status TEXT NOT NULL DEFAULT 'vantar' CHECK (status IN ('vantar', 'godkant', 'avslaget', 'tillbaka')),
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT,
    via TEXT NOT NULL,
    nyckel INTEGER,
    avgjord TEXT,
    avgjord_av_id INTEGER REFERENCES anvandare(id) ON DELETE RESTRICT,
    svar TEXT NOT NULL DEFAULT '',
    verifikation_id INTEGER REFERENCES verifikation(id) ON DELETE RESTRICT
);

CREATE TABLE agarskuld (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    verifikation_id INTEGER NOT NULL REFERENCES verifikation(id) ON DELETE RESTRICT,
    person_id INTEGER REFERENCES anvandare(id) ON DELETE RESTRICT,
    namn TEXT NOT NULL,
    slag TEXT NOT NULL CHECK (slag IN ('utlagg', 'lan', 'aterbetalning', 'rattelse')),
    ore INTEGER NOT NULL
);

CREATE TABLE dokumentation (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    version INTEGER NOT NULL,
    text TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT,
    UNIQUE (foretag_id, version)
);

-- ── BFL-SKYDDSTRIGGERS (Oföränderlig räkenskapsinformation) ───────────────────

CREATE TRIGGER grundbok_ver_ej_andra BEFORE UPDATE ON verifikation
BEGIN SELECT RAISE(ABORT, 'En bokförd verifikation kan inte ändras. Gör en rättelse i stället.'); END;

CREATE TRIGGER grundbok_ver_ej_radera BEFORE DELETE ON verifikation
BEGIN SELECT RAISE(ABORT, 'En bokförd verifikation kan inte ändras. Gör en rättelse i stället.'); END;

CREATE TRIGGER grundbok_rad_ej_andra BEFORE UPDATE ON verifikationrad
BEGIN SELECT RAISE(ABORT, 'En bokförd verifikation kan inte ändras. Gör en rättelse i stället.'); END;

CREATE TRIGGER grundbok_rad_ej_radera BEFORE DELETE ON verifikationrad
BEGIN SELECT RAISE(ABORT, 'En bokförd verifikation kan inte ändras. Gör en rättelse i stället.'); END;

CREATE TRIGGER grundbok_rad_ej_i_efterhand BEFORE INSERT ON verifikationrad
WHEN NEW.verifikation_id <> (SELECT MAX(id) FROM verifikation)
BEGIN SELECT RAISE(ABORT, 'En bokförd verifikation kan inte ändras. Gör en rättelse i stället.'); END;

CREATE TRIGGER grundbok_faktura_ej_andra BEFORE UPDATE ON faktura
WHEN OLD.nummer IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'En utfärdad faktura kan inte ändras. Gör en kreditfaktura.'); END;

CREATE TRIGGER grundbok_faktura_ej_radera BEFORE DELETE ON faktura
WHEN OLD.nummer IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'En utfärdad faktura kan inte ändras. Gör en kreditfaktura.'); END;

CREATE TRIGGER grundbok_fakturarad_ej_ny BEFORE INSERT ON fakturarad
WHEN (SELECT nummer FROM faktura WHERE id = NEW.faktura_id) IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'En utfärdad faktura kan inte ändras. Gör en kreditfaktura.'); END;

CREATE TRIGGER grundbok_fakturarad_ej_andra BEFORE UPDATE ON fakturarad
WHEN (SELECT nummer FROM faktura WHERE id = OLD.faktura_id) IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'En utfärdad faktura kan inte ändras. Gör en kreditfaktura.'); END;

CREATE TRIGGER grundbok_fakturarad_ej_radera BEFORE DELETE ON fakturarad
WHEN (SELECT nummer FROM faktura WHERE id = OLD.faktura_id) IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'En utfärdad faktura kan inte ändras. Gör en kreditfaktura.'); END;

CREATE TRIGGER grundbok_handelse_ej_andra BEFORE UPDATE ON handelse
BEGIN SELECT RAISE(ABORT, 'Händelseloggen kan inte ändras.'); END;

CREATE TRIGGER grundbok_handelse_ej_radera BEFORE DELETE ON handelse
BEGIN SELECT RAISE(ABORT, 'Händelseloggen kan inte ändras.'); END;

CREATE TRIGGER grundbok_andring_ej_andra BEFORE UPDATE ON andring
BEGIN SELECT RAISE(ABORT, 'Ändringsloggen kan inte ändras.'); END;

CREATE TRIGGER grundbok_andring_ej_radera BEFORE DELETE ON andring
BEGIN SELECT RAISE(ABORT, 'Ändringsloggen kan inte ändras.'); END;

CREATE TRIGGER grundbok_koppling_ej_andra BEFORE UPDATE ON koppling
WHEN OLD.verifikation_id <> NEW.verifikation_id
  OR OLD.underlag_id IS NOT NEW.underlag_id
  OR OLD.faktura_id IS NOT NEW.faktura_id
  OR (OLD.makulerad AND NOT NEW.makulerad)
BEGIN SELECT RAISE(ABORT, 'Verifikationens underlag kan inte bytas ut.'); END;

CREATE TRIGGER grundbok_koppling_ej_radera BEFORE DELETE ON koppling
BEGIN SELECT RAISE(ABORT, 'Verifikationens underlag kan inte tas bort.'); END;

CREATE TRIGGER grundbok_underlag_ej_ny_fil BEFORE UPDATE ON underlag
WHEN OLD.fil <> NEW.fil OR OLD.sha256 <> NEW.sha256
BEGIN SELECT RAISE(ABORT, 'Underlagets fil kan inte bytas ut.'); END;

CREATE TRIGGER grundbok_avstamning_ej_andra BEFORE UPDATE ON avstamning
BEGIN SELECT RAISE(ABORT, 'En avstämning kan inte ändras. Gör en ny.'); END;

CREATE TRIGGER grundbok_avstamning_ej_radera BEFORE DELETE ON avstamning
BEGIN SELECT RAISE(ABORT, 'En avstämning kan inte tas bort.'); END;

CREATE TRIGGER grundbok_arsbokslut_ej_andra BEFORE UPDATE ON arsbokslut
WHEN OLD.undertecknat_id IS NOT NULL OR OLD.rutor <> NEW.rutor OR OLD.pdf <> NEW.pdf OR OLD.pdf_sha256 <> NEW.pdf_sha256
BEGIN SELECT RAISE(ABORT, 'Årsbokslutet kan inte ändras.'); END;

CREATE TRIGGER grundbok_arsbokslut_ej_radera BEFORE DELETE ON arsbokslut
BEGIN SELECT RAISE(ABORT, 'Årsbokslutet kan inte tas bort.'); END;

CREATE TRIGGER grundbok_dokumentation_ej_andra BEFORE UPDATE ON dokumentation
BEGIN SELECT RAISE(ABORT, 'Dokumentationen kan inte ändras.'); END;

CREATE TRIGGER grundbok_dokumentation_ej_radera BEFORE DELETE ON dokumentation
BEGIN SELECT RAISE(ABORT, 'Dokumentationen kan inte tas bort.'); END;

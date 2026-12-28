-- Egen lön i aktiebolag med en anställd (#311). Personnummer sparas aldrig.
CREATE TABLE egen_anstalld (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL UNIQUE REFERENCES foretag(id) ON DELETE RESTRICT,
    namn TEXT NOT NULL,
    fodelsedatum TEXT NOT NULL,
    manadslon_ore INTEGER NOT NULL DEFAULT 0,
    skatteavdrag_ore INTEGER NOT NULL DEFAULT 0,
    skapad TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE egen_loneutbetalning (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    anstalld_id INTEGER NOT NULL REFERENCES egen_anstalld(id) ON DELETE RESTRICT,
    ar INTEGER NOT NULL,
    manad INTEGER NOT NULL CHECK (manad BETWEEN 1 AND 12),
    utbetalningsdag TEXT NOT NULL,
    brutto_ore INTEGER NOT NULL,
    skatt_ore INTEGER NOT NULL,
    netto_ore INTEGER NOT NULL,
    arbetsgivaravgift_ore INTEGER NOT NULL,
    avgift_text TEXT NOT NULL DEFAULT '',
    bankkonto_id INTEGER NOT NULL DEFAULT 1930,
    verifikation_id INTEGER NOT NULL REFERENCES verifikation(id) ON DELETE RESTRICT,
    skatt_verifikation_id INTEGER REFERENCES verifikation(id) ON DELETE RESTRICT,
    skapad TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER REFERENCES anvandare(id) ON DELETE RESTRICT
);

CREATE INDEX idx_egen_loneutbetalning_foretag_ar ON egen_loneutbetalning(foretag_id, ar, manad);

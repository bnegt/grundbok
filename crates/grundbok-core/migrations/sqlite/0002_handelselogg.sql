-- Händelseloggen: en rad i `handelse` per kommando, och `andring` pekar på händelsen den hör till.
-- Tabellerna byggs om eftersom SQLite inte kan ta bort NOT NULL. Alla rader och id behålls.

ALTER TABLE handelse RENAME TO handelse_gammal;
ALTER TABLE andring RENAME TO andring_gammal;

CREATE TABLE handelse (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Tomt för det som inte hör till ett företag, till exempel den första användaren
    foretag_id INTEGER REFERENCES foretag(id) ON DELETE RESTRICT,
    tid TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    anvandare_id INTEGER REFERENCES anvandare(id) ON DELETE RESTRICT,
    via TEXT NOT NULL DEFAULT '',
    kommando TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'ok' CHECK (status IN ('ok', 'nekad', 'fel')),
    orsak TEXT NOT NULL DEFAULT '',
    -- Varifrån anropet kom, för anrop utan känd användare
    kalla TEXT NOT NULL DEFAULT '',
    text TEXT NOT NULL DEFAULT '',
    angrar_id INTEGER UNIQUE REFERENCES handelse(id) ON DELETE RESTRICT,
    orsakad_av_id INTEGER REFERENCES handelse(id) ON DELETE RESTRICT
);

CREATE TABLE andring (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Tomt för rader från tiden före händelseloggen
    handelse_id INTEGER REFERENCES handelse(id) ON DELETE RESTRICT,
    foretag_id INTEGER REFERENCES foretag(id) ON DELETE RESTRICT,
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

INSERT INTO handelse (id, foretag_id, tid, anvandare_id, text)
SELECT id, foretag_id, tid, anvandare_id, text FROM handelse_gammal ORDER BY id;

INSERT INTO andring (id, foretag_id, tid, anvandare_id, via, slag, objekt, handling, namn, falt, anrop, efterhand)
SELECT id, foretag_id, tid, anvandare_id, via, slag, objekt, handling, namn, falt, anrop, efterhand
FROM andring_gammal ORDER BY id;

-- Tar även med sig de gamla triggrarna och indexen, som skapas på nytt nedan
DROP TABLE handelse_gammal;
DROP TABLE andring_gammal;

CREATE INDEX idx_andring_tid ON andring(tid);
CREATE INDEX idx_andring_objekt ON andring(slag, objekt);
CREATE INDEX idx_andring_handelse ON andring(handelse_id);
CREATE INDEX idx_handelse_foretag ON handelse(foretag_id, id);

CREATE TRIGGER grundbok_handelse_ej_andra BEFORE UPDATE ON handelse
BEGIN SELECT RAISE(ABORT, 'Händelseloggen kan inte ändras.'); END;

CREATE TRIGGER grundbok_handelse_ej_radera BEFORE DELETE ON handelse
BEGIN SELECT RAISE(ABORT, 'Händelseloggen kan inte ändras.'); END;

CREATE TRIGGER grundbok_andring_ej_andra BEFORE UPDATE ON andring
BEGIN SELECT RAISE(ABORT, 'Ändringsloggen kan inte ändras.'); END;

CREATE TRIGGER grundbok_andring_ej_radera BEFORE DELETE ON andring
BEGIN SELECT RAISE(ABORT, 'Ändringsloggen kan inte ändras.'); END;

-- Så länge gamla värden utanför bokföringen sparas, i månader. 0 = för alltid.
ALTER TABLE foretag ADD COLUMN logg_manader INTEGER NOT NULL DEFAULT 12 CHECK (logg_manader >= 0);

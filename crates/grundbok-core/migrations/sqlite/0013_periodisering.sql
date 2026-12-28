-- Periodisering över årsskiftet (#328). Verifikationen ändras aldrig, så perioden sparas bredvid raden.
CREATE TABLE periodisering (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    rad_id INTEGER NOT NULL UNIQUE REFERENCES verifikationrad(id) ON DELETE RESTRICT,
    fran TEXT NOT NULL,
    tom TEXT NOT NULL CHECK (tom >= fran),
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT
);

-- Det som har bokförts på bokslutsdagen, och återföringen det nya året. `ore` är beloppet på interimskontot.
CREATE TABLE periodiseringsbokning (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    rad_id INTEGER NOT NULL REFERENCES verifikationrad(id) ON DELETE RESTRICT,
    ar_id INTEGER NOT NULL REFERENCES rakenskapsar(id) ON DELETE RESTRICT,
    interimskonto INTEGER NOT NULL,
    ore INTEGER NOT NULL,
    verifikation_id INTEGER NOT NULL UNIQUE REFERENCES verifikation(id) ON DELETE RESTRICT,
    aterforing_id INTEGER UNIQUE REFERENCES verifikation(id) ON DELETE RESTRICT,
    angrad INTEGER NOT NULL DEFAULT 0,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT
);

CREATE UNIQUE INDEX idx_periodiseringsbokning_gallande ON periodiseringsbokning(rad_id, ar_id) WHERE angrad = 0;

CREATE TRIGGER grundbok_periodiseringsbokning_ej_andra BEFORE UPDATE ON periodiseringsbokning
WHEN OLD.angrad = 1
  OR OLD.foretag_id <> NEW.foretag_id
  OR OLD.rad_id <> NEW.rad_id
  OR OLD.ar_id <> NEW.ar_id
  OR OLD.interimskonto <> NEW.interimskonto
  OR OLD.ore <> NEW.ore
  OR OLD.verifikation_id <> NEW.verifikation_id
  OR (OLD.aterforing_id IS NOT NULL AND OLD.aterforing_id IS NOT NEW.aterforing_id)
BEGIN SELECT RAISE(ABORT, 'En bokförd periodisering kan inte ändras.'); END;

CREATE TRIGGER grundbok_periodiseringsbokning_ej_radera BEFORE DELETE ON periodiseringsbokning
BEGIN SELECT RAISE(ABORT, 'En bokförd periodisering kan inte tas bort.'); END;

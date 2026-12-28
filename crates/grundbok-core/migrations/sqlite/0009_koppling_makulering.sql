-- Spårbarhet när en felaktig koppling mellan underlag och verifikation markeras som makulerad (#301).
ALTER TABLE koppling ADD COLUMN makulerad_orsak TEXT NOT NULL DEFAULT '';
ALTER TABLE koppling ADD COLUMN makulerad_av_id INTEGER REFERENCES anvandare(id) ON DELETE RESTRICT;
ALTER TABLE koppling ADD COLUMN makulerad_tid TEXT;

DROP TRIGGER IF EXISTS grundbok_koppling_ej_andra;
CREATE TRIGGER grundbok_koppling_ej_andra BEFORE UPDATE ON koppling
WHEN OLD.verifikation_id <> NEW.verifikation_id
  OR OLD.underlag_id IS NOT NEW.underlag_id
  OR OLD.faktura_id IS NOT NEW.faktura_id
  OR OLD.makulerad = 1
BEGIN SELECT RAISE(ABORT, 'Verifikationens underlag kan inte bytas ut.'); END;

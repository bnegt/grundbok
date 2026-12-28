-- Nekade och misslyckade försök räknas per företag och dygn, se `handelselogg.rs`.
CREATE INDEX idx_handelse_nekad ON handelse(foretag_id, tid) WHERE status <> 'ok';

-- Loggen är fortfarande låst. Det enda som släpps igenom är att gamla värden utanför bokföringen töms
-- efter företagets lagringstid. Vem, vad och när står kvar. `IS NOT TRUE` gör att ett NULL också stoppas.
DROP TRIGGER grundbok_andring_ej_andra;
CREATE TRIGGER grundbok_andring_ej_andra BEFORE UPDATE ON andring
WHEN (
    OLD.klass = 'fritt' AND NEW.falt = '{}' AND NEW.namn = ''
    AND NEW.id = OLD.id AND NEW.handelse_id IS OLD.handelse_id AND NEW.foretag_id IS OLD.foretag_id
    AND NEW.tid = OLD.tid AND NEW.anvandare_id IS OLD.anvandare_id AND NEW.via = OLD.via
    AND NEW.slag = OLD.slag AND NEW.objekt = OLD.objekt AND NEW.handling = OLD.handling
    AND NEW.anrop = OLD.anrop AND NEW.efterhand = OLD.efterhand AND NEW.klass = OLD.klass
    AND OLD.tid < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || CASE
        WHEN OLD.foretag_id IS NULL THEN 12
        ELSE (SELECT NULLIF(logg_manader, 0) FROM foretag WHERE id = OLD.foretag_id)
    END || ' months')
) IS NOT TRUE
BEGIN SELECT RAISE(ABORT, 'Ändringsloggen kan inte ändras.'); END;

-- Anrop från okända tas bort helt efter 12 månader. De hör inte till någon bokföring men har en adress.
DROP TRIGGER grundbok_handelse_ej_radera;
CREATE TRIGGER grundbok_handelse_ej_radera BEFORE DELETE ON handelse
WHEN (
    OLD.status <> 'ok' AND OLD.foretag_id IS NULL AND OLD.anvandare_id IS NULL
    AND OLD.tid < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-12 months')
) IS NOT TRUE
BEGIN SELECT RAISE(ABORT, 'Händelseloggen kan inte ändras.'); END;

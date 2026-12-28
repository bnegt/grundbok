-- Inställningar per AI-leverantör (egen serveradress, vald modell och valfri API-nyckel).
-- Kolumnen `api_nyckel` är dold i ändringsloggen (`loggning::TABELLER`) och returneras aldrig i klartext via API.
CREATE TABLE IF NOT EXISTS ai_installning (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE CASCADE,
    leverantor TEXT NOT NULL,
    bas_url TEXT NOT NULL DEFAULT '',
    modell TEXT NOT NULL DEFAULT '',
    api_nyckel TEXT NOT NULL DEFAULT '',
    UNIQUE (foretag_id, leverantor)
);

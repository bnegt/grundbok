-- Konteringsmallar för återkommande verifikationer (#317).
CREATE TABLE konteringsmall (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE CASCADE,
    namn TEXT NOT NULL,
    text TEXT NOT NULL DEFAULT '',
    motpart TEXT NOT NULL DEFAULT '',
    rader TEXT NOT NULL,
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (foretag_id, namn)
);
CREATE INDEX idx_konteringsmall_foretag ON konteringsmall(foretag_id);

-- Databasen loggar själv varje ändring i `andring`. Triggrarna skapas av `loggning.rs` ur schemat.

-- Händelsen som pågår i den öppna skrivtransaktionen. Tom i en sparad databas.
CREATE TABLE pagaende_handelse (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    handelse_id INTEGER NOT NULL REFERENCES handelse(id) ON DELETE RESTRICT
);

-- Styr vad som kan ångras och rensas. Tomt för rader från tiden innan databasen loggade själv.
ALTER TABLE andring ADD COLUMN klass TEXT CHECK (klass IN ('bokfort', 'regler', 'fritt'));

-- Används inte av någon fråga. Händelser söks på tid i `handelse`, och id följer tiden.
DROP INDEX idx_andring_tid;

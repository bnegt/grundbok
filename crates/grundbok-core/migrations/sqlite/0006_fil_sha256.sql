-- Lagra SHA-256 även för bankimport-filer och sparade dokument-PDF:er (7 kap. 1–2 & 6 §§ BFL).

ALTER TABLE bankimport ADD COLUMN fil_sha256 TEXT NOT NULL DEFAULT '';
ALTER TABLE dokument ADD COLUMN pdf_sha256 TEXT NOT NULL DEFAULT '';

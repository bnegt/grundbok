-- Pluginaktivering per företag (#314): godkända rättigheter och vem som aktiverade.
ALTER TABLE extern_modul ADD COLUMN ratter TEXT NOT NULL DEFAULT '[]';
ALTER TABLE extern_modul ADD COLUMN aktiverad_av_id INTEGER REFERENCES anvandare(id);

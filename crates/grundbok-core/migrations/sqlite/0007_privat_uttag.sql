-- Markering för egna uttag som är rent privata (hjälplista i enskild firma, påverkar inte bokföringen).

ALTER TABLE banktransaktion ADD COLUMN privat_uttag INTEGER NOT NULL DEFAULT 0;

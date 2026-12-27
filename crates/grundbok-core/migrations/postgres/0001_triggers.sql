-- Grundbok: PostgreSQL-motsvarighet för BFL-skyddstriggers.
-- Schema-tabellerna skapas med motsvarande typer (BIGSERIAL, BIGINT, BOOLEAN, TIMESTAMPTZ, JSONB).

CREATE OR REPLACE FUNCTION grundbok_neka() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION '%', TG_ARGV[0];
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION grundbok_rad_ej_i_efterhand() RETURNS trigger AS $$
DECLARE
    max_id BIGINT;
BEGIN
    SELECT MAX(id) INTO max_id FROM verifikation;
    IF NEW.verifikation_id <> max_id THEN
        RAISE EXCEPTION 'En bokförd verifikation kan inte ändras. Gör en rättelse i stället.';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION grundbok_fakturarad_skydd() RETURNS trigger AS $$
DECLARE
    f_nr INTEGER;
    fid BIGINT;
BEGIN
    fid := COALESCE(OLD.faktura_id, NEW.faktura_id);
    SELECT nummer INTO f_nr FROM faktura WHERE id = fid;
    IF f_nr IS NOT NULL THEN
        RAISE EXCEPTION 'En utfärdad faktura kan inte ändras. Gör en kreditfaktura.';
    END IF;
    IF TG_OP = 'DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

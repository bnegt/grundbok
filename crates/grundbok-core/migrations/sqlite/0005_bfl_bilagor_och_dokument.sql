-- BFL-skydd på databasnivå för bilagor, bokförda/obetalda underlag och utfärdade följesedlar (7 kap. 1–2 §§ BFL).

CREATE TRIGGER grundbok_underlag_ej_radera BEFORE DELETE ON underlag
WHEN OLD.status IN ('bokford', 'bilaga', 'obetald')
BEGIN
    SELECT RAISE(ABORT, 'BFL: bokfört underlag, bilaga eller obetald leverantörsfaktura får inte raderas');
END;

CREATE TRIGGER grundbok_foljesedel_ej_radera BEFORE DELETE ON dokument
WHEN OLD.nummer IS NOT NULL AND OLD.slag = 'foljesedel'
BEGIN
    SELECT RAISE(ABORT, 'BFL: utfärdad följesedel får inte raderas');
END;

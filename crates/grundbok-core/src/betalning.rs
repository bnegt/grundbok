//! Betalning av kund- och leverantörsfakturor (hel, delbetalning, bankrad, växelkurs och kundförlust).

use chrono::NaiveDate;

use crate::bank::Banktransaktion;
use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::faktura::{fakturasummor, rader_efter_kredit, Faktura, Kund};
use crate::foretag::{alla_konton, hamta_foretag, Foretag};
use crate::kontoplan;
use crate::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader};
use crate::types::{avrunda_kvot, Fel, Metod, Ore, Result};
use crate::underlag::{kopsrader, privat_betalare, registrera_utlagg_tx, PrivatBetalare, Underlag};

/// Högsta tillåtna växelkursskillnad i procent av kvarvarande belopp vid slutbetalning.
pub const MAX_KURSSKILLNAD_PROCENT: i64 = 3;

fn ar_utlandsk_kund(land: &str) -> bool {
    let l = land.trim();
    !l.is_empty() && !l.eq_ignore_ascii_case("SE") && !l.eq_ignore_ascii_case("Sverige")
}

fn ar_utlandsk_valuta(valuta: &str) -> bool {
    let v = valuta.trim();
    !v.is_empty() && !v.eq_ignore_ascii_case("SEK")
}

fn validera_kursskillnad_kund(land: &str, kvar: Ore, diff: Ore) -> Result<()> {
    if diff.is_zero() {
        return Ok(());
    }
    if !ar_utlandsk_kund(land) {
        return Err(Fel::regel(
            "Växelkursskillnad kan bara bokföras för utländsk kund. Registrera delbetalning eller kundförlust i stället.",
        ));
    }
    if i128::from(diff.raw().abs()) * 100 > i128::from(kvar.raw()) * i128::from(MAX_KURSSKILLNAD_PROCENT) {
        return Err(Fel::regel(format!(
            "Skillnaden ({} kr) överstiger tillåten växelkursskillnad ({MAX_KURSSKILLNAD_PROCENT} %). Registrera delbetalning eller kundförlust i stället.",
            diff.abs().kr()
        )));
    }
    Ok(())
}

fn validera_kursskillnad_lev(valuta: &str, kvar: Ore, diff: Ore) -> Result<()> {
    if diff.is_zero() {
        return Ok(());
    }
    if !ar_utlandsk_valuta(valuta) {
        return Err(Fel::regel(
            "Växelkursskillnad kan bara bokföras för leverantörsfaktura i utländsk valuta (inte SEK). Registrera delbetalning i stället.",
        ));
    }
    if i128::from(diff.raw().abs()) * 100 > i128::from(kvar.raw()) * i128::from(MAX_KURSSKILLNAD_PROCENT) {
        return Err(Fel::regel(format!(
            "Skillnaden ({} kr) överstiger tillåten växelkursskillnad ({MAX_KURSSKILLNAD_PROCENT} %). Registrera delbetalning i stället.",
            diff.abs().kr()
        )));
    }
    Ok(())
}

/// Rader som visar hur mycket av en faktura som är reglerat: pengarna in eller ut på banken plus
/// kursskillnaden. Utan kursskillnaden ser en slutbetald faktura ut att ha en rest kvar.
pub(crate) const REGLERAT: &str =
    "(r.konto_id BETWEEN 1900 AND 1999 OR r.konto_id IN (3960, 7960))";

/// Raden betalar en faktura som varit obetald, från banken eller med ägarens, en delägares eller en persons egna pengar.
/// Ett köp som betalades privat direkt har aldrig varit en skuld, även om verifikationen rättats en senare dag.
/// Kräver att frågan läser `underlag`.
pub(crate) const LEV_BETALKONTO: &str =
    "(r.konto_id BETWEEN 1900 AND 1999 OR (r.konto_id IN (2018, 2028, 2038, 2048, 2893) AND betalt_med <> 'privat'))";

/// Som [`REGLERAT`], för leverantörsfakturor.
pub(crate) const LEV_REGLERAT: &str =
    "(r.konto_id BETWEEN 1900 AND 1999 OR r.konto_id IN (2018, 2028, 2038, 2048, 2893, 3960, 7960))";

/// Villkor för de verifikationer som gällde i böckerna en viss dag. `n` är numret på frågans parameter för dagen.
/// En rättelse makulerar kopplingen direkt, men den rättade verifikationen gäller fram till rättelsens datum.
pub(crate) fn galler_per(n: u8) -> String {
    format!(
        "v.datum <= ?{n} AND (k.makulerad = 0 OR EXISTS ( \
           SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id AND x.datum > ?{n}))"
    )
}

/// Varifrån en leverantörsfaktura betalas.
#[derive(Debug, Clone, Copy)]
pub enum Betalkalla {
    Bank { konto: Option<u16>, bankrad_id: Option<i64> },
    /// `person_id` i ett aktiebolag, `delagare_id` i ett handels- eller kommanditbolag.
    Privat { person_id: Option<i64>, delagare_id: Option<i64> },
}

/// Väljer bankkonto för en betalning. Kommer den från en bankrad måste belopp, datum och konto stämma med raden.
pub(crate) async fn valj_bankkonto_tx(
    conn: &mut sqlx::SqliteConnection,
    foretag_id: i64,
    bankrad_id: Option<i64>,
    bankkonto: Option<u16>,
    datum: NaiveDate,
    pa_banken: Ore,
) -> Result<u16> {
    let Some(bankrad_id) = bankrad_id else {
        let konto = bankkonto.unwrap_or(kontoplan::BANK);
        if !(1900..=1999).contains(&konto) {
            return Err(Fel::regel(format!(
                "Konto {konto} är inget bankkonto. Välj ett konto mellan 1900 och 1999."
            )));
        }
        return Ok(konto);
    };
    let rad: Banktransaktion = sqlx::query_as(
        "SELECT t.* FROM banktransaktion t \
         JOIN bankimport i ON i.id = t.imp_id \
         WHERE t.id = ? AND i.foretag_id = ?",
    )
    .bind(bankrad_id)
    .bind(foretag_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| Fel::saknas("Bankraden finns inte"))?;
    if rad.status != "ny" {
        return Err(Fel::konflikt("Bankraden är redan hanterad"));
    }
    if rad.ore != pa_banken.raw() {
        return Err(Fel::regel(format!(
            "Beloppet stämmer inte med bankraden, som är på {} kr",
            Ore(rad.ore).kr()
        )));
    }
    if rad.datum != datum.format("%Y-%m-%d").to_string() {
        return Err(Fel::regel(format!(
            "Datumet stämmer inte med bankraden, som är från {}",
            rad.datum
        )));
    }
    let (konto,): (i64,) = sqlx::query_as("SELECT konto_id FROM bankimport WHERE id = ?")
        .bind(rad.imp_id)
        .fetch_one(&mut *conn)
        .await?;
    let konto = konto as u16;
    if bankkonto.is_some_and(|valt| valt != konto) {
        return Err(Fel::regel(format!("Bankraden hör till konto {konto}")));
    }
    Ok(konto)
}

/// Sätter ett bokfört underlag till `obetald` så länge något återstår att betala, annars `bokford`.
/// Underlag utan aktiv koppling lämnas orörda.
pub(crate) async fn uppdatera_betalstatus_tx(
    tx: &mut SkrivTx<'_>,
    foretag_id: i64,
    underlag_id: i64,
) -> Result<()> {
    let (kopplingar, rader_2440, saldo_2440, reglerat): (i64, i64, i64, i64) =
        sqlx::query_as(&format!(
            "SELECT COUNT(DISTINCT k.id), \
                    COALESCE(SUM(r.konto_id = 2440), 0), \
                    COALESCE(SUM(CASE WHEN r.konto_id = 2440 THEN r.ore END), 0), \
                    COALESCE(SUM(CASE WHEN {LEV_REGLERAT} THEN -r.ore END), 0) \
             FROM koppling k JOIN verifikationrad r ON r.verifikation_id = k.verifikation_id \
             WHERE k.underlag_id = ? AND k.makulerad = 0"
        ))
        .bind(underlag_id)
        .fetch_one(&mut **tx)
        .await?;
    if kopplingar == 0 {
        return Ok(());
    }
    let (total,): (Option<i64>,) =
        sqlx::query_as("SELECT total_ore FROM underlag WHERE id = ? AND foretag_id = ?")
            .bind(underlag_id)
            .bind(foretag_id)
            .fetch_one(&mut **tx)
            .await?;
    let aterstar = if rader_2440 > 0 {
        saldo_2440 < 0
    } else {
        reglerat > 0 && total.is_some_and(|t| reglerat < t)
    };
    sqlx::query("UPDATE underlag SET status = ? WHERE id = ? AND foretag_id = ? AND status <> 'bilaga'")
        .bind(if aterstar { "obetald" } else { "bokford" })
        .bind(underlag_id)
        .bind(foretag_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Registrerar hel- eller delbetalning av en kundfaktura (fakturerings- och kontantmetoden),
/// valfritt kopplad till en bankrad och med automatisk växelkursskillnad vid `slutbetalning`.
#[allow(clippy::too_many_arguments)]
pub async fn betala_kundfaktura(
    db: &Db,
    ctx: &ForetagCtx,
    faktura_id: i64,
    datum: NaiveDate,
    belopp: Ore,
    bankkonto: Option<u16>,
    bankrad_id: Option<i64>,
    slutbetalning: bool,
) -> Result<VerifikationMedRader> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "betala_kundfaktura").await?;
    let ut = betala_kundfaktura_tx(&mut tx, &konton, ctx, faktura_id, datum, belopp, bankkonto, bankrad_id, slutbetalning).await?;
    tx.commit().await?;
    Ok(ut)
}

/// Som [`betala_kundfaktura`], i en pågående transaktion.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn betala_kundfaktura_tx(
    tx: &mut crate::db::SkrivTx<'_>,
    konton: &std::collections::BTreeMap<u16, crate::foretag::Konto>,
    ctx: &ForetagCtx,
    faktura_id: i64,
    datum: NaiveDate,
    belopp: Ore,
    bankkonto: Option<u16>,
    bankrad_id: Option<i64>,
    slutbetalning: bool,
) -> Result<VerifikationMedRader> {
    if belopp.raw() <= 0 {
        return Err(Fel::regel("Betalningsbeloppet måste vara större än noll"));
    }
    let foretag = sqlx::query_as::<_, Foretag>("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut **tx)
        .await?;

    let f: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ? AND foretag_id = ?")
        .bind(faktura_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Fakturan finns inte"))?;
    let Some(nr) = f.nummer else {
        return Err(Fel::regel("Fakturan är inte utfärdad ännu"));
    };
    if let Some(ref f_datum_str) = f.datum {
        let f_datum = NaiveDate::parse_from_str(f_datum_str, "%Y-%m-%d")
            .map_err(|_| Fel::regel("Ogiltigt fakturadatum"))?;
        if datum < f_datum {
            return Err(Fel::regel(format!(
                "Betalningsdatum ({datum}) kan inte vara före fakturadatum ({f_datum_str})"
            )));
        }
    }
    let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
        .bind(f.kund_id)
        .fetch_one(&mut **tx)
        .await?;
    // Det som återstår av fakturan efter kreditfakturor
    let summor = fakturasummor(&rader_efter_kredit(tx, f.id, None).await?);

    let bank_konto =
        valj_bankkonto_tx(tx, ctx.id(), bankrad_id, bankkonto, datum, belopp).await?;

    let mut vrader = vec![NyRad {
        konto: bank_konto,
        ore: belopp,
    }];

    let (antal_1510, bokf_1510): (i64, Option<i64>) = sqlx::query_as(
        "SELECT COUNT(*), SUM(r.ore) FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         JOIN koppling k ON k.verifikation_id = v.id \
         WHERE k.faktura_id = ? AND k.makulerad = 0 AND r.konto_id = ?",
    )
    .bind(f.id)
    .bind(i64::from(kontoplan::KUNDFORDRAN))
    .fetch_one(&mut **tx)
    .await?;
    let kvar_1510 = Ore(bokf_1510.unwrap_or(0));

    // Vid faktureringsmetoden – eller när en obetald kontantmetodsfaktura tagits upp på 1510 vid bokslut –
    // regleras betalningen mot 1510.
    if foretag.bokforingsmetod() == Metod::Faktura || antal_1510 > 0 {
        let kvar = kvar_1510;
        if kvar.raw() <= 0 {
            return Err(Fel::konflikt("Fakturan är redan slutbetald"));
        }
        if !slutbetalning && belopp.raw() > kvar.raw() {
            return Err(Fel::regel(
                "Beloppet överstiger kvarvarande fordran. Markera som slutbetalning vid växelkursskillnad.",
            ));
        }
        let kredit_1510 = if slutbetalning { kvar } else { belopp };
        vrader.push(NyRad {
            konto: kontoplan::KUNDFORDRAN,
            ore: -kredit_1510,
        });
        let diff = belopp - kredit_1510;
        validera_kursskillnad_kund(&kund.land, kvar, diff)?;
        if diff.raw() > 0 {
            vrader.push(NyRad {
                konto: kontoplan::KURSVINST,
                ore: -diff,
            });
        } else if diff.raw() < 0 {
            vrader.push(NyRad {
                konto: kontoplan::KURSFORLUST,
                ore: -diff,
            });
        }
    } else {
        let (redan_betalt,): (Option<i64>,) = sqlx::query_as(&format!(
            "SELECT SUM(r.ore) FROM verifikationrad r \
             JOIN koppling k ON k.verifikation_id = r.verifikation_id \
             WHERE k.faktura_id = ? AND k.makulerad = 0 AND {REGLERAT}"
        ))
        .bind(f.id)
        .fetch_one(&mut **tx)
        .await?;
        let kvar = summor.total - Ore(redan_betalt.unwrap_or(0));
        if kvar.raw() <= 0 {
            return Err(Fel::konflikt("Fakturan är redan slutbetald"));
        }
        if !slutbetalning && belopp.raw() > kvar.raw() {
            return Err(Fel::regel(
                "Beloppet överstiger kvarvarande fakturabelopp. Markera som slutbetalning vid växelkursskillnad.",
            ));
        }
        let faktura_del = if slutbetalning { kvar } else { belopp };
        let total_raw = i128::from(summor.total.raw()).max(1);
        let mut fordelat = 0i64;
        let antal_satser = summor.satser.len();
        for (idx, (sats, netto, moms)) in summor.satser.iter().enumerate() {
            let (fk, mk) = kontoplan::forsaljningskonton(*sats).unwrap_or((3004, 2611));
            let del_moms = if moms.is_zero() {
                0
            } else {
                avrunda_kvot(i128::from(moms.raw()) * i128::from(faktura_del.raw()), total_raw)
            };
            let del_netto = if idx + 1 == antal_satser {
                faktura_del.raw() - fordelat - del_moms
            } else {
                avrunda_kvot(i128::from(netto.raw()) * i128::from(faktura_del.raw()), total_raw)
            };
            fordelat += del_netto + del_moms;
            if del_netto != 0 {
                vrader.push(NyRad {
                    konto: fk,
                    ore: Ore(-del_netto),
                });
            }
            if del_moms != 0 {
                vrader.push(NyRad {
                    konto: mk,
                    ore: Ore(-del_moms),
                });
            }
        }
        let diff = belopp - faktura_del;
        validera_kursskillnad_kund(&kund.land, kvar, diff)?;
        if diff.raw() > 0 {
            vrader.push(NyRad {
                konto: kontoplan::KURSVINST,
                ore: -diff,
            });
        } else if diff.raw() < 0 {
            vrader.push(NyRad {
                konto: kontoplan::KURSFORLUST,
                ore: -diff,
            });
        }
    }

    let ver = tjanst::bokfor_tx(
        tx,
        konton,
        ctx,
        &NyVerifikation {
            datum,
            text: format!("Betalning faktura {nr} från {}", kund.namn),
            motpart: kund.namn,
            hanvisning: format!("Faktura {nr}"),
            kalla: if bankrad_id.is_some() {
                "bank".to_string()
            } else {
                "manuell".to_string()
            },
            rader: vrader,
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await?;

    sqlx::query("INSERT INTO koppling (verifikation_id, faktura_id, skapad_av_id) VALUES (?, ?, ?)")
        .bind(ver.verifikation.id)
        .bind(f.id)
        .bind(ctx.actor.user_id)
        .execute(&mut **tx)
        .await?;

    if let Some(bid) = bankrad_id {
        sqlx::query("UPDATE banktransaktion SET status = 'bokford', verifikation_id = ? WHERE id = ?")
            .bind(ver.verifikation.id)
            .bind(bid)
            .execute(&mut **tx)
            .await?;
    }

    Ok(ver)
}

/// Bokför konstaterad kundförlust (6351 + proportionell momsjustering mot 1510) vid faktureringsmetoden.
pub async fn bokfor_kundforlust(
    db: &Db,
    ctx: &ForetagCtx,
    faktura_id: i64,
    datum: NaiveDate,
    belopp: Option<Ore>,
    anledning: &str,
) -> Result<VerifikationMedRader> {
    let foretag = hamta_foretag(db, ctx.id()).await?;
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_kundforlust").await?;

    let f: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ? AND foretag_id = ?")
        .bind(faktura_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Fakturan finns inte"))?;
    let Some(nr) = f.nummer else {
        return Err(Fel::regel("Fakturan är inte utfärdad ännu"));
    };
    if let Some(ref f_datum_str) = f.datum {
        let f_datum = NaiveDate::parse_from_str(f_datum_str, "%Y-%m-%d")
            .map_err(|_| Fel::regel("Ogiltigt fakturadatum"))?;
        if datum < f_datum {
            return Err(Fel::regel(format!(
                "Kundförlustdatum ({datum}) kan inte vara före fakturadatum ({f_datum_str})"
            )));
        }
    }
    let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
        .bind(f.kund_id)
        .fetch_one(&mut *tx)
        .await?;
    // Det som återstår av fakturan efter kreditfakturor
    let summor = fakturasummor(&rader_efter_kredit(&mut tx, f.id, None).await?);

    let (bokf_1510,): (Option<i64>,) = sqlx::query_as(
        "SELECT SUM(r.ore) FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         JOIN koppling k ON k.verifikation_id = v.id \
         WHERE k.faktura_id = ? AND k.makulerad = 0 AND r.konto_id = ?",
    )
    .bind(f.id)
    .bind(i64::from(kontoplan::KUNDFORDRAN))
    .fetch_one(&mut *tx)
    .await?;
    let kvar = Ore(bokf_1510.unwrap_or(0));
    if kvar.raw() <= 0 {
        if foretag.bokforingsmetod() == Metod::Kontant {
            return Err(Fel::regel(
                "Vid kontantmetoden bokförs kundförlust bara på en fordran som tagits upp vid bokslut",
            ));
        }
        return Err(Fel::konflikt("Fakturan har ingen kvarvarande kundfordran"));
    }

    let forlust = belopp.unwrap_or(kvar);
    if forlust.raw() <= 0 || forlust.raw() > kvar.raw() {
        return Err(Fel::regel(
            "Kundförlusten måste vara större än noll och högst kvarvarande fordran",
        ));
    }

    let total_raw = i128::from(summor.total.raw()).max(1);
    let mut vrader = vec![NyRad {
        konto: kontoplan::KUNDFORDRAN,
        ore: -forlust,
    }];
    let mut moms_summa = 0i64;
    for (sats, _netto, moms) in &summor.satser {
        if !moms.is_zero() {
            let del_moms = avrunda_kvot(i128::from(moms.raw()) * i128::from(forlust.raw()), total_raw);
            if del_moms != 0 {
                let (_fk, mk) = kontoplan::forsaljningskonton(*sats).unwrap_or((3004, 2611));
                vrader.push(NyRad {
                    konto: mk,
                    ore: Ore(del_moms),
                });
                moms_summa += del_moms;
            }
        }
    }
    let netto_forlust = forlust.raw() - moms_summa;
    if netto_forlust != 0 {
        vrader.push(NyRad {
            konto: kontoplan::KUNDFORLUST,
            ore: Ore(netto_forlust),
        });
    }

    let text = if anledning.trim().is_empty() {
        format!("Konstaterad kundförlust faktura {nr}")
    } else {
        format!("Konstaterad kundförlust faktura {nr}: {}", anledning.trim())
    };
    let ver = tjanst::bokfor_tx(
        &mut tx,
        &konton,
        ctx,
        &NyVerifikation {
            datum,
            text,
            motpart: kund.namn,
            hanvisning: format!("Faktura {nr}"),
            kalla: "kundforlust".to_string(),
            rader: vrader,
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await?;

    sqlx::query("INSERT INTO koppling (verifikation_id, faktura_id, skapad_av_id) VALUES (?, ?, ?)")
        .bind(ver.verifikation.id)
        .bind(f.id)
        .bind(ctx.actor.user_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(ver)
}

/// Som [`betala_leverantorsfaktura_fran`], från banken.
#[allow(clippy::too_many_arguments)]
pub async fn betala_leverantorsfaktura(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    datum: NaiveDate,
    belopp: Ore,
    bankkonto: Option<u16>,
    bankrad_id: Option<i64>,
    slutbetalning: bool,
    kostnadskonto: Option<u16>,
) -> Result<VerifikationMedRader> {
    let kalla = Betalkalla::Bank { konto: bankkonto, bankrad_id };
    betala_leverantorsfaktura_fran(db, ctx, underlag_id, datum, belopp, kalla, slutbetalning, kostnadskonto).await
}

/// Registrerar hel- eller delbetalning av en leverantörsfaktura (`underlag`), från banken eller med privata pengar,
/// både mot bokförd skuld på 2440 och direkt vid kontantmetoden, med valfri bankrad och växelkurs.
#[allow(clippy::too_many_arguments)]
pub async fn betala_leverantorsfaktura_fran(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    datum: NaiveDate,
    belopp: Ore,
    kalla: Betalkalla,
    slutbetalning: bool,
    kostnadskonto: Option<u16>,
) -> Result<VerifikationMedRader> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "betala_leverantorsfaktura").await?;
    let ut = betala_leverantorsfaktura_fran_tx(&mut tx, &konton, ctx, underlag_id, datum, belopp, kalla, slutbetalning, kostnadskonto).await?;
    tx.commit().await?;
    Ok(ut)
}

/// Som [`betala_leverantorsfaktura_fran`], i en pågående transaktion.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn betala_leverantorsfaktura_fran_tx(
    tx: &mut crate::db::SkrivTx<'_>,
    konton: &std::collections::BTreeMap<u16, crate::foretag::Konto>,
    ctx: &ForetagCtx,
    underlag_id: i64,
    datum: NaiveDate,
    belopp: Ore,
    kalla: Betalkalla,
    slutbetalning: bool,
    kostnadskonto: Option<u16>,
) -> Result<VerifikationMedRader> {
    if belopp.raw() <= 0 {
        return Err(Fel::regel("Betalningsbeloppet måste vara större än noll"));
    }
    let foretag: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut **tx)
        .await?;

    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(underlag_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    if u.status == "bilaga" {
        return Err(Fel::regel("Underlaget är markerat som bilaga. Spara uppgifterna först."));
    }

    let (bankrad_id, betalare) = match kalla {
        Betalkalla::Bank { konto, bankrad_id } => {
            let konto = valj_bankkonto_tx(tx, ctx.id(), bankrad_id, konto, datum, -belopp).await?;
            (bankrad_id, PrivatBetalare { konto, delagare_id: None, utlagg_av: None })
        }
        Betalkalla::Privat { person_id, delagare_id } => {
            (None, privat_betalare(tx, ctx, foretag.bolagsform(), person_id, delagare_id).await?)
        }
    };
    let bank_konto = betalare.konto;

    let (bokf_2440_raw,): (Option<i64>,) = sqlx::query_as(
        "SELECT SUM(r.ore) FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         JOIN koppling k ON k.verifikation_id = v.id \
         WHERE k.underlag_id = ? AND k.makulerad = 0 AND r.konto_id = ?",
    )
    .bind(u.id)
    .bind(i64::from(kontoplan::LEVSKULD))
    .fetch_one(&mut **tx)
    .await?;
    // Skuld på 2440 ligger i kredit (negativt), så kvarvarande skuld är -bokf_2440_raw
    let kvar_2440 = Ore(-bokf_2440_raw.unwrap_or(0));

    let mut vrader = Vec::new();

    if kvar_2440.raw() > 0 {
        if !slutbetalning && belopp.raw() > kvar_2440.raw() {
            return Err(Fel::regel(
                "Beloppet överstiger kvarvarande leverantörsskuld. Markera som slutbetalning vid växelkursskillnad.",
            ));
        }
        let debet_2440 = if slutbetalning { kvar_2440 } else { belopp };
        vrader.push(NyRad {
            konto: kontoplan::LEVSKULD,
            ore: debet_2440,
        });
        vrader.push(NyRad {
            konto: bank_konto,
            ore: -belopp,
        });
        let diff = belopp - debet_2440;
        validera_kursskillnad_lev(&u.valuta, kvar_2440, diff)?;
        if diff.raw() > 0 {
            vrader.push(NyRad {
                konto: kontoplan::KURSFORLUST,
                ore: diff,
            });
        } else if diff.raw() < 0 {
            vrader.push(NyRad {
                konto: kontoplan::KURSVINST,
                ore: diff,
            });
        }
    } else {
        // Kontantmetoden (ej bokförd på 2440): bokför kostnad + proportionell moms mot bank
        if u.status == "bokford" {
            return Err(Fel::konflikt("Leverantörsfakturan är redan slutbetald"));
        }
        let total = Ore(u.total_ore.unwrap_or(belopp.raw()));
        let (redan_betalt,): (Option<i64>,) = sqlx::query_as(&format!(
            "SELECT SUM(-r.ore) FROM verifikationrad r \
             JOIN koppling k ON k.verifikation_id = r.verifikation_id \
             WHERE k.underlag_id = ? AND k.makulerad = 0 AND {LEV_REGLERAT}"
        ))
        .bind(u.id)
        .fetch_one(&mut **tx)
        .await?;
        let kvar = total - Ore(redan_betalt.unwrap_or(0));
        if kvar.raw() <= 0 {
            return Err(Fel::konflikt("Leverantörsfakturan är redan slutbetald"));
        }
        if !slutbetalning && belopp.raw() > kvar.raw() {
            return Err(Fel::regel(
                "Beloppet överstiger kvarvarande fakturabelopp. Markera som slutbetalning vid växelkursskillnad.",
            ));
        }
        let del = if slutbetalning { kvar } else { belopp };
        let moms_del = if u.moms_ore > 0 && total.raw() > 0 {
            avrunda_kvot(i128::from(u.moms_ore) * i128::from(del.raw()), i128::from(total.raw()))
        } else {
            0
        };
        vrader.extend(kopsrader(konton, foretag.momsregistrerad, &u.kontering(total, kostnadskonto)?, total - kvar, del, Ore(moms_del))?);
        vrader.push(NyRad {
            konto: bank_konto,
            ore: -belopp,
        });
        let diff = belopp - del;
        validera_kursskillnad_lev(&u.valuta, kvar, diff)?;
        if diff.raw() > 0 {
            vrader.push(NyRad {
                konto: kontoplan::KURSFORLUST,
                ore: diff,
            });
        } else if diff.raw() < 0 {
            vrader.push(NyRad {
                konto: kontoplan::KURSVINST,
                ore: diff,
            });
        }
    }

    let motpart = if u.leverantor.trim().is_empty() {
        u.filnamn.clone()
    } else {
        u.leverantor.clone()
    };
    let ver = tjanst::bokfor_tx(
        tx,
        konton,
        ctx,
        &NyVerifikation {
            datum,
            text: format!("Betalning leverantörsfaktura {}", motpart),
            motpart,
            hanvisning: u.filnamn.clone(),
            kalla: if bankrad_id.is_some() {
                "bank".to_string()
            } else {
                "manuell".to_string()
            },
            rader: vrader,
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await?;

    sqlx::query("INSERT INTO koppling (verifikation_id, underlag_id, skapad_av_id) VALUES (?, ?, ?)")
        .bind(ver.verifikation.id)
        .bind(u.id)
        .bind(ctx.actor.user_id)
        .execute(&mut **tx)
        .await?;

    if let Some(person) = &betalare.utlagg_av {
        registrera_utlagg_tx(tx, ctx, ver.verifikation.id, person, -belopp).await?;
    }
    uppdatera_betalstatus_tx(tx, ctx.id(), u.id).await?;

    if let Some(bid) = bankrad_id {
        sqlx::query("UPDATE banktransaktion SET status = 'bokford', verifikation_id = ? WHERE id = ?")
            .bind(ver.verifikation.id)
            .bind(bid)
            .execute(&mut **tx)
            .await?;
    }

    Ok(ver)
}

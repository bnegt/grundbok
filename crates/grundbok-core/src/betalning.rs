//! Betalning av kund- och leverantörsfakturor (hel, delbetalning, bankrad, växelkurs och kundförlust).

use chrono::NaiveDate;

use crate::bank::Banktransaktion;
use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::faktura::{fakturasummor, Faktura, FakturaRad, Kund};
use crate::foretag::{alla_konton, hamta_foretag};
use crate::kontoplan;
use crate::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader};
use crate::types::{avrunda_kvot, Fel, Metod, Ore, Result};
use crate::underlag::Underlag;

async fn hamta_bankrad_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    foretag_id: i64,
    bankrad_id: i64,
) -> Result<(Banktransaktion, u16)> {
    let rad: Banktransaktion = sqlx::query_as(
        "SELECT t.* FROM banktransaktion t \
         JOIN bankimport i ON i.id = t.imp_id \
         WHERE t.id = ? AND i.foretag_id = ?",
    )
    .bind(bankrad_id)
    .bind(foretag_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| Fel::saknas("Bankraden finns inte"))?;
    if rad.status != "ny" {
        return Err(Fel::konflikt("Bankraden är redan hanterad"));
    }
    let (bk,): (i64,) = sqlx::query_as("SELECT konto_id FROM bankimport WHERE id = ?")
        .bind(rad.imp_id)
        .fetch_one(&mut **tx)
        .await?;
    Ok((rad, bk as u16))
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
    if belopp.raw() <= 0 {
        return Err(Fel::regel("Betalningsbeloppet måste vara större än noll"));
    }
    let foretag = hamta_foretag(db, ctx.id()).await?;
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_write().await?;

    let f: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ? AND foretag_id = ?")
        .bind(faktura_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Fakturan finns inte"))?;
    let Some(nr) = f.nummer else {
        return Err(Fel::regel("Fakturan är inte utfärdad ännu"));
    };
    let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
        .bind(f.kund_id)
        .fetch_one(&mut *tx)
        .await?;
    let frader: Vec<FakturaRad> =
        sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ? ORDER BY id")
            .bind(f.id)
            .fetch_all(&mut *tx)
            .await?;
    let summor = fakturasummor(&frader);

    let bank_konto = if let Some(bid) = bankrad_id {
        let (_rad, bk) = hamta_bankrad_tx(&mut tx, ctx.id(), bid).await?;
        bankkonto.unwrap_or(bk)
    } else {
        bankkonto.unwrap_or(kontoplan::BANK)
    };

    let mut vrader = vec![NyRad {
        konto: bank_konto,
        ore: belopp,
    }];

    match foretag.bokforingsmetod() {
        Metod::Faktura => {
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
        Metod::Kontant => {
            let (redan_betalt,): (Option<i64>,) = sqlx::query_as(
                "SELECT SUM(r.ore) FROM verifikationrad r \
                 JOIN verifikation v ON v.id = r.verifikation_id \
                 JOIN koppling k ON k.verifikation_id = v.id \
                 WHERE k.faktura_id = ? AND k.makulerad = 0 AND r.konto_id BETWEEN 1900 AND 1999",
            )
            .bind(f.id)
            .fetch_one(&mut *tx)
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
    }

    let ver = tjanst::bokfor_tx(
        &mut tx,
        &konton,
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
        .execute(&mut *tx)
        .await?;

    if let Some(bid) = bankrad_id {
        sqlx::query("UPDATE banktransaktion SET status = 'bokford', verifikation_id = ? WHERE id = ?")
            .bind(ver.verifikation.id)
            .bind(bid)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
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
    if foretag.bokforingsmetod() != Metod::Faktura {
        return Err(Fel::regel(
            "Kundförlust bokförs bara i faktureringsmetoden (i kontantmetoden finns ingen bokförd kundfordran)",
        ));
    }
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_write().await?;

    let f: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ? AND foretag_id = ?")
        .bind(faktura_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Fakturan finns inte"))?;
    let Some(nr) = f.nummer else {
        return Err(Fel::regel("Fakturan är inte utfärdad ännu"));
    };
    let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
        .bind(f.kund_id)
        .fetch_one(&mut *tx)
        .await?;
    let frader: Vec<FakturaRad> =
        sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ? ORDER BY id")
            .bind(f.id)
            .fetch_all(&mut *tx)
            .await?;
    let summor = fakturasummor(&frader);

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
            kalla: "manuell".to_string(),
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

/// Registrerar hel- eller delbetalning av en leverantörsfaktura (`underlag`),
/// både mot bokförd skuld på 2440 och direkt vid kontantmetoden, med valfri bankrad och växelkurs.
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
    if belopp.raw() <= 0 {
        return Err(Fel::regel("Betalningsbeloppet måste vara större än noll"));
    }
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_write().await?;

    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(underlag_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;

    let bank_konto = if let Some(bid) = bankrad_id {
        let (_rad, bk) = hamta_bankrad_tx(&mut tx, ctx.id(), bid).await?;
        bankkonto.unwrap_or(bk)
    } else {
        bankkonto.unwrap_or(kontoplan::BANK)
    };

    let (bokf_2440_raw,): (Option<i64>,) = sqlx::query_as(
        "SELECT SUM(r.ore) FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         JOIN koppling k ON k.verifikation_id = v.id \
         WHERE k.underlag_id = ? AND k.makulerad = 0 AND r.konto_id = ?",
    )
    .bind(u.id)
    .bind(i64::from(kontoplan::LEVSKULD))
    .fetch_one(&mut *tx)
    .await?;
    // Skuld på 2440 ligger i kredit (negativt), så kvarvarande skuld är -bokf_2440_raw
    let kvar_2440 = Ore(-bokf_2440_raw.unwrap_or(0));

    let mut vrader = Vec::new();

    let blir_slutbetald = if kvar_2440.raw() > 0 {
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
        debet_2440.raw() == kvar_2440.raw()
    } else {
        // Kontantmetoden (ej bokförd på 2440): bokför kostnad + proportionell moms mot bank
        if u.status == "bokford" {
            return Err(Fel::konflikt("Leverantörsfakturan är redan slutbetald"));
        }
        let kk = kostnadskonto
            .or_else(|| u.konto_id.map(|k| k as u16))
            .ok_or_else(|| Fel::regel("Ange kostnadskonto för betalning enligt kontantmetoden"))?;
        let total = Ore(u.total_ore.unwrap_or(belopp.raw()));
        let (redan_betalt,): (Option<i64>,) = sqlx::query_as(
            "SELECT SUM(-r.ore) FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             JOIN koppling k ON k.verifikation_id = v.id \
             WHERE k.underlag_id = ? AND k.makulerad = 0 AND r.konto_id BETWEEN 1900 AND 1999",
        )
        .bind(u.id)
        .fetch_one(&mut *tx)
        .await?;
        let kvar = total - Ore(redan_betalt.unwrap_or(0));
        if kvar.raw() <= 0 {
            return Err(Fel::konflikt("Leverantörsfakturan är redan slutbetald"));
        }
        let del = if slutbetalning { kvar } else { belopp.min(kvar) };
        let moms_del = if u.moms_ore > 0 && total.raw() > 0 {
            avrunda_kvot(i128::from(u.moms_ore) * i128::from(del.raw()), i128::from(total.raw()))
        } else {
            0
        };
        let netto_del = del.raw() - moms_del;
        vrader.push(NyRad {
            konto: kk,
            ore: Ore(netto_del),
        });
        if moms_del > 0 {
            vrader.push(NyRad {
                konto: kontoplan::INGAENDE_MOMS,
                ore: Ore(moms_del),
            });
        }
        vrader.push(NyRad {
            konto: bank_konto,
            ore: -belopp,
        });
        let diff = belopp - del;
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
        slutbetalning || del.raw() >= kvar.raw()
    };

    let motpart = if u.leverantor.trim().is_empty() {
        u.filnamn.clone()
    } else {
        u.leverantor.clone()
    };
    let ver = tjanst::bokfor_tx(
        &mut tx,
        &konton,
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
        .execute(&mut *tx)
        .await?;

    if blir_slutbetald {
        sqlx::query("UPDATE underlag SET status = 'bokford' WHERE id = ?")
            .bind(u.id)
            .execute(&mut *tx)
            .await?;
    }

    if let Some(bid) = bankrad_id {
        sqlx::query("UPDATE banktransaktion SET status = 'bokford', verifikation_id = ? WHERE id = ?")
            .bind(ver.verifikation.id)
            .bind(bid)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
    Ok(ver)
}

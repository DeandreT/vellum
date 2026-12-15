//! Unicode archive 88734. Only the template object list supplies printable
//! content. Printer, connection and form records are never activated.
mod objects;
mod sources;
#[cfg(test)]
mod tests;

use super::{MIL, Reader, Result, invalid, require};
use crate::{FontMap, Imported, InputFormat, ingest::Builder};
use ir::{Expr, Value, ValueType, Variable};
use sources::Sources;

fn event(r: &mut Reader<'_>, tag: u16, name: &str, expected: &str) -> Result<()> {
    if tag == 0x8005 && expected.is_empty() {
        return r.empty_event(name);
    }
    require(r.string()? == name && r.word()? == tag && r.string()? == expected)?;
    r.expect(&[255; 2])
}

fn database_setup(head: &mut Reader<'_>) -> Result<String> {
    // The form section uses the same settings header. Follow the printer
    // record's lengths rather than searching for a unique byte sequence.
    head.string()?; // printer
    require(head.byte()? <= 1)?;
    head.blob()?; // opaque driver settings
    head.string()?; // model
    head.string()?; // port
    head.expect(&[0, 0, 255, 255])?;
    head.take(6)?;
    head.string()?;
    head.expect(&[0, 255, 255])?;
    require(head.byte()? <= 1 && head.dword()? == 1)?;
    head.expect(b"\xff\xff\x10\0\x0a\0\x01\0\0\0\0\x01\x08\0\x0a\0")?;
    head.take(26)?;
    head.expect(&[255, 255, 0, 0, 0, 0, 1, 0, 0, 0])?;
    head.string()
}

fn page(body: &[u8]) -> Result<(Reader<'_>, Builder, Sources)> {
    let mut head = Reader(body);
    require(head.string()? == "BarTender" && head.string()? == "idbtlf")?;
    head.take(16)?;
    let setup = database_setup(&mut head)?;
    let query = match head.dword()? {
        0 => None,
        1 => {
            require(!setup.is_empty() && head.class()? == b"DbQueryPromptDs")?;
            head.take(550)?;
            require(
                head.string()? == "OnProcessData"
                    && head.class()? == b"ScriptEvent"
                    && head.string()?.is_empty(),
            )?;
            head.expect(&[255; 2])?;
            event(&mut head, 0x8003, "OnPostSerialize", "")?;
            event(&mut head, 0x8003, "Functions and Subs", "")?;
            head.take(535)?;
            require(head.string()? == "(???) ???-????" && head.string()?.is_empty())?;
            head.expect(&[255; 2])?;
            let name = head.string()?;
            head.take(14)?;
            require(!name.is_empty() && head.string()? == name)?;
            Some(name)
        }
        _ => return Err(invalid()),
    };
    head.expect(&[255; 2])?;
    require(head.byte()? <= 1)?;
    head.expect(&[1, 0, 0])?;
    let (paper_w, paper_h) = (head.dword()?, head.dword()?);
    head.take(4)?;
    let (top, bottom, left, right) = (head.dword()?, head.dword()?, head.dword()?, head.dword()?);
    let w = paper_w
        .checked_sub(left)
        .and_then(|w| w.checked_sub(right))
        .ok_or_else(invalid)?;
    let h = paper_h
        .checked_sub(top)
        .and_then(|h| h.checked_sub(bottom))
        .ok_or_else(invalid)?;
    head.take(8)?; // editor reference point
    require(head.dword()? == 1 && head.dword()? == 1)?;
    let b = Builder::new(
        InputFormat::Btw,
        "Imported label",
        f64::from(w) * MIL,
        f64::from(h) * MIL,
    )?;
    let sources = Sources::new(query);
    head.take(43)?;
    require(head.string()? == "BackgroundPicturePage")?;
    head.take(330)?;
    require(head.class()? == b"BackgroundRFIDData")?;
    head.take(140)?;
    require(head.class()? == b"ScreenDs")?;
    head.take(530)?;
    if sources.query.is_none() {
        require(
            head.string()? == "OnProcessData"
                && head.class()? == b"ScriptEvent"
                && head.string()?.is_empty(),
        )?;
        head.expect(&[255; 2])?;
    } else {
        event(&mut head, sources.event, "OnProcessData", "")?;
    }
    event(&mut head, sources.event, "OnPostSerialize", "")?;
    event(&mut head, sources.event, "Functions and Subs", "")?;
    head.take(1432 - usize::from(sources.query.is_some()) * 14)?;
    require(head.word()? == 2)?;
    event(&mut head, sources.event, "Procedures for All Events", "")?;
    event(&mut head, sources.event, "Functions and Subs", "")?;
    head.expect(&[
        255, 255, 255, 254, 255, 0, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 255, 255,
    ])?;
    Ok((head, b, sources))
}

fn trailer<'a>(r: &mut Reader<'a>, tag: u16) -> Result<&'a [u8]> {
    r.expect(&[255; 6])?;
    r.take(22)?;
    r.expect(&[255, 255, 1, 0])?;
    require(r.class()? == b"BackgroundData")?;
    // Saved form and printer defaults are not job instructions. The final
    // event table is fixed size only for the inactive handlers below.
    let n = r.0.len().checked_sub(422).ok_or_else(invalid)?;
    let options = r.take(n)?;
    require(options.len() >= 4000 && options.len() <= 65536)?;
    require(r.word()? == 10)?;
    for name in [
        "OnPrintJobStart",
        "OnOpen",
        "OnPrintJobCancel",
        "OnSerialize",
        "OnPrintJobEnd",
        "OnClose",
        "OnSave",
        "OnNewRecord",
        "Functions and Subs",
        "OnIdenticalCopies",
    ] {
        let value = if name == "OnPrintJobCancel" {
            "Call OnPrintJobEnd"
        } else {
            ""
        };
        event(r, tag, name, value)?;
    }
    r.expect(&[
        255, 255, 255, 254, 255, 0, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255,
        255, 255,
    ])?;
    require(r.0.is_empty())?;
    Ok(options)
}

pub(super) fn import(body: &[u8], fonts: &FontMap) -> Result<Imported> {
    let (mut r, mut b, mut sources) = page(body)?;
    sources.named(&mut r)?;
    r.expect(&[255, 255, 5, 0, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0])?;
    b.template.name = r.string()?;
    r.expect(&[1, 0, 0, 0, 255, 254, 255, 0, 0, 0, 0, 0, 1, 2, 0, 0, 0])?;
    let count = r.word()?;
    require((1..=256).contains(&count))?;
    objects::read(&mut r, &mut b, fonts, &mut sources, count)?;
    let options = trailer(&mut r, sources.event)?;
    sources.finish(&mut b, options)?;
    b.warn("btw_job","job","Review stock, placement and data before printing. Printer settings, connections, saved quantities and form actions are not applied.");
    Ok(b.finish())
}

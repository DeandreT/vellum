use super::*;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Presentation {
    Text,
    Dutch(u8),
    ComparisonOnly,
}

impl Presentation {
    fn read(r: &mut Reader<'_>, numeric: bool) -> Result<Self> {
        let locale = r.dword()?;
        require(r.dword()? == 0 && r.dword()? == 0x409 && r.dword()? == 0xffff)?;
        if !numeric {
            require(matches!(locale, 0 | 0xffff_fffd))?;
            return Ok(Self::Text);
        }
        require(r.byte()? == 0)?;
        let places = r.dword()?;
        let localized = r.dword()?;
        r.expect(&[255, 255, 0, 8, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0])?;
        match (locale, localized, places) {
            (0x413, 1, 0 | 1) => Ok(Self::Dutch(places as u8)),
            (0 | 0xffff_fffd, 0, 0 | 2) | (0x40c, 1, 0) => Ok(Self::ComparisonOnly),
            _ => Err(unsupported(
                "Number format",
                "Use a supported numeric locale and precision for this source.",
            )),
        }
    }

    fn display(self, field: String) -> Option<Expr> {
        let raw = Expr::Field(field);
        match self {
            Self::Text => Some(raw),
            Self::Dutch(places) => Some(Expr::Format {
                input: Box::new(raw),
                filters: vec![ir::Filter::DutchFixed { places }],
            }),
            Self::ComparisonOnly => None,
        }
    }
}

#[cfg(test)]
#[test]
fn locale_and_precision_apply_to_display_only() {
    let presentation = |locale: u32, places: u32| {
        let mut data = Vec::new();
        for v in [locale, 0, 0x409, 0xffff] {
            data.extend(v.to_le_bytes());
        }
        data.push(0);
        data.extend(places.to_le_bytes());
        data.extend(1u32.to_le_bytes());
        data.extend([255, 255, 0, 8, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0]);
        Presentation::read(&mut Reader(&data), true)
    };
    assert!(presentation(0x413, 2).is_err());
    assert!(
        presentation(0x40c, 0)
            .unwrap()
            .display("reading".into())
            .is_none()
    );
    let display = presentation(0x413, 1)
        .unwrap()
        .display("reading".into())
        .unwrap();
    let schema = ir::Schema::from([(
        "reading".into(),
        Variable {
            kind: ValueType::Text,
            default: None,
        },
    )]);
    let record = ir::Record::from([("reading".into(), ir::Value::Text("12.00".into()))]);
    let bindings = expr::Bindings::new(&schema, &record).unwrap();
    assert_eq!(bindings.evaluate(&display).unwrap(), "12,0");
    assert_eq!(
        bindings.evaluate(&Expr::Field("reading".into())).unwrap(),
        "12.00"
    );
}

pub(super) struct Table {
    pub name: String,
    pub columns: BTreeSet<String>,
    pub delimiter: char,
}

pub(super) fn table(r: &mut Reader<'_>) -> Result<Table> {
    let mut header = Reader(r.take(1709)?);
    label(&mut header)?;
    require(header.string()? == "idbtlf")?;
    r.expect(&[
        255, 255, 1, 0, 0, 0, 1, 0, 0, 0, 255, 255, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0,
    ])?;
    require(
        r.class()? == b"DbASCIIData"
            && r.dword()? == 0
            && r.dword()? == 1
            && r.class()? == b"DbASCIITableData",
    )?;
    let n = r.dword()?;
    require((1..=64).contains(&n))?;
    let mut columns = BTreeSet::new();
    for i in 0..n {
        if i == 0 {
            require(r.class()? == b"DbASCIIFieldData")?;
        } else {
            require(r.word()? == 0x8005)?;
        }
        require(r.string()?.is_empty())?;
        r.take(24)?;
        require(columns.insert(label(r)?) && r.dword()? == u32::MAX && r.string()? == "Text")?;
        r.take(40)?;
    }
    label(r)?;
    let name = label(r)?;
    r.take(36)?;
    label(r)?;
    require(
        r.string()?.is_empty()
            && r.dword()? == 1
            && r.dword()? <= 1
            && r.dword()? == 0
            && r.dword()? == 1,
    )?;
    require(r.class()? == b"DbQueryData")?;
    for _ in 0..3 {
        require(r.string()?.is_empty())?;
    }
    if r.dword()? != 0 || !r.string()?.is_empty() || r.dword()? != 0 {
        return Err(unsupported(
            "Query",
            "Remove query prompts and filters; supply the selected records explicitly.",
        ));
    }
    r.expect(&[255, 255])?;
    let count = r.word()?;
    require(matches!(count, 0 | 6))?;
    r.take(usize::from(count) * 4)?;
    require(r.dword()? <= 1)?;
    r.expect(&[0, 1])?;
    r.expect(&[255; 12])?;
    let delimiter = match (r.dword()?, r.word()?) {
        (0, 0) => ',',
        (4, 59) => ';',
        _ => return Err(invalid()),
    };
    r.string()?; // connection path is never resolved
    require(r.dword()? == n && r.dword()? == 1 && r.string()? == name)?;
    r.take(22)?;
    for _ in 0..4 {
        label(r)?;
    }
    Ok(Table {
        name,
        columns,
        delimiter,
    })
}

fn event(r: &mut Reader<'_>, tag: u16) -> Result<(String, String)> {
    let name = label(r)?;
    require(r.word()? == tag)?;
    let body = r.string()?;
    r.expect(&[255, 255])?;
    Ok((name, body))
}

fn empty(r: &mut Reader<'_>, tag: u16, expected: &str) -> Result<()> {
    let (name, body) = event(r, tag)?;
    require(name == expected)?;
    if !rules::inactive(&body) {
        return Err(unsupported(
            &name,
            "Remove the unsupported action or replace it with a record field.",
        ));
    }
    Ok(())
}

pub(super) fn page(r: &mut Reader<'_>, a: &Archive) -> Result<(f64, f64)> {
    r.take(84)?;
    let size = (r.mils()?, r.mils()?);
    require(r.dword()? == 1 && r.dword()? == 1)?;
    r.take(393)?;
    require(r.class()? == b"BackgroundRFIDData")?;
    r.take(139)?;
    require(r.class()? == b"ScreenDs")?;
    r.take(502)?;
    require(
        r.string()? == "Functions and Subs"
            && r.class()? == b"ScriptEvent"
            && rules::inactive(&r.string()?),
    )?;
    r.expect(&[255, 255])?;
    empty(r, a.events, "OnProcessData")?;
    empty(r, a.events, "OnPostSerialize")?;
    r.take(67)?;
    require(r.class()? == b"FormatData")?;
    r.take(1239)?;
    Ok(size)
}

impl Archive {
    // Each source owns three transform event objects and one format object.
    pub(super) fn options(&mut self, r: &mut Reader<'_>) -> Result<Presentation> {
        require(r.dword()? == 0 && r.string()?.is_empty() && r.dword()? == 1)?;
        require(r.string()? == "1" && r.string()? == "999999" && r.string()? == "1")?;
        if r.dword()? != 0 {
            return Err(unsupported(
                "Counter",
                "Reconcile serialization before importing this record source.",
            ));
        }
        require(r.dword()? == 1)?;
        r.expect(&[0; 24])?;
        require(r.dword()? == 1)?;
        r.take(154)?;
        r.string()?; // inactive prompt captions can be localized
        r.expect(&[0; 16])?;
        r.string()?;
        r.take(202)?;
        require(r.word()? == 3)?;
        for key in ["Functions and Subs", "OnProcessData", "OnPostSerialize"] {
            empty(r, self.events, key)?;
        }
        self.allocate(3)?;
        r.take(67)?;
        let numeric = if r.0.starts_with(&[255, 255]) {
            require(self.number.is_none() && r.class()? == b"NumberFormatData")?;
            self.number = Some(self.allocate(1)? | 0x8000);
            true
        } else {
            let tag = r.word()?;
            require(tag == self.screen + 6 || Some(tag) == self.number)?;
            Some(tag) == self.number
        };
        self.allocate(1)?;
        let presentation = Presentation::read(r, numeric)?;
        r.take(330)?;
        require(r.string()? == "(???) ???-????" && r.string()?.is_empty())?;
        r.expect(&[255; 4])?;
        Ok(presentation)
    }

    pub(super) fn calculation(&mut self, r: &mut Reader<'_>) -> Result<String> {
        require(r.word()? == 13)?;
        self.allocate(13)?;
        let mut record = None;
        let mut names = BTreeSet::new();
        for _ in 0..13 {
            let (name, body) = event(r, self.events)?;
            require(names.insert(name.clone()))?;
            match name.as_str() {
                "OnNewRecord" => record = Some(body),
                "OnPrintStart" | "OnIdenticalCopies" | "Functions and Subs" | "OnPrintCancel"
                | "OnPrePrompt" | "OnPostPrompt" | "OnSerialize" | "OnScreenUpdate"
                    if rules::inactive(&body) =>
                {
                    ()
                }
                _ if rules::editor_only(&name, &body) => (),
                _ => {
                    return Err(unsupported(
                        "Actions",
                        "Remove the additional data-source event before import.",
                    ));
                }
            }
        }
        r.expect(&[255, 255])?;
        require(names.contains(&r.string()?))?;
        r.string()?; // editor sample, never a value or default
        require(r.dword()? == 2)?;
        r.expect(&[0; 5])?;
        r.expect(&[255, 255])?;
        record.ok_or_else(invalid)
    }

    pub(super) fn sources(
        &mut self,
        r: &mut Reader<'_>,
        table: &Table,
    ) -> Result<Vec<(u16, String, String)>> {
        let count = r.word()?;
        require((1..=128).contains(&count))?;
        let mut scripts = Vec::new();
        let mut named = Map::new();
        for _ in 0..count {
            let key = label(r)?;
            if !r.0.starts_with(&[255, 255]) && !r.0.get(1).is_some_and(|v| v & 128 != 0) {
                let id = r.word()?;
                require(named.values().any(|v| *v == id) && named.insert(key, id).is_none())?;
                continue;
            }
            let class = self.class(r)?;
            let id = self.allocate(1)?;
            require(r.string()? == key && named.insert(key.clone(), id).is_none())?;
            let presentation = self.options(r)?;
            match class.as_slice() {
                b"InputFileDs" => {
                    let field = label(r)?;
                    let (qualifier, column) = field.rsplit_once('.').ok_or_else(invalid)?;
                    require(!qualifier.is_empty() && table.columns.contains(column))?;
                    require(r.byte()? == 1)?;
                    r.string()?;
                    r.expect(&[1, 255, 255])?;
                    self.fields.insert(key.clone(), field.clone());
                    // Rules read the original decimal text. Only visible field
                    // references receive the source's display formatting.
                    if let Some(value) = presentation.display(field) {
                        self.sources.insert(id, (key, value));
                    }
                }
                b"ScriptDs" => {
                    require(presentation == Presentation::Text)?;
                    scripts.push((id, key, self.calculation(r)?));
                }
                _ => return Err(invalid()),
            }
        }
        Ok(scripts)
    }
}

pub(super) fn layers(
    r: &mut Reader<'_>,
    fields: &Map<String>,
) -> Result<Tree<[u8; 16], Option<Expr>>> {
    require(r.class()? == b"BackgroundData")?;
    r.take(3964)?;
    let count = r.dword()?;
    require((1..=32).contains(&count))?;
    let mut layers = Tree::new();
    for _ in 0..count {
        let guid = r.take(16)?.try_into().map_err(|_| invalid())?;
        label(r)?;
        require(r.string()?.is_empty() && r.byte()? <= 1 && r.byte()? <= 1)?;
        let mode = r.dword()?;
        let rule = r.string()?;
        let visibility = match mode {
            0 if rule.is_empty() => None,
            2 => Some(switch(&rule, fields)?),
            _ => {
                return Err(unsupported(
                    "Layer",
                    "Map the layer condition to an explicit binary field.",
                ));
            }
        };
        require(layers.insert(guid, visibility).is_none())?;
        r.take(35)?;
    }
    r.take(86)?;
    Ok(layers)
}

pub(super) fn switch(rule: &str, fields: &Map<String>) -> Result<Expr> {
    let (key, value) = rule
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix('\''))
        .and_then(|s| s.split_once("] = '"))
        .ok_or_else(invalid)?;
    require(matches!(value, "0" | "1"))?;
    Ok(Expr::TextEquals {
        field: fields.get(key).ok_or_else(invalid)?.clone(),
        value: value.to_owned(),
    })
}

// Accept the two literal quantity controls only when their source events
// are inactive and the job itself requests one of each. Neither control
// is a label field, and no stored print settings are applied.
fn quantities(r: &mut Reader<'_>, archive: &mut Archive) -> Result<()> {
    for gap in [33, 150] {
        require(r.string()? == "DataSource")?;
        require(
            r.string()?.is_empty()
                && r.string()?.is_empty()
                && r.dword()? == 0
                && r.string()?.is_empty(),
        )?;
        r.take(24)?;
        label(r)?;
        r.take(19)?;
        require(
            r.string()?.is_empty()
                && r.dword()? == 0
                && r.word()? == 1
                && r.word()? == archive.screen
                && r.string()?.is_empty(),
        )?;
        require(archive.options(r)? == Presentation::ComparisonOnly)?;
        require(r.string()? == "1" && r.byte()? == 1 && r.string()?.is_empty())?;
        r.expect(&[255, 255])?;
        require(r.string()?.is_empty() && r.word()? == 0)?;
        r.expect(&[255; 8])?;
        r.take(gap)?;
    }
    job_counts(r)
}

fn job_counts(r: &mut Reader<'_>) -> Result<()> {
    for key in ["PrinterCopies", "SerializedCount", "BatchCount"] {
        require(r.string()? == key && r.dword()? == 256)?;
        if r.string()? != "1" {
            return Err(unsupported(
                "Quantity",
                "Reconcile print quantities and serialization before importing this design.",
            ));
        }
        require(r.dword()? == 4 && r.word()? == u16::MAX)?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn nontrivial_job_quantity_is_not_editor_metadata() {
    let wide = |out: &mut Vec<u8>, s: &str| {
        out.extend([255, 254, 255, s.len() as u8]);
        out.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
    };
    for count in ["1", "2", ""] {
        let mut bytes = Vec::new();
        for (key, value) in [
            ("PrinterCopies", "1"),
            ("SerializedCount", count),
            ("BatchCount", "1"),
        ] {
            wide(&mut bytes, key);
            bytes.extend(256u32.to_le_bytes());
            wide(&mut bytes, value);
            bytes.extend([4, 0, 0, 0, 255, 255]);
        }
        assert_eq!(job_counts(&mut Reader(&bytes)).is_ok(), count == "1");
    }
}

pub(super) fn form(
    r: &mut Reader<'_>,
    archive: &mut Archive,
) -> Result<(Map<rules::Move>, Map<f64>)> {
    require(r.class()? == b"DialogData")?;
    r.take(188)?;
    let count = r.word()?;
    require((5..=257).contains(&count) && count % 4 == 1)?;
    r.word()?;
    require(r.class()? == b"ControlStringData")?;
    r.take(766)?;
    require(r.class()? == b"LineControlData")?;
    // Repeated button/separator sets, followed by the two print quantities.
    r.take(197 + 937 * usize::from(count / 4 - 1))?;
    quantities(r, archive)?;
    r.take(566)?; // editor paths and settings
    require(r.word()? == 10)?;
    let mut reset = None;
    let mut moves = None;
    let mut names = BTreeSet::new();
    for _ in 0..10 {
        let (key, body) = event(r, archive.events)?;
        require(names.insert(key.clone()))?;
        match key.as_str(){
            "OnOpen"|"OnPrintJobEnd"=>{
                let positions=rules::reset(&body)?;
                if let Some(old)=reset.replace(positions.clone()){require(old==positions)?;}
            }
            "OnNewRecord"=>moves=Some(rules::placement(&body,&archive.fields)
                .map_err(|_|unsupported("Placement","Replace the record action with constant positions or a complete set of numeric intervals."))?),
            "OnPrintJobCancel" if rules::cancel(&body)=>(),
            "Functions and Subs"|"OnClose"|"OnIdenticalCopies"|"OnPrintJobStart"|
            "OnSerialize"|"OnSave" if rules::inactive(&body)=>(),
            _=>return Err(unsupported("Actions","Remove the additional document action before importing.")),
        }
    }
    r.expect(&[255, 255])?;
    require(names.contains(&r.string()?))?;
    r.expect(&[0; 4])?;
    r.expect(&[255; 6])?;
    r.expect(&[0; 4])?;
    r.expect(&[255; 4])?;
    let moves = moves.ok_or_else(invalid)?;
    let reset = reset.ok_or_else(invalid)?;
    require(moves.keys().eq(reset.keys()))?;
    Ok((moves, reset))
}

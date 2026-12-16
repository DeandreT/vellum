use std::cell::{Cell, RefCell};

use formats::{
    EvidenceBudget, EvidenceError, Evidenced, OutputFormat, compile, compile_with_evidence,
    evidence::{Fidelity, Outcome, OutputMode, ValueSource},
};
use ir::{
    BarcodeStyle, BindingChannel, BindingPath, BindingRole, Bounds, Content, DecimalCase,
    DecimalOp, Dpi, Expr, Filter, Ink, Length, Point, Position, Record, Rotation, ShapeStyle,
    StockProfile, Symbology, Template, Unit, Value,
};

fn mm(value: f64) -> Length {
    Length::new(value, Unit::Mm).unwrap()
}

fn badge() -> Template {
    Template::from_json(
        br#"{
            "schema_version":1,"name":"Badge","stock":{"width":80,"height":35},
            "variables":{
                "guest":{"kind":"text","default":{"type":"text","value":"B7"}},
                "show":{"kind":"boolean","default":{"type":"boolean","value":true}}
            },
            "elements":[{
                "id":"name","bounds":{"x":4,"y":4,"width":72,"height":12},
                "show_when":{"kind":"field","value":"show"},
                "content":{"kind":"field","style":{"size":6},"value":{
                    "kind":"format","value":{"input":{"kind":"field","value":"guest"},
                    "filters":[{"kind":"upper"}]}
                }}
            }]
        }"#,
    )
    .unwrap()
}

fn guest(text: &str) -> Record {
    Record::from([("guest".into(), Value::Text(text.into()))])
}

fn observe(template: &Template, data: &Record, format: OutputFormat) -> Evidenced {
    let report = compile_with_evidence(template, data, format, Default::default()).unwrap();
    let original = compile(template, data, format, Default::default()).unwrap();
    assert_eq!(original.bytes, report.compiled.bytes);
    assert_eq!(original.sha256, report.compiled.sha256);
    report
}

#[test]
fn a_control_or_default_is_not_a_supplied_output() {
    let template = badge();
    for (format, mode) in [
        (OutputFormat::Png, OutputMode::Png),
        (OutputFormat::Zpl, OutputMode::Native),
    ] {
        let report = observe(&template, &guest("b7"), format);
        assert_eq!(report.mode, mode);
        let control = &report.evidence[0];
        assert_eq!(control.role, BindingRole::Condition);
        assert_eq!(control.source, ValueSource::Default);
        assert_eq!(control.channel, None);
        assert_eq!(control.value(), None);
        let output = &report.evidence[1];
        assert_eq!(output.source, ValueSource::Sample);
        assert_eq!(output.channel, Some(BindingChannel::Text));
        assert_eq!(output.filters, [Filter::Upper]);
        assert_eq!(output.value(), Some("B7"));
        assert_eq!(output.outcome, Outcome::Emitted);
        assert_eq!(output.fidelity, Fidelity::Exact);
        if mode == OutputMode::Native {
            let b = output.bounds.unwrap();
            assert_eq!(b.x.dots(Dpi::THERMAL), 32);
            assert_eq!(b.width.dots(Dpi::THERMAL), 56);
            assert_eq!(b.height.dots(Dpi::THERMAL), 48);
            assert!(
                output
                    .diagnostic_indices
                    .iter()
                    .any(|&i| { report.compiled.diagnostics[i].code == "device_font" })
            );
        }
    }
    let default = observe(&template, &Record::new(), OutputFormat::Png);
    assert_eq!(default.evidence[1].source, ValueSource::Default);
    assert_eq!(default.evidence[1].outcome, Outcome::Emitted);
    let empty = observe(&template, &guest(""), OutputFormat::Zpl);
    assert_eq!(empty.evidence[1].outcome, Outcome::Omitted);
    assert_eq!(empty.evidence[1].value(), None);
}

#[test]
fn identical_heading_does_not_resurrect_a_hidden_binding() {
    let mut template = badge();
    let mut literal = template.elements[0].clone();
    literal.id = "heading".into();
    literal.show_when = None;
    literal.bounds.y = mm(19.);
    let Content::Field { style, .. } = &literal.content else {
        unreachable!()
    };
    literal.content = Content::Text {
        text: "B7".into(),
        style: *style,
    };
    template.elements.push(literal);
    for enabled in [false, true] {
        let mut data = guest("B7");
        data.insert("show".into(), Value::Boolean(enabled));
        let report = observe(&template, &data, OutputFormat::Png);
        let bound = &report.evidence[1];
        assert_eq!(bound.binding, Some(BindingPath::Field("guest".into())));
        assert_eq!(
            bound.outcome,
            if enabled {
                Outcome::Emitted
            } else {
                Outcome::Hidden
            }
        );
        assert_eq!(bound.value(), enabled.then_some("B7"));
        let heading = &report.evidence[2];
        assert_eq!(heading.source, ValueSource::Literal);
        assert_eq!(heading.binding, None);
        assert_eq!(heading.outcome, Outcome::Emitted);
    }
}

#[test]
fn position_rotation_and_tab_expansion_are_applied_before_comparison() {
    let mut template = badge();
    template.stock_profile = Some(StockProfile {
        offset: Point {
            x: mm(2.),
            y: mm(1.),
        },
        ..Default::default()
    });
    let layer = &mut template.elements[0];
    layer.bounds.width = mm(20.);
    layer.rotation = Rotation::Degree90;
    layer.position = Some(Position {
        x: Some(Expr::DecimalCases {
            field: "guest".into(),
            cases: vec![DecimalCase {
                op: DecimalOp::Ge,
                threshold: "4".into(),
                value: "20".into(),
            }],
            fallback: "25".into(),
        }),
        y: None,
    });
    let dependencies = layer.dependencies();
    assert_eq!(dependencies[1].role, BindingRole::Position);
    assert_eq!(dependencies[1].channel, None);
    let report = observe(&template, &guest("55"), OutputFormat::Png);
    assert_eq!(report.evidence[1].role, BindingRole::Position);
    assert_eq!(report.evidence[1].value(), None);
    let text = &report.evidence[2];
    let b = text.bounds.unwrap();
    assert!(b.x.mm() >= 15.9 && b.x.mm() + b.width.mm() <= 22.1);
    assert!(b.y.mm() >= 4.9 && b.y.mm() + b.height.mm() <= 12.6);
    assert_eq!(text.fidelity, Fidelity::Exact);
    let expanded = observe(&badge(), &guest("a\tb"), OutputFormat::Png);
    assert_eq!(expanded.evidence[1].value(), Some("A    B"));
}

fn cover(template: &mut Template, x: f64, width: f64, ink: Ink) {
    let mut layer = template.elements[0].clone();
    layer.id = "cover".into();
    layer.show_when = None;
    layer.bounds = Bounds {
        x: mm(x),
        y: mm(1.),
        width: mm(width),
        height: mm(16.),
    };
    layer.ink = ink;
    layer.content = Content::Rectangle {
        style: ShapeStyle {
            fill: true,
            stroke: Length::ZERO,
        },
    };
    template.elements.push(layer);
}

#[test]
fn masks_distinguish_erasure_from_an_overlap_in_whitespace() {
    for format in [OutputFormat::Png, OutputFormat::Zpl] {
        let mut template = badge();
        cover(&mut template, 9., 5., Ink::White);
        let report = observe(&template, &guest("B   7"), format);
        assert_eq!(report.evidence[1].fidelity, Fidelity::Exact);
        template.elements[1].bounds.x = mm(3.);
        let erased = observe(&template, &guest("B   7"), format);
        assert_eq!(erased.evidence[1].fidelity, Fidelity::Occluded);
    }
    let mut template = badge();
    cover(&mut template, 0., 75., Ink::Black);
    let solid = observe(&template, &guest("B7"), OutputFormat::Png);
    assert_eq!(solid.evidence[1].fidelity, Fidelity::Occluded);
}

#[test]
fn clipping_substitution_and_uncertain_visibility_are_not_exact_outputs() {
    let mut template = badge();
    template.elements[0].bounds.x = mm(78.);
    let clipped = observe(&template, &guest("B7"), OutputFormat::Png);
    assert_eq!(clipped.evidence[1].fidelity, Fidelity::Clipped);
    let substituted = observe(&badge(), &guest("箱"), OutputFormat::Zpl);
    assert_eq!(substituted.mode, OutputMode::Raster);
    assert_eq!(substituted.evidence[1].fidelity, Fidelity::Substituted);
    let mut template = badge();
    template.elements[0].reverse = true;
    let reversed = observe(&template, &guest("B7"), OutputFormat::Png);
    assert_eq!(reversed.evidence[1].outcome, Outcome::Unknown);
    template.elements[0].reverse = false;
    template.elements[0].ink = Ink::White;
    let white = observe(&template, &guest("B7"), OutputFormat::Zpl);
    assert_eq!(white.mode, OutputMode::Raster);
    assert_eq!(white.evidence[1].outcome, Outcome::Unknown);
    template.elements[0].ink = Ink::Black;
    let mut copy = template.elements[0].clone();
    copy.id = "identical".into();
    template.elements.push(copy);
    for format in [OutputFormat::Png, OutputFormat::Zpl] {
        let ambiguous = observe(&template, &guest("B7"), format);
        assert_eq!(ambiguous.evidence[1].outcome, Outcome::Unknown);
        assert_eq!(ambiguous.evidence[3].outcome, Outcome::Unknown);
    }
}

#[test]
fn digital_link_host_is_encoded_but_not_proven_in_the_decoded_caption() {
    let mut template = badge();
    let variable = template.variables.remove("guest").unwrap();
    template.variables.insert("host".into(), variable);
    let layer = &mut template.elements[0];
    layer.show_when = None;
    layer.bounds.height = mm(26.);
    layer.content = Content::Barcode {
        value: Expr::Concat(vec![
            Expr::Literal("https://".into()),
            Expr::Field("host".into()),
            Expr::Literal("/01/00012345600012".into()),
        ]),
        style: BarcodeStyle {
            symbology: Symbology::Gs1DigitalLinkQr,
            module: mm(0.375),
            human_readable: true,
        },
    };
    let data = Record::from([("host".into(), Value::Text("labels.example".into()))]);
    for format in [OutputFormat::Png, OutputFormat::Zpl] {
        let report = observe(&template, &data, format);
        let symbol = &report.evidence[0];
        let caption = &report.evidence[1];
        assert_eq!(symbol.channel, Some(BindingChannel::Barcode));
        assert_eq!(
            symbol.value(),
            Some("https://labels.example/01/00012345600012")
        );
        assert_eq!(symbol.outcome, Outcome::Emitted);
        assert_eq!(caption.binding, symbol.binding);
        assert_eq!(caption.channel, Some(BindingChannel::Caption));
        assert_eq!(caption.outcome, Outcome::Unknown);
        assert_eq!(caption.fidelity, Fidelity::Uncertain);
        assert_eq!(caption.value(), None);
        assert!(caption.bounds.unwrap().y > symbol.bounds.unwrap().y);
    }
}

#[test]
fn one_mask_per_channel_is_charged_before_allocation_and_refusal_is_terminal() {
    let mut template = badge();
    let Content::Field { value, .. } = &mut template.elements[0].content else {
        unreachable!()
    };
    *value = Expr::Concat(vec![
        Expr::Field("guest".into()),
        Expr::Field("guest".into()),
    ]);
    let data = guest("B7");
    let passes = RefCell::new(Vec::new());
    let charge = |w, h| {
        passes.borrow_mut().push((w, h));
        true
    };
    let budget = EvidenceBudget::new(32_000_000, usize::MAX, &|| false).with_raster_charge(&charge);
    let run = |budget: &EvidenceBudget<'_>, format| {
        budget.compile(&template, &data, format, Default::default())
    };
    assert_eq!(run(&budget, OutputFormat::Zpl).unwrap().raster_pixels, 0);
    let rendered = run(&budget, OutputFormat::Png).unwrap();
    assert_eq!(rendered.evidence[1].value(), Some("B7B7"));
    assert_eq!(rendered.evidence[1].bounds, rendered.evidence[2].bounds);
    let passes = passes.borrow();
    assert_eq!(passes.len(), 2);
    assert_eq!(passes[0], (rendered.width_px, rendered.height_px));
    assert!(passes[1].0 < passes[0].0 && passes[1].1 < passes[0].1);
    let pixels = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
    assert_eq!(
        rendered.raster_pixels,
        pixels(passes[0]) + pixels(passes[1])
    );
    let tight = EvidenceBudget::new(pixels(passes[0]), usize::MAX, &|| false);
    assert!(matches!(
        run(&tight, OutputFormat::Png),
        Err(EvidenceError::Capacity)
    ));
    assert_eq!(tight.raster_pixels(), pixels(passes[0]));
    assert!(matches!(
        run(&tight, OutputFormat::Zpl),
        Err(EvidenceError::Capacity)
    ));
    for format in [OutputFormat::Png, OutputFormat::Zpl] {
        let tiny = EvidenceBudget::new(32_000_000, 1, &|| false);
        assert!(matches!(run(&tiny, format), Err(EvidenceError::Capacity)));
    }
    let stop = Cell::new(false);
    let cancelled = || stop.get();
    let refuse_mask = |w, h| {
        stop.set((w, h) != passes[0]);
        !stop.get()
    };
    let budget =
        EvidenceBudget::new(32_000_000, usize::MAX, &cancelled).with_raster_charge(&refuse_mask);
    assert!(matches!(
        run(&budget, OutputFormat::Png),
        Err(EvidenceError::Cancelled)
    ));
    assert_eq!(budget.raster_pixels(), pixels(passes[0]));
}

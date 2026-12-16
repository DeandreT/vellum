//! Stateless review of a single immutable design. No release, serial allocation or
//! printer paths are involved. The target compiler owns the actual raster budget.

mod checks;
pub(super) mod fonts;
mod input;
mod render;
mod source;
mod thermal;

use formats::EvidenceBudget;
use ir::Template;

use crate::{
    CaseResult, Diagnostic, InputDefinition, InspectRequest, InspectResponse, InspectStatus,
    MAX_ARTIFACT_BYTES, MAX_RASTER_PIXELS, PreviewImage, PreviewRequest, PreviewResponse,
    RenderStatus, ReviewContext, ReviewError, Severity, Stage, StockMm, TargetFormat, Verdict,
    VerificationCase, VerificationSuite, VerifyRequest, VerifyResponse, check_response_size,
};
use input::Inputs;
use source::Prepared;

fn stock(template: &Template) -> StockMm {
    let (width, height) = template.stock.page_size();
    StockMm { width, height }
}

fn diagnostic(
    code: impl Into<String>,
    severity: Severity,
    stage: Stage,
    pointer: impl Into<String>,
) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        severity,
        stage,
        pointer: pointer.into(),
        location: Default::default(),
    }
}

pub(super) fn inspect_label(
    request: &InspectRequest,
    context: &ReviewContext<'_>,
) -> Result<InspectResponse, ReviewError> {
    let source = Prepared::new(&request.source, request.identity()?, context)?;
    let variables = source
        .template
        .iter()
        .flat_map(|t| &t.variables)
        .map(|(name, variable)| {
            let definition = InputDefinition {
                kind: variable.kind,
                has_default: variable.default.is_some(),
            };
            (name.clone(), definition)
        })
        .collect();
    Ok(InspectResponse {
        status: if source.blocker.is_some() {
            InspectStatus::Blocked
        } else {
            InspectStatus::Ready
        },
        stock_mm: source.identity.stock.as_ref().and_then(|s| s.effective_mm),
        identity: source.identity,
        variables,
        layers: source.layers,
        fragments: source.fragments.to_vec(),
        diagnostics: source.diagnostics,
    })
}

pub(super) fn preview_label(
    request: &PreviewRequest,
    context: &ReviewContext<'_>,
) -> Result<PreviewResponse, ReviewError> {
    let mut source = Prepared::new(&request.source, request.identity()?, context)?;
    let mut diagnostics = std::mem::take(&mut source.diagnostics);
    let inputs = Inputs::validate(
        Some(&request.data),
        source.input_schema(),
        &[],
        "/data",
        &mut diagnostics,
    );
    let Prepared {
        template,
        identity,
        blocker,
        ..
    } = source;
    let target = request.target;
    let blocked = |identity, diagnostics| PreviewResponse::Blocked {
        identity,
        target,
        diagnostics,
    };
    let Some(template) = template
        .as_deref()
        .filter(|_| blocker.is_none() && inputs.valid())
    else {
        return Ok(blocked(identity, diagnostics));
    };
    let cancelled = || context.checkpoint().is_err();
    let charge = |width, height| context.charge_raster(width, height).is_ok();
    let budget = EvidenceBudget::new(MAX_RASTER_PIXELS as u64, MAX_ARTIFACT_BYTES, &cancelled)
        .with_raster_charge(&charge);
    let mut compile = |format| {
        render::compile(
            &budget,
            template,
            &request.data,
            format,
            target.dpi,
            "/data",
            &mut diagnostics,
        )
    };
    let Some(rendered) = compile(target.format)? else {
        return Ok(blocked(identity, diagnostics));
    };
    // A ZPL receipt is for the actual printer target. A separately rendered PNG
    // illustrates the design; neither bytes nor evidence substitute for the other.
    let png = match target.format {
        TargetFormat::Png => None,
        TargetFormat::Zpl => match compile(TargetFormat::Png)? {
            Some(png) => Some(png),
            None => return Ok(blocked(identity, diagnostics)),
        },
    };
    let image = png.as_ref().unwrap_or(&rendered);
    let preview = PreviewImage::from_png(&image.compiled.bytes, image.width_px, image.height_px)?;
    let output = render::receipt(&rendered)?;
    let evidence = render::report(template, &rendered, "/data", &mut diagnostics);
    if let Some(png) = png {
        render::diagnostics(template, &png, "/data", &mut diagnostics);
    }
    Ok(PreviewResponse::Rendered {
        identity,
        target,
        preview,
        output,
        evidence,
        diagnostics,
    })
}

pub(super) fn verify_label(
    request: &VerifyRequest,
    context: &ReviewContext<'_>,
) -> Result<VerifyResponse, ReviewError> {
    let suite = &request.suite;
    checks::validate_expected(suite)?;
    let source = Prepared::new(&request.source, request.identity()?, context)?;
    let cancelled = || context.checkpoint().is_err();
    let charge = |width, height| context.charge_raster(width, height).is_ok();
    let budget = EvidenceBudget::new(MAX_RASTER_PIXELS as u64, MAX_ARTIFACT_BYTES, &cancelled)
        .with_raster_charge(&charge);
    let mut cases = Vec::with_capacity(suite.cases.len());
    for (index, case) in suite.cases.iter().enumerate() {
        context.checkpoint()?;
        cases.push(verify_case(&source, suite, index, case, &budget, context)?);
        // A large first case must not grow into sixteen oversized reports before
        // the final response envelope is checked by the public entry point.
        check_response_size(&cases)?;
    }
    Ok(VerifyResponse {
        identity: source.identity,
        target: suite.target,
        verdict: Verdict::aggregate(cases.iter().map(|case| case.verdict)),
        cases,
        diagnostics: source.diagnostics,
    })
}

fn verify_case(
    source: &Prepared<'_>,
    suite: &VerificationSuite,
    index: usize,
    case: &VerificationCase,
    budget: &EvidenceBudget<'_>,
    context: &ReviewContext<'_>,
) -> Result<CaseResult, ReviewError> {
    let pointer = format!("/suite/cases/{index}/data");
    let mut diagnostics = Vec::new();
    let inputs = Inputs::validate(
        case.data.record(),
        source.input_schema(),
        &case.exclude_from_binding,
        &pointer,
        &mut diagnostics,
    );
    let template = source.ready();
    let rendered = if let (Some(template), Some(record)) = (template, inputs.for_binding()) {
        render::compile(
            budget,
            template,
            &record,
            suite.target.format,
            suite.target.dpi,
            &pointer,
            &mut diagnostics,
        )?
    } else {
        None
    };
    let (render_status, render_verdict) = match (inputs.valid(), source.blocker, &rendered) {
        (false, _, _) => (RenderStatus::Failed, Verdict::Fail),
        (_, Some(verdict), _) => (RenderStatus::Blocked, verdict),
        (_, _, None) => (RenderStatus::Failed, Verdict::Fail),
        (_, _, Some(_)) => (RenderStatus::Rendered, Verdict::Pass),
    };
    let output = rendered.as_ref().map(render::receipt).transpose()?;
    let evidence = match (template, &rendered) {
        (Some(template), Some(target)) => {
            render::report(template, target, &pointer, &mut diagnostics)
        }
        _ => Vec::new(),
    };
    let checks = checks::evaluate(
        source,
        suite,
        case,
        &inputs,
        rendered.as_ref(),
        &mut diagnostics,
        context,
    )?;
    // Refuse a provably oversized report before multiplying a long case ID
    // across a large set of diagnostics. The envelope check remains exact.
    if diagnostics.len().saturating_mul(case.id.len()) > crate::MAX_RESPONSE_BYTES {
        return Err(ReviewError::LimitExceeded("response_bytes"));
    }
    for item in &mut diagnostics {
        item.location.case_id = Some(case.id.clone());
    }
    Ok(CaseResult {
        id: case.id.clone(),
        render_status,
        verdict: render_verdict.max(Verdict::aggregate(checks.iter().map(|check| check.verdict))),
        output,
        excluded: inputs.excluded,
        checks,
        evidence,
        diagnostics,
    })
}

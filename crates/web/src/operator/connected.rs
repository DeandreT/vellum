use ir::Sha256Digest;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::carton::JobState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Desktop,
    Kiosk,
    Mobile,
    Supplier,
}

impl Profile {
    fn from_query(profile: Option<&str>) -> Result<Option<Self>, &'static str> {
        match profile {
            None => Ok(None),
            Some("connected") => Ok(Some(Self::Desktop)),
            Some("kiosk") => Ok(Some(Self::Kiosk)),
            Some("mobile") => Ok(Some(Self::Mobile)),
            Some("supplier") => Ok(Some(Self::Supplier)),
            Some(_) => Err("This print station link has an unknown profile. Ask for a new link."),
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Desktop => "Connected print station",
            Self::Kiosk => "Scanner kiosk",
            Self::Mobile => "Mobile print station",
            Self::Supplier => "Supplier print station",
        }
    }

    pub fn class(self) -> &'static str {
        match self {
            Self::Desktop => "operator connected-desktop",
            Self::Kiosk => "operator connected-kiosk",
            Self::Mobile => "operator connected-mobile",
            Self::Supplier => "operator connected-supplier",
        }
    }

    pub fn scan_label(self) -> &'static str {
        match self {
            Self::Supplier => "Enter a site order number",
            Self::Desktop | Self::Kiosk | Self::Mobile => "Scan or enter order number",
        }
    }

    pub fn focus_on_ready(self) -> bool {
        self == Self::Kiosk
    }
}

pub enum StationEntry {
    CartonFixture,
    Connected(Profile, Station),
}

impl StationEntry {
    pub fn from_query(
        profile: Option<&str>,
        tenant: Option<String>,
        site: Option<String>,
    ) -> Result<Self, &'static str> {
        if let Some(profile) = Profile::from_query(profile)? {
            return Ok(Self::Connected(profile, Station::from_query(tenant, site)?));
        }
        if tenant.is_some() || site.is_some() {
            return Err("This print station link is missing a profile. Ask for a new link.");
        }
        Ok(Self::CartonFixture)
    }
}

#[derive(Clone, Copy)]
pub struct Station {
    tenant: Uuid,
    pub site: Uuid,
}

impl Station {
    pub fn from_query(tenant: Option<String>, site: Option<String>) -> Result<Self, &'static str> {
        let scope = |value: Option<String>| {
            value
                .and_then(|value| value.parse::<Uuid>().ok())
                .filter(|id| !id.is_nil())
        };
        Ok(Self {
            tenant: scope(tenant).ok_or("This station has no valid tenant.")?,
            site: scope(site).ok_or("This station has no valid site.")?,
        })
    }

    pub fn lookups(self) -> String {
        format!(
            "/v1/tenants/{}/sites/{}/operator/lookups",
            self.tenant, self.site
        )
    }

    pub fn jobs(self) -> String {
        format!("/v1/tenants/{}/jobs", self.tenant)
    }

    pub fn context(self) -> String {
        format!(
            "/v1/tenants/{}/sites/{}/operator/context",
            self.tenant, self.site
        )
    }
}

#[derive(Deserialize)]
pub struct OperatorContext {
    operator_id: Uuid,
}

/// Only these admission responses rule out a committed job under the saved key.
pub fn rejected_preview(status: u16, code: Option<&str>) -> Option<&'static str> {
    match (status, code) {
        (409, Some("stale_publication")) => Some(
            "The label or serial is no longer available. Look up the order again and review the new preview before submitting.",
        ),
        (410, Some("lookup_expired")) => Some(
            "The order lookup expired. Look up the order again and review the new preview before submitting.",
        ),
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub struct Recovery {
    pub station: Station,
    operator_id: Uuid,
}

impl Recovery {
    pub fn open<E>(
        station: Station,
        signed_in: Option<Uuid>,
        context: Result<OperatorContext, E>,
        read: impl FnOnce(&str) -> Result<Option<String>, String>,
    ) -> Result<(Self, Option<Submission>), String> {
        let operator_id = context
            .ok()
            .map(|context| context.operator_id)
            // Only the service supplies the recovery identity, even on loopback.
            .filter(|id| !id.is_nil() && signed_in.is_none_or(|actor| actor == *id))
            .ok_or("Cannot verify this operator at this site. Sign in and reload the station.")?;
        let scope = Self {
            station,
            operator_id,
        };
        let saved = scope.restore(read)?;
        Ok((scope, saved))
    }

    pub fn storage_key(self) -> String {
        // Never adopt a legacy tenant/site entry: it has no authenticated owner.
        format!(
            "vellum.operator.connected.{}/{}/{}",
            self.station.tenant, self.station.site, self.operator_id
        )
    }

    pub fn restore(
        self,
        read: impl FnOnce(&str) -> Result<Option<String>, String>,
    ) -> Result<Option<Submission>, String> {
        read(&self.storage_key())?
            .map(|entry| {
                serde_json::from_str(&entry)
                    .map_err(|_| "Could not read the saved request.".to_owned())
            })
            .transpose()
    }
}

#[derive(Serialize)]
pub struct Scan {
    order_key: String,
}

impl Scan {
    pub fn new(order_key: &str) -> Result<Self, &'static str> {
        let order_key = order_key.trim();
        if order_key.is_empty() || order_key.len() > 128 || order_key.chars().any(char::is_control)
        {
            return Err("Scan or enter a valid order number.");
        }
        Ok(Self {
            order_key: order_key.to_owned(),
        })
    }
}

#[derive(Deserialize)]
pub struct Lookup {
    pub lookup_id: Uuid,
    pub label_id: Uuid,
    pub publication: Publication,
    pub stock: Stock,
    pub printer_ids: Vec<String>,
    pub max_copies: u32,
    pub preview: Preview,
    operator_form: Option<PreviewForm>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewForm {
    pub title: String,
    pub fields: Vec<PreviewField>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewField {
    pub label: String,
}

#[derive(Deserialize)]
pub struct Publication {
    pub revision_id: Uuid,
    pub package_sha256: Sha256Digest,
    pub revision_number: u64,
    pub activation: u64,
}

#[derive(Deserialize)]
pub struct Stock {
    pub width_mm: f64,
    pub height_mm: f64,
    pub dpi: u32,
    pub format: String,
}

#[derive(Deserialize)]
pub struct Preview {
    pub svg: String,
    #[serde(flatten)]
    pub output: Output,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum PreviewState {
    #[default]
    Loading,
    Visible,
    Unavailable,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Output {
    content_sha256: Sha256Digest,
    content_length: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PublicationProof {
    label_id: Uuid,
    package_sha256: Sha256Digest,
    revision_number: u64,
    activation: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PrintRequest {
    pub lookup_id: Uuid,
    pub revision_id: Uuid,
    site_id: Uuid,
    pub printer_id: String,
    publication_proof: PublicationProof,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Submission {
    pub key: Uuid,
    pub job_id: Option<Uuid>,
    pub request: PrintRequest,
    output: Output,
}

#[derive(Deserialize)]
pub struct Receipt {
    pub job_id: Uuid,
}

#[derive(Deserialize)]
pub struct Status {
    job_id: Uuid,
    revision_id: Uuid,
    site_id: Uuid,
    printer_id: String,
    pub state: JobState,
    #[serde(flatten)]
    output: Output,
}

impl Lookup {
    pub fn visible_form(&self, preview: PreviewState) -> Option<&PreviewForm> {
        if preview == PreviewState::Visible {
            self.operator_form.as_ref()
        } else {
            None
        }
    }

    pub fn initial_printer(&self) -> String {
        match self.printer_ids.as_slice() {
            [only] => only.clone(),
            _ => String::new(),
        }
    }

    pub fn has_print_route(&self) -> bool {
        self.max_copies > 0 && self.printer_ids.iter().any(|printer| !printer.is_empty())
    }

    pub(super) const COPY_ERROR: &'static str = "This controlled print route allows one label.";

    pub fn prepare(
        &self,
        station: Station,
        printer: &str,
        quantity: &str,
        preview: PreviewState,
        key: Uuid,
    ) -> Result<Submission, &'static str> {
        if preview != PreviewState::Visible {
            return Err("Wait until the published label preview is visible before submitting.");
        }
        if self.max_copies == 0 || quantity.trim().parse::<u32>() != Ok(1) {
            return Err(Self::COPY_ERROR);
        }
        if printer.is_empty() || !self.printer_ids.iter().any(|allowed| allowed == printer) {
            return Err("Choose a printer assigned to this order.");
        }
        Ok(Submission {
            key,
            job_id: None,
            request: PrintRequest {
                lookup_id: self.lookup_id,
                revision_id: self.publication.revision_id,
                site_id: station.site,
                printer_id: printer.into(),
                publication_proof: PublicationProof {
                    label_id: self.label_id,
                    package_sha256: self.publication.package_sha256.clone(),
                    revision_number: self.publication.revision_number,
                    activation: self.publication.activation,
                },
            },
            output: self.preview.output.clone(),
        })
    }
}

pub fn can_start_next(state: Option<JobState>) -> bool {
    matches!(state, Some(JobState::Accepted | JobState::Captured))
}

impl Submission {
    pub fn verify(&self, status: &Status) -> Result<(), &'static str> {
        if self.job_id != Some(status.job_id)
            || self.request.revision_id != status.revision_id
            || self.request.site_id != status.site_id
            || self.request.printer_id != status.printer_id
            || self.output != status.output
        {
            return Err("The service receipt does not match this preview and print route.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const TENANT: Uuid = Uuid::from_u128(1);
    const SITE: Uuid = Uuid::from_u128(2);
    const LABEL: Uuid = Uuid::from_u128(3);
    const REVISION: Uuid = Uuid::from_u128(4);
    const LOOKUP: Uuid = Uuid::from_u128(5);
    const KEY: Uuid = Uuid::from_u128(6);
    const JOB: Uuid = Uuid::from_u128(7);

    #[test]
    fn public_profiles_reuse_one_station_and_fail_closed_on_an_unknown_profile() {
        let shared = Station::from_query(Some(TENANT.to_string()), Some(SITE.to_string())).unwrap();
        for (query, profile, title) in [
            ("connected", Profile::Desktop, "Connected print station"),
            ("kiosk", Profile::Kiosk, "Scanner kiosk"),
            ("mobile", Profile::Mobile, "Mobile print station"),
            ("supplier", Profile::Supplier, "Supplier print station"),
        ] {
            let open = |site| StationEntry::from_query(Some(query), Some(TENANT.to_string()), site);
            let StationEntry::Connected(public, station) = open(Some(SITE.to_string())).unwrap()
            else {
                panic!("connected station link selected the fixture");
            };
            assert_eq!(public, profile);
            assert_eq!(public.title(), title);
            assert!(public.class().starts_with("operator connected-"));
            assert!(!public.scan_label().is_empty());
            assert_eq!(public.focus_on_ready(), profile == Profile::Kiosk);
            assert_eq!(station.lookups(), shared.lookups());
            assert_eq!(station.jobs(), shared.jobs());
            assert_eq!(station.context(), shared.context());
            assert!(open(None).is_err());
        }
        assert!(matches!(
            StationEntry::from_query(None, None, None),
            Ok(StationEntry::CartonFixture)
        ));
        assert!(StationEntry::from_query(None, None, Some(SITE.to_string())).is_err());
        assert!(StationEntry::from_query(Some("suppllier"), None, None).is_err());
    }

    #[test]
    fn only_definitive_preview_rejections_allow_a_fresh_request() {
        assert!(
            rejected_preview(409, Some("stale_publication"))
                .unwrap()
                .contains("serial")
        );
        assert!(
            rejected_preview(410, Some("lookup_expired"))
                .unwrap()
                .contains("expired")
        );
        for (status, code) in [
            (409, Some("idempotency_conflict")),
            (409, Some("conflict")),
            (409, None),
            (409, Some("lookup_expired")),
            (410, Some("stale_publication")),
            (503, Some("stale_publication")),
        ] {
            assert_eq!(rejected_preview(status, code), None);
        }
    }

    #[test]
    fn next_scan_does_not_discard_unresolved_or_uncertain_work() {
        assert!(can_start_next(Some(JobState::Captured)));
        assert!(can_start_next(Some(JobState::Accepted)));
        for state in [
            JobState::Pending,
            JobState::Ready,
            JobState::Held,
            JobState::Uncertain,
            JobState::QueueFailed,
        ] {
            assert!(!can_start_next(Some(state)));
        }
        assert!(!can_start_next(None));
    }

    #[test]
    fn a_scan_is_sent_in_the_body_under_its_station_scope() {
        assert!(Station::from_query(None, Some(SITE.to_string())).is_err());
        let station =
            Station::from_query(Some(TENANT.to_string()), Some(SITE.to_string())).unwrap();
        assert_eq!(
            station.lookups(),
            format!("/v1/tenants/{TENANT}/sites/{SITE}/operator/lookups")
        );
        assert_eq!(station.jobs(), format!("/v1/tenants/{TENANT}/jobs"));
        assert_eq!(
            station.context(),
            format!("/v1/tenants/{TENANT}/sites/{SITE}/operator/context")
        );
        assert!(Scan::new("SO-482\n613").is_err());
        assert!(Scan::new(" ").is_err());
        assert_eq!(
            serde_json::to_value(Scan::new(" SO-482613\r\n").unwrap()).unwrap(),
            json!({"order_key":"SO-482613"})
        );
    }

    fn site_response() -> serde_json::Value {
        let package = Sha256Digest::of(b"retained package");
        let output = Sha256Digest::of(b"sample output");
        json!({
            "lookup_id": LOOKUP,
            "label_id": LABEL,
            "publication": {
                "revision_id": REVISION, "package_sha256": package, "revision_number": 2,
                "activation": 11
            },
            "stock": {"width_mm": 101.6, "height_mm": 152.4, "dpi":203, "format":"zpl"},
            "printer_ids": ["carton-capture"],
            "max_copies": 1,
            "preview": {"svg":"<svg xmlns='http://www.w3.org/2000/svg'/>",
                "content_sha256":output, "content_length":544},
        })
    }

    fn site_lookup() -> Lookup {
        serde_json::from_value(site_response()).unwrap()
    }

    #[test]
    fn presentation_only_labels_follow_the_visible_lookup_and_never_enter_recovery() {
        let mut response = site_response();
        let legacy = site_lookup();
        assert!(legacy.visible_form(PreviewState::Visible).is_none());
        response["operator_form"] = json!({
            "title":"Inspect this carton", "fields":[{"label":"Zone"},{"label":"Article"}]
        });
        let lookup: Lookup = serde_json::from_value(response.clone()).unwrap();
        assert!(lookup.visible_form(PreviewState::Loading).is_none());
        assert!(lookup.visible_form(PreviewState::Unavailable).is_none());
        let form = lookup.visible_form(PreviewState::Visible).unwrap();
        assert_eq!(form.title, "Inspect this carton");
        assert_eq!(
            form.fields
                .iter()
                .map(|f| f.label.as_str())
                .collect::<Vec<_>>(),
            ["Zone", "Article"]
        );
        let prepare = |order: &Lookup| {
            order
                .prepare(
                    Station {
                        tenant: TENANT,
                        site: SITE,
                    },
                    "carton-capture",
                    "1",
                    PreviewState::Visible,
                    KEY,
                )
                .unwrap()
        };
        assert_eq!(prepare(&lookup), prepare(&legacy));
        for forbidden in ["variable", "value"] {
            let mut bad = response.clone();
            bad["operator_form"]["fields"][0][forbidden] = json!("private");
            assert!(serde_json::from_value::<Lookup>(bad).is_err());
        }
    }

    #[test]
    fn unavailable_denied_or_invalid_context_never_reads_saved_work() {
        let station = Station {
            tenant: TENANT,
            site: SITE,
        };
        for context in [
            Err("unavailable"),
            Err("denied"),
            Ok(OperatorContext {
                operator_id: Uuid::nil(),
            }),
        ] {
            let denied = Recovery::open(station, None, context, |_| panic!("unauthorized read"));
            assert!(denied.is_err());
        }
        assert!(serde_json::from_value::<OperatorContext>(json!({})).is_err());
        let other = Ok::<_, ()>(OperatorContext {
            operator_id: Uuid::from_u128(2),
        });
        assert!(
            Recovery::open(station, Some(Uuid::from_u128(1)), other, |_| {
                panic!("read another operator's work")
            })
            .is_err()
        );
    }

    #[test]
    fn same_tab_change_preserves_only_the_returning_operators_exact_retry_or_status() {
        use std::collections::BTreeMap;

        let station = Station {
            tenant: TENANT,
            site: SITE,
        };
        let operator = |id| {
            serde_json::from_value::<OperatorContext>(json!({"operator_id":Uuid::from_u128(id)}))
        };
        let lookup = site_lookup();
        let prepare = |key| {
            lookup
                .prepare(station, "carton-capture", "1", PreviewState::Visible, key)
                .unwrap()
        };
        for job_id in [None, Some(JOB)] {
            let legacy = format!("vellum.operator.connected.{TENANT}/{SITE}");
            let unowned = serde_json::to_string(&prepare(Uuid::from_u128(23))).unwrap();
            let mut tab = BTreeMap::from([(legacy.clone(), unowned.clone())]);
            let open = |id, tab: &BTreeMap<String, String>| {
                Recovery::open(station, Some(Uuid::from_u128(id)), operator(id), |key| {
                    Ok(tab.get(key).cloned())
                })
                .unwrap()
            };
            let (a, empty) = open(10, &tab);
            assert!(empty.is_none());
            let mut pending = prepare(KEY);
            pending.job_id = job_id;
            tab.insert(a.storage_key(), serde_json::to_string(&pending).unwrap());
            let (b, empty) = open(11, &tab);
            assert!(empty.is_none());
            let other = prepare(Uuid::from_u128(24));
            tab.insert(b.storage_key(), serde_json::to_string(&other).unwrap());
            let (_, restored) = open(10, &tab);
            let restored = restored.unwrap();
            assert_eq!(restored, pending);
            let (_, local) =
                Recovery::open(station, None, operator(10), |key| Ok(tab.get(key).cloned()))
                    .unwrap();
            assert_eq!(local.as_ref(), Some(&pending));
            assert_eq!(restored.job_id, job_id);
            assert_eq!(restored.key, KEY);
            tab.remove(&a.storage_key());
            assert_eq!(open(11, &tab).1, Some(other));
            assert_eq!(tab[&legacy], unowned);
        }
    }

    #[test]
    fn submit_pins_exact_activation_and_route_without_echoing_records() {
        let package = Sha256Digest::of(b"retained package");
        let output = Sha256Digest::of(b"sample output");
        let mut lookup = site_lookup();
        assert!(lookup.preview.svg.starts_with("<svg "));
        assert_eq!(lookup.stock.width_mm, 101.6);
        assert_eq!(lookup.stock.height_mm, 152.4);
        assert_eq!(lookup.stock.dpi, 203);
        assert_eq!(lookup.stock.format, "zpl");
        let station = Station {
            tenant: TENANT,
            site: SITE,
        };
        let prepare = |lookup: &Lookup, printer, copies, preview| {
            lookup.prepare(station, printer, copies, preview, KEY)
        };
        assert!(lookup.has_print_route());
        assert_eq!(lookup.initial_printer(), "carton-capture");
        assert!(prepare(&lookup, "elsewhere", "1", PreviewState::Visible).is_err());
        assert!(prepare(&lookup, "carton-capture", "2", PreviewState::Visible).is_err());
        assert!(prepare(&lookup, "carton-capture", "1", PreviewState::Loading).is_err());
        assert!(prepare(&lookup, "carton-capture", "1", PreviewState::Unavailable).is_err());
        lookup.printer_ids.push("secondary-route".into());
        assert!(lookup.initial_printer().is_empty());
        assert!(prepare(&lookup, "", "1", PreviewState::Visible).is_err());
        let mut submission =
            prepare(&lookup, "carton-capture", "1", PreviewState::Visible).unwrap();
        lookup.max_copies = 0;
        assert!(!lookup.has_print_route());
        assert!(prepare(&lookup, "carton-capture", "1", PreviewState::Visible).is_err());
        assert_eq!(
            serde_json::to_value(&submission.request).unwrap(),
            json!({
                "lookup_id":LOOKUP, "revision_id":REVISION, "site_id":SITE,
                "printer_id":"carton-capture",
                "publication_proof":{
                    "label_id":LABEL, "package_sha256":package, "revision_number":2, "activation":11
                }
            })
        );
        let receipt: Receipt = serde_json::from_value(json!({"job_id":JOB})).unwrap();
        submission.job_id = Some(receipt.job_id);
        let mut status: Status = serde_json::from_value(json!({
            "job_id":JOB, "site_id":SITE, "revision_id":REVISION, "printer_id":"carton-capture",
            "content_sha256":output, "content_length":544, "state":"ready"
        }))
        .unwrap();
        assert_eq!(status.state, JobState::Ready);
        assert!(submission.verify(&status).is_ok());
        status.printer_id = "elsewhere".into();
        assert!(submission.verify(&status).is_err());
    }
}

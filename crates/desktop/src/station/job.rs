use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

use ir::Sha256Digest;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use uuid::Uuid;

use super::{
    Result,
    client::{Destination, Failure, INVALID, SIGN_IN, Setup},
    proof,
};

const STORAGE: &str =
    "Can't verify saved work. Close other station windows and ask your supervisor for help.";
const MISMATCH: &str = "The job doesn't match the reviewed label. Stop and ask your supervisor.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Form {
    pub title: String,
    pub fields: Vec<Field>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Field {
    pub label: String,
}

#[derive(Deserialize)]
struct Lookup {
    lookup_id: Uuid,
    label_id: Uuid,
    publication: Publication,
    stock: Stock,
    printer_ids: Vec<String>,
    max_copies: u32,
    preview: Preview,
    operator_form: Option<Form>,
}

#[derive(Deserialize)]
struct Publication {
    revision_id: Uuid,
    package_sha256: Sha256Digest,
    revision_number: u64,
    activation: u64,
}

#[derive(Deserialize)]
struct Stock {
    width_mm: f64,
    height_mm: f64,
    dpi: u16,
    format: formats::OutputFormat,
}

#[derive(Deserialize)]
struct Preview {
    svg: String,
    #[serde(flatten)]
    output: Output,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct Output {
    content_sha256: Sha256Digest,
    content_length: usize,
}

#[derive(Deserialize, Serialize)]
struct Proof {
    label_id: Uuid,
    package_sha256: Sha256Digest,
    revision_number: u64,
    activation: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    lookup_id: Uuid,
    revision_id: Uuid,
    site_id: Uuid,
    printer_id: String,
    publication_proof: Proof,
}

#[derive(Deserialize, Serialize)]
struct Pending {
    key: Uuid,
    request: Request,
    output: Output,
    job_id: Option<Uuid>,
}

#[derive(Deserialize)]
struct Receipt {
    job_id: Uuid,
}

#[derive(Deserialize)]
struct Status {
    job_id: Uuid,
    revision_id: Uuid,
    site_id: Uuid,
    printer_id: String,
    state: State,
    #[serde(flatten)]
    output: Output,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    Pending,
    Ready,
    Held,
    QueueFailed,
    Uncertain,
    Accepted,
    Captured,
}

impl State {
    pub fn finished(self) -> bool {
        matches!(self, Self::Captured | Self::Accepted)
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Pending | Self::Ready => "Waiting for the station. Check this job again.",
            Self::Held => "Job on hold. Check with your supervisor before continuing.",
            Self::QueueFailed => "Delivery is blocked. Ask your supervisor to check the queue.",
            Self::Uncertain => {
                "Output uncertain. Check the printer and contact your supervisor. Do not resend."
            }
            Self::Accepted => "Accepted by the print route. Check the printer for physical output.",
            Self::Captured => "Captured for testing. No physical print confirmed.",
        }
    }
}

pub(super) struct Review {
    pub order: String,
    pub revision: u64,
    pub form: Option<Form>,
    pub png: Vec<u8>,
    pending: Pending,
}

pub(super) fn scan(input: &str) -> Result<&str> {
    let order = input.trim();
    if order.is_empty() || order.len() > 128 || order.chars().any(char::is_control) {
        return Err("Scan one order or enter a number up to 128 bytes long.");
    }
    Ok(order)
}

impl Lookup {
    fn prepare(self, site: Uuid, printer: &str, order: String) -> Result<Review> {
        let publication = self.publication;
        if self.printer_ids.len() != 1 || self.printer_ids[0] != printer || self.max_copies != 1 {
            return Err(
                "This order isn't assigned to this destination for one label. Check the station.",
            );
        }
        if self.stock.width_mm != 101.6
            || self.stock.height_mm != 152.4
            || self.stock.dpi != 203
            || self.stock.format != formats::OutputFormat::Zpl
        {
            return Err(
                "This station needs a 4 × 6 inch label at 203 dpi. Check the assigned stock.",
            );
        }
        if self.lookup_id.is_nil()
            || self.label_id.is_nil()
            || publication.revision_id.is_nil()
            || publication.revision_number == 0
            || publication.activation == 0
            || self.preview.output.content_length == 0
        {
            return Err(INVALID);
        }
        let png = proof::render(&self.preview.svg)?;
        Ok(Review {
            order,
            revision: publication.revision_number,
            form: self.operator_form,
            png,
            pending: Pending {
                key: Uuid::new_v4(),
                job_id: None,
                output: self.preview.output,
                request: Request {
                    lookup_id: self.lookup_id,
                    revision_id: publication.revision_id,
                    site_id: site,
                    printer_id: printer.to_owned(),
                    publication_proof: Proof {
                        label_id: self.label_id,
                        package_sha256: publication.package_sha256,
                        revision_number: publication.revision_number,
                        activation: publication.activation,
                    },
                },
            },
        })
    }
}

impl Pending {
    fn receipt(
        &mut self,
        journal: &Journal,
        submit: impl FnOnce(&str, Uuid) -> std::result::Result<Receipt, Failure>,
    ) -> std::result::Result<Uuid, Failure> {
        if let Some(id) = self.job_id {
            return Ok(id);
        }
        let body = serde_json::to_string(&self.request).map_err(|_| Failure::Other(STORAGE))?;
        let receipt = submit(&body, self.key)?;
        if receipt.job_id.is_nil() {
            return Err(Failure::Other(INVALID));
        }
        self.job_id = Some(receipt.job_id);
        journal.save(self).map_err(|_| Failure::Other(STORAGE))?;
        Ok(receipt.job_id)
    }

    fn verify(&self, status: Status) -> Result<State> {
        if Some(status.job_id) != self.job_id
            || status.revision_id != self.request.revision_id
            || status.site_id != self.request.site_id
            || status.printer_id != self.request.printer_id
            || status.output != self.output
        {
            return Err(MISMATCH);
        }
        Ok(status.state)
    }
}

struct Journal {
    path: PathBuf,
    scope: Sha256Digest,
    _lock: File,
}

#[derive(Deserialize, Serialize)]
struct Record<T> {
    scope: Sha256Digest,
    pending: T,
}

impl Journal {
    fn open(
        dir: &Path,
        tenant: Uuid,
        site: Uuid,
        operator: Uuid,
        origin: &str,
        destination: Destination,
    ) -> io::Result<Self> {
        let scope = Sha256Digest::of(&serde_json::to_vec(&(
            tenant,
            site,
            operator,
            origin,
            destination,
        ))?);
        let path = dir.join(format!("vellum-{tenant}-{site}-{operator}.json"));
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.try_lock()?;
        Ok(Self {
            path,
            scope,
            _lock: lock,
        })
    }

    fn read(&self) -> io::Result<Option<Pending>> {
        match File::open(&self.path) {
            Ok(file) => {
                let saved: Record<Pending> = serde_json::from_reader(file.take(32768))?;
                if saved.scope != self.scope {
                    return Err(io::Error::other(STORAGE));
                }
                Ok(Some(saved.pending))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn save(&self, pending: &Pending) -> io::Result<()> {
        let mut tmp = NamedTempFile::new_in(self.path.parent().unwrap())?;
        serde_json::to_writer(
            &mut tmp,
            &Record {
                scope: self.scope.clone(),
                pending,
            },
        )?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path).map_err(|err| err.error)?;
        #[cfg(unix)]
        File::open(self.path.parent().unwrap())?.sync_all()?;
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        fs::remove_file(&self.path).map_err(|_| STORAGE)
    }
}

pub(super) struct Session {
    setup: Setup,
    operator: Uuid,
    journal: Journal,
}

pub(super) enum Outcome {
    Scan(&'static str),
    Check(&'static str),
    Status(State),
}

impl Session {
    pub fn open(setup: Setup) -> Result<(Self, bool)> {
        let operator = setup.context()?;
        let journal = Journal::open(
            &setup.recovery_directory,
            setup.tenant,
            setup.site,
            operator,
            &setup.origin,
            setup.destination,
        )
        .map_err(|_| STORAGE)?;
        let saved = journal.read().map_err(|_| STORAGE)?;
        if let Some(p) = &saved
            && (p.request.site_id != setup.site
                || p.request.printer_id != setup.printer_id
                || p.key.is_nil())
        {
            return Err(STORAGE);
        }
        Ok((
            Self {
                setup,
                operator,
                journal,
            },
            saved.is_some(),
        ))
    }

    pub fn setup(&self) -> &Setup {
        &self.setup
    }

    fn authorize(&self) -> Result<()> {
        if self.setup.context()? != self.operator {
            return Err(SIGN_IN);
        }
        Ok(())
    }

    pub fn lookup(&self, order: String) -> Result<Review> {
        self.authorize()?;
        let path = format!("sites/{}/operator/lookups", self.setup.site);
        let body = serde_json::json!({"order_key":scan(&order)?}).to_string();
        let lookup: Lookup = self
            .setup
            .request(&path, Some(&body), None)
            .map_err(Failure::message)?;
        lookup.prepare(self.setup.site, &self.setup.printer_id, order)
    }

    // A missing receipt permits only exact replay. Once the job ID is durable,
    // even a later transport failure must never send another POST.
    pub fn advance(&self, review: Option<Review>) -> Result<Outcome> {
        self.authorize()?;
        let mut pending = match (self.journal.read().map_err(|_| STORAGE)?, review) {
            (None, Some(review)) => {
                self.journal.save(&review.pending).map_err(|_| STORAGE)?;
                review.pending
            }
            (Some(saved), None) => saved,
            _ => return Err(STORAGE),
        };
        let id = match pending.receipt(&self.journal, |body, key| {
            self.setup.request("jobs", Some(body), Some(key))
        }) {
            Ok(id) => id,
            Err(Failure::Rejected(reason)) => {
                self.journal.clear()?;
                return Ok(Outcome::Scan(reason));
            }
            Err(Failure::Other(SIGN_IN)) => return Err(SIGN_IN),
            Err(Failure::Other(STORAGE)) => return Err(STORAGE),
            Err(Failure::Other(message)) => return Ok(Outcome::Check(message)),
        };
        let status = self.setup.request(&format!("jobs/{id}"), None, None);
        match status {
            Ok(status) => {
                let state = pending.verify(status)?;
                if matches!(
                    (self.setup.destination, state),
                    (Destination::Capture, State::Accepted)
                        | (Destination::Printer, State::Captured)
                ) {
                    return Err(
                        "The reported output differs from this station's setup. Stop and ask your supervisor to check the destination.",
                    );
                }
                Ok(Outcome::Status(state))
            }
            Err(Failure::Other(SIGN_IN)) => Err(SIGN_IN),
            Err(e) => Ok(Outcome::Check(e.message())),
        }
    }

    pub fn next(&self, state: State) -> Result<()> {
        if !state.finished() {
            return Err(MISMATCH);
        }
        self.journal.clear()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lookup() -> Lookup {
        serde_json::from_value(json!({
            "lookup_id":Uuid::from_u128(1),"label_id":Uuid::from_u128(2),
            "publication":{"revision_id":Uuid::from_u128(3),"revision_number":7,"activation":4,"package_sha256":Sha256Digest::of(b"package")},
            "stock":{"width_mm":101.6,"height_mm":152.4,"dpi":203,"format":"zpl"},
            "printer_ids":["carton-capture"],"max_copies":1,
            "preview":{"svg":r#"<svg xmlns="http://www.w3.org/2000/svg" width="101.6mm" height="152.4mm"><rect width="10" height="10"/></svg>"#,
                "content_sha256":Sha256Digest::of(b"zpl"),"content_length":3},
            "operator_form":{"title":"Dispatch","fields":[{"label":"Café"},{"label":"SSCC"}]}
        })).unwrap()
    }

    #[test]
    fn scan_preserves_identifiers_and_rejects_multiple_orders() {
        assert_eq!(scan(" 000042\r\n"), Ok("000042"));
        assert_eq!(scan("000123456789012343"), Ok("000123456789012343"));
        assert!(scan("A\nB").is_err());
        assert!(scan(" ").is_err());
        assert!(scan(&"é".repeat(65)).is_err());
    }

    #[test]
    fn route_stock_quantity_and_visible_proof_are_required() {
        let prepare = |l: Lookup| l.prepare(Uuid::from_u128(4), "carton-capture", "000042".into());
        let mut wrong = lookup();
        wrong.printer_ids = vec!["other".into()];
        assert!(prepare(wrong).is_err());
        let mut wrong = lookup();
        wrong.stock.dpi = 300;
        assert!(prepare(wrong).is_err());
        let mut wrong = lookup();
        wrong.max_copies = 2;
        assert!(prepare(wrong).is_err());
        let mut wrong = lookup();
        wrong.preview.svg = wrong.preview.svg.replace("</svg>", "<image/></svg>");
        assert!(prepare(wrong).is_err());
        let review = prepare(lookup()).unwrap();
        assert_eq!(review.revision, 7);
        assert_eq!(review.form.unwrap().fields[0].label, "Café");
        assert!(review.png.starts_with(b"\x89PNG"));
    }

    #[test]
    fn lost_reply_replays_exact_request_then_only_reads_verified_job() {
        let dir = tempfile::tempdir().unwrap();
        let site = Uuid::from_u128(4);
        let open = |actor, mode| {
            Journal::open(
                dir.path(),
                Uuid::from_u128(5),
                site,
                Uuid::from_u128(actor),
                "https://station.example",
                mode,
            )
        };
        let journal = open(6, Destination::Capture).unwrap();
        let mut pending = lookup()
            .prepare(site, "carton-capture", "CARTON-0042".into())
            .unwrap()
            .pending;
        journal.save(&pending).unwrap();
        let saved = fs::read_to_string(&journal.path).unwrap();
        for private in ["CARTON-0042", "Café", "Dispatch", "<svg", "bearer"] {
            assert!(!saved.contains(private));
        }
        let mut first = None;
        assert!(
            pending
                .receipt(&journal, |body, key| {
                    first = Some((body.to_owned(), key));
                    Err(Failure::Other("lost reply"))
                })
                .is_err()
        );
        drop(journal);
        assert!(
            open(7, Destination::Capture)
                .unwrap()
                .read()
                .unwrap()
                .is_none()
        );
        assert!(open(6, Destination::Printer).unwrap().read().is_err());
        let journal = open(6, Destination::Capture).unwrap();
        let mut recovered = journal.read().unwrap().unwrap();
        let job_id = Uuid::from_u128(8);
        recovered
            .receipt(&journal, |body, key| {
                assert_eq!(first, Some((body.to_owned(), key)));
                Ok(Receipt { job_id })
            })
            .unwrap();
        let mut known = journal.read().unwrap().unwrap();
        assert_eq!(
            known.receipt(&journal, |_, _| panic!("unexpected second submission")),
            Ok(job_id)
        );
        let status = |length| Status {
            job_id,
            revision_id: Uuid::from_u128(3),
            site_id: site,
            printer_id: "carton-capture".into(),
            state: State::Captured,
            output: Output {
                content_sha256: Sha256Digest::of(b"zpl"),
                content_length: length,
            },
        };
        assert_eq!(known.verify(status(4)), Err(MISMATCH));
        assert_eq!(known.verify(status(3)), Ok(State::Captured));
        for state in [
            State::Pending,
            State::Ready,
            State::Uncertain,
            State::QueueFailed,
            State::Held,
        ] {
            assert!(!state.finished());
        }
        assert_ne!(State::Captured.message(), State::Accepted.message());
    }
}

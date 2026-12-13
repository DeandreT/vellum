use formats::{CompileOptions, OutputFormat, compile};
use ir::{Record, RevisionPackage, Sha256Digest, Template, Value};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const TENANT: Uuid = uuid::uuid!("10000000-0000-4000-8000-000000000001");
const SITE: Uuid = uuid::uuid!("20000000-0000-4000-8000-000000000001");
pub const PRINTER: &str = "carton-capture";

#[derive(Debug, Deserialize)]
pub struct Publication {
    pub revision_id: Uuid,
    sha256: Sha256Digest,
}

pub struct Carton {
    revision_id: Uuid,
    template: Template,
    data: Record,
}

#[derive(Serialize)]
pub struct Job<'a> {
    revision_id: Uuid,
    site_id: Uuid,
    printer_id: &'static str,
    data: &'a Record,
}

#[derive(Clone, Deserialize)]
pub struct JobReceipt {
    pub job_id: Uuid,
}

#[derive(Deserialize)]
pub struct JobStatus {
    pub job_id: Uuid,
    revision_id: Uuid,
    site_id: Uuid,
    printer_id: String,
    pub state: JobState,
    content_sha256: Sha256Digest,
    content_length: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Pending,
    Ready,
    Held,
    Captured,
    Accepted,
    Uncertain,
    QueueFailed,
}

pub struct Proof {
    pub svg: String,
    pub output_sha256: Sha256Digest,
    pub output_length: usize,
}

fn fixture_package() -> Result<RevisionPackage, &'static str> {
    let template = Template::from_json(include_bytes!("../../../../examples/carton-4x6.vellum"))
        .map_err(|_| "Could not open the carton label.")?;
    RevisionPackage::new(&template).map_err(|_| "Could not package the carton label.")
}

impl Carton {
    pub fn from_publication(publication: Publication) -> Result<Self, &'static str> {
        let package = fixture_package()?;
        let bytes =
            serde_json::to_vec(&package).map_err(|_| "Could not verify the published revision.")?;
        if publication.revision_id.is_nil() || publication.sha256 != Sha256Digest::of(&bytes) {
            return Err("The publication receipt does not match this carton label.");
        }
        let data = serde_json::from_slice(include_bytes!("../../../../examples/carton-data.json"))
            .map_err(|_| "Could not read the test order.")?;
        Ok(Self {
            revision_id: publication.revision_id,
            template: package
                .verify()
                .map_err(|_| "The published label is not valid.")?,
            data,
        })
    }

    pub fn revision_id(&self) -> Uuid {
        self.revision_id
    }

    pub fn order(&self) -> &str {
        match self.data.get("order") {
            Some(Value::Text(order)) => order,
            _ => "",
        }
    }

    pub fn shipping_details(&self) -> (Option<String>, String) {
        let text = |key: &str| match self.data.get(key) {
            Some(Value::Text(value)) if !value.trim().is_empty() => Some(value.clone()),
            _ => None,
        };
        let route = text("route").map(|route| format!("Route {route}"));
        let units = match self.data.get("units") {
            Some(Value::Integer(1)) => Some("1 unit per carton".to_owned()),
            Some(Value::Integer(n)) => Some(format!("{n} units per carton")),
            _ => None,
        };
        (
            text("destination"),
            [route, units]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · "),
        )
    }

    pub fn lookup(&self, scan: &str) -> Result<Proof, &'static str> {
        if scan.trim().is_empty() {
            return Err("Scan or enter an order number.");
        }
        if scan.trim() != self.order() {
            return Err("Order not found in this test station.");
        }
        let options = CompileOptions::default();
        let zpl = compile(&self.template, &self.data, OutputFormat::Zpl, options)
            .map_err(|_| "The order did not pass print validation.")?;
        let svg = compile(&self.template, &self.data, OutputFormat::Svg, options)
            .map_err(|_| "Could not render the label preview.")?;
        Ok(Proof {
            svg: String::from_utf8(svg.bytes).map_err(|_| "The label preview is invalid.")?,
            output_sha256: zpl.sha256,
            output_length: zpl.bytes.len(),
        })
    }

    pub fn job(&self, copies: &str, printer: &str) -> Result<Job<'_>, &'static str> {
        if copies.trim().parse::<u32>() != Ok(1) {
            return Err("This print station allows exactly one label per job.");
        }
        if printer != PRINTER {
            return Err("Select the carton capture printer.");
        }
        Ok(Job {
            revision_id: self.revision_id,
            site_id: SITE,
            printer_id: PRINTER,
            data: &self.data,
        })
    }

    pub fn verify_status(
        &self,
        job_id: Uuid,
        proof: &Proof,
        status: &JobStatus,
    ) -> Result<(), &'static str> {
        if status.job_id != job_id
            || status.revision_id != self.revision_id
            || status.site_id != SITE
            || status.printer_id != PRINTER
        {
            return Err("The service returned a different job or print route.");
        }
        if status.content_sha256 != proof.output_sha256
            || status.content_length != proof.output_length
        {
            return Err("The service output does not match the previewed label.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLISHED: Uuid = Uuid::from_u128(1);

    fn publication() -> Publication {
        let package = fixture_package().unwrap();
        Publication {
            revision_id: PUBLISHED,
            sha256: Sha256Digest::of(&serde_json::to_vec(&package).unwrap()),
        }
    }

    #[test]
    fn review_uses_only_supplied_shipping_fields_and_preserves_identifiers() {
        let mut carton = Carton::from_publication(publication()).unwrap();
        carton
            .data
            .insert("destination".into(), Value::Text("000042".into()));
        carton
            .data
            .insert("route".into(), Value::Text("007".into()));
        carton.data.insert("units".into(), Value::Integer(1));
        assert_eq!(
            carton.shipping_details(),
            (
                Some("000042".into()),
                "Route 007 · 1 unit per carton".into()
            )
        );
        carton.data.remove("destination");
        carton.data.remove("route");
        assert_eq!(
            carton.shipping_details(),
            (None, "1 unit per carton".into())
        );
        carton.data.remove("units");
        assert_eq!(carton.shipping_details(), (None, String::new()));
    }

    #[test]
    fn only_the_exact_receipted_package_can_preview_and_submit() {
        assert!(
            Carton::from_publication(Publication {
                sha256: Sha256Digest::of(b"other"),
                ..publication()
            })
            .is_err()
        );
        let carton = Carton::from_publication(publication()).unwrap();
        assert_eq!(carton.revision_id(), PUBLISHED);
        assert_eq!(TENANT.to_string(), "10000000-0000-4000-8000-000000000001");
        assert!(carton.lookup(" ").is_err());
        assert!(carton.lookup("SO-482614").is_err());
        let proof = carton.lookup(" SO-482613\r\n").unwrap();
        assert!(proof.svg.contains("SO-482613"));
        assert_eq!(proof.output_length, 544);
        assert_eq!(
            proof.output_sha256.as_str(),
            "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2"
        );
        assert!(carton.job("2", PRINTER).is_err());
        assert!(carton.job("1", "other-printer").is_err());
        let job = serde_json::to_value(carton.job("1", PRINTER).unwrap()).unwrap();
        assert_eq!(job["revision_id"], PUBLISHED.to_string());
        assert_eq!(job["site_id"], SITE.to_string());
        assert_eq!(job["printer_id"], PRINTER);
        assert_eq!(job["data"]["sscc"]["value"], "000123456789012343");
    }

    #[test]
    fn job_result_requires_the_exact_revision_route_and_output() {
        let carton = Carton::from_publication(publication()).unwrap();
        let proof = carton.lookup("SO-482613").unwrap();
        let job_id = Uuid::from_u128(2);
        let receipt: JobReceipt =
            serde_json::from_value(serde_json::json!({ "job_id": job_id })).unwrap();
        let mut status: JobStatus = serde_json::from_value(serde_json::json!({
            "job_id": receipt.job_id,
            "revision_id": PUBLISHED,
            "site_id": SITE,
            "printer_id": PRINTER,
            "state": "captured",
            "content_sha256": proof.output_sha256,
            "content_length": proof.output_length,
        }))
        .unwrap();
        assert_eq!(status.state, JobState::Captured);
        assert!(carton.verify_status(job_id, &proof, &status).is_ok());
        status.content_length -= 1;
        assert!(carton.verify_status(job_id, &proof, &status).is_err());
        status.content_length = proof.output_length;
        assert!(carton.verify_status(job_id, &proof, &status).is_ok());
        status.revision_id = Uuid::from_u128(3);
        assert!(carton.verify_status(job_id, &proof, &status).is_err());
    }
}

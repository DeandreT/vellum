//! Stateless label review. Disable default features to use only the JSON contracts.
//! The host authenticates, pins stored versions and supplies cancellation. The engine
//! never receives database clients, service credentials, job IDs or printer routes.

pub mod contract;
pub use contract::*;

#[cfg(feature = "engine")]
mod engine;

#[cfg(feature = "engine")]
mod application {
    use std::cell::Cell;

    use super::*;
    use uuid::Uuid;

    /// One authorized snapshot. Construct only after checking tenant, label, version,
    /// reviewer eligibility and the caller's digest under the shared publication lock.
    /// Reopen immutable bytes after releasing the transaction. Not a wire type.
    pub struct ResolvedVersion {
        pin: StoredVersion,
        revision_id: Uuid,
        template: ir::Template,
    }

    impl ResolvedVersion {
        pub fn reopen(
            pin: &StoredVersion,
            revision_id: Uuid,
            bytes: &[u8],
        ) -> Result<Self, ReviewError> {
            if bytes.len() > MAX_ARTIFACT_BYTES || revision_id.is_nil() {
                return Err(ReviewError::InvalidSnapshot);
            }
            let template = ir::RevisionPackage::reopen(bytes, &pin.package_sha256)
                .map_err(|_| ReviewError::InvalidSnapshot)?;
            // A digest match alone does not make a workstation revision portable.
            if engine::fonts::has_links(&template) {
                return Err(ReviewError::InvalidSnapshot);
            }
            Ok(Self {
                pin: pin.clone(),
                revision_id,
                template,
            })
        }

        pub fn template(&self) -> &ir::Template {
            &self.template
        }

        pub fn revision_id(&self) -> Uuid {
            self.revision_id
        }
    }

    /// Create a fresh context for each call, inside the host's bounded worker.
    /// The callback should combine disconnect, shutdown and deadline signals.
    #[derive(Default)]
    pub struct ReviewContext<'a> {
        resolved: Option<&'a ResolvedVersion>,
        cancelled: Option<&'a (dyn Fn() -> bool + Sync)>,
        pixels: Cell<usize>,
    }

    impl<'a> ReviewContext<'a> {
        pub fn new(
            resolved: Option<&'a ResolvedVersion>,
            cancelled: &'a (dyn Fn() -> bool + Sync),
        ) -> Self {
            Self {
                resolved,
                cancelled: Some(cancelled),
                ..Self::default()
            }
        }

        pub fn resolved(&self, pin: &StoredVersion) -> Result<&ResolvedVersion, ReviewError> {
            let snapshot = self.resolved.ok_or(ReviewError::StoredVersionRequired)?;
            if &snapshot.pin != pin {
                return Err(ReviewError::VersionMismatch);
            }
            Ok(snapshot)
        }

        pub fn checkpoint(&self) -> Result<(), ReviewError> {
            if self.cancelled.is_some_and(|cancelled| cancelled()) {
                return Err(ReviewError::Cancelled);
            }
            Ok(())
        }

        /// Call before each actual raster allocation, including fallback and masks.
        pub fn charge_raster(&self, width: u32, height: u32) -> Result<(), ReviewError> {
            self.checkpoint()?;
            let pixels = u64::from(width) * u64::from(height);
            if pixels > ir::MAX_PIXELS as u64
                || pixels > (MAX_RASTER_PIXELS - self.pixels.get()) as u64
            {
                return Err(ReviewError::LimitExceeded("raster_pixels"));
            }
            self.pixels.set(self.pixels.get() + pixels as usize);
            Ok(())
        }
    }

    macro_rules! operation {
        ($local:ident, $host:ident, $request:ty, $response:ty) => {
            pub fn $local(request: &$request) -> Result<$response, ReviewError> {
                $host(request, &ReviewContext::default())
            }

            pub fn $host(
                request: &$request,
                context: &ReviewContext<'_>,
            ) -> Result<$response, ReviewError> {
                context.checkpoint()?;
                request.validate()?;
                if let Some(pin) = request.source.stored_version() {
                    context.resolved(pin)?;
                }
                let report = engine::$local(request, context)?;
                context.checkpoint()?;
                check_response_size(&report)?;
                Ok(report)
            }
        };
    }

    operation!(
        inspect_label,
        inspect_label_with,
        InspectRequest,
        InspectResponse
    );
    operation!(
        preview_label,
        preview_label_with,
        PreviewRequest,
        PreviewResponse
    );
    operation!(
        verify_label,
        verify_label_with,
        VerifyRequest,
        VerifyResponse
    );
}

#[cfg(feature = "engine")]
pub use application::*;

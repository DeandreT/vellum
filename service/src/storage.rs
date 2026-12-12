use std::{sync::Arc, time::Duration};

use anyhow::{Result, ensure};
use axum::body::Bytes;
use azure_core::{
    credentials::TokenCredential,
    error::ErrorKind,
    http::{StatusCode, Url},
};
use azure_identity::{ManagedIdentityCredential, ManagedIdentityCredentialOptions, UserAssignedId};
use azure_storage_blob::{
    BlobContainerClient,
    models::{BlobClientDownloadOptions, BlockBlobClientUploadOptions, HttpRange},
};
use azure_storage_queue::{
    QueueClient,
    models::{QueueClientSendMessageOptions, QueueMessage},
};
use ir::Sha256Digest;
use uuid::Uuid;

pub const STORAGE_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_CONTENT: usize = 2 * 1024 * 1024;

#[allow(
    deprecated,
    reason = "the service explicitly uses Rustls's ring provider"
)]
pub fn init_http_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[derive(Clone)]
pub struct Storage {
    pub blobs: Arc<BlobContainerClient>,
    pub queue: Arc<QueueClient>,
}

impl Storage {
    pub fn new(blob_url: &str, queue_url: &str, identity: Option<Uuid>) -> Result<Self> {
        let blob_url = Url::parse(blob_url)?;
        let queue_url = Url::parse(queue_url)?;
        for url in [&blob_url, &queue_url] {
            ensure!(url.query().is_none() && url.fragment().is_none());
            match identity {
                Some(_) => ensure!(url.scheme() == "https", "Storage requires HTTPS"),
                None => ensure!(
                    url.scheme() == "http" && url.host_str() == Some("127.0.0.1"),
                    "Anonymous emulator storage requires 127.0.0.1"
                ),
            }
        }
        let credential: Option<Arc<dyn TokenCredential>> = identity
            .map(|id| {
                let options = ManagedIdentityCredentialOptions {
                    user_assigned_id: Some(UserAssignedId::ClientId(id.to_string())),
                    ..Default::default()
                };
                ManagedIdentityCredential::new(Some(options)).map(|credential| credential as _)
            })
            .transpose()?;
        Ok(Self {
            blobs: Arc::new(BlobContainerClient::new(
                blob_url,
                credential.clone(),
                None,
            )?),
            queue: Arc::new(QueueClient::new(queue_url, credential, None)?),
        })
    }

    pub fn object_name(tenant: Uuid, kind: &str, digest: &Sha256Digest) -> String {
        format!("{tenant}-{kind}-{}", digest.as_str())
    }

    pub async fn pin(&self, name: &str, digest: &Sha256Digest, bytes: Bytes) -> Result<()> {
        ensure!(bytes.len() <= MAX_CONTENT, "object exceeds service limit");
        let blob = self.blobs.blob_client(name).block_blob_client();
        let options = BlockBlobClientUploadOptions::default().if_not_exists();
        let result = tokio::time::timeout(
            STORAGE_TIMEOUT,
            blob.upload(bytes.clone().into(), Some(options)),
        )
        .await?;
        match result {
            Ok(_) => Ok(()),
            Err(error)
                if error.http_status() == Some(StatusCode::PreconditionFailed)
                    || matches!(
                        error.kind(),
                        ErrorKind::HttpResponse { status: StatusCode::Conflict, error_code, .. }
                            if error_code.as_deref() == Some("BlobAlreadyExists")
                    ) =>
            {
                ensure!(
                    self.read(name, digest).await? == bytes,
                    "stored object differs"
                );
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }

    pub async fn read(&self, name: &str, digest: &Sha256Digest) -> Result<Bytes> {
        let blob = self.blobs.blob_client(name);
        tokio::time::timeout(STORAGE_TIMEOUT, async {
            let options = BlobClientDownloadOptions {
                range: Some(HttpRange::new(0, MAX_CONTENT as u64 + 1)),
                ..Default::default()
            };
            let download = blob.download(Some(options)).await?;
            ensure!(
                download
                    .properties
                    .content_length
                    .is_some_and(|length| length <= MAX_CONTENT as u64),
                "stored object exceeds service limit"
            );
            let bytes = download.body.collect().await?;
            ensure!(
                bytes.len() <= MAX_CONTENT,
                "stored object exceeds service limit"
            );
            ensure!(Sha256Digest::of(&bytes) == *digest, "stored digest differs");
            Ok(bytes)
        })
        .await?
    }

    #[allow(
        clippy::field_reassign_with_default,
        reason = "QueueMessage is non-exhaustive"
    )]
    pub async fn enqueue(&self, job_id: Uuid) -> Result<()> {
        let mut message = QueueMessage::default();
        message.message_text = Some(job_id.to_string());
        let options = QueueClientSendMessageOptions {
            message_time_to_live: Some(-1),
            ..Default::default()
        };
        tokio::time::timeout(
            STORAGE_TIMEOUT,
            self.queue.send_message(message.try_into()?, Some(options)),
        )
        .await??;
        Ok(())
    }
}

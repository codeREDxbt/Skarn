//! Resumable HTTP Laya downloader backed by `reqwest` (rustls).

use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use skarn_decision::{DecisionCancelToken, LayaDownloader, LayaError};
use tokio::io::AsyncWriteExt;

use super::common::{build_http_client, validate_decision_endpoint_url};

pub struct ReqwestLayaDownloader {
    http: reqwest::Client,
}

impl Default for ReqwestLayaDownloader {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestLayaDownloader {
    pub fn new() -> Self {
        Self {
            http: build_http_client(),
        }
    }
}

#[async_trait::async_trait]
impl LayaDownloader for ReqwestLayaDownloader {
    async fn download_to_staging(
        &self,
        url: &str,
        staging_part_path: &Path,
        cancel: &DecisionCancelToken,
    ) -> Result<PathBuf, LayaError> {
        if cancel.is_cancelled() {
            return Err(LayaError::Cancelled);
        }
        let parsed =
            validate_decision_endpoint_url(url).map_err(|e| LayaError::download(e.to_string()))?;

        if let Some(parent) = staging_part_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| LayaError::io(format!("create staging parent: {e}")))?;
        }

        let existing_len = tokio::fs::metadata(staging_part_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);

        let mut req = self.http.get(parsed);
        if existing_len > 0 {
            req = req.header("Range", format!("bytes={existing_len}-"));
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(LayaError::Cancelled),
            res = req.send() => res.map_err(|e| LayaError::download(e.to_string()))?,
        };
        let status = resp.status();
        let append = status == reqwest::StatusCode::PARTIAL_CONTENT;
        if !status.is_success() && !append {
            return Err(LayaError::download(format!(
                "Laya download failed with HTTP {status}"
            )));
        }

        let mut file = if append {
            tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(staging_part_path)
                .await
                .map_err(|e| LayaError::io(format!("open staging part for resume: {e}")))?
        } else {
            tokio::fs::File::create(staging_part_path)
                .await
                .map_err(|e| LayaError::io(format!("create staging part: {e}")))?
        };

        let mut stream = resp.bytes_stream();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(LayaError::Cancelled),
                next = stream.next() => match next {
                    Some(Ok(bytes)) => bytes,
                    Some(Err(e)) => return Err(LayaError::download(e.to_string())),
                    None => break,
                }
            };
            file.write_all(&chunk)
                .await
                .map_err(|e| LayaError::io(format!("write staging part: {e}")))?;
        }
        file.flush()
            .await
            .map_err(|e| LayaError::io(format!("flush staging part: {e}")))?;

        Ok(staging_part_path.to_path_buf())
    }
}

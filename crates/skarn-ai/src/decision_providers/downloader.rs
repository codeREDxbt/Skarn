//! Resumable HTTP Laya downloader backed by `reqwest` (rustls).

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use skarn_decision::{DecisionCancelToken, LayaDownloader, LayaError};
use tokio::io::AsyncWriteExt;

use super::common::{scrub_provider_msg, validate_decision_endpoint_url};

const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DOWNLOAD_REDIRECTS: usize = 5;

fn build_download_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(DOWNLOAD_CONNECT_TIMEOUT)
        .read_timeout(DOWNLOAD_READ_TIMEOUT)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn content_range_matches_offset(header: Option<&str>, expected_start: u64) -> bool {
    let Some(raw) = header else {
        return false;
    };
    let Some(rest) = raw.trim().strip_prefix("bytes ") else {
        return false;
    };
    let Some((start_str, _)) = rest.split_once('-') else {
        return false;
    };
    start_str.trim().parse::<u64>().ok() == Some(expected_start)
}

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
            http: build_download_client(),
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
        let mut current = validate_decision_endpoint_url(url)
            .map_err(|e| LayaError::download(scrub_provider_msg(&e.to_string(), "")))?;
        let started_https = current.scheme() == "https";

        if let Some(parent) = staging_part_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| LayaError::io(format!("create staging parent: {e}")))?;
        }

        let existing_len = tokio::fs::metadata(staging_part_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);

        let resp = {
            let mut hops = 0usize;
            loop {
                let mut req = self.http.get(current.clone());
                if existing_len > 0 {
                    req = req.header("Range", format!("bytes={existing_len}-"));
                }
                let resp = tokio::select! {
                    _ = cancel.cancelled() => return Err(LayaError::Cancelled),
                    res = req.send() => res.map_err(|e| LayaError::download(scrub_provider_msg(&e.to_string(), "")))?,
                };
                if resp.status().is_redirection() {
                    if hops >= MAX_DOWNLOAD_REDIRECTS {
                        return Err(LayaError::download(format!(
                            "Laya download exceeded {MAX_DOWNLOAD_REDIRECTS} redirects"
                        )));
                    }
                    let Some(loc) = resp
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                    else {
                        return Err(LayaError::download(format!(
                            "Laya download redirect HTTP {} missing Location header",
                            resp.status()
                        )));
                    };
                    let next = current.join(loc).map_err(|e| {
                        LayaError::download(format!("invalid redirect target: {e}"))
                    })?;
                    let validated = validate_decision_endpoint_url(next.as_str())
                        .map_err(|e| LayaError::download(scrub_provider_msg(&e.to_string(), "")))?;
                    if started_https && validated.scheme() != "https" {
                        return Err(LayaError::download(
                            "refused HTTPS-to-HTTP redirect downgrade during Laya download",
                        ));
                    }
                    current = validated;
                    hops += 1;
                    continue;
                }
                break resp;
            }
        };

        let status = resp.status();
        let append = if status == reqwest::StatusCode::PARTIAL_CONTENT {
            let range_hdr = resp
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok());
            if existing_len > 0 && !content_range_matches_offset(range_hdr, existing_len) {
                return Err(LayaError::download(
                    "Laya resume response returned mismatched Content-Range header",
                ));
            }
            existing_len > 0
        } else if !status.is_success() {
            return Err(LayaError::download(format!(
                "Laya download failed with HTTP {status}"
            )));
        } else {
            false
        };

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
                    Some(Err(e)) => return Err(LayaError::download(scrub_provider_msg(&e.to_string(), ""))),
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

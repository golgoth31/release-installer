use std::io::Write;
use std::path::Path;
use std::time::Duration;

use crate::{Error, Result, output::Progress};

pub(crate) const GITHUB_API_BASE: &str = "https://api.github.com";
const TOTAL_TIMEOUT: Duration = Duration::from_secs(300);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

pub fn client() -> Result<reqwest::Client> {
    client_with_timeouts(TOTAL_TIMEOUT, CONNECT_TIMEOUT)
}

pub fn client_with_timeouts(total: Duration, connect: Duration) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .timeout(total)
        .connect_timeout(connect)
        .build()?)
}

pub async fn download(client: &reqwest::Client, url: &str, destination: &Path) -> Result<()> {
    download_with_progress(client, url, destination, None).await
}

pub async fn download_with_progress(
    client: &reqwest::Client,
    url: &str,
    destination: &Path,
    progress: Option<&Progress>,
) -> Result<()> {
    let parent = destination
        .parent()
        .ok_or_else(|| Error::InvalidInput("download destination has no parent".to_owned()))?;
    log::debug!("GET {url}");
    let mut response = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "ri")
        .send()
        .await?
        .error_for_status()?;

    std::fs::create_dir_all(parent)?;
    let mut progress_guard = match progress {
        Some(progress) => progress.start(response.content_length())?,
        None => None,
    };
    async {
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| with_url(error, url))?
        {
            temporary.write_all(&chunk)?;
            if let Some(guard) = &progress_guard {
                guard.update(chunk.len() as u64)?;
            }
        }
        if let Some(guard) = progress_guard.take() {
            guard.finish()?;
        }
        crate::fsutil::persist(temporary, destination, None)
    }
    .await
}

pub async fn github_versions_at(
    client: &reqwest::Client,
    api_base: &str,
    owner: &str,
    repo: &str,
    limit: usize,
) -> Result<Vec<String>> {
    #[derive(serde::Deserialize)]
    struct GitHubRelease {
        tag_name: String,
    }

    let url = format!("{api_base}/repos/{owner}/{repo}/releases?page=1&per_page={limit}");
    log::debug!("GET {url}");
    let response = client
        .get(&url)
        .header(reqwest::header::USER_AGENT, "ri")
        .send()
        .await?
        .error_for_status()?;
    let releases: Vec<GitHubRelease> = response
        .json()
        .await
        .map_err(|error| with_url(error, &url))?;
    Ok(releases
        .into_iter()
        .map(|release| release.tag_name)
        .collect())
}

/// Body errors do not carry the URL on their own.
fn with_url(error: reqwest::Error, url: &str) -> reqwest::Error {
    match url.parse() {
        Ok(url) => error.with_url(url),
        Err(_) => error,
    }
}

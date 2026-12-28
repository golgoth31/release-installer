use std::io::Write;
use std::path::Path;

use crate::{Error, Result};

pub async fn download(client: &reqwest::Client, url: &str, destination: &Path) -> Result<()> {
    let parent = destination
        .parent()
        .ok_or_else(|| Error::InvalidInput("download destination has no parent".to_owned()))?;
    let mut response = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "ri")
        .send()
        .await?
        .error_for_status()?;

    tokio::fs::create_dir_all(parent).await?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    while let Some(chunk) = response.chunk().await? {
        temporary.write_all(&chunk)?;
    }
    temporary.as_file().sync_all()?;
    temporary
        .persist(destination)
        .map_err(|error| Error::Io(error.error))?;
    Ok(())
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
    let response = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "ri")
        .send()
        .await?
        .error_for_status()?;
    let releases: Vec<GitHubRelease> = response.json().await?;
    Ok(releases
        .into_iter()
        .map(|release| release.tag_name)
        .collect())
}

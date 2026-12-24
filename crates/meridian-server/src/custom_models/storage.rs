use super::settings::CustomModelInput;
use reqwest::Client;
use std::io::Write;
use std::path::Path as FsPath;
use std::time::Duration;
use tempfile::NamedTempFile;
use tokio::io::AsyncReadExt;

pub(super) fn relay_client() -> Result<Client, String> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(150))
        .build()
        .map_err(|_| "Could not initialize the model HTTP client.".into())
}

pub(super) async fn read_configs(path: &FsPath) -> Result<Vec<CustomModelInput>, String> {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("Could not open custom-model settings.".into()),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file
            .metadata()
            .await
            .map_err(|_| "Could not inspect custom-model settings.")?
            .permissions()
            .mode()
            & 0o077
            != 0
        {
            return Err(
                "custom-models.json must not be accessible by other users (chmod 600).".into(),
            );
        }
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .await
        .map_err(|_| "Could not read custom-model settings.")?;
    serde_json::from_slice(&bytes).map_err(|_| "Custom-model settings are invalid.".into())
}

pub(super) fn save_configs(
    path: &FsPath,
    models: Vec<CustomModelInput>,
) -> Result<Vec<CustomModelInput>, String> {
    let error = |_| "Could not write custom-model settings.".to_owned();
    let mut file = NamedTempFile::new_in(path.parent().ok_or("Missing settings directory.")?)
        .map_err(error)?;
    serde_json::to_writer_pretty(&mut file, &models)
        .map_err(|_| "Could not encode custom-model settings.")?;
    file.write_all(b"\n").map_err(error)?;
    file.as_file().sync_all().map_err(error)?;
    file.persist(path)
        .map_err(|_| "Could not replace custom-model settings.")?;
    Ok(models)
}

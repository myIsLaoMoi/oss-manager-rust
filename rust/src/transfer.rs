use crate::{
    error::{Code::*, Error, Result},
    files::Upload,
    service::Request,
    store::*,
    types,
};
use axum::extract::Multipart;
use md5::{Digest, Md5};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
#[cfg(windows)]
use tokio::io::AsyncReadExt;
use tokio::{fs::File, io::AsyncWriteExt};
use url::Url;

struct Writer {
    temp: tempfile::TempPath,
    file: File,
    size: i64,
    limit: i64,
    hash: Md5,
    head: Vec<u8>,
}
impl Writer {
    fn open(root: &Path, limit: i64) -> Result<Self> {
        let (file, temp) = tempfile::NamedTempFile::new_in(child(root, "temp")?)?.into_parts();
        Ok(Self {
            temp,
            file: File::from_std(file),
            size: 0,
            limit,
            hash: Md5::new(),
            head: vec![],
        })
    }
    async fn push(&mut self, bytes: &[u8]) -> Result<()> {
        self.size += bytes.len() as i64;
        if self.size > self.limit {
            return Err(SizeLimitExceeded.into());
        }
        let count = (16 - self.head.len()).min(bytes.len());
        self.head.extend_from_slice(&bytes[..count]);
        self.hash.update(bytes);
        self.file.write_all(bytes).await?;
        Ok(())
    }
    async fn finish(mut self, name: String, target: Option<(String, String)>) -> Result<Upload> {
        self.file.flush().await?;
        drop(self.file);
        Ok(Upload {
            temp: self.temp,
            name,
            size: self.size,
            md5: hex::encode(self.hash.finalize()),
            target,
        })
    }
}

pub async fn multipart(
    app: &Arc<App>,
    r: &mut Request,
    mut input: Multipart,
    max: i64,
) -> Result<()> {
    // Preserve the selected bucket and project while the multipart body streams in.
    let snapshot = if r.op == "file.upload" {
        Some(app.blocking(false, |s| s.config()).await?)
    } else {
        None
    };
    let mut file = None;
    while let Some(mut field) = input.next_field().await.map_err(|_| InvalidArgument)? {
        let key = field.name().unwrap_or("").to_owned();
        if key == "file" && file.is_none() {
            let name = field.file_name().unwrap_or("").trim().to_owned();
            let mut out = Writer::open(&app.root, max)?;
            while let Some(chunk) = field.chunk().await.map_err(|_| InvalidArgument)? {
                if r.op == "bigfile.upload_chunk" && out.size + chunk.len() as i64 > max {
                    return Err(ChunkInvalid.into());
                }
                out.push(&chunk).await?;
            }
            file = Some(out.finish(name, None).await?);
        } else if matches!(key.as_str(), "name" | "project") && r.args[&key].is_null() {
            let mut val = Vec::new();
            while let Some(chunk) = field.chunk().await.map_err(|_| InvalidArgument)? {
                if val.len() + chunk.len() > 4096 {
                    return Err(InvalidArgument.into());
                }
                val.extend_from_slice(&chunk);
            }
            r.args[&key] = json!(String::from_utf8(val).map_err(|_| InvalidArgument)?);
        }
    }
    let mut file = file.ok_or_else(|| InvalidArgument.with("缺少上传文件字段：file"))?;
    if let Some(c) = snapshot {
        let b = c.s("current_bucket").to_owned();
        let p = if r.args.s("project").trim().is_empty() {
            c.s("current_project")
        } else {
            r.args.s("project")
        }
        .to_owned();
        file.target = Some(
            app.blocking(false, move |s| {
                let bucket = s.bucket(&b)?;
                let project = s.project(&bucket, &p)?;
                Ok((bucket, project))
            })
            .await?,
        );
        if !r.args.s("name").trim().is_empty() {
            file.name = r.args.s("name").trim().to_owned()
        }
    }
    r.upload = Some(file);
    Ok(())
}
fn remote_error(err: reqwest::Error) -> Error {
    if err.is_timeout() {
        DownloadTimeout.into()
    } else {
        DownloadFailed.into()
    }
}
pub async fn remote(app: &App, a: &Value, max: i64, target: (String, String)) -> Result<Upload> {
    let raw = a.s("url").trim();
    if !raw
        .split_once("://")
        .is_some_and(|(_, rest)| !rest.is_empty() && !rest.starts_with(['/', '?', '#', '\\']))
        || raw.contains('\\')
    {
        return Err(UrlInvalid.into());
    }
    let url = Url::parse(raw).map_err(|_| UrlInvalid)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
        || raw.chars().any(char::is_whitespace)
    {
        return Err(UrlInvalid.into());
    }
    let base = url
        .path_segments()
        .and_then(|mut v| v.next_back())
        .unwrap_or("");
    let original = percent_encoding::percent_decode_str(base)
        .decode_utf8()
        .map_err(|_| UrlInvalid)?;
    let requested = a.s("file_name").trim();
    let mut name = if requested.is_empty() {
        original.to_string()
    } else {
        requested.to_owned()
    };
    types::validate_file(&name)?;
    let mut suffix = types::ext(&original);
    if !requested.is_empty() && !a.s("extension").trim().is_empty() {
        let e = a.s("extension").trim().trim_start_matches('.');
        if e.is_empty() || e.len() > 16 || !e.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(InvalidArgument.into());
        }
        suffix = format!(".{}", e.to_ascii_lowercase());
    }
    let mut response = app
        .client
        .get(url)
        .header("Accept-Encoding", "identity")
        .send()
        .await
        .map_err(remote_error)?;
    if response.status() != 200
        || response
            .headers()
            .get("Content-Encoding")
            .is_some_and(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity") && !v.is_empty())
    {
        return Err(DownloadFailed.into());
    }
    let length = response.content_length();
    if length.is_some_and(|n| n > max as u64) {
        return Err(SizeLimitExceeded.into());
    }
    let mut out = Writer::open(&app.root, max)?;
    while let Some(chunk) = response.chunk().await.map_err(remote_error)? {
        out.push(&chunk).await?
    }
    if length.is_some_and(|n| n != out.size as u64) {
        return Err(DownloadFailed.into());
    }
    if types::ext(&name).is_empty() {
        name.push_str(if suffix.is_empty() {
            types::sniff(&out.head)
        } else {
            &suffix
        })
    }
    out.finish(name, Some(target)).await
}

#[cfg(windows)]
pub async fn local(app: &Arc<App>, r: &mut Request) -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let max = app.prepare(r).await?;
    let mut out = Writer::open(&app.root, max)?;
    if r.op == "bigfile.upload_chunk" {
        let encoded = r.args.required("data_base64")?;
        let data = STANDARD.decode(encoded).map_err(|_| ChunkInvalid)?;
        if data.len() > max as usize {
            return Err(ChunkInvalid.into());
        }
        out.push(&data).await?;
        r.upload = Some(out.finish(String::new(), None).await?);
        return Ok(());
    }
    let scope = app.target(r).await?;
    let path = Path::new(r.args.required("source")?);
    if !path.is_file() {
        return Err(NotFound.into());
    }
    let name = if r.args.s("name").trim().is_empty() {
        path.file_name()
            .and_then(|v| v.to_str())
            .ok_or(InvalidArgument)?
    } else {
        r.args.s("name")
    };
    let mut src = File::open(path).await?;
    let mut buf = vec![0; 65536];
    loop {
        let n = src.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        out.push(&buf[..n]).await?;
    }
    let upload = out.finish(name.trim().to_owned(), Some(scope)).await?;
    if r.op == "file.upload_big" {
        if upload.size == 0 {
            return Err(InvalidArgument.into());
        }
        if !r.args.s("md5").is_empty() && !r.args.s("md5").eq_ignore_ascii_case(&upload.md5) {
            return Err(UploadMd5Mismatch.into());
        }
    }
    r.upload = Some(upload);
    Ok(())
}

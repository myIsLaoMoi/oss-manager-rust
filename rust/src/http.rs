use crate::{
    error::{Code::*, Error, Result},
    files::Download,
    service::{Output, Request},
    store::*,
    transfer, types,
};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{DefaultBodyLimit, FromRequest, Multipart, Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{MethodFilter as Verb, on},
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::json;
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;
use tower_http::services::{ServeDir, ServeFile};

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.code.details().1).unwrap(),
            Json(json!({"ok":false,"error":self.json()})),
        )
            .into_response()
    }
}

const GET: Verb = Verb::GET;
const POST: Verb = Verb::POST;
const PUT: Verb = Verb::PUT;
const DELETE: Verb = Verb::DELETE;
const ROUTES: &[(Verb, &str, &str)] = &[
    (GET, "/system/ping", "system.ping"),
    (GET, "/system/status", "system.status"),
    (GET, "/system/consistency", "system.consistency"),
    (GET, "/system/link-consistency", "system.link_consistency"),
    (
        POST,
        "/system/link-consistency/repair",
        "system.link_consistency.repair",
    ),
    (GET, "/user", "user.profile"),
    (POST, "/user/login", "user.login"),
    (POST, "/user/create", "user.create"),
    (POST, "/user/add", "user.create"),
    (POST.or(PUT), "/user/password", "user.password"),
    (POST.or(PUT), "/user/update", "user.password"),
    (POST, "/user/verify-password", "user.verify_password"),
    (POST, "/user/token/renew", "user.token.renew"),
    (GET, "/config", "config.get"),
    (PUT, "/config", "config.update"),
    (PUT, "/config/current", "config.set_current"),
    (PUT, "/config/token-ttl", "config.set_token_ttl"),
    (PUT, "/config/max-upload-size", "config.set_max_upload_size"),
    (GET, "/config/server", "config.server.get"),
    (PUT, "/config/server", "config.server.set"),
    (GET, "/bucket/list", "bucket.list"),
    (GET, "/bucket/info/{name}", "bucket.info"),
    (POST, "/bucket/add", "bucket.add"),
    (POST, "/bucket/use/{name}", "bucket.use"),
    (DELETE, "/bucket/delete/{name}", "bucket.delete"),
    (GET, "/project/list", "project.list"),
    (GET, "/project/info/{name}", "project.info"),
    (POST, "/project/add", "project.add"),
    (POST, "/project/use/{name}", "project.use"),
    (DELETE, "/project/delete/{name}", "project.delete"),
    (POST, "/file/upload", "file.upload"),
    (POST, "/file/upload-url", "file.upload_url"),
    (GET, "/file/list", "file.list"),
    (GET, "/file/info/{identifier}", "file.get"),
    (GET, "/file/preview/{identifier}", "file.preview"),
    (GET, "/file/download/{identifier}", "file.download"),
    (DELETE, "/file/delete/{identifier}", "file.delete"),
    (POST, "/file/delete-batch", "file.delete_batch"),
    (POST, "/big-file/init", "bigfile.init"),
    (
        POST,
        "/big-file/chunk/{upload_id}/{index}",
        "bigfile.upload_chunk",
    ),
    (GET, "/big-file/status/{upload_id}", "bigfile.status"),
    (POST, "/big-file/complete/{upload_id}", "bigfile.complete"),
    (DELETE, "/big-file/abort/{upload_id}", "bigfile.abort"),
    (GET, "/big-file/list", "bigfile.list"),
    (GET, "/big-file/sessions", "bigfile.sessions"),
    (GET, "/trash/list", "trash.list"),
    (GET, "/trash/info/{trash_id}", "trash.get"),
    (POST, "/trash/restore/{trash_id}", "trash.restore"),
    (DELETE, "/trash/delete/{trash_id}", "trash.delete"),
    (DELETE.or(GET), "/trash/empty", "trash.empty"),
    (POST, "/share/add", "share.add"),
    (GET, "/share/list", "share.list"),
    (GET, "/share/info/{share_id}", "share.info"),
    (DELETE, "/share/delete/{share_id}", "share.delete"),
    (GET, "/share/s/{token}", "share.download"),
    (POST, "/temp/upload", "temp.upload"),
    (GET, "/temp/preview/{file_name}", "temp.preview"),
];

pub fn router(app: Arc<App>, web: PathBuf) -> Router {
    let mut api = Router::new();
    for &(verb, path, op) in ROUTES {
        api = api.route(
            path,
            on(
                verb,
                move |State(s): State<Arc<App>>,
                      Path(params): Path<HashMap<String, String>>,
                      request: axum::extract::Request| async move {
                    let start = std::time::Instant::now();
                    let method = request.method().clone();
                    let response = handle(s.clone(), op, params, request).await.into_response();
                    let message = format!(
                        "{method} /api{path} {} {}ms",
                        response.status().as_u16(),
                        start.elapsed().as_millis()
                    );
                    s.log("web.log", &message);
                    if response.status().is_server_error() {
                        s.log("error.log", &message)
                    }
                    response
                },
            ),
        );
    }
    let api = api
        .fallback(
            |State(s): State<Arc<App>>, request: axum::extract::Request| async move {
                let token = token(&request);
                s.blocking(false, move |db| db.authenticate(&token))
                    .await
                    .err()
                    .unwrap_or(NotFound.into())
            },
        )
        .layer(DefaultBodyLimit::disable())
        .with_state(app);
    let mut router = Router::new().nest("/api", api);
    if web.join("index.html").is_file() {
        let index = ServeFile::new(web.join("index.html"));
        for path in [
            "/", "/login", "/file", "/bucket", "/share", "/trash", "/config", "/system", "/user",
        ] {
            router = router.route_service(path, index.clone());
            if path != "/" && path != "/login" {
                router = router.route_service(&format!("{path}/{{*rest}}"), index.clone())
            }
        }
        router = router.fallback_service(ServeDir::new(web));
    }
    // Spring treats path parameters on the API prefix as part of the same route.
    Router::new()
        .fallback_service(router)
        .layer(axum::middleware::from_fn(normalize_api_prefix))
}

async fn normalize_api_prefix(
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let uri = req.uri();
    if let Some(tail) = uri.path().strip_prefix("/api;")
        && let Some((_, rest)) = tail.split_once('/')
    {
        let mut path = format!("/api/{rest}");
        if let Some(q) = uri.query() {
            path.push('?');
            path.push_str(q)
        }
        if let Ok(uri) = path.parse() {
            *req.uri_mut() = uri
        }
    }
    next.run(req).await
}

fn token(req: &axum::extract::Request) -> String {
    req.headers()
        .get("X-OSS-Token")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_owned()
}
async fn handle(
    app: Arc<App>,
    op: &str,
    params: HashMap<String, String>,
    req: axum::extract::Request,
) -> Result<Response> {
    let range = req
        .headers()
        .get(header::RANGE)
        .and_then(|s| s.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let mut r = Request {
        op: op.to_owned(),
        args: json!({}),
        token: token(&req),
        upload: None,
    };
    let json_body = matches!(
        op,
        "user.login"
            | "user.create"
            | "user.password"
            | "user.verify_password"
            | "user.token.renew"
            | "config.update"
            | "config.set_current"
            | "config.set_token_ttl"
            | "config.set_max_upload_size"
            | "config.server.set"
            | "system.link_consistency.repair"
            | "bucket.add"
            | "project.add"
            | "file.upload_url"
            | "file.delete_batch"
            | "bigfile.init"
            | "share.add"
    );
    if json_body {
        if !crate::service::PUBLIC.contains(&op) {
            app.prepare(&r).await?;
        }
        let bytes = to_bytes(req.into_body(), 4 * 1024 * 1024)
            .await
            .map_err(|_| InvalidArgument)?;
        if bytes.is_empty() {
            return Err(InvalidArgument.with("请求体不能为空"));
        }
        r.args = serde_json::from_slice(&bytes).map_err(|_| JsonParseError)?;
        if !r.args.is_object() {
            return Err(InvalidArgument.into());
        }
    } else {
        for (k, v) in url::form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes()) {
            if matches!(
                k.as_ref(),
                "page" | "size" | "sort" | "search" | "force" | "time" | "name" | "project"
            ) {
                r.args[k.as_ref()] = json!(v)
            }
        }
        for (k, v) in params {
            r.args[k] = json!(v)
        }
        if matches!(
            op,
            "bucket.delete"
                | "project.delete"
                | "share.delete"
                | "trash.empty"
                | "trash.delete"
                | "bigfile.abort"
        ) && r.args["time"].is_null()
        {
            app.prepare(&r).await?;
            return Err(InvalidArgument.with("缺少请求参数：time"));
        }
        if matches!(op, "file.upload" | "temp.upload" | "bigfile.upload_chunk") {
            let max = app.prepare(&r).await?;
            let input = Multipart::from_request(req, &())
                .await
                .map_err(|_| InvalidArgument)?;
            transfer::multipart(&app, &mut r, input, max).await?;
        }
    }
    match app.execute(r).await? {
        Output::Json(v) => Ok(Json(json!({"ok":true,"data":v})).into_response()),
        Output::File(d) => send_file(d, op, &range).await,
    }
}
fn byte_range(s: &str, len: u64) -> Result<Option<(u64, u64)>> {
    let (left, right) = s
        .strip_prefix("bytes=")
        .and_then(|v| v.split(',').next())
        .and_then(|v| v.trim().split_once('-'))
        .ok_or(InvalidArgument)?;
    let parse = |v: &str| v.parse::<u64>().map_err(|_| InvalidArgument);
    let (start, end) = if left.is_empty() {
        (len.saturating_sub(parse(right)?), len)
    } else {
        (
            parse(left)?,
            if right.is_empty() {
                len
            } else {
                parse(right)?.saturating_add(1).min(len)
            },
        )
    };
    Ok((start < end).then_some((start, end)))
}
async fn send_file(d: Download, op: &str, range: &str) -> Result<Response> {
    let name = d.info.s("file_name");
    let preview = op.ends_with(".preview");
    if preview && types::mime(&types::ext(name)).is_empty() {
        return Err(PreviewUnsupported.into());
    }
    let mime = if op == "file.download" {
        "application/octet-stream"
    } else {
        d.info.s("mime_type")
    };
    let mut file = tokio::fs::File::from_std(d.file);
    let len = file.metadata().await?.len();
    let disposition = if preview { "inline" } else { "attachment" };
    const SAFE: &percent_encoding::AsciiSet =
        &NON_ALPHANUMERIC.remove(b'.').remove(b'-').remove(b'_');
    let escaped = utf8_percent_encode(name, SAFE).to_string();
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(
            header::CONTENT_DISPOSITION,
            format!("{disposition}; filename*=UTF-8''{escaped}"),
        )
        .header(header::ACCEPT_RANGES, "bytes")
        .header("X-Content-Type-Options", "nosniff");
    if op == "temp.preview" {
        builder = builder.header(header::CACHE_CONTROL, "no-cache, no-store, must-revalidate")
    }
    if preview {
        builder = builder.header(header::CONTENT_SECURITY_POLICY, "sandbox")
    }
    let mut count = len;
    if !range.trim().is_empty() {
        let Some((start, end)) = byte_range(range, len)? else {
            return builder
                .status(416)
                .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                .body(Body::empty())
                .map_err(|_| InternalError.into());
        };
        count = end - start;
        file.seek(std::io::SeekFrom::Start(start)).await?;
        builder = builder.status(206).header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{len}", end - 1),
        );
    }
    builder
        .header(header::CONTENT_LENGTH, count)
        .body(Body::from_stream(ReaderStream::with_capacity(
            file.take(count),
            65536,
        )))
        .map_err(|_| InternalError.into())
}

#[cfg(test)]
mod contract {
    use super::*;
    use std::collections::BTreeSet;
    type Endpoints = BTreeSet<(String, String)>;

    fn endpoint(method: &str, path: &str) -> (String, String) {
        let path = path
            .split('/')
            .map(|part| if part.contains('{') { ":param" } else { part })
            .collect::<Vec<_>>()
            .join("/");
        (method.to_ascii_uppercase(), path)
    }
    fn methods() -> Endpoints {
        let mut routes = Endpoints::new();
        for &(verbs, path, _) in ROUTES {
            for (verb, method) in [
                (GET, "GET"),
                (POST, "POST"),
                (PUT, "PUT"),
                (DELETE, "DELETE"),
            ] {
                if verbs.or(verb) == verbs {
                    routes.insert(endpoint(method, path));
                }
            }
        }
        routes
    }

    // Read the original annotations directly, including parameter-less mappings
    // and Spring's multiple method/path aliases.
    #[test]
    fn java_controller_routes_match() {
        let mut java = Endpoints::new();
        let dir = "../src/main/java/org/lazy/oss/controller";
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if !path.to_string_lossy().ends_with("Controller.java") {
                continue;
            }
            let src = std::fs::read_to_string(path).unwrap();
            let mut prefix = "";
            for line in src.lines().map(str::trim).filter(|l| l.starts_with('@')) {
                let Some((verb, args)) = line[1..].split_once("Mapping") else {
                    continue;
                };
                let mut paths = args
                    .split('"')
                    .skip(1)
                    .step_by(2)
                    .filter(|p| p.starts_with('/'))
                    .collect::<Vec<_>>();
                if verb == "Request" && !args.contains("RequestMethod.") {
                    if let Some(p) = paths.first() {
                        prefix = p
                    }
                    continue;
                }
                if paths.is_empty() {
                    paths.push("")
                }
                for path in paths {
                    let full = format!("{prefix}{path}");
                    let Some(p) = full.strip_prefix("/api") else {
                        continue;
                    };
                    if verb == "Request" {
                        for v in ["GET", "DELETE", "POST", "PUT"] {
                            if args.contains(&format!("RequestMethod.{v}")) {
                                java.insert(endpoint(v, p));
                            }
                        }
                    } else {
                        java.insert(endpoint(verb, p));
                    }
                }
            }
        }
        assert_eq!(java, methods());
    }
    // Verify every literal Axios method and path in the supplied dist bundle.
    #[test]
    fn bundled_client_routes_exist() {
        let root = std::path::Path::new("../src/main/resources/static");
        let html = std::fs::read_to_string(root.join("index.html")).unwrap();
        let asset = html
            .split('"')
            .find(|s| s.ends_with(".js"))
            .unwrap()
            .trim_start_matches('/');
        let js = std::fs::read_to_string(root.join(asset)).unwrap();
        let mut calls = Endpoints::new();
        for part in js.split("$t.").skip(1) {
            let Some((method, args)) = part.split_once('(') else {
                continue;
            };
            if !matches!(method, "get" | "put" | "post" | "delete") {
                continue;
            }
            let quote = args.chars().next().unwrap();
            assert!(
                matches!(quote, '"' | '\x60' | '\''),
                "expected literal API path"
            );
            calls.insert(endpoint(method, args[1..].split(quote).next().unwrap()));
        }
        assert!(
            calls.len() >= 49,
            "the bundled HTTP client has changed, check its API calls"
        );
        let routes = methods();
        assert!(
            calls.is_subset(&routes),
            "missing client routes: {:?}",
            calls.difference(&routes).collect::<Vec<_>>()
        );
    }
}

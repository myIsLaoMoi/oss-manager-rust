//! Exercise the real executable, including its routing, SQLite files and restarts.
//! Every test owns a fresh data root and ephemeral loopback port.
use reqwest::{Client, RequestBuilder, Response};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
};
use tempfile::TempDir;

struct Server {
    process: Child,
    root: TempDir,
    base: String,
    token: String,
    client: Client,
    pipe: String,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
impl Server {
    fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let (process, base, pipe) = launch(root.path());
        Self {
            process,
            base,
            pipe,
            root,
            token: String::new(),
            client: Client::builder().no_proxy().build().unwrap(),
        }
    }
    fn restart(&mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
        (self.process, self.base, self.pipe) = launch(self.root.path());
    }
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.root.path().join("data/oss.db")).unwrap()
    }
    fn req(&self, method: &str, path: &str) -> RequestBuilder {
        self.client
            .request(method.parse().unwrap(), format!("{}/api/{path}", self.base))
            .header("X-OSS-Token", &self.token)
    }
    fn body(&self, method: &str, path: &str, args: Value) -> RequestBuilder {
        self.req(method, path)
            .header("Content-Type", "application/json")
            .body(args.to_string())
    }
    async fn post(&self, p: &str, a: Value) -> Value {
        ok(self.body("POST", p, a)).await
    }
    async fn get(&self, p: &str) -> Value {
        ok(self.req("GET", p)).await
    }
    async fn del(&self, p: &str) -> Value {
        ok(self.req("DELETE", p)).await
    }
    async fn setup() -> Self {
        let mut s = Self::start();
        let credentials = json!({"username":"alice","password":"测试 password"});
        let profile = s.post("user/create", credentials.clone()).await;
        assert!(profile.get("token").is_none());
        let login = s.post("user/login", credentials).await;
        s.token = login["token"].as_str().unwrap().into();
        assert_eq!(s.token.len(), 32);
        let b = s.post("bucket/add", json!({"name":"MyBucket"})).await;
        assert_eq!(b["bucket"], "mybucket");
        assert_eq!(b["current"], true);
        let p = s.post("project/add", json!({"name":"Photos"})).await;
        assert_eq!(p["name"], "photos");
        assert_eq!(p["current"], true);
        s
    }
    fn upload(&self, path: &str, name: &str, bytes: &[u8]) -> RequestBuilder {
        let mut data=format!("--test-boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
        data.extend_from_slice(bytes);
        data.extend_from_slice(b"\r\n--test-boundary--\r\n");
        self.req("POST", path)
            .header(
                "Content-Type",
                "multipart/form-data; boundary=test-boundary",
            )
            .body(data)
    }
    async fn put_file(&self, name: &str, bytes: &[u8]) -> Value {
        ok(self.upload("file/upload", name, bytes)).await
    }
}
fn launch(root: &Path) -> (Child, String, String) {
    let pipe = format!(
        r"\\.\pipe\oss-rust-test-{}",
        root.file_name().unwrap().to_string_lossy()
    );
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_oss-manager"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .env("OSS_ROOT", root)
        .env("OSS_HOST", "127.0.0.1")
        .env("OSS_PORT", "0")
        .env("OSS_PIPE", &pipe)
        .env("OSS_IPC_ENABLED", "true")
        .env_remove("OSS_ALLOW_RESET")
        .env_remove("OSS_STATIC_DIR")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    let base = first
        .split_whitespace()
        .find(|s| s.starts_with("http://"))
        .expect("server failed to bind")
        .to_string();
    (child, base, pipe)
}
async fn result(r: RequestBuilder) -> (u16, Value) {
    let response = r.send().await.unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("HTTP {status} {text}")),
    )
}
async fn ok(r: RequestBuilder) -> Value {
    let (status, v) = result(r).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["ok"], true);
    assert!(v.get("error").is_none());
    v["data"].clone()
}
async fn error(r: RequestBuilder, status: u16, code: &str) {
    let (s, v) = result(r).await;
    assert_eq!(s, status, "{v}");
    assert_eq!(v["ok"], false, "{v}");
    assert_eq!(v["error"]["code"], code, "{v}");
}
async fn bytes(resp: Response, expected: &[u8]) {
    assert_eq!(resp.bytes().await.unwrap().as_ref(), expected)
}
#[tokio::test]
async fn frontend_login_config_and_restart() {
    let mut s = Server::setup().await;
    assert_eq!(s.get("system/ping").await, "服务正常");
    for route in [
        "/",
        "/user/avatar",
        "/login",
        "/file/manage",
        "/system/manage",
        "/config/manage",
        "/bucket/manage",
        "/share/manage",
        "/trash/manage",
    ] {
        let html = s
            .client
            .get(format!("{}{route}", s.base))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(html.contains("id=\"app\""), "{route}");
        if route == "/" {
            let path = html.split('"').find(|v| v.ends_with(".js")).unwrap();
            let js = s
                .client
                .get(format!("{}{path}", s.base))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            assert!(js.contains("X-OSS-Token"));
        }
    }
    error(s.client.get(format!("{}/api/user", s.base)), 401, "OSS-018").await;
    error(s.req("GET", "not-exist"), 404, "OSS-002").await;
    error(
        s.body(
            "POST",
            "user/login",
            json!({"username":"alice","password":"bad"}),
        ),
        401,
        "OSS-020",
    )
    .await;
    let login = json!({"username":"alice","password":"测试 password"});
    assert_eq!(s.post("user/login", login.clone()).await["token"], s.token);
    let new = s.post("user/token/renew", login).await;
    error(s.req("GET", "config"), 401, "OSS-018").await;
    s.token = new["token"].as_str().unwrap().to_owned();
    assert_eq!(s.get("user").await["current_bucket"], "mybucket");
    assert_eq!(s.get("config").await["current_project"], "photos");
    assert_eq!(s.get("config/server").await["restart_required"], false);
    let saved = ok(s.body("PUT", "config/server", json!({"port":4444}))).await;
    assert_eq!(saved["restart_required"], true);
    let c=ok(s.body("PUT","config",json!({"max_upload_size":"2 KB","size_unit":"mb","token_ttl_seconds":86400,"current_user":"fake"}))).await;
    assert_eq!(c["current_user"], "alice");
    assert_eq!(c["size_unit"], "MB");
    assert_eq!(c["max_upload_size"], 2048);
    error(
        s.body(
            "PUT",
            "config",
            json!({"size_unit":"wrong","current_project":""}),
        ),
        400,
        "OSS-001",
    )
    .await;
    assert_eq!(s.get("config").await, c);
    error(
        s.upload("file/upload", "test.txt", &vec![0; 2049]),
        413,
        "OSS-303",
    )
    .await;
    s.restart();
    assert_eq!(s.get("config").await, c);
    assert_eq!(s.get("config/server").await["restart_required"], false);
    let status = s.get("system/status").await;
    assert_eq!(status["base_url"], s.base);
    assert_eq!(status["files"]["data/oss.db"]["exists"], true);
    s.db()
        .execute(
            "UPDATE user_account SET token_expires_at='2000-01-01T00:00:00'",
            [],
        )
        .unwrap();
    error(s.req("GET", "user"), 401, "OSS-019").await;
}
#[tokio::test]
async fn files_ranges_search_and_share_limits() {
    let s = Server::setup().await;
    let file = s.put_file("my file.txt", b"hello world").await;
    assert_eq!(file["md5"], "5eb63bbbe01eeed093cb22bb8f5acdc3");
    assert_eq!(
        file["preview_url"],
        format!("{}/api/file/preview/my file.txt", s.base)
    );
    assert_eq!(s.get("file/info/my%2520file.txt").await, file);
    error(
        s.upload("file/upload", "copy.txt", b"hello world"),
        409,
        "OSS-304",
    )
    .await;
    error(
        s.upload("file/upload", "MY FILE.TXT", b"different"),
        409,
        "OSS-105",
    )
    .await;
    error(
        s.upload("file/upload?name=..%2Fbad", "x.txt", b"abc"),
        400,
        "OSS-102",
    )
    .await;
    let video = s.put_file("video.mp4", b"abcde").await;
    let range = s
        .req("GET", "file/preview/video.mp4")
        .header("Range", "bytes=1-3")
        .send()
        .await
        .unwrap();
    assert_eq!(range.status(), 206);
    assert_eq!(range.headers()["content-range"], "bytes 1-3/5");
    bytes(range, b"bcd").await;
    let r = s
        .req("GET", "file/preview/video.mp4")
        .header("Range", "bytes=9-")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 416);
    assert_eq!(
        s.get("file/list?sort=size&size=1").await["records"][0],
        file
    );
    assert_eq!(
        s.get("file/list?search=VID&sort=id").await["records"][0],
        video
    );
    error(s.req("GET", "file/list?sort=other"), 400, "OSS-001").await;
    let share = s
        .post(
            "share/add",
            json!({"file_id":file["file_id"],"max_downloads":1,"expire_days":0}),
        )
        .await;
    let link = share["share_url"].as_str().unwrap();
    let (a, b) = tokio::join!(s.client.get(link).send(), s.client.get(link).send());
    let mut replies = [a.unwrap(), b.unwrap()];
    replies.sort_by_key(|r| r.status());
    let [first, next] = replies;
    assert_eq!(first.status(), 200);
    bytes(first, b"hello world").await;
    assert_eq!(next.status(), 410);
    assert!(next.text().await.unwrap().contains("OSS-502"));
    let id = share["share_id"].as_str().unwrap();
    assert_eq!(
        s.get(&format!("share/info/{id}")).await["download_count"],
        1
    );
    error(
        s.req("DELETE", &format!("share/delete/{id}?force=true")),
        400,
        "OSS-001",
    )
    .await;
    s.del(&format!("share/delete/{id}?force=true&time=1")).await;
    error(s.client.get(link), 404, "OSS-500").await;
    assert_eq!(s.get("share/list").await["total"], 0);
}
#[tokio::test]
async fn batch_trash_restore_and_consistency() {
    let s = Server::setup().await;
    s.put_file("a.txt", b"one").await;
    s.put_file("b.txt", b"two").await;
    let batch = s
        .post(
            "file/delete-batch",
            json!({"identifiers":["a.txt","no.txt"]}),
        )
        .await;
    assert_eq!(batch["deleted_count"], 1);
    assert_eq!(batch["failed"][0]["code"], "OSS-002");
    let id = batch["deleted"][0]["trash_id"].as_str().unwrap();
    assert_eq!(s.get(&format!("trash/info/{id}")).await["present"], true);
    assert_eq!(s.get("system/consistency").await["consistent"], true);
    s.post(&format!("trash/restore/{id}"), json!({})).await;
    assert_eq!(s.get("file/list").await["total"], 2);
    let folder = s.root.path().join("repository/mybucket/photos");
    fs::write(folder.join("a.txt"), b"changed").unwrap();
    fs::write(folder.join("other.txt"), b"unknown").unwrap();
    let check = s.get("system/consistency").await;
    assert_eq!(check["issue_counts"]["file"], 3, "{check}");
    assert_eq!(fs::read(folder.join("a.txt")).unwrap(), b"changed");
    fs::write(folder.join("a.txt"), b"one").unwrap();
    fs::remove_file(folder.join("other.txt")).unwrap();
    let item = s.del("file/delete/a.txt").await;
    let id = item["trash_id"].as_str().unwrap();
    s.put_file("a.txt", b"replacement").await;
    error(
        s.req("POST", &format!("trash/restore/{id}")),
        409,
        "OSS-401",
    )
    .await;
    error(
        s.req("DELETE", &format!("trash/delete/{id}?time=1")),
        400,
        "OSS-016",
    )
    .await;
    s.del(&format!("trash/delete/{id}?time=1&force=true")).await;
    assert_eq!(s.get(&format!("trash/info/{id}")).await["is_delete"], true);
    assert_eq!(s.get("trash/list").await["total"], 0);
    assert_eq!(s.get("system/consistency").await["consistent"], true);
    s.del("file/delete/b.txt").await;
    assert_eq!(s.get("trash/empty?time=1&force=true").await["files"], 1);
}
#[tokio::test]
async fn restore_project_and_bucket() {
    let s = Server::setup().await;
    let f = s.put_file("hi.txt", b"test").await;
    for (kind, name) in [("project", "photos"), ("bucket", "mybucket")] {
        let path = format!("{kind}/delete/{name}?time=1");
        error(s.req("DELETE", &path), 400, "OSS-016").await;
        let removed = s.del(&format!("{path}&force=true")).await;
        assert_eq!(removed["files"], 1);
        let id = removed["trash_id"].as_str().unwrap();
        let report = s.get("system/consistency").await;
        assert_eq!(report["consistent"], true, "{report}");
        error(
            s.req("POST", &format!("trash/restore/{id}")),
            400,
            "OSS-016",
        )
        .await;
        s.post(&format!("trash/restore/{id}?force=true"), json!({}))
            .await;
        if kind == "bucket" {
            s.post("bucket/use/mybucket", json!({})).await;
        }
        s.post("project/use/photos", json!({})).await;
        assert_eq!(s.get("file/info/hi.txt").await, f);
    }
}
#[tokio::test]
async fn chunks_out_of_order_restart_and_abort() {
    let mut s = Server::setup().await;
    let session = s
        .post(
            "big-file/init",
            json!({"file_name":"large.txt","size":5,"chunk_size":3}),
        )
        .await;
    let id = session["upload_id"].as_str().unwrap();
    assert_eq!(session["missing"], json!([0, 1]));
    error(
        s.upload(&format!("big-file/chunk/{id}/0"), "chunk", b"1"),
        400,
        "OSS-602",
    )
    .await;
    ok(s.upload(&format!("big-file/chunk/{id}/1"), "chunk", b"lo")).await;
    error(
        s.req("POST", &format!("big-file/complete/{id}")),
        400,
        "OSS-603",
    )
    .await;
    s.restart();
    assert_eq!(
        s.get(&format!("big-file/status/{id}")).await["received_bytes"],
        2
    );
    ok(s.upload(&format!("big-file/chunk/{id}/0"), "chunk", b"hel")).await;
    let result = s.post(&format!("big-file/complete/{id}"), json!({})).await;
    assert!(
        result["file"]["file_id"]
            .as_str()
            .unwrap()
            .starts_with("oss-big-file-")
    );
    assert_eq!(s.get("file/list").await["total"], 0);
    assert_eq!(s.get("big-file/list").await["total"], 1);
    bytes(
        s.req("GET", "file/download/large.txt")
            .send()
            .await
            .unwrap(),
        b"hello",
    )
    .await;
    error(
        s.req("GET", &format!("big-file/status/{id}")),
        404,
        "OSS-600",
    )
    .await;
    let second = s
        .post(
            "big-file/init",
            json!({"file_name":"again.txt","size":3,"chunk_size":3,"md5":"bad"}),
        )
        .await;
    let id = second["upload_id"].as_str().unwrap();
    ok(s.upload(&format!("big-file/chunk/{id}/0"), "part", b"abc")).await;
    error(
        s.req("POST", &format!("big-file/complete/{id}")),
        400,
        "OSS-605",
    )
    .await;
    assert_eq!(
        s.get("big-file/sessions").await["records"][0]["received_chunks"],
        1
    );
    s.del(&format!("big-file/abort/{id}?force=true&time=1"))
        .await;
    assert_eq!(s.get("big-file/sessions").await["total"], 0);
}

#[tokio::test]
async fn avatar_public_preview_and_link_repair() {
    let s = Server::setup().await;
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(3, 2)
        .write_to(&mut buf, image::ImageFormat::Png)
        .unwrap();
    let png = buf.into_inner();
    error(
        s.upload("temp/upload", "test.png", b"invalid"),
        400,
        "OSS-001",
    )
    .await;
    let v = ok(s.upload("temp/upload", "file.jpg", &png)).await;
    assert_eq!(v["file_name"], "user_avatar.png");
    assert_eq!(s.get("user").await["avatar"], v["avatar"]);
    let response = s
        .client
        .get(v["avatar"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers()["content-type"], "image/png");
    bytes(response, &png).await;
    s.db()
        .execute(
            "UPDATE user_account SET avatar='http://old:8888/api/temp/preview/user_avatar.png'",
            [],
        )
        .unwrap();
    assert_eq!(s.get("system/link-consistency").await["mismatch_count"], 1);
    error(
        s.body(
            "POST",
            "system/link-consistency/repair",
            json!({"password":"incorrect"}),
        ),
        401,
        "OSS-020",
    )
    .await;
    let fixed = s
        .post(
            "system/link-consistency/repair",
            json!({"password":"测试 password"}),
        )
        .await;
    assert_eq!(fixed["updated_count"], 1);
    assert_eq!(fixed["report"]["consistent"], true);
    assert_eq!(s.get("user").await["avatar"], v["avatar"]);
}
#[tokio::test]
async fn url_upload_with_redirects_and_size_limits() {
    use axum::{Router, response::Redirect, routing::get};
    let s = Server::setup().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new()
        .route("/big", get(|| async { vec![7u8; 4096] }))
        .route("/file", get(|| async { "%PDF-test" }))
        .route(
            "/bad",
            get(|| async { ([("Content-Encoding", "gzip")], "bad") }),
        )
        .route("/go", get(|| async { Redirect::temporary("/file") }));
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    for bad in [
        "http:///files/a.txt",
        "ftp://localhost/test",
        "https://u:pass@localhost/x",
        "",
    ] {
        error(
            s.body("POST", "file/upload-url", json!({"url":bad})),
            400,
            "OSS-300",
        )
        .await;
    }
    let v=s.post("file/upload-url",json!({"url":format!("{host}/go"),"file_name":"示例","bucket":"ignored","project":"ignored"})).await;
    assert_eq!(v["file_name"], "示例.pdf");
    assert_eq!(v["bucket"], "mybucket");
    error(
        s.body(
            "POST",
            "file/upload-url",
            json!({"url":format!("{host}/bad")}),
        ),
        502,
        "OSS-301",
    )
    .await;
    ok(s.body(
        "PUT",
        "config/max-upload-size",
        json!({"max_upload_size":"1kb"}),
    ))
    .await;
    error(
        s.body(
            "POST",
            "file/upload-url",
            json!({"url":format!("{host}/big")}),
        ),
        413,
        "OSS-303",
    )
    .await;
    assert_eq!(s.root.path().join("temp").read_dir().unwrap().count(), 0);
    task.abort();
}
#[tokio::test]
async fn database_error_rolls_back_disk_move() {
    let s = Server::setup().await;
    let f = s.put_file("rollback.txt", b"keep").await;
    s.db().execute_batch("CREATE TRIGGER before_trash BEFORE INSERT ON trash_records BEGIN SELECT RAISE(ABORT,'simulated write error'); END;").unwrap();
    error(s.req("DELETE", "file/delete/rollback.txt"), 500, "OSS-005").await;
    assert_eq!(s.get("file/info/rollback.txt").await, f);
    bytes(
        s.req("GET", "file/download/rollback.txt")
            .send()
            .await
            .unwrap(),
        b"keep",
    )
    .await;
    assert_eq!(s.get("system/consistency").await["consistent"], true);
    assert_eq!(s.get("trash/list").await["total"], 0);
}
#[tokio::test]
async fn java_schema_password_and_existing_files() {
    // This fixture uses the upstream DDL and the output of Java PasswordUtils.hashHex("兼容pass", salt).
    let java = include_str!("../../src/main/java/org/lazy/oss/io/SqliteDatabase.java");
    let mut s = Server::start();
    s.process.kill().unwrap();
    s.process.wait().unwrap();
    let db = s.db();
    for stmt in java
        .split("\"\"\"")
        .filter(|part| part.trim().starts_with("CREATE TABLE"))
    {
        let table = stmt.split_whitespace().nth(5).unwrap();
        db.execute_batch(&format!("DROP TABLE {table};{stmt};"))
            .unwrap();
    }
    db.execute_batch("INSERT INTO server_config VALUES (1,1,1,'localhost',4122);
        INSERT INTO config VALUES(1,1,'compat','bucket','project',52428800,8589934592,8388608,86400,4,'MB','zh-CN',604800);
        INSERT INTO user_account VALUES(1,1,'u-01234567','compat','07669c20746a2a38abdbe6eb7a41ab55d431b69d791c03d31f9be119bddfbe8d','0123456789abcdeffedcba9876543210','','','','bucket','project','2025-01-01T00:00:00','2025-01-01T00:00:00','',0,'');
        INSERT INTO files VALUES('oss-file-20250101-1',0,'compat','bucket','project','old.txt','.txt','text',5,'5d41402abc4b2a76b9719d911017c592',0,'','');").unwrap();
    drop(db);
    let dir = s.root.path().join("repository/bucket/project");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("old.txt"), b"hello").unwrap();
    (s.process, s.base, s.pipe) = launch(s.root.path());
    let login = s
        .post(
            "user/login",
            json!({"username":"compat","password":"兼容pass"}),
        )
        .await;
    s.token = login["token"].as_str().unwrap().to_owned();
    bytes(
        s.req("GET", "file/download/oss-file-20250101-1")
            .send()
            .await
            .unwrap(),
        b"hello",
    )
    .await;
    assert_eq!(s.get("system/consistency").await["consistent"], true);
    s.post(
        "user/password",
        json!({"username":"compat","old_password":"兼容pass","new_password":"updated"}),
    )
    .await;
    error(
        s.body(
            "PUT",
            "user/update",
            json!({"username":"compat","old_password":"updated","new_password":"again"}),
        ),
        400,
        "OSS-016",
    )
    .await;
    assert_eq!(fs::read(dir.join("old.txt")).unwrap(), b"hello");
}

#[cfg(windows)]
#[tokio::test]
async fn windows_pipe_and_http_share_one_backend() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::windows::named_pipe::{ClientOptions, NamedPipeClient},
    };
    async fn send(pipe: &mut NamedPipeClient, raw: &str) -> Value {
        pipe.write_u32_le(raw.len() as u32).await.unwrap();
        pipe.write_all(raw.as_bytes()).await.unwrap();
        let len = pipe.read_u32_le().await.unwrap();
        let mut bytes = vec![0u8; len as usize];
        pipe.read_exact(&mut bytes).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
    let s = Server::setup().await;
    let mut pipe = ClientOptions::new().open(&s.pipe).unwrap();
    let hello = send(&mut pipe, r#"{"id":1,"op":"hello"}"#).await;
    assert_eq!(hello["data"]["protocol_version"], 2);
    assert_eq!(send(&mut pipe, "{bad").await["error"]["code"], "OSS-006");
    assert_eq!(
        send(&mut pipe, r#"{"id":2,"op":"config.get"}"#).await["error"]["code"],
        "OSS-018"
    );
    let req =
        |op: &str, args: Value| json!({"op":op,"args":args,"token":s.token,"id":3}).to_string();
    let cfg = send(&mut pipe, &req("config.get", json!({}))).await;
    assert_eq!(cfg["data"], s.get("config").await);
    let src = s.root.path().join("sample.txt");
    fs::write(&src, b"sample").unwrap();
    let v = send(&mut pipe, &req("file.upload", json!({"source":src}))).await;
    assert_eq!(v["data"], s.get("file/info/sample.txt").await);
    let file = send(
        &mut pipe,
        &req("file.download", json!({"file_id":v["data"]["file_id"]})),
    )
    .await;
    assert_eq!(
        fs::read(file["data"]["path"].as_str().unwrap()).unwrap(),
        b"sample"
    );
    let init = send(
        &mut pipe,
        &req("bigfile.init", json!({"file_name":"ipc.txt","size":3})),
    )
    .await;
    let id = &init["data"]["upload_id"];
    let status = send(
        &mut pipe,
        &req(
            "bigfile.upload_chunk",
            json!({"upload_id":id,"index":0,"data_base64":"YWJj"}),
        ),
    )
    .await;
    assert_eq!(status["data"]["received_bytes"], 3, "{status}");
    s.post(
        &format!("big-file/complete/{}", id.as_str().unwrap()),
        json!({}),
    )
    .await;
    bytes(
        s.req("GET", "file/download/ipc.txt").send().await.unwrap(),
        b"abc",
    )
    .await;
}

#[tokio::test]
async fn context_access_limits_and_validation() {
    let s = Server::setup().await;
    assert_eq!(
        s.get("bucket/list").await["records"][0]["projects"][0]["current"],
        true
    );
    assert_eq!(s.get("bucket/info/MYBUCKET").await["name"], "mybucket");
    s.post("project/add", json!({"name":"Other"})).await;
    assert_eq!(s.get("project/list").await["total"], 2);
    assert_eq!(s.get("project/info/other").await["current"], false);
    let other = ok(s.upload(
        "file/upload?project=Other&bucket=ignored&name=copy.txt",
        "original.txt",
        b"one",
    ))
    .await;
    assert_eq!(other["project"], "other");
    assert_eq!(other["bucket"], "mybucket");
    assert_eq!(s.get("file/list").await["total"], 0);
    ok(s.body("PUT", "config/current", json!({"project":"other"}))).await;
    assert_eq!(s.get("file/info/copy.txt").await, other);
    assert_eq!(
        s.post("user/verify-password", json!({"password":"测试 password"}))
            .await["valid"],
        true
    );
    error(
        s.body(
            "POST",
            "user/add",
            json!({"username":"b","password":"test"}),
        ),
        409,
        "OSS-003",
    )
    .await;
    error(
        s.body("POST", "bucket/add", json!({"name":"CON"})),
        400,
        "OSS-202",
    )
    .await;
    error(
        s.body("POST", "project/add", json!({"name":".."})),
        400,
        "OSS-205",
    )
    .await;
    error(
        s.body("PUT", "config", json!({"max_upload_size":"1.5MB"})),
        400,
        "OSS-001",
    )
    .await;
    error(
        s.body("PUT", "config/token-ttl", json!({"token_ttl_seconds":0})),
        400,
        "OSS-001",
    )
    .await;
    error(
        s.body("PUT", "config/server", json!({"host":"bad:host"})),
        400,
        "OSS-001",
    )
    .await;
    error(
        s.body(
            "POST",
            "big-file/init",
            json!({"file_name":"abc","size":1,"chunk_size":10485761}),
        ),
        400,
        "OSS-602",
    )
    .await;
    error(s.req("GET", "file/list?page=0"), 400, "OSS-001").await;
    for i in 2..=12 {
        let name = format!("file-{i}.txt");
        s.put_file(&name, name.as_bytes()).await;
    }
    let page = s.get("file/list?sort=id&page=2&size=9").await;
    assert_eq!(page["total"], 12);
    assert_eq!(page["total_pages"], 2);
    assert_eq!(page["records"][0]["file_name"], "file-10.txt");
}

#[tokio::test]
async fn large_streams_and_expired_sessions() {
    let s = Server::setup().await;
    let payload = vec![75; 3 * 1024 * 1024];
    let out = s.put_file("large.bin", &payload).await;
    assert_eq!(out["size"], payload.len());
    error(s.req("GET", "file/preview/large.bin"), 415, "OSS-701").await;
    let range = s
        .req("GET", "file/download/large.bin")
        .header("Range", "bytes=-100")
        .send()
        .await
        .unwrap();
    assert_eq!(range.status(), 206);
    bytes(range, &payload[..100]).await;
    let args = json!({"file_name":"piece.bin","size":2,"chunk_size":1});
    ok(s.body("PUT", "config", json!({"upload_max_active_per_user":1}))).await;
    let init = s.post("big-file/init", args.clone()).await;
    let id = init["upload_id"].as_str().unwrap();
    error(s.body("POST", "big-file/init", args), 429, "OSS-604").await;
    s.db()
        .execute(
            "UPDATE big_file_sessions SET expires_at='2000-01-01T00:00:00'",
            [],
        )
        .unwrap();
    error(
        s.req("GET", &format!("big-file/status/{id}")),
        410,
        "OSS-601",
    )
    .await;
    assert_eq!(s.get("big-file/sessions").await["total"], 0);
    assert!(!s.root.path().join("temp/big-file").exists());
}

#[tokio::test]
async fn repeated_project_deletes_have_separate_indexes() {
    let s = Server::setup().await;
    let path = "project/delete/photos?time=1&force=true";
    let first = s.put_file("info.txt", b"original").await;
    let a = s.del(path).await;
    s.post("project/add", json!({"name":"photos"})).await;
    s.put_file("info.txt", b"next").await;
    let b = s.del(path).await;
    let report = s.get("system/consistency").await;
    assert_eq!(report["consistent"], true, "{report}");
    s.del(&format!(
        "trash/delete/{}?time=1&force=true",
        b["trash_id"].as_str().unwrap()
    ))
    .await;
    s.post(
        &format!(
            "trash/restore/{}?force=true",
            a["trash_id"].as_str().unwrap()
        ),
        json!({}),
    )
    .await;
    s.post("project/use/photos", json!({})).await;
    assert_eq!(s.get("file/info/info.txt").await, first);
    assert_eq!(s.get("system/consistency").await["consistent"], true);
    error(
        s.client.get(format!("{}/api;x/system/status", s.base)),
        401,
        "OSS-018",
    )
    .await;
}

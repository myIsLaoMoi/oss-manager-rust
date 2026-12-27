//! Shared request boundary. Network transfer never holds a SQLite transaction.
use crate::{
    big::MAX_CHUNK,
    error::{Code::*, Result},
    files::{Download, Upload},
    store::*,
};
use serde_json::{Value, json};
use std::sync::Arc;

pub enum Output {
    Json(Value),
    File(Download),
}
pub const PUBLIC: &[&str] = &[
    "hello",
    "system.ping",
    "user.check",
    "user.login",
    "user.create",
    "user.reset",
    "user.delete",
    "share.download",
];

pub struct Request {
    pub op: String,
    pub args: Value,
    pub token: String,
    pub upload: Option<Upload>,
}

fn authorize(s: &Store, op: &str, token: &str) -> Result<()> {
    if PUBLIC.contains(&op) || op == "temp.preview" {
        return Ok(());
    }
    s.authenticate(token)
}
impl App {
    pub async fn blocking<T: Send + 'static>(
        self: &Arc<Self>,
        write: bool,
        f: impl FnOnce(&Store) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let app = self.clone();
        tokio::task::spawn_blocking(move || app.run(write, f))
            .await
            .map_err(|_| InternalError)?
    }
    pub async fn prepare(self: &Arc<Self>, r: &Request) -> Result<i64> {
        let op = r.op.clone();
        let token = r.token.clone();
        self.blocking(false, move |s| {
            authorize(s, &op, &token)?;
            Ok(match op.as_str() {
                "bigfile.upload_chunk" => MAX_CHUNK,
                "file.upload_big" => s.config()?.n("max_large_upload_size"),
                _ => s.config()?.n("max_upload_size"),
            })
        })
        .await
    }
    pub async fn target(self: &Arc<Self>, r: &Request) -> Result<(String, String)> {
        let project = if r.op == "file.upload" {
            r.args.s("project").to_owned()
        } else {
            String::new()
        };
        self.blocking(false, move |s| s.scope("", &project)).await
    }
    pub async fn execute(self: &Arc<Self>, mut r: Request) -> Result<Output> {
        if r.op == "file.upload_url" {
            let max = self.prepare(&r).await?;
            let target = self.target(&r).await?;
            r.upload = Some(crate::transfer::remote(self, &r.args, max, target).await?);
        }
        let write = !matches!(
            r.op.as_str(),
            "hello"
                | "system.ping"
                | "system.status"
                | "system.link_consistency"
                | "system.consistency"
                | "user.profile"
                | "user.check"
                | "user.verify_password"
                | "file.get"
                | "file.download"
                | "file.preview"
                | "temp.preview"
                | "file.list"
                | "file.list_big"
                | "bigfile.list"
                | "bigfile.status"
                | "config.get"
                | "config.list"
                | "config.server.get"
                | "bucket.list"
                | "bucket.get"
                | "bucket.info"
                | "project.get"
                | "project.info"
                | "project.list"
                | "trash.list"
                | "trash.get"
                | "share.list"
                | "share.get"
                | "share.info"
        );
        self.blocking(write, move |s| s.dispatch(&r)).await
    }
}
impl Store<'_> {
    fn dispatch(&self, r: &Request) -> Result<Output> {
        let op = r.op.as_str();
        authorize(self, op, &r.token)?;
        let a = &r.args;
        let file = || r.upload.as_ref().ok_or(InvalidArgument);
        let id = || a.required("identifier");
        let data = match op {
            "hello" => {
                json!({"protocol_version":2,"service":"oss-manager","service_version":env!("CARGO_PKG_VERSION"),"root":self.root(),"pipe":self.app.pipe,"pid":std::process::id(),"token_required":true,"public_ops":PUBLIC,"root_switching_supported":false,"switched":false})
            }
            "system.ping" => json!("服务正常"),
            "system.status" => self.status()?,
            "system.consistency" => self.consistency()?,
            "system.link_consistency" | "system.link_consistency.repair" => {
                self.links(op.ends_with(".repair"), a)?
            }
            "file.list" | "file.list_big" | "bigfile.list" => {
                self.file_list(a, op != "file.list")?
            }
            "file.get" => self.file_view(self.locate(id()?)?),
            "file.delete" => self.trash_file(id()?)?,
            "file.delete_batch" => self.batch(a)?,
            "file.upload" | "file.upload_url" | "file.upload_big" => {
                self.commit_file(file()?, op == "file.upload_big")?
            }
            "temp.upload" => self.avatar(file()?)?,
            "file.download" | "file.preview" => {
                let f = self.locate(id()?)?;
                let path = self.file_path(&f)?;
                return Ok(Output::File(Download::open(f, path)?));
            }
            "temp.preview" => return Ok(Output::File(self.load_avatar(a.required("file_name")?)?)),
            "share.download" => {
                return Ok(Output::File(self.public_download(a.required("token")?)?));
            }
            _ if op.starts_with("user.") => self.user(op, a)?,
            _ if op.starts_with("config.") => self.settings(op, a)?,
            _ if op.starts_with("bucket.") || op.starts_with("project.") => self.spaces(op, a)?,
            _ if op.starts_with("bigfile.") => self.big(op, a, r.upload.as_ref())?,
            _ if op.starts_with("trash.") => self.trash(op, a)?,
            _ if op.starts_with("share.") => self.shares(op, a)?,
            _ => return Err(NotFound.with(format!("未知操作：{op}"))),
        };
        Ok(Output::Json(data))
    }
}

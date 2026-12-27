use crate::{
    error::{Code::*, Result},
    files::Upload,
    store::*,
    types,
};
use md5::{Digest, Md5};
use rusqlite::params;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
};

pub const MAX_CHUNK: i64 = 10 * 1024 * 1024;
fn expected(s: &Value, i: i64) -> Result<i64> {
    if !(0..s.n("total_chunks")).contains(&i) {
        return Err(ChunkInvalid.into());
    }
    Ok((s.n("size") - s.n("chunk_size") * i).min(s.n("chunk_size")))
}

impl Store<'_> {
    fn session_dir(&self, id: &str) -> Result<PathBuf> {
        if !id.starts_with("big-") {
            return Err(UploadNotFound.into());
        }
        under(self.root(), &["temp", "big-file", id])
    }
    fn part(&self, id: &str, i: i64) -> Result<PathBuf> {
        under(&self.session_dir(id)?, &["chunks", &format!("{i}.part")])
    }
    fn clear_session(&self, id: &str) -> Result<()> {
        self.retire(&self.session_dir(id)?)?;
        self.retire_empty(&under(self.root(), &["temp", "big-file"])?)?;
        self.db
            .execute("DELETE FROM big_file_sessions WHERE upload_id=?", [id])?;
        Ok(())
    }
    fn describe(&self, mut s: Value) -> Result<Value> {
        let id = s.s("upload_id");
        let dir = child(&self.session_dir(id)?, "chunks")?;
        let mut uploaded = Vec::new();
        let mut received = 0;
        if dir.is_dir() {
            for e in fs::read_dir(dir)? {
                let e = e?;
                if let Some(i) = e
                    .file_name()
                    .to_string_lossy()
                    .strip_suffix(".part")
                    .and_then(|v| v.parse::<i64>().ok())
                    && expected(&s, i).is_ok()
                    && e.file_type()?.is_file()
                {
                    uploaded.push(i);
                    received += e.metadata()?.len();
                }
            }
        }
        uploaded.sort_unstable();
        uploaded.dedup();
        let missing: Vec<i64> = (0..s.n("total_chunks"))
            .filter(|i| uploaded.binary_search(i).is_err())
            .collect();
        s.as_object_mut().unwrap().remove("version");
        s["expire_time"] = s.as_object_mut().unwrap().remove("expires_at").unwrap();
        s["received_chunks"] = json!(uploaded.len());
        s["received_bytes"] = json!(received);
        s["uploaded"] = json!(uploaded);
        s["missing"] = json!(missing);
        Ok(s)
    }
    fn begin(&self, a: &Value) -> Result<Value> {
        let c = self.config()?;
        let (bucket, project) = self.scope(a.s("bucket"), a.s("project"))?;
        let name = a.s("file_name").trim();
        types::validate_file(name)?;
        let size = a.number("size", 0)?;
        if size <= 0 {
            return Err(InvalidArgument.into());
        }
        if size > c.n("max_large_upload_size") {
            return Err(SizeLimitExceeded.into());
        }
        let mut chunk = a.number("chunk_size", 0)?;
        if chunk <= 0 {
            chunk = c.n("upload_chunk_size")
        }
        if !(1..=MAX_CHUNK).contains(&chunk) {
            return Err(ChunkInvalid.into());
        }
        let total = (size - 1) / chunk + 1;
        if total > 100_000 {
            return Err(ChunkInvalid.into());
        }
        let count: i64 = self
            .db
            .query_row("SELECT count(*) FROM big_file_sessions", [], |r| r.get(0))?;
        if count >= c.n("upload_max_active_per_user") {
            return Err(UploadTooMany.into());
        }
        let id = format!("big-{}", random(16)?);
        self.mkdir(&child(&self.session_dir(&id)?, "chunks")?)?;
        self.db.execute("INSERT INTO big_file_sessions(upload_id,version,file_name,size,chunk_size,total_chunks,md5,bucket,project,created_at,expires_at) VALUES (?,1,?,?,?,?,?,?,?,?,?)",params![id,name,size,chunk,total,a.s("md5").trim(),bucket,project,now(),later(c.n("upload_session_ttl_seconds"))?])?;
        self.describe(one(
            self.db,
            "SELECT * FROM big_file_sessions WHERE upload_id=?",
            [id],
        )?)
    }
    pub fn big(&self, op: &str, a: &Value, upload: Option<&Upload>) -> Result<Value> {
        if matches!(op, "bigfile.sessions" | "bigfile.init") {
            let mut active = vec![];
            for s in rows(
                self.db,
                "SELECT * FROM big_file_sessions ORDER BY created_at DESC",
                [],
            )? {
                if expired(s.s("expires_at")) {
                    self.clear_session(s.s("upload_id"))?
                } else if op == "bigfile.sessions" {
                    active.push(self.describe(s)?)
                }
            }
            return if op == "bigfile.init" {
                self.begin(a)
            } else {
                page(a, active)
            };
        }
        let id = a.required("upload_id")?;
        if op == "bigfile.abort" && !a.yes("force") {
            return Err(InvalidArgument.with("取消上传需要 force=true"));
        }
        let s = rows(
            self.db,
            "SELECT * FROM big_file_sessions WHERE upload_id=?",
            [id],
        )?
        .pop()
        .ok_or(UploadNotFound)?;
        if expired(s.s("expires_at")) {
            return Err(UploadExpired.into());
        }
        match op {
            "bigfile.abort" => {
                self.clear_session(id)?;
                Ok(json!({"upload_id":id,"message":format!("已取消大文件上传：{id}")}))
            }
            "bigfile.status" => self.describe(s),
            "bigfile.upload_chunk" => {
                let file = upload.ok_or(InvalidArgument)?;
                let i = a.number("index", -1)?;
                if file.size != expected(&s, i)? {
                    return Err(ChunkInvalid.into());
                }
                let dest = self.part(id, i)?;
                self.retire(&dest)?;
                self.install(&file.temp, &dest)?;
                self.describe(s)
            }
            "bigfile.complete" => self.complete(s),
            _ => Err(InvalidArgument.into()),
        }
    }
    fn complete(&self, s: Value) -> Result<Value> {
        let id = s.s("upload_id");
        let mut merged = tempfile::NamedTempFile::new_in(child(self.root(), "temp")?)?;
        let mut hash = Md5::new();
        let mut buf = [0u8; 65536];
        for i in 0..s.n("total_chunks") {
            let p = self.part(id, i)?;
            if !p.is_file() {
                return Err(UploadIncomplete.into());
            }
            let mut src = fs::File::open(p)?;
            if src.metadata()?.len() != expected(&s, i)? as u64 {
                return Err(ChunkInvalid.into());
            }
            loop {
                let n = src.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hash.update(&buf[..n]);
                merged.write_all(&buf[..n])?;
            }
        }
        if merged.as_file().metadata()?.len() != s.n("size") as u64 {
            return Err(UploadIncomplete.into());
        }
        let md5 = hex::encode(hash.finalize());
        if !s.s("md5").is_empty() && !s.s("md5").eq_ignore_ascii_case(&md5) {
            return Err(UploadMd5Mismatch.into());
        }
        let file = Upload {
            temp: merged.into_temp_path(),
            name: s.s("file_name").to_owned(),
            size: s.n("size"),
            md5,
            target: Some(self.scope(s.s("bucket"), s.s("project"))?),
        };
        let v = self.commit_file(&file, true)?;
        self.clear_session(id)?;
        Ok(
            json!({"file":v,"chunks":s["total_chunks"],"size":file.size,"message":format!("大文件上传完成：{}",file.name)}),
        )
    }
}

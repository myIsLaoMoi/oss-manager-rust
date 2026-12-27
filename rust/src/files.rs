use crate::{
    error::{Code::*, Result},
    store::*,
    types,
};
use md5::{Digest, Md5};
use rusqlite::params;
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub const CATALOG: &str = "(SELECT * FROM files UNION ALL SELECT * FROM big_files)";
const FIELDS: &str = "file_id,file_name,bucket,project,size,md5,extension,file_type";
pub const TABLES: [&str; 2] = ["files", "big_files"];

pub struct Upload {
    pub temp: tempfile::TempPath,
    pub name: String,
    pub size: i64,
    pub md5: String,
    pub target: Option<(String, String)>,
}
pub struct Download {
    pub file: fs::File,
    pub info: Value,
}
impl Download {
    pub fn open(mut info: Value, path: PathBuf) -> Result<Self> {
        if !path.is_file() {
            return Err(NotFound.into());
        }
        let file = fs::File::open(&path)?;
        let name = info.s("file_name");
        let mime = types::mime(&types::ext(name));
        info["mime_type"] = json!(if mime.is_empty() {
            "application/octet-stream"
        } else {
            mime
        });
        info["path"] = json!(path);
        if let Some(obj) = info.as_object_mut() {
            obj.remove("extension");
            obj.remove("file_type");
        }
        Ok(Self { file, info })
    }
}
pub fn hash_file(p: &Path) -> Result<String> {
    let mut hash = Md5::new();
    let mut file = fs::File::open(p)?;
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hex::encode(hash.finalize()))
}
impl Store<'_> {
    pub fn file_path(&self, v: &Value) -> Result<PathBuf> {
        under(
            self.root(),
            &[
                "repository",
                v.s("bucket"),
                v.s("project"),
                v.s("file_name"),
            ],
        )
    }
    pub fn locate(&self, id: &str) -> Result<Value> {
        if id.trim().is_empty() {
            return Err(InvalidArgument.into());
        }
        let (b, p) = self.scope("", "")?;
        let sql = format!(
            "SELECT {FIELDS} FROM {CATALOG} WHERE is_trash=0 AND bucket=?1 COLLATE NOCASE AND project=?2 COLLATE NOCASE AND (file_id=?3 COLLATE NOCASE OR file_name=?3 COLLATE NOCASE) LIMIT 1"
        );
        let decoded = percent_encoding::percent_decode_str(&id.replace('+', " "))
            .decode_utf8_lossy()
            .into_owned();
        for name in [id, &decoded] {
            if let Some(v) = rows(self.db, &sql, params![b, p, name])?.pop() {
                return Ok(v);
            }
        }
        Err(NotFound.with(format!("文件不存在：{id}")))
    }
    pub fn file_view(&self, mut v: Value) -> Value {
        for action in ["preview", "download"] {
            v[format!("{action}_url")] = json!(format!(
                "{}/api/file/{action}/{}",
                self.app.base,
                v.s("file_name")
            ));
        }
        v
    }
    pub fn commit_file(&self, file: &Upload, big: bool) -> Result<Value> {
        types::validate_file(&file.name)?;
        let (b, p) = file.target.as_ref().ok_or(InvalidArgument)?;
        let c = self.config()?;
        if file.size
            > c.n(if big {
                "max_large_upload_size"
            } else {
                "max_upload_size"
            })
        {
            return Err(SizeLimitExceeded.into());
        }
        let dir = under(self.root(), &["repository", b, p])?;
        if !dir.is_dir() {
            return Err(ProjectNotFound.into());
        }
        let sql = format!(
            "SELECT file_name,md5 FROM {CATALOG} WHERE is_trash=0 AND bucket=? AND project=? AND (file_name=? COLLATE NOCASE OR md5=? COLLATE NOCASE) LIMIT 1"
        );
        if let Some(row) = rows(self.db, &sql, params![b, p, file.name, file.md5])?.pop() {
            if row.s("md5").eq_ignore_ascii_case(&file.md5) {
                return Err(FileExistsByContent
                    .with(format!("文件已存在（内容相同）：{}", row.s("file_name"))));
            }
            return Err(FileNameConflict.into());
        }
        let target = child(&dir, &file.name)?;
        if target.exists() {
            return Err(FileNameConflict.into());
        }
        let (table, kind) = if big {
            ("big_files", "big_file")
        } else {
            ("files", "file")
        };
        let id = self.next(kind)?;
        let ext = types::ext(&file.name);
        let sql = format!(
            "INSERT INTO {table}(file_id,seq,user,bucket,project,file_name,extension,file_type,size,md5,is_trash,trash_reason,deleted_at) VALUES (?,(SELECT coalesce(max(seq),-1)+1 FROM {table}),?,?,?,?,?,?,?,?,0,'','')"
        );
        self.db.execute(
            &sql,
            params![
                id,
                c.s("current_user"),
                b,
                p,
                file.name,
                ext,
                types::kind(&ext),
                file.size,
                file.md5
            ],
        )?;
        let out = one(
            self.db,
            &format!("SELECT {FIELDS} FROM {table} WHERE file_id=?"),
            [id],
        )?;
        self.install(&file.temp, &target)?;
        Ok(self.file_view(out))
    }
    pub fn file_list(&self, a: &Value, big: bool) -> Result<Value> {
        let (b, p) = self.scope("", "")?;
        let table = if big { "big_files" } else { "files" };
        let id_order = if big {
            "substr(file_id,14,8),cast(substr(file_id,23) AS INTEGER)"
        } else {
            "substr(file_id,10,8),cast(substr(file_id,19) AS INTEGER)"
        };
        let pagination = Pagination::parse(a)?;
        let (sort, order) = match a.s("sort") {
            "" | "name" => ("name", format!("file_name COLLATE NOCASE,{id_order}")),
            "id" => ("id", id_order.to_owned()),
            "size" => ("size", format!("size DESC,{id_order}")),
            _ => return Err(InvalidArgument.into()),
        };
        let search = a.s("search").trim();
        let filter = "is_trash=0 AND bucket=?1 COLLATE NOCASE AND project=?2 COLLATE NOCASE
               AND (?3='' OR instr(lower(file_name),lower(?3)) OR instr(lower(file_id),lower(?3)))";
        let total: usize = self.db.query_row(
            &format!("SELECT count(*) FROM {table} WHERE {filter}"),
            params![b, p, search],
            |r| r.get(0),
        )?;
        let sql = format!(
            "SELECT {FIELDS} FROM {table} WHERE {filter} ORDER BY {order} LIMIT ?4 OFFSET ?5"
        );
        let records = rows(
            self.db,
            &sql,
            params![b, p, search, pagination.size, pagination.offset],
        )?
        .into_iter()
        .map(|r| self.file_view(r))
        .collect();
        let mut v = pagination.response(records, total);
        v["sort"] = json!(sort);
        if !search.is_empty() {
            v["search"] = json!(search)
        }
        Ok(v)
    }
    pub fn batch(&self, a: &Value) -> Result<Value> {
        let ids = a["identifiers"].as_array().ok_or(InvalidArgument)?;
        if !(1..=100).contains(&ids.len()) {
            return Err(InvalidArgument.into());
        }
        let mut seen = std::collections::HashSet::new();
        for v in ids {
            let name = v.as_str().ok_or(InvalidArgument)?;
            if name.trim().is_empty() || !seen.insert(name.to_ascii_lowercase()) {
                return Err(InvalidArgument.into());
            }
        }
        let (mut deleted, mut failed) = (vec![], vec![]);
        for v in ids {
            let mark = self.checkpoint();
            self.db.execute_batch("SAVEPOINT item")?;
            match self.trash_file(v.as_str().unwrap()) {
                Ok(file) => deleted.push(file),
                Err(e) => {
                    self.db.execute_batch("ROLLBACK TO item")?;
                    self.revert(mark);
                    let mut failure = e.json();
                    failure["identifier"] = v.clone();
                    failed.push(failure);
                }
            }
            self.db.execute_batch("RELEASE item")?;
        }
        Ok(
            json!({"total":ids.len(),"deleted_count":deleted.len(),"failed_count":failed.len(),"deleted":deleted,"failed":failed}),
        )
    }
    pub fn avatar(&self, file: &Upload) -> Result<Value> {
        if file.size > self.config()?.n("max_upload_size") {
            return Err(SizeLimitExceeded.into());
        }
        let reader = image::ImageReader::open(&file.temp)?.with_guessed_format()?;
        let ext = match reader.format() {
            Some(image::ImageFormat::Png) => ".png",
            Some(image::ImageFormat::Jpeg) => ".jpg",
            Some(image::ImageFormat::Gif) => ".gif",
            Some(image::ImageFormat::Bmp) => ".bmp",
            Some(image::ImageFormat::WebP) => ".webp",
            _ => return Err(InvalidArgument.with("头像文件不是有效的图片")),
        };
        reader
            .decode()
            .map_err(|_| InvalidArgument.with("头像文件不是有效的图片"))?;
        for old in ["png", "jpg", "jpeg", "gif", "bmp", "webp"] {
            self.retire(&under(
                self.root(),
                &["temp", &format!("user_avatar.{old}")],
            )?)?;
        }
        let name = format!("user_avatar{ext}");
        self.install(&file.temp, &under(self.root(), &["temp", &name])?)?;
        let url = format!("{}/api/temp/preview/{name}", self.app.base);
        self.db
            .execute("UPDATE user_account SET avatar=?", [&url])?;
        Ok(
            json!({"avatar":url,"file_name":name,"content_type":types::mime(ext),"size":file.size,"message":"头像上传成功"}),
        )
    }
    pub fn load_avatar(&self, name: &str) -> Result<Download> {
        if !matches!(
            name.strip_prefix("user_avatar."),
            Some("png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp")
        ) {
            return Err(NotFound.into());
        }
        Download::open(
            json!({"file_name":name}),
            under(self.root(), &["temp", name])?,
        )
    }
}

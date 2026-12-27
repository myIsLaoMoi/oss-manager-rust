use crate::error::{Code::*, Result};
use rusqlite::{Connection, Params, params, types::ValueRef};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
};
use time::{Duration, OffsetDateTime, macros::format_description};

pub const DIRS: [&str; 5] = ["data", "log", "repository", "temp", "trash"];
pub const CONFIG:&str="INSERT OR IGNORE INTO config VALUES (1,1,'','','',52428800,8589934592,8388608,86400,4,'MB','zh-CN',604800);
 INSERT OR IGNORE INTO server_config VALUES (1,1,1,'localhost',4122)";
pub fn init(root: &Path) -> Result<Value> {
    for dir in DIRS {
        let p = child(root, dir)?;
        fs::create_dir_all(p).map_err(|e| DirectoryCreateFailed.with(e.to_string()))?;
    }
    for name in ["oss.log", "web.log", "error.log"] {
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(child(&root.join("log"), name)?)?;
    }
    let mut db = Connection::open(child(&root.join("data"), "oss.db")?)?;
    let tx = db.transaction()?;
    tx.execute_batch(include_str!("schema.sql"))?;
    tx.execute_batch(CONFIG)
        .map_err(|e| ConfigError.with(e.to_string()))?;
    for table in ["config", "server_config", "user_account"] {
        if tx.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE version<>1)"),
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(JsonUnsupportedVersion.into());
        }
    }
    tx.commit()?;
    one(
        &db,
        "SELECT enabled,host,port FROM server_config WHERE id=1",
        [],
    )
}

pub fn random(n: usize) -> Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = vec![0; n];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| InternalError)?;
    Ok(hex::encode(bytes))
}
fn local() -> OffsetDateTime {
    OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc())
}
pub fn iso(t: OffsetDateTime) -> String {
    t.format(format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second]"
    ))
    .unwrap()
}
pub fn now() -> String {
    iso(local())
}
pub fn later(s: i64) -> Result<String> {
    Ok(iso(local()
        .checked_add(Duration::seconds(s))
        .ok_or(InvalidArgument)?))
}
pub fn expired(s: &str) -> bool {
    time::PrimitiveDateTime::parse(
        s,
        format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]"),
    )
    .is_err()
        || s <= now().as_str()
}
pub fn compact() -> String {
    local()
        .format(format_description!(
            "[year][month][day][hour][minute][second]"
        ))
        .unwrap()
}

pub trait Fields {
    fn s(&self, k: &str) -> &str;
    fn n(&self, k: &str) -> i64;
    fn yes(&self, k: &str) -> bool;
    fn required(&self, k: &str) -> Result<&str>;
    fn number(&self, k: &str, default: i64) -> Result<i64>;
}
impl Fields for Value {
    fn s(&self, k: &str) -> &str {
        self[k].as_str().unwrap_or("")
    }
    fn n(&self, k: &str) -> i64 {
        self[k].as_i64().unwrap_or(0)
    }
    fn yes(&self, k: &str) -> bool {
        self[k] == true
            || self[k] == 1
            || self.s(k).eq_ignore_ascii_case("true")
            || self.s(k) == "1"
    }
    fn required(&self, k: &str) -> Result<&str> {
        self[k]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| InvalidArgument.with(format!("{k} 不能为空")))
    }
    fn number(&self, k: &str, default: i64) -> Result<i64> {
        match &self[k] {
            Value::Null => Ok(default),
            Value::String(s) => s.parse().map_err(|_| InvalidArgument.into()),
            n => n.as_i64().ok_or(InvalidArgument.into()),
        }
    }
}
pub struct Pagination {
    pub page: i64,
    pub size: i64,
    pub offset: i64,
}
impl Pagination {
    pub fn parse(a: &Value) -> Result<Self> {
        let page = a.number("page", 1)?;
        let size = a.number("size", 10)?;
        if !(1..=i32::MAX as i64).contains(&page) || !(1..=1000).contains(&size) {
            return Err(InvalidArgument.into());
        }
        Ok(Self {
            page,
            size,
            offset: (page - 1) * size,
        })
    }
    pub fn response(&self, items: Vec<Value>, total: usize) -> Value {
        json!({"records":items,"total":total,"page":self.page,"size":self.size,"total_pages":total.div_ceil(self.size as usize)})
    }
}
pub fn page(a: &Value, rows: Vec<Value>) -> Result<Value> {
    let pagination = Pagination::parse(a)?;
    let total = rows.len();
    let items = rows
        .into_iter()
        .skip(pagination.offset as usize)
        .take(pagination.size as usize)
        .collect();
    Ok(pagination.response(items, total))
}

// Only database rows projected by the caller are exposed. SQLite stores booleans as integers.
pub fn rows(db: &Connection, sql: &str, params: impl Params) -> Result<Vec<Value>> {
    let mut stmt = db.prepare_cached(sql)?;
    let mut cursor = stmt.query(params)?;
    let mut values = Vec::new();
    while let Some(row) = cursor.next()? {
        let mut obj = json!({});
        for (i, k) in row.as_ref().column_names().iter().enumerate() {
            obj[*k] = match row.get_ref(i)? {
                ValueRef::Integer(n)
                    if matches!(
                        *k,
                        "is_trash"
                            | "is_valid"
                            | "is_delete"
                            | "password_changed"
                            | "enabled"
                            | "password_set"
                    ) =>
                {
                    json!(n != 0)
                }
                ValueRef::Integer(n) => json!(n),
                ValueRef::Text(_) => Value::String(row.get(i)?),
                _ => Value::Null,
            }
        }
        values.push(obj);
    }
    Ok(values)
}
pub fn one(db: &Connection, sql: &str, p: impl Params) -> Result<Value> {
    rows(db, sql, p)?
        .into_iter()
        .next()
        .ok_or_else(|| NotFound.into())
}
pub fn child(parent: &Path, name: &str) -> Result<PathBuf> {
    crate::types::validate(name)?;
    let p = parent.join(name);
    if let Ok(meta) = p.symlink_metadata() {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(InvalidArgument.into());
            }
        }
        if meta.is_symlink() {
            return Err(InvalidArgument.into());
        }
    }
    Ok(p)
}
pub fn under(root: &Path, parts: &[&str]) -> Result<PathBuf> {
    let mut p = root.to_owned();
    for name in parts {
        p = child(&p, name)?;
    }
    Ok(p)
}

#[derive(Clone)]
pub struct App {
    pub root: PathBuf,
    pub initial: Value,
    pub host: String,
    pub port: u16,
    pub base: String,
    pub pipe: String,
    pub allow_reset: bool,
    pub client: reqwest::Client,
}

enum Undo {
    Upload(PathBuf),
    Move(PathBuf, PathBuf),
    Directory(PathBuf),
}
pub struct Store<'a> {
    pub app: &'a App,
    pub db: &'a Connection,
    undo: RefCell<Vec<Undo>>,
    discard: RefCell<Vec<PathBuf>>,
}
impl App {
    // A writer owns the SQLite transaction until all corresponding moves have succeeded.
    pub fn run<T>(&self, write: bool, f: impl FnOnce(&Store) -> Result<T>) -> Result<T> {
        let db = Connection::open_with_flags(
            under(&self.root, &["data", "oss.db"])?,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        db.busy_timeout(std::time::Duration::from_secs(30))?;
        db.execute_batch(if write { "BEGIN IMMEDIATE" } else { "BEGIN" })?;
        let store = Store {
            app: self,
            db: &db,
            undo: RefCell::default(),
            discard: RefCell::default(),
        };
        let result = f(&store)?;
        db.execute_batch("COMMIT")?;
        store.undo.borrow_mut().clear();
        for path in store.discard.take() {
            let r = if path.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            if let Err(e) = r {
                eprintln!("清理暂存文件失败 {} {e}", path.display())
            }
        }
        Ok(result)
    }
}
impl Drop for Store<'_> {
    fn drop(&mut self) {
        self.revert(0);
    }
}
impl Store<'_> {
    pub fn root(&self) -> &Path {
        &self.app.root
    }
    pub fn config(&self) -> Result<Value> {
        one(
            self.db,
            "SELECT version,current_user,current_bucket,current_project,max_upload_size,max_large_upload_size,upload_chunk_size,upload_session_ttl_seconds,upload_max_active_per_user,size_unit,language,token_ttl_seconds FROM config WHERE id=1",
            [],
        )
    }
    pub fn checkpoint(&self) -> usize {
        self.undo.borrow().len()
    }
    pub fn revert(&self, to: usize) {
        for action in self.undo.borrow_mut().drain(to..).rev() {
            let result = match action {
                Undo::Move(src, dst) => fs::rename(src, dst),
                Undo::Directory(p) => fs::remove_dir(p),
                Undo::Upload(p) => fs::remove_file(p),
            };
            if let Err(e) = result {
                eprintln!("回滚文件操作失败 {e}")
            }
        }
    }
    pub fn mkdir(&self, p: &Path) -> Result<()> {
        if p.is_dir() {
            return Ok(());
        }
        if let Some(parent) = p.parent() {
            self.mkdir(parent)?
        }
        fs::create_dir(p)?;
        self.undo.borrow_mut().push(Undo::Directory(p.to_owned()));
        Ok(())
    }
    pub fn mv(&self, src: &Path, dst: &Path) -> Result<()> {
        if dst.try_exists()? {
            return Err(AlreadyExists.into());
        }
        self.mkdir(dst.parent().ok_or(InvalidArgument)?)?;
        fs::rename(src, dst)?;
        self.undo
            .borrow_mut()
            .push(Undo::Move(dst.to_owned(), src.to_owned()));
        Ok(())
    }
    // Staged uploads are disposable. On rollback remove the newly installed file
    // before restoring any previous version saved by retire().
    pub fn install(&self, src: &tempfile::TempPath, dst: &Path) -> Result<()> {
        if dst.try_exists()? {
            return Err(AlreadyExists.into());
        }
        self.mkdir(dst.parent().ok_or(InvalidArgument)?)?;
        fs::rename(src, dst)?;
        self.undo.borrow_mut().push(Undo::Upload(dst.to_owned()));
        Ok(())
    }
    pub fn retire_empty(&self, p: &Path) -> Result<()> {
        if p.is_dir() && fs::read_dir(p)?.next().is_none() {
            self.retire(p)?
        }
        Ok(())
    }
    // Delay permanent deletion until after COMMIT, so an SQL error can be rolled back.
    pub fn retire(&self, p: &Path) -> Result<()> {
        if p.try_exists()? {
            let tmp = under(self.root(), &["temp", &format!(".discard-{}", random(16)?)])?;
            self.mv(p, &tmp)?;
            self.discard.borrow_mut().push(tmp);
        }
        Ok(())
    }
    pub fn next(&self, kind: &str) -> Result<String> {
        let (table, key) = match kind {
            "file" => ("files", "file_id"),
            "big_file" => ("big_files", "file_id"),
            "trash" => ("trash_records", "trash_id"),
            "share" => ("share_records", "share_id"),
            _ => return Err(InternalError.into()),
        };
        let prefix = format!("oss-{}-{}-", kind.replace('_', "-"), &compact()[..8]);
        let sql = format!(
            "SELECT coalesce(max(cast(substr(v,length(?1)+1) as integer)),0) FROM (SELECT {key} v FROM {table} UNION ALL SELECT last_id FROM id_counters WHERE kind=?2) WHERE v LIKE ?1 || '%'"
        );
        let max: i64 = self
            .db
            .query_row(&sql, params![prefix, kind], |r| r.get(0))?;
        let id = format!("{prefix}{}", max + 1);
        self.db.execute(
            "INSERT OR REPLACE INTO id_counters(kind,last_id) VALUES(?,?)",
            params![kind, id],
        )?;
        Ok(id)
    }
}

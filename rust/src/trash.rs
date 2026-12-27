use crate::{
    error::{Code::*, Result},
    files::{CATALOG, TABLES},
    store::*,
};
use rusqlite::params;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

// Java records a container deletion in both trash_records and the file rows.
// Use the common deletion timestamp to distinguish repeated deletions of the same path.
const SIBLINGS: &str = "is_delete=0 AND type=?1 AND bucket=?2 COLLATE NOCASE
    AND (?1='bucket' OR project=?3 COLLATE NOCASE)";

pub fn trash_path(root: &Path, t: &Value) -> Result<PathBuf> {
    match t.s("type") {
        "bucket" => under(root, &["trash", t.s("trashed_name")]),
        "project" => under(root, &["trash", ".projects", t.s("trashed_name")]),
        "file" => under(
            root,
            &[
                "trash",
                ".files",
                t.s("bucket"),
                t.s("project"),
                t.s("file_id"),
                t.s("name"),
            ],
        ),
        _ => Err(InvalidArgument.into()),
    }
}
fn label(t: &Value) -> &'static str {
    match t.s("type") {
        "bucket" => "桶",
        "project" => "项目",
        _ => "文件",
    }
}
fn view(root: &Path, mut t: Value) -> Result<Value> {
    let present = !t.yes("is_delete") && trash_path(root, &t)?.exists();
    t["present"] = json!(present);
    let obj = t.as_object_mut().unwrap();
    obj.remove("seq");
    obj.remove("trashed_name");
    Ok(t)
}

impl Store<'_> {
    pub fn trash_file(&self, id: &str) -> Result<Value> {
        let mut f = self.locate(id)?;
        let src = self.file_path(&f)?;
        if !src.is_file() {
            return Err(NotFound.into());
        }
        let (b, p, name, fid) = (
            f.s("bucket"),
            f.s("project"),
            f.s("file_name"),
            f.s("file_id"),
        );
        let dest = under(self.root(), &["trash", ".files", b, p, fid, name])?;
        let tid = self.next("trash")?;
        let t = now();
        self.mv(&src, &dest)?;
        for table in TABLES {
            self.db.execute(
                &format!(
                    "UPDATE {table} SET is_trash=1,trash_reason='file',deleted_at=? WHERE file_id=?"
                ),
                [&t, fid],
            )?;
        }
        self.db.execute("INSERT INTO trash_records VALUES(?,(SELECT coalesce(max(seq),-1)+1 FROM trash_records),'file',?,?,?,?,NULL,?,1,?,?,?,'file',?,0)",
            params![tid,fid,name,b,p,f.n("size"),f.s("md5"),f.s("extension"),f.s("file_type"),t])?;
        f["message"] = json!(format!("已删除：文件 --- {name}"));
        f["trash_id"] = json!(tid);
        Ok(f)
    }
    pub fn trash_directory(&self, b: &str, p: &str, selected: bool, force: bool) -> Result<Value> {
        let (kind, name) = if p.is_empty() {
            ("bucket", b)
        } else {
            ("project", p)
        };
        let scope =
            "is_trash=0 AND bucket=?1 COLLATE NOCASE AND (?2='' OR project=?2 COLLATE NOCASE)";
        let stats = one(
            self.db,
            &format!(
                "SELECT count(*) files,coalesce(sum(size),0) bytes FROM {CATALOG} WHERE {scope}"
            ),
            [b, p],
        )?;
        if stats.n("files") > 0 && !force {
            return Err(ConfirmRequired.into());
        }
        let src = under(self.root(), &["repository", b])?;
        let (src, parent) = if p.is_empty() {
            (src, child(self.root(), "trash")?)
        } else {
            (
                child(&src, p)?,
                under(self.root(), &["trash", ".projects"])?,
            )
        };
        let base = format!("{}_{}", name, compact());
        let mut stored = base.clone();
        let mut seq = 1;
        while child(&parent, &stored)?.exists() {
            stored = format!("{base}_{seq}");
            seq += 1
        }
        self.mv(&src, &child(&parent, &stored)?)?;
        let tid = self.next("trash")?;
        let second = now();
        let mut t = second.clone();
        let mut fraction = 0;
        let duplicate = format!(
            "SELECT EXISTS(SELECT 1 FROM trash_records WHERE {SIBLINGS} AND deleted_at=?4)"
        );
        while self
            .db
            .query_row(&duplicate, params![kind, b, p, t], |r| r.get::<_, bool>(0))?
        {
            fraction += 1;
            t = format!("{second}.{fraction:06}");
        }
        self.db.execute("INSERT INTO trash_records VALUES(?,(SELECT coalesce(max(seq),-1)+1 FROM trash_records),?,NULL,?,?,?,?,?,?,NULL,NULL,NULL,?,?,0)",
            params![tid,kind,name,b,(!p.is_empty()).then_some(p),stored,stats.n("bytes"),stats.n("files"),kind,t])?;
        for table in TABLES {
            self.db.execute(
                &format!(
                    "UPDATE {table} SET is_trash=1,trash_reason=?3,deleted_at=?4 WHERE {scope}"
                ),
                params![b, p, kind, t],
            )?;
        }
        if selected {
            self.set_current(if p.is_empty() { "" } else { b }, "")?
        }
        let mut out = json!({"bucket":b,"trash_id":tid,"trashed_name":stored,"files":stats["files"],"bytes":stats["bytes"],"message":format!("已删除：{} --- {name}",if p.is_empty(){"桶"}else{"项目"})});
        if !p.is_empty() {
            out["project"] = json!(p)
        }
        Ok(out)
    }
    pub fn trash(&self, op: &str, a: &Value) -> Result<Value> {
        let force = a.yes("force");
        if matches!(op, "trash.list" | "trash.empty") {
            let entries = rows(
                self.db,
                "SELECT * FROM trash_records WHERE is_delete=0 ORDER BY CASE type WHEN 'bucket' THEN 0 WHEN 'project' THEN 1 ELSE 2 END,deleted_at DESC,seq",
                [],
            )?;
            if op == "trash.list" {
                return page(
                    a,
                    entries
                        .into_iter()
                        .map(|t| view(self.root(), t))
                        .collect::<Result<_>>()?,
                );
            }
            if entries.is_empty() {
                return Ok(json!({"files":0,"bytes":0,"message":"回收站已经是空的"}));
            }
            if !force {
                return Err(ConfirmRequired.into());
            }
            let (mut files, mut bytes) = (0, 0);
            for entry in entries {
                self.purge(&entry)?;
                files += entry.n("files");
                bytes += entry.n("size");
            }
            self.db.execute("DELETE FROM trash_records", [])?;
            return Ok(
                json!({"files":files,"bytes":bytes,"message":format!("已清空回收站：{files} 个文件，{bytes} 字节")}),
            );
        }
        if op == "trash.delete" && !force {
            return Err(ConfirmRequired.into());
        }
        let id = a.required("trash_id")?;
        let t = rows(
            self.db,
            "SELECT * FROM trash_records WHERE trash_id=? COLLATE NOCASE",
            [id],
        )?
        .pop()
        .ok_or(TrashEntryNotFound)?;
        match op {
            "trash.get" => view(self.root(), t),
            "trash.restore" => self.restore(&t, force),
            "trash.delete" => {
                if !t.yes("is_delete") {
                    self.purge(&t)?;
                    self.db.execute(
                        "UPDATE trash_records SET is_delete=1 WHERE trash_id=?",
                        [t.s("trash_id")],
                    )?;
                }
                Ok(
                    json!({"trash_id":t["trash_id"],"type":t["type"],"name":t["name"],"is_delete":true,"message":format!("已删除：{} --- {}",label(&t),t.s("name"))}),
                )
            }
            _ => Err(InvalidArgument.into()),
        }
    }
    fn purge(&self, t: &Value) -> Result<()> {
        let src = trash_path(self.root(), t)?;
        self.retire(&src)?;
        self.prune(&src)?;
        self.change_records(t, true)
    }
    fn prune(&self, src: &Path) -> Result<()> {
        let root = child(self.root(), "trash")?;
        for p in src
            .ancestors()
            .skip(1)
            .take_while(|p| p.starts_with(&root) && *p != root)
        {
            self.retire_empty(p)?;
        }
        Ok(())
    }
    fn change_records(&self, t: &Value, purge: bool) -> Result<()> {
        let (kind, b, p) = (t.s("type"), t.s("bucket"), t.s("project"));
        let multiple = kind != "file"
            && self.db.query_row(
                &format!("SELECT count(*)>1 FROM trash_records WHERE {SIBLINGS}"),
                params![kind, b, p],
                |r| r.get::<_, bool>(0),
            )?;
        let mut changed = 0;
        for table in TABLES {
            let sql = if purge {
                format!("DELETE FROM {table}")
            } else {
                format!("UPDATE {table} SET is_trash=0,trash_reason='',deleted_at=''")
            };
            let scope = "is_trash=1 AND trash_reason=?1 AND bucket=?2 COLLATE NOCASE
                AND (?1='bucket' OR project=?3 COLLATE NOCASE) AND (?1<>'file' OR file_id=?4)
                AND (?5=0 OR deleted_at=?6)";
            changed += self.db.execute(
                &format!("{sql} WHERE {scope}"),
                params![kind, b, p, t.s("file_id"), multiple, t.s("deleted_at")],
            )?;
        }
        if multiple && changed as i64 != t.n("files") {
            return Err(RestoreConflict.with("同名回收站条目的文件索引无法区分，操作已回滚"));
        }
        Ok(())
    }
    fn restore(&self, t: &Value, force: bool) -> Result<Value> {
        let kind = t.s("type");
        if t.yes("is_delete") {
            return Err(TrashEntryNotFound.into());
        }
        if kind != "file" && !force {
            return Err(ConfirmRequired.into());
        }
        let src = trash_path(self.root(), t)?;
        if !src.exists() {
            return Err(TrashEntryNotFound.into());
        }
        let (b, p, name) = (t.s("bucket"), t.s("project"), t.s("name"));
        let mut dst = under(self.root(), &["repository", b])?;
        if kind == "project" && !dst.is_dir() {
            return Err(RestoreTargetMissing.into());
        }
        if kind != "bucket" {
            dst = child(&dst, p)?
        }
        if kind == "file" {
            let exists:bool=self.db.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {CATALOG} WHERE file_id=? AND is_trash=1 AND trash_reason='file')"),[t.s("file_id")],|r|r.get(0))?;
            if !exists {
                return Err(TrashEntryNotFound.into());
            }
            dst = child(&dst, name)?;
            if dst.exists() {
                return Err(RestoreConflict.into());
            }
        }
        let merged = dst.is_dir();
        if merged {
            self.merge_directory(&src, &dst, b, p)?;
            self.retire(&src)?;
        } else {
            self.mv(&src, &dst)?
        }
        self.prune(&src)?;
        self.change_records(t, false)?;
        self.db.execute(
            "DELETE FROM trash_records WHERE trash_id=?",
            [t.s("trash_id")],
        )?;
        let message = format!(
            "已恢复：{} --- {name}{}",
            label(t),
            if merged {
                "（已覆盖同名文件）"
            } else {
                ""
            }
        );
        Ok(
            json!({"type":kind,"name":name,"bucket":(kind!="bucket").then_some(b),"project":t["project"],"file_id":t["file_id"],"files":t["files"],"bytes":t["size"],"message":message}),
        )
    }
    fn merge_directory(&self, src: &Path, dst: &Path, b: &str, p: &str) -> Result<()> {
        self.mkdir(dst)?;
        for e in fs::read_dir(src)? {
            let name = e?.file_name().to_string_lossy().into_owned();
            let from = child(src, &name)?;
            let to = child(dst, &name)?;
            if from.is_dir() {
                self.merge_directory(&from, &to, b, if p.is_empty() { &name } else { p })?;
                continue;
            }
            if to.is_dir() {
                return Err(RestoreConflict.into());
            }
            for table in TABLES {
                self.db.execute(&format!("DELETE FROM {table} WHERE is_trash=0 AND bucket=? COLLATE NOCASE AND project=? COLLATE NOCASE AND file_name=? COLLATE NOCASE"),[b,p,&name])?;
            }
            self.retire(&to)?;
            self.mv(&from, &to)?;
        }
        Ok(())
    }
}

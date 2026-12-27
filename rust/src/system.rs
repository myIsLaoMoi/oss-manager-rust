use crate::{
    error::Result,
    files::{CATALOG, hash_file},
    store::*,
    trash::trash_path,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
};

fn relative(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}
fn scan(path: &Path, all: &mut BTreeSet<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(path)? {
        let e = entry?;
        let ty = e.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        if ty.is_dir() {
            scan(&child(path, &e.file_name().to_string_lossy())?, all)?
        } else if ty.is_file() {
            all.insert(e.path());
        }
    }
    Ok(())
}
#[derive(Default)]
struct Report {
    list: Vec<Value>,
}
impl Report {
    fn add(&mut self, code: &str, category: &str, message: &str, r: &Value) -> &mut Value {
        let mut item = json!({"type":code,"category":category,"message":message});
        for k in [
            "file_id",
            "file_name",
            "bucket",
            "project",
            "trash_id",
            "share_id",
            "path",
        ] {
            if !r[k].is_null() {
                item[k] = r[k].clone()
            }
        }
        if category == "trash" && r.s("type") == "file" {
            item["file_name"] = r["name"].clone()
        }
        self.list.push(item);
        self.list.last_mut().unwrap()
    }
    fn compare(&mut self, root: &Path, path: &Path, r: &Value, category: &str) {
        let rel = relative(root, path);
        if let (Ok(meta), Ok(hash)) = (path.metadata(), hash_file(path)) {
            if meta.len() as i64 != r.n("size") {
                let item = self.add(
                    &format!("{category}_size_mismatch"),
                    category,
                    "文件大小不一致",
                    r,
                );
                item["expected_size"] = r["size"].clone();
                item["actual_size"] = json!(meta.len());
                item["path"] = json!(rel);
            }
            if !hash.eq_ignore_ascii_case(r.s("md5")) {
                let item = self.add(
                    &format!("{category}_md5_mismatch"),
                    category,
                    "文件 MD5 不一致",
                    r,
                );
                item["expected_md5"] = r["md5"].clone();
                item["actual_md5"] = json!(hash);
                item["path"] = json!(rel);
            }
        } else {
            self.add("file_unreadable", category, "文件无法读取", r)["path"] = json!(rel);
        }
    }
}

impl Store<'_> {
    pub fn status(&self) -> Result<Value> {
        let mut dirs = json!({});
        for dir in DIRS {
            dirs[dir] = json!(self.root().join(dir).is_dir())
        }
        let m = self.root().join("data/oss.db").metadata()?;
        let modified = time::OffsetDateTime::from(m.modified()?)
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        Ok(json!({
            "host":self.app.host,"port":self.app.port,"base_url":self.app.base,"root":self.root(),
            "ready":DIRS.iter().all(|d|dirs.yes(d)),"directories":dirs,
            "files":{"data/oss.db":{"exists":true,"size":m.len(),"modified_at":modified}},
            "config":self.config()?,"user":self.profile(false)?
        }))
    }
    pub fn links(&self, repair: bool, a: &Value) -> Result<Value> {
        if repair {
            self.verify(None, a.s("password"))?;
        }
        let profile = self.profile(false)?;
        let stored = profile.s("avatar").trim();
        let base = &self.app.base;
        let mut links = vec![];
        let mut mismatch = 0;
        let mut updated = 0;
        if !stored.is_empty() {
            let (prefix, suffix) = if let Some((_, rest)) = stored.split_once("://") {
                let end = stored.len() - rest.len() + rest.find('/').unwrap_or(rest.len());
                stored.split_at(end)
            } else {
                ("", stored)
            };
            let expected = format!("{base}/{}", suffix.trim_start_matches('/'));
            if stored != expected {
                if repair {
                    self.db
                        .execute("UPDATE user_account SET avatar=?", [&expected])?;
                    updated = 1
                } else {
                    mismatch = 1
                }
            }
            links.push(json!({"type":"avatar","location":"user_account.avatar","description":"用户头像","stored_url":if repair{&expected}else{stored},"stored_prefix":if repair{base.as_str()}else{prefix},"expected_url":expected,"consistent":mismatch==0}))
        }
        let report = json!({"checked_at":now(),"consistent":mismatch==0,"host":self.app.host,"port":self.app.port,"base_url":base,"total_links":links.len(),"mismatch_count":mismatch,"links":links});
        if !repair {
            return Ok(report);
        }
        let message = if updated == 0 {
            "所有链接前缀已一致，无需修改".to_owned()
        } else {
            format!("已修正 {updated} 条链接前缀，当前访问前缀：{base}")
        };
        Ok(json!({"updated_count":updated,"base_url":base,"message":message,"report":report}))
    }
    pub fn consistency(&self) -> Result<Value> {
        let root = self.root();
        let mut report = Report::default();
        let files = rows(self.db, &format!("SELECT * FROM {CATALOG}"), [])?;
        let normal: i64 = self
            .db
            .query_row("SELECT count(*) FROM files", [], |r| r.get(0))?;
        let trash = rows(self.db, "SELECT * FROM trash_records", [])?;
        let shares = rows(self.db, "SELECT * FROM share_records", [])?;
        let by_id: HashMap<_, _> = files.iter().map(|v| (v.s("file_id"), v)).collect();
        let mut disk = BTreeSet::new();
        let mut trashed = BTreeSet::new();
        for (dir, category, set) in [
            ("repository", "file", &mut disk),
            ("trash", "trash", &mut trashed),
        ] {
            if child(root, dir).and_then(|path| scan(&path, set)).is_err() {
                report.add("scan_error", category, "目录扫描失败", &json!({"path":dir}));
            }
        }
        let count = disk.len();
        for f in &files {
            if !f.yes("is_trash") {
                match self.file_path(f) {
                    Ok(p) if disk.remove(&p) => report.compare(root, &p, f, "file"),
                    Ok(p) => {
                        report.add(
                            "metadata_file_missing",
                            "file",
                            "文件元数据存在，但磁盘文件缺失",
                            f,
                        )["path"] = json!(relative(root, &p))
                    }
                    Err(_) => {
                        report.add("metadata_path_invalid", "file", "文件路径无效", f);
                    }
                }
                continue;
            }
            let reason = f.s("trash_reason");
            if !matches!(reason, "bucket" | "project" | "file") {
                report.add("metadata_trash_reason_invalid", "file", "回收站原因无效", f);
                continue;
            }
            let mut found = false;
            let mut actual = None;
            for t in trash.iter().filter(|t| {
                !t.yes("is_delete")
                    && t.s("type") == reason
                    && match reason {
                        "file" => t["file_id"] == f["file_id"],
                        "bucket" => t["bucket"] == f["bucket"],
                        _ => t["bucket"] == f["bucket"] && t["project"] == f["project"],
                    }
            }) {
                found = true;
                if reason == "file" {
                    break;
                }
                let path = trash_path(root, t)
                    .and_then(|d| {
                        if reason == "bucket" {
                            child(&d, f.s("project"))
                        } else {
                            Ok(d)
                        }
                    })
                    .and_then(|d| child(&d, f.s("file_name")));
                if let Ok(p) = path
                    && p.is_file()
                {
                    actual = Some(p);
                    if t["deleted_at"] == f["deleted_at"] {
                        break;
                    }
                }
            }
            if !found {
                report.add(
                    "metadata_trash_entry_missing",
                    "file",
                    "没有对应的回收站条目",
                    f,
                );
            } else if let Some(p) = actual {
                report.compare(root, &p, f, "file")
            } else if reason != "file" {
                report.add(
                    "metadata_trash_file_missing",
                    "file",
                    "回收站中的文件缺失",
                    f,
                );
            }
        }
        for p in disk {
            let item=report.add("file_metadata_missing","file","磁盘文件没有对应元数据",&json!({"path":relative(root,&p),"file_name":p.file_name().unwrap().to_string_lossy()}));
            let parts = relative(&root.join("repository"), &p);
            if let [b, proj, _] = parts.split('/').collect::<Vec<_>>().as_slice() {
                item["bucket"] = json!(b);
                item["project"] = json!(proj)
            }
        }
        let c = self.config()?;
        let (b, p) = (c.s("current_bucket"), c.s("current_project"));
        if !b.is_empty() && self.bucket(b).is_err() {
            report.add(
                "bucket_missing",
                "bucket",
                "当前 Bucket 目录不存在",
                &json!({"bucket":b}),
            );
        } else if !p.is_empty() && self.project(b, p).is_err() {
            report.add(
                "project_missing",
                "project",
                "当前 Project 目录不存在",
                &json!({"bucket":b,"project":p}),
            );
        }
        for t in trash.iter().filter(|t| !t.yes("is_delete")) {
            let Ok(path) = trash_path(root, t) else {
                report.add("trash_entry_invalid", "trash", "回收站条目无效", t);
                continue;
            };
            let file = t.s("type") == "file";
            if file {
                trashed.remove(&path);
            } else {
                trashed.retain(|p| !p.starts_with(&path))
            }
            if (file && !path.is_file()) || (!file && !path.is_dir()) {
                report.add("trash_entry_data_missing", "trash", "回收站数据缺失", t)["path"] =
                    json!(relative(root, &path));
            } else if file {
                report.compare(root, &path, t, "trash")
            }
            if file
                && !by_id
                    .get(t.s("file_id"))
                    .is_some_and(|r| r.yes("is_trash") && r.s("trash_reason") == "file")
            {
                report.add(
                    "trash_entry_file_record_missing",
                    "trash",
                    "回收站文件记录缺失",
                    t,
                );
            }
        }
        for p in trashed {
            report.add(
                "orphan_trash_file",
                "trash",
                "回收站文件没有对应条目",
                &json!({"path":relative(root,&p)}),
            );
        }
        for s in &shares {
            if ["file_id", "token", "share_id"]
                .iter()
                .any(|k| s.s(k).is_empty())
            {
                report.add(
                    "share_metadata_invalid",
                    "share",
                    "分享记录缺少必要的标识字段",
                    s,
                );
                continue;
            }
            if let Some(r) = by_id.get(s.s("file_id"))
                && [
                    "bucket",
                    "project",
                    "file_name",
                    "size",
                    "md5",
                    "extension",
                    "file_type",
                ]
                .iter()
                .any(|&k| s[k] != r[k])
            {
                let item = report.add(
                    "share_metadata_mismatch",
                    "share",
                    "分享保存的文件信息与文件元数据不一致",
                    s,
                );
                for key in ["size", "md5"] {
                    item[format!("expected_{key}")] = r[key].clone();
                    item[format!("actual_{key}")] = s[key].clone();
                }
            }
        }
        let mut counts = HashMap::new();
        for issue in &report.list {
            *counts.entry(issue.s("category")).or_insert(0) += 1
        }
        Ok(
            json!({"checked_at":now(),"consistent":report.list.is_empty(),"issue_count":report.list.len(),"issue_counts":counts,"checked_normal_files":normal,"checked_big_files":files.len() as i64-normal,"checked_repository_files":count,"checked_trash_entries":trash.len(),"checked_shares":shares.len(),"issues":report.list}),
        )
    }
}

use crate::{
    error::{Code::*, Result},
    files::{CATALOG, Download},
    store::*,
};
use rusqlite::params;
use serde_json::{Value, json};
const SELECT: &str = "SELECT share_id,token,file_id,file_name,bucket,project,size,expire_time,max_download_count,download_count,is_valid,created_at,last_download_at FROM share_records";

impl Store<'_> {
    fn share_view(&self, mut v: Value) -> Value {
        v["share_url"] = json!(format!("{}/api/share/s/{}", self.app.base, v.s("token")));
        v
    }
    pub fn shares(&self, op: &str, a: &Value) -> Result<Value> {
        if op == "share.list" {
            let list = rows(
                self.db,
                &format!("{SELECT} WHERE is_valid=1 ORDER BY created_at DESC,seq"),
                [],
            )?;
            return page(a, list.into_iter().map(|v| self.share_view(v)).collect());
        }
        if matches!(op, "share.add" | "share.create") {
            let id = if a.s("file_id").trim().is_empty() {
                a.s("file_name")
            } else {
                a.s("file_id")
            };
            let days = a.number("expire_days", 7)?;
            let max = a.number("max_downloads", 0)?;
            if !(0..=3650).contains(&days) || max < 0 {
                return Err(InvalidArgument.into());
            }
            let f = self.locate(id)?;
            let sid = self.next("share")?;
            let token = random(16)?;
            let expiry = if days == 0 {
                String::new()
            } else {
                later(days * 86400)?
            };
            self.db.execute("INSERT INTO share_records(share_id,seq,token,file_id,file_name,bucket,project,size,md5,extension,file_type,max_download_count,download_count,expire_time,is_valid,created_at,last_download_at) VALUES(?,(SELECT coalesce(max(seq),-1)+1 FROM share_records),?,?,?,?,?,?,?,?,?,?,0,?,1,?,'')",params![sid,token,f.s("file_id"),f.s("file_name"),f.s("bucket"),f.s("project"),f.n("size"),f.s("md5"),f.s("extension"),f.s("file_type"),max,expiry,now()])?;
            return Ok(self.share_view(json!({"share_id":sid,"token":token,"file_id":f["file_id"],"file_name":f["file_name"],"expire_time":expiry,"max_download_count":max,"message":format!("分享链接已创建：{}",f.s("file_name"))})));
        }
        if op == "share.delete" && !a.yes("force") {
            return Err(ConfirmRequired.into());
        }
        let v = rows(
            self.db,
            &format!("{SELECT} WHERE share_id=? COLLATE NOCASE"),
            [a.required("share_id")?],
        )?
        .pop()
        .ok_or(ShareNotFound)?;
        match op {
            "share.delete" => {
                self.db.execute(
                    "UPDATE share_records SET is_valid=0 WHERE share_id=?",
                    [v.s("share_id")],
                )?;
                Ok(
                    json!({"share_id":v["share_id"],"file_name":v["file_name"],"is_valid":false,"message":format!("已删除：分享 --- {}",v.s("file_name"))}),
                )
            }
            "share.get" | "share.info" => Ok(self.share_view(v)),
            _ => Err(InvalidArgument.into()),
        }
    }
    pub fn public_download(&self, token: &str) -> Result<Download> {
        let v = rows(
            self.db,
            &format!("{SELECT} WHERE token=? COLLATE NOCASE AND is_valid=1"),
            [token],
        )?
        .pop()
        .ok_or(ShareNotFound)?;
        if !v.s("expire_time").is_empty() && expired(v.s("expire_time")) {
            return Err(ShareExpired.into());
        }
        if v.n("max_download_count") > 0 && v.n("download_count") >= v.n("max_download_count") {
            return Err(ShareLimitExceeded.into());
        }
        let f = one(
            self.db,
            &format!("SELECT * FROM {CATALOG} WHERE file_id=? AND is_trash=0"),
            [v.s("file_id")],
        )?;
        let out = Download::open(
            json!({"file_name":v["file_name"],"size":f["size"]}),
            self.file_path(&f)?,
        )?;
        self.db.execute("UPDATE share_records SET download_count=download_count+1,last_download_at=? WHERE share_id=?",[&now(),v.s("share_id")])?;
        Ok(out)
    }
}

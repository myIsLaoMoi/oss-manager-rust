use crate::{
    error::{Code::*, Result},
    store::*,
};
use rusqlite::params;
use serde_json::{Value, json};

pub fn size(v: &Value) -> Result<i64> {
    let s = match v {
        Value::String(s) => s.trim().to_ascii_uppercase(),
        Value::Number(n) => n.to_string(),
        _ => return Err(InvalidArgument.into()),
    };
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let unit = match s[split..].trim() {
        "" => 1,
        "KB" => 1024,
        "MB" => 1 << 20,
        "GB" => 1 << 30,
        _ => return Err(InvalidArgument.into()),
    };
    s[..split]
        .parse::<i64>()
        .ok()
        .and_then(|v| v.checked_mul(unit))
        .filter(|n| (1024..=107374182400).contains(n))
        .ok_or(InvalidArgument.into())
}

pub fn host(value: &str) -> Result<String> {
    let h = value.trim();
    let v = h
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(h);
    if v.parse::<std::net::Ipv6Addr>().is_ok() {
        return Ok(v.into());
    }
    if h.len() > 253
        || !h.split('.').all(|s| {
            !s.is_empty()
                && s.len() <= 63
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        || (h.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && h.parse::<std::net::Ipv4Addr>().is_err())
    {
        return Err(InvalidArgument.with("无效的监听地址"));
    }
    Ok(h.into())
}
impl Store<'_> {
    pub fn set_current(&self, b: &str, p: &str) -> Result<()> {
        self.db.execute(
            "UPDATE config SET current_bucket=?,current_project=?",
            [b, p],
        )?;
        self.db.execute(
            "UPDATE user_account SET current_bucket=?,current_project=?",
            [b, p],
        )?;
        Ok(())
    }
    pub fn settings(&self, op: &str, a: &Value) -> Result<Value> {
        if op.starts_with("config.server.") {
            if op == "config.server.set" {
                if ["host", "enabled", "port"].iter().all(|k| a[k].is_null()) {
                    return Err(InvalidArgument.into());
                }
                let old = one(self.db, "SELECT * FROM server_config", [])?;
                let h = host(if a["host"].is_null() {
                    old.s("host")
                } else {
                    a.s("host")
                })?;
                let enabled = if a["enabled"].is_null() {
                    old.yes("enabled")
                } else {
                    a["enabled"].as_bool().ok_or(InvalidArgument)?
                };
                let port = a.number("port", old.n("port"))?;
                if !(1..=65535).contains(&port) {
                    return Err(InvalidArgument.into());
                }
                self.db.execute(
                    "UPDATE server_config SET enabled=?,host=?,port=?",
                    params![enabled, h, port],
                )?;
            }
            let mut v = one(self.db, "SELECT enabled,host,port FROM server_config", [])?;
            v["restart_required"] = json!(v != self.app.initial);
            return Ok(v);
        }
        let mut c = self.config()?;
        if matches!(op, "config.get" | "config.list") {
            return Ok(c);
        }
        let mut any = false;
        if matches!(op, "config.set_current" | "config.update") {
            let (bk, pk) = if op == "config.update" {
                ("current_bucket", "current_project")
            } else {
                ("bucket", "project")
            };
            if !a.s(bk).trim().is_empty() {
                c["current_bucket"] = json!(self.bucket(a.s(bk))?);
                any = true;
            }
            if !a[pk].is_null() {
                let p = a[pk].as_str().ok_or(InvalidArgument)?;
                c["current_project"] = json!(if p.trim().is_empty() {
                    String::new()
                } else {
                    self.project(c.s("current_bucket"), p)?
                });
                any = true;
            }
            if any {
                self.set_current(c.s("current_bucket"), c.s("current_project"))?
            }
            if op == "config.set_current" {
                return Ok(c);
            }
        }
        let keys: &[&str] = match op {
            "config.set_token_ttl" => &["token_ttl_seconds"],
            "config.set_max_upload_size" => &["max_upload_size"],
            "config.update" => &[
                "max_upload_size",
                "max_large_upload_size",
                "upload_chunk_size",
                "upload_session_ttl_seconds",
                "upload_max_active_per_user",
                "token_ttl_seconds",
                "size_unit",
                "language",
            ],
            _ => return Err(InvalidArgument.into()),
        };
        for &k in keys {
            if a[k].is_null() {
                continue;
            }
            any = true;
            c[k] = match k {
                "max_upload_size" | "max_large_upload_size" | "upload_chunk_size" => {
                    let n = size(&a[k])?;
                    if k == "upload_chunk_size" && n > 10485760 {
                        return Err(InvalidArgument.into());
                    }
                    json!(n)
                }
                "size_unit" => {
                    let u = a.s(k).trim().to_ascii_uppercase();
                    if !matches!(u.as_str(), "B" | "KB" | "MB" | "GB") {
                        return Err(InvalidArgument.into());
                    }
                    json!(u)
                }
                "language" => {
                    let s = a.required(k)?.trim();
                    if s.len() > 32
                        || !s
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    {
                        return Err(InvalidArgument.into());
                    }
                    json!(s)
                }
                _ => {
                    let n = a.number(k, 0)?;
                    if n <= 0 {
                        return Err(InvalidArgument.into());
                    }
                    if k != "upload_max_active_per_user" {
                        later(n)?;
                    }
                    json!(n)
                }
            };
        }
        if !any {
            return Err(InvalidArgument.with("没有可修改的配置字段"));
        }
        self.db.execute(
            "UPDATE config SET max_upload_size=?,max_large_upload_size=?,upload_chunk_size=?,
             upload_session_ttl_seconds=?,upload_max_active_per_user=?,size_unit=?,language=?,token_ttl_seconds=?",
            params![c.n("max_upload_size"), c.n("max_large_upload_size"), c.n("upload_chunk_size"),
                c.n("upload_session_ttl_seconds"), c.n("upload_max_active_per_user"),
                c.s("size_unit"), c.s("language"), c.n("token_ttl_seconds")]
        )?;
        Ok(c)
    }
}

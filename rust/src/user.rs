use crate::{
    error::{Code::*, Result},
    store::*,
};
use ring::pbkdf2::{self, PBKDF2_HMAC_SHA256};
use rusqlite::params;
use serde_json::{Value, json};
use std::num::NonZeroU32;
use subtle::ConstantTimeEq;

const ITER: NonZeroU32 = NonZeroU32::new(100_000).unwrap();
const DELETED: &str = "删除用户成功，使用user create <username> 或者http创建用户";
fn encode(pwd: &str) -> Result<(String, String)> {
    if pwd.is_empty() {
        return Err(InvalidArgument.with("口令不能为空"));
    }
    let salt = random(16)?;
    let mut hash = [0; 32];
    pbkdf2::derive(
        PBKDF2_HMAC_SHA256,
        ITER,
        &hex::decode(&salt).unwrap(),
        pwd.as_bytes(),
        &mut hash,
    );
    Ok((salt, hex::encode(hash)))
}

impl Store<'_> {
    pub fn authenticate(&self, token: &str) -> Result<()> {
        if token.trim().is_empty() {
            return Err(Unauthorized.into());
        }
        let row = rows(
            self.db,
            "SELECT token,token_expires_at FROM user_account WHERE id=1 AND username<>''",
            [],
        )?
        .pop()
        .ok_or(Unauthorized)?;
        if !bool::from(row.s("token").as_bytes().ct_eq(token.as_bytes())) {
            return Err(Unauthorized.into());
        }
        if expired(row.s("token_expires_at")) {
            return Err(TokenExpired.into());
        }
        Ok(())
    }
    pub fn verify(&self, user: Option<&str>, pwd: &str) -> Result<Value> {
        if pwd.is_empty() || user.is_some_and(|s| s.trim().is_empty()) {
            return Err(InvalidArgument.into());
        }
        let row=rows(self.db,"SELECT username,password_hash,password_salt,password_changed,token,token_expires_at FROM user_account WHERE id=1",[])?.pop().ok_or(LoginFailed)?;
        let salt = hex::decode(row.s("password_salt")).map_err(|_| LoginFailed)?;
        let hash = hex::decode(row.s("password_hash")).map_err(|_| LoginFailed)?;
        if hash.len() != 32
            || pbkdf2::verify(PBKDF2_HMAC_SHA256, ITER, &salt, pwd.as_bytes(), &hash).is_err()
            || user.is_some_and(|u| u != row.s("username"))
        {
            return Err(LoginFailed.into());
        }
        Ok(row)
    }
    pub fn profile(&self, login: bool) -> Result<Value> {
        let extra = if login {
            ",token,token_issued_at,token_expires_at"
        } else {
            ""
        };
        let sql = format!(
            "SELECT username,user_id,current_bucket,current_project,created_at,updated_at,last_login_at,password_hash<>'' AS password_set,avatar{extra} FROM user_account WHERE id=1 AND username<>''"
        );
        rows(self.db, &sql, [])?.pop().ok_or(NoCurrentUser.into())
    }
    pub fn user(&self, op: &str, a: &Value) -> Result<Value> {
        let user = a.s("username");
        let pass = a.s("password");
        match op {
            "user.profile" => self.profile(false),
            "user.check" => {
                let u=rows(self.db,"SELECT username,password_changed,(user_id<>'' AND password_hash<>'' AND password_salt<>'') AS normal FROM user_account",[])?.pop().unwrap_or_default();
                let message = if u.yes("normal") {
                    format!("用户信息是否正常: 正常，用户名: {}", u.s("username"))
                } else if u.s("username").is_empty() {
                    "用户信息是否正常: 异常，未创建用户".to_string()
                } else {
                    "用户信息是否正常: 异常，用户信息不完整".to_string()
                };
                Ok(
                    json!({"normal":u.yes("normal"),"username":u.s("username"),"password_changed":u.yes("password_changed"),"message":message}),
                )
            }
            "user.create" => {
                let name = user.trim();
                if matches!(name, "" | "." | "..")
                    || name.len() > 32
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                    || pass.is_empty()
                {
                    return Err(InvalidArgument.into());
                }
                let exists:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM user_account WHERE username<>'') OR EXISTS(SELECT 1 FROM files)",[],|r|r.get(0))?;
                if exists {
                    return Err(AlreadyExists.into());
                }
                let (salt, hash) = encode(pass)?;
                let expires = later(self.config()?.n("token_ttl_seconds"))?;
                self.db.execute("INSERT OR REPLACE INTO user_account(id,version,user_id,username,password_hash,password_salt,token,token_issued_at,token_expires_at,current_bucket,current_project,created_at,updated_at,last_login_at,password_changed,avatar) VALUES (1,1,?1,?2,?3,?4,?5,?6,?7,'','',?6,?6,'',0,'')",params![format!("u-{}",random(4)?),name,hash,salt,random(16)?,now(),expires])?;
                self.db.execute(
                    "UPDATE config SET current_user=?,current_bucket='',current_project=''",
                    [name],
                )?;
                self.profile(false)
            }
            "user.login" | "user.token.renew" => {
                let row = self.verify(Some(user), pass)?;
                let t = now();
                if op == "user.token.renew"
                    || row.s("token").is_empty()
                    || expired(row.s("token_expires_at"))
                {
                    self.db.execute(
                        "UPDATE user_account SET token=?,token_issued_at=?,token_expires_at=?",
                        params![
                            random(16)?,
                            t,
                            later(self.config()?.n("token_ttl_seconds"))?
                        ],
                    )?;
                }
                self.db.execute("UPDATE user_account SET updated_at=?1,last_login_at=CASE WHEN ?2 THEN ?1 ELSE last_login_at END",params![t,op=="user.login"])?;
                self.profile(true)
            }
            "user.verify_password" => {
                self.verify(None, pass)?;
                Ok(json!({"valid":true,"message":"口令验证通过"}))
            }
            "user.password" | "user.update" => {
                let row = self.verify(Some(user), a.s("old_password"))?;
                if row.yes("password_changed") {
                    self.reset(a)?;
                    return Ok(
                        json!({"username":user,"password_changed":false,"data_deleted":true,"message":DELETED}),
                    );
                }
                let (salt, hash) = encode(a.s("new_password"))?;
                self.db.execute("UPDATE user_account SET password_salt=?,password_hash=?,password_changed=1,updated_at=?",params![salt,hash,now()])?;
                Ok(
                    json!({"username":user,"password_changed":true,"data_deleted":false,"message":"口令修改成功，再次修改需确认删除全部数据"}),
                )
            }
            "user.reset" | "user.delete" => {
                let name = one(
                    self.db,
                    "SELECT coalesce((SELECT username FROM user_account),'') username",
                    [],
                )?;
                self.reset(a)?;
                Ok(json!({"username":name["username"],"deleted":true,"message":DELETED}))
            }
            _ => Err(InvalidArgument.into()),
        }
    }
    fn reset(&self, a: &Value) -> Result<()> {
        // Never infer destructive consent from a repeated password change or a CLI retry.
        if !self.app.allow_reset || a["confirm_delete_all"] != true {
            return Err(ConfirmRequired.with(
                "清空账号和全部数据需在启动时开启 OSS_ALLOW_RESET 并传入 confirm_delete_all=true",
            ));
        }
        for d in ["repository", "trash"] {
            let p = child(self.root(), d)?;
            self.retire(&p)?;
            self.mkdir(&p)?;
        }
        let temp = child(self.root(), "temp")?;
        let entries = std::fs::read_dir(&temp)?.collect::<std::io::Result<Vec<_>>>()?;
        for f in entries {
            let name = f.file_name().to_string_lossy().into_owned();
            if !name.starts_with(".discard-") {
                self.retire(&child(&temp, &name)?)?
            }
        }
        self.db.execute_batch("DELETE FROM user_account; DELETE FROM files; DELETE FROM big_files; DELETE FROM share_records; DELETE FROM trash_records; DELETE FROM big_file_sessions; DELETE FROM id_counters; DELETE FROM config; DELETE FROM server_config;")?;
        self.db.execute_batch(CONFIG)?;
        Ok(())
    }
}

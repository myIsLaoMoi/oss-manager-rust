use crate::{
    error::{Code, Code::*, Result},
    store::*,
    types,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn dirs(parent: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(parent)? {
        let e = entry?;
        let name = e.file_name().to_string_lossy().into_owned();
        if e.file_type()?.is_dir() && child(parent, &name).is_ok() {
            names.push(name)
        }
    }
    names.sort_by_key(|s| s.to_ascii_lowercase());
    Ok(names)
}
fn find(p: &Path, name: &str, e: Code) -> Result<String> {
    dirs(p)?
        .into_iter()
        .find(|s| s.eq_ignore_ascii_case(name))
        .ok_or(e.into())
}
impl Store<'_> {
    pub fn bucket(&self, name: &str) -> Result<String> {
        if name.trim().is_empty() {
            return Err(NoCurrentBucket.into());
        }
        find(&child(self.root(), "repository")?, name, BucketNotFound)
    }
    pub fn project(&self, b: &str, name: &str) -> Result<String> {
        if name.trim().is_empty() {
            return Err(NoCurrentProject.into());
        }
        find(
            &under(self.root(), &["repository", b])?,
            name,
            ProjectNotFound,
        )
    }
    pub fn scope(&self, bucket: &str, project: &str) -> Result<(String, String)> {
        let c = self.config()?;
        let b = self.bucket(if bucket.trim().is_empty() {
            c.s("current_bucket")
        } else {
            bucket
        })?;
        let p = self.project(
            &b,
            if project.trim().is_empty() {
                c.s("current_project")
            } else {
                project
            },
        )?;
        Ok((b, p))
    }
    fn view(
        &self,
        parent: &Path,
        name: &str,
        current: bool,
        project: Option<&str>,
    ) -> Result<Value> {
        let path = child(parent, name)?;
        let mut result = json!({"name":name,"current":current,"path":path});
        if let Some(p) = project {
            let mut items = vec![];
            for sub in dirs(&path)? {
                items.push(json!({"name":sub,"path":path.join(&sub),"current":current&&sub.eq_ignore_ascii_case(p)}))
            }
            result["projects"] = Value::Array(items)
        }
        Ok(result)
    }
    pub fn spaces(&self, op: &str, a: &Value) -> Result<Value> {
        let (prefix, action) = op.split_once('.').ok_or(InvalidArgument)?;
        let bucket = prefix == "bucket";
        let c = self.config()?;
        let b = c.s("current_bucket");
        let p = c.s("current_project");
        let current = if bucket { b } else { p };
        let mut parent = child(self.root(), "repository")?;
        if !bucket {
            parent = child(&parent, &self.bucket(b)?)?
        }
        let name = if action == "list" {
            ""
        } else {
            a["name"].as_str().ok_or(InvalidArgument)?.trim()
        };
        if action == "list" {
            let all = dirs(&parent)?
                .into_iter()
                .map(|n| {
                    self.view(
                        &parent,
                        &n,
                        n.eq_ignore_ascii_case(current),
                        bucket.then_some(p),
                    )
                })
                .collect::<Result<_>>()?;
            return page(a, all);
        }
        if matches!(action, "add" | "create") {
            let lower = name.to_ascii_lowercase();
            types::validate(&lower).map_err(|_| {
                if bucket {
                    BucketNameInvalid
                } else {
                    ProjectNameInvalid
                }
            })?;
            let dir = child(&parent, &lower)?;
            if dir.exists()
                || dirs(&parent)?
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&lower))
            {
                return Err(if bucket {
                    BucketAlreadyExists
                } else {
                    ProjectAlreadyExists
                }
                .into());
            }
            self.mkdir(&dir)?;
            let first = current.is_empty();
            if first {
                if bucket {
                    self.set_current(&lower, "")?
                } else {
                    self.set_current(b, &lower)?
                }
            }
            if bucket {
                let note = (name != lower)
                    .then(|| format!("Bucket 名称统一使用小写：已把 {name} 规范为 {lower}"));
                return Ok(
                    json!({"bucket":lower,"renamed":name!=lower,"note":note,"current":first}),
                );
            }
            return self.view(&parent, &lower, first, None);
        }
        let n = find(
            &parent,
            name,
            if bucket {
                BucketNotFound
            } else {
                ProjectNotFound
            },
        )?;
        let selected = n.eq_ignore_ascii_case(current);
        match action {
            "delete" => self.trash_directory(
                if bucket { &n } else { b },
                if bucket { "" } else { &n },
                selected,
                a.yes("force"),
            ),
            "use" => {
                if bucket {
                    self.set_current(&n, "")?
                } else {
                    self.set_current(b, &n)?
                }
                self.view(&parent, &n, true, bucket.then_some(""))
            }
            "get" | "info" => self.view(&parent, &n, selected, bucket.then_some(p)),
            _ => Err(InvalidArgument.into()),
        }
    }
}

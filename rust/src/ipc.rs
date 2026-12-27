//! Protocol v2, local Windows byte-mode pipe with little-endian length framing.
use crate::{
    error::{Code::*, Result},
    service::{Output, Request},
    store::*,
    transfer,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
};

pub fn listen(
    app: Arc<App>,
    limit: usize,
) -> std::io::Result<tokio::task::JoinHandle<std::io::Result<()>>> {
    let mut pipe = ServerOptions::new()
        .reject_remote_clients(true)
        .first_pipe_instance(true)
        .create(&app.pipe)?;
    Ok(tokio::spawn(async move {
        loop {
            pipe.connect().await?;
            let connected = pipe;
            pipe = ServerOptions::new()
                .reject_remote_clients(true)
                .create(&app.pipe)?;
            tokio::spawn(client(connected, app.clone(), limit));
        }
    }))
}
async fn client(mut pipe: NamedPipeServer, app: Arc<App>, limit: usize) -> std::io::Result<()> {
    while let Ok(length) = pipe.read_u32_le().await {
        let bad = length == 0 || length as usize > limit;
        let mut msg = if bad {
            vec![]
        } else {
            vec![0u8; length as usize]
        };
        if !bad {
            pipe.read_exact(&mut msg).await?;
        }
        let request: Value = serde_json::from_slice(&msg).unwrap_or_default();
        let id = request.n("id");
        let result = if bad {
            Err(JsonParseError.with("IPC 帧格式错误"))
        } else {
            handle(&app, request).await
        };
        let value = match result {
            Ok(data) => json!({"id":id,"ok":true,"data":data}),
            Err(e) => json!({"id":id,"ok":false,"error":e.json()}),
        };
        let bytes = serde_json::to_vec(&value)?;
        pipe.write_u32_le(bytes.len() as u32).await?;
        pipe.write_all(&bytes).await?;
        pipe.flush().await?;
        if bad {
            break;
        }
    }
    Ok(())
}

async fn handle(app: &Arc<App>, mut input: Value) -> Result<Value> {
    if !input.is_object() {
        return Err(JsonParseError.into());
    }
    let op = input.required("op")?.trim().to_owned();
    let mut a = input["args"].take();
    if a.is_null() {
        a = json!({})
    }
    if !a.is_object() {
        return Err(InvalidArgument.into());
    }
    if a["identifier"].is_null() {
        for key in ["file_id", "name", "file_name"] {
            if !a[key].is_null() {
                a["identifier"] = a[key].clone();
                break;
            }
        }
    }
    if op == "share.download" && a["token"].is_null() {
        a["token"] = a["share_token"].clone()
    }
    if op == "bigfile.init" {
        a["bucket"] = Value::Null;
        a["project"] = Value::Null
    }
    if op.starts_with("file.upload") {
        if a["name"].is_null() {
            a["name"] = a["file_name"].clone()
        }
        a["file_name"] = a["name"].clone();
    }
    let mut r = Request {
        op,
        token: input.s("token").into(),
        args: a,
        upload: None,
    };
    let source = r.args.s("source").to_ascii_lowercase();
    if r.op == "file.upload" && (source.starts_with("https://") || source.starts_with("http://")) {
        r.op = "file.upload_url".into();
        r.args["url"] = r.args["source"].clone();
    }
    if matches!(
        r.op.as_str(),
        "file.upload" | "file.upload_big" | "bigfile.upload_chunk"
    ) {
        transfer::local(app, &mut r).await?
    }
    match app.execute(r).await? {
        Output::Json(v) => Ok(v),
        Output::File(f) => Ok(f.info),
    }
}

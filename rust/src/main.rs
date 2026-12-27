mod big;
mod config;
mod error;
mod files;
mod http;
#[cfg(windows)]
mod ipc;
mod service;
mod share;
mod spaces;
mod store;
mod system;
mod transfer;
mod trash;
mod types;
mod user;

use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use store::{App, Fields, now};

fn setting(key: &str, env_name: &str) -> Option<String> {
    let prefix = format!("--{key}=");
    env::args()
        .skip(1)
        .find_map(|s| s.strip_prefix(&prefix).map(str::to_owned))
        .or_else(|| env::var(env_name).ok())
        .filter(|s| !s.is_empty())
}
impl App {
    fn log(&self, name: &str, message: &str) {
        static LOG: Mutex<()> = Mutex::new(());
        let Ok(_guard) = LOG.lock() else { return };
        let Ok(path) = store::under(&self.root, &["log", name]) else {
            return;
        };
        let error = name == "error.log";
        if path.metadata().is_ok_and(|m| {
            m.len()
                > if error {
                    10 * 1024 * 1024
                } else {
                    3 * 1024 * 1024
                }
        }) {
            if error {
                for i in (1..=7).rev() {
                    let src = if i == 1 {
                        path.clone()
                    } else {
                        path.with_extension(format!("log.{}", i - 1))
                    };
                    let _ = fs::rename(src, path.with_extension(format!("log.{i}")));
                }
            } else if let Ok(content) = fs::read_to_string(&path) {
                let lines: Vec<_> = content.lines().rev().take(20).collect();
                let _ = fs::write(
                    &path,
                    lines.into_iter().rev().collect::<Vec<_>>().join("\n") + "\n",
                );
            }
        }
        if let Ok(mut f) = fs::OpenOptions::new().append(true).create(true).open(path) {
            let _ = writeln!(f, "{} {message}", now());
        }
    }
}
fn static_dir() -> PathBuf {
    if let Some(path) = setting("oss.static", "OSS_STATIC_DIR") {
        return PathBuf::from(path);
    }
    if let Ok(exe) = env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let dir = parent.join("static");
        if dir.join("index.html").is_file() {
            return dir;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../src/main/resources/static")
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(setting("oss.root", "OSS_ROOT").unwrap_or_else(|| "runtime".into()));
    let root = std::path::absolute(root)?;
    fs::create_dir_all(&root)?;
    let initial = store::init(&root)?;
    let host = config::host(
        &setting("server.address", "OSS_HOST").unwrap_or_else(|| initial.s("host").into()),
    )?;
    let mut port = setting("server.port", "OSS_PORT")
        .map(|v| v.parse::<u16>())
        .transpose()?
        .unwrap_or(initial.n("port").try_into()?);
    let enabled = initial.yes("enabled");
    let listener = if enabled {
        let socket = tokio::net::TcpListener::bind((host.as_str(), port)).await?;
        port = socket.local_addr()?.port();
        Some(socket)
    } else {
        None
    };
    let public_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let base = format!("http://{public_host}:{port}");
    let pipe = setting("oss.ipc.pipe", "OSS_PIPE")
        .unwrap_or_else(|| r"\\.\pipe\oss-manager.control".into());
    let allow_reset = env::var("OSS_ALLOW_RESET").is_ok_and(|s| s.eq_ignore_ascii_case("true"));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() >= 10
                || !url.username().is_empty()
                || url.password().is_some()
                || !matches!(url.scheme(), "http" | "https")
            {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()?;
    let app = Arc::new(App {
        root,
        initial,
        host,
        port,
        base,
        pipe,
        allow_reset,
        client,
    });
    let ipc_enabled = cfg!(windows)
        && !setting("oss.ipc.enabled", "OSS_IPC_ENABLED")
            .is_some_and(|v| v.eq_ignore_ascii_case("false"));
    #[cfg(windows)]
    let pipe_task = if ipc_enabled {
        if !app.pipe.starts_with(r"\\.\pipe\") || app.pipe.len() <= 9 {
            return Err("无效的 Windows 管道名称".into());
        }
        let max = setting("oss.ipc.max-frame-bytes", "OSS_IPC_MAX_FRAME_BYTES")
            .map(|v| v.parse::<usize>())
            .transpose()?
            .unwrap_or(64 * 1024 * 1024);
        Some(ipc::listen(app.clone(), max)?)
    } else {
        None
    };
    if !enabled && !ipc_enabled {
        return Err("HTTP 与 IPC 均未开启".into());
    }
    let msg = format!(
        "oss-manager {}  HTTP {}  IPC {}  数据目录 {}",
        env!("CARGO_PKG_VERSION"),
        if enabled { app.base.as_str() } else { "关闭" },
        if ipc_enabled {
            app.pipe.as_str()
        } else {
            "关闭"
        },
        app.root.display()
    );
    println!("{msg}");
    app.log("oss.log", &msg);
    let http = async {
        if let Some(listener) = listener {
            let router = http::router(app.clone(), static_dir());
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await
        } else {
            tokio::signal::ctrl_c().await
        }
    };
    #[cfg(windows)]
    if let Some(pipe_task) = pipe_task {
        tokio::select! {res=http=>res?,res=pipe_task=>res??}
        return Ok(());
    }
    http.await?;
    Ok(())
}

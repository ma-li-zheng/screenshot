use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use futures_util::future::{select, Either};
use tauri::AppHandle;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::capture;

const REQUEST: &str = "--cli-capture";
const USAGE: &str = "用法: screenshot-cli.exe capture --output <文件.png>";
const IMAGE: u8 = 0;
const FAILED: u8 = 1;
const CANCELLED: u8 = 2;

pub(crate) enum CaptureReply {
    Image(Vec<u8>),
    Failed(String),
    Cancelled,
}

fn pipe_name(id: Uuid) -> String {
    format!(r"\\.\pipe\screenshot-cli-{id}")
}

/// 桌面进程只把用户确认的 PNG 发回 CLI，目标路径由调用方进程处理。
pub(crate) fn dispatch(app: &AppHandle, mut args: impl Iterator<Item = String>) -> bool {
    if args.next().as_deref() != Some(REQUEST) {
        return false;
    }
    let Some(id) = args.next().and_then(|arg| Uuid::parse_str(&arg).ok()) else {
        return true;
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(err) = send_capture(&app, id).await {
            eprintln!("CLI capture failed: {err:#}");
        }
    });
    true
}

async fn send_capture(app: &AppHandle, id: Uuid) -> Result<()> {
    let mut pipe = ClientOptions::new().open(pipe_name(id))?;
    let (sender, receiver) = oneshot::channel();
    let session = capture::start_cli(app, sender);
    let reply = {
        let mut probe = [0];
        match select(std::pin::pin!(receiver), std::pin::pin!(pipe.read(&mut probe))).await {
            Either::Left((reply, _)) => reply.ok(),
            Either::Right(_) => None,
        }
    };
    let Some(reply) = reply else {
        if let Some(session) = session {
            capture::end_session(app, session, CaptureReply::Cancelled);
        }
        return Ok(());
    };
    let (kind, data) = match reply {
        CaptureReply::Image(png) => (IMAGE, png),
        CaptureReply::Failed(message) => (FAILED, message.into_bytes()),
        CaptureReply::Cancelled => (CANCELLED, Vec::new()),
    };
    pipe.write_u8(kind).await?;
    pipe.write_u64_le(data.len() as u64).await?;
    pipe.write_all(&data).await?;
    Ok(())
}

pub fn run_cli() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.is_empty() || args == ["--help"] || args == ["-h"] || args == ["capture", "--help"] {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let [command, option, output] = args.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    if command != "capture" || option != "--output" {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    }
    match run_capture(Path::new(output)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("已取消截图");
            ExitCode::from(CANCELLED)
        }
        Err(err) => {
            eprintln!("{err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_capture(output: &Path) -> Result<bool> {
    let output = output_path(output)?;
    let exe = std::env::current_exe()?.with_file_name("screenshot.exe");
    let reply = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(request_capture(&exe))?;
    match reply {
        CaptureReply::Cancelled => Ok(false),
        CaptureReply::Failed(message) => bail!("{message}"),
        CaptureReply::Image(png) => {
            let parent = output.parent().context("缺少输出目录")?;
            let save = || -> Result<()> {
                std::fs::create_dir_all(parent)?;
                let mut file = tempfile::NamedTempFile::new_in(parent)?;
                file.write_all(&png)?;
                file.persist_noclobber(&output)?;
                Ok(())
            };
            save().with_context(|| format!("无法保存图片到 {}", output.display()))?;
            if let Err(err) = crate::clipboard::set_saved_image(&output, &png) {
                eprintln!("图片已保存，复制到剪贴板失败：{err:#}");
            }
            println!("{}", output.display());
            Ok(true)
        }
    }
}

fn output_path(path: &Path) -> Result<PathBuf> {
    let ext = path.extension().and_then(|value| value.to_str());
    if !ext.is_some_and(|value| value.eq_ignore_ascii_case("png")) {
        bail!("--output 必须是 .png 文件路径");
    }
    let output = std::path::absolute(path)?;
    if output.try_exists()? {
        bail!("输出文件已存在: {}", output.display());
    }
    Ok(output)
}

async fn request_capture(exe: &Path) -> Result<CaptureReply> {
    let id = Uuid::new_v4();
    let mut pipe = ServerOptions::new()
        .first_pipe_instance(true)
        .max_instances(1)
        .reject_remote_clients(true)
        .create(pipe_name(id))?;
    // CREATE_NO_WINDOW 也让控制台子系统的开发版本在后台启动。
    Command::new(exe)
        .args([REQUEST, &id.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .with_context(|| format!("无法启动 {}", exe.display()))?;
    tokio::time::timeout(Duration::from_secs(20), pipe.connect())
        .await
        .context("等待截图软件连接超时，请确认运行的是带 CLI 的版本")??;
    tokio::time::timeout(Duration::from_secs(300), async {
        let kind = pipe.read_u8().await.context("截图软件未返回结果")?;
        let len = pipe.read_u64_le().await?;
        let mut data = Vec::new();
        pipe.read_to_end(&mut data).await?;
        if data.len() as u64 != len {
            bail!("截图结果不完整");
        }
        match kind {
            IMAGE if data.starts_with(b"\x89PNG\r\n\x1a\n") => Ok(CaptureReply::Image(data)),
            FAILED => Ok(CaptureReply::Failed(String::from_utf8_lossy(&data).into_owned())),
            CANCELLED if data.is_empty() => Ok(CaptureReply::Cancelled),
            _ => bail!("截图软件返回了无效结果"),
        }
    })
    .await
    .context("等待截图确认超时")?
}

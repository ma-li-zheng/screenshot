//! ONNX Runtime 全局环境：一个进程只能有一个
use std::{path::Path, sync::Mutex};

use anyhow::{anyhow, Context};
use ort::environment::Environment;

static ENV: Mutex<Option<Environment>> = Mutex::new(None);

pub fn env(runtime_dir: &Path) -> anyhow::Result<Environment> {
    let mut guard = ENV.lock().unwrap();
    if let Some(e) = guard.as_ref() {
        return Ok(e.clone());
    }
    let dll = runtime_dir.join("onnxruntime.dll");
    let e = ort::init_from(&dll)
        .map_err(|e| anyhow!("{e}"))
        .with_context(|| format!("加载 OCR 运行库失败: {}", dll.display()))?
        .with_name("screenshot")
        .build()
        .map_err(|e| anyhow!("{e}"))?;
    *guard = Some(e.clone());
    Ok(e)
}

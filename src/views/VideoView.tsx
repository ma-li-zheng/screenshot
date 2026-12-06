import { invoke } from "@tauri-apps/api/core";
import { Copy, FileImage, FolderOpen, Save } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { errorText, shotUrl } from "../lib/ipc";
import type { GifRequest } from "./gifWorker";

interface FileInfo {
  id: string;
  path: string;
  name: string;
  size: number;
}

const sizeText = (n: number) => (n > 1024 * 1024 ? `${(n / 1024 / 1024).toFixed(1)} MB` : `${Math.max(1, Math.round(n / 1024))} KB`);

function encodeGif(worker: Worker, request: GifRequest, signal: AbortSignal): Promise<Uint8Array | null> {
  return new Promise((resolve, reject) => {
    signal.throwIfAborted();
    const abort = () => reject(signal.reason);
    const cleanup = () => signal.removeEventListener("abort", abort);
    signal.addEventListener("abort", abort, { once: true });
    worker.onmessage = ({ data }) => { cleanup(); resolve(data); };
    worker.onerror = (e) => { cleanup(); reject(new Error(e.message || "GIF 编码失败")); };
    worker.postMessage(request, "pixels" in request ? [request.pixels.buffer] : []);
  });
}

function waitForVideo(v: HTMLVideoElement, event: "loadeddata" | "seeked", signal: AbortSignal, start: () => void) {
  return new Promise<void>((resolve, reject) => {
    signal.throwIfAborted();
    const cleanup = () => {
      v.removeEventListener(event, done);
      v.removeEventListener("error", fail);
      signal.removeEventListener("abort", abort);
    };
    const abort = () => { cleanup(); reject(signal.reason); };
    const done = () => { cleanup(); resolve(); };
    const fail = () => { cleanup(); reject(new Error("视频读取失败")); };
    signal.addEventListener("abort", abort, { once: true });
    v.addEventListener(event, done, { once: true });
    v.addEventListener("error", fail, { once: true });
    start();
  });
}

/** 录屏完成窗口 */
export function VideoView({ id }: { id: string }) {
  const [info, setInfo] = useState<FileInfo | null>(null);
  const [gif, setGif] = useState<FileInfo | null>(null);
  const [progress, setProgress] = useState<number | null>(null);
  const [gifWidth, setGifWidth] = useState(640);
  const [duration, setDuration] = useState(0);
  const [savingGif, setSavingGif] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const videoRef = useRef<HTMLVideoElement>(null);
  const encoding = useRef<AbortController | null>(null);

  useEffect(() => {
    invoke<FileInfo>("file_info", { id })
      .then(setInfo)
      .catch((e) => setMsg({ ok: false, text: errorText(e) }));
    return () => encoding.current?.abort();
  }, [id]);

  const say = (text: string, ok = true) => {
    setMsg({ ok, text });
    setTimeout(() => setMsg(null), 2500);
  };
  const run = async (fn: () => Promise<unknown>, done?: string) => {
    try {
      await fn();
      if (done) say(done);
    } catch (e) {
      say(errorText(e), false);
    }
  };

  /** 在页面里逐帧解码视频，在 Worker 中编码 GIF */
  const makeGif = async () => {
    const src = videoRef.current;
    if (!src || !info || encoding.current) return;
    const request = new AbortController();
    encoding.current = request;
    const { signal } = request;
    setGif(null);
    setProgress(0);
    const v = document.createElement("video");
    let worker: Worker | undefined;
    try {
      v.crossOrigin = "anonymous";
      v.muted = true;
      v.preload = "auto";
      await waitForVideo(v, "loadeddata", signal, () => {
        v.src = shotUrl(`file/${id}`);
      });
      const fps = 10;
      if (!Number.isFinite(v.duration) || v.duration <= 0 || !v.videoWidth || !v.videoHeight) {
        throw new Error("视频没有可转换的画面");
      }
      const w = Math.min(gifWidth, v.videoWidth);
      const h = Math.max(1, Math.round((v.videoHeight * w) / v.videoWidth));
      const canvas = document.createElement("canvas");
      canvas.width = w;
      canvas.height = h;
      const ctx = canvas.getContext("2d", { willReadFrequently: true })!;
      worker = new Worker(new URL("./gifWorker.ts", import.meta.url), { type: "module" });
      const total = Math.max(1, Math.floor(v.duration * fps));
      for (let i = 0; i < total; i++) {
        signal.throwIfAborted();
        const time = Math.max(0, Math.min(v.duration - 0.001, i / fps));
        if (v.currentTime !== time || v.seeking) {
          await waitForVideo(v, "seeked", signal, () => { v.currentTime = time; });
        }
        ctx.drawImage(v, 0, 0, w, h);
        const { data } = ctx.getImageData(0, 0, w, h);
        await encodeGif(worker, { pixels: data, width: w, height: h, delay: 1000 / fps }, signal);
        setProgress((i + 1) / total);
      }
      const bytes = await encodeGif(worker, { finish: true }, signal);
      if (!bytes) throw new Error("GIF 编码失败");
      signal.throwIfAborted();
      setSavingGif(true);
      const gifId = await invoke<string>("gif_save", bytes, { headers: { "x-source": id } });
      setGif(await invoke<FileInfo>("file_info", { id: gifId }));
    } catch (e) {
      if (!signal.aborted) say(errorText(e), false);
    } finally {
      worker?.terminate();
      v.removeAttribute("src");
      v.load();
      if (encoding.current === request) encoding.current = null;
      setSavingGif(false);
      setProgress(null);
    }
  };

  if (!info) return <div className="video-root">{msg && <div className="video-msg bad">{msg.text}</div>}</div>;
  const isGif = info.name.toLowerCase().endsWith(".gif");
  const previewUrl = shotUrl(`file/${id}`);
  return (
    <div className="video-root">
      <div className="video-player">
        {isGif ? (
          <img src={previewUrl} alt="录制的 GIF 动图" onError={() => say("GIF 预览加载失败", false)} />
        ) : (
          <video
            ref={videoRef}
            src={previewUrl}
            crossOrigin="anonymous"
            controls autoPlay muted
            onLoadedMetadata={(e) => setDuration(e.currentTarget.duration)}
            onError={() => say("视频预览加载失败", false)}
          />
        )}
      </div>
      <div className="video-bar">
        <div className="video-file" title={info.path}>
          <div className="video-name">{info.name}</div>
          <div className="muted">
            {sizeText(info.size)} · 已保存到 {info.path.replace(/[\\/][^\\/]+$/, "")}
          </div>
        </div>
        <button onClick={() => run(() => invoke("file_copy", { id }), "已复制，可直接粘贴到聊天窗口或文件夹")}>
          <Copy size={15} /> {isGif ? "复制 GIF" : "复制文件"}
        </button>
        <button onClick={() => run(() => invoke("file_reveal", { id }))}>
          <FolderOpen size={15} /> 打开文件夹
        </button>
        <button onClick={() => run(() => invoke("file_save_as", { id }))}>
          <Save size={15} /> 另存为
        </button>
      </div>
      {!isGif && (
        <div className="video-gif">
          <FileImage size={16} />
          <span>转为 GIF</span>
          <select value={gifWidth} onChange={(e) => setGifWidth(Number(e.target.value))} disabled={progress !== null}>
            <option value={480}>宽 480</option>
            <option value={640}>宽 640</option>
            <option value={960}>宽 960</option>
            <option value={99999}>原始尺寸</option>
          </select>
          <span className="muted">每秒 10 帧{duration > 30 ? "，视频较长，生成的 GIF 会很大" : ""}</span>
          <span className="grow" />
          {progress !== null ? (
            <>
              <div className="usage-bar">
                <div style={{ width: `${Math.round(progress * 100)}%` }} />
              </div>
              <span className="muted">{Math.round(progress * 100)}%</span>
              <button disabled={savingGif} onClick={() => encoding.current?.abort()}>{savingGif ? "正在保存…" : "取消"}</button>
            </>
          ) : (
            <button className="primary" onClick={makeGif}>
              生成 GIF
            </button>
          )}
        </div>
      )}
      {gif && (
        <div className="video-gif done">
          <span className="ok">✓ {gif.name}（{sizeText(gif.size)}）</span>
          <span className="grow" />
          <button onClick={() => run(() => invoke("file_copy", { id: gif.id }), "GIF 已复制")}>复制 GIF</button>
          <button onClick={() => run(() => invoke("file_reveal", { id: gif.id }))}>打开文件夹</button>
        </div>
      )}
      {msg && <div className={`video-msg ${msg.ok ? "ok" : "bad"}`}>{msg.text}</div>}
    </div>
  );
}

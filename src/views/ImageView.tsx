import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import type Konva from "konva";
import { memo, useEffect, useRef, useState } from "react";
import { AnnotationLayer } from "../editor/AnnotationLayer";
import { beginDraw, editorKey, endDraw, moveDraw } from "../editor/drawing";
import { exportPng } from "../editor/exportImage";
import { Stage } from "../editor/konva";
import { useEditor } from "../editor/store";
import { TextEditor } from "../editor/TextEditor";
import { Toolbar, type ToolbarAction } from "../editor/Toolbar";
import type { Rect } from "../editor/types";
import { errorText, outputImage, shotUrl, type ImageWin, type OutputAction } from "../lib/ipc";

const win = getCurrentWebviewWindow();
const MemoAnno = memo(AnnotationLayer);

/** 长截图结果：可批注，支持复制/保存/钉图/OCR/翻译 */
export function ImageView() {
  const bgRef = useRef<HTMLCanvasElement>(null);
  const sourcePng = useRef<Blob | null>(null);
  const layerRef = useRef<Konva.Layer>(null);
  const [info, setInfo] = useState<ImageWin | null>(null);
  const [ready, setReady] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const drawing = useRef(false);
  const exporting = useRef(false);
  const dpr = window.devicePixelRatio || 1;

  useEffect(() => {
    const request = new AbortController();
    invoke<ImageWin | null>("image_info").then(async (v) => {
      if (!v || request.signal.aborted) return;
      setInfo(v);
      const response = await fetch(shotUrl(v.key), { signal: request.signal });
      if (!response.ok) throw new Error("无法读取图片");
      const png = await response.blob();
      const bmp = await createImageBitmap(png);
      try {
        const c = bgRef.current;
        if (!c || request.signal.aborted) return;
        c.width = bmp.width;
        c.height = bmp.height;
        c.getContext("2d")!.drawImage(bmp, 0, 0);
        sourcePng.current = png;
        setReady(true);
      } finally {
        bmp.close();
      }
    }).catch((e) => {
      if (!request.signal.aborted) setToast(errorText(e));
    });
    return () => {
      request.abort();
      sourcePng.current = null;
    };
  }, []);

  const region: Rect | null = info ? { x: 0, y: 0, w: info.width / dpr, h: info.height / dpr } : null;

  const say = (t: string) => {
    setToast(t);
    setTimeout(() => setToast(null), 1500);
  };

  const act = async (a: ToolbarAction) => {
    const st = useEditor.getState();
    if (a === "undo") return st.undo();
    if (a === "redo") return st.redo();
    if (a === "cancel") return invoke("image_close");
    if (!ready || !region || !bgRef.current || exporting.current) return;
    exporting.current = true;
    const action: OutputAction = a === "done" ? "copy" : (a as OutputAction);
    try {
      const original = sourcePng.current;
      const png = original && !st.shapes.length && !st.textEdit
        ? new Uint8Array(await original.arrayBuffer())
        : await exportPng(bgRef.current, layerRef.current, region, dpr);
      const pos = await win.outerPosition();
      const ok = await outputImage(png, action, pos.x + 40, pos.y + 40);
      if (!ok) return;
      if (action === "copy") say("已复制到剪贴板");
      if (action === "save") say("已保存并复制到剪贴板");
    } catch (e) {
      say(errorText(e));
    } finally {
      exporting.current = false;
    }
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const ctrl = e.ctrlKey || e.metaKey;
      if (useEditor.getState().textEdit) return;
      if (ctrl && e.key.toLowerCase() === "c") act("done");
      else if (ctrl && e.key.toLowerCase() === "s") {
        e.preventDefault();
        act("save");
      } else if (editorKey(e)) e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const pos = (e: Konva.KonvaEventObject<MouseEvent>) => e.target.getStage()!.getPointerPosition()!;

  return (
    <div className="image-root">
      <div className="image-toolbar">
        <Toolbar mode="image" onAction={act} />
      </div>
      <div className="image-scroll">
        <div className="image-canvas" style={region ? { width: region.w, height: region.h } : undefined}>
          <canvas ref={bgRef} style={region ? { width: region.w, height: region.h } : undefined} />
          {ready && region && (
            <Stage
              className="image-stage"
              width={region.w}
              height={region.h}
              onMouseDown={(e) => {
                if (e.evt.button !== 0) return;
                const p = pos(e);
                drawing.current = beginDraw(p.x, p.y, e.target, region);
              }}
              onMouseMove={(e) => {
                if (!drawing.current) return;
                const p = pos(e);
                moveDraw(p.x, p.y, region, e.evt.shiftKey);
              }}
              onMouseUp={() => {
                if (drawing.current) endDraw();
                drawing.current = false;
              }}
            >
              <MemoAnno ref={layerRef} bg={bgRef.current} dpr={dpr} clip={region} />
            </Stage>
          )}
          <TextEditor />
        </div>
      </div>
      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}

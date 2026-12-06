import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import { Mic, MicOff, Pause, Pencil, Play, Redo2, Square, Trash2, Undo2, Volume2, VolumeX, X } from "lucide-react";
import { useEffect, useState } from "react";
import { plainEditorKey, toolForKey } from "../editor/drawing";
import { AnnotationButtons, AnnotationProperties } from "../editor/Toolbar";
import { isLiveTool } from "../editor/types";
import { onAnnotationStatus, sendAnnotationAction, type AnnotationAction, type AnnotationStatus } from "../lib/recordAnnotation";

/** 录制区域的红色边框（透明、鼠标穿透、不会被录进视频） */
export function RecordFrame() {
  return <div className="record-frame" />;
}

interface Status {
  recording: boolean;
  format: "mp4" | "gif" | null;
  paused: boolean;
  seconds: number;
  hasSys: boolean;
  hasMic: boolean;
  muteSys: boolean;
  muteMic: boolean;
  error: string | null;
}

const annotationAction = (value: AnnotationAction) => void sendAnnotationAction(value).catch(console.error);

const fmt = (s: number) => {
  const t = Math.floor(s);
  const h = Math.floor(t / 3600);
  const m = Math.floor((t % 3600) / 60);
  const sec = t % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h ? `${h}:${pad(m)}:${pad(sec)}` : `${pad(m)}:${pad(sec)}`;
};

/** 录制控制条：时长、暂停、声音开关、停止 */
export function RecordCtrl() {
  const [st, setSt] = useState<Status | null>(null);
  const [stopping, setStopping] = useState(false);
  const [annotation, setAnnotation] = useState<AnnotationStatus | null>(null);
  const ready = annotation !== null;
  const active = !!annotation?.tool;

  useEffect(() => {
    let alive = true;
    const tick = async () => {
      const s = await invoke<Status>("record_status");
      if (alive && s?.recording) setSt(s);
    };
    tick();
    const id = setInterval(tick, 250);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, []);

  useEffect(() => {
    let alive = true;
    const listener = onAnnotationStatus(({ payload }) => { if (alive) setAnnotation(payload); });
    void listener.then(() => { if (alive) annotationAction({ kind: "sync" }); }).catch(console.error);
    return () => {
      alive = false;
      void listener.then((unlisten) => unlisten()).catch(console.error);
    };
  }, []);

  useEffect(() => {
    if (!ready) return;
    void getCurrentWindow().setSize(new LogicalSize(420, active ? 128 : 48)).catch(console.error);
  }, [active, ready]);

  useEffect(() => {
    if (!ready || stopping) return;
    const onKey = (e: KeyboardEvent) => {
      const key = plainEditorKey(e);
      const tool = toolForKey(key);
      if (key === "B" || (active && key === "ESCAPE")) {
        annotationAction({ kind: "toggle" });
      } else if (tool && isLiveTool(tool)) {
        annotationAction({ kind: "tool", tool });
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "z") {
        annotationAction({ kind: e.shiftKey ? "redo" : "undo" });
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "y") {
        annotationAction({ kind: "redo" });
      } else {
        return;
      }
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [ready, active, stopping]);

  if (!st) return <div className="record-ctrl" />;
  const isGif = st.format === "gif";
  const stop = () => {
    setStopping(true);
    invoke("record_stop", { cancel: false });
  };
  const cancel = () => {
    if (confirm(isGif ? "放弃这段 GIF 录制？" : "放弃这段录制？")) {
      setStopping(true);
      invoke("record_stop", { cancel: true });
    }
  };
  const toggleMute = (source: "sys" | "mic", mute: boolean) => {
    invoke("record_mute", { source, mute });
    setSt({ ...st, [source === "sys" ? "muteSys" : "muteMic"]: mute });
  };

  return (
    <>
      <div className="record-ctrl">
        <div className="rc-time" data-tauri-drag-region title="按住拖动">
          <span className={`rc-dot ${st.paused ? "paused" : ""}`} data-tauri-drag-region />
          <span data-tauri-drag-region>{stopping ? "正在结束…" : `${isGif ? "GIF " : ""}${fmt(st.seconds)}`}</span>
        </div>
        <button
          title={st.paused ? "继续" : "暂停"}
          disabled={stopping}
          onClick={() => {
            invoke("record_pause", { paused: !st.paused });
            setSt({ ...st, paused: !st.paused });
          }}
        >
          {st.paused ? <Play size={16} /> : <Pause size={16} />}
        </button>
        {st.hasSys && (
          <button
            className={st.muteSys ? "off" : ""}
            title={st.muteSys ? "系统声音：已静音" : "系统声音：录制中"}
            disabled={stopping}
            onClick={() => toggleMute("sys", !st.muteSys)}
          >
            {st.muteSys ? <VolumeX size={16} /> : <Volume2 size={16} />}
          </button>
        )}
        {st.hasMic && (
          <button
            className={st.muteMic ? "off" : ""}
            title={st.muteMic ? "麦克风：已静音" : "麦克风：录制中"}
            disabled={stopping}
            onClick={() => toggleMute("mic", !st.muteMic)}
          >
            {st.muteMic ? <MicOff size={16} /> : <Mic size={16} />}
          </button>
        )}
        <button
          className={active ? "active" : ""}
          aria-pressed={active}
          title={active ? "退出屏幕批注 (B / Esc)" : "屏幕批注 (B)"}
          disabled={stopping || !annotation}
          onClick={() => annotationAction({ kind: "toggle" })}
        >
          <Pencil size={16} />
        </button>
        <span className="grow" data-tauri-drag-region />
        <button className="rc-stop" title="停止并保存" disabled={stopping} onClick={stop}>
          <Square size={13} fill="currentColor" />
          <span>停止</span>
        </button>
        <button title="放弃录制" disabled={stopping} onClick={cancel}>
          <X size={16} />
        </button>
        {st.error && <div className="rc-error" title={st.error}>!</div>}
      </div>
      {annotation?.tool && (
        <fieldset className="record-annotation-toolbar" disabled={stopping} aria-label="屏幕批注工具">
          <div className="toolbar">
            <AnnotationButtons tool={annotation.tool} live onTool={(tool) => annotationAction({ kind: "tool", tool })} />
            <span className="sep" />
            <button title="撤销 (Ctrl+Z)" disabled={!annotation.canUndo} onClick={() => annotationAction({ kind: "undo" })}>
              <Undo2 size={18} />
            </button>
            <button title="重做 (Ctrl+Y)" disabled={!annotation.canRedo} onClick={() => annotationAction({ kind: "redo" })}>
              <Redo2 size={18} />
            </button>
            <button title="清空批注" disabled={!annotation.hasShapes} onClick={() => annotationAction({ kind: "clear" })}>
              <Trash2 size={18} />
            </button>
          </div>
          <AnnotationProperties
            tool={annotation.tool}
            color={annotation.color}
            sizeIdx={annotation.sizeIndex}
            setColor={(color) => annotationAction({ kind: "color", color })}
            setSizeIdx={(index) => annotationAction({ kind: "size", index })}
          />
        </fieldset>
      )}
    </>
  );
}

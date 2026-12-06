import { getCurrentWindow, Window } from "@tauri-apps/api/window";
import { useCallback, useEffect, useRef, useState } from "react";
import { AnnotationLayer } from "../editor/AnnotationLayer";
import { beginDraw, commitDraft, commitText, editorKey, plainEditorKey, toolForKey } from "../editor/drawing";
import { Stage } from "../editor/konva";
import { RecordDraft } from "../editor/RecordDraft";
import { useEditor } from "../editor/store";
import { TextEditor } from "../editor/TextEditor";
import { isLiveTool, type Tool } from "../editor/types";
import { connectAnnotationShortcut, onAnnotationAction, sendAnnotationStatus, type AnnotationAction } from "../lib/recordAnnotation";

const overlayRegion = () => ({ x: 0, y: 0, w: window.innerWidth, h: window.innerHeight });

export function RecordAnnotation() {
  const tool = useEditor((s) => s.tool);
  const [region, setRegion] = useState(overlayRegion);
  const canvas = useRef<HTMLCanvasElement>(null);
  const draft = useRef<RecordDraft>(null);
  const dpr = window.devicePixelRatio;
  const finishDraft = useCallback(() => {
    const shape = draft.current?.finish();
    if (shape) commitDraft(shape);
  }, []);

  useEffect(() => {
    const overlay = getCurrentWindow();
    let disposed = false;
    let lastTool: Tool = "pen";
    let actions = Promise.resolve();

    const sync = () => {
      const { tool, sizeIdx, color, shapes, past, future } = useEditor.getState();
      void sendAnnotationStatus({
        tool, color, sizeIndex: tool ? sizeIdx[tool] : 0,
        canUndo: past.length > 0, canRedo: future.length > 0, hasShapes: shapes.length > 0,
      }).catch(console.error);
    };
    const setTool = async (next: Tool | null) => {
      const st = useEditor.getState();
      if (next === st.tool) {
        if (next) await overlay.setFocus();
        return;
      }
      finishDraft();
      commitText();
      if (!st.tool || !next) await overlay.setIgnoreCursorEvents(next === null);
      if (disposed) return;
      if (next) lastTool = next;
      st.setTool(next);
      if (next) await overlay.setFocus();
      else if (await overlay.isFocused()) await (await Window.getByLabel("record-ctrl"))?.setFocus();
    };
    const dispatch = (action: AnnotationAction) => {
      actions = actions.then(async () => {
        if (disposed) return;
        const st = useEditor.getState();
        switch (action.kind) {
          case "sync": sync(); break;
          case "toggle": await setTool(st.tool ? null : lastTool); break;
          case "tool": if (isLiveTool(action.tool)) await setTool(action.tool); break;
          case "color": st.setColor(action.color); break;
          case "size": st.setSizeIdx(action.index); break;
          case "undo": st.undo(); break;
          case "redo": st.redo(); break;
          case "clear": if (st.shapes.length) st.commit([]); break;
        }
      }).catch(console.error);
    };
    const listener = onAnnotationAction(({ payload }) => dispatch(payload));
    void listener.then(async () => {
      if (disposed) return;
      sync();
      const toggle = await connectAnnotationShortcut();
      if (toggle && !disposed) dispatch({ kind: "toggle" });
    }).catch(console.error);
    const unsubscribe = useEditor.subscribe((next, prev) => {
      if (next.tool !== prev.tool || next.color !== prev.color || next.sizeIdx !== prev.sizeIdx ||
          next.shapes !== prev.shapes || next.past !== prev.past || next.future !== prev.future) sync();
    });

    const onKey = (e: KeyboardEvent) => {
      if (useEditor.getState().textEdit) return;
      const key = plainEditorKey(e);
      const chosen = toolForKey(key);
      if (key === "B" || (key === "ESCAPE" && useEditor.getState().tool)) {
        dispatch({ kind: "toggle" });
      } else if (chosen && isLiveTool(chosen)) {
        dispatch({ kind: "tool", tool: chosen });
      } else if (!editorKey(e, false)) {
        return;
      }
      e.preventDefault();
    };
    const onMouseUp = (e: MouseEvent) => {
      if (e.button !== 0) return;
      draft.current?.move(e.clientX, e.clientY, e.shiftKey);
      finishDraft();
    };
    const resize = () => {
      finishDraft();
      setRegion(overlayRegion());
    };
    window.addEventListener("resize", resize);
    window.addEventListener("keydown", onKey);
    window.addEventListener("mouseup", onMouseUp);
    window.addEventListener("blur", finishDraft);
    return () => {
      disposed = true;
      void listener.then((unlisten) => unlisten()).catch(console.error);
      unsubscribe();
      draft.current?.finish();
      window.removeEventListener("resize", resize);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("mouseup", onMouseUp);
      window.removeEventListener("blur", finishDraft);
    };
  }, [finishDraft]);

  return (
    <div
      className="record-annotation"
      style={{ cursor: tool === "text" ? "text" : tool ? "crosshair" : undefined }}
      onPointerMoveCapture={(e) => {
        if (!draft.current?.active) {
          if (tool && !e.buttons) e.stopPropagation();
          return;
        }
        e.stopPropagation();
        for (const point of e.nativeEvent.getCoalescedEvents?.() ?? []) {
          draft.current.move(point.clientX, point.clientY, point.shiftKey);
        }
      }}
      onMouseMoveCapture={(e) => {
        if (!draft.current?.active) {
          if (tool && !e.buttons) e.stopPropagation();
          return;
        }
        e.stopPropagation();
        draft.current.move(e.clientX, e.clientY, e.shiftKey);
      }}
    >
      <Stage
        width={region.w}
        height={region.h}
        onMouseDown={(e) => {
          const p = e.target.getStage()?.getPointerPosition();
          if (!tool || !p || e.evt.button !== 0) return;
          beginDraw(p.x, p.y, e.target, region, (shape) => {
            const surface = canvas.current;
            const ctx = surface?.getContext("2d");
            if (!surface || !ctx) return;
            (draft.current ??= new RecordDraft(surface, ctx)).start(shape, region);
          });
        }}
        onMouseLeave={finishDraft}
      >
        <AnnotationLayer bg={null} dpr={dpr} clip={region} showSelection={false} />
      </Stage>
      <canvas
        ref={canvas}
        className="record-draft"
        width={Math.ceil(region.w * dpr)}
        height={Math.ceil(region.h * dpr)}
        aria-hidden="true"
      />
      <TextEditor />
    </div>
  );
}

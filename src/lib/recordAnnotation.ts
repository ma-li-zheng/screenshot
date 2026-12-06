import { invoke } from "@tauri-apps/api/core";
import { emitTo, listen, type EventCallback } from "@tauri-apps/api/event";
import type { Tool } from "../editor/types";

export type AnnotationAction =
  | { kind: "sync" | "toggle" | "undo" | "redo" | "clear" }
  | { kind: "tool"; tool: Tool }
  | { kind: "color"; color: string }
  | { kind: "size"; index: number };

export interface AnnotationStatus {
  tool: Tool | null;
  color: string;
  sizeIndex: number;
  canUndo: boolean;
  canRedo: boolean;
  hasShapes: boolean;
}

const overlay = { kind: "WebviewWindow", label: "record-annotation" } as const;
const controls = { kind: "WebviewWindow", label: "record-ctrl" } as const;
const actionEvent = "record-annotation-action";
const statusEvent = "record-annotation-status";

export const sendAnnotationAction = (action: AnnotationAction) => emitTo(overlay, actionEvent, action);
export const connectAnnotationShortcut = () => invoke<boolean>("record_annotation_ready");
export const sendAnnotationStatus = (status: AnnotationStatus) => emitTo(controls, statusEvent, status);
export const onAnnotationAction = (callback: EventCallback<AnnotationAction>) =>
  listen(actionEvent, callback, { target: overlay });
export const onAnnotationStatus = (callback: EventCallback<AnnotationStatus>) =>
  listen(statusEvent, callback, { target: controls });

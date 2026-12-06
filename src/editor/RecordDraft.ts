import { resizeDraft } from "./drawing";
import { arrowHeadSize, clamp, HIGHLIGHTER_OPACITY, normRect, type Rect, type Shape } from "./types";

/** 单独绘制正在进行的批注，不重绘已完成的图形或 Konva 命中画布。 */
export class RecordDraft {
  private shape: Shape | null = null;
  private paintScheduled = false;
  private drawnPoints = 0;
  private dirty: Rect | null = null;
  private region!: Rect;

  constructor(private readonly canvas: HTMLCanvasElement, private readonly ctx: CanvasRenderingContext2D) {}

  get active() {
    return this.shape !== null;
  }

  start(shape: Shape, region: Rect) {
    this.shape = shape;
    this.region = region;
    this.canvas.style.opacity = shape.type === "highlighter" ? String(HIGHLIGHTER_OPACITY) : "1";
    this.ctx.setTransform(this.canvas.width / region.w, 0, 0, this.canvas.height / region.h, 0, 0);
    this.ctx.strokeStyle = shape.color;
    this.ctx.fillStyle = shape.color;
    this.ctx.lineWidth = shape.size;
    this.ctx.lineCap = "round";
    this.ctx.lineJoin = "round";
  }

  move(x: number, y: number, shift: boolean) {
    const shape = this.shape;
    if (!shape) return;
    x = clamp(x, 0, this.region.w);
    y = clamp(y, 0, this.region.h);
    const resized = resizeDraft(shape, x, y, shift);
    if (resized) {
      this.shape = resized;
    } else {
      const points = shape.points!;
      if (Math.hypot(x - points[points.length - 2], y - points[points.length - 1]) < 1.5) return;
      points.push(x, y);
    }
    // Chromium 已经合并原生指针事件，在本次输入处理结束后落笔，赶上当前帧。
    if (!this.paintScheduled) {
      this.paintScheduled = true;
      queueMicrotask(this.paint);
    }
  }

  finish(): Shape | null {
    const shape = this.shape;
    if (shape) this.ctx.clearRect(0, 0, this.region.w, this.region.h);
    this.shape = null;
    this.dirty = null;
    this.drawnPoints = 0;
    return shape;
  }

  private paint = () => {
    this.paintScheduled = false;
    const shape = this.shape;
    if (!shape) return;
    const ctx = this.ctx;
    const points = shape.points!;
    if (shape.type === "pen" || shape.type === "highlighter") {
      const start = Math.max(0, this.drawnPoints - 2);
      if (start + 2 >= points.length) return;
      ctx.beginPath();
      ctx.moveTo(points[start], points[start + 1]);
      for (let i = start + 2; i < points.length; i += 2) {
        ctx.lineTo(points[i], points[i + 1]);
      }
      ctx.stroke();
      this.drawnPoints = points.length;
      return;
    }

    if (this.dirty) {
      const { x, y, w, h } = this.dirty;
      ctx.clearRect(x, y, w, h);
    }
    ctx.beginPath();
    ctx.lineJoin = "miter";
    let bounds: Rect;
    let pad = shape.size + 2;
    if (shape.type === "rect" || shape.type === "ellipse") {
      const { x, y, w = 0, h = 0 } = shape;
      bounds = { x, y, w, h };
      if (shape.type === "rect") ctx.rect(x, y, w, h);
      else ctx.ellipse(x + w / 2, y + h / 2, w / 2, h / 2, 0, 0, 2 * Math.PI);
      ctx.stroke();
    } else {
      const [x, y, endX, endY] = points;
      bounds = normRect(x, y, endX, endY);
      ctx.moveTo(x, y);
      ctx.lineTo(endX, endY);
      ctx.stroke();
      if (shape.type === "arrow") {
        const head = arrowHeadSize(shape.size);
        pad += head * 1.5;
        ctx.save();
        ctx.translate(endX, endY);
        ctx.rotate(Math.atan2(endY - y, endX - x));
        ctx.beginPath();
        ctx.moveTo(0, 0);
        ctx.lineTo(-head, head / 2);
        ctx.lineTo(-head, -head / 2);
        ctx.closePath();
        ctx.lineJoin = "round";
        ctx.fill();
        ctx.stroke();
        ctx.restore();
      }
    }
    this.dirty = { x: bounds.x - pad, y: bounds.y - pad, w: bounds.w + 2 * pad, h: bounds.h + 2 * pad };
  };
}

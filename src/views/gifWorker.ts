import { applyPalette, GIFEncoder, quantize } from "gifenc";

export type GifRequest =
  | { pixels: Uint8ClampedArray<ArrayBuffer>; width: number; height: number; delay: number }
  | { finish: true };

const encoder = GIFEncoder();

self.onmessage = ({ data: request }: MessageEvent<GifRequest>) => {
  if ("finish" in request) {
    encoder.finish();
    const bytes = encoder.bytes();
    self.postMessage(bytes, { transfer: [bytes.buffer] });
    return;
  }

  const { pixels, width, height, delay } = request;
  const palette = quantize(pixels, 256);
  encoder.writeFrame(applyPalette(pixels, palette), width, height, { palette, delay });
  self.postMessage(null);
};

// Writes the fake camera for the auto-framing check: a face that waits on the left, walks to the
// right, waits there and then leaves, at 10 fps. Chrome loops the file
// (--use-file-for-fake-video-capture). The face is face.pgm, a crop of the official NASA portrait of
// Neil Armstrong (public domain).
//   node face-video.mjs face.pgm out.y4m
import { readFileSync, writeFileSync } from 'node:fs';

const [face, out] = process.argv.slice(2);
const [W, H, FPS] = [640, 360, 10];
const pgm = readFileSync(face);
const [, fw, fh] = pgm.toString('latin1', 0, 20).match(/^P5\s+(\d+)\s+(\d+)\s+255\s/).map(Number);
const pixels = pgm.subarray(pgm.length - fw * fh);
// [frames, x from, x to]; null is a picture without a face.
const SCENES = [[20, 0, 0], [20, 0, W - fw], [20, W - fw, W - fw], [40, null, null]];

const chroma = Buffer.alloc((W / 2) * (H / 2) * 2, 128);
const parts = [Buffer.from(`YUV4MPEG2 W${W} H${H} F${FPS}:1 Ip A1:1 C420jpeg\n`)];
for (const [frames, from, to] of SCENES) {
  for (let i = 0; i < frames; i++) {
    const luma = Buffer.alloc(W * H, 96);
    if (from !== null) {
      const x = Math.round(from + ((to - from) * i) / Math.max(1, frames - 1));
      const y = Math.round((H - fh) / 2);
      for (let row = 0; row < fh; row++) pixels.copy(luma, (y + row) * W + x, row * fw, row * fw + fw);
    }
    parts.push(Buffer.from('FRAME\n'), luma, chroma);
  }
}
writeFileSync(out, Buffer.concat(parts));

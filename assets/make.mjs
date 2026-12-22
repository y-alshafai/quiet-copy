// Rebuilds icon.ico from icon.svg: npm install --no-save sharp, then node assets/make.mjs
// glass.jpg, the picture behind the glass, is a photo from pexels.com (Pexels licence).
import sharp from 'sharp';
import { writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
const here = (f) => fileURLToPath(new URL(f, import.meta.url));

const sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256];
const png = await Promise.all(sizes.map((n) => sharp(here('icon.svg'), { density: 72 * Math.max(1, n / 64) * 2 }).resize(n, n).png().toBuffer()));
const head = Buffer.alloc(6 + 16 * sizes.length);
head.writeUInt16LE(1, 2); head.writeUInt16LE(sizes.length, 4);
let at = head.length;
sizes.forEach((n, i) => {
  const o = 6 + 16 * i;
  head[o] = head[o + 1] = n % 256; head.writeUInt16LE(1, o + 4); head.writeUInt16LE(32, o + 6);
  head.writeUInt32LE(png[i].length, o + 8); head.writeUInt32LE(at, o + 12); at += png[i].length;
});
writeFileSync(here('icon.ico'), Buffer.concat([head, ...png]));
if (process.argv[2]) {
  await sharp({ create: { width: 620, height: 270, channels: 4, background: '#e9eef5' } }).composite([
    { input: png[8], left: 7, top: 7 }, { input: png[7], left: 280, top: 7 }, { input: png[6], left: 420, top: 7 }, { input: png[5], left: 500, top: 7 },
    { input: png[3], left: 560, top: 7 }, { input: png[2], left: 420, top: 100 }, { input: png[0], left: 460, top: 100 },
    { input: await sharp(png[0]).resize(128, 128, { kernel: 'nearest' }).toBuffer(), left: 480, top: 130 }]).png().toFile(process.argv[2]);
}

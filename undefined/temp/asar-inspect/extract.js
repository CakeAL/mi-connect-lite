
const fs = require('fs');
const path = require('path');
const asarPath = 'C:\\Users\\langy\\AppData\\Local\\Programs\\DeepSeek Harness\\resources\\app.asar';
const fd = fs.openSync(asarPath, 'r');
const head = Buffer.alloc(16);
fs.readSync(fd, head, 0, 16, 0);
const headerSize = head.readUInt32LE(12);
const headerBuf = Buffer.alloc(headerSize);
fs.readSync(fd, headerBuf, 0, headerSize, 16);
const header = JSON.parse(headerBuf.toString('utf8').replace(/\0+$/, ''));
const base = 16 + headerSize;
const files = {};
(function walk(node, prefix) {
  if (!node.files) return;
  for (const [name, child] of Object.entries(node.files)) {
    const p = prefix ? prefix + '/' + name : name;
    if (child.files) walk(child, p);
    else files[p] = { size: child.size, offset: parseInt(child.offset, 10) + base };
  }
})(header, '');
const wanted = process.argv.slice(2);
fs.closeSync(fd);
const outDir = path.join(process.env.TEMP, 'asar-extract');
for (const w of wanted) {
  const entry = files[w];
  if (!entry) { console.log('MISSING ' + w); continue; }
  const fd2 = fs.openSync(asarPath, 'r');
  const buf = Buffer.alloc(entry.size);
  fs.readSync(fd2, buf, 0, entry.size, entry.offset);
  fs.closeSync(fd2);
  const dest = path.join(outDir, w.replace(/[\\/]/g, '__'));
  fs.writeFileSync(dest, buf);
  console.log('extracted ' + dest + ' (' + entry.size + ')');
}

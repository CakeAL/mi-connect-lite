
const fs = require('fs');
const asarPath = 'C:\\Users\\langy\\AppData\\Local\\Programs\\DeepSeek Harness\\resources\\app.asar';
const fd = fs.openSync(asarPath, 'r');
const head = Buffer.alloc(16);
fs.readSync(fd, head, 0, 16, 0);
const headerSize = head.readUInt32LE(12);
const headerBuf = Buffer.alloc(headerSize);
fs.readSync(fd, headerBuf, 0, headerSize, 16);
const header = JSON.parse(headerBuf.toString('utf8').replace(/\0+$/, ''));
const base = 16 + headerSize;
const out = [];
(function walk(node, prefix) {
  if (!node.files) return;
  for (const [name, child] of Object.entries(node.files)) {
    const p = prefix ? prefix + '/' + name : name;
    if (child.files) walk(child, p);
    else out.push({ p, size: child.size, offset: parseInt(child.offset, 10) + base });
  }
})(header, '');
fs.writeFileSync('C:\\Users\\langy\\AppData\\Local\\Temp\\asar-list.json', JSON.stringify(out), 'utf8');
console.log('files', out.length);
const matches = out.filter(f => /llm-pi-ai|responses/i.test(f.p)).slice(0, 80);
for (const m of matches) console.log(m.p, m.size);
fs.closeSync(fd);

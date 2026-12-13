
const fs = require('fs');
const asarPath = 'C:\\Users\\langy\\AppData\\Local\\Programs\\DeepSeek Harness\\resources\\app.asar';
const list = JSON.parse(fs.readFileSync('C:\\Users\\langy\\AppData\\Local\\Temp\\asar-list.json', 'utf8'));
const fd = fs.openSync(asarPath, 'r');
const needle = Buffer.from(process.argv[2], 'utf8');
for (const f of list) {
  if (!/\.(js|json|yml|yaml|md)$/.test(f.p)) continue;
  if (f.size > 4_000_000) continue;
  const buf = Buffer.alloc(f.size);
  fs.readSync(fd, buf, 0, f.size, f.offset);
  const idx = buf.indexOf(needle);
  if (idx >= 0) {
    const start = Math.max(0, idx - 260);
    console.log('### ' + f.p + ' @' + idx);
    console.log(buf.slice(start, idx + 300).toString('utf8').replace(/\n/g, ' | '));
    console.log('');
  }
}
fs.closeSync(fd);

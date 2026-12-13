
const fs = require('fs');
const asarPath = 'C:\\Users\\langy\\AppData\\Local\\Programs\\DeepSeek Harness\\resources\\app.asar';
const list = JSON.parse(fs.readFileSync('C:\\Users\\langy\\AppData\\Local\\Temp\\asar-list.json', 'utf8'));
const fd = fs.openSync(asarPath, 'r');
for (const f of list) {
  if (!f.p.includes('@earendil-works/pi-ai/dist/')) continue;
  if (!f.p.endsWith('.js')) continue;
  const buf = Buffer.alloc(f.size);
  fs.readSync(fd, buf, 0, f.size, f.offset);
  const t = buf.toString('utf8');
  const m = t.match(/transport[\s\S]{0,120}/);
  if (m && /transport/.test(t)) {
    const idx = t.indexOf('transport');
    console.log('### ' + f.p);
    console.log(t.slice(Math.max(0, idx - 200), idx + 400).replace(/\n/g, ' | '));
  }
}
fs.closeSync(fd);

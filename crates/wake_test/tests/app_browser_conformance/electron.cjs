// The production HTML is opened from disk, without a web server or Node in the renderer.
const { app, BrowserWindow } = require("electron");
const path = require("node:path");
const fs = require("node:fs");
const root = process.argv[2];
app.setPath("userData", path.join(root, "profile"));
const timeout = setTimeout(() => app.exit(2), 20000);
app.whenReady().then(async () => {
  const win = new BrowserWindow({
    show: false,
    webPreferences: { contextIsolation: true, nodeIntegration: false, sandbox: true }
  });
  await win.loadFile(path.join(root, "dist", "index.html"));
  const state = await win.webContents.executeJavaScript(`(async function () {
    for (let i=0; !window.demo && i<200; i++) await new Promise(r=>setTimeout(r,20));
    const m = await demo.dialog();
    const img = new Image();
    img.src = m.url;
    await img.decode();
    return [location.protocol,m.value,img.naturalWidth,
      getComputedStyle(document.body).getPropertyValue('--dialog').trim(),
      (await m.later()).value];
  })()`);
  fs.writeFileSync(path.join(root, "result.json"), JSON.stringify([process.versions.electron, state]));
  clearTimeout(timeout);
  app.exit(0);
}).catch(error => { console.error(error); app.exit(1); });

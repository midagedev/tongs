//! The JavaScript `page` runs in the browser. Nothing of it reads or changes what the page shows.

/// Added to every document before its own scripts: wraps `requestAnimationFrame` so each frame the page draws is told
/// through the binding (`a` at its first request, `f` per frame), and tells the title and the visible text's length at
/// the load event (`l{…}`). The binding call is a message out of the page, never a wait, so a page whose main thread is
/// busy holds up none of the look's steps.
pub(super) const INJECTED: &str = r"(() => {
  const send = globalThis.__tongs_page;
  if (typeof send !== 'function') return;
  const raf = globalThis.requestAnimationFrame;
  if (typeof raf === 'function') {
    let asked = false;
    globalThis.requestAnimationFrame = function (callback) {
      if (!asked) { asked = true; send('a'); }
      return raf.call(globalThis, function (time) { send('f'); return callback(time); });
    };
  }
  globalThis.addEventListener('load', () => {
    const body = document.body;
    send('l' + JSON.stringify({title: document.title, text: body ? body.innerText.trim().length : 0}));
  });
})();";

/// The title and the visible text's length, at the end of the look.
pub(super) const SAID: &str = r"(() => {
  const body = document.body;
  return {title: document.title, text: body ? body.innerText.trim().length : 0};
})()";

/// The WebGL renderer's name, asked of a blank page; `null` when the browser has no WebGL.
pub(super) const RENDERER: &str = r"(() => {
  try {
    const canvas = document.createElement('canvas');
    const gl = canvas.getContext('webgl2') || canvas.getContext('webgl');
    if (!gl) return null;
    const info = gl.getExtension('WEBGL_debug_renderer_info');
    return String(info ? gl.getParameter(info.UNMASKED_RENDERER_WEBGL) : gl.getParameter(gl.RENDERER));
  } catch (error) {
    return null;
  }
})()";

/// The expression that reads a png (base64) on a blank page: its size, how many colours it holds with each channel read
/// to 4 bits, the most common of them, and the share of pixels, in thousandths, that are another colour.
#[must_use]
pub(super) fn pixels(base64: &str) -> String {
    format!(
        r"(async () => {{
  const response = await fetch('data:image/png;base64,{base64}');
  const bitmap = await createImageBitmap(await response.blob());
  const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
  const context = canvas.getContext('2d');
  context.drawImage(bitmap, 0, 0);
  const data = context.getImageData(0, 0, bitmap.width, bitmap.height).data;
  const counts = new Uint32Array(4096);
  for (let i = 0; i < data.length; i += 4) {{
    counts[((data[i] >> 4) << 8) | ((data[i + 1] >> 4) << 4) | (data[i + 2] >> 4)] += 1;
  }}
  let main = 0, colours = 0;
  for (let key = 0; key < 4096; key += 1) {{
    if (counts[key] > 0) colours += 1;
    if (counts[key] > counts[main]) main = key;
  }}
  const total = bitmap.width * bitmap.height;
  const hex = (value) => (value * 17).toString(16).padStart(2, '0');
  return {{
    w: bitmap.width, h: bitmap.height, colours,
    main: '#' + hex(main >> 8) + hex((main >> 4) & 15) + hex(main & 15),
    other: total > 0 ? Math.floor((total - counts[main]) * 1000 / total) : 0,
  }};
}})()"
    )
}

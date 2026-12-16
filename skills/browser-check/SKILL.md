---
name: browser-check
description: Open a web page in a headless browser and report what happened - uncaught errors, console errors, failed requests, the visible text, each canvas, and what a click does. Use it before you say a page works.
---

# browser-check

Run `check.mjs` from this skill's folder (its full path is in the file list below) with `node`, through the shell
tool. It opens the page in a headless Chromium-family browser already on the machine and prints one line of JSON.

    node PATH/check.mjs index.html
    node PATH/check.mjs http://localhost:8000/

Options:

    --click "Button text"   click the button or link with that text after the load; reports the text before and after
    --eval "expression"     evaluate a JavaScript expression in the page and report its value
    --wait MS               how long to wait after the load before reading the page (default 800)

The report holds `errors` (uncaught errors and console errors, with file and line), `failed` (requests that failed or
answered 400 and above), `title`, `text` (the first visible text), `canvases` (size, and how much of each is painted),
and `click` and `eval` when asked. The exit code is 0 when the page loaded with no error and no failed request, and 1
otherwise.

A page with no error can still be broken: a button that does nothing shows only under `--click`, and a wrong value
only under `--eval`. Check what the user will do with the page, not only that it loads.

When the report is `no_browser` or `browser_did_not_start`, the page was not checked: say so in your answer, with the
message, and do not say the page works. It needs Node 22 or later and no other package.

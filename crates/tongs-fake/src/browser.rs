//! A fake browser for the tests of tongs-core's `page` tool and stop check: the side of the pipe a Chromium browser
//! started with `--remote-debugging-pipe` holds. It reads commands on descriptor 3 and writes answers and events on
//! descriptor 4, each a JSON text ended by a NUL byte, as the browser does. A test starts its own binary again as the
//! fake (an ignored test that calls [`serve`]), so no browser is needed.
//!
//! What it plays is a [`Scene`]: an uncaught error, frames, a blank page, an address it refuses, a page that draws and
//! is never pictured, or silence. With [`Scene::FromPage`] the page itself says which, by a marker in its text, so a
//! test whose model rewrites the page sees the next look change with it.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The variable a test names the scene in: the one channel the driver passes to a browser is its environment.
pub const SCENE_VAR: &str = "TONGS_FAKE_BROWSER";

/// The environment variable that makes the fake answer the renderer question other than as a browser with no card does:
/// the words of [`Renderer::word`].
pub const CARD_VAR: &str = "TONGS_FAKE_BROWSER_CARD";

/// The name the driver's page script calls back through.
const BINDING: &str = "__tongs_page";

/// A whole 1×1 png, the fake's picture.
const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

/// The frames [`Scene::Draws`] draws, all right after the load: a count, not a rate, so a driver on a loaded machine
/// sees every one.
// PIN(2026-12-13): design value: the number a page drawing at 50 frames a second gives in the tests' 600 ms window;
// was a frame every 20 ms, and a loaded CI runner delivered 4 of those 30.
pub const FRAMES: u32 = 30;

/// The gap between the frames [`Scene::Laggy`] draws.
// PIN(2026-12-13): test value: a page that draws a frame in 0.6 s, as a heavy page in software does [m: 0.8 to 1.2 s].
pub const LAG_GAP: Duration = Duration::from_millis(600);

/// How long [`Scene::Laggy`] takes to answer a request for the picture.
// PIN(2026-12-13): test value: a frame and a half, as a picture takes in software [m: 1.2 to 1.8 s for frames of 0.8 to
// 1.2 s]; it is longer than the gap to the window's end so that the title is asked while the picture is on its way.
pub const LAG_SHOT: Duration = Duration::from_millis(900);

/// The frames [`Scene::Laggy`] draws before it stops.
const LAG_FRAMES: u32 = 40;

/// What the fake plays once the page is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    /// An error nothing caught, at line 3 column 9 of the page, and a request for a file outside every work folder.
    Throws,
    /// [`FRAMES`] frames right after the load event; text and many colours.
    Draws,
    /// One colour and no text.
    Blank,
    /// A page that draws in software: a frame every [`LAG_GAP`] from the load event, a picture [`LAG_SHOT`] after it is
    /// asked for, and a title that says how long after the load it was asked for and whether the title was asked while
    /// the picture was on its way (`asked 2410 ms, said while the picture was on its way`).
    Laggy,
    /// [`FRAMES`] frames right after the load event and no error, and the request for the picture is never answered: a
    /// heavy page in a browser that draws in software, whose frame does not reach the screen in time.
    Slow,
    /// The address is refused (`net::ERR_FILE_NOT_FOUND`).
    Refuses,
    /// Nothing is answered.
    Silent,
    /// `Browser.getVersion` is answered, and the next command ends the fake with an error: a browser that dies during
    /// the look.
    Dies,
    /// The page's renderer crashes as it is opened (`Inspector.targetCrashed`): what a driver bug of the graphics stack
    /// can do to a page.
    Crashes,
    /// The page's own text says: `fake:throws`, `fake:blank` or `fake:refuses` in it plays that scene; any other page
    /// draws. `fake:slow` beside any of them leaves the request for the picture unanswered, as [`Scene::Slow`] does.
    FromPage,
}

impl Scene {
    /// The scene a word names: `throws`, `draws`, `blank`, `laggy`, `slow`, `refuses`, `silent`, `dies`, `crashes` or `page`.
    #[must_use]
    pub fn word(word: &str) -> Option<Self> {
        match word {
            "throws" => Some(Self::Throws),
            "draws" => Some(Self::Draws),
            "blank" => Some(Self::Blank),
            "laggy" => Some(Self::Laggy),
            "slow" => Some(Self::Slow),
            "refuses" => Some(Self::Refuses),
            "silent" => Some(Self::Silent),
            "dies" => Some(Self::Dies),
            "crashes" => Some(Self::Crashes),
            "page" => Some(Self::FromPage),
            _ => None,
        }
    }

    /// The scene the page at `address` asks for, and whether its picture is answered: [`Scene::Slow`] draws and never
    /// answers, and a [`Scene::FromPage`] page says so with `fake:slow`.
    fn of_page(self, address: &str) -> (Self, Picture) {
        if self == Self::Slow {
            return (Self::Draws, Picture::Withheld);
        }
        if self != Self::FromPage {
            return (self, Picture::Answered);
        }
        let text = address
            .strip_prefix("file://")
            .map(PathBuf::from)
            .and_then(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_default();
        let picture = if text.contains("fake:slow") {
            Picture::Withheld
        } else {
            Picture::Answered
        };
        let scene = if text.contains("fake:throws") {
            Self::Throws
        } else if text.contains("fake:blank") {
            Self::Blank
        } else if text.contains("fake:refuses") {
            Self::Refuses
        } else {
            Self::Draws
        };
        (scene, picture)
    }
}

/// Whether the fake answers the request for the picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picture {
    /// It does, with a 1×1 png.
    Answered,
    /// It never does: the driver waits its own bound for it.
    Withheld,
}

/// The write end, shared with the thread that draws frames.
type Out = Arc<Mutex<File>>;

/// Plays `scene` on descriptors 3 and 4 until the driver closes the browser or its end of the pipe.
///
/// # Errors
///
/// When a descriptor cannot be opened: the process was not started with the pipe.
pub fn serve(scene: Scene) -> io::Result<()> {
    serve_with(scene, Renderer::Software)
}

/// What the fake says draws WebGL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renderer {
    /// A software rasteriser: the browser of a machine with no graphics card.
    Software,
    /// A graphics card.
    Card,
    /// No WebGL at all: a browser whose graphics driver has no device to draw on.
    NoWebGl,
}

impl Renderer {
    /// The renderer a word of [`CARD_VAR`] names: `card` or `no-webgl`.
    #[must_use]
    pub fn word(word: &str) -> Option<Self> {
        match word {
            "card" => Some(Self::Card),
            "no-webgl" => Some(Self::NoWebGl),
            _ => None,
        }
    }
}

/// [`serve`] with the renderer the browser reports.
///
/// # Errors
///
/// When a descriptor cannot be opened: the process was not started with the pipe.
pub fn serve_with(scene: Scene, renderer: Renderer) -> io::Result<()> {
    let input = File::open("/dev/fd/3")?;
    let out: Out = Arc::new(Mutex::new(
        OpenOptions::new().write(true).open("/dev/fd/4")?,
    ));
    // What a browser writes to its standard error is what the driver keeps of a browser that does not answer.
    io::stderr().write_all(format!("fake browser: {scene:?}\n").as_bytes())?;
    let mut reader = BufReader::new(input);
    let mut attached = 0_u32;
    let mut playing = scene;
    let mut picture = Picture::Answered;
    let mut loaded_at: Option<Instant> = None;
    let mut shot_asked: Option<Duration> = None;
    let shot_pending = Arc::new(AtomicBool::new(false));
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        if reader.read_until(0, &mut buffer)? == 0 {
            return Ok(());
        }
        if buffer.last() == Some(&0) {
            buffer.pop();
        }
        let Ok(message) = serde_json::from_slice::<Value>(&buffer) else {
            continue;
        };
        if scene == Scene::Silent {
            continue;
        }
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if scene == Scene::Dies && method != "Browser.getVersion" {
            return Err(io::Error::other(format!("the fake dies at {method}")));
        }
        let params = message.get("params").unwrap_or(&Value::Null);
        if method == "Page.navigate" {
            (playing, picture) = scene.of_page(
                params
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            );
        }
        if method == "Page.captureScreenshot" && picture == Picture::Withheld {
            continue;
        }
        if method == "Page.captureScreenshot" && playing == Scene::Laggy {
            shot_asked = loaded_at.map(|at| at.elapsed());
            shot_pending.store(true, Ordering::SeqCst);
            let (out, id) = (Arc::clone(&out), message.get("id").cloned());
            let pending = Arc::clone(&shot_pending);
            thread::spawn(move || {
                thread::sleep(LAG_SHOT);
                say(&out, &json!({"id": id, "result": {"data": PNG}}));
                pending.store(false, Ordering::SeqCst);
            });
            continue;
        }
        let result = match method {
            "Browser.getVersion" => json!({"product": "HeadlessChrome/160.0.1.2"}),
            "Target.createBrowserContext" => json!({"browserContextId": "context"}),
            "Target.createTarget" => json!({"targetId": "target"}),
            "Target.attachToTarget" => {
                attached += 1;
                json!({"sessionId": if attached == 1 { "helper" } else { "page" }})
            }
            "Runtime.evaluate" => evaluate(
                playing,
                params,
                shot_asked,
                shot_pending.load(Ordering::SeqCst),
                renderer,
            ),
            "Page.navigate" if playing == Scene::Refuses => {
                json!({"frameId": "frame", "errorText": "net::ERR_FILE_NOT_FOUND"})
            }
            "Page.captureScreenshot" => json!({"data": PNG}),
            _ => json!({}),
        };
        say(&out, &json!({"id": message.get("id"), "result": result}));
        match method {
            "Page.navigate" if playing != Scene::Refuses => {
                let address = params
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                loaded_at = Some(Instant::now());
                after_navigate(playing, address, &out);
            }
            "Browser.close" => return Ok(()),
            _ => {}
        }
    }
}

/// Writes one message; a driver that is gone ends the fake at its next read.
fn say(out: &Out, message: &Value) {
    let mut bytes = message.to_string().into_bytes();
    bytes.push(0);
    if let Ok(mut out) = out.lock() {
        out.write_all(&bytes).and_then(|()| out.flush()).ok();
    }
}

/// An event of the page's session.
fn event(out: &Out, method: &str, params: &Value) {
    say(
        out,
        &json!({"method": method, "params": params, "sessionId": "page"}),
    );
}

/// A call of the driver's page script.
fn bound(out: &Out, payload: &str) {
    event(
        out,
        "Runtime.bindingCalled",
        &json!({"name": BINDING, "payload": payload}),
    );
}

/// What `Runtime.evaluate` gives back: the picture's reading (the one evaluation that awaits a promise), the renderer's
/// name, or the page's title and text.
fn evaluate(
    scene: Scene,
    params: &Value,
    shot_asked: Option<Duration>,
    shot_pending: bool,
    renderer: Renderer,
) -> Value {
    let value = if params.get("awaitPromise").and_then(Value::as_bool) == Some(true) {
        if scene == Scene::Blank {
            json!({"w": 1280, "h": 800, "colours": 1, "main": "#ffffff", "other": 0})
        } else {
            json!({"w": 1280, "h": 800, "colours": 37, "main": "#101820", "other": 212})
        }
    } else if params
        .get("expression")
        .and_then(Value::as_str)
        .is_some_and(|expression| expression.contains("WEBGL_debug_renderer_info"))
    {
        match renderer {
            Renderer::Software => json!(
                "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero)), SwiftShader driver)"
            ),
            Renderer::Card => json!("ANGLE (NVIDIA Corporation, NVIDIA GPU/PCIe, OpenGL ES 3.2)"),
            Renderer::NoWebGl => Value::Null,
        }
    } else if scene == Scene::Laggy {
        let asked = shot_asked.map_or(0, |asked| asked.as_millis());
        let said = if shot_pending {
            "while the picture was on its way"
        } else {
            "after the picture"
        };
        json!({"title": format!("asked {asked} ms, said {said}"), "text": 12})
    } else {
        said(scene)
    };
    json!({"result": {"type": "object", "value": value}})
}

/// The page's title and visible text length.
fn said(scene: Scene) -> Value {
    match scene {
        Scene::Blank => json!({"title": "", "text": 0}),
        Scene::Draws => json!({"title": "Draws", "text": 12}),
        Scene::Laggy => json!({"title": "Laggy", "text": 12}),
        Scene::Throws
        | Scene::Slow
        | Scene::Refuses
        | Scene::Silent
        | Scene::Dies
        | Scene::Crashes
        | Scene::FromPage => {
            json!({"title": "Throws", "text": 5})
        }
    }
}

/// The events of `scene` once the page at `address` is asked for.
fn after_navigate(scene: Scene, address: &str, out: &Out) {
    match scene {
        Scene::Throws => {
            event(
                out,
                "Fetch.requestPaused",
                &json!({"requestId": "outside", "request": {"url": "file:///tongs-fake-outside/secret.txt"}}),
            );
            event(
                out,
                "Runtime.exceptionThrown",
                &json!({"exceptionDetails": {
                    "text": "Uncaught",
                    "lineNumber": 2,
                    "columnNumber": 8,
                    "url": address,
                    "exception": {"description": "TypeError: thing.go is not a function"}
                }}),
            );
        }
        Scene::Draws | Scene::Laggy => bound(out, "a"),
        Scene::Crashes => event(out, "Inspector.targetCrashed", &json!({})),
        Scene::Blank
        | Scene::Slow
        | Scene::Refuses
        | Scene::Silent
        | Scene::Dies
        | Scene::FromPage => {}
    }
    event(out, "Page.loadEventFired", &json!({"timestamp": 1.0}));
    bound(out, &format!("l{}", said(scene)));
    if scene == Scene::Laggy {
        let out = Arc::clone(out);
        thread::spawn(move || {
            for _ in 0..LAG_FRAMES {
                thread::sleep(LAG_GAP);
                bound(&out, "f");
            }
        });
    }
    if scene == Scene::Draws {
        // After the load, which the driver's window opens at: frames before it are not the page's after load.
        for _ in 0..FRAMES {
            bound(out, "f");
        }
    }
}

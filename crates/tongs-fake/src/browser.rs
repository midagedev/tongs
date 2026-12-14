use std::fs::{File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub const SCENE_VAR: &str = "TONGS_FAKE_BROWSER";

pub const CARD_VAR: &str = "TONGS_FAKE_BROWSER_CARD";

const BINDING: &str = "__tongs_page";

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

// PIN(2026-12-13): design value: the number a page drawing at 50 frames a second gives in the tests' 600 ms window;
// was a frame every 20 ms, and a loaded CI runner delivered 4 of those 30.
pub const FRAMES: u32 = 30;

// PIN(2026-12-13): test value: a page that draws a frame in 0.6 s, as a heavy page in software does [m: 0.8 to 1.2 s].
pub const LAG_GAP: Duration = Duration::from_millis(600);

// PIN(2026-12-13): test value: a frame and a half, as a picture takes in software [m: 1.2 to 1.8 s for frames of 0.8 to
// 1.2 s]; it is longer than the gap to the window's end so that the title is asked while the picture is on its way.
pub const LAG_SHOT: Duration = Duration::from_millis(900);

const LAG_FRAMES: u32 = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    Throws,
    Draws,
    Blank,
    Laggy,
    Slow,
    Refuses,
    Silent,
    Dies,
    Crashes,
    FromPage,
}

impl Scene {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picture {
    Answered,
    Withheld,
}

type Out = Arc<Mutex<File>>;

pub fn serve(scene: Scene) -> io::Result<()> {
    serve_with(scene, Renderer::Software)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renderer {
    Software,
    Card,
    NoWebGl,
}

impl Renderer {
    #[must_use]
    pub fn word(word: &str) -> Option<Self> {
        match word {
            "card" => Some(Self::Card),
            "no-webgl" => Some(Self::NoWebGl),
            _ => None,
        }
    }
}

pub fn serve_with(scene: Scene, renderer: Renderer) -> io::Result<()> {
    let input = File::open("/dev/fd/3")?;
    let out: Out = Arc::new(Mutex::new(
        OpenOptions::new().write(true).open("/dev/fd/4")?,
    ));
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

fn say(out: &Out, message: &Value) {
    let mut bytes = message.to_string().into_bytes();
    bytes.push(0);
    if let Ok(mut out) = out.lock() {
        out.write_all(&bytes).and_then(|()| out.flush()).ok();
    }
}

fn event(out: &Out, method: &str, params: &Value) {
    say(
        out,
        &json!({"method": method, "params": params, "sessionId": "page"}),
    );
}

fn bound(out: &Out, payload: &str) {
    event(
        out,
        "Runtime.bindingCalled",
        &json!({"name": BINDING, "payload": payload}),
    );
}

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
        for _ in 0..FRAMES {
            bound(out, "f");
        }
    }
}

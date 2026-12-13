use super::{
    Card, Cpus, ErrorKind, FailedRequest, Finding, Frames, Listed, Load, NotUsed, OwnSandbox,
    PageFault, PageReport, Place, Rendering, SHOWN, Screen, Shot, Verdict, cut,
};
use crate::units::Millis;

fn clean() -> PageReport {
    PageReport {
        target: "world.html".to_owned(),
        browser: "HeadlessChrome/160.0.8195.19".to_owned(),
        own_sandbox: OwnSandbox::On,
        load: Load::At(Millis::new(370)),
        refused: None,
        errors: Listed::default(),
        failed: Listed::default(),
        frames: Frames::Drawn {
            frames: 240,
            window: Millis::new(4000),
            longest_gap: Millis::new(40),
        },
        screen: Screen::Shot(Shot {
            width: 1280,
            height: 800,
            main: "#000000".to_owned(),
            other_per_mille: 190,
            colours: 453,
        }),
        rendering: Rendering::of(Some(
            "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero)))",
        )),
        cpus: Cpus::Held { on: 4, of: 20 },
        card: Card::NotAsked,
        title: Some("World".to_owned()),
        text_chars: Some(42),
        crashed: false,
        cut: false,
        took: Millis::new(5980),
    }
}

// RE-PIN(2026-12-13): the `frames:` line and the one-line summary of a look drawn in software now say, in plain words,
// that the count is the machine's speed and not the page's (a model chased "1 frame in 4.0 s" for many turns). Red line
// before the change: `left: "…the longest stretch without one 0.0 s\n…" right: "…without one 0.0 s; this browser draws…"`.
#[test]
fn a_clean_page_reads_one_fact_a_line_and_its_line_says_no_errors() {
    let report = clean();
    assert!(report.findings().is_empty());
    assert_eq!(
        report.text(),
        "page world.html: opened in HeadlessChrome/160.0.8195.19 (headless) in 6.0 s\n\
         load: done 0.4 s after opening\n\
         errors: none\n\
         failed requests: none\n\
         frames: 240 drawn in the 4.0 s after load; the longest stretch without one 0.0 s; this browser draws in software \
         on this machine, so the count is this machine's speed and not the page's speed on a person's graphics card, and \
         is no finding about the page\n\
         screen: 1280×800, 19.0 % differs from its main colour #000000; 453 colours\n\
         webgl: in software (ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero)))): a low frame count may be \
         this machine, not the page\n\
         title: \"World\"; visible text: 42 characters"
    );
    assert_eq!(
        report.line(),
        "world.html opened in Chrome 160 headless: no errors, 240 frames in 4.0 s, software rendering: the frame count is \
         this machine's speed, not the page's"
    );
}

#[test]
fn findings_come_in_the_order_a_person_meets_them_and_the_list_is_bounded() {
    let mut report = clean();
    report.own_sandbox = OwnSandbox::OffAsRoot;
    report.load = Load::NotIn(Millis::new(8000));
    for n in 0..7 {
        report.errors.push(PageFault {
            kind: ErrorKind::Uncaught,
            text: format!("ReferenceError: x{n} is not defined"),
            at: Some(Place {
                file: "app.js".to_owned(),
                line: 3,
                column: 9,
            }),
            from: None,
        });
    }
    report.failed.push(FailedRequest {
        url: "file:///w/missing.js".to_owned(),
        why: "net::ERR_FILE_NOT_FOUND".to_owned(),
    });
    report.screen = Screen::Shot(Shot {
        width: 1280,
        height: 800,
        main: "#ffffff".to_owned(),
        other_per_mille: 0,
        colours: 1,
    });
    report.text_chars = Some(0);
    report.cut = true;
    assert_eq!(
        report.findings(),
        vec![
            Finding::NotLoaded(Millis::new(8000)),
            Finding::Errors(7),
            Finding::Failed(1),
            Finding::Blank
        ]
    );
    assert_eq!(report.errors.first.len(), SHOWN);
    let text = report.text();
    assert!(text.starts_with("page world.html: opened in HeadlessChrome/160.0.8195.19 (headless, its sandbox off as tongs runs as root)"), "{text}");
    assert!(
        text.contains(
            "\nerrors: 7\n- uncaught: \"ReferenceError: x0 is not defined\" at app.js:3:9\n"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "\n- and 2 more\nfailed requests: 1\n- file:///w/missing.js (net::ERR_FILE_NOT_FOUND)\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("\nscreen: 1280×800, all one colour (#ffffff)\n"),
        "{text}"
    );
    assert!(
        text.ends_with("\nstopped at the time bound: the lines above are what was seen by then"),
        "{text}"
    );
    assert_eq!(
        report.line(),
        "world.html opened in Chrome 160 headless: it did not finish loading in 8.0 s, 7 errors, 1 failed request, \
         the screen is blank"
    );
}

#[test]
fn a_page_with_text_on_one_colour_is_not_blank() {
    let mut report = clean();
    report.screen = Screen::Shot(Shot {
        width: 1280,
        height: 800,
        main: "#ffffff".to_owned(),
        other_per_mille: 0,
        colours: 1,
    });
    report.text_chars = Some(12);
    assert!(report.findings().is_empty());
}

/// A page that loaded and drew its frames, and whose picture did not come in 8 s.
fn unpictured() -> PageReport {
    let mut report = clean();
    report.screen = Screen::NotPainted {
        waited: Millis::new(8000),
    };
    report
}

/// An error of the page's own.
fn thrown() -> PageFault {
    PageFault {
        kind: ErrorKind::Uncaught,
        text: "TypeError: thing.go is not a function".to_owned(),
        at: None,
        from: None,
    }
}

#[test]
fn a_page_that_loaded_with_no_error_and_was_not_pictured_in_time_is_slow_and_says_the_numbers() {
    let report = unpictured();
    assert!(
        report.findings().is_empty(),
        "no picture is no finding: {:?}",
        report.findings()
    );
    assert_eq!(report.verdict(), Verdict::Slow(Millis::new(8000)));
    assert!(
        !report.verdict().is_failing(),
        "a slow page is not handed back"
    );
    let text = report.text();
    assert!(
        text.contains(
            "\nscreen: no picture: the page painted no frame in 8.0 s\n\
             slow: the page loaded with no error, and no frame reached the screen in 8.0 s; what it shows was not seen, \
             so this is no finding and no pass\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("\nframes: 240 drawn in the 4.0 s after load;"),
        "the frames it drew are still said: {text}"
    );
    assert_eq!(
        report.line(),
        "world.html opened in Chrome 160 headless: no errors, 240 frames in 4.0 s, \
         slow: no frame reached the screen in 8.0 s, software rendering: the frame count is this machine's speed, not the \
         page's"
    );
}

#[test]
fn a_clean_pictured_page_has_no_slow_line_and_comes_to_clean() {
    let report = clean();
    assert_eq!(report.verdict(), Verdict::Clean);
    assert!(!report.text().contains("\nslow: "), "{}", report.text());
}

#[test]
fn a_page_with_a_finding_stays_failing_whether_or_not_the_picture_came() {
    let mut errors = unpictured();
    errors.errors.push(thrown());
    assert_eq!(
        errors.verdict(),
        Verdict::Failing(vec![Finding::Errors(1)]),
        "an error is a finding"
    );
    assert_eq!(
        errors.line(),
        "world.html opened in Chrome 160 headless: 1 error, no frame reached the screen in 8.0 s",
        "the wait is still said beside the finding"
    );
    assert!(
        !errors.text().contains("\nslow: "),
        "a failing page is not called slow: {}",
        errors.text()
    );

    let mut failed = unpictured();
    failed.failed.push(FailedRequest {
        url: "file:///w/missing.js".to_owned(),
        why: "net::ERR_FILE_NOT_FOUND".to_owned(),
    });
    assert_eq!(failed.verdict(), Verdict::Failing(vec![Finding::Failed(1)]));

    let mut unloaded = unpictured();
    unloaded.load = Load::NotIn(Millis::new(8000));
    assert_eq!(
        unloaded.verdict(),
        Verdict::Failing(vec![Finding::NotLoaded(Millis::new(8000))]),
        "a page that did not load is not one that loaded and was slow"
    );

    let mut crashed = unpictured();
    crashed.crashed = true;
    assert_eq!(crashed.verdict(), Verdict::Failing(vec![Finding::Crashed]));

    let mut refused = unpictured();
    refused.refused = Some("net::ERR_FILE_NOT_FOUND".to_owned());
    refused.load = Load::Refused;
    assert_eq!(
        refused.verdict(),
        Verdict::Failing(vec![Finding::Refused("net::ERR_FILE_NOT_FOUND".to_owned())]),
        "a refused page says its refusal and not a wait for a picture"
    );
    assert!(
        !refused.line().contains("no frame reached"),
        "{}",
        refused.line()
    );
}

#[test]
fn a_blank_screen_after_frames_arrived_is_failing_not_slow() {
    let mut report = clean();
    report.screen = Screen::Shot(Shot {
        width: 1280,
        height: 800,
        main: "#000000".to_owned(),
        other_per_mille: 0,
        colours: 1,
    });
    report.text_chars = Some(0);
    assert!(
        matches!(report.frames, Frames::Drawn { frames, .. } if frames > 0),
        "frames arrived"
    );
    assert_eq!(report.verdict(), Verdict::Failing(vec![Finding::Blank]));
}

#[test]
fn the_renderer_name_says_whether_drawing_is_in_software() {
    assert!(matches!(
        Rendering::of(Some("llvmpipe (LLVM 17.0.6, 256 bits)")),
        Rendering::Software(_)
    ));
    assert!(matches!(
        Rendering::of(Some("Microsoft Basic Render Driver")),
        Rendering::Software(_)
    ));
    assert!(matches!(
        Rendering::of(Some("ANGLE (NVIDIA, NVIDIA GeForce RTX 5090 Direct3D11)")),
        Rendering::Hardware(_)
    ));
    assert_eq!(Rendering::of(None), Rendering::NoWebGl);
}

#[test]
fn a_cut_keeps_the_first_line_and_marks_what_it_left_out() {
    assert_eq!(cut("  short  \nsecond line", 200), "short");
    assert_eq!(cut("abcdef", 3), "abc…");
    assert_eq!(cut("abc", 3), "abc");
}

#[test]
fn a_hold_of_the_cpus_the_system_refused_is_a_line_and_one_that_worked_is_not() {
    let mut report = clean();
    assert!(!report.text().contains("cpus:"), "{}", report.text());
    report.cpus = Cpus::Free;
    assert!(!report.text().contains("cpus:"), "{}", report.text());
    report.cpus = Cpus::Refused;
    let text = report.text();
    assert!(
        text.contains(
            "cpus: not held: the system refused the call; the browser's CPU time may be several times what it needs"
        ),
        "{text}"
    );
}

#[test]
fn a_frame_count_drawn_on_a_card_is_not_called_the_machine_s() {
    let mut report = clean();
    report.rendering = Rendering::of(Some(
        "ANGLE (NVIDIA Corporation, NVIDIA GB10/PCIe, OpenGL ES 3.2)",
    ));
    let text = report.text();
    assert!(
        text.contains(
            "\nframes: 240 drawn in the 4.0 s after load; the longest stretch without one 0.0 s\n"
        ),
        "{text}"
    );
    assert!(!text.contains("this machine's speed"), "{text}");
    assert!(
        text.contains("\nwebgl: ANGLE (NVIDIA Corporation, NVIDIA GB10/PCIe, OpenGL ES 3.2)\n"),
        "{text}"
    );
    assert_eq!(
        report.line(),
        "world.html opened in Chrome 160 headless: no errors, 240 frames in 4.0 s"
    );
}

#[test]
fn a_card_asked_for_and_not_used_is_a_line_and_one_used_or_not_asked_is_not() {
    let mut report = clean();
    assert!(!report.text().contains("graphics:"), "{}", report.text());
    report.card = Card::Used;
    assert!(!report.text().contains("graphics:"), "{}", report.text());
    for (why, said) in [
        (
            NotUsed::DrewInSoftware,
            "the browser drew in software on this machine",
        ),
        (
            NotUsed::NoAnswer,
            "the browser did not answer with it, so this look was run again in software",
        ),
        (
            NotUsed::Crashed,
            "the browser crashed with it, so this look was run again in software",
        ),
        (
            NotUsed::NoRenderer,
            "the browser had no WebGL with it, so this look was run again in software",
        ),
        (
            NotUsed::NoNode,
            "no graphics device node was found for the browser to open under the sandbox, so this look drew in software",
        ),
    ] {
        report.card = Card::NotUsed(why);
        let text = report.text();
        assert!(
            text.contains(&format!("\ngraphics: the graphics card was asked for and {said}; later looks of this run do not ask")),
            "{why:?}: {text}"
        );
    }
}
